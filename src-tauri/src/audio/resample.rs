use anyhow::{Result, ensure};
use rubato::{
    Resampler, SincFixedIn, SincInterpolationParameters, SincInterpolationType, WindowFunction,
};
use symphonia::core::audio::{ChannelLabel, Channels, Position};

const BLOCK: usize = 128;
const MIC_TAPS: usize = 16;
const MIC_PHASES: usize = 128;
const NEARBY_TAPS: usize = 6;
/// Taps before the current sample. They start silent, so the first output is
/// the first captured sample.
const NEARBY_HISTORY: usize = 2;

/// Six-point Lagrange interpolation for a microphone that runs at the output
/// rate. It only follows the clock drift, so no low-pass filter is needed: a
/// whole-sample position returns the input unchanged, and a fractional one
/// keeps the voice band flat. It reads three samples ahead, two more than a
/// linear interpolation, so the queue keeps almost the same safety margin.
pub(super) struct MicNearby {
    samples: [f32; NEARBY_TAPS],
    loaded: usize,
    phase: f64,
}

impl Default for MicNearby {
    fn default() -> Self {
        Self {
            samples: [0.0; NEARBY_TAPS],
            loaded: NEARBY_HISTORY,
            phase: 0.0,
        }
    }
}

impl MicNearby {
    pub(super) fn reset(&mut self) {
        *self = Self::default();
    }

    /// Loaded samples that the output has not reached yet.
    pub(super) fn buffered(&self) -> usize {
        self.loaded
            .saturating_sub(NEARBY_HISTORY + self.phase as usize)
    }

    pub(super) fn next(
        &mut self,
        queue: &crossbeam_queue::ArrayQueue<f32>,
        ratio: f64,
    ) -> Option<f32> {
        while self.loaded < NEARBY_TAPS {
            self.samples[self.loaded] = queue.pop()?;
            self.loaded += 1;
        }
        while self.phase >= 1.0 {
            let sample = queue.pop()?;
            self.samples.copy_within(1.., 0);
            self.samples[NEARBY_TAPS - 1] = sample;
            self.phase -= 1.0;
        }
        let value = lagrange(&self.samples, self.phase as f32);
        self.phase += ratio;
        Some(value)
    }
}

/// Interpolates at `t` in [0, 1) past the third of six samples. At `t = 0`
/// every other weight is exactly zero, so the sample passes unchanged.
fn lagrange(samples: &[f32; NEARBY_TAPS], t: f32) -> f32 {
    let [a, b, c, d, e, f] = [t + 2.0, t + 1.0, t, t - 1.0, t - 2.0, t - 3.0];
    let weights = [
        b * c * d * e * f / -120.0,
        a * c * d * e * f / 24.0,
        a * b * d * e * f / -12.0,
        a * b * c * e * f / 12.0,
        a * b * c * d * f / -24.0,
        a * b * c * d * e / 120.0,
    ];
    samples
        .iter()
        .zip(weights)
        .map(|(sample, weight)| sample * weight)
        .sum()
}

pub(super) struct MicSinc {
    weights: Box<[[f32; MIC_TAPS]]>,
    samples: [f32; MIC_TAPS],
    head: usize,
    loaded: usize,
    phase: f64,
}

impl MicSinc {
    pub(super) fn new(in_rate: usize, out_rate: u32) -> Self {
        let cutoff = (f64::from(out_rate) / in_rate as f64).min(1.0) * 0.93;
        let weights = (0..=MIC_PHASES)
            .map(|index| {
                let phase = index as f64 / MIC_PHASES as f64;
                let weight = |index| {
                    let distance = index as f64 - (MIC_TAPS as f64 / 2.0 - 1.0) - phase;
                    let arg = std::f64::consts::PI * distance * cutoff;
                    let sinc = if arg.abs() < 1e-12 {
                        1.0
                    } else {
                        arg.sin() / arg
                    };
                    let angle = std::f64::consts::TAU * distance / MIC_TAPS as f64;
                    (sinc * (0.42 + 0.5 * angle.cos() + 0.08 * (2.0 * angle).cos())) as f32
                };
                let mut weights: [f32; MIC_TAPS] = std::array::from_fn(weight);
                let scale = weights.iter().sum::<f32>().recip();
                for value in &mut weights {
                    *value *= scale;
                }
                weights
            })
            .collect();
        Self {
            weights,
            samples: [0.0; MIC_TAPS],
            head: 0,
            loaded: 0,
            phase: 0.0,
        }
    }

