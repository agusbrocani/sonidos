//! The audio engine. It coordinates the decoder, which fills a queue for
//! each output, the outputs, which play those queues, the microphone, which
//! the chat output mixes in, and the devices that Windows offers.

mod decoder;
mod devices;
mod limiter;
mod microphone;
mod outputs;
mod resample;

use crate::models::{AudioSettings, OutputMode, PlaybackState, PlaybackStatus, SoundTrim};
use crate::perf_log;
use anyhow::{Context, Result, bail};
use cpal::{
    ErrorKind, Stream, StreamConfig,
    traits::{DeviceTrait, StreamTrait},
};
use crossbeam_queue::ArrayQueue;
use decoder::decode_into_queues;
pub(crate) use decoder::{Packets, codecs, open_audio};
#[cfg(test)]
pub(crate) use decoder::{write_ogg_without_end_flag, write_ogg_without_packets};
use devices::{is_virtual_device, physical_device, resolve_device};
use microphone::{Microphone, build_input};
use outputs::{
    AtomicRouting, LOCAL_MONITOR_DELAY_MS, OutputCallback, OutputRoute, Routing, build_output,
    effective_mode,
};
use parking_lot::Mutex;
pub(crate) use resample::StereoDownmix;
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

struct AudioShared {
    local_config: Mutex<Option<OutputRoute>>,
    virtual_config: Mutex<Option<OutputRoute>>,
    routing: AtomicRouting,
    paused: AtomicBool,
    generation: AtomicU64,
    decoded_generation: AtomicU64,
    failed_generation: AtomicU64,
    /// The local output still delays the sound, whatever the current mode is.
    local_delayed: AtomicBool,
    last_stream_error: Mutex<Option<String>>,
    stream_errors: ArrayQueue<(&'static str, ErrorKind)>,
}

impl AudioShared {
    fn new(settings: &AudioSettings) -> Self {
        Self {
            local_config: Mutex::new(None),
            virtual_config: Mutex::new(None),
            routing: AtomicRouting::new(settings),
            paused: AtomicBool::new(false),
            generation: AtomicU64::new(0),
            decoded_generation: AtomicU64::new(0),
            failed_generation: AtomicU64::new(0),
            local_delayed: AtomicBool::new(false),
            last_stream_error: Mutex::new(None),
            stream_errors: ArrayQueue::new(8),
        }
    }
    fn clear_sound(&self) {
        for route in [&self.local_config, &self.virtual_config] {
            if let Some(route) = route.lock().as_ref() {
                while route.samples.pop().is_some() {}
            }
        }
    }

    fn virtual_output_active(&self) -> bool {
        self.virtual_config
            .lock()
            .as_ref()
            .is_some_and(OutputRoute::is_active)
    }
}

#[derive(Default)]
struct AudioStreams {
    input: Option<Stream>,
    local: Option<Stream>,
    virtual_out: Option<Stream>,
    configured: Option<AudioSettings>,
}

#[derive(Clone)]
pub(crate) struct CurrentTrack {
    pub id: String,
    pub title: String,
    pub path: PathBuf,
    pub duration_ms: u64,
    pub trim: Option<SoundTrim>,
    pub gain: f32,
}

struct Clock {
    status: PlaybackStatus,
    base_ms: u64,
    started: Option<Instant>,
    drained_at: Option<Instant>,
}

pub enum TrackCompletion {
    Finished,
    Failed,
}

pub struct AudioEngine {
    shared: Arc<AudioShared>,
    streams: Mutex<AudioStreams>,
    current: Mutex<Option<CurrentTrack>>,
    clock: Mutex<Clock>,
    state_revision: AtomicU64,
}

impl AudioEngine {
    pub fn new(settings: &AudioSettings) -> Self {
        Self {
            shared: Arc::new(AudioShared::new(settings)),
            streams: Mutex::new(AudioStreams::default()),
            current: Mutex::new(None),
            clock: Mutex::new(Clock {
                status: PlaybackStatus::Detenido,
                base_ms: 0,
                started: None,
                drained_at: None,
            }),
            state_revision: AtomicU64::new(0),
        }
    }

