use crate::{
    AppState,
    audio::AudioEngine,
    default_audio,
    models::{
        AppSettings, AudioDevices, AudioSettings, BootstrapData, EmptyTrashResult, LibrarySnapshot,
        OutputChange, OutputMode, PlaybackState, SoundTrim, TrashEntry,
    },
    playback,
    settings::{DefaultInputRestore, SettingsStore},
    shortcuts, trash, watcher,
};
use anyhow::{Context, Result, bail};
use parking_lot::Mutex;
use std::path::PathBuf;
use tauri::{AppHandle, Emitter, Manager, State};

type CommandResult<T> = std::result::Result<T, String>;
fn command<T>(result: Result<T>) -> CommandResult<T> {
    result.map_err(|error| format!("{error:#}"))
}

#[tauri::command]
pub fn bootstrap(app: AppHandle, state: State<AppState>) -> CommandResult<BootstrapData> {
    command((|| {
        let (library, settings, trash_entries) = {
            let mut store = state.settings.lock();
            let library = state.library.scan(&mut store)?;
            (
                library,
                store.data.settings.clone(),
                store.data.trash.clone(),
            )
        };
        if let Some(root) = settings.root.as_deref() {
            let _ = watcher::start(app.clone(), PathBuf::from(root));
        }
        let devices = AudioEngineFacade::devices().unwrap_or_default();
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
            emit_error(&app, format!("Audio todavía no activado: {error:#}"));
        }
        refresh_shortcuts(&app);
        sync_default_input(&app, &state, Some(&devices));
        let (settings, recovery_warning) = {
            let mut store = state.settings.lock();
            (store.data.settings.clone(), store.recovery_warning.take())
        };
        let repeat_current = state.playback_queue.lock().repeat_current;
        crate::perf_log::ready();
        Ok(BootstrapData {
            library,
            settings,
            playback: state.audio.state(),
            repeat_current,
            devices,
            trash: trash_entries,
            #[cfg(windows)]
            tool_updates_available: crate::import_audio::manifest::enabled(),
            recovery_warning,
        })
    })())
}

#[tauri::command]
pub fn set_library_root(
    app: AppHandle,
    state: State<AppState>,
    path: String,
) -> CommandResult<LibrarySnapshot> {
    command((|| {
        let path = PathBuf::from(path);
        if !path.is_dir() {
            bail!("La carpeta elegida no existe o no es accesible");
        }
        let canonical = path.canonicalize()?;
        let snapshot = {
            let mut store = state.settings.lock();
            if canonical.starts_with(store.data_dir().join("trash")) {
                bail!("La papelera de Sonidos no se puede usar como biblioteca");
            }
            #[cfg(windows)]
            if canonical.starts_with(store.data_dir().join(crate::import_audio::DATA_FOLDER)) {
                bail!("El espacio privado de importación no se puede usar como biblioteca");
            }
            store.update(|data| {
                data.settings.root = Some(canonical.to_string_lossy().into_owned());
                Ok(())
            })?;
            state.library.scan(&mut store)?
        };
        watcher::start(app.clone(), canonical)?;
        app.emit("library-changed", &snapshot)?;
        Ok(snapshot)
    })())
}

#[tauri::command]
pub fn rescan_library(app: AppHandle, state: State<AppState>) -> CommandResult<LibrarySnapshot> {
    mutate_library(&app, &state, |manager, store| manager.scan(store))
}

#[tauri::command]
pub fn library_snapshot(state: State<AppState>, after_revision: u64) -> Option<LibrarySnapshot> {
    state.library.snapshot_after(after_revision)
}

#[tauri::command]
pub fn set_library_explorer_order(state: State<AppState>, enabled: bool) {
    state.directory_order.lock().set_enabled(enabled);
}