    pub(super) fn reset(&mut self) {
        self.head = 0;
        self.loaded = 0;
        self.phase = 0.0;
    }

    pub(super) fn buffered(&self) -> usize {
        self.loaded.saturating_sub(MIC_TAPS / 2 - 1)
    }

    pub(super) fn next(
        &mut self,
        queue: &crossbeam_queue::ArrayQueue<f32>,
        ratio: f64,
    ) -> Option<f32> {
        while self.loaded < MIC_TAPS {
            self.samples[self.loaded] = queue.pop()?;
            self.loaded += 1;
        }
        while self.phase >= 1.0 {
            self.samples[self.head] = queue.pop()?;
            self.head = (self.head + 1) % MIC_TAPS;
            self.phase -= 1.0;
        }
        let slot = self.phase * MIC_PHASES as f64;
        let index = slot as usize;
        let fraction = (slot - index as f64) as f32;
        let value = (0..MIC_TAPS)
            .map(|tap| {
                let a = self.weights[index][tap];
                let b = self.weights[index + 1][tap];
                self.samples[(self.head + tap) % MIC_TAPS] * (a + (b - a) * fraction)
            })
            .sum();
        self.phase += ratio;
        Some(value)
    }
}

fn channel(frame: &[f32], index: usize, channels: usize) -> f32 {
    if channels == 1 {
        frame.iter().sum::<f32>() / frame.len() as f32
    } else if index < 2 {
        frame[index.min(frame.len() - 1)]
    } else {
        0.0
    }
}

pub(crate) struct StereoDownmix(Vec<[f32; 2]>);

impl StereoDownmix {
    pub(crate) fn new(layout: &Channels) -> Option<Self> {
        if layout.count() <= 2 {
            return None;
        }
        let weights = |position| {
            const SIDE: f32 = std::f32::consts::FRAC_1_SQRT_2;
            match position {
                Position::FRONT_LEFT => [1.0, 0.0],
                Position::FRONT_RIGHT => [0.0, 1.0],
                Position::FRONT_CENTER => [SIDE, SIDE],
                Position::REAR_LEFT | Position::SIDE_LEFT | Position::FRONT_LEFT_CENTER => {
                    [SIDE, 0.0]
                }
                Position::REAR_RIGHT | Position::SIDE_RIGHT | Position::FRONT_RIGHT_CENTER => {
                    [0.0, SIDE]
                }
                Position::REAR_CENTER => [0.5, 0.5],
                _ => [0.0, 0.0],
            }
        };
        let mut matrix: Vec<_> = match layout {
            Channels::Positioned(positions) => positions.iter().map(weights).collect(),
            Channels::Custom(labels) => labels
                .iter()
                .map(|label| match label {
                    ChannelLabel::Positioned(position) => weights(*position),
                    _ => [0.0, 0.0],
                })
                .collect(),
            _ => return None,
        };
        let sum = matrix
            .iter()
            .fold([0.0f32; 2], |[left, right], [l, r]| [left + l, right + r]);
        if sum == [0.0, 0.0] {
            return None;
        }
        // Use the same headroom for both sides. Correlated full-scale inputs
        // stay in range without changing the relative placement of channels.
        let scale = sum[0].max(sum[1]).max(1.0).recip();
        for pair in &mut matrix {
            pair[0] *= scale;
            pair[1] *= scale;
        }
        Some(Self(matrix))
    }

