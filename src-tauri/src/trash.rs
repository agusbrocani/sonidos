use crate::{
    file_move::move_between_volumes,
    library::{LibraryManager, is_reparse_point},
    models::{
        EmptyTrashFailure, EmptyTrashResult, LibrarySnapshot, SoundIndexRecord, TrashContents,
        TrashEntry,
    },
    settings::SettingsStore,
    shortcuts,
};
use anyhow::{Context, Result, bail};
use chrono::Utc;
use std::{
    fs,
    path::{Path, PathBuf},
};
use uuid::Uuid;

pub fn move_sound_to_trash(
    library: &LibraryManager,
    store: &mut SettingsStore,
    sound_id: &str,
) -> Result<LibrarySnapshot> {
    let source = library.sound_path(sound_id)?;
    check_ancestors(&source)?;
    if !fs::symlink_metadata(&source)?.is_file() {
        bail!("El sonido ya no está disponible");
    }
    let sound = library
        .sound(sound_id)
        .context("El sonido ya no está en la biblioteca")?;
    let record = store
        .data
        .sounds
        .iter()
        .find(|item| item.id == sound_id)
        .cloned()
        .context("No se encontraron los metadatos del sonido")?;
    put_in_trash(
        library,
        store,
        source,
        sound.name,
        TrashContents::Sound {
            sound_id: sound_id.to_owned(),
            fingerprint: record.fingerprint,
            shortcut: record.shortcut,
            stats: record.stats,
            trim: record.trim,
            loudness: record.loudness,
        },
    )
}

pub fn move_category_to_trash(
    library: &LibraryManager,
    store: &mut SettingsStore,
    relative_path: &str,
    before_move: impl FnOnce(&Path),
) -> Result<LibrarySnapshot> {
    let source = library.category_for_trash(store, relative_path)?;
    let name = source
        .file_name()
        .context("La categoría no tiene nombre")?
        .to_string_lossy()
        .into_owned();
    let category_sounds = store
        .data
        .sounds
        .iter()
        .filter(|record| Path::new(&record.absolute_path).starts_with(&source))
        .cloned()
        .collect();
    if store.data_dir().join("trash").starts_with(&source) {
        bail!(
            "No se puede enviar esta carpeta a la papelera porque contiene los datos de Sonidos."
        );
    }
    before_move(&source);
    put_in_trash(
        library,
        store,
        source,
        name,
        TrashContents::Category { category_sounds },
    )
}

fn put_in_trash(
    library: &LibraryManager,
    store: &mut SettingsStore,
    source: PathBuf,
    name: String,
    contents: TrashContents,
) -> Result<LibrarySnapshot> {
    let trash_dir = store.data_dir().join("trash");
    check_ancestors(&trash_dir)?;
    fs::create_dir_all(&trash_dir)?;
    let entry_id = Uuid::new_v4().to_string();
    let target = trash_dir.join(format!(
        "{}-{}",
        entry_id,
        source.file_name().unwrap_or_default().to_string_lossy()
    ));
    let previous_data = store.data.clone();
    let is_category = matches!(&contents, TrashContents::Category { .. });
    move_into_trash(&source, &target, is_category)?;
    match &contents {
        TrashContents::Sound { sound_id, .. } => {
            store.data.sounds.retain(|item| item.id != *sound_id)
        }
        TrashContents::Category { .. } => store
            .data
            .sounds
            .retain(|item| !Path::new(&item.absolute_path).starts_with(&source)),
    }
    store.data.trash.push(TrashEntry {
        id: entry_id,
        name,
        original_path: source.to_string_lossy().into_owned(),
        trashed_path: target.to_string_lossy().into_owned(),
        deleted_at: Utc::now().to_rfc3339(),
        contents,
    });
    if let Err(error) = store.save() {
        store.data = previous_data;
        move_between_volumes(&target, &source).with_context(|| {
            format!(
                "No se guardó el registro ({error:#}). El contenido sigue recuperable en {}",
                target.display()
            )
        })?;
        return Err(error);
    }
    library.scan(store)
}

/// Shortcuts of a trash entry that were assigned to something else after it
/// was deleted. Restoring the entry leaves them with their current owner.
pub fn taken_shortcuts(store: &SettingsStore, entry_id: &str) -> Vec<String> {
    let Some(entry) = store.data.trash.iter().find(|item| item.id == entry_id) else {
        return Vec::new();
    };
    let shortcuts: Vec<_> = match &entry.contents {
        TrashContents::Category { category_sounds } => category_sounds
            .iter()
            .filter_map(|record| record.shortcut.clone())
            .collect(),
        TrashContents::Sound { shortcut, .. } => shortcut.iter().cloned().collect(),
    };
    shortcuts
        .into_iter()
        .filter(|shortcut| shortcuts::in_use(&store.data, shortcut))
        .collect()
}

