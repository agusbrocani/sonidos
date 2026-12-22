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
    before_move: impl FnOnce(&Path),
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
    before_move(&source);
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
    move_between_volumes(&source, &target).map_err(|error| {
        anyhow::anyhow!(
            "No se pudo restaurar «{}»: {}",
            entry.name,
            move_error(&error, &source)
        )
    })?;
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
                "Windows no pudo mover la carpeta. Si está abierta en el Explorador, salí de ella y cerrá los archivos que estén en uso. Si el error sigue, revisá los permisos de la carpeta. ({error})"
            );
        }
        let name = source.file_name().unwrap_or_default().to_string_lossy();
        bail!(
            "No se pudo enviar «{name}» a la papelera de Sonidos: {}",
            move_error(&error, source)
        );
    }
    Ok(())
}

/// Explains why a file could not be moved, keeping the system's message.
fn move_error(error: &std::io::Error, path: &Path) -> String {
    use std::io::ErrorKind;
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let cause = match (error.kind(), error.raw_os_error()) {
        (_, Some(32 | 33)) => {
            format!("otro programa tiene abierto «{name}» o un archivo que contiene")
        }
        (ErrorKind::StorageFull, _) | (_, Some(39 | 112)) => {
            "no hay espacio suficiente en el disco de destino".to_owned()
        }
        (ErrorKind::ReadOnlyFilesystem, _) | (_, Some(19)) => {
            "el disco está protegido contra escritura".to_owned()
        }
        (ErrorKind::PermissionDenied, _) => {
            format!("Windows no permite mover o borrar «{name}». Revisá los permisos de la carpeta")
        }
        (ErrorKind::NotFound, _) => format!("«{name}» ya no está en su ubicación"),
        (ErrorKind::AlreadyExists, _) => {
            "ya hay un archivo con ese nombre en el destino".to_owned()
        }
        _ => return error.to_string(),
    };
    format!("{cause} ({error})")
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
    use anyhow::ensure;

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
        move_sound_to_trash(&library, &mut store, id, |_| {}).unwrap();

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
        move_sound_to_trash(&library, &mut store, &other, |_| {}).unwrap();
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
        move_sound_to_trash(&library, &mut store, &id, |_| {}).unwrap();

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
    fn sending_the_playing_sound_stops_it_before_moving() {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path().join("library");
        fs::create_dir(&root).unwrap();
        let sound = root.join("sound.mp3");
        write_test_mp3(&sound);
        let mut store = SettingsStore::load(&scratch.path().join("settings")).unwrap();
        store.data.settings.root = Some(root.to_string_lossy().into_owned());
        let library = LibraryManager::default();
        let id = library.scan(&mut store).unwrap().sounds[0].id.clone();
        let mut stopped = None;
        move_sound_to_trash(&library, &mut store, &id, |path| {
            stopped = Some((path.to_path_buf(), path.exists()));
        })
        .unwrap();
        let (path, existed) = stopped.unwrap();
        assert!(existed && !sound.exists());
        assert_eq!(path.file_name(), sound.file_name());
    }

    #[test]
    fn explains_why_a_file_could_not_be_moved() {
        let path = Path::new(r"D:\Sonidos\hola.mp3");
        let explain = |error: std::io::Error| move_error(&error, path);
        assert!(
            explain(std::io::Error::from_raw_os_error(32))
                .contains("otro programa tiene abierto «hola.mp3»")
        );
        assert!(
            explain(std::io::Error::from_raw_os_error(112)).contains("no hay espacio suficiente")
        );
        assert!(explain(std::io::Error::from_raw_os_error(5)).contains("Windows no permite"));
        assert!(
            explain(std::io::Error::from_raw_os_error(19)).contains("protegido contra escritura")
        );
        assert!(explain(std::io::Error::from_raw_os_error(3)).contains("«hola.mp3» ya no está"));
        // The system message stays, for whatever has no explanation.
        let other = explain(std::io::Error::other("La copia no coincide"));
        assert!(other.contains("La copia no coincide"));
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

        move_sound_to_trash(&library, &mut store, &sound_id, |_| {}).unwrap();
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
        move_sound_to_trash(&library, &mut store, &sound_id, |_| {}).unwrap();
        let trashed = PathBuf::from(&store.data.trash[0].trashed_path);
        let settings = store.data_dir().join("sonidos.json");
        fs::remove_file(&settings).unwrap();
        fs::create_dir(&settings).unwrap();
        let entry = store.data.trash[0].id.clone();
        assert!(restore(&library, &mut store, &entry).is_err());
        assert!(!sound.exists());
        assert_eq!(dated(&trashed), sound_before);
        assert!(move_sound_to_trash(&library, &mut store, &nested_id, |_| {}).is_err());
        assert_eq!(dated(&nested), nested_before);
        assert_eq!(store.data.trash.len(), 1);
        let trash = fs::read_dir(store.data_dir().join("trash")).unwrap();
        assert_eq!(trash.count(), 1);
    }

    /// Sends sounds and a category from a library on a second disk to the
    /// trash on the system disk and back. Set SONIDOS_SECOND_DISK_DIR to an
    /// empty folder of that disk, such as one on a mounted virtual disk.
    #[test]
    #[ignore = "uses the folder of a second disk from SONIDOS_SECOND_DISK_DIR"]
    fn sends_and_restores_between_two_real_disks() {
        let folder = PathBuf::from(
            std::env::var_os("SONIDOS_SECOND_DISK_DIR").expect("SONIDOS_SECOND_DISK_DIR"),
        );
        let disk = tempfile::tempdir_in(&folder).unwrap();
        let settings = tempfile::tempdir().unwrap();
        assert_ne!(
            disk.path().components().next(),
            settings.path().components().next(),
            "the library and the trash must be on different disks"
        );
        let root = disk.path().join("library");
        let category = root.join("category");
        fs::create_dir_all(category.join("nested")).unwrap();
        let files = ["sound", "playing", "read only"].map(|name| root.join(format!("{name}.mp3")));
        let nested = category.join("nested").join("inner.mp3");
        for path in files.iter().chain([&nested]) {
            write_test_mp3(path);
        }
        for path in [&files[2], &nested] {
            let mut permissions = fs::metadata(path).unwrap().permissions();
            permissions.set_readonly(true);
            fs::set_permissions(path, permissions).unwrap();
        }
        let dated = |path: &Path| {
            let metadata = fs::metadata(path)?;
            Ok::<_, std::io::Error>((
                fs::read(path)?,
                metadata.modified()?,
                metadata.permissions().readonly(),
            ))
        };
        let before: Vec<_> = files
            .iter()
            .chain([&nested])
            .map(|path| dated(path).unwrap())
            .collect();
        let mut store = SettingsStore::load(settings.path()).unwrap();
        store.data.settings.root = Some(root.to_string_lossy().into_owned());
        let library = LibraryManager::default();
        let snapshot = library.scan(&mut store).unwrap();
        let id = |name: &str| {
            let sound = snapshot.sounds.iter().find(|sound| sound.name == name);
            sound.unwrap().id.clone()
        };

        let mut failures = Vec::new();
        let mut check = |scenario: &str, result: Result<()>| {
            println!("{scenario}: {result:?}");
            if let Err(error) = result {
                failures.push(format!("{scenario}: {error:#}"));
            }
        };
        // Stopping a sound closes its file a moment later, on the decoder thread.
        let playing = std::sync::Mutex::new(None);
        let stop = |_: &Path| {
            if let Some(file) = playing.lock().unwrap().take() {
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_millis(30));
                    drop(file);
                });
            }
        };
        let round_trip = |store: &mut SettingsStore, index: usize, sound_id: &str| -> Result<()> {
            move_sound_to_trash(&library, store, sound_id, stop).context("al enviar")?;
            let entry = store.data.trash.last().unwrap().clone();
            ensure!(!files[index].exists(), "el original sigue en la biblioteca");
            let trashed = dated(Path::new(&entry.trashed_path))?;
            ensure!(
                trashed == before[index],
                "la copia de la papelera cambió: {:?} en vez de {:?}",
                (trashed.1, trashed.2),
                (before[index].1, before[index].2)
            );
            restore(&library, store, &entry.id).context("al restaurar")?;
            let restored = dated(&files[index])?;
            ensure!(
                restored == before[index],
                "el sonido restaurado cambió: {:?} en vez de {:?}",
                (restored.1, restored.2),
                (before[index].1, before[index].2)
            );
            Ok(())
        };
        check("sonido", round_trip(&mut store, 0, &id("sound")));
        let file =
            crate::audio::open_audio(&files[1], Default::default()).and_then(|mut format| {
                crate::audio::Packets::new(format.as_mut()).next_packet()?;
                Ok(format)
            });
        check(
            "sonido en reproducción",
            file.and_then(|file| {
                *playing.lock().unwrap() = Some(file);
                round_trip(&mut store, 1, &id("playing"))
            }),
        );
        check(
            "sonido de sólo lectura",
            round_trip(&mut store, 2, &id("read only")),
        );
        let category_result = (|| {
            move_category_to_trash(&library, &mut store, "category", |_| {})
                .context("al enviar")?;
            ensure!(!category.exists(), "la categoría sigue en la biblioteca");
            let entry = store.data.trash.last().unwrap().id.clone();
            restore(&library, &mut store, &entry).context("al restaurar")?;
            ensure!(
                dated(&nested)? == before[3],
                "el sonido de la categoría cambió"
            );
            Ok(())
        })();
        check("categoría", category_result);
        assert!(failures.is_empty(), "{failures:#?}");
        assert!(store.data.trash.is_empty());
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
