use std::sync::LazyLock;

const ATTACK_SECONDS: f32 = 0.001;
const RELEASE_SECONDS: f64 = 0.080;
const UNITY_MARGIN: f64 = 1e-4;

struct Thresholds {
    ceiling: f32,
    clip: f32,
}

static THRESHOLDS: LazyLock<Thresholds> = LazyLock::new(|| Thresholds {
    ceiling: 10.0f32.powf(-1.0 / 20.0),
    clip: 10.0f32.powf(-0.5 / 20.0),
});

pub(super) struct Limiter {
    ceiling: f32,
    clip: f32,
    gain: f64,
    attack_frames: u32,
    attack_remaining: u32,
    attack_target: f64,
    release_step: f64,
}

impl Limiter {
    pub(super) fn new(rate: u32) -> Self {
        let rate = rate.max(1) as f32;
        Self {
            ceiling: THRESHOLDS.ceiling,
            clip: THRESHOLDS.clip,
            gain: 1.0,
            attack_frames: (rate * ATTACK_SECONDS).floor().max(1.0) as u32,
            attack_remaining: 0,
            attack_target: 1.0,
            // One release time constant closes approximately 63% of the gap to unity.
            release_step: -(-1.0 / (f64::from(rate) * RELEASE_SECONDS)).exp_m1(),
        }
    }

    pub(super) fn process(&mut self, frame: &mut [f32]) {
        let peak = frame
            .iter()
            .fold(0.0f32, |peak, sample| peak.max(sample.abs()));
        if self.gain == 1.0 && peak <= self.ceiling {
            return;
        }
        let target = if peak <= self.ceiling {
            1.0
        } else {
            f64::from(self.ceiling / peak)
        };

        if self.attack_remaining > 0 {
            // A louder frame can lower the target without extending this attack.
            self.attack_target = self.attack_target.min(target);
        } else if target < self.gain {
            self.attack_target = target;
            self.attack_remaining = self.attack_frames;
        }

        if self.attack_remaining > 0 {
            self.gain += (self.attack_target - self.gain) / f64::from(self.attack_remaining);
            self.attack_remaining -= 1;
        } else {
            self.gain = (self.gain + (1.0 - self.gain) * self.release_step).min(target);
            if target == 1.0 && 1.0 - self.gain <= UNITY_MARGIN {
                self.gain = 1.0;
            }
        }

        for sample in frame {
            *sample = soft_clip(*sample * self.gain as f32, self.clip);
        }
    }
}

fn soft_clip(value: f32, threshold: f32) -> f32 {
    let magnitude = value.abs();
    if magnitude <= threshold {
        return value;
    }
    let room = 1.0 - threshold;
    (threshold + room * ((magnitude - threshold) / room).tanh()).copysign(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;

    #[test]
    fn leaves_voice_and_stereo_unchanged_below_the_ceiling() {
        let mut limiter = Limiter::new(RATE);
        let voice = 10.0f32.powf(-12.0 / 20.0);
        let frame = [voice, 0.8912, -0.8912, 0.0];
        for _ in 0..1_000 {
            let mut actual = frame;
            limiter.process(&mut actual);
            assert_eq!(actual, frame);
        }
    }

    #[test]
    fn limits_stereo_transients_within_one_millisecond() {
        let mut limiter = Limiter::new(RATE);
        limiter.process(&mut [0.3, -0.3]);
        let mut escaped = false;
        for index in 0..100 {
            let mut frame = [1.5, -0.4];
            limiter.process(&mut frame);
            assert!(frame.iter().all(|sample| sample.abs() <= 1.0));
            escaped |= frame[0] > THRESHOLDS.ceiling;
            if index >= 47 {
                assert!((frame[0] - THRESHOLDS.ceiling).abs() < 1e-5);
                assert!((frame[1] / frame[0] - (-0.4 / 1.5)).abs() < 1e-5);
            }
        }
        assert!(escaped);
        for level in [f32::MAX, 10_000.0, -1.5, -10_000.0, f32::MIN] {
            let mut frame = [level];
            limiter.process(&mut frame);
            assert!(frame[0].abs() <= 1.0);
        }
    }

    #[test]
    fn returns_to_exact_unity_after_the_release() {
        let mut limiter = Limiter::new(RATE);
        for _ in 0..(RATE / 100) {
            limiter.process(&mut [1.5]);
        }
        let gap = 1.0 - limiter.gain;
        for _ in 0..(RATE * 80 / 1_000) {
            limiter.process(&mut [0.25]);
        }
        assert!((1.0 - limiter.gain - gap / std::f64::consts::E).abs() < 1e-9);
        for _ in 0..RATE {
            limiter.process(&mut [0.25]);
        }
        assert_eq!(limiter.gain, 1.0);
        let mut voice = [0.25];
        limiter.process(&mut voice);
        assert_eq!(voice, [0.25]);
    }

    #[test]
    fn safety_curve_is_continuous_monotone_and_symmetric() {
        let threshold = THRESHOLDS.clip;
        assert_eq!(soft_clip(threshold, threshold), threshold);
        assert!(soft_clip(threshold + 1e-5, threshold) - threshold <= 1.01e-5);
        let mut last = 0.0;
        for step in 0..2_000 {
            let x = step as f32 / 1_000.0;
            let y = soft_clip(x, threshold);
            assert!((last..=1.0).contains(&y));
            assert_eq!(soft_clip(-x, threshold), -y);
            last = y;
        }
    }

    #[test]
    fn settled_loud_sine_has_less_distortion_than_v056() {
        for (frequency, limit) in [(50.0, -30.0), (1_000.0, -38.0)] {
            let (previous, improved) = tone_distortion(frequency);
            println!("THD+N at {frequency} Hz: v0.5.6 {previous:.2} dB, current {improved:.2} dB");
            assert!(improved < previous && improved < limit);
        }
    }

    fn tone_distortion(frequency: f64) -> (f64, f64) {
        let mut limiter = Limiter::new(RATE);
        let mut reference = Vec::new();
        let mut limited = Vec::new();
        let samples = RATE as usize;
        let angular = std::f64::consts::TAU * frequency / f64::from(RATE);
        for index in 0..2 * samples {
            let input = (1.5 * (angular * index as f64).sin()) as f32;
            let mut frame = [input];
            limiter.process(&mut frame);
            if index >= samples {
                reference.push(f64::from(input / (1.0 + input.abs())));
                limited.push(f64::from(frame[0]));
            }
        }
        let residual = |signal: &[f64]| {
            let projection = |signal: &[f64], phase: f64| {
                let weighted: f64 = signal
                    .iter()
                    .enumerate()
                    .map(|(index, sample)| sample * (phase + angular * index as f64).sin())
                    .sum();
                2.0 * weighted / signal.len() as f64
            };
            let sine = projection(signal, 0.0);
            let cosine = projection(signal, std::f64::consts::FRAC_PI_2);
            let fundamental = (sine * sine + cosine * cosine) / 2.0;
            let power = signal.iter().map(|x| x * x).sum::<f64>() / signal.len() as f64;
            10.0 * ((power - fundamental).max(0.0) / fundamental).log10()
        };
        (residual(&reference), residual(&limited))
    }
}