    pub(crate) fn frame(&self, input: &[f32]) -> [f32; 2] {
        input
            .iter()
            .zip(&self.0)
            .fold([0.0, 0.0], |[left, right], (sample, [l, r])| {
                [left + sample * l, right + sample * r]
            })
    }
}

pub(super) struct TrackResampler {
    input_rate: u32,
    output_rate: u32,
    input_layout: Channels,
    downmix: Option<StereoDownmix>,
    channels: usize,
    sinc: Option<SincFixedIn<f32>>,
    pending: Vec<Vec<f32>>,
    converted: Vec<Vec<f32>>,
    used: usize,
    delay: usize,
    received: usize,
    delivered: usize,
    pub(super) output: Vec<f32>,
}

impl TrackResampler {
    pub(super) fn new(
        input_rate: u32,
        output_rate: u32,
        channels: usize,
        input_layout: &Channels,
    ) -> Result<Self> {
        let ratio = f64::from(output_rate) / f64::from(input_rate);
        ensure!(
            channels > 0 && input_layout.count() > 0 && (0.025..=40.0).contains(&ratio),
            "Tasa de audio no compatible"
        );
        let sinc = if input_rate == output_rate {
            None
        } else {
            Some(SincFixedIn::new(
                ratio,
                1.0,
                SincInterpolationParameters {
                    sinc_len: 192,
                    f_cutoff: 0.92,
                    interpolation: SincInterpolationType::Cubic,
                    oversampling_factor: 64,
                    window: WindowFunction::BlackmanHarris2,
                },
                BLOCK,
                channels,
            )?)
        };
        let delay = sinc.as_ref().map_or(0, Resampler::output_delay);
        let converted = sinc
            .as_ref()
            .map_or_else(Vec::new, |sinc| sinc.output_buffer_allocate(true));
        Ok(Self {
            input_rate,
            output_rate,
            input_layout: input_layout.clone(),
            downmix: StereoDownmix::new(input_layout),
            channels,
            sinc,
            converted,
            pending: vec![vec![0.0; BLOCK]; channels],
            used: 0,
            delay,
            received: 0,
            delivered: 0,
            output: Vec::new(),
        })
    }

    pub(super) fn matches(
        &self,
        input_rate: u32,
        output_rate: u32,
        channels: usize,
        layout: &Channels,
    ) -> bool {
        (
            self.input_rate,
            self.output_rate,
            self.channels,
            &self.input_layout,
        ) == (input_rate, output_rate, channels, layout)
    }

    pub(super) fn push(&mut self, input: &[f32]) -> Result<()> {
        let channels = self.input_layout.count();
        self.output.clear();
        if self.sinc.is_none() && channels == self.channels && channels <= 2 {
            self.output.extend_from_slice(input);
            return Ok(());
        }
        for frame in input.chunks_exact(channels) {
            let stereo = self.downmix.as_ref().map(|downmix| downmix.frame(frame));
            let frame = stereo.as_ref().map_or(frame, |frame| &frame[..]);
            if self.sinc.is_none() {
                self.output
                    .extend((0..self.channels).map(|index| channel(frame, index, self.channels)));
                continue;
            }
            for (index, samples) in self.pending.iter_mut().enumerate() {
                samples[self.used] = channel(frame, index, self.channels);
            }
            self.used += 1;
            self.received += 1;
            if self.used == BLOCK {
                self.convert(usize::MAX)?;
            }
        }
        Ok(())
    }

    pub(super) fn finish(&mut self) -> Result<()> {
        self.output.clear();
        let goal = ((self.received as u64) * u64::from(self.output_rate))
            .div_ceil(u64::from(self.input_rate)) as usize;
        if self.sinc.is_some() {
            while self.delivered < goal {
                for samples in &mut self.pending {
                    samples[self.used..].fill(0.0);
                }
                self.convert(goal)?;
            }
        }
        Ok(())
    }

