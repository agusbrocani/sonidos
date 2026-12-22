use crate::{default_audio, import_audio, library::is_reparse_point, settings::SettingsStore};
use anyhow::{Context, Result, ensure};
use std::{
    ffi::OsString,
    fs, io,
    os::windows::ffi::OsStringExt,
    path::{Path, PathBuf},
};
use windows::Win32::{
    System::Com::CoTaskMemFree,
    UI::Shell::{
        FOLDERID_LocalAppData, FOLDERID_RoamingAppData, KNOWN_FOLDER_FLAG, SHGetKnownFolderPath,
    },
};
use windows_core::GUID;

pub(crate) const INSTALLER_TEMP: &str = "installer-tmp";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Operation {
    Update,
    Reinstall,
    Uninstall,
}

pub(crate) fn handle_installer_args(identifier: &str) -> Option<i32> {
    let operation = match std::env::args_os().nth(1)?.to_str()? {
        "--installer-update" => Operation::Update,
        "--installer-reinstall" => Operation::Reinstall,
        "--installer-uninstall" => Operation::Uninstall,
        _ => return None,
    };
    let result = (|| {
        let local = local_data_dir(identifier)?;
        let roaming = known_folder(&FOLDERID_RoamingAppData)?.join(identifier);
        cleanup(&local, &roaming, operation)
    })();
    Some(match result {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("No se pudo limpiar Sonidos: {error:#}");
            1
        }
    })
}

pub(crate) fn local_data_dir(identifier: &str) -> Result<PathBuf> {
    Ok(known_folder(&FOLDERID_LocalAppData)?.join(identifier))
}

fn known_folder(id: &GUID) -> Result<PathBuf> {
    let path = unsafe { SHGetKnownFolderPath(id, KNOWN_FOLDER_FLAG(0), None)? };
    let os_path = unsafe { OsString::from_wide(path.as_wide()) };
    unsafe { CoTaskMemFree(Some(path.0.cast())) };
    Ok(PathBuf::from(os_path))
}

fn cleanup(local: &Path, roaming: &Path, operation: Operation) -> Result<()> {
    let _lock = crate::settings::SettingsLock::acquire()?;
    for directory in [local, roaming] {
        if let Some(metadata) = metadata(directory)? {
            ensure!(
                metadata.is_dir() && !is_reparse_point(&metadata),
                "El directorio de Sonidos contiene un enlace o punto de unión."
            );
        }
    }

    if metadata(local)?.is_some() {
        let mut store = SettingsStore::load(local)?;
        if operation == Operation::Update {
            return cleanup_update(local, &store);
        }
        let library = store
            .data
            .settings
            .root
            .as_deref()
            .and_then(|root| Path::new(root).canonicalize().ok());
        let webview = local.join("EBWebView");
        let imports = local.join(import_audio::DATA_FOLDER);
        let installer_temp = local.join(INSTALLER_TEMP);
        let trash = local.join("trash");
        for target in [&imports, &installer_temp, &webview, &trash] {
            if let (Some(root), Ok(target)) = (&library, target.canonicalize()) {
                ensure!(
                    !root.starts_with(&target),
                    "Mové primero la biblioteca fuera de los datos privados de Sonidos."
                );
            }
        }
        default_audio::restore(&mut store)?;
        import_audio::recover_for_maintenance(local)?;
        remove(&imports)?;
        remove(&installer_temp)?;
        remove(&local.join(crate::perf_log::FILE_NAME))?;
        if operation == Operation::Reinstall {
            clean_except(&webview, "Default")?;
            clean_except(&webview.join("Default"), "Local Storage")?;
        } else {
            for entry in [
                "EBWebView",
                "trash",
                "sonidos.json",
                "sonidos.json.bak",
                crate::settings::DAMAGED_FILE,
            ] {
                remove(&local.join(entry))?;
            }
            remove_if_empty(local)?;
        }
    }
    if operation == Operation::Uninstall {
        remove_if_empty(roaming)?;
    }
    Ok(())
}

fn cleanup_update(local: &Path, store: &SettingsStore) -> Result<()> {
    if store.recovery_warning.is_some() {
        return Ok(());
    }
    let library = match store.data.settings.root.as_deref() {
        Some(root) => match Path::new(root).canonicalize() {
            Ok(root) => Some(root),
            Err(_) => return Ok(()),
        },
        None => None,
    };
    let local = local.canonicalize()?;
    for (path, archives_only) in [
        (local.join("EBWebView/Default/Cache"), false),
        (local.join("EBWebView/Default/Code Cache"), false),
        (local.join(INSTALLER_TEMP), false),
        (local.join(import_audio::DATA_FOLDER).join("tools"), true),
    ] {
        let mut safe = true;
        for ancestor in path.ancestors().take_while(|ancestor| *ancestor != local) {
            safe &= metadata(ancestor)?
                .is_some_and(|metadata| metadata.is_dir() && !is_reparse_point(&metadata));
        }
        if !safe {
            continue;
        }
        let path = path.canonicalize()?;
        if !path.starts_with(&local)
            || library
                .as_ref()
                .is_some_and(|library| library.starts_with(&path) || path.starts_with(library))
        {
            continue;
        }
        if archives_only {
            import_audio::remove_obsolete_archives(&path)?;
        } else {
            remove(&path)?;
        }
    }
    Ok(())
}

fn clean_except(directory: &Path, keep: &str) -> Result<()> {
    let Some(metadata) = metadata(directory)? else {
        return Ok(());
    };
    ensure!(
        metadata.is_dir() && !is_reparse_point(&metadata),
        "La carpeta de WebView2 contiene un enlace o punto de unión."
    );
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        if entry.file_name() != keep {
            remove(&entry.path())?;
        }
    }
    Ok(())
}

