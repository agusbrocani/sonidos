//! Captures the microphone and reads it at the rate of the chat output, so
//! the drift between both clocks adds neither delay nor gaps.

use super::{
    AudioShared,
    outputs::{StreamHealth, stream_failed},
    resample,
};
use crate::perf_log;
use anyhow::{Result, bail};
use cpal::{
    FromSample, Sample, SampleFormat, SizedSample, Stream, StreamConfig, traits::DeviceTrait,
};
use crossbeam_queue::ArrayQueue;
use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Instant,
};

pub(super) struct Microphone {
    pub(super) samples: ArrayQueue<f32>,
    pub(super) rate: usize,
    largest_block: AtomicUsize,
    pub(super) dropped: AtomicUsize,
    captured: AtomicUsize,
}

pub(super) const MIC_TARGET_MS: usize = 30;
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
    pub(super) fn new(rate: u32) -> Self {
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
pub(super) struct MicCursor {
    pub(super) ratio: f64,
    adjustment: f64,
    clock_skew: f64,
    previous_capture: Option<usize>,
    largest_output: usize,
    pub(super) started: bool,
    /// Follows the clock drift at equal rates. The drift control keeps the
    /// read position between two input samples, where a linear
    /// interpolation dulls the voice.
    nearby: resample::MicNearby,
    sinc: Option<resample::MicSinc>,
}

impl MicCursor {
    pub(super) fn with_rates(in_rate: usize, out_rate: u32) -> Self {
        Self {
            sinc: (in_rate != out_rate as usize).then(|| resample::MicSinc::new(in_rate, out_rate)),
            ..Self::default()
        }
    }

    pub(super) fn prepare(&mut self, mic: &Microphone, output_frames: usize, nominal: f64) {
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

    pub(super) fn render(&mut self, queue: &ArrayQueue<f32>) -> f32 {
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

    pub(super) fn buffered(&self) -> usize {
        self.sinc
            .as_ref()
            .map_or_else(|| self.nearby.buffered(), resample::MicSinc::buffered)
    }
}

pub(super) fn build_input(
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
pub(super) fn capture_microphone<T>(microphone: &Microphone, data: &[T], channels: usize)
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
