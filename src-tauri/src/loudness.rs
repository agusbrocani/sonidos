use crate::{
    AppState,
    audio::StereoDownmix,
    models::{Fingerprint, MeasuredLoudness, SoundIndexRecord},
};
use anyhow::{Context, Result};
use ebur128::{EbuR128, Mode};
use parking_lot::{Condvar, Mutex};
use std::{
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::Duration,
};
use symphonia::core::{
    audio::AudioSpec,
    codecs::audio::AudioDecoderOptions,
    formats::{FormatOptions, TrackType},
};
use tauri::{AppHandle, Manager};

const TARGET_CENTI_LUFS: i32 = -1600;
const MAX_BOOST_CENTI_DB: i32 = 1200;
const MAX_PEAK_CENTI_DBTP: i32 = -100;
const SILENCE_CENTI_DBTP: i32 = -20_000;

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
        .and_then(|measured| measured.centi_dbtp.map(|peak| (measured.centi_lufs, peak)))
        .map_or(1.0, |(lufs, peak)| {
            let change = lufs
                .map_or(0, |lufs| TARGET_CENTI_LUFS.saturating_sub(lufs))
                .min(MAX_BOOST_CENTI_DB)
                .min(MAX_PEAK_CENTI_DBTP.saturating_sub(peak));
            10.0f32.powf(change as f32 / 2_000.0)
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
            let mut tasks = pending(&state.settings.lock().data.sounds);
            // Most checks find nothing to measure, so the library is consulted
            // only when there is work, and without copying it.
            if !tasks.is_empty() {
                state.library.retain_listed(&mut tasks, |(id, ..)| id);
            }
            for (_, path, fingerprint) in tasks {
                if !state.loudness.enabled() { break; }
                let Some(measured) = outcome(analyze(&path, &state.loudness.enabled)) else { continue };
                if state.loudness.enabled() && matches!(crate::library::fingerprint(&path), Ok(current) if current == fingerprint) {
                    store_result(&state, &path, &fingerprint, measured);
                }
            }
            state.loudness.signal.wait_for(&mut state.loudness.sleeping.lock(), Duration::from_secs(2));
        }
    }).context("No se pudo iniciar el análisis de sonoridad")?;
    Ok(())
}

/// What to store for an analysis. `None` leaves the sound pending, so the
/// next check measures it again.
fn outcome(result: Result<Option<MeasuredLoudness>>) -> Option<MeasuredLoudness> {
    match result {
        Ok(measured) => measured,
        Err(error) if is_temporary(&error) => None,
        // An unreadable format would fail again, so it is stored as
        // silence, which keeps unity gain and is not analyzed again.
        Err(_) => Some(MeasuredLoudness {
            centi_lufs: None,
            centi_dbtp: Some(SILENCE_CENTI_DBTP),
        }),
    }
}

/// Whether the file could not be read for now: another program holds it, or
/// it is being moved or replaced. Damaged audio ends with other errors.
fn is_temporary(error: &anyhow::Error) -> bool {
    use std::io::ErrorKind;
    // ERROR_SHARING_VIOLATION and ERROR_LOCK_VIOLATION.
    const IN_USE: [i32; 2] = [32, 33];
    error
        .chain()
        .filter_map(|cause| cause.downcast_ref::<std::io::Error>())
        .any(|error| {
            error
                .raw_os_error()
                .is_some_and(|code| IN_USE.contains(&code))
                || matches!(
                    error.kind(),
                    ErrorKind::NotFound
                        | ErrorKind::PermissionDenied
                        | ErrorKind::ResourceBusy
                        | ErrorKind::Interrupted
                        | ErrorKind::WouldBlock
                        | ErrorKind::TimedOut
                )
        })
}

/// Sounds of the index that still need a measurement.
fn pending(records: &[SoundIndexRecord]) -> Vec<(String, PathBuf, Fingerprint)> {
    records
        .iter()
        .filter(|record| record.loudness.and_then(|value| value.centi_dbtp).is_none())
        .map(|record| {
            (
                record.id.clone(),
                PathBuf::from(&record.absolute_path),
                record.fingerprint.clone(),
            )
        })
        .collect()
}