#[tauri::command]
pub fn create_category(
    app: AppHandle,
    state: State<AppState>,
    parent: String,
    name: String,
) -> CommandResult<LibrarySnapshot> {
    mutate_library(&app, &state, |manager, store| {
        manager.create_category(store, &parent, &name)
    })
}
#[tauri::command]
pub fn rename_category(
    app: AppHandle,
    state: State<AppState>,
    path: String,
    name: String,
) -> CommandResult<LibrarySnapshot> {
    mutate_library(&app, &state, |manager, store| {
        manager.rename_category(store, &path, &name)
    })
}
#[tauri::command]
pub fn delete_category(
    app: AppHandle,
    state: State<AppState>,
    path: String,
) -> CommandResult<LibrarySnapshot> {
    let _queue = state.playback_queue.lock();
    mutate_library(&app, &state, |manager, store| {
        trash::move_category_to_trash(manager, store, &path, |source| {
            if state.audio.is_playing_in(source) {
                let _ = app.emit("playback-changed", state.audio.stop());
            }
        })
    })
}
#[tauri::command]
pub fn rename_sound(
    app: AppHandle,
    state: State<AppState>,
    sound_id: String,
    name: String,
) -> CommandResult<LibrarySnapshot> {
    mutate_library(&app, &state, |manager, store| {
        manager.rename_sound(store, &sound_id, &name)
    })
}
#[tauri::command]
pub fn move_sound(
    app: AppHandle,
    state: State<AppState>,
    sound_id: String,
    category: String,
) -> CommandResult<LibrarySnapshot> {
    mutate_library(&app, &state, |manager, store| {
        manager.move_sound(store, &sound_id, &category)
    })
}

#[tauri::command]
pub fn play_sound(
    app: AppHandle,
    state: State<AppState>,
    sound_id: String,
    toggle_existing: Option<bool>,
) -> CommandResult<PlaybackState> {
    command((|| {
        let mut queue = state.playback_queue.lock();
        let playback = if toggle_existing.unwrap_or(false)
            && state.audio.current_sound_id().as_deref() == Some(&sound_id)
        {
            state.audio.toggle_pause()
        } else {
            let playback = playback::play(&app, &state, &sound_id)?;
            queue.record_selection(&sound_id);
            playback
        };
        app.emit("playback-changed", &playback)?;
        Ok(playback)
    })())
}

#[tauri::command]
pub fn set_playback_queue(state: State<AppState>, sound_ids: Vec<String>) {
    let mut queue = state.playback_queue.lock();
    let current = state.audio.current_sound_id();
    queue.replace(sound_ids, current.as_deref());
}

#[tauri::command]
pub fn set_continuous_playback(state: State<AppState>, enabled: bool) -> CommandResult<bool> {
    command((|| {
        let _queue = state.playback_queue.lock();
        let mut store = state.settings.lock();
        store
            .update(|data| {
                data.settings.continuous_playback = enabled;
                Ok(())
            })
            .context("No se pudo guardar el modo de reproducción")?;
        Ok(enabled)
    })())
}

#[tauri::command]
pub fn set_repeat_current(state: State<AppState>, enabled: bool) -> bool {
    state.playback_queue.lock().repeat_current = enabled;
    enabled
}

#[tauri::command]
pub fn set_shuffle(
    app: AppHandle,
    state: State<AppState>,
    sound_ids: Vec<String>,
) -> CommandResult<()> {
    command(toggle_shuffle(&app, &state, Some(sound_ids)))
}

fn toggle_shuffle(app: &AppHandle, state: &AppState, sound_ids: Option<Vec<String>>) -> Result<()> {
    let mut queue = state.playback_queue.lock();
    let current = state.audio.current_sound_id();
    if let Some(sound_ids) = sound_ids {
        queue.replace(sound_ids, current.as_deref());
    }
    let enabled = !queue.shuffle_enabled();
    queue.set_shuffle(enabled, current.as_deref());
    app.emit("shuffle-changed", enabled)?;
    Ok(())
}

#[tauri::command]
pub fn skip_playback(
    app: AppHandle,
    state: State<AppState>,
    previous: bool,
) -> CommandResult<PlaybackState> {
    command(skip(&app, &state, previous))
}

fn skip(app: &AppHandle, state: &AppState, previous: bool) -> Result<PlaybackState> {
    let mut queue = state.playback_queue.lock();
    if let Some(playback) = queue.skip(app, state, previous)? {
        app.emit("playback-changed", &playback)?;
        Ok(playback)
    } else {
        Ok(state.audio.state())
    }
}