pub fn restore(
    library: &LibraryManager,
    store: &mut SettingsStore,
    entry_id: &str,
) -> Result<LibrarySnapshot> {
    let taken = taken_shortcuts(store, entry_id);
    let keep = |shortcut: Option<String>| shortcut.filter(|value| !taken.contains(value));
    let previous_data = store.data.clone();
    let index = store
        .data
        .trash
        .iter()
        .position(|item| item.id == entry_id)
        .context("La entrada de papelera no existe")?;
    let entry = store.data.trash[index].clone();
    let source = PathBuf::from(&entry.trashed_path);
    let target = PathBuf::from(&entry.original_path);
    check_ancestors(&source)?;
    check_ancestors(&target)?;
    let metadata = fs::symlink_metadata(&source)
        .context("El contenido de la papelera ya no está disponible")?;
    let expected_kind = match &entry.contents {
        TrashContents::Category { .. } => metadata.is_dir(),
        TrashContents::Sound { .. } => metadata.is_file(),
    };
    if !expected_kind {
        bail!("El contenido de la papelera cambió de tipo");
    }
    if target.try_exists()? {
        bail!("No se restauró: ya existe un archivo en la ruta original");
    }
    let parent = target.parent().context("La ruta original no es válida")?;
    fs::create_dir_all(parent).context("No se pudo recrear la categoría original")?;
    move_between_volumes(&source, &target).context("No se pudo restaurar el contenido")?;
    store.data.trash.remove(index);
    match entry.contents {
        TrashContents::Category { category_sounds } => {
            store
                .data
                .sounds
                .extend(category_sounds.into_iter().map(|mut record| {
                    record.shortcut = keep(record.shortcut.take());
                    record
                }));
        }
        TrashContents::Sound {
            sound_id,
            fingerprint,
            shortcut,
            stats,
            trim,
            loudness,
        } => {
            store.data.sounds.push(SoundIndexRecord {
                id: sound_id,
                absolute_path: target.to_string_lossy().into_owned(),
                fingerprint,
                shortcut: keep(shortcut),
                stats,
                trim,
                loudness,
                missing_since_ms: None,
            });
        }
    }
    if let Err(error) = store.save() {
        store.data = previous_data;
        move_between_volumes(&target, &source).with_context(|| {
            format!(
                "No se guardó el registro ({error:#}). El contenido quedó en {}",
                target.display()
            )
        })?;
        return Err(error);
    }
    library.scan(store)
}