    fn convert(&mut self, goal: usize) -> Result<()> {
        let (_, frames) = self.sinc.as_mut().unwrap().process_into_buffer(
            &self.pending,
            &mut self.converted,
            None,
        )?;
        self.used = 0;
        let skip = self.delay.min(frames);
        self.delay -= skip;
        let deliver = (frames - skip).min(goal - self.delivered);
        self.output.reserve(deliver * self.channels);
        for frame in skip..skip + deliver {
            self.output
                .extend(self.converted.iter().map(|samples| samples[frame]));
        }
        self.delivered += deliver;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_mapping_preserves_stereo_and_silences_surround() {
        for (input, channels, expected) in [
            (&[0.5][..], 2, &[0.5, 0.5][..]),
            (&[0.5, -0.25], 1, &[0.125]),
            (&[0.5, -0.25], 2, &[0.5, -0.25]),
            (&[0.5], 6, &[0.5, 0.5, 0.0, 0.0, 0.0, 0.0]),
            (&[0.5, -0.25], 6, &[0.5, -0.25, 0.0, 0.0, 0.0, 0.0]),
        ] {
            let mut resampler = TrackResampler::new(
                48_000,
                48_000,
                channels,
                &Channels::Discrete(input.len() as u16),
            )
            .unwrap();
            resampler.push(input).unwrap();
            assert_eq!(&resampler.output, expected);
        }
    }

    #[test]
    fn downmix_keeps_center_and_uses_speaker_positions() {
        for surround in [
            Position::REAR_LEFT | Position::REAR_RIGHT,
            Position::SIDE_LEFT | Position::SIDE_RIGHT,
        ] {
            let layout = Channels::Positioned(
                Position::FRONT_LEFT
                    | Position::FRONT_RIGHT
                    | Position::FRONT_CENTER
                    | Position::LFE1
                    | surround,
            );
            let mut converter = TrackResampler::new(48_000, 48_000, 2, &layout).unwrap();
            converter
                .push(&[
                    0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0,
                    1.0, 0.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0,
                ])
                .unwrap();
            let [
                center_l,
                center_r,
                lfe_l,
                lfe_r,
                rear_l,
                rear_r,
                peak_l,
                peak_r,
            ]: [f32; 8] = converter.output.as_slice().try_into().unwrap();
            assert_eq!(center_l, center_r);
            assert!(center_l > 0.25);
            assert_eq!([lfe_l, lfe_r, rear_r], [0.0; 3]);
            assert_eq!(rear_l, center_l);
            assert!(peak_l <= 1.0 && peak_r <= 1.0);
        }
    }

    #[test]
    fn maintains_frequency_quality_and_tail_at_both_rates() {
        for (input_rate, output_rate) in [(44_100, 48_000), (48_000, 44_100)] {
            let omega = |rate| std::f64::consts::TAU * 1_000.0 / f64::from(rate);
            let input: Vec<f32> = (0..input_rate)
                .map(|i| (omega(input_rate) * f64::from(i)).sin() as f32)
                .collect();
            let mut converter =
                TrackResampler::new(input_rate, output_rate, 1, &Channels::Discrete(1)).unwrap();
            let mut result = Vec::new();
            for block in input.chunks(1031) {
                converter.push(block).unwrap();
                result.extend_from_slice(&converter.output);
            }
            converter.finish().unwrap();
            result.extend_from_slice(&converter.output);
            assert_eq!(result.len(), output_rate as usize);
            let section = &result[output_rate as usize / 10..output_rate as usize * 9 / 10];
            let angular = omega(output_rate);
            let count = section.len() as f64;
            let mut power = 0.0;
            let mut sine = 0.0;
            let mut cosine = 0.0;
            for (i, sample) in section.iter().enumerate() {
                let value = f64::from(*sample);
                let (a, b) = (angular * i as f64).sin_cos();
                sine += value * a;
                cosine += value * b;
                power += value * value;
            }
            let signal = 2.0 * (sine * sine + cosine * cosine) / count;
            let db = 10.0 * ((power - signal).max(0.0) / signal).log10();
            assert!(db < -60.0, "{input_rate} -> {output_rate}: {db:.2} dB");
        }
    }

    #[test]
    fn microphone_upsampling_preserves_a_1khz_tone() {
        let queue = crossbeam_queue::ArrayQueue::new(16_000);
        for index in 0..16_000 {
            let angle = std::f64::consts::TAU * index as f64 / 16.0;
            queue.push(angle.sin() as f32).unwrap();
        }
        let mut filter = MicSinc::new(16_000, 48_000);
        for _ in 0..480 {
            filter.next(&queue, 1.0 / 3.0).unwrap();
        }
        let (mut sine, mut cosine, mut power) = (0.0, 0.0, 0.0);
        let count = 19_200;
        for index in 0..count {
            let sample = f64::from(filter.next(&queue, 1.0 / 3.0).unwrap());
            let (a, b) = (std::f64::consts::TAU * f64::from(index) / 48.0).sin_cos();
            sine += sample * a;
            cosine += sample * b;
            power += sample * sample;
        }
        let fundamental = 2.0 * (sine * sine + cosine * cosine) / f64::from(count);
        let db = 10.0 * ((power - fundamental).max(0.0) / fundamental).log10();
        assert!(db < -50.0, "Micrófono 16 → 48 kHz: {db:.2} dB");
    }

    /// Level in dB of a tone after the equal-rate interpolation, starting
    /// halfway between two input samples, the worst case of the drift
    /// correction.
    fn equal_rate_gain(frequency: f64, ratio: f64) -> f64 {
        let rate = 48_000;
        let queue = crossbeam_queue::ArrayQueue::new(rate);
        let omega = std::f64::consts::TAU * frequency / rate as f64;
        for index in 0..rate {
            queue.push((omega * index as f64).sin() as f32).unwrap();
        }
        let mut filter = MicNearby {
            phase: 0.5,
            ..MicNearby::default()
        };
        for _ in 0..480 {
            filter.next(&queue, ratio).unwrap();
        }
        let count = 24_000;
        let (mut sine, mut cosine) = (0.0, 0.0);
        for index in 0..count {
            let sample = f64::from(filter.next(&queue, ratio).unwrap());
            let (a, b) = (omega * ratio * index as f64).sin_cos();
            sine += sample * a;
            cosine += sample * b;
        }
        let amplitude = 2.0 * (sine * sine + cosine * cosine).sqrt() / count as f64;
        20.0 * amplitude.log10()
    }

    #[test]
    fn microphone_at_equal_rates_keeps_the_voice_band_flat() {
        // A linear interpolation loses 1.25 dB at 8 kHz and 3 dB at 12 kHz
        // halfway between two samples.
        for (frequency, limit) in [
            (100.0, 0.01),
            (1_000.0, 0.01),
            (4_000.0, 0.02),
            (8_000.0, 0.1),
            (12_000.0, 0.5),
        ] {
            for ratio in [1.0, 1.0 + 1e-4] {
                let gain = equal_rate_gain(frequency, ratio);
                assert!(gain.abs() < limit, "{frequency} Hz: {gain:.3} dB");
            }
        }
    }

    #[test]
    fn microphone_at_equal_rates_passes_whole_samples_unchanged() {
        let queue = crossbeam_queue::ArrayQueue::new(64);
        let input: Vec<f32> = (0..64)
            .map(|index| ((index * 7 % 13) as f32 - 6.0) / 8.0)
            .collect();
        for sample in &input {
            queue.push(*sample).unwrap();
        }
        let mut filter = MicNearby::default();
        assert_eq!(filter.buffered(), 0);
        let output: Vec<f32> = (0..60).map(|_| filter.next(&queue, 1.0).unwrap()).collect();
        assert_eq!(output, input[..60]);
        assert_eq!(filter.buffered() + queue.len(), 4);
    }
}
