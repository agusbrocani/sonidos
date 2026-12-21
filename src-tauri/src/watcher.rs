use crate::{
    AppState, explorer, library::LibraryManager, models::LibrarySnapshot, settings::SettingsStore,
};
use anyhow::{Context, Result};
use notify_debouncer_mini::{new_debouncer, notify::RecursiveMode};
use std::{
    path::PathBuf,
    sync::{
        atomic::Ordering,
        mpsc::{self, Sender},
    },
    thread,
    time::{Duration, Instant},
};
use tauri::{AppHandle, Emitter, Manager};

const RECHECK_INTERVAL: Duration = Duration::from_secs(3);
const EXPLORER_INTERVAL: Duration = Duration::from_millis(750);

enum Wake {
    Files,
    Order,
}

pub struct DirectoryOrder {
    enabled: bool,
    wake: Option<Sender<Wake>>,
}

impl Default for DirectoryOrder {
    fn default() -> Self {
        Self {
            enabled: true,
            wake: None,
        }
    }
}

impl DirectoryOrder {
    pub fn set_enabled(&mut self, enabled: bool) {
        if self.enabled != enabled {
            self.enabled = enabled;
            if let Some(wake) = self.wake.as_ref() {
                let _ = wake.send(Wake::Order);
            }
        }
    }
}

struct Schedule {
    file_interval: Duration,
    explorer_interval: Duration,
    files: Instant,
    explorer: Instant,
}

impl Schedule {
    fn new(now: Instant, file_interval: Duration, explorer_interval: Duration) -> Self {
        Self {
            file_interval,
            explorer_interval,
            files: now + file_interval,
            explorer: now,
        }
    }

    fn deadline(&self, enabled: bool) -> Instant {
        if enabled {
            self.files.min(self.explorer)
        } else {
            self.files
        }
    }

    fn explorer_due(&mut self, now: Instant, enabled: bool, changed: bool) -> bool {
        if enabled && (changed || now >= self.explorer) {
            self.explorer = now + self.explorer_interval;
            return true;
        }
        false
    }
}

pub fn start(app: AppHandle, root: PathBuf) -> Result<()> {
    let root = root.canonicalize().unwrap_or(root);
    let (tx, rx) = mpsc::channel();
    let token = {
        let state = app.state::<AppState>();
        let mut order = state.directory_order.lock();
        let token = state.watcher_generation.fetch_add(1, Ordering::SeqCst) + 1;
        if let Some(previous) = order.wake.replace(tx.clone()) {
            let _ = previous.send(Wake::Order);
        }
        token
    };
    thread::Builder::new()
        .name("sonidos-library-watcher".into())
        .spawn(move || {
            let _watcher = match new_debouncer(Duration::from_millis(900), move |_| {
                let _ = tx.send(Wake::Files);
            })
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
            let mut schedule = Schedule::new(Instant::now(), RECHECK_INTERVAL, EXPLORER_INTERVAL);
            loop {
                let state = app.state::<AppState>();
                if state.watcher_generation.load(Ordering::SeqCst) != token {
                    break;
                }
                let enabled = state.directory_order.lock().enabled;
                let event = rx.recv_timeout(schedule.deadline(enabled).saturating_duration_since(Instant::now()));
                if state.watcher_generation.load(Ordering::SeqCst) != token {
                    break;
                }
                let now = Instant::now();
                let enabled = state.directory_order.lock().enabled;
                let observed = if schedule.explorer_due(now, enabled, matches!(event, Ok(Wake::Order))) {
                    explorer::folder_orders(&root)
                } else {
                    explorer::FolderOrders::new()
                };
                let check_files = matches!(event, Ok(Wake::Files)) || now >= schedule.files;
                if !check_files && observed.is_empty() {
                    continue;
                }
                let result = {
                    let mut store = state.settings.lock();
                    if state.watcher_generation.load(Ordering::SeqCst) != token {
                        break;
                    }
                    let reordered = state.library.observe_explorer_orders(&root, observed);
                    if !check_files && !reordered {
                        continue;
                    }
                    reconcile(&state.library, &mut store)
                };
                schedule.files = now + schedule.file_interval;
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
    let revision = library.revision();
    let snapshot = library.scan(store)?;
    Ok((snapshot.revision > revision).then_some(snapshot))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::write_test_mp3;
    use std::fs;

    #[test]
    fn sorted_view_skips_explorer_and_reenabling_checks_immediately() {
        let now = Instant::now();
        let files = Duration::from_millis(30);
        let explorer = Duration::from_millis(7);
        let mut schedule = Schedule::new(now, files, explorer);
        let (tx, rx) = mpsc::channel();
        let mut order = DirectoryOrder {
            enabled: true,
            wake: Some(tx),
        };
        assert!(schedule.explorer_due(now, order.enabled, false));
        assert_eq!(schedule.deadline(order.enabled), now + explorer);
        order.set_enabled(false);
        assert!(matches!(rx.try_recv(), Ok(Wake::Order)));
        assert!(!schedule.explorer_due(now + explorer, order.enabled, true));
        assert_eq!(schedule.deadline(order.enabled), now + files);
        order.set_enabled(true);
        let changed = matches!(rx.try_recv(), Ok(Wake::Order));
        let reenabled = now + Duration::from_millis(5);
        assert!(schedule.explorer_due(reenabled, order.enabled, changed));
        assert_eq!(schedule.deadline(order.enabled), reenabled + explorer);
    }

    #[test]
    fn unchanged_reconciliation_neither_saves_nor_publishes() {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path().join("Temas");
        let settings = scratch.path().join("settings");
        fs::create_dir(&root).unwrap();
        write_test_mp3(&root.join("sound.mp3"));
        let mut store = SettingsStore::load(&settings).unwrap();
        store.data.settings.root = Some(root.to_string_lossy().into_owned());
        let library = LibraryManager::default();
        library.scan(&mut store).unwrap();
        let backup = settings.join("sonidos.json.bak");
        fs::write(&backup, b"previous settings").unwrap();
        assert!(reconcile(&library, &mut store).unwrap().is_none());
        assert_eq!(fs::read(backup).unwrap(), b"previous settings");
    }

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