fn check_ancestors(path: &Path) -> Result<()> {
    for ancestor in path.ancestors() {
        match fs::symlink_metadata(ancestor) {
            Ok(metadata) if is_reparse_point(&metadata) => {
                bail!("No se puede mover contenido de la papelera a través de enlaces");
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

fn move_into_trash(source: &Path, target: &Path, is_category: bool) -> Result<()> {
    let mut result = move_between_volumes(source, target);
    if is_category && cfg!(windows) {
        // A decoder or Explorer may still be releasing a handle to this folder.
        for _ in 0..3 {
            if !result
                .as_ref()
                .is_err_and(|err| matches!(err.raw_os_error(), Some(5 | 32 | 33)))
            {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(45));
            result = move_between_volumes(source, target);
        }
    }
    if let Err(error) = result {
        if is_category
            && (error.kind() == std::io::ErrorKind::PermissionDenied
                || (cfg!(windows) && matches!(error.raw_os_error(), Some(32 | 33))))
        {
            bail!(
                "Windows no pudo mover la carpeta. Si está abierta en el Explorador, salí de ella y cerrá los archivos que estén en uso. Si el error sigue, revisá los permisos de la carpeta."
            );
        }
        return Err(error).context("No se pudo mover a la papelera de Sonidos");
    }
    Ok(())
}

pub fn empty(store: &mut SettingsStore) -> Result<EmptyTrashResult> {
    let mut recycled = Vec::new();
    let mut failed = Vec::new();
    let entries = store.data.trash.clone();
    for entry in entries {
        let path = Path::new(&entry.trashed_path);
        match ::trash::delete(path) {
            Ok(()) => {
                recycled.push(entry.name.clone());
                store.data.trash.retain(|item| item.id != entry.id);
            }
            Err(_error) if !path.exists() => {
                recycled.push(entry.name.clone());
                store.data.trash.retain(|item| item.id != entry.id);
            }
            Err(error) => failed.push(EmptyTrashFailure {
                name: entry.name,
                reason: error.to_string(),
            }),
        }
    }
    store.save()?;
    Ok(EmptyTrashResult { recycled, failed })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::write_test_mp3;

    #[test]
    fn category_moves_to_trash_and_restores_mp3_with_same_id() {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path().join("library");
        let category = root.join("category");
        let nested = category.join("nested");
        fs::create_dir_all(&nested).unwrap();
        let sound_path = nested.join("sound.mp3");
        write_test_mp3(&sound_path);
        let mut store = SettingsStore::load(&scratch.path().join("settings")).unwrap();
        store.data.settings.root = Some(root.to_string_lossy().into_owned());
        let library = LibraryManager::default();
        let initial = library.scan(&mut store).unwrap();
        let id = initial.sounds[0].id.clone();
        library.record_play(&mut store, &id).unwrap();
        store.data.sounds[0].shortcut = Some("Control+Numpad1".into());

        let after_delete =
            move_category_to_trash(&library, &mut store, "category", |_| {}).unwrap();
        assert!(!category.exists());
        assert!(after_delete.categories.is_empty() && after_delete.sounds.is_empty());
        let entry = store.data.trash[0].clone();
        assert!(
            Path::new(&entry.trashed_path)
                .join("nested")
                .join("sound.mp3")
                .is_file()
        );

        let mut reloaded = SettingsStore::load(store.data_dir()).unwrap();
        let restored = restore(&library, &mut reloaded, &entry.id).unwrap();
        assert!(sound_path.is_file());
        assert_eq!(restored.sounds[0].id, id);
        assert_eq!(
            restored.sounds[0].stats.added_at_ms,
            initial.sounds[0].stats.added_at_ms
        );
        assert_eq!(restored.sounds[0].stats.play_count, 1);
        assert_eq!(
            restored.sounds[0].shortcut.as_deref(),
            Some("Control+Numpad1")
        );
        assert!(reloaded.data.trash.is_empty());
    }

    #[test]
    fn category_with_other_files_stays_in_place() {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path().join("library");
        let category = root.join("category");
        fs::create_dir_all(&category).unwrap();
        let other = category.join("notas.txt");
        fs::write(&other, b"keep").unwrap();
        let mut store = SettingsStore::load(&scratch.path().join("settings")).unwrap();
        store.data.settings.root = Some(root.to_string_lossy().into_owned());
        let library = LibraryManager::default();
        let error = move_category_to_trash(&library, &mut store, "category", |_| {
            panic!("A folder with other files cannot be moved");
        })
        .unwrap_err();
        assert!(error.to_string().contains("notas.txt"));
        assert_eq!(fs::read(&other).unwrap(), b"keep");
        assert!(store.data.trash.is_empty());
    }

    #[test]
    fn loads_legacy_sound_trash_entries() {
        let entry: TrashEntry = serde_json::from_str(
            r#"{
            "id": "entry",
            "soundId": "sound",
            "name": "old",
            "originalPath": "old.mp3",
            "trashedPath": "trash/old.mp3",
            "deletedAt": "2026-12-12",
            "fingerprint": {"size": 7, "modifiedMs": 0},
            "shortcut": "Control+Numpad1"
        }"#,
        )
        .unwrap();
        assert!(
            matches!(entry.contents, TrashContents::Sound { sound_id, stats, .. }
            if sound_id == "sound" && stats == Default::default())
        );
    }

    #[test]
    fn restoring_an_individual_sound_preserves_playback_metadata() {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path().join("library");
        fs::create_dir(&root).unwrap();
        write_test_mp3(&root.join("sound.mp3"));
        let mut store = SettingsStore::load(&scratch.path().join("settings")).unwrap();
        store.data.settings.root = Some(root.to_string_lossy().into_owned());
        let library = LibraryManager::default();
        let initial = library.scan(&mut store).unwrap();
        let id = &initial.sounds[0].id;
        library.record_play(&mut store, id).unwrap();
        let played = library.snapshot_after(initial.revision).unwrap();
        assert_eq!(played.sounds[0].stats.play_count, 1);
        assert!(played.sounds[0].stats.added_at_ms.is_some());
        move_sound_to_trash(&library, &mut store, id).unwrap();

        let mut reloaded = SettingsStore::load(store.data_dir()).unwrap();
        let entry_id = reloaded.data.trash[0].id.clone();
        let restored = restore(&library, &mut reloaded, &entry_id).unwrap();
        assert_eq!(restored.sounds, played.sounds);
    }

    #[test]
    fn restoring_leaves_a_reassigned_shortcut_with_its_new_owner() {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path().join("library");
        fs::create_dir_all(root.join("category")).unwrap();
        for name in ["category/first.mp3", "category/second.mp3", "other.mp3"] {
            write_test_mp3(&root.join(name));
        }
        let mut store = SettingsStore::load(&scratch.path().join("settings")).unwrap();
        store.data.settings.root = Some(root.to_string_lossy().into_owned());
        let library = LibraryManager::default();
        library.scan(&mut store).unwrap();
        let assign = |store: &mut SettingsStore, file: &str, value: &str| {
            let record = store
                .data
                .sounds
                .iter_mut()
                .find(|record| record.absolute_path.ends_with(file))
                .unwrap();
            record.shortcut = Some(value.into());
            record.id.clone()
        };
        let first = assign(&mut store, "first.mp3", "Control+1");
        let second = assign(&mut store, "second.mp3", "Control+2");
        move_category_to_trash(&library, &mut store, "category", |_| {}).unwrap();
        let other = assign(&mut store, "other.mp3", "Control+1");

        let entry = store.data.trash[0].id.clone();
        assert_eq!(taken_shortcuts(&store, &entry), ["Control+1"]);
        let restored = restore(&library, &mut store, &entry).unwrap();
        let shortcut = |id: &str| {
            let sound = restored.sounds.iter().find(|sound| sound.id == id);
            sound.unwrap().shortcut.as_deref()
        };
        assert_eq!(shortcut(&first), None);
        assert_eq!(shortcut(&second), Some("Control+2"));
        assert_eq!(shortcut(&other), Some("Control+1"));

        // The same applies to a sound deleted on its own.
        move_sound_to_trash(&library, &mut store, &other).unwrap();
        assign(&mut store, "first.mp3", "Control+1");
        let entry = store.data.trash[0].id.clone();
        restore(&library, &mut store, &entry).unwrap();
        let owners = store
            .data
            .sounds
            .iter()
            .filter(|record| record.shortcut.as_deref() == Some("Control+1"));
        assert_eq!(
            owners.map(|record| &record.id).collect::<Vec<_>>(),
            [&first]
        );
    }

    #[test]
    fn restoring_over_a_missing_sound_leaves_one_record_for_the_path() {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path().join("library");
        fs::create_dir(&root).unwrap();
        let path = root.join("sound.mp3");
        write_test_mp3(&path);
        let mut store = SettingsStore::load(&scratch.path().join("settings")).unwrap();
        store.data.settings.root = Some(root.to_string_lossy().into_owned());
        let library = LibraryManager::default();
        let id = library.scan(&mut store).unwrap().sounds[0].id.clone();
        move_sound_to_trash(&library, &mut store, &id).unwrap();

        // Another file takes the path and then leaves the library.
        let mut other = fs::read(store.data.trash[0].trashed_path.clone()).unwrap();
        other.extend_from_within(..417);
        fs::write(&path, other).unwrap();
        library.scan(&mut store).unwrap();
        fs::remove_file(&path).unwrap();
        library.scan(&mut store).unwrap();

        let entry = store.data.trash[0].id.clone();
        let restored = restore(&library, &mut store, &entry).unwrap();
        assert_eq!(restored.sounds[0].id, id);
        let saved = SettingsStore::load(store.data_dir()).unwrap();
        let at_path: Vec<_> = saved
            .data
            .sounds
            .iter()
            .filter(|record| record.absolute_path.ends_with("sound.mp3"))
            .map(|record| record.id.as_str())
            .collect();
        assert_eq!(at_path, [id.as_str()]);
    }

    #[test]
    fn sends_and_restores_between_volumes_and_undoes_a_failed_save() {
        crate::file_move::OTHER_VOLUME.set(true);
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path().join("library");
        fs::create_dir_all(root.join("category").join("nested")).unwrap();
        let sound = root.join("sound.mp3");
        let nested = root.join("category").join("nested").join("inner.mp3");
        write_test_mp3(&sound);
        write_test_mp3(&nested);
        let dated = |path: &Path| {
            let modified = fs::metadata(path).unwrap().modified().unwrap();
            (fs::read(path).unwrap(), modified)
        };
        let (sound_before, nested_before) = (dated(&sound), dated(&nested));
        let mut store = SettingsStore::load(&scratch.path().join("settings")).unwrap();
        store.data.settings.root = Some(root.to_string_lossy().into_owned());
        let library = LibraryManager::default();
        let id = |snapshot: &LibrarySnapshot, name: &str| {
            let sound = snapshot.sounds.iter().find(|sound| sound.name == name);
            sound.unwrap().id.clone()
        };
        let initial = library.scan(&mut store).unwrap();
        let (sound_id, nested_id) = (id(&initial, "sound"), id(&initial, "inner"));

        move_sound_to_trash(&library, &mut store, &sound_id).unwrap();
        assert!(!sound.exists());
        let entry = store.data.trash[0].clone();
        assert_eq!(dated(Path::new(&entry.trashed_path)), sound_before);
        restore(&library, &mut store, &entry.id).unwrap();
        assert_eq!(dated(&sound), sound_before);

        move_category_to_trash(&library, &mut store, "category", |_| {}).unwrap();
        assert!(!root.join("category").exists());
        let entry = store.data.trash[0].id.clone();
        let restored = restore(&library, &mut store, &entry).unwrap();
        assert_eq!(dated(&nested), nested_before);
        assert_eq!(id(&restored, "inner"), nested_id);

        // When the index cannot be saved, the content goes back.
        move_sound_to_trash(&library, &mut store, &sound_id).unwrap();
        let trashed = PathBuf::from(&store.data.trash[0].trashed_path);
        let settings = store.data_dir().join("sonidos.json");
        fs::remove_file(&settings).unwrap();
        fs::create_dir(&settings).unwrap();
        let entry = store.data.trash[0].id.clone();
        assert!(restore(&library, &mut store, &entry).is_err());
        assert!(!sound.exists());
        assert_eq!(dated(&trashed), sound_before);
        assert!(move_sound_to_trash(&library, &mut store, &nested_id).is_err());
        assert_eq!(dated(&nested), nested_before);
        assert_eq!(store.data.trash.len(), 1);
        let trash = fs::read_dir(store.data_dir().join("trash")).unwrap();
        assert_eq!(trash.count(), 1);
    }

    #[test]
    #[cfg(windows)]
    fn reports_how_to_release_a_windows_folder_lock() {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_SHARE_READ, FILE_SHARE_WRITE,
        };

        let scratch = tempfile::tempdir().unwrap();
        let source = scratch.path().join("category");
        let target = scratch.path().join("trash");
        fs::create_dir(&source).unwrap();
        let handle = fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(&source)
            .unwrap();

        let error = move_into_trash(&source, &target, true).unwrap_err();
        assert!(error.to_string().contains("Explorador"));
        assert!(source.is_dir());
        assert!(!target.exists());

        drop(handle);
        move_into_trash(&source, &target, true).unwrap();
        assert!(target.is_dir());
    }
    #[test]
    fn conflict_never_overwrites() {
        let dir = std::env::temp_dir().join(format!("sonidos-trash-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let original = dir.join("sound.mp3");
        let trashed = dir.join("trash.mp3");
        fs::write(&original, b"existing").unwrap();
        fs::write(&trashed, b"trashed").unwrap();
        let mut store = SettingsStore::load(&dir).unwrap();
        store.data.trash.push(TrashEntry {
            id: "entry".into(),
            name: "sound.mp3".into(),
            original_path: original.to_string_lossy().into_owned(),
            trashed_path: trashed.to_string_lossy().into_owned(),
            deleted_at: Utc::now().to_rfc3339(),
            contents: TrashContents::Sound {
                sound_id: "sound".into(),
                fingerprint: crate::models::Fingerprint {
                    size: 7,
                    modified_ms: 0,
                },
                shortcut: None,
                stats: Default::default(),
                trim: None,
                loudness: None,
            },
        });
        let error = restore(&LibraryManager::default(), &mut store, "entry").unwrap_err();
        assert!(error.to_string().contains("ya existe"));
        assert_eq!(fs::read(&original).unwrap(), b"existing");
        assert_eq!(fs::read(&trashed).unwrap(), b"trashed");
        fs::remove_dir_all(dir).unwrap();
    }
}