    pub fn configure(&self, settings: &AudioSettings) -> Result<()> {
        let mut streams = self.streams.lock();
        let same_devices = streams.configured.as_ref().is_some_and(|previous| {
            previous.input_device == settings.input_device
                && previous.local_output_device == settings.local_output_device
                && previous.virtual_output_device == settings.virtual_output_device
        });
        let local_active = self
            .shared
            .local_config
            .lock()
            .as_ref()
            .is_some_and(OutputRoute::is_active);
        if same_devices
            && local_active
            && (settings.virtual_output_device.is_none() || self.has_virtual_output())
        {
            self.shared.routing.store(Routing::from_settings(settings));
            return Ok(());
        }
        let host = cpal::default_host();
        let local_device = physical_device(&host, settings.local_output_device.as_deref(), false)
            .context("No se encontró la salida local seleccionada")?;
        let local_supported = local_device
            .default_output_config()
            .context("La salida local no tiene una configuración compatible")?;
        let local_format = local_supported.sample_format();
        let local_config: StreamConfig = local_supported.into();
        let local_route = OutputRoute::new(local_config);
        let (virtual_stream, input_stream, virtual_route) =
            if let Some(virtual_id) = settings.virtual_output_device.as_deref() {
                let virtual_device = resolve_device(&host, Some(virtual_id), false)
                    .context("El dispositivo virtual seleccionado ya no está conectado")?;
                if !is_virtual_device(&virtual_device) || local_device == virtual_device {
                    bail!("Elegí un cable virtual distinto de la salida de escucha");
                }
                let supported = virtual_device
                    .default_output_config()
                    .context("El dispositivo virtual no admite una salida compatible")?;
                let output_format = supported.sample_format();
                let config: StreamConfig = supported.into();
                let route = OutputRoute::new(config);
                let input_device = physical_device(&host, settings.input_device.as_deref(), true)
                    .context("No se encontró el micrófono seleccionado")?;
                let input_supported = input_device
                    .default_input_config()
                    .context("El micrófono no tiene una configuración compatible")?;
                let input_format = input_supported.sample_format();
                let input_config: StreamConfig = input_supported.into();
                let microphone = Arc::new(Microphone::new(input_config.sample_rate));
                let output = build_output(
                    &virtual_device,
                    config,
                    output_format,
                    self.shared.clone(),
                    route.health.clone(),
                    OutputCallback::new(
                        config,
                        true,
                        &route,
                        Some(microphone.clone()),
                        Some(route.health.clone()),
                    ),
                )?;
                let input = build_input(
                    &input_device,
                    input_config,
                    input_format,
                    self.shared.clone(),
                    route.health.clone(),
                    microphone,
                )?;
                (Some(output), Some(input), Some(route))
            } else {
                (None, None, None)
            };
        let local_stream = build_output(
            &local_device,
            local_config,
            local_format,
            self.shared.clone(),
            local_route.health.clone(),
            OutputCallback::new(
                local_config,
                false,
                &local_route,
                None,
                virtual_route.as_ref().map(|route| route.health.clone()),
            ),
        )?;
        local_stream
            .play()
            .context("No se pudo iniciar la salida local")?;
        if let Some(stream) = &virtual_stream {
            stream
                .play()
                .context("No se pudo iniciar la salida virtual")?;
        }
        if let Some(stream) = &input_stream {
            stream
                .play()
                .context("No se pudo iniciar la captura del micrófono")?;
        }
        if !local_route.is_active()
            || virtual_route
                .as_ref()
                .is_some_and(|route| !route.is_active())
        {
            bail!("Un dispositivo de audio dejó de responder al iniciarse");
        }
        self.reset_playback();
        streams.local = Some(local_stream);
        streams.virtual_out = virtual_stream;
        streams.input = input_stream;
        streams.configured = Some(settings.clone());
        *self.shared.local_config.lock() = Some(local_route);
        *self.shared.virtual_config.lock() = virtual_route;
        self.shared.routing.store(Routing::from_settings(settings));
        Ok(())
    }

    pub fn configure_for_playback(&self, settings: &AudioSettings) -> Result<()> {
        if let Err(error) = self.configure(settings) {
            if settings.virtual_output_device.is_none() {
                return Err(error);
            }
            let mut local_only = settings.clone();
            local_only.virtual_output_device = None;
            self.configure(&local_only)?;
            *self.shared.last_stream_error.lock() = Some(format!(
                "El chat no está disponible. Podés seguir escuchando en Sonidos. {error:#}"
            ));
        }
        Ok(())
    }

    pub fn configure_preserving_playback(&self, settings: &AudioSettings) -> Result<()> {
        let resume = {
            let current = self.current.lock();
            let clock = self.clock.lock();
            current.as_ref().and_then(|track| {
                let position = clock_position(&clock);
                let playing = clock.status != PlaybackStatus::Detenido
                    && (track.duration_ms == 0 || position < track.duration_ms);
                playing.then(|| {
                    (
                        track.clone(),
                        position,
                        clock.status == PlaybackStatus::Pausado,
                    )
                })
            })
        };
        self.configure(settings)?;
        let playback_reset = self.current.lock().is_none();
        if playback_reset
            && let Some((track, position, paused)) = resume
            && let Err(error) = self.start_track(track, position, paused)
        {
            *self.shared.last_stream_error.lock() = Some(format!(
                "El audio se configuró, pero el MP3 no pudo continuar: {error:#}"
            ));
        }
        Ok(())
    }

    pub fn play(
        &self,
        track: CurrentTrack,
        settings: &AudioSettings,
        start_ms: u64,
    ) -> Result<PlaybackState> {
        self.configure_for_playback(settings)?;
        self.start_track(track, start_ms, false)?;
        Ok(self.state())
    }

