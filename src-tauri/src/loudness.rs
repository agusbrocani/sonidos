use crate::{
    AppState,
    models::{Fingerprint, MeasuredLoudness},
};
use anyhow::{Context, Result};
use ebur128::{EbuR128, Mode};
use parking_lot::{Condvar, Mutex};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::Duration,
};
use symphonia::core::{
    codecs::audio::AudioDecoderOptions,
    formats::{FormatOptions, TrackType},
};
use tauri::{AppHandle, Manager};

pub struct Analysis {
    enabled: AtomicBool,
    signal: Condvar,
    sleeping: Mutex<()>,
}

impl Analysis {
    pub fn new(enabled: bool) -> Self {
        Self {
            enabled: AtomicBool::new(enabled),
            signal: Condvar::new(),
            sleeping: Mutex::new(()),
        }
    }

    pub fn set_enabled(&self, enabled: bool) {
        let _guard = self.sleeping.lock();
        self.enabled.store(enabled, Ordering::Relaxed);
        self.signal.notify_one();
    }

    fn enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }
}

pub(crate) fn gain(measurement: Option<MeasuredLoudness>) -> f32 {
    measurement
        .and_then(|measured| measured.centi_lufs)
        .map_or(1.0, |lufs| {
            let change = (-16.0 - lufs as f32 / 100.0).min(12.0);
            10.0f32.powf(change / 20.0)
        })
}

pub(crate) fn monitor(app: AppHandle) -> Result<()> {
    thread::Builder::new().name("sonidos-loudness".into()).spawn(move || {
        #[cfg(windows)]
        unsafe {
            use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL};
            SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
        }
        let state = app.state::<AppState>();
        loop {
            {
                let mut sleeping = state.loudness.sleeping.lock();
                while !state.loudness.enabled() { state.loudness.signal.wait(&mut sleeping); }
            }
            let tasks = {
                let store = state.settings.lock();
                let ids: HashSet<_> = state.library.snapshot().sounds.into_iter().map(|sound| sound.id).collect();
                store.data.sounds.iter().filter(|record| record.loudness.is_none() && ids.contains(&record.id))
                    .map(|record| (PathBuf::from(&record.absolute_path), record.fingerprint.clone())).collect::<Vec<_>>()
            };
            for (path, fingerprint) in tasks {
                if !state.loudness.enabled() { break; }
                let measured = analyze(&path, &state.loudness.enabled).ok().flatten();
                if state.loudness.enabled() && matches!(crate::library::fingerprint(&path), Ok(current) if current == fingerprint) {
                    store_result(&state, &path, &fingerprint, measured);
                }
            }
            state.loudness.signal.wait_for(&mut state.loudness.sleeping.lock(), Duration::from_secs(2));
        }
    }).context("No se pudo iniciar el análisis de sonoridad")?;
    Ok(())
}

fn store_result(state: &AppState, path: &Path, fingerprint: &Fingerprint, measured: Option<i32>) {
    let mut store = state.settings.lock();
    if let Some(record) = store.data.sounds.iter_mut().find(|record| {
        Path::new(&record.absolute_path) == path && &record.fingerprint == fingerprint
    }) {
        record.loudness = Some(MeasuredLoudness {
            centi_lufs: measured,
        });
        store.schedule_play_save();
    }
}

fn analyze(path: &Path, enabled: &AtomicBool) -> Result<Option<i32>> {
    let mut media = crate::audio::open_audio(path, FormatOptions::default())?;
    let track = media
        .default_track(TrackType::Audio)
        .context("Sin pista de audio")?
        .clone();
    let params = track
        .codec_params
        .as_ref()
        .and_then(|params| params.audio())
        .context("Sin parámetros de audio")?;
    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(params, &AudioDecoderOptions::default())?;
    let mut meter: Option<EbuR128> = None;
    let mut samples = Vec::<f32>::new();
    while enabled.load(Ordering::Relaxed) {
        let Some(packet) = media.next_packet()? else {
            break;
        };
        if packet.track_id != track.id {
            continue;
        }
        let Ok(decoded) = decoder.decode(&packet) else {
            continue;
        };
        let meter = match meter.as_mut() {
            Some(meter) => meter,
            None => meter.insert(EbuR128::new(
                decoded.spec().channels().count() as u32,
                decoded.spec().rate(),
                Mode::I,
            )?),
        };
        samples.clear();
        decoded.copy_to_vec_interleaved(&mut samples);
        meter.add_frames_f32(&samples)?;
    }
    Ok(meter
        .and_then(|meter| meter.loudness_global().ok())
        .filter(|value| value.is_finite())
        .map(|value| (value * 100.0).round() as i32))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uses_unity_without_data_and_limits_boost() {
        assert_eq!(gain(None), 1.0);
        assert_eq!(
            gain(Some(MeasuredLoudness {
                centi_lufs: Some(-1600)
            })),
            1.0
        );
        assert!(
            (gain(Some(MeasuredLoudness {
                centi_lufs: Some(-6000)
            })) - 3.981_072)
                .abs()
                < 1e-5
        );
        assert!(
            gain(Some(MeasuredLoudness {
                centi_lufs: Some(-1000)
            })) < 1.0
        );
    }

    #[test]
    fn analyzes_a_tone_without_accessing_user_files() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("tone.wav");
        crate::library::write_test_wav(&path, 1_000);
        let measured = analyze(&path, &AtomicBool::new(true)).unwrap().unwrap();
        assert!((-2_000..-1_200).contains(&measured));
    }
}
