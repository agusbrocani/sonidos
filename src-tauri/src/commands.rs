use crate::{
    AppState, default_audio,
    models::{
        AppSettings, AudioDevices, AudioSettings, BootstrapData, EmptyTrashResult, LibrarySnapshot,
        OutputChange, OutputMode, PlaybackState, TrashEntry,
    },
    shortcuts, trash, watcher,
};
use anyhow::{Context, Result, bail};
use std::path::PathBuf;
use tauri::{AppHandle, Emitter, Manager, State};

type CommandResult<T> = std::result::Result<T, String>;
fn command<T>(result: Result<T>) -> CommandResult<T> {
    result.map_err(|error| format!("{error:#}"))
}

#[tauri::command]
pub fn greet() -> String {
    "Rust y React están conectados".into()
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
        if let Err(error) = state.audio.configure_for_playback(&settings.audio) {
            emit_error(&app, format!("Audio todavía no activado: {error:#}"));
        }
        if let Err(error) = shortcuts::register_all(&app) {
            emit_error(
                &app,
                format!("No se restauraron todos los atajos: {error:#}"),
            );
        }
        let devices = AudioEngineFacade::devices().unwrap_or_default();
        sync_default_input(&app, &state, &devices);
        let settings = state.settings.lock().data.settings.clone();
        Ok(BootstrapData {
            greeting: greet(),
            library,
            settings,
            playback: state.audio.state(),
            devices,
            trash: trash_entries,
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
            store.data.settings.root = Some(canonical.to_string_lossy().into_owned());
            store.save()?;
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
    mutate_library(&app, &state, |manager, store| {
        trash::move_category_to_trash(manager, store, &path)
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
    _state: State<AppState>,
    sound_id: String,
) -> CommandResult<PlaybackState> {
    command(play_by_id(&app, &sound_id))
}

pub fn play_by_id(app: &AppHandle, sound_id: &str) -> Result<PlaybackState> {
    let state = app.state::<AppState>();
    let sound = state
        .library
        .sound(sound_id)
        .context("El sonido no está en la biblioteca")?;
    let path = state.library.sound_path(sound_id)?;
    let settings = state.settings.lock().data.settings.audio.clone();
    let playback = state
        .audio
        .play(sound.id, sound.name, path, sound.duration_ms, &settings, 0)?;
    app.emit("playback-changed", &playback)?;
    Ok(playback)
}

#[tauri::command]
pub fn toggle_pause(app: AppHandle, state: State<AppState>) -> CommandResult<PlaybackState> {
    let playback = state.audio.toggle_pause();
    let _ = app.emit("playback-changed", &playback);
    Ok(playback)
}
#[tauri::command]
pub fn stop_playback(app: AppHandle, state: State<AppState>) -> CommandResult<PlaybackState> {
    let playback = state.audio.stop();
    let _ = app.emit("playback-changed", &playback);
    Ok(playback)
}
#[tauri::command]
pub fn get_playback_state(state: State<AppState>) -> PlaybackState {
    state.audio.state()
}
#[tauri::command]
pub fn seek_playback(
    app: AppHandle,
    state: State<AppState>,
    position_ms: u64,
) -> CommandResult<PlaybackState> {
    command((|| {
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
    local_volume: f32,
    transmit_volume: f32,
) -> CommandResult<OutputChange> {
    command((|| {
        if !local_volume.is_finite() || !transmit_volume.is_finite() {
            bail!("El volumen no es válido");
        }
        let mut audio = state.settings.lock().data.settings.audio.clone();
        audio.output_mode = output_mode;
        audio.local_volume = local_volume.clamp(0.0, 1.0);
        audio.transmit_volume = transmit_volume.clamp(0.0, 1.0);

        let playback =
            if audio.output_mode != OutputMode::SoloYo && !state.audio.has_virtual_output() {
                let devices = AudioEngineFacade::devices()?;
                let Some(cable) =
                    devices.virtual_output_for_chat(audio.virtual_output_device.as_deref())
                else {
                    return Ok(OutputChange::SetupRequired { devices });
                };
                audio.virtual_output_device = Some(cable.to_owned());
                state.audio.configure_preserving_playback(&audio)?;
                state.audio.state()
            } else {
                state.audio.set_output(
                    audio.output_mode.clone(),
                    audio.local_volume,
                    audio.transmit_volume,
                )
            };
        {
            let mut store = state.settings.lock();
            store.data.settings.audio = audio.clone();
            store.save()?;
        }
        if let Ok(devices) = AudioEngineFacade::devices() {
            sync_default_input(&app, &state, &devices);
        }
        app.emit("playback-changed", &playback)?;
        Ok(OutputChange::Applied { audio, playback })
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
    mut audio: AudioSettings,
) -> CommandResult<AppSettings> {
    command((|| {
        if !(0.0..=1.0).contains(&audio.local_volume)
            || !(0.0..=1.0).contains(&audio.transmit_volume)
        {
            bail!("Los volúmenes deben estar entre 0 y 1");
        }
        if audio.virtual_output_device.is_none() {
            audio.output_mode = OutputMode::SoloYo;
        }
        state.audio.configure_preserving_playback(&audio)?;
        let mut store = state.settings.lock();
        store.data.settings.audio = audio;
        store.save()?;
        drop(store);
        if let Ok(devices) = AudioEngineFacade::devices() {
            sync_default_input(&app, &state, &devices);
        }
        let settings = state.settings.lock().data.settings.clone();
        app.emit("playback-changed", state.audio.state())?;
        Ok(settings)
    })())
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
pub async fn install_vb_cable() -> CommandResult<AudioDevices> {
    tauri::async_runtime::spawn_blocking(|| {
        command((|| {
            let devices = AudioEngineFacade::devices()?;
            if devices.virtual_available {
                return Ok(devices);
            }
            crate::cable_setup::open_installer()?;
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
        if !target.starts_with("sound:") && !target.starts_with("action:") {
            bail!("Destino de atajo inválido");
        }
        let accelerator = accelerator
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty());
        shortcuts::validate_unique(&app, &target, accelerator.as_deref())?;
        {
            let mut store = state.settings.lock();
            if let Some(id) = target.strip_prefix("sound:") {
                let sound = store
                    .data
                    .sounds
                    .iter_mut()
                    .find(|sound| sound.id == id)
                    .context("El sonido ya no existe")?;
                sound.shortcut = accelerator;
            } else if let Some(action) = target.strip_prefix("action:") {
                if let Some(value) = accelerator {
                    store
                        .data
                        .settings
                        .action_shortcuts
                        .insert(action.into(), value);
                } else {
                    store.data.settings.action_shortcuts.remove(action);
                }
            }
            store.save()?;
        }
        shortcuts::register_all(&app)?;
        let settings = state.settings.lock().data.settings.clone();
        let snapshot = {
            let mut store = state.settings.lock();
            state.library.scan(&mut store)?
        };
        app.emit("library-changed", snapshot)?;
        Ok(settings)
    })())
}

#[tauri::command]
pub fn set_shortcuts_enabled(
    app: AppHandle,
    state: State<AppState>,
    enabled: bool,
) -> CommandResult<AppSettings> {
    command((|| {
        {
            let mut store = state.settings.lock();
            store.data.settings.shortcuts_enabled = enabled;
            store.save()?;
        }
        shortcuts::register_all(&app)?;
        Ok(state.settings.lock().data.settings.clone())
    })())
}

#[tauri::command]
pub fn trash_sound(
    app: AppHandle,
    state: State<AppState>,
    sound_id: String,
) -> CommandResult<LibrarySnapshot> {
    mutate_library(&app, &state, |manager, store| {
        trash::move_sound_to_trash(manager, store, &sound_id)
    })
}
#[tauri::command]
pub fn restore_trash(
    app: AppHandle,
    state: State<AppState>,
    entry_id: String,
) -> CommandResult<LibrarySnapshot> {
    mutate_library(&app, &state, |manager, store| {
        trash::restore(manager, store, &entry_id)
    })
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
        app.emit("library-changed", &snapshot)?;
        let _ = shortcuts::register_all(app);
        Ok(snapshot)
    })())
}

pub fn dispatch_shortcut(app: &AppHandle, target: &str) -> Result<()> {
    if let Some(id) = target.strip_prefix("sound:") {
        play_by_id(app, id)?;
        return Ok(());
    }
    let state = app.state::<AppState>();
    match target.strip_prefix("action:") {
        Some("playPause") => {
            let playback = state.audio.toggle_pause();
            app.emit("playback-changed", playback)?;
        }
        Some("stop") => {
            let playback = state.audio.stop();
            app.emit("playback-changed", playback)?;
        }
        Some("next") | Some("previous") => {
            let snapshot = state.library.snapshot();
            if snapshot.sounds.is_empty() {
                return Ok(());
            }
            let playback = state.audio.state();
            let current = snapshot
                .sounds
                .iter()
                .position(|sound| Some(sound.id.as_str()) == playback.sound_id.as_deref())
                .unwrap_or(0);
            let next = if target.ends_with("next") {
                (current + 1) % snapshot.sounds.len()
            } else {
                (current + snapshot.sounds.len() - 1) % snapshot.sounds.len()
            };
            play_by_id(app, &snapshot.sounds[next].id)?;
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

fn sync_default_input(app: &AppHandle, state: &AppState, devices: &AudioDevices) {
    let result = {
        let mut store = state.settings.lock();
        if state.audio.has_virtual_output() {
            if store.data.settings.audio.input_device.is_none()
                && let Some(input) = devices
                    .inputs
                    .iter()
                    .find(|device| device.is_default && !device.is_virtual)
                    .or_else(|| devices.inputs.iter().find(|device| !device.is_virtual))
            {
                // Pin the physical microphone before CABLE becomes the Windows
                // default. This prevents the next launch from capturing its own
                // virtual endpoint after an unclean shutdown.
                store.data.settings.audio.input_device = Some(input.id.clone());
            }
            match devices.chat_input_for_default() {
                Some(endpoint) => default_audio::activate(&mut store, endpoint),
                None => {
                    let _ = default_audio::restore(&mut store);
                    Err(anyhow::anyhow!(
                        "No se encontró CABLE Output para seleccionarlo como entrada predeterminada"
                    ))
                }
            }
        } else {
            default_audio::restore(&mut store)
        }
    };
    if let Err(error) = result {
        emit_error(
            app,
            format!("No se pudo cambiar automáticamente la entrada de Windows: {error:#}"),
        );
    }
}
