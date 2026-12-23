use crate::{AppState, emit_error, models::SoundIndexRecord, playback, settings::PersistedData};
use anyhow::{Context, Result, bail};
use std::{
    collections::{HashMap, HashSet},
    sync::atomic::Ordering,
};
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutState};

pub fn plugin() -> tauri::plugin::TauriPlugin<tauri::Wry> {
    tauri_plugin_global_shortcut::Builder::new()
        .with_handler(|app, shortcut, event| {
            let state = app.state::<AppState>();
            let key = shortcut.to_string();
            match event.state() {
                ShortcutState::Pressed => {
                    if state.capturing_shortcut.load(Ordering::SeqCst)
                        || !state.settings.lock().data.settings.shortcuts_enabled
                    {
                        return;
                    }
                    if !state.pressed_shortcuts.lock().insert(key.clone()) {
                        return;
                    }
                    let target = state.shortcut_bindings.lock().get(&key).cloned();
                    if let Some(target) = target
                        && let Err(error) = dispatch(app, &target)
                    {
                        emit_error(app, error);
                    }
                }
                ShortcutState::Released => {
                    state.pressed_shortcuts.lock().remove(&key);
                }
            }
        })
        .build()
}

fn dispatch(app: &AppHandle, target: &str) -> Result<()> {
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
            playback::skip(app, &state, target.ends_with("previous"))?;
        }
        Some("shuffle") => playback::toggle_shuffle(app, &state, None)?,
        Some("configureAudio") => {
            crate::show_window(app);
            app.emit("configure-audio-requested", ())?;
        }
        _ => bail!("Acción de atajo desconocida"),
    }
    Ok(())
}

pub fn register_all(app: &AppHandle) -> Result<()> {
    let state = app.state::<AppState>();
    app.global_shortcut()
        .unregister_all()
        .context("No se pudieron liberar los atajos anteriores")?;
    state.shortcut_bindings.lock().clear();
    state.pressed_shortcuts.lock().clear();
    if state.capturing_shortcut.load(Ordering::SeqCst)
        || !state.settings.lock().data.settings.shortcuts_enabled
    {
        return Ok(());
    }
    let assignments = assignments(&state.settings.lock().data);
    let failures = register_each(assignments, |shortcut, target| {
        app.global_shortcut()
            .register(shortcut)
            .context("Windows u otra aplicación ya lo usa")?;
        state
            .shortcut_bindings
            .lock()
            .insert(shortcut.to_string(), target);
        Ok(())
    });
    if !failures.is_empty() {
        bail!("{}", failures.join("; "));
    }
    Ok(())
}

/// The shortcuts to register, with their action or sound.
pub(crate) fn assignments(data: &PersistedData) -> Vec<(String, String)> {
    let actions = data
        .settings
        .action_shortcuts
        .iter()
        .map(|(action, value)| (format!("action:{action}"), value.clone()));
    let sounds = present(data).filter_map(|sound| {
        sound
            .shortcut
            .clone()
            .map(|value| (format!("sound:{}", sound.id), value))
    });
    actions.chain(sounds).collect()
}

/// Registers every assignment that works and describes the ones that do not,
/// so a single conflict leaves the other shortcuts available.
fn register_each(
    assignments: Vec<(String, String)>,
    mut register: impl FnMut(Shortcut, String) -> Result<()>,
) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut failures = Vec::new();
    for (target, accelerator) in assignments {
        let result = match accelerator.parse::<Shortcut>() {
            Err(_) => Err(anyhow::anyhow!("no es válido")),
            Ok(shortcut) if !seen.insert(shortcut.to_string()) => {
                Err(anyhow::anyhow!("está asignado más de una vez"))
            }
            Ok(shortcut) => register(shortcut, target),
        };
        if let Err(error) = result {
            failures.push(format!("{accelerator}: {error:#}"));
        }
    }
    failures
}

/// The sounds whose file is in the library. A missing sound does not hold its
/// shortcut, so it neither registers it nor blocks it for others.
fn present(data: &PersistedData) -> impl Iterator<Item = &SoundIndexRecord> {
    data.sounds
        .iter()
        .filter(|sound| sound.missing_since_ms.is_none())
}