    fn start_track(&self, track: CurrentTrack, start_ms: u64, paused: bool) -> Result<()> {
        if !track.path.is_file() {
            bail!("El archivo fue eliminado o no está disponible");
        }
        let path = track.path.clone();
        let trim = track.trim;
        let gain = track.gain;
        let position = if track.duration_ms == 0 {
            start_ms
        } else {
            start_ms.min(track.duration_ms)
        };
        let generation = self.shared.generation.fetch_add(1, Ordering::SeqCst) + 1;
        self.shared.clear_sound();
        self.shared.paused.store(paused, Ordering::Relaxed);
        if let Some(trace) = perf_log::current() {
            trace.new_track(generation);
        }
        *self.current.lock() = Some(track);
        *self.clock.lock() = Clock {
            status: if paused {
                PlaybackStatus::Pausado
            } else {
                PlaybackStatus::Reproduciendo
            },
            base_ms: position,
            started: (!paused).then(Instant::now),
            drained_at: None,
        };
        let shared = self.shared.clone();
        let decoder = thread::Builder::new()
            .name("sonidos-decoder".into())
            .spawn(move || {
                let result = decode_into_queues(&path, position, trim, gain, generation, &shared);
                if shared.generation.load(Ordering::SeqCst) == generation {
                    if let Err(error) = result {
                        *shared.last_stream_error.lock() =
                            Some(format!("No se pudo reproducir el sonido: {error:#}"));
                        shared
                            .failed_generation
                            .fetch_max(generation, Ordering::SeqCst);
                    } else {
                        shared
                            .decoded_generation
                            .fetch_max(generation, Ordering::SeqCst);
                    }
                }
            });
        if let Err(error) = decoder {
            self.reset_playback();
            return Err(error).context("No se pudo iniciar el hilo de decodificación");
        }
        Ok(())
    }

    pub fn current_sound_id(&self) -> Option<String> {
        self.current.lock().as_ref().map(|track| track.id.clone())
    }

    pub fn is_playing_in(&self, folder: &Path) -> bool {
        self.current
            .lock()
            .as_ref()
            .is_some_and(|track| track.path.starts_with(folder))
    }

    pub fn toggle_pause(&self) -> PlaybackState {
        let mut clock = self.clock.lock();
        match clock.status {
            PlaybackStatus::Reproduciendo => {
                clock.base_ms = clock_position(&clock);
                clock.started = None;
                clock.status = PlaybackStatus::Pausado;
                clock.drained_at = None;
                self.shared.paused.store(true, Ordering::Relaxed);
            }
            PlaybackStatus::Pausado => {
                clock.started = Some(Instant::now());
                clock.status = PlaybackStatus::Reproduciendo;
                self.shared.paused.store(false, Ordering::Relaxed);
            }
            PlaybackStatus::Detenido => {}
        }
        drop(clock);
        self.state()
    }

    pub fn stop(&self) -> PlaybackState {
        self.reset_playback();
        self.state()
    }

    fn reset_playback(&self) {
        self.shared.generation.fetch_add(1, Ordering::SeqCst);
        self.shared.paused.store(false, Ordering::Relaxed);
        self.shared.clear_sound();
        *self.current.lock() = None;
        *self.clock.lock() = Clock {
            status: PlaybackStatus::Detenido,
            base_ms: 0,
            started: None,
            drained_at: None,
        };
    }

    pub fn seek(&self, position_ms: u64, settings: &AudioSettings) -> Result<PlaybackState> {
        let (track, paused) = self.seek_target()?;
        self.configure_for_playback(settings)?;
        self.start_track(track, position_ms, paused)?;
        Ok(self.state())
    }

    /// Track to restart at a new position, and whether it must stay paused.
    fn seek_target(&self) -> Result<(CurrentTrack, bool)> {
        let track = self
            .current
            .lock()
            .clone()
            .context("No hay un sonido activo")?;
        let paused = self.clock.lock().status == PlaybackStatus::Pausado;
        Ok((track, paused))
    }

    /// Points the current track at its file after the sound or its folder is
    /// renamed or moved, so a later seek or resume opens the right path.
    pub fn relocate_current(&self, id: &str, path: PathBuf) {
        if let Some(track) = self.current.lock().as_mut().filter(|track| track.id == id) {
            track.path = path;
        }
    }

    pub fn set_output(
        &self,
        mode: OutputMode,
        local_volume: f32,
        transmit_volume: f32,
    ) -> PlaybackState {
        self.shared.routing.store(Routing {
            mode,
            local_volume: local_volume.clamp(0.0, 1.0),
            transmit_volume: transmit_volume.clamp(0.0, 1.0),
        });
        self.state()
    }