fn metadata(path: &Path) -> io::Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => Ok(Some(metadata)),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
}

fn remove(path: &Path) -> Result<()> {
    let Some(metadata) = metadata(path)? else {
        return Ok(());
    };
    let result = if metadata.is_dir() {
        if is_reparse_point(&metadata) {
            fs::remove_dir(path)
        } else {
            fs::remove_dir_all(path)
        }
    } else {
        fs::remove_file(path)
    };
    result.with_context(|| format!("No se pudo quitar {}", path.display()))
}

fn remove_if_empty(path: &Path) -> io::Result<()> {
    match fs::remove_dir(path) {
        Ok(()) => Ok(()),
        Err(err)
            if matches!(
                err.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::DirectoryNotEmpty
            ) =>
        {
            Ok(())
        }
        Err(err) => Err(err),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn updates_remove_obsolete_caches_and_preserve_customization() {
        let scratch = tempfile::tempdir().unwrap();
        let local = scratch.path().join("local");
        let roaming = scratch.path().join("roaming");
        let library = local.join("EBWebView/Default/Cache");
        fs::create_dir_all(&library).unwrap();
        let mut store = SettingsStore::load(&local).unwrap();
        store.data.settings.root = Some(library.to_string_lossy().into_owned());
        store
            .data
            .settings
            .action_shortcuts
            .insert("stop".into(), "Control+Alt+K".into());
        store.save().unwrap();
        store.save().unwrap();

        let tools = local.join(import_audio::DATA_FOLDER).join("tools");
        let keep = [
            library.join("sound.mp3"),
            local.join("trash/removed.mp3"),
            local.join("EBWebView/Default/Local Storage/leveldb/preferences"),
            tools.join("ffmpeg-9.1-essentials.zip"),
            tools.join("yt-dlp-2026.12.12-win.zip"),
            tools.join("ffmpeg-backup.zip"),
            local.join(crate::perf_log::FILE_NAME),
        ];
        let obsolete = [
            local.join("EBWebView/Default/Code Cache/data"),
            local.join(INSTALLER_TEMP).join("package/driver.zip"),
            tools.join("ffmpeg-8.0-essentials.zip"),
            tools.join("yt-dlp-2026.11.01-win.zip"),
        ];
        for path in keep.iter().chain(&obsolete) {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, b"test contents").unwrap();
        }
        let config = fs::read(local.join("sonidos.json")).unwrap();
        let backup = fs::read(local.join("sonidos.json.bak")).unwrap();
        for _ in 0..2 {
            cleanup(&local, &roaming, Operation::Update).unwrap();
            assert!(keep.iter().all(|path| path.is_file()));
            assert!(obsolete.iter().all(|path| !path.exists()));
            assert_eq!(fs::read(local.join("sonidos.json")).unwrap(), config);
            assert_eq!(fs::read(local.join("sonidos.json.bak")).unwrap(), backup);
        }
    }

    #[test]
    fn reinstalls_preserving_preferences_and_uninstalls_preserving_library() {
        let scratch = tempfile::tempdir().unwrap();
        let local = scratch.path().join("local").join("Sonidos");
        let roaming = scratch.path().join("roaming").join("Sonidos");
        let library = scratch.path().join("library");
        fs::create_dir_all(library.join("Categoría")).unwrap();
        let sound = library.join("Categoría").join("sound.mp3");
        fs::write(&sound, b"library file").unwrap();
        let mut settings = SettingsStore::load(&local).unwrap();
        settings.data.settings.root = Some(library.to_string_lossy().into_owned());
        settings
            .data
            .settings
            .action_shortcuts
            .insert("stop".into(), "Control+Alt+K".into());
        settings.save().unwrap();
        let preference = local.join("EBWebView/Default/Local Storage/leveldb/preferences");
        let trashed = local.join("trash/removed.mp3");
        let caches = [
            local.join("EBWebView/Default/Code Cache/data"),
            local.join("EBWebView/BrowserMetrics/data"),
            local
                .join(import_audio::DATA_FOLDER)
                .join("tools/ffmpeg.zip"),
            local.join(INSTALLER_TEMP).join("package/driver.zip"),
            local.join(crate::perf_log::FILE_NAME),
        ];
        for file in caches.iter().chain([&preference, &trashed]) {
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, b"test contents").unwrap();
        }

        cleanup(&local, &roaming, Operation::Reinstall).unwrap();
        assert_eq!(
            SettingsStore::load(&local)
                .unwrap()
                .data
                .settings
                .action_shortcuts["stop"],
            "Control+Alt+K"
        );
        assert!(preference.is_file());
        assert!(trashed.is_file());
        assert!(caches.iter().all(|path| !path.exists()));
        assert!(sound.is_file());

        cleanup(&local, &roaming, Operation::Uninstall).unwrap();
        assert!(!local.exists());
        assert!(sound.is_file());
        cleanup(&local, &roaming, Operation::Uninstall).unwrap();
    }

    #[test]
    fn refuses_to_clean_when_a_resource_contains_the_library() {
        let scratch = tempfile::tempdir().unwrap();
        let local = scratch.path().join("local");
        let roaming = scratch.path().join("roaming");
        let library = local.join("EBWebView").join("Mis audios");
        fs::create_dir_all(&library).unwrap();
        let sound = library.join("sound.mp3");
        fs::write(&sound, b"library file").unwrap();
        let mut settings = SettingsStore::load(&local).unwrap();
        settings.data.settings.root = Some(library.to_string_lossy().into_owned());
        settings.save().unwrap();

        for operation in [Operation::Reinstall, Operation::Uninstall] {
            assert!(cleanup(&local, &roaming, operation).is_err());
            assert!(sound.is_file());
            assert!(local.join("sonidos.json").is_file());
        }
    }
}
