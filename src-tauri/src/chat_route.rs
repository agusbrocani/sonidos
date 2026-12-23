//! The chat route: the virtual cable that receives the sounds and the
//! microphone, the microphone pinned for that mix, and the Windows default
//! input that chat apps follow. Commands, the tray and the playback monitor
//! delegate here, so the rules of the route live in one place.

use crate::{
    AppState,
    audio::AudioEngine,
    default_audio, emit_error,
    models::{AppSettings, AudioDevices, AudioSettings, OutputChange, OutputMode},
    settings::{DefaultInputRestore, SettingsStore},
};
use anyhow::{Result, bail};
use parking_lot::Mutex;
use tauri::{AppHandle, Emitter, Manager};

/// Opens the audio configured at startup, with the chat microphone pinned,
/// and returns the devices that were found.
pub fn start(app: &AppHandle, state: &AppState) -> AudioDevices {
    let devices = AudioEngine::list_devices().unwrap_or_default();
    let audio = {
        let mut store = state.settings.lock();
        let mut audio = store.data.settings.audio.clone();
        pin_chat_input(
            &mut audio,
            store.data.settings.manage_default_input,
            store.data.default_input_restore.as_ref(),
            &devices,
        );
        store.data.settings.audio.input_device = audio.input_device.clone();
        audio
    };
    if let Err(error) = state.audio.configure_for_playback(&audio) {
        emit_error(app, format!("Audio todavía no activado: {error:#}"));
    }
    devices
}

pub fn set_output(
    app: &AppHandle,
    state: &AppState,
    output_mode: OutputMode,
) -> Result<OutputChange> {
    let mut audio = state.settings.lock().data.settings.audio.clone();
    audio.output_mode = output_mode;
    let had_virtual_output = state.audio.has_virtual_output();

    let playback = if audio.output_mode != OutputMode::SoloYo && !state.audio.has_virtual_output() {
        let devices = AudioEngine::list_devices()?;
        let Some(cable) = devices.virtual_output_for_chat(audio.virtual_output_device.as_deref())
        else {
            return Ok(OutputChange::SetupRequired { devices });
        };
        audio.virtual_output_device = Some(cable.to_owned());
        {
            let store = state.settings.lock();
            pin_chat_input(
                &mut audio,
                store.data.settings.manage_default_input,
                store.data.default_input_restore.as_ref(),
                &devices,
            );
        }
        state.audio.configure_preserving_playback(&audio)?;
        state.audio.state()
    } else {
        state.audio.set_output(
            audio.output_mode.clone(),
            audio.local_volume,
            audio.transmit_volume,
        )
    };
    save_audio(&state.settings, &state.audio, &audio, None)?;
    if state.audio.has_virtual_output() && had_virtual_output {
        // Switching between modes keeps the same chat route. Selecting the
        // Windows input again would make chat apps reopen the microphone
        // mid-sentence and would undo a manual choice, so only an
        // activation that is still missing is retried.
        recover_chat_default(app, state);
    } else if let Ok(devices) = AudioEngine::list_devices() {
        sync_default_input(app, state, Some(&devices));
    }
    app.emit("playback-changed", &playback)?;
    Ok(OutputChange::Applied { audio, playback })
}

pub fn configure(
    app: &AppHandle,
    state: &AppState,
    mut audio: AudioSettings,
    manage_default_input: Option<bool>,
) -> Result<AppSettings> {
    if !(0.0..=1.0).contains(&audio.local_volume) || !(0.0..=1.0).contains(&audio.transmit_volume) {
        bail!("Los volúmenes deben estar entre 0 y 1");
    }
    if audio.virtual_output_device.is_none() {
        audio.output_mode = OutputMode::SoloYo;
    }
    let devices = AudioEngine::list_devices().ok();
    if let Some(devices) = &devices {
        let store = state.settings.lock();
        pin_chat_input(
            &mut audio,
            manage_default_input.unwrap_or(store.data.settings.manage_default_input),
            store.data.default_input_restore.as_ref(),
            devices,
        );
    }
    state.audio.configure_preserving_playback(&audio)?;
    save_audio(&state.settings, &state.audio, &audio, manage_default_input)?;
    sync_default_input(app, state, devices.as_ref());
    let settings = state.settings.lock().data.settings.clone();
    app.emit("playback-changed", state.audio.state())?;
    Ok(settings)
}

/// Saves the audio settings the engine already uses. If the save fails, the
/// engine goes back to the previous settings, as the store does.
fn save_audio(
    settings: &Mutex<SettingsStore>,
    engine: &AudioEngine,
    audio: &AudioSettings,
    manage_default_input: Option<bool>,
) -> Result<()> {
    let mut store = settings.lock();
    let previous = store.data.settings.audio.clone();
    let Err(error) = store.update(|data| {
        data.settings.audio = audio.clone();
        if let Some(manage) = manage_default_input {
            data.settings.manage_default_input = manage;
        }
        Ok(())
    }) else {
        return Ok(());
    };
    drop(store);
    let same_devices = previous.input_device == audio.input_device
        && previous.local_output_device == audio.local_output_device
        && previous.virtual_output_device == audio.virtual_output_device;
    if !same_devices && let Err(rollback) = engine.configure_preserving_playback(&previous) {
        return Err(error.context(format!(
            "Tampoco se pudo volver a la configuración de audio anterior: {rollback:#}"
        )));
    }
    engine.set_output(
        previous.output_mode,
        previous.local_volume,
        previous.transmit_volume,
    );
    Err(error)
}