    pub fn completion(&self) -> Option<TrackCompletion> {
        let mut clock = self.clock.lock();
        if clock.status != PlaybackStatus::Reproduciendo {
            return None;
        }
        let generation = self.shared.generation.load(Ordering::SeqCst);
        if self.shared.failed_generation.load(Ordering::SeqCst) == generation {
            return Some(TrackCompletion::Failed);
        }
        if self.shared.decoded_generation.load(Ordering::SeqCst) != generation {
            return None;
        }
        let local_active = self
            .shared
            .local_config
            .lock()
            .as_ref()
            .is_some_and(OutputRoute::is_active);
        if [&self.shared.local_config, &self.shared.virtual_config]
            .iter()
            .any(|route| {
                route
                    .lock()
                    .as_ref()
                    .is_some_and(|route| route.is_active() && !route.samples.is_empty())
            })
        {
            return None;
        }
        // Leaving "Todos" keeps the delay until the next sound, so the output
        // decides whether the end of this one is still waiting to be heard.
        if local_active && self.shared.local_delayed.load(Ordering::Relaxed) {
            let drained_at = clock.drained_at.get_or_insert_with(Instant::now);
            if drained_at.elapsed() < Duration::from_millis(LOCAL_MONITOR_DELAY_MS) {
                return None;
            }
        }
        Some(TrackCompletion::Finished)
    }

    pub fn state(&self) -> PlaybackState {
        let current = self.current.lock();
        let clock = self.clock.lock();
        let routing = self.shared.routing.load();
        let virtual_output_active = self.has_virtual_output();
        let output_mode = effective_mode(routing.mode, virtual_output_active);
        let position = clock_position(&clock);
        PlaybackState {
            revision: self.state_revision.fetch_add(1, Ordering::Relaxed) + 1,
            status: clock.status.clone(),
            sound_id: current.as_ref().map(|track| track.id.clone()),
            title: current.as_ref().map(|track| track.title.clone()),
            position_ms: current
                .as_ref()
                .filter(|track| track.duration_ms > 0)
                .map_or(position, |track| position.min(track.duration_ms)),
            duration_ms: current.as_ref().map(|track| track.duration_ms).unwrap_or(0),
            output_mode,
            virtual_output_active,
            local_volume: routing.local_volume,
            transmit_volume: routing.transmit_volume,
            error: self.shared.last_stream_error.lock().take().or_else(|| {
                self.shared
                    .stream_errors
                    .pop()
                    .map(|(label, kind)| format!("{label} se desconectó o falló: {kind}"))
            }),
        }
    }

    pub fn has_virtual_output(&self) -> bool {
        self.shared.virtual_output_active()
    }

    pub fn has_stream_error(&self) -> bool {
        !self.shared.stream_errors.is_empty() || self.shared.last_stream_error.lock().is_some()
    }

    pub fn on_chat_stream_failure<T>(&self, restore: impl FnOnce() -> T) -> Option<T> {
        let failed = self
            .shared
            .virtual_config
            .lock()
            .as_ref()
            .is_some_and(|route| route.health.take_failure());
        failed.then(restore)
    }
}

fn clock_position(clock: &Clock) -> u64 {
    clock.base_ms.saturating_add(
        clock
            .started
            .map(|start| start.elapsed().as_millis() as u64)
            .unwrap_or(0),
    )
}

#[cfg(test)]
mod performance_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use super::{
        decoder::{OutputBlock, ogg_pages, push_outputs, set_ogg_crc},
        devices::{is_virtual_name, recommended_chat_input, recommended_virtual_output},
        outputs::{GainRamp, LocalMonitor, QueuedSample, stream_failed, take_sample},
    };
    use crate::models::{AudioDevice, AudioDevices};

    fn current_track(id: &str, path: &str) -> CurrentTrack {
        CurrentTrack {
            id: id.into(),
            title: id.into(),
            path: path.into(),
            duration_ms: 10_000,
            trim: None,
            gain: 1.0,
        }
    }

    /// Plays the file into an output that a device empties, and counts the
    /// frames it received.
    fn played_frames(path: &Path, start_ms: u64) -> Result<usize> {
        let shared = AudioShared::new(&AudioSettings::default());
        let route = OutputRoute::new(StreamConfig {
            channels: 2,
            sample_rate: 48_000,
            buffer_size: cpal::BufferSize::Default,
        });
        *shared.local_config.lock() = Some(route.clone());
        let done = AtomicBool::new(false);
        let (result, samples) = thread::scope(|scope| {
            let device = scope.spawn(|| {
                let mut samples = 0;
                loop {
                    let finished = done.load(Ordering::SeqCst);
                    while route.samples.pop().is_some() {
                        samples += 1;
                    }
                    if finished {
                        return samples;
                    }
                    thread::sleep(Duration::from_millis(1));
                }
            });
            let result = decode_into_queues(path, start_ms, None, 1.0, 0, &shared);
            done.store(true, Ordering::SeqCst);
            (result, device.join().unwrap())
        });
        result.map(|()| samples / 2)
    }

