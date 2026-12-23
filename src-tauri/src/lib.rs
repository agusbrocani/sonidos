mod audio;
#[cfg(windows)]
mod audio_guardian;
mod cable_setup;
mod chat_route;
mod commands;
mod default_audio;
mod explorer;
mod file_move;
#[cfg(windows)]
mod import_audio;
mod library;
mod loudness;
#[cfg(windows)]
mod maintenance;
mod models;
mod perf_log;
mod playback;
mod settings;
mod shortcuts;
mod trash;
mod watcher;

#[cfg(test)]
mod performance_tests;

use audio::AudioEngine;
use library::LibraryManager;
use parking_lot::Mutex;
use settings::SettingsStore;
use shortcuts::{PressedShortcuts, ShortcutBindings};
use std::{
    collections::{HashMap, HashSet},
    sync::atomic::{AtomicBool, AtomicU64},
};
use tauri::{
    Emitter, Manager,
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
};

pub struct AppState {
    settings: Mutex<SettingsStore>,
    library: LibraryManager,
    loudness: loudness::Analysis,
    audio: AudioEngine,
    playback_queue: Mutex<playback::PlaybackQueue>,
    capturing_shortcut: AtomicBool,
    shortcut_bindings: ShortcutBindings,
    pressed_shortcuts: PressedShortcuts,
    watcher_generation: AtomicU64,
    directory_order: Mutex<watcher::DirectoryOrder>,
    #[cfg(windows)]
    guardian: audio_guardian::Guardian,
    #[cfg(windows)]
    imports: import_audio::Imports,
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let context = tauri::generate_context!();
    #[cfg(windows)]
    if let Some(exit_code) = audio_guardian::handle_args(&context.config().identifier)
        .or_else(|| maintenance::handle_installer_args(&context.config().identifier))
        .or_else(|| cable_setup::handle_installer_args(&context.config().identifier))
    {
        std::process::exit(exit_code);
    }

