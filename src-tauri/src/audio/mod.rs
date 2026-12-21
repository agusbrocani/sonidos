use crate::models::{
    AudioDevice, AudioDevices, AudioSettings, OutputMode, PlaybackState, PlaybackStatus,
};
use crate::perf_log;
use anyhow::{Context, Result, bail};
use cpal::{
    ErrorKind, FromSample, Sample, SampleFormat, SizedSample, Stream, StreamConfig,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};
use parking_lot::Mutex;

mod limiter;
use limiter::Limiter;
use std::{
    collections::VecDeque,
    fs::File,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
use symphonia::core::{
    codecs::audio::AudioDecoderOptions,
    errors::Error as SymphoniaError,
    formats::{FormatOptions, SeekMode, SeekTo, TrackType, probe::Hint},
    io::MediaSourceStream,
    meta::MetadataOptions,
    units::Time,
};

const QUEUE_MILLIS: usize = 350;
const TARGET_QUEUE_MILLIS: usize = 175;
const LOCAL_MONITOR_DELAY_MS: u64 = 160;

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
        }
    }

    fn is_active(&self) -> bool {
        self.health.is_active()
    }
}

struct AudioShared {
    local: Mutex<VecDeque<f32>>,
    virtual_out: Mutex<VecDeque<f32>>,
    microphone: Mutex<VecDeque<f32>>,
    local_config: Mutex<Option<OutputRoute>>,
    virtual_config: Mutex<Option<OutputRoute>>,
    mic_rate: AtomicU64,
    routing: Mutex<Routing>,
    paused: AtomicBool,
    generation: AtomicU64,
    decoded_generation: AtomicU64,
    failed_generation: AtomicU64,
    last_stream_error: Mutex<Option<String>>,
}

impl AudioShared {
    fn new(settings: &AudioSettings) -> Self {
        Self {
            local: Mutex::new(VecDeque::new()),
            virtual_out: Mutex::new(VecDeque::new()),
            microphone: Mutex::new(VecDeque::new()),
            local_config: Mutex::new(None),
            virtual_config: Mutex::new(None),
            mic_rate: AtomicU64::new(48_000),
            routing: Mutex::new(Routing {
                mode: settings.output_mode.clone(),
                local_volume: settings.local_volume,
                transmit_volume: settings.transmit_volume,
            }),
            paused: AtomicBool::new(false),
            generation: AtomicU64::new(0),
            decoded_generation: AtomicU64::new(0),
            failed_generation: AtomicU64::new(0),
            last_stream_error: Mutex::new(None),
        }
    }
    fn clear_sound(&self) {
        self.local.lock().clear();
        self.virtual_out.lock().clear();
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
struct CurrentTrack {
    id: String,
    title: String,
    path: PathBuf,
    duration_ms: u64,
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
            *self.shared.routing.lock() = Routing::from_settings(settings);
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
        let local_stream = build_output(
            &local_device,
            local_config,
            local_format,
            self.shared.clone(),
            false,
            local_route.health.clone(),
        )?;

        let (virtual_stream, input_stream, virtual_route, mic_rate) =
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
                let output = build_output(
                    &virtual_device,
                    config,
                    output_format,
                    self.shared.clone(),
                    true,
                    route.health.clone(),
                )?;
                let input_device = physical_device(&host, settings.input_device.as_deref(), true)
                    .context("No se encontró el micrófono seleccionado")?;
                let input_supported = input_device
                    .default_input_config()
                    .context("El micrófono no tiene una configuración compatible")?;
                let input_format = input_supported.sample_format();
                let input_config: StreamConfig = input_supported.into();
                let input = build_input(
                    &input_device,
                    input_config,
                    input_format,
                    self.shared.clone(),
                    route.health.clone(),
                )?;
                (
                    Some(output),
                    Some(input),
                    Some(route),
                    input_config.sample_rate,
                )
            } else {
                (None, None, None, 48_000)
            };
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
        self.shared.microphone.lock().clear();
        self.shared
            .mic_rate
            .store(u64::from(mic_rate), Ordering::Relaxed);
        *self.shared.local_config.lock() = Some(local_route);
        *self.shared.virtual_config.lock() = virtual_route;
        *self.shared.routing.lock() = Routing::from_settings(settings);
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
        id: String,
        title: String,
        path: PathBuf,
        duration_ms: u64,
        settings: &AudioSettings,
        start_ms: u64,
    ) -> Result<PlaybackState> {
        self.configure_for_playback(settings)?;
        self.start_track(
            CurrentTrack {
                id,
                title,
                path,
                duration_ms,
            },
            start_ms,
            false,
        )?;
        Ok(self.state())
    }