    #[test]
    fn the_ogg_page_checksum_matches_the_fixture() {
        let ogg = std::fs::read(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/opus-tone.ogg"),
        )
        .unwrap();
        for page in ogg_pages(&ogg) {
            let mut copy = ogg[page.clone()].to_vec();
            set_ogg_crc(&mut copy);
            assert_eq!(copy, ogg[page]);
        }
    }

    #[test]
    fn an_ogg_without_its_end_flag_plays_completely_and_after_a_seek() {
        let scratch = tempfile::tempdir().unwrap();
        let original = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/opus-tone.ogg");
        let path = scratch.path().join("nota de voz.ogg");
        write_ogg_without_end_flag(&path);
        let complete = played_frames(&original, 0).unwrap();
        assert!(complete >= 20_000, "{complete} frames");
        assert_eq!(played_frames(&path, 0).unwrap(), complete);
        // A seek lands on the same Opus packet, give or take one (20 ms).
        for start_ms in [250, 490] {
            let after_seek = played_frames(&path, start_ms).unwrap();
            let expected = played_frames(&original, start_ms).unwrap();
            assert!(
                after_seek > 0 && after_seek.abs_diff(expected) <= 960,
                "{start_ms} ms: {after_seek} frames, {expected} expected"
            );
        }
    }

    #[test]
    fn a_truncated_wav_plays_what_it_has_and_a_file_without_audio_fails() {
        let scratch = tempfile::tempdir().unwrap();
        let path = scratch.path().join("cortado.wav");
        crate::library::write_test_wav(&path, 1_000);
        let wav = std::fs::read(&path).unwrap();
        std::fs::write(&path, &wav[..44 + 500 * 48 * 2]).unwrap();
        let frames = played_frames(&path, 0).unwrap();
        assert!((23_000..=24_000).contains(&frames), "{frames} frames");

        let empty = scratch.path().join("sin audio.ogg");
        write_ogg_without_packets(&empty);
        assert!(played_frames(&empty, 0).is_err());
    }

    #[test]
    fn seeking_a_paused_sound_keeps_it_paused() {
        let engine = AudioEngine::new(&AudioSettings::default());
        *engine.current.lock() = Some(current_track("a", "a.mp3"));
        engine.clock.lock().status = PlaybackStatus::Pausado;
        assert!(engine.seek_target().unwrap().1);
        engine.clock.lock().status = PlaybackStatus::Reproduciendo;
        assert!(!engine.seek_target().unwrap().1);
        *engine.current.lock() = None;
        assert!(engine.seek_target().is_err());
    }

    #[test]
    fn the_current_track_follows_its_renamed_or_moved_file() {
        let engine = AudioEngine::new(&AudioSettings::default());
        *engine.current.lock() = Some(current_track("a", "old/a.mp3"));
        engine.relocate_current("b", PathBuf::from("other/b.mp3"));
        assert_eq!(engine.seek_target().unwrap().0.path, Path::new("old/a.mp3"));
        engine.relocate_current("a", PathBuf::from("new/renamed.mp3"));
        assert_eq!(
            engine.seek_target().unwrap().0.path,
            Path::new("new/renamed.mp3")
        );
    }

    #[test]
    fn only_a_fatal_chat_stream_error_requests_one_restore() {
        let engine = AudioEngine::new(&AudioSettings::default());
        let config = StreamConfig {
            channels: 2,
            sample_rate: 48_000,
            buffer_size: cpal::BufferSize::Default,
        };
        let chat = OutputRoute::new(config);
        let local = OutputRoute::new(config);
        *engine.shared.virtual_config.lock() = Some(chat.clone());
        *engine.shared.local_config.lock() = Some(local.clone());
        for ignored in [
            ErrorKind::Xrun,
            ErrorKind::DeviceChanged,
            ErrorKind::RealtimeDenied,
        ] {
            stream_failed(
                &engine.shared,
                &chat.health,
                "chat",
                cpal::Error::new(ignored),
            );
            assert!(engine.has_virtual_output());
            assert_eq!(engine.on_chat_stream_failure(|| true), None);
        }
        stream_failed(
            &engine.shared,
            &local.health,
            "local",
            cpal::Error::new(ErrorKind::DeviceNotAvailable),
        );
        assert_eq!(engine.on_chat_stream_failure(|| true), None);
        stream_failed(
            &engine.shared,
            &chat.health,
            "micrófono",
            cpal::Error::new(ErrorKind::DeviceNotAvailable),
        );
        assert!(!engine.has_virtual_output());
        assert_eq!(engine.on_chat_stream_failure(|| true), Some(true));
        stream_failed(
            &engine.shared,
            &chat.health,
            "chat",
            cpal::Error::new(ErrorKind::DeviceNotAvailable),
        );
        assert_eq!(engine.on_chat_stream_failure(|| true), None);
    }

