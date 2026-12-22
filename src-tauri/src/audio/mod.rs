use crate::models::{
    AudioDevice, AudioDevices, AudioSettings, OutputMode, PlaybackState, PlaybackStatus, SoundTrim,
};
use crate::perf_log;
use anyhow::{Context, Result, bail};
use cpal::{
    ErrorKind, FromSample, Sample, SampleFormat, SizedSample, Stream, StreamConfig,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};
use crossbeam_queue::ArrayQueue;
use parking_lot::Mutex;

mod limiter;
mod resample;
use limiter::Limiter;
pub(crate) use resample::StereoDownmix;
use resample::TrackResampler;
use std::{
    collections::VecDeque,
    fs::File,
    path::{Path, PathBuf},
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
use symphonia::core::{
    codecs::{audio::AudioDecoderOptions, registry::CodecRegistry},
    common::Tier,
    errors::Error as SymphoniaError,
    formats::{FormatOptions, FormatReader, SeekMode, SeekTo, TrackType, probe::Hint},
    io::MediaSourceStream,
    meta::MetadataOptions,
    packet::Packet,
    units::Time,
};

const QUEUE_MILLIS: usize = 350;
const TARGET_QUEUE_MILLIS: usize = 175;
const LOCAL_MONITOR_DELAY_MS: u64 = 160;
/// Time a full-scale change of the effect gain takes, so a mode or volume
/// change during playback does not step the waveform.
const GAIN_RAMP_MS: f32 = 10.0;
/// Fade around the local delay inserted when a sound starts reaching the chat.
const MONITOR_FADE_MS: f32 = 5.0;

#[derive(Clone)]
struct Routing {
    mode: OutputMode,
    local_volume: f32,
    transmit_volume: f32,
}

#[derive(Clone)]
struct OutputRoute {
    rate: u32,
    channels: usize,
    health: Arc<StreamHealth>,
    samples: Arc<ArrayQueue<QueuedSample>>,
}

#[derive(Clone, Copy)]
struct QueuedSample {
    generation: u64,
    value: f32,
    /// Marks the first channel of a frame. A full queue drops samples one at
    /// a time while the device takes them, so the callback uses this mark to
    /// find the next frame instead of swapping channels.
    frame_start: bool,
}

struct AtomicRouting {
    mode: AtomicU8,
    local: AtomicU32,
    chat: AtomicU32,
}

impl AtomicRouting {
    fn new(settings: &AudioSettings) -> Self {
        let routing = Self {
            mode: AtomicU8::default(),
            local: AtomicU32::default(),
            chat: AtomicU32::default(),
        };
        routing.store(Routing::from_settings(settings));
        routing
    }

    fn store(&self, routing: Routing) {
        self.local
            .store(routing.local_volume.to_bits(), Ordering::Relaxed);
        self.chat
            .store(routing.transmit_volume.to_bits(), Ordering::Relaxed);
        self.mode.store(
            match routing.mode {
                OutputMode::SoloYo => 0,
                OutputMode::SoloOtros => 1,
                OutputMode::Todos => 2,
            },
            Ordering::Release,
        );
    }

    fn mode(&self) -> OutputMode {
        match self.mode.load(Ordering::Acquire) {
            0 => OutputMode::SoloYo,
            1 => OutputMode::SoloOtros,
            _ => OutputMode::Todos,
        }
    }

    fn load(&self) -> Routing {
        Routing {
            mode: self.mode(),
            local_volume: f32::from_bits(self.local.load(Ordering::Relaxed)),
            transmit_volume: f32::from_bits(self.chat.load(Ordering::Relaxed)),
        }
    }
}

struct Microphone {
    samples: ArrayQueue<f32>,
    rate: usize,
    largest_block: AtomicUsize,
    dropped: AtomicUsize,
    captured: AtomicUsize,
}

const MIC_TARGET_MS: usize = 30;
const MIC_HEADROOM_MS: usize = 90;
const MIC_CAPACITY_MS: usize = 500;
const MIC_MAX_ADJUST: f64 = 0.01;
/// Time over which the drift control spreads a queue error.
const MIC_CORRECTION_SECONDS: f64 = 0.5;
/// Share of the remaining change applied to the rate adjustment each block.
const MIC_ADJUST_SMOOTHING: f64 = 0.25;
/// Share of the remaining change applied to the clock skew estimate.
const MIC_SKEW_SMOOTHING: f64 = 0.5;
/// Hardware packets longer than this get the skew bias below.
const MIC_LARGE_PACKET_MS: usize = 10;
/// Part of a large packet by which the target moves against the clock skew.
const MIC_SKEW_BIAS: f64 = 0.45;

impl Microphone {
    fn new(rate: u32) -> Self {
        let rate = rate as usize;
        Self {
            samples: ArrayQueue::new((rate * MIC_CAPACITY_MS / 1000).max(1)),
            rate,
            largest_block: AtomicUsize::default(),
            dropped: AtomicUsize::default(),
            captured: AtomicUsize::default(),
        }
    }
}

#[derive(Default)]
struct MicCursor {
    ratio: f64,
    adjustment: f64,
    clock_skew: f64,
    previous_capture: Option<usize>,
    largest_output: usize,
    started: bool,
    /// Follows the clock drift at equal rates. The drift control keeps the
    /// read position between two input samples, where a linear
    /// interpolation dulls the voice.
    nearby: resample::MicNearby,
    sinc: Option<resample::MicSinc>,
}

impl MicCursor {
    fn with_rates(in_rate: usize, out_rate: u32) -> Self {
        Self {
            sinc: (in_rate != out_rate as usize).then(|| resample::MicSinc::new(in_rate, out_rate)),
            ..Self::default()
        }
    }

    fn prepare(&mut self, mic: &Microphone, output_frames: usize, nominal: f64) {
        let output_block = (output_frames as f64 * nominal).ceil() as usize;
        // A device that varies its block size keeps a stable target.
        self.largest_output = self.largest_output.max(output_block);
        let largest = mic
            .largest_block
            .load(Ordering::Relaxed)
            .max(self.largest_output);
        let capacity = mic.samples.capacity();
        let target = (mic.rate * MIC_TARGET_MS / 1_000)
            .max(2 * largest)
            .min(capacity.saturating_sub(1).max(1));
        let maximum = target.saturating_add((mic.rate * MIC_HEADROOM_MS / 1_000).max(2 * largest));
        let mut available = mic.samples.len() + self.buffered();
        if available > maximum {
            self.reset();
            for _ in 0..mic.samples.len().saturating_sub(target) {
                if mic.samples.pop().is_some() {
                    mic.dropped.fetch_add(1, Ordering::Relaxed);
                }
            }
            available = mic.samples.len();
        }
        if !self.started && available >= target {
            self.started = true;
        }
        // For large hardware packets, center the excursion from a missed or
        // doubled packet around the target. Regular packets leave this bias alone.
        let captured = mic.captured.load(Ordering::Relaxed);
        if let Some(previous) = self.previous_capture.replace(captured) {
            let difference = captured.wrapping_sub(previous) as f64 - output_block as f64;
            if difference.abs() >= largest as f64 * 0.5 {
                self.clock_skew += MIC_SKEW_SMOOTHING * (difference.signum() - self.clock_skew);
            }
        }
        let bias = if largest * 1_000 > mic.rate * MIC_LARGE_PACKET_MS {
            -MIC_SKEW_BIAS * largest as f64 * self.clock_skew
        } else {
            0.0
        };
        let error = available as f64 - (target as f64 + output_block as f64 + bias);
        if self.started {
            let desired = (error / (mic.rate as f64 * MIC_CORRECTION_SECONDS))
                .clamp(-MIC_MAX_ADJUST, MIC_MAX_ADJUST);
            self.adjustment += MIC_ADJUST_SMOOTHING * (desired - self.adjustment);
        }
        self.ratio = nominal * (1.0 + self.adjustment);
    }

    fn reset(&mut self) {
        self.started = false;
        self.nearby.reset();
        if let Some(filter) = self.sinc.as_mut() {
            filter.reset();
        }
    }

    fn render(&mut self, queue: &ArrayQueue<f32>) -> f32 {
        if !self.started {
            return 0.0;
        }
        let ratio = self.ratio.max(0.01);
        let frame = match self.sinc.as_mut() {
            Some(filter) => filter.next(queue, ratio),
            None => self.nearby.next(queue, ratio),
        };
        if let Some(frame) = frame {
            return frame;
        }
        self.reset();
        0.0
    }

    fn buffered(&self) -> usize {
        self.sinc
            .as_ref()
            .map_or_else(|| self.nearby.buffered(), resample::MicSinc::buffered)
    }
}

const STREAM_ACTIVE: u8 = 0;
const STREAM_FAILED: u8 = 1;
const STREAM_FAILURE_TAKEN: u8 = 2;

#[derive(Default)]
struct StreamHealth(AtomicU8);

impl StreamHealth {
    fn is_active(&self) -> bool {
        self.0.load(Ordering::Relaxed) == STREAM_ACTIVE
    }

    fn fail(&self) {
        let _ = self.0.compare_exchange(
            STREAM_ACTIVE,
            STREAM_FAILED,
            Ordering::Release,
            Ordering::Relaxed,
        );
    }

    fn take_failure(&self) -> bool {
        self.0
            .compare_exchange(
                STREAM_FAILED,
                STREAM_FAILURE_TAKEN,
                Ordering::AcqRel,
                Ordering::Relaxed,
            )
            .is_ok()
    }
}

impl OutputRoute {
    fn new(config: StreamConfig) -> Self {
        Self {
            rate: config.sample_rate,
            channels: config.channels as usize,
            health: Arc::new(StreamHealth::default()),
            samples: Arc::new(ArrayQueue::new(
                ((config.sample_rate as usize * QUEUE_MILLIS / 1000) * config.channels as usize)
                    .max(1),
            )),
        }
    }

    fn is_active(&self) -> bool {
        self.health.is_active()
    }
}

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

    pub fn list_devices() -> Result<AudioDevices> {
        let host = cpal::default_host();
        let default_input = host
            .default_input_device()
            .and_then(|device| device.id().ok())
            .map(|id| id.to_string());
        let default_output = host
            .default_output_device()
            .and_then(|device| device.id().ok())
            .map(|id| id.to_string());
        let inputs = host
            .input_devices()?
            .filter_map(|device| describe_device(device, default_input.as_deref()))
            .collect::<Vec<_>>();
        let outputs = host
            .output_devices()?
            .filter_map(|device| describe_device(device, default_output.as_deref()))
            .collect::<Vec<_>>();
        let virtual_available = outputs.iter().any(|device| device.is_virtual);
        let recommended_virtual_output = recommended_virtual_output(&outputs);
        let recommended_chat_input = recommended_chat_input(&inputs);
        Ok(AudioDevices {
            inputs,
            outputs,
            virtual_available,
            recommended_virtual_output,
            recommended_chat_input,
        })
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

impl Routing {
    fn from_settings(settings: &AudioSettings) -> Self {
        Self {
            mode: settings.output_mode.clone(),
            local_volume: settings.local_volume.clamp(0.0, 1.0),
            transmit_volume: settings.transmit_volume.clamp(0.0, 1.0),
        }
    }

    fn effect_gain(&self, virtual_output: bool, mode: &OutputMode) -> f32 {
        match (mode, virtual_output) {
            (OutputMode::SoloYo, true) | (OutputMode::SoloOtros, false) => 0.0,
            (_, true) => self.transmit_volume,
            (_, false) => self.local_volume,
        }
    }
}

fn effective_mode(mode: OutputMode, virtual_active: bool) -> OutputMode {
    if virtual_active {
        mode
    } else {
        OutputMode::SoloYo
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

fn describe_device(device: cpal::Device, default_id: Option<&str>) -> Option<AudioDevice> {
    let id = device.id().ok()?.to_string();
    let name = device.description().ok()?.name().to_owned();
    Some(AudioDevice {
        is_default: default_id == Some(id.as_str()),
        is_virtual: is_virtual_name(&name),
        id,
        name,
    })
}

fn is_virtual_name(name: &str) -> bool {
    let lower = name.to_lowercase();
    [
        "cable input",
        "cable output",
        "vb-audio",
        "voicemeeter",
        "virtual audio cable",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

fn recommended_virtual_output(outputs: &[AudioDevice]) -> Option<String> {
    let mut virtual_outputs = outputs.iter().filter(|device| device.is_virtual);
    let first = virtual_outputs.next()?;
    if virtual_outputs.next().is_none() {
        return Some(first.id.clone());
    }

    let mut standard = outputs.iter().filter(|device| {
        if !device.is_virtual {
            return false;
        }
        endpoint_base_label(&device.name).eq_ignore_ascii_case("CABLE Input")
    });
    let candidate = standard.next()?;
    standard.next().is_none().then(|| candidate.id.clone())
}

fn recommended_chat_input(inputs: &[AudioDevice]) -> Option<String> {
    let mut standard = inputs.iter().filter(|device| {
        device.is_virtual && endpoint_base_label(&device.name).eq_ignore_ascii_case("CABLE Output")
    });
    let candidate = standard.next()?;
    standard.next().is_none().then(|| candidate.id.clone())
}

fn endpoint_base_label(name: &str) -> &str {
    let label = name.split(" (").next().unwrap_or_default().trim();
    label
        .split_once("- ")
        .filter(|(prefix, _)| prefix.chars().all(|character| character.is_ascii_digit()))
        .map_or(label, |(_, suffix)| suffix)
}

fn is_virtual_device(device: &cpal::Device) -> bool {
    device
        .description()
        .is_ok_and(|description| is_virtual_name(description.name()))
}

fn physical_device(host: &cpal::Host, id: Option<&str>, input: bool) -> Option<cpal::Device> {
    if let Some(id) = id {
        return resolve_device(host, Some(id), input).filter(|device| !is_virtual_device(device));
    }
    // Pin the current physical default. WASAPI streams opened on the default
    // wrapper could later reroute to the cable when the system default changes.
    let default = resolve_device(host, None, input).and_then(|device| device.id().ok());
    if let Some(device) = default
        .and_then(|id| host.device_by_id(&id))
        .filter(|device| !is_virtual_device(device))
    {
        return Some(device);
    }
    // Windows can promote a newly installed cable to the default device.
    if input {
        host.input_devices()
            .ok()?
            .find(|device| !is_virtual_device(device))
    } else {
        host.output_devices()
            .ok()?
            .find(|device| !is_virtual_device(device))
    }
}

fn resolve_device(host: &cpal::Host, id: Option<&str>, input: bool) -> Option<cpal::Device> {
    if let Some(id) = id {
        return id
            .parse()
            .ok()
            .and_then(|device_id| host.device_by_id(&device_id));
    }
    if input {
        host.default_input_device()
    } else {
        host.default_output_device()
    }
}

fn build_input(
    device: &cpal::Device,
    config: StreamConfig,
    format: SampleFormat,
    shared: Arc<AudioShared>,
    health: Arc<StreamHealth>,
    microphone: Arc<Microphone>,
) -> Result<Stream> {
    match format {
        SampleFormat::F32 => build_input_typed::<f32>(device, config, shared, health, microphone),
        SampleFormat::I16 => build_input_typed::<i16>(device, config, shared, health, microphone),
        SampleFormat::U16 => build_input_typed::<u16>(device, config, shared, health, microphone),
        other => bail!(
            "El formato de micrófono {other} todavía no está soportado; elegí el formato compartido de Windows"
        ),
    }
}

fn build_input_typed<T>(
    device: &cpal::Device,
    config: StreamConfig,
    shared: Arc<AudioShared>,
    health: Arc<StreamHealth>,
    microphone: Arc<Microphone>,
) -> Result<Stream>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let channels = config.channels as usize;
    let rate = config.sample_rate as usize;
    let error_shared = shared;
    let trace = perf_log::current();
    Ok(device.build_input_stream(
        config,
        move |data: &[T], _| {
            let started = trace.map(|_| Instant::now());
            capture_microphone(&microphone, data, channels);
            if let Some((trace, started)) = trace.zip(started) {
                trace.input.record(started.elapsed());
                trace.input_block_us.store(
                    (data.len() / channels.max(1)) as u64 * 1_000_000 / rate.max(1) as u64,
                    Ordering::Relaxed,
                );
            }
        },
        move |error| {
            stream_failed(&error_shared, &health, "El micrófono", error);
        },
        None,
    )?)
}

#[inline]
fn capture_microphone<T>(microphone: &Microphone, data: &[T], channels: usize)
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let frames = data.len().div_ceil(channels);
    microphone
        .largest_block
        .fetch_max(frames, Ordering::Relaxed);
    for frame in data.chunks(channels) {
        let mono = frame
            .iter()
            .fold(0.0, |sum, sample| sum + f32::from_sample(*sample))
            / channels.max(1) as f32;
        if microphone.samples.force_push(mono).is_some() {
            microphone.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }
    microphone.captured.fetch_add(frames, Ordering::Relaxed);
}

fn build_output(
    device: &cpal::Device,
    config: StreamConfig,
    format: SampleFormat,
    shared: Arc<AudioShared>,
    health: Arc<StreamHealth>,
    output: OutputCallback,
) -> Result<Stream> {
    match format {
        SampleFormat::F32 => build_output_typed::<f32>(device, config, shared, health, output),
        SampleFormat::I16 => build_output_typed::<i16>(device, config, shared, health, output),
        SampleFormat::U16 => build_output_typed::<u16>(device, config, shared, health, output),
        other => bail!(
            "El formato de salida {other} todavía no está soportado; elegí el formato compartido de Windows"
        ),
    }
}

fn build_output_typed<T>(
    device: &cpal::Device,
    config: StreamConfig,
    shared: Arc<AudioShared>,
    health: Arc<StreamHealth>,
    mut output: OutputCallback,
) -> Result<Stream>
where
    T: SizedSample + FromSample<f32>,
{
    let virtual_output = output.virtual_output;
    let callback_shared = shared.clone();
    let error_shared = shared.clone();
    let output_health = health.clone();
    let trace = perf_log::current();
    Ok(device.build_output_stream(
        config,
        move |data: &mut [T], _| {
            if !output_health.is_active() {
                data.fill(T::from_sample(0.0));
                return;
            }
            if let Some(trace) = trace {
                let started = Instant::now();
                let mut observation = OutputObservation::default();
                output.render_observed(&callback_shared, data, Some(&mut observation));
                let elapsed = started.elapsed();
                let block_us =
                    ((data.len() / output.channels) as f64 / output.out_rate * 1_000_000.0) as u64;
                if virtual_output {
                    trace.chat.record(elapsed);
                    trace.chat_block_us.store(block_us, Ordering::Relaxed);
                    trace.chat_queue.record(observation.sound_frames);
                    trace.mic_queue.record(observation.mic_frames);
                    trace.mic_delay_us.record(observation.mic_delay_us);
                    trace
                        .mic_short
                        .fetch_add(u64::from(observation.mic_short), Ordering::Relaxed);
                } else {
                    trace.local.record(elapsed);
                    trace.local_block_us.store(block_us, Ordering::Relaxed);
                    trace.local_queue.record(observation.sound_frames);
                }
                if observation.sound_short
                    && trace.track.load(Ordering::Relaxed) == observation.generation
                {
                    trace.sound_short.fetch_add(1, Ordering::Relaxed);
                }
                if observation.played {
                    trace.played(observation.generation);
                }
            } else {
                output.render(&callback_shared, data);
            }
        },
        move |error| {
            let label = if virtual_output {
                "La salida de chat"
            } else {
                "La salida local"
            };
            stream_failed(&error_shared, &health, label, error);
        },
        None,
    )?)
}

struct OutputCallback {
    channels: usize,
    out_rate: f64,
    virtual_output: bool,
    microphone: Option<Arc<Microphone>>,
    mic: MicCursor,
    track: Arc<ArrayQueue<QueuedSample>>,
    pending: Option<QueuedSample>,
    chat_health: Option<Arc<StreamHealth>>,
    monitor: LocalMonitor,
    delay_samples: usize,
    gain: GainRamp,
    chat_mix: Option<(Limiter, Box<[f32]>)>,
}

#[derive(Default)]
struct OutputObservation {
    generation: u64,
    sound_frames: usize,
    sound_short: bool,
    mic_frames: usize,
    mic_delay_us: usize,
    mic_short: bool,
    played: bool,
}

impl OutputCallback {
    fn new(
        config: StreamConfig,
        virtual_output: bool,
        route: &OutputRoute,
        microphone: Option<Arc<Microphone>>,
        chat_health: Option<Arc<StreamHealth>>,
    ) -> Self {
        let channels = config.channels as usize;
        let delay_samples =
            (config.sample_rate as usize * LOCAL_MONITOR_DELAY_MS as usize / 1000) * channels;
        let mic = microphone.as_ref().map_or_else(MicCursor::default, |mic| {
            MicCursor::with_rates(mic.rate, config.sample_rate)
        });
        Self {
            channels,
            out_rate: config.sample_rate as f64,
            virtual_output,
            microphone,
            mic,
            track: route.samples.clone(),
            pending: None,
            chat_health,
            monitor: LocalMonitor::new(
                delay_samples,
                (config.sample_rate as f32 * MONITOR_FADE_MS / 1000.0) as usize * channels,
            ),
            delay_samples,
            gain: GainRamp::new(config.sample_rate),
            chat_mix: virtual_output.then(|| {
                (
                    Limiter::new(config.sample_rate),
                    vec![0.0; channels].into_boxed_slice(),
                )
            }),
        }
    }

    #[inline]
    fn render<T>(&mut self, shared: &AudioShared, data: &mut [T])
    where
        T: SizedSample + FromSample<f32>,
    {
        self.render_observed(shared, data, None);
    }

    #[inline]
    fn render_observed<T>(
        &mut self,
        shared: &AudioShared,
        data: &mut [T],
        observation: Option<&mut OutputObservation>,
    ) where
        T: SizedSample + FromSample<f32>,
    {
        let Self {
            channels,
            out_rate,
            virtual_output,
            delay_samples,
            ..
        } = *self;
        let paused = shared.paused.load(Ordering::Relaxed);
        let routing = shared.routing.load();
        let chat_active = self
            .chat_health
            .as_ref()
            .is_some_and(|health| health.is_active());
        let mode = effective_mode(routing.mode.clone(), chat_active);
        let target_gain = routing.effect_gain(virtual_output, &mode);
        // Let the cable deliver each sample before the speakers can play
        // it and make it part of a voice client's echo reference.
        let monitor_samples = if !virtual_output && mode == OutputMode::Todos {
            delay_samples
        } else {
            0
        };
        let generation = shared.generation.load(Ordering::SeqCst);
        self.monitor.configure(generation, monitor_samples);
        let mic_rate = self
            .microphone
            .as_ref()
            .map_or(out_rate, |mic| mic.rate as f64);
        if let Some(mic) = self.microphone.as_ref() {
            self.mic
                .prepare(mic, data.len().div_ceil(channels), mic_rate / out_rate);
        }
        if let Some(observation) = observation {
            let sound_frames = self.track.len() / channels;
            let frames = data.len().div_ceil(channels);
            let mic_frames = self
                .microphone
                .as_ref()
                .map_or(0, |mic| mic.samples.len() + self.mic.buffered());
            let audible_route = !paused && target_gain > 0.0 && monitor_samples == 0;
            *observation = OutputObservation {
                generation,
                sound_frames,
                sound_short: !paused
                    && target_gain > 0.0
                    && sound_frames < frames
                    && shared.decoded_generation.load(Ordering::Relaxed) < generation
                    && shared.failed_generation.load(Ordering::Relaxed) < generation,
                mic_frames,
                mic_delay_us: (mic_frames as f64 / mic_rate.max(1.0) * 1_000_000.0) as usize,
                mic_short: virtual_output
                    && mic_frames <= (frames as f64 * mic_rate / out_rate) as usize,
                played: audible_route && sound_frames > 0,
            };
        }
        for frame in data.chunks_mut(channels) {
            let gain = self.gain.next(target_gain);
            let voice = self
                .microphone
                .as_ref()
                .map_or(0.0, |mic| self.mic.render(&mic.samples));
            let mut effect = |channel: usize| {
                if paused || shared.generation.load(Ordering::Relaxed) != generation {
                    0.0
                } else {
                    self.monitor.process(take_sample(
                        &self.track,
                        &mut self.pending,
                        generation,
                        channel == 0,
                    ))
                }
            };
            if let Some((limiter, mix)) = self.chat_mix.as_mut() {
                let mix = &mut mix[..frame.len()];
                for (channel, sample) in mix.iter_mut().enumerate() {
                    *sample = voice + effect(channel) * gain;
                }
                limiter.process(mix);
                for (sample, mixed) in frame.iter_mut().zip(mix) {
                    *sample = T::from_sample(mixed.clamp(-1.0, 1.0));
                }
            } else {
                for (channel, sample) in frame.iter_mut().enumerate() {
                    *sample = T::from_sample((effect(channel) * gain).clamp(-1.0, 1.0));
                }
            }
        }
        if !virtual_output {
            shared
                .local_delayed
                .store(self.monitor.is_delayed(), Ordering::Relaxed);
        }
    }
}

fn take_sample(
    queue: &ArrayQueue<QueuedSample>,
    pending: &mut Option<QueuedSample>,
    generation: u64,
    frame_start: bool,
) -> f32 {
    while let Some(sample) = pending.take().or_else(|| queue.pop()) {
        if sample.generation > generation {
            *pending = Some(sample);
            break;
        }
        if sample.generation < generation {
            continue;
        }
        if sample.frame_start == frame_start {
            return sample.value;
        }
        if sample.frame_start {
            // The rest of this frame was dropped; keep the next frame whole.
            *pending = Some(sample);
            break;
        }
        // The start of this frame was dropped; skip what is left of it.
    }
    0.0
}

/// Moves the effect gain toward its target at a limited rate. The first
/// block starts at the target, so a steady gain renders exactly as before.
struct GainRamp {
    value: Option<f32>,
    step: f32,
}

impl GainRamp {
    fn new(sample_rate: u32) -> Self {
        Self {
            value: None,
            step: 1.0 / (sample_rate as f32 * GAIN_RAMP_MS / 1000.0).max(1.0),
        }
    }

    #[inline]
    fn next(&mut self, target: f32) -> f32 {
        let value = self.value.map_or(target, |value| {
            value + (target - value).clamp(-self.step, self.step)
        });
        self.value = Some(value);
        value
    }
}

/// Delays the local copy of a sound while it also reaches the chat.
struct LocalMonitor {
    delay: VecDeque<f32>,
    generation: u64,
    /// Level change per sample of the fades around an inserted delay.
    fade_step: f32,
    /// Delay requested during a sound, inserted once the output faded out.
    pending: Option<usize>,
    /// Level of the output, lowered before a pending delay is inserted.
    level: f32,
    /// Level of the samples that enter a delay inserted during a sound.
    entry: f32,
}

impl LocalMonitor {
    fn new(capacity: usize, fade_samples: usize) -> Self {
        Self {
            delay: VecDeque::with_capacity(capacity),
            generation: 0,
            fade_step: 1.0 / fade_samples.max(1) as f32,
            pending: None,
            level: 1.0,
            entry: 1.0,
        }
    }

    fn configure(&mut self, generation: u64, samples: usize) {
        if self.generation != generation {
            self.delay.clear();
            self.delay
                .extend(std::iter::repeat_n(0.0, samples.min(self.delay.capacity())));
            self.generation = generation;
            self.pending = None;
            self.level = 1.0;
            self.entry = 1.0;
        } else if samples > self.delay.len() {
            self.pending = Some(samples);
        } else {
            // Dropping the delay during a sound would skip the audio it holds,
            // so it stays until the next sound. This also cancels an insertion
            // that has not happened yet.
            self.pending = None;
        }
    }

    fn is_delayed(&self) -> bool {
        !self.delay.is_empty()
    }

    #[inline]
    fn process(&mut self, sample: f32) -> f32 {
        let output = match self.delay.pop_front() {
            Some(delayed) => {
                self.entry = (self.entry + self.fade_step).min(1.0);
                self.delay.push_back(sample * self.entry);
                delayed
            }
            None => sample,
        } * self.level;
        if let Some(samples) = self.pending {
            self.level = (self.level - self.fade_step).max(0.0);
            if self.level == 0.0 {
                // The delay starts silent and its first samples fade in.
                self.delay.clear();
                self.delay
                    .extend(std::iter::repeat_n(0.0, samples.min(self.delay.capacity())));
                self.pending = None;
                self.level = 1.0;
                self.entry = 0.0;
            }
        } else {
            self.level = (self.level + self.fade_step).min(1.0);
        }
        output
    }
}

fn stream_failed(
    shared: &AudioShared,
    health: &StreamHealth,
    label: &'static str,
    error: cpal::Error,
) {
    if error.kind() == ErrorKind::Xrun
        && let Some(trace) = perf_log::current()
    {
        trace.xruns.fetch_add(1, Ordering::Relaxed);
    }
    if matches!(
        error.kind(),
        ErrorKind::Xrun | ErrorKind::DeviceChanged | ErrorKind::RealtimeDenied
    ) {
        return;
    }
    shared.stream_errors.force_push((label, error.kind()));
    health.fail();
}

#[cfg(test)]
mod performance_tests;

fn decode_into_queues(
    path: &Path,
    start_ms: u64,
    trim: Option<SoundTrim>,
    gain: f32,
    generation: u64,
    shared: &AudioShared,
) -> Result<()> {
    let mut format = open_audio(path, FormatOptions::default().prebuild_seek_index(true))?;
    let source_start = start_ms.saturating_add(trim.map_or(0, |trim| trim.start_ms));
    let track = format
        .default_track(TrackType::Audio)
        .context("No hay pista de audio")?
        .clone();
    let params = track
        .codec_params
        .as_ref()
        .and_then(|params| params.audio())
        .context("Faltan parámetros de audio")?;
    let mut decoder = codecs()
        .make_audio_decoder(params, &AudioDecoderOptions::default())
        .context("No se pudo crear el decodificador")?;
    if source_start > 0
        && let Some(time) = Time::try_from_secs_f64(source_start as f64 / 1000.0)
    {
        let _ = format.seek(
            SeekMode::Accurate,
            SeekTo::Time {
                time,
                track_id: Some(track.id),
            },
        );
        decoder.reset();
    }
    let routes = [
        shared.local_config.lock().clone(),
        shared.virtual_config.lock().clone(),
    ];
    let mut resamplers: [Option<TrackResampler>; 2] = [None, None];
    let mut samples = Vec::<f32>::new();
    let mut decoded_audio = false;
    let mut packets = Packets::new(format.as_mut());
    loop {
        if shared.generation.load(Ordering::SeqCst) != generation {
            return Ok(());
        }
        if shared.paused.load(Ordering::Relaxed) {
            thread::sleep(Duration::from_millis(8));
            continue;
        }
        let packet = match packets.next_packet() {
            Ok(Some(packet)) => packet,
            Ok(None) => break,
            Err(SymphoniaError::ResetRequired) => bail!("La pista cambió mientras se decodificaba"),
            Err(error) => return Err(error.into()),
        };
        if packet.track_id != track.id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(decoded) => decoded,
            Err(SymphoniaError::DecodeError(_)) | Err(SymphoniaError::IoError(_)) => continue,
            Err(error) => return Err(error.into()),
        };
        let spec = decoded.spec();
        let in_rate = spec.rate();
        let layout = spec.channels();
        let in_channels = layout.count();
        samples.clear();
        decoded.copy_to_vec_interleaved(&mut samples);
        let mut reached_end = false;
        let samples = if let Some(trim) = trim {
            let packet_seconds = track
                .time_base
                .context("El formato no informa marcas de tiempo para recortar")?
                .calc_time_saturating(packet.pts)
                .as_secs_f64();
            let frames = samples.len() / in_channels;
            let boundary = |ms: u64| {
                ((ms as f64 / 1_000.0 - packet_seconds) * f64::from(in_rate) - 1e-6)
                    .ceil()
                    .max(0.0) as usize
            };
            let first = boundary(source_start).min(frames);
            let end = boundary(trim.end_ms);
            reached_end = end <= frames;
            &mut samples[first.min(end) * in_channels..end.min(frames) * in_channels]
        } else {
            samples.as_mut_slice()
        };
        if gain != 1.0 {
            for sample in samples.iter_mut() {
                *sample *= gain;
            }
        }
        decoded_audio |= !samples.is_empty();
        for (route, previous) in routes.iter().zip(&mut resamplers) {
            let Some(route) = route else { continue };
            if !previous
                .as_ref()
                .is_some_and(|sinc| sinc.matches(in_rate, route.rate, route.channels, layout))
            {
                *previous = Some(TrackResampler::new(
                    in_rate,
                    route.rate,
                    route.channels,
                    layout,
                )?);
            }
            previous.as_mut().unwrap().push(samples)?;
        }
        if !push_resampled(&routes, &resamplers, generation, shared) {
            if shared.generation.load(Ordering::SeqCst) == generation {
                bail!("La salida de audio dejó de estar disponible");
            }
            return Ok(());
        }
        if reached_end {
            break;
        }
    }
    if !decoded_audio && start_ms == 0 {
        bail!("El archivo no contiene audio reproducible");
    }
    for resampler in resamplers.iter_mut().flatten() {
        resampler.finish()?;
    }
    push_resampled(&routes, &resamplers, generation, shared);
    Ok(())
}

/// Symphonia's built-in decoders plus the pure-Rust Opus decoder used by
/// Ogg Opus and WebM files. Opus stays at the fallback tier so a first-party
/// Symphonia decoder would take precedence if it is enabled later.
pub(crate) fn codecs() -> &'static CodecRegistry {
    static CODECS: OnceLock<CodecRegistry> = OnceLock::new();
    CODECS.get_or_init(|| {
        let mut registry = CodecRegistry::new();
        symphonia::default::register_enabled_codecs(&mut registry);
        registry.register_audio_decoder_at_tier::<symphonia_opus::OpusDecoder>(Tier::Fallback);
        registry
    })
}

/// Reads the packets of one file. Some files end without their closing
/// marker: WhatsApp saves voice notes whose last Ogg page lacks the
/// end-of-stream flag, and a WAV file may be cut short. Once a packet was
/// read, running out of data is their normal end.
pub(crate) struct Packets<'a> {
    format: &'a mut dyn FormatReader,
    read_any: bool,
}

impl<'a> Packets<'a> {
    pub(crate) fn new(format: &'a mut dyn FormatReader) -> Self {
        Self {
            format,
            read_any: false,
        }
    }

    pub(crate) fn next_packet(&mut self) -> symphonia::core::errors::Result<Option<Packet>> {
        match self.format.next_packet() {
            Err(SymphoniaError::IoError(error))
                if self.read_any && error.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                Ok(None)
            }
            result => {
                self.read_any |= matches!(result, Ok(Some(_)));
                result
            }
        }
    }
}

pub(crate) fn open_audio(path: &Path, options: FormatOptions) -> Result<Box<dyn FormatReader>> {
    let source = File::open(path).context("No se pudo abrir el archivo")?;
    let stream = MediaSourceStream::new(Box::new(source), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(std::ffi::OsStr::to_str) {
        hint.with_extension(ext);
    }
    symphonia::default::get_probe()
        .probe(&hint, stream, options, MetadataOptions::default())
        .context("Formato de audio no compatible")
}

/// Copies the Opus fixture without the end-of-stream flag on its last page,
/// as WhatsApp saves some voice notes.
#[cfg(test)]
pub(crate) fn write_ogg_without_end_flag(path: &Path) {
    let mut ogg =
        std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/opus-tone.ogg"))
            .unwrap();
    let last = ogg_pages(&ogg).pop().unwrap();
    assert_eq!(
        ogg[last.start + 5] & 0x04,
        0x04,
        "the fixture ends its stream"
    );
    ogg[last.start + 5] &= !0x04;
    set_ogg_crc(&mut ogg[last]);
    std::fs::write(path, ogg).unwrap();
}

/// Copies only the header pages of the Opus fixture: a file without audio.
#[cfg(test)]
pub(crate) fn write_ogg_without_packets(path: &Path) {
    let ogg =
        std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/opus-tone.ogg"))
            .unwrap();
    let headers = ogg_pages(&ogg)[1].end;
    std::fs::write(path, &ogg[..headers]).unwrap();
}

#[cfg(test)]
fn ogg_pages(ogg: &[u8]) -> Vec<std::ops::Range<usize>> {
    let mut pages = Vec::new();
    let mut start = 0;
    while start < ogg.len() {
        assert_eq!(&ogg[start..start + 4], b"OggS");
        let segments = usize::from(ogg[start + 26]);
        let table = &ogg[start + 27..start + 27 + segments];
        let end =
            start + 27 + segments + table.iter().map(|&size| usize::from(size)).sum::<usize>();
        pages.push(start..end);
        start = end;
    }
    pages
}

/// Writes the checksum of one Ogg page: CRC-32 with polynomial 0x04c11db7,
/// computed with the checksum field set to zero.
#[cfg(test)]
fn set_ogg_crc(page: &mut [u8]) {
    page[22..26].fill(0);
    let mut crc = 0u32;
    for &byte in page.iter() {
        crc ^= u32::from(byte) << 24;
        for _ in 0..8 {
            crc = if crc & 0x8000_0000 == 0 {
                crc << 1
            } else {
                (crc << 1) ^ 0x04c1_1db7
            };
        }
    }
    page[22..26].copy_from_slice(&crc.to_le_bytes());
}

fn push_resampled(
    routes: &[Option<OutputRoute>; 2],
    resamplers: &[Option<TrackResampler>; 2],
    generation: u64,
    shared: &AudioShared,
) -> bool {
    let blocks = std::array::from_fn(|index| {
        let (route, resampler) = routes[index].as_ref().zip(resamplers[index].as_ref())?;
        Some(OutputBlock {
            route,
            samples: &resampler.output,
        })
    });
    push_outputs(&blocks, generation, shared)
}

struct OutputBlock<'a> {
    route: &'a OutputRoute,
    samples: &'a [f32],
}

impl OutputBlock<'_> {
    fn samples_for(&self, millis: usize) -> usize {
        (self.route.rate as usize * millis / 1000).max(1) * self.route.channels
    }

    fn can_accept(&self) -> bool {
        let pending = self.samples.len().min(self.samples_for(QUEUE_MILLIS));
        let target = self.samples_for(TARGET_QUEUE_MILLIS).max(pending);
        pending != 0 && self.route.samples.len() <= target - pending
    }

    fn append_latest(&self, generation: u64, counter: &AtomicU64) {
        if counter.load(Ordering::SeqCst) != generation {
            return;
        }
        let limit = self.samples_for(QUEUE_MILLIS);
        let first = self.samples.len().saturating_sub(limit);
        for (index, &value) in self.samples.iter().enumerate().skip(first) {
            if counter.load(Ordering::Relaxed) != generation {
                break;
            }
            self.route.samples.force_push(QueuedSample {
                generation,
                value,
                frame_start: index % self.route.channels == 0,
            });
        }
    }
}