#[tauri::command]
pub fn toggle_pause(app: AppHandle, state: State<AppState>) -> CommandResult<PlaybackState> {
    let _queue = state.playback_queue.lock();
    let playback = state.audio.toggle_pause();
    let _ = app.emit("playback-changed", &playback);
    Ok(playback)
}
#[tauri::command]
pub fn stop_playback(app: AppHandle, state: State<AppState>) -> CommandResult<PlaybackState> {
    let _queue = state.playback_queue.lock();
    let playback = state.audio.stop();
    let _ = app.emit("playback-changed", &playback);
    Ok(playback)
}
#[tauri::command]
pub fn get_playback_state(state: State<AppState>) -> PlaybackState {
    let _queue = state.playback_queue.lock();
    state.audio.state()
}
#[tauri::command]
pub fn seek_playback(
    app: AppHandle,
    state: State<AppState>,
    position_ms: u64,
) -> CommandResult<PlaybackState> {
    command((|| {
        let _queue = state.playback_queue.lock();
        let settings = state.settings.lock().data.settings.audio.clone();
        let playback = state.audio.seek(position_ms, &settings)?;
        app.emit("playback-changed", &playback)?;
        Ok(playback)
    })())
}

#[tauri::command]
pub fn set_output(
    app: AppHandle,
    state: State<AppState>,
    output_mode: OutputMode,
) -> CommandResult<OutputChange> {
    command((|| {
        let _queue = state.playback_queue.lock();
        let mut audio = state.settings.lock().data.settings.audio.clone();
        audio.output_mode = output_mode;
        let had_virtual_output = state.audio.has_virtual_output();

        let playback =
            if audio.output_mode != OutputMode::SoloYo && !state.audio.has_virtual_output() {
                let devices = AudioEngineFacade::devices()?;
                let Some(cable) =
                    devices.virtual_output_for_chat(audio.virtual_output_device.as_deref())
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
            recover_chat_default(&app, &state);
        } else if let Ok(devices) = AudioEngineFacade::devices() {
            sync_default_input(&app, &state, Some(&devices));
        }
        app.emit("playback-changed", &playback)?;
        Ok(OutputChange::Applied { audio, playback })
    })())
}

#[tauri::command]
pub fn set_volumes(
    state: State<AppState>,
    local_volume: f32,
    transmit_volume: f32,
    persist: bool,
) -> CommandResult<PlaybackState> {
    command((|| {
        if !(0.0..=1.0).contains(&local_volume) || !(0.0..=1.0).contains(&transmit_volume) {
            bail!("Los volúmenes deben estar entre 0 y 1");
        }
        let _queue = state.playback_queue.lock();
        let mut store = state.settings.lock();
        store.data.settings.audio.local_volume = local_volume;
        store.data.settings.audio.transmit_volume = transmit_volume;
        let mode = store.data.settings.audio.output_mode.clone();
        let playback = state.audio.set_output(mode, local_volume, transmit_volume);
        if persist {
            store.save()?;
        }
        Ok(playback)
    })())
}

#[tauri::command]
pub fn list_audio_devices() -> CommandResult<AudioDevices> {
    command(AudioEngineFacade::devices())
}

#[tauri::command]
pub fn configure_audio(
    app: AppHandle,
    state: State<AppState>,
    audio: AudioSettings,
    manage_default_input: Option<bool>,
) -> CommandResult<AppSettings> {
    let _queue = state.playback_queue.lock();
    command(apply_audio_configuration(
        &app,
        &state,
        audio,
        manage_default_input,
    ))
}

fn apply_audio_configuration(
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
    let devices = AudioEngineFacade::devices().ok();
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
    let settings = apply_audio_configuration(app, &state, audio, None)?;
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
    if let Ok(devices) = AudioEngineFacade::devices() {
        sync_default_input(app, state, Some(&devices));
    }
}

#[tauri::command]
pub fn open_vb_cable_download() -> CommandResult<()> {
    #[cfg(windows)]
    {
        use std::ptr::null;
        use windows_sys::Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL};

        let url: Vec<u16> = "https://vb-audio.com/Cable/\0".encode_utf16().collect();
        // The operating system opens a fixed vendor URL in the default browser.
        let result = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                null(),
                url.as_ptr(),
                null(),
                null(),
                SW_SHOWNORMAL,
            )
        };
        if result as isize > 32 {
            return Ok(());
        }
    }
    Err("Abrí https://vb-audio.com/Cable/ en tu navegador".into())
}