pub fn restore_windows_microphone(app: &AppHandle) -> Result<()> {
    let state = app.state::<AppState>();
    let _queue = state.playback_queue.lock();
    let mut audio = state.settings.lock().data.settings.audio.clone();
    audio.virtual_output_device = None;
    let settings = configure(app, &state, audio, None)?;
    app.emit("audio-settings-changed", settings.audio)?;
    Ok(())
}

pub fn restore_after_chat_failure(app: &AppHandle, state: &AppState) -> bool {
    let details = state.audio.state();
    let mut store = state.settings.lock();
    if store.data.default_input_restore.is_none() {
        drop(store);
        if let Some(error) = details.error.as_deref() {
            emit_error(app, error);
        }
        let _ = app.emit("playback-changed", details);
        return false;
    }
    let result = default_audio::restore(&mut store);
    drop(store);
    let _ = app.emit("playback-changed", &details);
    let context = details
        .error
        .as_deref()
        .unwrap_or("Se perdió la conexión con la ruta de chat");
    match result {
        Ok(()) => {
            emit_error(
                app,
                format!("{context}. Se restauró el micrófono de Windows."),
            );
            true
        }
        Err(error) => {
            emit_error(app, format!("{context}. {error:#}"));
            false
        }
    }
}

pub fn recover_chat_default(app: &AppHandle, state: &AppState) {
    let store = state.settings.lock();
    if !store.data.settings.manage_default_input || store.data.default_input_restore.is_some() {
        return;
    }
    drop(store);
    if let Ok(devices) = AudioEngine::list_devices() {
        sync_default_input(app, state, Some(&devices));
    }
}

pub fn sync_default_input(app: &AppHandle, state: &AppState, devices: Option<&AudioDevices>) {
    let result = {
        let mut store = state.settings.lock();
        apply_default_input(
            &mut store,
            state.audio.has_virtual_output(),
            devices,
            |store, endpoint| {
                #[cfg(windows)]
                let session = state
                    .guardian
                    .arm()
                    .map_err(|error| eprintln!("{error:#}"))
                    .ok();
                #[cfg(not(windows))]
                let session = None;
                default_audio::activate(store, endpoint, session)?;
                if let Err(error) = default_audio::verify_activation(endpoint) {
                    eprintln!("Windows no confirmó la entrada predeterminada: {error:#}");
                    emit_error(
                        app,
                        "Windows no aplicó el cambio de micrófono. Elegí CABLE Output en Discord o revisá la configuración de sonido.",
                    );
                }
                Ok(())
            },
            default_audio::restore,
        )
    };
    if let Err(error) = result {
        emit_error(
            app,
            format!("No se pudo cambiar automáticamente la entrada de Windows: {error:#}"),
        );
    }
}

/// Pins the chat microphone before the engine opens it, so the streams, the
/// saved settings and the interface use the same device from the start and
/// the first sound does not reopen the streams. Only a managed default input
/// can turn into the cable, so a manual setup keeps following Windows.
fn pin_chat_input(
    audio: &mut AudioSettings,
    manage_default_input: bool,
    restore: Option<&DefaultInputRestore>,
    devices: &AudioDevices,
) {
    if audio.virtual_output_device.is_some() && manage_default_input && audio.input_device.is_none()
    {
        audio.input_device =
            default_audio::chat_microphone(devices, restore).map(ToOwned::to_owned);
    }
}

