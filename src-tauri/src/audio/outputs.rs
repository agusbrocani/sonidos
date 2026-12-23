//! The outputs: the local speakers and the chat cable. Each one takes the
//! decoded sound from its queue and applies the mode and the volumes. The
//! chat output also mixes in the microphone.

use super::{
    AudioShared,
    limiter::Limiter,
    microphone::{MicCursor, Microphone},
};
use crate::{
    models::{AudioSettings, OutputMode},
    perf_log,
};
use anyhow::{Result, bail};
use cpal::{
    ErrorKind, FromSample, SampleFormat, SizedSample, Stream, StreamConfig, traits::DeviceTrait,
};
use crossbeam_queue::ArrayQueue;
use std::{
    collections::VecDeque,
    sync::{
        Arc,
        atomic::{AtomicU8, AtomicU32, Ordering},
    },
    time::Instant,
};

pub(super) const QUEUE_MILLIS: usize = 350;
pub(super) const LOCAL_MONITOR_DELAY_MS: u64 = 160;
/// Time a full-scale change of the effect gain takes, so a mode or volume
/// change during playback does not step the waveform.
const GAIN_RAMP_MS: f32 = 10.0;
/// Fade around the local delay inserted when a sound starts reaching the chat.
const MONITOR_FADE_MS: f32 = 5.0;

#[derive(Clone)]
pub(super) struct Routing {
    pub(super) mode: OutputMode,
    pub(super) local_volume: f32,
    pub(super) transmit_volume: f32,
}

#[derive(Clone)]
pub(super) struct OutputRoute {
    pub(super) rate: u32,
    pub(super) channels: usize,
    pub(super) health: Arc<StreamHealth>,
    pub(super) samples: Arc<ArrayQueue<QueuedSample>>,
}

#[derive(Clone, Copy)]
pub(super) struct QueuedSample {
    pub(super) generation: u64,
    pub(super) value: f32,
    /// Marks the first channel of a frame. A full queue drops samples one at
    /// a time while the device takes them, so the callback uses this mark to
    /// find the next frame instead of swapping channels.
    pub(super) frame_start: bool,
}

pub(super) struct AtomicRouting {
    mode: AtomicU8,
    local: AtomicU32,
    chat: AtomicU32,
}

impl AtomicRouting {
    pub(super) fn new(settings: &AudioSettings) -> Self {
        let routing = Self {
            mode: AtomicU8::default(),
            local: AtomicU32::default(),
            chat: AtomicU32::default(),
        };
        routing.store(Routing::from_settings(settings));
        routing
    }

    pub(super) fn store(&self, routing: Routing) {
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

    pub(super) fn mode(&self) -> OutputMode {
        match self.mode.load(Ordering::Acquire) {
            0 => OutputMode::SoloYo,
            1 => OutputMode::SoloOtros,
            _ => OutputMode::Todos,
        }
    }

    pub(super) fn load(&self) -> Routing {
        Routing {
            mode: self.mode(),
            local_volume: f32::from_bits(self.local.load(Ordering::Relaxed)),
            transmit_volume: f32::from_bits(self.chat.load(Ordering::Relaxed)),
        }
    }
}

const STREAM_ACTIVE: u8 = 0;
const STREAM_FAILED: u8 = 1;
const STREAM_FAILURE_TAKEN: u8 = 2;

#[derive(Default)]
pub(super) struct StreamHealth(AtomicU8);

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

    pub(super) fn take_failure(&self) -> bool {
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
    pub(super) fn new(config: StreamConfig) -> Self {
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

    pub(super) fn is_active(&self) -> bool {
        self.health.is_active()
    }
}

impl Routing {
    pub(super) fn from_settings(settings: &AudioSettings) -> Self {
        Self {
            mode: settings.output_mode.clone(),
            local_volume: settings.local_volume.clamp(0.0, 1.0),
            transmit_volume: settings.transmit_volume.clamp(0.0, 1.0),
        }
    }

    pub(super) fn effect_gain(&self, virtual_output: bool, mode: &OutputMode) -> f32 {
        match (mode, virtual_output) {
            (OutputMode::SoloYo, true) | (OutputMode::SoloOtros, false) => 0.0,
            (_, true) => self.transmit_volume,
            (_, false) => self.local_volume,
        }
    }
}

pub(super) fn effective_mode(mode: OutputMode, virtual_active: bool) -> OutputMode {
    if virtual_active {
        mode
    } else {
        OutputMode::SoloYo
    }
}

pub(super) fn build_output(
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

pub(super) struct OutputCallback {
    channels: usize,
    out_rate: f64,
    virtual_output: bool,
    microphone: Option<Arc<Microphone>>,
    pub(super) mic: MicCursor,
    track: Arc<ArrayQueue<QueuedSample>>,
    pending: Option<QueuedSample>,
    chat_health: Option<Arc<StreamHealth>>,
    pub(super) monitor: LocalMonitor,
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
    pub(super) fn new(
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
    pub(super) fn render<T>(&mut self, shared: &AudioShared, data: &mut [T])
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

pub(super) fn take_sample(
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
pub(super) struct GainRamp {
    value: Option<f32>,
    step: f32,
}

impl GainRamp {
    pub(super) fn new(sample_rate: u32) -> Self {
        Self {
            value: None,
            step: 1.0 / (sample_rate as f32 * GAIN_RAMP_MS / 1000.0).max(1.0),
        }
    }

    #[inline]
    pub(super) fn next(&mut self, target: f32) -> f32 {
        let value = self.value.map_or(target, |value| {
            value + (target - value).clamp(-self.step, self.step)
        });
        self.value = Some(value);
        value
    }
}

/// Delays the local copy of a sound while it also reaches the chat.
pub(super) struct LocalMonitor {
    pub(super) delay: VecDeque<f32>,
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
    pub(super) fn new(capacity: usize, fade_samples: usize) -> Self {
        Self {
            delay: VecDeque::with_capacity(capacity),
            generation: 0,
            fade_step: 1.0 / fade_samples.max(1) as f32,
            pending: None,
            level: 1.0,
            entry: 1.0,
        }
    }

    pub(super) fn configure(&mut self, generation: u64, samples: usize) {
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
    pub(super) fn process(&mut self, sample: f32) -> f32 {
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

pub(super) fn stream_failed(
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