    #[test]
    fn playback_completes_after_the_decoder_and_output_have_finished() {
        let engine = AudioEngine::new(&AudioSettings::default());
        engine.clock.lock().status = PlaybackStatus::Reproduciendo;
        engine.shared.generation.store(1, Ordering::SeqCst);
        let route = OutputRoute::new(StreamConfig {
            channels: 2,
            sample_rate: 48_000,
            buffer_size: cpal::BufferSize::Default,
        });
        *engine.shared.local_config.lock() = Some(route.clone());
        assert!(engine.completion().is_none());
        route.samples.force_push(QueuedSample {
            generation: 1,
            value: 0.5,
            frame_start: true,
        });
        engine.shared.decoded_generation.store(1, Ordering::SeqCst);
        assert!(engine.completion().is_none());
        engine.toggle_pause();
        route.samples.pop();
        assert!(engine.completion().is_none());
        engine.toggle_pause();
        assert!(matches!(
            engine.completion(),
            Some(TrackCompletion::Finished)
        ));
        engine.stop();
        assert!(engine.completion().is_none());
    }

    fn device(id: &str, name: &str) -> AudioDevice {
        AudioDevice {
            id: id.into(),
            name: name.into(),
            is_default: false,
            is_virtual: is_virtual_name(name),
        }
    }

    #[test]
    fn vb_cable_standard_input_is_preferred_over_16_channel_input() {
        let multichannel = device("16ch", "CABLE In 16ch (VB-Audio Virtual Cable)");
        let standard = device("stereo", "2- CABLE Input (VB-Audio Virtual Cable)");
        let physical = device("headphones", "Headphones");
        let outputs = vec![physical, multichannel, standard];
        let devices = AudioDevices {
            recommended_virtual_output: recommended_virtual_output(&outputs),
            outputs,
            ..AudioDevices::default()
        };
        assert_eq!(devices.virtual_output_for_chat(None), Some("stereo"));
        assert_eq!(
            devices.virtual_output_for_chat(Some("gone")),
            Some("stereo")
        );
        assert_eq!(devices.virtual_output_for_chat(Some("16ch")), Some("16ch"));
        assert_eq!(
            devices.virtual_output_for_chat(Some("headphones")),
            Some("stereo")
        );
    }

    #[test]
    fn ambiguous_virtual_outputs_are_left_for_manual_selection() {
        let first = device("one", "VoiceMeeter Input");
        let second = device("two", "VoiceMeeter Aux Input");
        assert_eq!(
            recommended_virtual_output(std::slice::from_ref(&first)).as_deref(),
            Some("one")
        );
        assert_eq!(recommended_virtual_output(&[first, second]), None);
        assert_eq!(
            recommended_virtual_output(&[device("local", "Headphones")]),
            None
        );
    }

    #[test]
    fn standard_vb_cable_capture_is_selected_for_discord_default() {
        let standard = device("stereo", "2- CABLE Output (VB-Audio Virtual Cable)");
        let multichannel = device("16ch", "CABLE Out 16ch (VB-Audio Virtual Cable)");
        let microphone = device("mic", "Physical Microphone");
        assert_eq!(
            recommended_chat_input(&[microphone, multichannel, standard]).as_deref(),
            Some("stereo")
        );
        assert_eq!(
            recommended_chat_input(&[device("mic", "Physical Microphone")]),
            None
        );
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "requires VB-CABLE installed on Windows"]
    fn detects_the_standard_vb_cable_endpoint_on_windows() {
        let devices = AudioEngine::list_devices().unwrap();
        let id = devices
            .virtual_output_for_chat(None)
            .expect("a VB-CABLE output");
        let selected = devices
            .outputs
            .iter()
            .find(|device| device.id == id)
            .unwrap();
        assert!(
            selected.name.to_ascii_lowercase().contains("cable input"),
            "{}",
            selected.name
        );
        let chat_input = devices
            .chat_input_for_default()
            .expect("the standard CABLE Output capture endpoint");
        let selected_input = devices
            .inputs
            .iter()
            .find(|device| device.id == chat_input)
            .unwrap();
        assert!(
            selected_input
                .name
                .to_ascii_lowercase()
                .contains("cable output"),
            "{}",
            selected_input.name
        );
    }
    #[test]
    fn sending_to_chat_requires_an_active_virtual_output() {
        assert_eq!(
            effective_mode(OutputMode::SoloOtros, false),
            OutputMode::SoloYo
        );
        assert_eq!(effective_mode(OutputMode::Todos, false), OutputMode::SoloYo);
        assert_eq!(
            effective_mode(OutputMode::SoloOtros, true),
            OutputMode::SoloOtros
        );
        assert_eq!(effective_mode(OutputMode::Todos, true), OutputMode::Todos);
    }