    fn start_track(&self, track: CurrentTrack, start_ms: u64, paused: bool) -> Result<()> {
        if !track.path.is_file() {
            bail!("El archivo fue eliminado o no está disponible");
        }
        let path = track.path.clone();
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
                let result = decode_into_queues(&path, position, generation, &shared);
                if shared.generation.load(Ordering::SeqCst) == generation {
                    if let Err(error) = result {
                        *shared.last_stream_error.lock() =
                            Some(format!("No se pudo reproducir el MP3: {error:#}"));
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
        let current = self.current.lock();
        let track = current.as_ref().context("No hay un sonido activo")?;
        let args = (
            track.id.clone(),
            track.title.clone(),
            track.path.clone(),
            track.duration_ms,
        );
        drop(current);
        self.play(args.0, args.1, args.2, args.3, settings, position_ms)
    }

    pub fn set_output(
        &self,
        mode: OutputMode,
        local_volume: f32,
        transmit_volume: f32,
    ) -> PlaybackState {
        let mut routing = self.shared.routing.lock();
        routing.mode = mode;
        routing.local_volume = local_volume.clamp(0.0, 1.0);
        routing.transmit_volume = transmit_volume.clamp(0.0, 1.0);
        drop(routing);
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
        let virtual_active = self.has_virtual_output();
        if (local_active && !self.shared.local.lock().is_empty())
            || (virtual_active && !self.shared.virtual_out.lock().is_empty())
        {
            return None;
        }
        if local_active && virtual_active && self.shared.routing.lock().mode == OutputMode::Todos {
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
        let routing = self.shared.routing.lock().clone();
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
            error: self.shared.last_stream_error.lock().take(),
        }
    }

    pub fn has_virtual_output(&self) -> bool {
        self.shared.virtual_output_active()
    }

    pub fn has_stream_error(&self) -> bool {
        self.shared.last_stream_error.lock().is_some()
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
) -> Result<Stream> {
    match format {
        SampleFormat::F32 => build_input_typed::<f32>(device, config, shared, health),
        SampleFormat::I16 => build_input_typed::<i16>(device, config, shared, health),
        SampleFormat::U16 => build_input_typed::<u16>(device, config, shared, health),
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
) -> Result<Stream>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let channels = config.channels as usize;
    let rate = config.sample_rate as usize;
    let callback_shared = shared.clone();
    let error_shared = shared.clone();
    let trace = perf_log::current();
    Ok(device.build_input_stream(
        config,
        move |data: &[T], _| {
            let started = trace.map(|_| Instant::now());
            capture_microphone(&callback_shared, data, channels, rate);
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
fn capture_microphone<T>(shared: &AudioShared, data: &[T], channels: usize, rate: usize)
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let mut queue = shared.microphone.lock();
    let limit = rate * QUEUE_MILLIS / 1000;
    for frame in data.chunks(channels) {
        let mono = frame
            .iter()
            .fold(0.0, |sum, sample| sum + f32::from_sample(*sample))
            / channels.max(1) as f32;
        while queue.len() >= limit {
            queue.pop_front();
        }
        queue.push_back(mono);
    }
}

fn build_output(
    device: &cpal::Device,
    config: StreamConfig,
    format: SampleFormat,
    shared: Arc<AudioShared>,
    virtual_output: bool,
    health: Arc<StreamHealth>,
) -> Result<Stream> {
    match format {
        SampleFormat::F32 => {
            build_output_typed::<f32>(device, config, shared, virtual_output, health)
        }
        SampleFormat::I16 => {
            build_output_typed::<i16>(device, config, shared, virtual_output, health)
        }
        SampleFormat::U16 => {
            build_output_typed::<u16>(device, config, shared, virtual_output, health)
        }
        other => bail!(
            "El formato de salida {other} todavía no está soportado; elegí el formato compartido de Windows"
        ),
    }
}

fn build_output_typed<T>(
    device: &cpal::Device,
    config: StreamConfig,
    shared: Arc<AudioShared>,
    virtual_output: bool,
    health: Arc<StreamHealth>,
) -> Result<Stream>
where
    T: SizedSample + FromSample<f32>,
{
    let mut output = OutputCallback::new(config, virtual_output);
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
    mic_phase: f64,
    monitor: LocalMonitor,
    delay_samples: usize,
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
    fn new(config: StreamConfig, virtual_output: bool) -> Self {
        let channels = config.channels as usize;
        Self {
            channels,
            out_rate: config.sample_rate as f64,
            virtual_output,
            mic_phase: 0.0,
            monitor: LocalMonitor::default(),
            delay_samples: (config.sample_rate as usize * LOCAL_MONITOR_DELAY_MS as usize / 1000)
                * channels,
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
        let routing = shared.routing.lock().clone();
        let mode = effective_mode(routing.mode.clone(), shared.virtual_output_active());
        let gain = routing.effect_gain(virtual_output, &mode);
        // Let the cable deliver each sample before the speakers can play
        // it and make it part of a voice client's echo reference.
        let monitor_samples = if !virtual_output && mode == OutputMode::Todos {
            delay_samples
        } else {
            0
        };
        self.monitor
            .configure(shared.generation.load(Ordering::SeqCst), monitor_samples);
        let mut sound = if virtual_output {
            shared.virtual_out.lock()
        } else {
            shared.local.lock()
        };
        let mut mic = virtual_output.then(|| shared.microphone.lock());
        let mic_rate = shared.mic_rate.load(Ordering::Relaxed) as f64;
        if let Some(observation) = observation {
            let generation = shared.generation.load(Ordering::SeqCst);
            let sound_frames = sound.len() / channels;
            let frames = data.len().div_ceil(channels);
            let mic_frames = mic.as_ref().map_or(0, |queue| queue.len());
            let audible_route = !paused && gain > 0.0 && monitor_samples == 0;
            *observation = OutputObservation {
                generation,
                sound_frames,
                sound_short: !paused
                    && gain > 0.0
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
            let voice = mic.as_deref_mut().map_or(0.0, |queue| {
                resample_microphone(queue, &mut self.mic_phase, mic_rate / out_rate)
            });
            let mut effect = || {
                if paused {
                    0.0
                } else {
                    self.monitor.process(sound.pop_front().unwrap_or(0.0))
                }
            };
            if let Some((limiter, mix)) = self.chat_mix.as_mut() {
                let mix = &mut mix[..frame.len()];
                for sample in mix.iter_mut() {
                    *sample = voice + effect() * gain;
                }
                limiter.process(mix);
                for (sample, mixed) in frame.iter_mut().zip(mix) {
                    *sample = T::from_sample(mixed.clamp(-1.0, 1.0));
                }
            } else {
                for sample in frame {
                    *sample = T::from_sample((effect() * gain).clamp(-1.0, 1.0));
                }
            }
        }
    }
}

#[derive(Default)]
struct LocalMonitor {
    delay: VecDeque<f32>,
    generation: u64,
}

impl LocalMonitor {
    fn configure(&mut self, generation: u64, samples: usize) {
        if self.generation != generation || self.delay.len() != samples {
            self.delay.clear();
            self.delay.resize(samples, 0.0);
            self.generation = generation;
        }
    }

    fn process(&mut self, sample: f32) -> f32 {
        match self.delay.pop_front() {
            Some(delayed) => {
                self.delay.push_back(sample);
                delayed
            }
            None => sample,
        }
    }
}

fn stream_failed(shared: &AudioShared, health: &StreamHealth, label: &str, error: cpal::Error) {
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
    *shared.last_stream_error.lock() = Some(format!("{label} se desconectó o falló: {error}"));
    health.fail();
}

fn resample_microphone(queue: &mut VecDeque<f32>, phase: &mut f64, ratio: f64) -> f32 {
    if queue.len() < 2 {
        return 0.0;
    }
    let a = queue.front().copied().unwrap_or(0.0);
    let b = queue.get(1).copied().unwrap_or(a);
    let value = a + (b - a) * *phase as f32;
    *phase += ratio.max(0.01);
    while *phase >= 1.0 {
        *phase -= 1.0;
        queue.pop_front();
        if queue.len() < 2 {
            break;
        }
    }
    value
}

#[cfg(test)]
mod performance_tests;

fn decode_into_queues(
    path: &Path,
    start_ms: u64,
    generation: u64,
    shared: &AudioShared,
) -> Result<()> {
    let source = File::open(path).context("No se pudo abrir el archivo")?;
    let stream = MediaSourceStream::new(Box::new(source), Default::default());
    let mut hint = Hint::new();
    hint.with_extension("mp3");
    let mut format = symphonia::default::get_probe()
        .probe(
            &hint,
            stream,
            FormatOptions::default().prebuild_seek_index(true),
            MetadataOptions::default(),
        )
        .context("MP3 no compatible")?;
    let track = format
        .default_track(TrackType::Audio)
        .context("No hay pista de audio")?
        .clone();
    let params = track
        .codec_params
        .as_ref()
        .and_then(|params| params.audio())
        .context("Faltan parámetros de audio")?;
    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(params, &AudioDecoderOptions::default())
        .context("No se pudo crear el decodificador MP3")?;
    if start_ms > 0
        && let Some(time) = Time::try_from_secs_f64(start_ms as f64 / 1000.0)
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
    let mut local_resampler = Resampler::default();
    let mut virtual_resampler = Resampler::default();
    let mut decoded_audio = false;
    loop {
        if shared.generation.load(Ordering::SeqCst) != generation {
            return Ok(());
        }
        if shared.paused.load(Ordering::Relaxed) {
            thread::sleep(Duration::from_millis(8));
            continue;
        }
        let packet = match format.next_packet() {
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
        let in_channels = spec.channels().count();
        let mut samples = Vec::<f32>::new();
        decoded.copy_to_vec_interleaved(&mut samples);
        decoded_audio |= !samples.is_empty();
        let local_route = shared.local_config.lock().clone();
        let virtual_route = shared.virtual_config.lock().clone();
        let convert = |resampler: &mut Resampler, route: &OutputRoute| {
            resampler.process(&samples, in_channels, in_rate, route.channels, route.rate)
        };
        let outputs = [
            local_route.as_ref().map(|route| OutputBlock {
                queue: &shared.local,
                route,
                samples: convert(&mut local_resampler, route),
            }),
            virtual_route.as_ref().map(|route| OutputBlock {
                queue: &shared.virtual_out,
                route,
                samples: convert(&mut virtual_resampler, route),
            }),
        ];
        if !push_outputs(&outputs, generation, shared) {
            if shared.generation.load(Ordering::SeqCst) == generation {
                bail!("La salida de audio dejó de estar disponible");
            }
            return Ok(());
        }
    }
    if !decoded_audio && start_ms == 0 {
        bail!("El archivo no contiene audio reproducible");
    }
    Ok(())
}

struct OutputBlock<'a> {
    queue: &'a Mutex<VecDeque<f32>>,
    route: &'a OutputRoute,
    samples: Vec<f32>,
}

impl OutputBlock<'_> {
    fn samples_for(&self, millis: usize) -> usize {
        (self.route.rate as usize * millis / 1000).max(1) * self.route.channels
    }

    fn can_accept(&self) -> bool {
        let pending = self.samples.len().min(self.samples_for(QUEUE_MILLIS));
        let target = self.samples_for(TARGET_QUEUE_MILLIS).max(pending);
        pending != 0 && self.queue.lock().len() <= target - pending
    }

    fn append_latest(&self, generation: u64, counter: &AtomicU64) {
        let mut queue = self.queue.lock();
        if counter.load(Ordering::SeqCst) != generation {
            return;
        }
        let limit = self.samples_for(QUEUE_MILLIS);
        let samples = &self.samples[self.samples.len().saturating_sub(limit)..];
        let discard = (queue.len() + samples.len()).saturating_sub(limit);
        drop(queue.drain(..discard));
        queue.extend(samples.iter().copied());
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
        let mode = shared.routing.lock().mode.clone();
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

#[derive(Default)]
struct Resampler {
    phase: f64,
}

impl Resampler {
    fn process(
        &mut self,
        input: &[f32],
        in_channels: usize,
        in_rate: u32,
        out_channels: usize,
        out_rate: u32,
    ) -> Vec<f32> {
        if in_channels == 0 || out_channels == 0 || input.is_empty() {
            return Vec::new();
        }
        let frames = input.len() / in_channels;
        let step = in_rate as f64 / out_rate.max(1) as f64;
        let mut output =
            Vec::with_capacity(((frames as f64 / step).ceil() as usize + 1) * out_channels);
        while self.phase < frames as f64 {
            let first = self.phase.floor() as usize;
            let second = (first + 1).min(frames.saturating_sub(1));
            let fraction = (self.phase - first as f64) as f32;
            for channel in 0..out_channels {
                let source_channel = if in_channels == 1 {
                    0
                } else {
                    channel.min(in_channels - 1)
                };
                let a = input[first * in_channels + source_channel];
                let b = input[second * in_channels + source_channel];
                output.push(a + (b - a) * fraction);
            }
            self.phase += step;
        }
        self.phase -= frames as f64;
        output
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        *engine.shared.local_config.lock() = Some(OutputRoute {
            channels: 2,
            rate: 48_000,
            health: Arc::new(StreamHealth::default()),
        });
        assert!(engine.completion().is_none());
        engine.shared.local.lock().push_back(0.5);
        engine.shared.decoded_generation.store(1, Ordering::SeqCst);
        assert!(engine.completion().is_none());
        engine.toggle_pause();
        engine.shared.local.lock().clear();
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
        let route = OutputRoute {
            rate: 1000,
            channels: 2,
            health: Arc::new(StreamHealth::default()),
        };
        let local = Mutex::new(VecDeque::from(vec![0.1; QUEUE_MILLIS * route.channels]));
        let chat = Mutex::new(VecDeque::new());
        let sample_block = vec![0.4, 0.6, 0.5, 0.7];
        let outputs = [
            Some(OutputBlock {
                queue: &local,
                route: &route,
                samples: sample_block.clone(),
            }),
            Some(OutputBlock {
                queue: &chat,
                route: &route,
                samples: sample_block.clone(),
            }),
        ];
        let shared = AudioShared::new(&AudioSettings::default());

        assert!(push_outputs(&outputs, 0, &shared));
        assert_eq!(
            chat.lock().iter().copied().collect::<Vec<_>>(),
            sample_block
        );
        let mut local_samples = local.lock();
        assert_eq!(local_samples.len(), QUEUE_MILLIS * route.channels);
        assert_eq!(
            &local_samples.make_contiguous()[QUEUE_MILLIS * route.channels - sample_block.len()..],
            sample_block.as_slice()
        );
    }
    #[test]
    fn switching_tracks_or_destinations_drops_delayed_local_audio() {
        let mut monitor = LocalMonitor::default();
        monitor.configure(1, 2);
        assert_eq!(monitor.process(0.5), 0.0);
        assert_eq!(monitor.process(0.3), 0.0);
        assert_eq!(monitor.process(0.7), 0.5);
        monitor.configure(2, 2);
        assert_eq!(monitor.process(0.6), 0.0);
        monitor.configure(2, 0);
        assert_eq!(monitor.process(0.1), 0.1);
    }
    #[test]
    fn resamples_and_changes_channel_count() {
        let input = vec![0.0, 0.0, 1.0, 1.0, 0.0, 0.0];
        let output = Resampler::default().process(&input, 2, 3, 1, 6);
        assert!(output.len() >= 5);
        assert!(output.iter().all(|value| value.is_finite()));
    }
}