fn push_outputs(
    [local, chat]: &[Option<OutputBlock<'_>>; 2],
    generation: u64,
    shared: &AudioShared,
) -> bool {
    let waiting_since = Instant::now();
    while shared.generation.load(Ordering::SeqCst) == generation {
        let local = local.as_ref().filter(|block| block.route.is_active());
        let chat = chat.as_ref().filter(|block| block.route.is_active());
        let mode = shared.routing.mode();
        let preferred = match mode {
            OutputMode::SoloYo => local.or(chat),
            OutputMode::SoloOtros | OutputMode::Todos => chat.or(local),
        };
        let Some(primary) = preferred else {
            return false;
        };
        let blocks = [local, chat];
        if blocks
            .iter()
            .flatten()
            .all(|block| block.samples.is_empty())
        {
            return true;
        }
        // When sharing, keep a fast local clock from overflowing the
        // chat queue. Fall back if the primary device stops consuming.
        let stalled = waiting_since.elapsed() >= Duration::from_millis(TARGET_QUEUE_MILLIS as u64);
        if primary.samples.is_empty()
            || primary.can_accept()
            || (stalled && blocks.iter().flatten().any(|block| block.can_accept()))
        {
            for block in blocks.into_iter().flatten() {
                block.append_latest(generation, &shared.generation);
            }
            return true;
        }
        thread::sleep(Duration::from_millis(4));
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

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