#[tauri::command]
pub async fn install_vb_cable(app: AppHandle) -> CommandResult<AudioDevices> {
    tauri::async_runtime::spawn_blocking(move || {
        command((|| {
            let devices = AudioEngineFacade::devices()?;
            if devices.virtual_available {
                return Ok(devices);
            }
            crate::cable_setup::open_installer(&app.path().app_local_data_dir()?)?;
            AudioEngineFacade::devices()
        })())
    })
    .await
    .map_err(|error| format!("No se pudo completar el asistente de audio: {error}"))?
}

#[tauri::command]
pub fn set_shortcut(
    app: AppHandle,
    state: State<AppState>,
    target: String,
    accelerator: Option<String>,
) -> CommandResult<AppSettings> {
    command((|| {
        if !target.starts_with("sound:")
            && !matches!(
                target.strip_prefix("action:"),
                Some("playPause" | "stop" | "previous" | "next" | "shuffle" | "configureAudio")
            )
        {
            bail!("Destino de atajo inválido");
        }
        let accelerator = accelerator
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty());
        shortcuts::validate_unique(&app, &target, accelerator.as_deref())?;
        shortcuts::check_available(&app, accelerator.as_deref())?;
        state.settings.lock().update(|data| {
            if let Some(id) = target.strip_prefix("sound:") {
                let sound = data
                    .sounds
                    .iter_mut()
                    .find(|sound| sound.id == id)
                    .context("El sonido ya no existe")?;
                sound.shortcut = accelerator;
            } else if let Some(action) = target.strip_prefix("action:") {
                if let Some(value) = accelerator {
                    data.settings.action_shortcuts.insert(action.into(), value);
                } else {
                    data.settings.action_shortcuts.remove(action);
                }
            }
            Ok(())
        })?;
        shortcuts::register_all(&app)?;
        let settings = state.settings.lock().data.settings.clone();
        if target.starts_with("sound:") {
            let snapshot = {
                let mut store = state.settings.lock();
                state.library.scan(&mut store)?
            };
            app.emit("library-changed", snapshot)?;
        }
        Ok(settings)
    })())
}

#[tauri::command]
pub fn set_shortcut_capture(app: AppHandle, active: bool) -> CommandResult<bool> {
    command(shortcuts::set_capture(&app, active).map(|()| active))
}

#[tauri::command]
pub fn set_shortcuts_enabled(
    app: AppHandle,
    state: State<AppState>,
    enabled: bool,
) -> CommandResult<AppSettings> {
    command((|| {
        state.settings.lock().update(|data| {
            data.settings.shortcuts_enabled = enabled;
            Ok(())
        })?;
        refresh_shortcuts(&app);
        Ok(state.settings.lock().data.settings.clone())
    })())
}

#[tauri::command]
pub fn set_start_minimized(state: State<AppState>, enabled: bool) -> CommandResult<AppSettings> {
    command(state.settings.lock().update(|data| {
        data.settings.start_minimized = enabled;
        Ok(data.settings.clone())
    }))
}

#[tauri::command]
pub fn set_media_preferences(
    app: AppHandle,
    state: State<AppState>,
    extra_audio_formats: Option<bool>,
    normalize_audio: Option<bool>,
) -> CommandResult<AppSettings> {
    command((|| {
        let (settings, library) = {
            let mut store = state.settings.lock();
            store.update(|data| {
                if let Some(extra) = extra_audio_formats {
                    data.settings.extra_audio_formats = extra;
                }
                if let Some(normalize) = normalize_audio {
                    data.settings.normalize_audio = normalize;
                }
                Ok(())
            })?;
            let library = extra_audio_formats
                .map(|_| state.library.scan(&mut store))
                .transpose()?;
            (store.data.settings.clone(), library)
        };
        state.loudness.set_enabled(settings.normalize_audio);
        if let Some(library) = library {
            refresh_shortcuts(&app);
            app.emit("library-changed", library)?;
        }
        Ok(settings)
    })())
}

#[tauri::command]
pub fn set_sound_trim(
    app: AppHandle,
    state: State<AppState>,
    sound_id: String,
    trim: Option<SoundTrim>,
) -> CommandResult<LibrarySnapshot> {
    mutate_library(&app, &state, |library, store| {
        library.set_trim(store, &sound_id, trim)
    })
}

