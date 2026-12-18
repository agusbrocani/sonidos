use crate::{
    AppState, explorer, library::LibraryManager, models::LibrarySnapshot, settings::SettingsStore,
};
use anyhow::{Context, Result};
use notify_debouncer_mini::{new_debouncer, notify::RecursiveMode};
use std::{
    path::PathBuf,
    sync::atomic::Ordering,
    thread,
    time::{Duration, Instant},
};
use tauri::{AppHandle, Emitter, Manager};

const RECHECK_INTERVAL: Duration = Duration::from_secs(3);

pub fn start(app: AppHandle, root: PathBuf) -> Result<()> {
    let root = root.canonicalize().unwrap_or(root);
    let token = {
        let state = app.state::<AppState>();
        state.watcher_generation.fetch_add(1, Ordering::SeqCst) + 1
    };
    thread::Builder::new()
        .name("sonidos-library-watcher".into())
        .spawn(move || {
            let (tx, rx) = std::sync::mpsc::channel();
            // Keep the receive channel alive even if the native watcher
            // cannot attach to this library root.
            let _keep_channel_open = tx.clone();
            let _watcher = match new_debouncer(Duration::from_millis(900), tx)
                .and_then(|mut debouncer| {
                    debouncer.watcher().watch(&root, RecursiveMode::Recursive)?;
                    Ok(debouncer)
                }) {
                Ok(value) => Some(value),
                Err(error) => {
                    eprintln!("Vigilancia de {} no disponible; se usará la comprobación periódica: {error}", root.display());
                    None
                }
            };
            let mut next_check = Instant::now() + RECHECK_INTERVAL;
            let mut next_explorer_check = Instant::now();
            loop {
                let state = app.state::<AppState>();
                if state.watcher_generation.load(Ordering::SeqCst) != token {
                    break;
                }
                let event = rx.recv_timeout(Duration::from_millis(500));
                let now = Instant::now();
                let observed = if now >= next_explorer_check {
                    next_explorer_check = now + Duration::from_millis(750);
                    explorer::folder_orders(&root)
                } else {
                    explorer::FolderOrders::new()
                };
                if event.is_err() && observed.is_empty() && now < next_check {
                    continue;
                }
                let result = {
                    let mut store = state.settings.lock();
                    if state.watcher_generation.load(Ordering::SeqCst) != token {
                        break;
                    }
                    let reordered = state.library.observe_explorer_orders(&root, observed);
                    if event.is_err() && !reordered && now < next_check {
                        continue;
                    }
                    reconcile(&state.library, &mut store)
                };
                next_check = Instant::now() + RECHECK_INTERVAL;
                match result {
                    Ok(Some(snapshot)) => {
                        let _ = app.emit("library-changed", snapshot);
                    }
                    Ok(None) => {}
                    Err(error) => eprintln!("No se pudo reconciliar la biblioteca: {error:#}"),
                }
            }
        })
        .context("No se pudo iniciar el hilo de vigilancia")?;
    Ok(())
}