    #[test]
    fn todos_uses_the_same_gains_as_each_output_on_its_own() {
        let routing = Routing {
            mode: OutputMode::Todos,
            local_volume: 0.4,
            transmit_volume: 0.7,
        };
        let local = routing.effect_gain(false, &OutputMode::Todos);
        let chat = routing.effect_gain(true, &OutputMode::Todos);
        assert!(local > 0.0 && chat > 0.0);
        assert_eq!(routing.effect_gain(false, &OutputMode::SoloYo), local);
        assert_eq!(routing.effect_gain(true, &OutputMode::SoloYo), 0.0);
        assert_eq!(routing.effect_gain(false, &OutputMode::SoloOtros), 0.0);
        assert_eq!(routing.effect_gain(true, &OutputMode::SoloOtros), chat);
    }

    #[test]
    fn a_full_local_queue_does_not_block_chat_audio() {
        let config = StreamConfig {
            channels: 2,
            sample_rate: 1_000,
            buffer_size: cpal::BufferSize::Default,
        };
        let local = OutputRoute::new(config);
        let chat = OutputRoute::new(config);
        for index in 0..local.samples.capacity() {
            local.samples.force_push(QueuedSample {
                generation: 0,
                value: 0.1,
                frame_start: index % local.channels == 0,
            });
        }
        let sample_block = [0.4, 0.6, 0.5, 0.7];
        let outputs = [
            Some(OutputBlock {
                route: &local,
                samples: &sample_block,
            }),
            Some(OutputBlock {
                route: &chat,
                samples: &sample_block,
            }),
        ];
        let shared = AudioShared::new(&AudioSettings::default());
        assert!(push_outputs(&outputs, 0, &shared));
        let drain = |route: &OutputRoute| {
            std::iter::from_fn(|| route.samples.pop().map(|sample| sample.value))
                .collect::<Vec<_>>()
        };
        assert_eq!(drain(&chat), sample_block);
        let samples = drain(&local);
        assert_eq!(samples.len(), local.samples.capacity());
        assert_eq!(
            &samples[samples.len() - sample_block.len()..],
            &sample_block
        );
    }
    fn queued(generation: u64, value: f32, frame_start: bool) -> QueuedSample {
        QueuedSample {
            generation,
            value,
            frame_start,
        }
    }

    #[test]
    fn take_sample_skips_old_sounds_and_waits_for_the_next_one() {
        let queue = ArrayQueue::new(8);
        let mut pending = None;
        for sample in [
            queued(1, 0.1, true),
            queued(1, 0.2, false),
            queued(2, 0.3, true),
            queued(2, 0.4, false),
            queued(3, 0.5, true),
        ] {
            queue.push(sample).ok().unwrap();
        }
        assert_eq!(take_sample(&queue, &mut pending, 2, true), 0.3);
        assert_eq!(take_sample(&queue, &mut pending, 2, false), 0.4);
        assert_eq!(take_sample(&queue, &mut pending, 2, true), 0.0);
        assert_eq!(pending.map(|sample| sample.value), Some(0.5));
        assert_eq!(take_sample(&queue, &mut pending, 3, true), 0.5);
        assert_eq!(take_sample(&queue, &mut pending, 3, false), 0.0);
    }

    #[test]
    fn take_sample_realigns_frames_after_a_dropped_sample() {
        let queue = ArrayQueue::new(8);
        let mut pending = None;
        // The left sample of the first frame was dropped.
        for sample in [
            queued(1, -0.1, false),
            queued(1, 0.2, true),
            queued(1, -0.2, false),
        ] {
            queue.push(sample).ok().unwrap();
        }
        assert_eq!(take_sample(&queue, &mut pending, 1, true), 0.2);
        assert_eq!(take_sample(&queue, &mut pending, 1, false), -0.2);
        // The right sample of a frame was dropped.
        for sample in [
            queued(1, 0.3, true),
            queued(1, 0.4, true),
            queued(1, -0.4, false),
        ] {
            queue.push(sample).ok().unwrap();
        }
        assert_eq!(take_sample(&queue, &mut pending, 1, true), 0.3);
        assert_eq!(take_sample(&queue, &mut pending, 1, false), 0.0);
        assert_eq!(take_sample(&queue, &mut pending, 1, true), 0.4);
        assert_eq!(take_sample(&queue, &mut pending, 1, false), -0.4);
    }

    #[test]
    fn a_full_queue_never_swaps_channels() {
        // Left samples are positive and right samples negative, so a swap
        // shows up as a sign error in either channel.
        let queue = Arc::new(ArrayQueue::new(64));
        let producer = {
            let queue = queue.clone();
            thread::spawn(move || {
                for frame in 1..200_000_u32 {
                    let value = frame as f32;
                    queue.force_push(queued(1, value, true));
                    queue.force_push(queued(1, -value, false));
                }
            })
        };
        let mut pending = None;
        let mut frames = 0;
        while !producer.is_finished() || !queue.is_empty() || pending.is_some() {
            let left = take_sample(&queue, &mut pending, 1, true);
            let right = take_sample(&queue, &mut pending, 1, false);
            assert!(left >= 0.0 && right <= 0.0, "left {left}, right {right}");
            frames += usize::from(left != 0.0 && right != 0.0);
        }
        producer.join().unwrap();
        assert!(frames > 0);
    }