fn store_result(
    state: &AppState,
    path: &Path,
    fingerprint: &Fingerprint,
    measured: MeasuredLoudness,
) {
    let mut store = state.settings.lock();
    if let Some(record) = store.data.sounds.iter_mut().find(|record| {
        Path::new(&record.absolute_path) == path && &record.fingerprint == fingerprint
    }) {
        record.loudness = Some(measured);
        store.schedule_play_save();
    }
}

fn analyze(path: &Path, enabled: &AtomicBool) -> Result<Option<MeasuredLoudness>> {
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
    let mut decoder =
        crate::audio::codecs().make_audio_decoder(params, &AudioDecoderOptions::default())?;
    let mut analysis: Option<(AudioSpec, Option<StereoDownmix>, EbuR128)> = None;
    let mut samples = Vec::<f32>::new();
    let mut stereo = Vec::<f32>::new();
    let mut packets = crate::audio::Packets::new(media.as_mut());
    while enabled.load(Ordering::Relaxed) {
        let Some(packet) = packets.next_packet()? else {
            break;
        };
        if packet.track_id != track.id {
            continue;
        }
        let Ok(decoded) = decoder.decode(&packet) else {
            continue;
        };
        let spec = decoded.spec();
        let (initial, downmix, meter) = match analysis.as_mut() {
            Some(analysis) => analysis,
            None => {
                let downmix = StereoDownmix::new(spec.channels());
                let channels = if downmix.is_some() {
                    2
                } else {
                    spec.channels().count() as u32
                };
                let meter = EbuR128::new(channels, spec.rate(), Mode::I | Mode::TRUE_PEAK)?;
                analysis.insert((spec.clone(), downmix, meter))
            }
        };
        anyhow::ensure!(
            initial == spec,
            "El formato de audio cambió durante el análisis"
        );
        samples.clear();
        decoded.copy_to_vec_interleaved(&mut samples);
        if let Some(downmix) = downmix {
            stereo.clear();
            stereo.extend(
                samples
                    .chunks_exact(spec.channels().count())
                    .flat_map(|frame| downmix.frame(frame)),
            );
            meter.add_frames_f32(&stereo)?;
        } else {
            meter.add_frames_f32(&samples)?;
        }
    }
    if !enabled.load(Ordering::Relaxed) {
        return Ok(None);
    }
    let (_, _, mut meter) = analysis.context("No hay muestras de audio para analizar")?;
    let centi_lufs = meter
        .loudness_global()
        .ok()
        .filter(|value| value.is_finite())
        .map(|value| (value * 100.0).round() as i32);

    // Let the oversampling filter emit peaks near the end of the file.
    samples.resize(64 * meter.channels() as usize, 0.0);
    samples.fill(0.0);
    meter.add_frames_f32(&samples)?;
    let peak = (0..meter.channels()).try_fold(0.0f64, |peak, channel| {
        meter.true_peak(channel).map(|value| peak.max(value))
    })?;
    let centi_dbtp = if peak > 0.0 {
        (2_000.0 * peak.log10()).ceil() as i32
    } else {
        SILENCE_CENTI_DBTP
    };
    Ok(Some(MeasuredLoudness {
        centi_lufs,
        centi_dbtp: Some(centi_dbtp),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uses_unity_without_data_and_limits_boost() {
        assert_eq!(gain(None), 1.0);
        assert_eq!(
            gain(Some(MeasuredLoudness {
                centi_lufs: Some(-1600),
                centi_dbtp: Some(-200)
            })),
            1.0
        );
        assert!(
            (gain(Some(MeasuredLoudness {
                centi_lufs: Some(-6000),
                centi_dbtp: Some(-2_000)
            })) - 3.981_072)
                .abs()
                < 1e-5
        );
        assert!(
            gain(Some(MeasuredLoudness {
                centi_lufs: Some(-1000),
                centi_dbtp: Some(-200)
            })) < 1.0
        );
    }

    #[test]
    fn caps_gain_for_percussive_clips_and_ignores_unmeasured_legacy_peaks() {
        let legacy: MeasuredLoudness = serde_json::from_str(r#"{"centiLufs":-3000}"#).unwrap();
        assert_eq!(gain(Some(legacy)), 1.0);
        let peak = -50;
        let level = 10.0f32.powf(peak as f32 / 2_000.0);
        let safe = gain(Some(MeasuredLoudness {
            centi_lufs: Some(-3000),
            centi_dbtp: Some(peak),
        }));
        assert!(safe < 1.0);
        assert!((safe * level - 10.0f32.powf(-1.0 / 20.0)).abs() < 1e-6);
    }

    #[test]
    fn measures_only_listed_sounds_that_lack_a_peak() {
        let record = |id: &str, loudness| SoundIndexRecord {
            id: id.into(),
            absolute_path: format!("C:\\Audio\\{id}.mp3"),
            fingerprint: Fingerprint {
                size: 1,
                modified_ms: 1,
            },
            shortcut: None,
            stats: Default::default(),
            trim: None,
            loudness,
            missing_since_ms: None,
        };
        let records = [
            record("nuevo", None),
            record(
                "anterior",
                Some(MeasuredLoudness {
                    centi_lufs: Some(-1600),
                    centi_dbtp: None,
                }),
            ),
            record(
                "medido",
                Some(MeasuredLoudness {
                    centi_lufs: Some(-1600),
                    centi_dbtp: Some(-100),
                }),
            ),
        ];
        let mut tasks = pending(&records);
        let ids: Vec<_> = tasks.iter().map(|(id, ..)| id.as_str()).collect();
        assert_eq!(ids, ["nuevo", "anterior"]);
        crate::library::LibraryManager::default().retain_listed(&mut tasks, |(id, ..)| id);
        assert!(
            tasks.is_empty(),
            "sounds outside the library are not measured"
        );
    }

    #[cfg(windows)]
    #[test]
    fn retries_a_sound_in_use_but_not_an_invalid_one() {
        use std::os::windows::fs::OpenOptionsExt;
        let directory = tempfile::tempdir().unwrap();
        let enabled = AtomicBool::new(true);
        let locked = directory.path().join("en uso.wav");
        crate::library::write_test_wav(&locked, 1_000);
        {
            let _exclusive = std::fs::OpenOptions::new()
                .read(true)
                .share_mode(0)
                .open(&locked)
                .unwrap();
            assert_eq!(outcome(analyze(&locked, &enabled)), None);
        }
        assert!(
            outcome(analyze(&locked, &enabled))
                .unwrap()
                .centi_lufs
                .is_some()
        );

        let invalid = directory.path().join("inválido.mp3");
        std::fs::write(&invalid, b"no es audio").unwrap();
        assert_eq!(
            outcome(analyze(&invalid, &enabled)),
            Some(MeasuredLoudness {
                centi_lufs: None,
                centi_dbtp: Some(SILENCE_CENTI_DBTP),
            })
        );
    }

    #[test]
    fn measures_an_ogg_without_its_end_flag_like_the_complete_one() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("nota de voz.ogg");
        crate::audio::write_ogg_without_end_flag(&path);
        let original = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/opus-tone.ogg");
        let enabled = AtomicBool::new(true);
        let measured = analyze(&path, &enabled).unwrap();
        assert!(measured.is_some_and(|loudness| loudness.centi_lufs.is_some()));
        assert_eq!(measured, analyze(&original, &enabled).unwrap());

        let truncated = directory.path().join("cortado.wav");
        crate::library::write_test_wav(&truncated, 1_000);
        let wav = std::fs::read(&truncated).unwrap();
        std::fs::write(&truncated, &wav[..44 + 500 * 48 * 2]).unwrap();
        assert!(analyze(&truncated, &enabled).unwrap().is_some());
    }

    #[test]
    fn analyzes_a_tone_without_accessing_user_files() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("tone.wav");
        crate::library::write_test_wav(&path, 1_000);
        let measured = analyze(&path, &AtomicBool::new(true)).unwrap().unwrap();
        assert!((-2_000..-1_200).contains(&measured.centi_lufs.unwrap()));
        assert!((-1_250..-1_200).contains(&measured.centi_dbtp.unwrap()));
    }
}