    let performance_start = perf_log::requested();
    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            show_window(app);
        }))
        .plugin(tauri_plugin_dialog::init())
        .plugin(shortcuts::plugin())
        .setup(move |app| {
            let data_dir = app.path().app_local_data_dir()?;
            let store = match settings::SettingsLock::acquire() {
                Ok(_lock) => {
                    let mut store = SettingsStore::load(&data_dir)?;
                    if let Err(error) = default_audio::restore(&mut store) {
                        eprintln!("No se pudo recuperar el micrófono al iniciar: {error:#}");
                    }
                    store
                }
                // Another Sonidos process, such as the guardian of the previous
                // session, still holds the settings. Opening the app matters
                // more than this recovery, which that process or the next
                // start performs.
                Err(error) => {
                    eprintln!("Se omitió la recuperación del micrófono al iniciar: {error:#}");
                    SettingsStore::load_unlocked(&data_dir)?
                }
            };
            if let Some(started) = performance_start {
                perf_log::start(&data_dir, started);
            }
            let start_minimized = store.data.settings.start_minimized;
            let normalize_audio = store.data.settings.normalize_audio;
            let audio = AudioEngine::new(&store.data.settings.audio);
            app.manage(AppState {
                settings: Mutex::new(store),
                library: LibraryManager::default(),
                loudness: loudness::Analysis::new(normalize_audio),
                audio,
                playback_queue: Mutex::default(),
                capturing_shortcut: AtomicBool::new(false),
                shortcut_bindings: Mutex::new(HashMap::new()),
                pressed_shortcuts: Mutex::new(HashSet::new()),
                watcher_generation: AtomicU64::new(0),
                directory_order: Mutex::default(),
                #[cfg(windows)]
                guardian: audio_guardian::Guardian::default(),
                #[cfg(windows)]
                imports: import_audio::Imports::default(),
            });
            #[cfg(windows)]
            import_audio::recover_on_startup(app.handle().clone());
            build_tray(app)?;
            playback::monitor(app.handle().clone())?;
            loudness::monitor(app.handle().clone())?;
            if let Some(window) = app.get_webview_window("main") {
                if start_minimized {
                    #[cfg(windows)]
                    unsafe {
                        use windows_sys::Win32::UI::WindowsAndMessaging::{
                            SW_SHOWMINNOACTIVE, ShowWindow,
                        };
                        ShowWindow(window.hwnd()?.0, SW_SHOWMINNOACTIVE);
                    }
                    #[cfg(not(windows))]
                    {
                        window.show()?;
                        window.minimize()?;
                    }
                } else {
                    window.show()?;
                }
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::bootstrap,
            commands::set_library_root,
            commands::rescan_library,
            commands::library_snapshot,
            commands::set_library_explorer_order,
            commands::create_category,
            commands::rename_category,
            commands::delete_category,
            commands::rename_sound,
            commands::move_sound,
            commands::play_sound,
            commands::set_playback_queue,
            commands::set_continuous_playback,
            commands::set_repeat_current,
            commands::set_shuffle,
            commands::skip_playback,
            commands::toggle_pause,
            commands::stop_playback,
            commands::get_playback_state,
            commands::seek_playback,
            commands::set_output,
            commands::set_volumes,
            commands::list_audio_devices,
            commands::configure_audio,
            commands::open_vb_cable_download,
            commands::install_vb_cable,
            commands::set_shortcut,
            commands::set_shortcut_capture,
            commands::set_shortcuts_enabled,
            commands::set_start_minimized,
            commands::set_media_preferences,
            commands::set_sound_trim,
            commands::trash_sound,
            commands::restore_trash,
            commands::empty_trash,
            commands::get_trash,
            #[cfg(windows)]
            import_audio::start_audio_import,
            #[cfg(windows)]
            import_audio::cancel_audio_import,
            #[cfg(windows)]
            import_audio::refresh_import_tools,
        ]);
    let app = builder
        .build(context)
        .expect("No se pudo construir Sonidos");
    app.run(|handle, event| {
        if matches!(
            event,
            tauri::RunEvent::ExitRequested { .. } | tauri::RunEvent::Exit
        ) && let Some(state) = handle.try_state::<AppState>()
        {
            #[cfg(windows)]
            state.imports.shutdown();
            let mut store = state.settings.lock();
            let _ = store.flush_plays(true);
            let _ = default_audio::restore(&mut store);
        }
        if matches!(event, tauri::RunEvent::Exit) {
            perf_log::flush();
        }
        if let tauri::RunEvent::WindowEvent {
            label,
            event: tauri::WindowEvent::CloseRequested { api, .. },
            ..
        } = event
            && label == "main"
        {
            api.prevent_close();
            handle.exit(0);
        }
    });
}

fn build_tray(app: &tauri::App) -> tauri::Result<()> {
    let show = MenuItem::with_id(app, "show", "Mostrar Sonidos", true, None::<&str>)?;
    let stop = MenuItem::with_id(app, "stop", "Detener reproducción", true, None::<&str>)?;
    let microphone = MenuItem::with_id(
        app,
        "restore-microphone",
        "Restaurar micrófono de Windows",
        cfg!(windows),
        None::<&str>,
    )?;
    let quit = MenuItem::with_id(app, "quit", "Salir", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&show, &stop, &microphone, &quit])?;
    let mut tray = TrayIconBuilder::new()
        .menu(&menu)
        .show_menu_on_left_click(false)
        .tooltip("Sonidos");
    if let Some(icon) = app.default_window_icon() {
        tray = tray.icon(icon.clone());
    }
    tray.on_menu_event(|app, event| match event.id.as_ref() {
        "show" => show_window(app),
        "stop" => {
            let _ = commands::stop_playback(app.clone(), app.state::<AppState>());
        }
        "restore-microphone" => {
            let app = app.clone();
            tauri::async_runtime::spawn_blocking(move || {
                if let Err(error) = chat_route::restore_windows_microphone(&app) {
                    emit_error(
                        &app,
                        format!("No se pudo restaurar el micrófono: {error:#}"),
                    );
                }
            });
        }
        "quit" => app.exit(0),
        _ => {}
    })
    .on_tray_icon_event(|tray, event| {
        if let TrayIconEvent::Click {
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
            ..
        } = event
        {
            show_window(tray.app_handle());
        }
    })
    .build(app)?;
    Ok(())
}

/// Shows an error notice in the interface.
pub(crate) fn emit_error(app: &tauri::AppHandle, error: impl ToString) {
    let _ = app.emit("backend-error", error.to_string());
}

fn show_window(app: &tauri::AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}