    #[test]
    fn a_new_sound_drops_delayed_audio_and_a_mode_switch_keeps_it() {
        let mut monitor = LocalMonitor::new(2, 1);
        monitor.configure(1, 2);
        assert_eq!(monitor.process(0.5), 0.0);
        assert_eq!(monitor.process(0.3), 0.0);
        assert_eq!(monitor.process(0.7), 0.5);
        monitor.configure(2, 2);
        assert_eq!(monitor.process(0.6), 0.0);
        // Leaving "Todos" during the sound must not skip what is delayed.
        monitor.configure(2, 0);
        assert_eq!(monitor.process(0.1), 0.0);
        assert_eq!(monitor.process(0.2), 0.6);
        assert_eq!(monitor.process(0.3), 0.1);
        monitor.configure(3, 0);
        assert_eq!(monitor.process(0.4), 0.4);
    }

    #[test]
    fn completion_waits_for_the_delayed_end_after_leaving_todos() {
        let config = StreamConfig {
            channels: 2,
            sample_rate: 48_000,
            buffer_size: cpal::BufferSize::Default,
        };
        // Starting mode, mode set halfway, whether the end is still delayed.
        for (start, end, delayed) in [
            (OutputMode::Todos, OutputMode::Todos, true),
            (OutputMode::Todos, OutputMode::SoloYo, true),
            (OutputMode::SoloYo, OutputMode::SoloYo, false),
        ] {
            let engine = AudioEngine::new(&AudioSettings::default());
            let local = OutputRoute::new(config);
            let chat = OutputRoute::new(config);
            *engine.shared.local_config.lock() = Some(local.clone());
            *engine.shared.virtual_config.lock() = Some(chat.clone());
            engine.set_output(start, 1.0, 1.0);
            engine.shared.generation.store(1, Ordering::SeqCst);
            engine.clock.lock().status = PlaybackStatus::Reproduciendo;
            let mut output =
                OutputCallback::new(config, false, &local, None, Some(chat.health.clone()));
            let mut block = [0.0_f32; 960];
            for index in 0..60 {
                if index == 30 {
                    engine.set_output(end.clone(), 1.0, 1.0);
                }
                for sample in 0..block.len() {
                    local.samples.force_push(queued(1, 0.5, sample % 2 == 0));
                }
                output.render(&engine.shared, &mut block);
            }
            engine.shared.decoded_generation.store(1, Ordering::SeqCst);
            assert_eq!(engine.completion().is_none(), delayed);
            if delayed {
                let drained = Instant::now() - Duration::from_millis(LOCAL_MONITOR_DELAY_MS);
                engine.clock.lock().drained_at = Some(drained);
                assert!(matches!(
                    engine.completion(),
                    Some(TrackCompletion::Finished)
                ));
            }
        }
    }

    #[test]
    fn a_delay_inserted_during_a_sound_fades_instead_of_clicking() {
        let delay = 8;
        let fade = 4;
        let mut monitor = LocalMonitor::new(delay, fade);
        monitor.configure(1, 0);
        assert_eq!(monitor.process(0.5), 0.5);
        monitor.configure(1, delay);
        let output: Vec<f32> = (0..40)
            .map(|_| {
                monitor.configure(1, delay);
                monitor.process(0.5)
            })
            .collect();
        let largest_step = output
            .windows(2)
            .map(|pair| (pair[1] - pair[0]).abs())
            .fold(0.0_f32, f32::max);
        assert!(largest_step <= 0.5 / fade as f32 + 1e-6, "{output:?}");
        let silent = output.iter().filter(|sample| **sample == 0.0).count();
        assert_eq!(silent, delay, "{output:?}");
        assert_eq!(output.last(), Some(&0.5));

        // Going back before the fade-out ends restores the level smoothly.
        let mut monitor = LocalMonitor::new(delay, fade);
        monitor.configure(1, 0);
        monitor.configure(1, delay);
        let mut output = vec![monitor.process(0.5), monitor.process(0.5)];
        monitor.configure(1, 0);
        output.extend((0..6).map(|_| monitor.process(0.5)));
        assert!(output.iter().all(|sample| *sample > 0.0), "{output:?}");
        assert_eq!(output.last(), Some(&0.5));
    }

    #[test]
    fn effect_gain_changes_are_ramped_from_the_first_value() {
        let mut gain = GainRamp::new(1000);
        assert_eq!(gain.next(0.8), 0.8);
        let steps: Vec<f32> = (0..12).map(|_| gain.next(0.0)).collect();
        assert!((steps[0] - 0.7).abs() < 1e-6, "{steps:?}");
        assert!(steps.windows(2).all(|pair| pair[1] <= pair[0]));
        assert_eq!(steps[8..], [0.0; 4]);
        assert_eq!(gain.next(0.0), 0.0);
    }
}
