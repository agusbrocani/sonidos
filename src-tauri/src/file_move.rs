use std::{
    fs,
    io::{self, BufRead},
    path::Path,
};

/// Windows ERROR_NOT_SAME_DEVICE, and EXDEV elsewhere.
const NOT_SAME_DEVICE: i32 = if cfg!(windows) { 17 } else { 18 };

#[cfg(test)]
thread_local! {
    /// Makes the direct moves of this test thread fail as between volumes.
    pub(crate) static OTHER_VOLUME: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Moves `source` to `target` without replacing anything, also between
/// volumes.
pub(crate) fn move_between_volumes(source: &Path, target: &Path) -> io::Result<()> {
    move_or_copy(source, target, direct_move)
}

fn direct_move(source: &Path, target: &Path) -> io::Result<()> {
    #[cfg(test)]
    if OTHER_VOLUME.get() {
        return Err(io::Error::from_raw_os_error(NOT_SAME_DEVICE));
    }
    move_without_replace(source, target)
}

fn move_or_copy(
    source: &Path,
    target: &Path,
    direct: fn(&Path, &Path) -> io::Result<()>,
) -> io::Result<()> {
    match direct(source, target) {
        Err(error) if error.raw_os_error() == Some(NOT_SAME_DEVICE) => {
            copy_then_remove(source, target)
        }
        result => result,
    }
}

/// Copies to the other volume, verifies the copy and only then removes the
/// original, so the only complete copy is never at risk.
fn copy_then_remove(source: &Path, target: &Path) -> io::Result<()> {
    let is_folder = fs::symlink_metadata(source)?.is_dir();
    // Claiming the target first means nothing there is replaced or removed.
    if is_folder {
        fs::create_dir(target)?;
    } else {
        new_file(target)?;
    }
    if let Err(error) = copy_into(source, target) {
        let _ = remove(target);
        return Err(error);
    }
    let Err(error) = remove(source) else {
        return Ok(());
    };
    // Some files of the original were already removed: copy them back.
    if put_back(target, source).is_err() {
        return Err(io::Error::other(format!(
            "No se pudo terminar de mover {} ({error}). La copia completa quedó en {}",
            source.display(),
            target.display()
        )));
    }
    let _ = remove(target);
    Err(error)
}

fn new_file(path: &Path) -> io::Result<fs::File> {
    fs::File::options().write(true).create_new(true).open(path)
}

/// Copies `source` into the claimed `target`, keeping the modified dates the
/// fingerprint uses, and reads the copy back to verify it.
fn copy_into(source: &Path, target: &Path) -> io::Result<()> {
    let metadata = fs::symlink_metadata(source)?;
    if crate::library::is_reparse_point(&metadata) {
        return Err(io::Error::other(format!(
            "No se copian accesos directos ni enlaces: {}",
            source.display()
        )));
    }
    if metadata.is_dir() {
        for entry in fs::read_dir(source)? {
            let entry = entry?;
            let child = target.join(entry.file_name());
            if entry.file_type()?.is_dir() {
                fs::create_dir(&child)?;
            } else {
                new_file(&child)?;
            }
            copy_into(&entry.path(), &child)?;
        }
        return Ok(());
    }
    let mut copy = fs::File::options().write(true).open(target)?;
    io::copy(&mut fs::File::open(source)?, &mut copy)?;
    copy.sync_all()?;
    copy.set_modified(metadata.modified()?)?;
    drop(copy);
    if !same_content(source, target)? || fs::metadata(target)?.modified()? != metadata.modified()? {
        return Err(io::Error::other(format!(
            "La copia de {} no coincide con el original",
            source.display()
        )));
    }
    if metadata.permissions().readonly() {
        fs::set_permissions(target, metadata.permissions())?;
    }
    Ok(())
}

fn same_content(left: &Path, right: &Path) -> io::Result<bool> {
    let mut left = io::BufReader::new(fs::File::open(left)?);
    let mut right = io::BufReader::new(fs::File::open(right)?);
    loop {
        let (left_part, right_part) = (left.fill_buf()?, right.fill_buf()?);
        let length = left_part.len().min(right_part.len());
        if length == 0 {
            return Ok(left_part.is_empty() && right_part.is_empty());
        }
        if left_part[..length] != right_part[..length] {
            return Ok(false);
        }
        left.consume(length);
        right.consume(length);
    }
}

/// Copies back to `original` what is missing from it, without replacing
/// anything that is still there.
fn put_back(copy: &Path, original: &Path) -> io::Result<()> {
    if fs::symlink_metadata(copy)?.is_dir() {
        if let Err(error) = fs::create_dir(original)
            && error.kind() != io::ErrorKind::AlreadyExists
        {
            return Err(error);
        }
        for entry in fs::read_dir(copy)? {
            let entry = entry?;
            put_back(&entry.path(), &original.join(entry.file_name()))?;
        }
        return Ok(());
    }
    match new_file(original) {
        Ok(_) => copy_into(copy, original),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(error),
    }
}

/// Removes a file, or a folder with its content, also when it is read-only.
fn remove(path: &Path) -> io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if metadata.is_dir() {
        for entry in fs::read_dir(path)? {
            remove(&entry?.path())?;
        }
        return fs::remove_dir(path);
    }
    let permissions = metadata.permissions();
    if permissions.readonly() {
        // exFAT and FAT do not delete read-only files. On Windows this only
        // clears the read-only attribute.
        let mut writable = permissions.clone();
        #[allow(clippy::permissions_set_readonly_false)]
        writable.set_readonly(false);
        fs::set_permissions(path, writable)?;
    }
    if let Err(error) = fs::remove_file(path) {
        let _ = fs::set_permissions(path, permissions);
        return Err(error);
    }
    // On disks like exFAT the name stays until every program closes the
    // file, such as a decoder that is stopping. Wait a moment for it.
    for _ in 0..50 {
        if fs::symlink_metadata(path).is_err() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    Ok(())
}

#[cfg(windows)]
pub(crate) fn move_without_replace(source: &Path, target: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::MoveFileExW;

    let source = source
        .as_os_str()
        .encode_wide()
        .chain([0])
        .collect::<Vec<_>>();
    let target = target
        .as_os_str()
        .encode_wide()
        .chain([0])
        .collect::<Vec<_>>();
    // Keep the move on the same volume and fail if the destination exists.
    if unsafe { MoveFileExW(source.as_ptr(), target.as_ptr(), 0) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(windows))]
pub(crate) fn move_without_replace(source: &Path, target: &Path) -> std::io::Result<()> {
    match std::fs::symlink_metadata(target) {
        Ok(_) => Err(std::io::ErrorKind::AlreadyExists.into()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            std::fs::rename(source, target)
        }
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        time::{Duration, SystemTime},
    };

    fn other_volume(_: &Path, _: &Path) -> io::Result<()> {
        Err(io::Error::from_raw_os_error(NOT_SAME_DEVICE))
    }

    /// Writes a file with an old modified time, as a sound of the library.
    fn write_dated(path: &Path, content: &[u8]) -> SystemTime {
        fs::write(path, content).unwrap();
        let modified = SystemTime::UNIX_EPOCH + Duration::from_secs(1_600_000_000);
        fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(modified)
            .unwrap();
        modified
    }

    fn modified(path: &Path) -> SystemTime {
        fs::metadata(path).unwrap().modified().unwrap()
    }

    #[test]
    fn copies_a_file_and_a_folder_to_another_volume_and_keeps_their_dates() {
        let scratch = tempfile::tempdir().unwrap();
        let file = scratch.path().join("sonido.mp3");
        let date = write_dated(&file, b"audio");
        let moved = scratch.path().join("otro disco.mp3");
        move_or_copy(&file, &moved, other_volume).unwrap();
        assert!(!file.exists());
        assert_eq!(fs::read(&moved).unwrap(), b"audio");
        assert_eq!(modified(&moved), date);

        let folder = scratch.path().join("Voces");
        fs::create_dir_all(folder.join("Graves")).unwrap();
        write_dated(&folder.join("hola.mp3"), b"hola");
        write_dated(&folder.join("Graves").join("chau.mp3"), b"chau");
        let copied = scratch.path().join("Voces en otro disco");
        move_or_copy(&folder, &copied, other_volume).unwrap();
        assert!(!folder.exists());
        assert_eq!(fs::read(copied.join("hola.mp3")).unwrap(), b"hola");
        let nested = copied.join("Graves").join("chau.mp3");
        assert_eq!(fs::read(&nested).unwrap(), b"chau");
        assert_eq!(modified(&nested), date);
    }

    #[test]
    fn a_copy_keeps_read_only_files_read_only() {
        let scratch = tempfile::tempdir().unwrap();
        let read_only = |path: &Path| {
            let mut permissions = fs::metadata(path).unwrap().permissions();
            permissions.set_readonly(true);
            fs::set_permissions(path, permissions).unwrap();
        };
        let is_read_only = |path: &Path| fs::metadata(path).unwrap().permissions().readonly();
        let file = scratch.path().join("sonido.mp3");
        let date = write_dated(&file, b"audio");
        read_only(&file);
        let moved = scratch.path().join("otro disco.mp3");
        move_or_copy(&file, &moved, other_volume).unwrap();
        assert!(!file.exists());
        assert_eq!(fs::read(&moved).unwrap(), b"audio");
        assert_eq!(modified(&moved), date);
        assert!(is_read_only(&moved));

        let folder = scratch.path().join("Voces");
        fs::create_dir(&folder).unwrap();
        write_dated(&folder.join("hola.mp3"), b"hola");
        read_only(&folder.join("hola.mp3"));
        let copied = scratch.path().join("Voces en otro disco");
        move_or_copy(&folder, &copied, other_volume).unwrap();
        assert!(!folder.exists());
        assert!(is_read_only(&copied.join("hola.mp3")));
    }

    #[test]
    fn a_copy_never_replaces_the_target() {
        let scratch = tempfile::tempdir().unwrap();
        let file = scratch.path().join("sonido.mp3");
        let target = scratch.path().join("ocupado.mp3");
        fs::write(&file, b"nuevo").unwrap();
        fs::write(&target, b"existente").unwrap();
        let error = move_or_copy(&file, &target, other_volume).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&file).unwrap(), b"nuevo");
        assert_eq!(fs::read(&target).unwrap(), b"existente");

        let folder = scratch.path().join("Voces");
        let taken = scratch.path().join("Ocupada");
        fs::create_dir(&folder).unwrap();
        fs::create_dir(&taken).unwrap();
        fs::write(folder.join("hola.mp3"), b"hola").unwrap();
        fs::write(taken.join("hola.mp3"), b"otro").unwrap();
        assert!(move_or_copy(&folder, &taken, other_volume).is_err());
        assert_eq!(fs::read(folder.join("hola.mp3")).unwrap(), b"hola");
        assert_eq!(fs::read(taken.join("hola.mp3")).unwrap(), b"otro");
    }

    #[cfg(windows)]
    #[test]
    fn a_copy_that_fails_halfway_keeps_the_original_and_removes_the_copy() {
        use std::os::windows::fs::OpenOptionsExt;

        let scratch = tempfile::tempdir().unwrap();
        let folder = scratch.path().join("Voces");
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("a.mp3"), b"a").unwrap();
        fs::write(folder.join("b.mp3"), b"b").unwrap();
        // Another program holds one of the files, so it cannot be read.
        let _held = fs::File::options()
            .read(true)
            .share_mode(0)
            .open(folder.join("b.mp3"))
            .unwrap();
        let target = scratch.path().join("Voces en otro disco");
        assert!(move_or_copy(&folder, &target, other_volume).is_err());
        assert!(!target.exists());
        assert_eq!(fs::read(folder.join("a.mp3")).unwrap(), b"a");
    }

    #[cfg(windows)]
    #[test]
    fn a_removal_that_stops_halfway_puts_the_original_back() {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;

        let scratch = tempfile::tempdir().unwrap();
        let folder = scratch.path().join("Voces");
        fs::create_dir(&folder).unwrap();
        let date = write_dated(&folder.join("a.mp3"), b"a");
        write_dated(&folder.join("b.mp3"), b"b");
        write_dated(&folder.join("c.mp3"), b"c");
        // The file can be read but not deleted.
        let held = fs::File::options()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(folder.join("b.mp3"))
            .unwrap();
        let target = scratch.path().join("Voces en otro disco");
        assert!(move_or_copy(&folder, &target, other_volume).is_err());
        drop(held);
        assert!(!target.exists());
        for name in ["a", "b", "c"] {
            let path = folder.join(format!("{name}.mp3"));
            assert_eq!(fs::read(&path).unwrap(), name.as_bytes());
            assert_eq!(modified(&path), date);
        }
    }
}