/// Whether another action or sound of the index already uses `accelerator`.
pub(crate) fn in_use(data: &PersistedData, accelerator: &str) -> bool {
    data.settings
        .action_shortcuts
        .values()
        .chain(present(data).filter_map(|sound| sound.shortcut.as_ref()))
        .any(|other| same_shortcut(other, accelerator))
}

pub(crate) fn same_shortcut(left: &str, right: &str) -> bool {
    match (left.parse::<Shortcut>(), right.parse::<Shortcut>()) {
        (Ok(left), Ok(right)) => left.to_string() == right.to_string(),
        _ => false,
    }
}

pub fn set_capture(app: &AppHandle, active: bool) -> Result<()> {
    let state = app.state::<AppState>();
    state.capturing_shortcut.store(active, Ordering::SeqCst);
    if let Err(error) = register_all(app) {
        if active {
            state.capturing_shortcut.store(false, Ordering::SeqCst);
            let _ = register_all(app);
        }
        return Err(error);
    }
    Ok(())
}

pub fn check_available(app: &AppHandle, accelerator: Option<&str>) -> Result<()> {
    let Some(accelerator) = accelerator else {
        return Ok(());
    };
    let state = app.state::<AppState>();
    if !state.settings.lock().data.settings.shortcuts_enabled {
        return Ok(());
    }
    let shortcut: Shortcut = accelerator.parse()?;
    if state
        .shortcut_bindings
        .lock()
        .contains_key(&shortcut.to_string())
    {
        return Ok(());
    }
    let global = app.global_shortcut();
    global
        .register(shortcut)
        .with_context(|| format!("Windows u otra aplicación ya usa el atajo {accelerator}"))?;
    global
        .unregister(shortcut)
        .context("No se pudo liberar el atajo de prueba")?;
    Ok(())
}

pub fn validate_unique(app: &AppHandle, target: &str, accelerator: Option<&str>) -> Result<()> {
    let Some(accelerator) = accelerator.filter(|value| !value.trim().is_empty()) else {
        return Ok(());
    };
    accelerator
        .parse::<Shortcut>()
        .with_context(|| format!("Windows no admite el atajo {accelerator}"))?;
    let state = app.state::<AppState>();
    let store = state.settings.lock();
    for (action, value) in &store.data.settings.action_shortcuts {
        if target != format!("action:{action}") && same_shortcut(value, accelerator) {
            bail!("Ese atajo ya está asignado a {action}");
        }
    }
    for sound in present(&store.data) {
        if target != format!("sound:{}", sound.id)
            && sound
                .shortcut
                .as_deref()
                .is_some_and(|value| same_shortcut(value, accelerator))
        {
            bail!("Ese atajo ya está asignado a otro sonido");
        }
    }
    Ok(())
}

pub type ShortcutBindings = parking_lot::Mutex<HashMap<String, String>>;
pub type PressedShortcuts = parking_lot::Mutex<HashSet<String>>;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_modifiers_and_numpad() {
        assert!("Control+Shift+Numpad1".parse::<Shortcut>().is_ok());
        assert!("not a shortcut".parse::<Shortcut>().is_err());
    }

    #[test]
    fn a_conflict_leaves_the_other_shortcuts_registered() {
        let assignments = [
            ("action:playPause", "Control+Shift+Space"),
            ("sound:a", "Control+1"),
            ("sound:b", "Control+1"),
            ("sound:c", "not a shortcut"),
            ("sound:d", "Control+2"),
        ]
        .map(|(target, value)| (target.to_owned(), value.to_owned()));
        let mut registered = Vec::new();
        let failures = register_each(assignments.into(), |_, target| {
            // Another application owns the first shortcut.
            if target == "action:playPause" {
                bail!("ocupado");
            }
            registered.push(target);
            Ok(())
        });
        assert_eq!(registered, ["sound:a", "sound:d"]);
        assert_eq!(failures.len(), 3);
        assert_eq!(failures[0], "Control+Shift+Space: ocupado");
        assert!(failures[1].starts_with("Control+1: "));
        assert!(failures[2].starts_with("not a shortcut: "));
    }
}