fn apply_default_input(
    store: &mut SettingsStore,
    virtual_output: bool,
    devices: Option<&AudioDevices>,
    activate: impl FnOnce(&mut SettingsStore, &str) -> Result<()>,
    restore: impl FnOnce(&mut SettingsStore) -> Result<()>,
) -> Result<()> {
    if !virtual_output || !store.data.settings.manage_default_input {
        return restore(store);
    }
    if let Some(devices) = devices {
        if store.data.settings.audio.input_device.is_none() {
            // Pin the physical microphone before CABLE becomes the Windows
            // default. This prevents the next launch from capturing its own
            // virtual endpoint after an unclean shutdown.
            store.data.settings.audio.input_device =
                default_audio::chat_microphone(devices, store.data.default_input_restore.as_ref())
                    .map(ToOwned::to_owned);
        }
        match devices.chat_input_for_default() {
            Some(endpoint) => activate(store, endpoint),
            None => {
                let _ = restore(store);
                Err(anyhow::anyhow!(
                    "No se encontró CABLE Output para seleccionarlo como entrada predeterminada"
                ))
            }
        }
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::AudioDevice;

    fn input(id: &str, is_default: bool, is_virtual: bool) -> AudioDevice {
        AudioDevice {
            id: id.into(),
            name: id.into(),
            is_default,
            is_virtual,
        }
    }

    /// CABLE Output is the Windows default and a webcam is listed before the
    /// microphone that was the default before Sonidos selected the cable.
    fn cable_as_default() -> (AudioDevices, DefaultInputRestore) {
        let devices = AudioDevices {
            inputs: vec![
                input("wasapi:{0.0.1.00000000}.{webcam}", false, false),
                input("wasapi:{0.0.1.00000000}.{mic}", false, false),
                input("wasapi:{0.0.1.00000000}.{cable}", true, true),
            ],
            recommended_chat_input: Some("wasapi:{0.0.1.00000000}.{cable}".into()),
            ..AudioDevices::default()
        };
        let restore = DefaultInputRestore {
            target_endpoint: "{0.0.1.00000000}.{cable}".into(),
            console: Some("{0.0.1.00000000}.{MIC}".into()),
            ..DefaultInputRestore::default()
        };
        (devices, restore)
    }

    #[test]
    fn pins_the_microphone_that_was_default_before_the_cable() {
        let scratch = tempfile::tempdir().unwrap();
        let mut store = SettingsStore::load(scratch.path()).unwrap();
        let (devices, restore) = cable_as_default();
        store.data.default_input_restore = Some(restore);
        apply_default_input(&mut store, true, Some(&devices), |_, _| Ok(()), |_| Ok(())).unwrap();
        assert_eq!(
            store.data.settings.audio.input_device.as_deref(),
            Some("wasapi:{0.0.1.00000000}.{mic}")
        );
    }

    #[test]
    fn pins_the_chat_microphone_before_the_engine_opens_it() {
        let (devices, restore) = cable_as_default();
        let mut audio = AudioSettings {
            virtual_output_device: Some("wasapi:{0.0.0.00000000}.{cable-in}".into()),
            ..AudioSettings::default()
        };
        pin_chat_input(&mut audio, true, Some(&restore), &devices);
        assert_eq!(
            audio.input_device.as_deref(),
            Some("wasapi:{0.0.1.00000000}.{mic}")
        );

        // A choice already made is kept.
        audio.input_device = Some("wasapi:{0.0.1.00000000}.{webcam}".into());
        pin_chat_input(&mut audio, true, Some(&restore), &devices);
        assert_eq!(
            audio.input_device.as_deref(),
            Some("wasapi:{0.0.1.00000000}.{webcam}")
        );
    }

    #[test]
    fn leaves_the_microphone_unpinned_without_a_managed_chat_route() {
        let (devices, restore) = cable_as_default();
        let mut manual = AudioSettings {
            virtual_output_device: Some("wasapi:{0.0.0.00000000}.{cable-in}".into()),
            ..AudioSettings::default()
        };
        pin_chat_input(&mut manual, false, Some(&restore), &devices);
        assert_eq!(manual.input_device, None);

        let mut local_only = AudioSettings::default();
        pin_chat_input(&mut local_only, true, Some(&restore), &devices);
        assert_eq!(local_only.input_device, None);
    }

    #[test]
    fn a_failed_audio_save_returns_the_settings_and_the_engine_to_before() {
        let scratch = tempfile::tempdir().unwrap();
        let store = SettingsStore::load(scratch.path()).unwrap();
        let previous = store.data.settings.audio.clone();
        let settings = parking_lot::Mutex::new(store);
        let engine = crate::audio::AudioEngine::new(&previous);
        let applied = AudioSettings {
            local_volume: 0.25,
            transmit_volume: 0.35,
            ..previous.clone()
        };
        engine.set_output(
            applied.output_mode.clone(),
            applied.local_volume,
            applied.transmit_volume,
        );
        save_audio(&settings, &engine, &applied, Some(false)).unwrap();
        assert_eq!(settings.lock().data.settings.audio, applied);

        crate::settings::tests::break_saving(&settings.lock());
        let changed = AudioSettings {
            local_volume: 0.5,
            transmit_volume: 0.6,
            ..applied.clone()
        };
        engine.set_output(
            changed.output_mode.clone(),
            changed.local_volume,
            changed.transmit_volume,
        );
        assert!(save_audio(&settings, &engine, &changed, Some(true)).is_err());
        let store = settings.lock();
        assert_eq!(store.data.settings.audio, applied);
        assert!(!store.data.settings.manage_default_input);
        let playback = engine.state();
        assert_eq!(playback.local_volume, applied.local_volume);
        assert_eq!(playback.transmit_volume, applied.transmit_volume);
    }

    #[test]
    fn manual_input_restores_pending_default_without_activating_the_cable() {
        let scratch = tempfile::tempdir().unwrap();
        let mut store = SettingsStore::load(scratch.path()).unwrap();
        assert!(store.data.settings.manage_default_input);
        store.data.settings.manage_default_input = false;
        let mut restored = false;
        apply_default_input(
            &mut store,
            true,
            Some(&AudioDevices::default()),
            |_, _| panic!("manual input must not activate the cable"),
            |_| {
                restored = true;
                Ok(())
            },
        )
        .unwrap();
        assert!(restored);
        store.save().unwrap();
        let saved = SettingsStore::load(scratch.path()).unwrap();
        assert!(!saved.data.settings.manage_default_input);
    }
}