#[tauri::command]
pub fn trash_sound(
    app: AppHandle,
    state: State<AppState>,
    sound_id: String,
) -> CommandResult<LibrarySnapshot> {
    let _queue = state.playback_queue.lock();
    mutate_library(&app, &state, |manager, store| {
        trash::move_sound_to_trash(manager, store, &sound_id, |source| {
            if state.audio.is_playing_in(source) {
                let _ = app.emit("playback-changed", state.audio.stop());
            }
        })
    })
}
#[tauri::command]
pub fn restore_trash(
    app: AppHandle,
    state: State<AppState>,
    entry_id: String,
) -> CommandResult<LibrarySnapshot> {
    let mut taken = Vec::new();
    let snapshot = mutate_library(&app, &state, |manager, store| {
        taken = trash::taken_shortcuts(store, &entry_id);
        trash::restore(manager, store, &entry_id)
    })?;
    if !taken.is_empty() {
        emit_error(
            &app,
            format!(
                "Se restauró sin estos atajos, porque ya los usa otro sonido o acción: {}",
                taken.join(", ")
            ),
        );
    }
    Ok(snapshot)
}
#[tauri::command]
pub fn empty_trash(state: State<AppState>) -> CommandResult<EmptyTrashResult> {
    command({
        let mut store = state.settings.lock();
        trash::empty(&mut store)
    })
}
#[tauri::command]
pub fn get_trash(state: State<AppState>) -> Vec<TrashEntry> {
    state.settings.lock().data.trash.clone()
}

/// Registers the shortcuts again and reports the ones that did not work. The
/// others stay available, so the calling operation is not a failure.
fn refresh_shortcuts(app: &AppHandle) {
    if let Err(error) = shortcuts::register_all(app) {
        emit_error(app, format!("No se activaron todos los atajos. {error:#}"));
    }
}

fn mutate_library<F>(
    app: &AppHandle,
    state: &State<AppState>,
    operation: F,
) -> CommandResult<LibrarySnapshot>
where
    F: FnOnce(
        &crate::library::LibraryManager,
        &mut crate::settings::SettingsStore,
    ) -> Result<LibrarySnapshot>,
{
    command((|| {
        let snapshot = {
            let mut store = state.settings.lock();
            operation(&state.library, &mut store)?
        };
        // Renaming or moving the sound that plays, or its folder, keeps its id.
        if let Some(id) = state.audio.current_sound_id()
            && let Ok(path) = state.library.sound_path(&id)
        {
            state.audio.relocate_current(&id, path);
        }
        app.emit("library-changed", &snapshot)?;
        let _ = shortcuts::register_all(app);
        Ok(snapshot)
    })())
}

pub fn dispatch_shortcut(app: &AppHandle, target: &str) -> Result<()> {
    let state = app.state::<AppState>();
    if let Some(id) = target.strip_prefix("sound:") {
        crate::perf_log::measure_shortcut(|| {
            let mut queue = state.playback_queue.lock();
            let playback = playback::play(app, &state, id)?;
            queue.record_selection(id);
            app.emit("playback-changed", playback)?;
            Ok::<_, anyhow::Error>(())
        })?;
        return Ok(());
    }
    match target.strip_prefix("action:") {
        Some("playPause") => {
            let mut queue = state.playback_queue.lock();
            let playback = if state.audio.current_sound_id().is_some() {
                state.audio.toggle_pause()
            } else if let Some(playback) = queue.skip(app, &state, false)? {
                playback
            } else {
                return Ok(());
            };
            app.emit("playback-changed", playback)?;
        }
        Some("stop") => {
            let _queue = state.playback_queue.lock();
            let playback = state.audio.stop();
            app.emit("playback-changed", playback)?;
        }
        Some("next") | Some("previous") => {
            skip(app, &state, target.ends_with("previous"))?;
        }
        Some("shuffle") => toggle_shuffle(app, &state, None)?,
        Some("configureAudio") => {
            crate::show_window(app);
            app.emit("configure-audio-requested", ())?;
        }
        _ => bail!("Acción de atajo desconocida"),
    }
    Ok(())
}

pub fn emit_error(app: &AppHandle, error: impl ToString) {
    let _ = app.emit("backend-error", error.to_string());
}

struct AudioEngineFacade;
impl AudioEngineFacade {
    fn devices() -> Result<AudioDevices> {
        crate::audio::AudioEngine::list_devices()
    }
}

fn sync_default_input(app: &AppHandle, state: &AppState, devices: Option<&AudioDevices>) {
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
