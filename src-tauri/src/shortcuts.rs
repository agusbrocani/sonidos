use crate::{AppState, commands};
use anyhow::{Context, Result, bail};
use std::collections::{HashMap, HashSet};
use tauri::{AppHandle, Manager};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutState};

pub fn plugin() -> tauri::plugin::TauriPlugin<tauri::Wry> {
    tauri_plugin_global_shortcut::Builder::new()
        .with_handler(|app, shortcut, event| {
            let state = app.state::<AppState>();
            let key = shortcut.to_string();
            match event.state() {
                ShortcutState::Pressed => {
                    if !state.settings.lock().data.settings.shortcuts_enabled {
                        return;
                    }
                    if !state.pressed_shortcuts.lock().insert(key.clone()) {
                        return;
                    }
                    let target = state.shortcut_bindings.lock().get(&key).cloned();
                    if let Some(target) = target
                        && let Err(error) = commands::dispatch_shortcut(app, &target)
                    {
                        commands::emit_error(app, error);
                    }
                }
                ShortcutState::Released => {
                    state.pressed_shortcuts.lock().remove(&key);
                }
            }
        })
        .build()
}

pub fn register_all(app: &AppHandle) -> Result<()> {
    let state = app.state::<AppState>();
    app.global_shortcut()
        .unregister_all()
        .context("No se pudieron liberar los atajos anteriores")?;
    state.shortcut_bindings.lock().clear();
    state.pressed_shortcuts.lock().clear();
    if !state.settings.lock().data.settings.shortcuts_enabled {
        return Ok(());
    }
    let store = state.settings.lock();
    let mut assignments = Vec::new();
    assignments.extend(
        store
            .data
            .settings
            .action_shortcuts
            .iter()
            .map(|(action, value)| (format!("action:{action}"), value.clone())),
    );
    assignments.extend(store.data.sounds.iter().filter_map(|sound| {
        sound
            .shortcut
            .clone()
            .map(|value| (format!("sound:{}", sound.id), value))
    }));
    drop(store);
    let mut parsed = Vec::<(Shortcut, String)>::new();
    let mut seen = HashSet::new();
    for (target, accelerator) in assignments {
        let shortcut: Shortcut = accelerator
            .parse()
            .with_context(|| format!("Atajo inválido: {accelerator}"))?;
        let key = shortcut.to_string();
        if !seen.insert(key.clone()) {
            bail!("El atajo {accelerator} está asignado más de una vez");
        }
        parsed.push((shortcut, target));
    }
    for (shortcut, target) in parsed {
        app.global_shortcut()
            .register(shortcut)
            .with_context(|| format!("Windows o otra aplicación ya usa el atajo {shortcut}"))?;
        state
            .shortcut_bindings
            .lock()
            .insert(shortcut.to_string(), target);
    }
    Ok(())
}

pub fn validate_unique(app: &AppHandle, target: &str, accelerator: Option<&str>) -> Result<()> {
    let Some(accelerator) = accelerator.filter(|value| !value.trim().is_empty()) else {
        return Ok(());
    };
    let parsed: Shortcut = accelerator.parse().with_context(|| {
        format!("Atajo inválido: {accelerator}. Usá modificadores como Control+Shift+Numpad1")
    })?;
    let canonical = parsed.to_string();
    let state = app.state::<AppState>();
    let store = state.settings.lock();
    for (action, value) in &store.data.settings.action_shortcuts {
        if target != format!("action:{action}")
            && value
                .parse::<Shortcut>()
                .ok()
                .is_some_and(|other| other.to_string() == canonical)
        {
            bail!("Ese atajo ya está asignado a {action}");
        }
    }
    for sound in &store.data.sounds {
        if target != format!("sound:{}", sound.id)
            && sound
                .shortcut
                .as_deref()
                .and_then(|value| value.parse::<Shortcut>().ok())
                .is_some_and(|other| other.to_string() == canonical)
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
}