fn reconcile(
    library: &LibraryManager,
    store: &mut SettingsStore,
) -> Result<Option<LibrarySnapshot>> {
    let revision = library.snapshot().revision;
    let snapshot = library.scan(store)?;
    Ok((snapshot.revision > revision).then_some(snapshot))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::write_test_mp3;
    use std::fs;

    #[test]
    fn changing_explorer_order_publishes_a_snapshot_without_file_changes() {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path().join("Temas");
        fs::create_dir(&root).unwrap();
        write_test_mp3(&root.join("primero.mp3"));
        write_test_mp3(&root.join("segundo.mp3"));
        let root = root.canonicalize().unwrap();
        let mut store = SettingsStore::load(&scratch.path().join("settings")).unwrap();
        store.data.settings.root = Some(root.to_string_lossy().into_owned());
        let library = LibraryManager::default();
        library.observe_explorer_orders(
            &root,
            [("".into(), vec!["primero.mp3".into(), "segundo.mp3".into()])].into(),
        );
        let before = library.scan(&mut store).unwrap();
        let descending = [("".into(), vec!["segundo.mp3".into(), "primero.mp3".into()])].into();
        assert!(library.observe_explorer_orders(&root, descending));
        let after = reconcile(&library, &mut store).unwrap().unwrap();
        assert_eq!(before.sounds[0], after.sounds[1]);
        assert_eq!(before.sounds[1], after.sounds[0]);
        assert!(!library.observe_explorer_orders(&root, Default::default()));
        assert!(reconcile(&library, &mut store).unwrap().is_none());
    }

    #[test]
    fn reconciliation_detects_external_move_and_directory_removal_without_an_event() {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path().join("Temas");
        let category = root.join("lcbd");
        fs::create_dir_all(&category).unwrap();
        let source = category.join("sound.mp3");
        write_test_mp3(&source);
        let mut store = SettingsStore::load(&scratch.path().join("settings")).unwrap();
        store.data.settings.root = Some(root.to_string_lossy().into_owned());
        let library = LibraryManager::default();
        let before = library.scan(&mut store).unwrap();
        assert_eq!(before.categories.len(), 1);
        assert_eq!(before.sounds.len(), 1);
        assert!(reconcile(&library, &mut store).unwrap().is_none());

        fs::rename(&source, root.join("sound.mp3")).unwrap();
        fs::remove_dir(&category).unwrap();
        let after = reconcile(&library, &mut store).unwrap().unwrap();
        assert!(after.categories.is_empty());
        assert_eq!(after.sounds.len(), 1);
        assert_eq!(after.sounds[0].id, before.sounds[0].id);
        assert_eq!(after.sounds[0].relative_path, "sound.mp3");
        assert!(after.sounds[0].category_path.is_empty());
        assert_eq!(library.snapshot_after(before.revision), Some(after.clone()));
        assert!(library.snapshot_after(after.revision).is_none());
        assert!(reconcile(&library, &mut store).unwrap().is_none());
    }

    #[test]
    fn returning_mp3_reappears_even_if_the_index_cannot_be_saved_yet() {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path().join("Temas");
        fs::create_dir(&root).unwrap();
        let settings_dir = scratch.path().join("settings");
        let mut store = SettingsStore::load(&settings_dir).unwrap();
        store.data.settings.root = Some(root.to_string_lossy().into_owned());
        let library = LibraryManager::default();
        let sound = root.join("sound.mp3");
        let outside = scratch.path().join("sound.mp3");
        write_test_mp3(&sound);
        assert_eq!(library.scan(&mut store).unwrap().sounds.len(), 1);

        fs::rename(&sound, &outside).unwrap();
        assert!(
            reconcile(&library, &mut store)
                .unwrap()
                .unwrap()
                .sounds
                .is_empty()
        );

        let settings_file = settings_dir.join("sonidos.json");
        fs::remove_file(&settings_file).unwrap();
        fs::create_dir(&settings_file).unwrap();
        fs::rename(&outside, &sound).unwrap();
        let returned = reconcile(&library, &mut store).unwrap().unwrap();
        assert_eq!(returned.sounds.len(), 1);
        assert_eq!(returned.sounds[0].relative_path, "sound.mp3");
        assert!(!returned.warnings.is_empty());
        assert!(reconcile(&library, &mut store).unwrap().is_none());

        fs::remove_dir(&settings_file).unwrap();
        let recovered = reconcile(&library, &mut store).unwrap().unwrap();
        assert!(recovered.warnings.is_empty());
        assert_eq!(recovered.sounds, returned.sounds);
        assert_eq!(
            SettingsStore::load(&settings_dir)
                .unwrap()
                .data
                .sounds
                .len(),
            1
        );
    }

    #[cfg(windows)]
    #[test]
    fn temporarily_locked_mp3_is_picked_up_when_windows_releases_it() {
        use std::os::windows::fs::OpenOptionsExt;

        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path().join("Temas");
        fs::create_dir(&root).unwrap();
        let mut store = SettingsStore::load(&scratch.path().join("settings")).unwrap();
        store.data.settings.root = Some(root.to_string_lossy().into_owned());
        let library = LibraryManager::default();
        let sound = root.join("sound.mp3");
        write_test_mp3(&sound);
        let original = LibraryManager::default();
        let initial = original.scan(&mut store).unwrap();
        let id = &initial.sounds[0].id;
        original.record_play(&mut store, id).unwrap();
        let lock = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&sound)
            .unwrap();

        let locked = library.scan(&mut store).unwrap();
        assert!(locked.sounds.is_empty());
        assert!(locked.warnings.is_empty());

        drop(lock);
        let recovered = reconcile(&library, &mut store).unwrap().unwrap();
        assert_eq!(recovered.sounds.len(), 1);
        assert_eq!(recovered.sounds[0].id, *id);
        assert_eq!(recovered.sounds[0].stats.play_count, 1);
        assert_eq!(
            recovered.sounds[0].stats.added_at_ms,
            initial.sounds[0].stats.added_at_ms
        );
    }
}
