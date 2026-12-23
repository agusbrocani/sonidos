use crate::library::{is_reparse_point, safe_relative, validate_name};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{
    ffi::{OsStr, OsString},
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        fs::OpenOptionsExt,
        io::AsRawHandle,
    },
    path::{Component, Path, PathBuf},
    ptr::null_mut,
};
use tempfile::NamedTempFile;
use uuid::Uuid;
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_READ_ATTRIBUTES, FILE_SHARE_READ, GetDiskFreeSpaceExW, GetFileInformationByHandle,
    GetVolumePathNameW,
};

use super::process::Operation;

#[derive(Debug)]
pub(super) struct Directory {
    pub path: PathBuf,
    // Windows share modes keep the path components from being renamed or retargeted.
    handles: Vec<File>,
}

impl Directory {
    pub fn open(path: &Path) -> Result<Self> {
        ensure!(path.is_absolute(), "El destino debe ser una ruta absoluta.");
        let mut handles = Vec::new();
        for ancestor in path
            .ancestors()
            .filter(|p| p.has_root())
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
        {
            let handle = OpenOptions::new()
                .access_mode(FILE_READ_ATTRIBUTES)
                .share_mode(FILE_SHARE_READ)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                .open(ancestor)
                .context("La carpeta no está disponible o está bloqueada por otro proceso")?;
            let metadata = handle.metadata()?;
            ensure!(
                metadata.is_dir() && !is_reparse_point(&metadata),
                "El destino contiene un enlace o punto de unión."
            );
            handles.push(handle);
        }
        ensure!(
            !handles.is_empty() && path.canonicalize()? == path,
            "La ubicación de la carpeta cambió."
        );
        Ok(Self {
            path: path.to_path_buf(),
            handles,
        })
    }

    pub fn destination(root: &Path, category: &str) -> Result<Self> {
        let relative = safe_relative(category)?;
        // Reject dot segments that std::path normalizes away and alternate separators.
        ensure!(
            category.is_empty()
                || category.split('\\').all(|part| !part.is_empty()
                    && part != "."
                    && part != ".."
                    && !part.contains('/')),
            "El destino no corresponde a una categoría de Sonidos."
        );
        ensure!(
            relative
                .components()
                .all(|part| matches!(part, Component::Normal(_))),
            "El destino no corresponde a una categoría de Sonidos."
        );
        Self::open(&root.join(relative))
    }

    pub fn identity(&self) -> Result<(u32, u64)> {
        let handle = self
            .handles
            .last()
            .context("No se pudo identificar la carpeta")?;
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        if unsafe { GetFileInformationByHandle(handle.as_raw_handle(), &mut info) } == 0 {
            return Err(io::Error::last_os_error().into());
        }
        Ok((
            info.dwVolumeSerialNumber,
            (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
        ))
    }
}

/// Checks that each disk has room for the bytes that the import writes in
/// those folders. Folders on the same disk add up. The message says how much
/// space is missing.
pub(super) fn ensure_space(needs: &[(&Path, u64)]) -> Result<()> {
    let mut disks: Vec<(String, &Path, u64)> = Vec::new();
    for &(path, bytes) in needs {
        let disk = disk_name(path)?;
        match disks
            .iter_mut()
            .find(|(known, ..)| known.eq_ignore_ascii_case(&disk))
        {
            Some((.., total)) => *total = total.saturating_add(bytes),
            None => disks.push((disk, path, bytes)),
        }
    }
    for (disk, path, needed) in disks {
        let available = free_space(path)?;
        ensure!(
            available >= needed,
            "No hay espacio suficiente en el disco {disk}. Liberá {} y volvé a intentar.",
            format_size(needed - available)
        );
    }
    Ok(())
}

fn free_space(path: &Path) -> Result<u64> {
    let path: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut available = 0;
    if unsafe { GetDiskFreeSpaceExW(path.as_ptr(), &mut available, null_mut(), null_mut()) } == 0 {
        bail!("No se pudo comprobar el espacio disponible en disco.");
    }
    Ok(available)
}

/// The disk or mount point that holds `path`, such as `C:`.
fn disk_name(path: &Path) -> Result<String> {
    let wide: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    // The mount point is part of the path, plus a final backslash.
    let mut buffer = vec![0_u16; wide.len() + 1];
    if unsafe { GetVolumePathNameW(wide.as_ptr(), buffer.as_mut_ptr(), buffer.len() as u32) } == 0 {
        bail!("No se pudo identificar el disco de la carpeta.");
    }
    let length = buffer.iter().position(|&unit| unit == 0).unwrap_or(0);
    let name = OsString::from_wide(&buffer[..length])
        .to_string_lossy()
        .into_owned();
    Ok(name
        .trim_start_matches(r"\\?\")
        .trim_end_matches('\\')
        .to_owned())
}

/// Rounds up, so the space to free is never understated.
fn format_size(bytes: u64) -> String {
    let mib = bytes as f64 / (1024.0 * 1024.0);
    if mib < 1024.0 {
        format!("{} MB", mib.ceil().max(1.0))
    } else {
        format!("{:.1} GB", (mib / 1024.0 * 10.0).ceil() / 10.0)
    }
}

pub(super) fn file_size(path: &Path, maximum: u64) -> Result<u64> {
    let value = match fs::symlink_metadata(path) {
        Ok(value) => value,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(error) => return Err(error.into()),
    };
    ensure!(
        value.is_file() && !is_reparse_point(&value),
        "La herramienta produjo un archivo inesperado."
    );
    ensure!(
        value.len() <= maximum,
        "El archivo supera el tamaño máximo permitido."
    );
    Ok(value.len())
}

pub(super) fn read_limited(path: &Path, maximum: u64) -> Result<Vec<u8>> {
    let size = file_size(path, maximum)?;
    let mut result = Vec::with_capacity(size as usize);
    File::open(path)?
        .take(maximum + 1)
        .read_to_end(&mut result)?;
    ensure!(
        result.len() as u64 <= maximum,
        "La herramienta devolvió demasiados datos."
    );
    Ok(result)
}

pub(super) fn lock_file(path: &Path) -> Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let metadata = file.metadata()?;
    ensure!(
        metadata.is_file() && !is_reparse_point(&metadata),
        "La ruta de la herramienta es inválida."
    );
    Ok(file)
}

pub(super) fn sanitized_stem(title: &str) -> String {
    let result: String = title.chars().map(|c| {
        if c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '.' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}') { ' ' } else { c }
    }).take(72).collect();
    let result = result.split_whitespace().collect::<Vec<_>>().join(" ");
    if validate_name(&result).is_err() {
        "Audio importado".to_owned()
    } else {
        result
    }
}

#[derive(Serialize, Deserialize)]
struct Staging {
    id: Uuid,
    root: PathBuf,
    category: String,
    identity: (u32, u64),
}

fn stage_prefix(id: Uuid) -> String {
    format!(".sonidos-import-{}", id.simple())
}

pub(super) fn stage(
    operation: &Operation,
    directory: &Directory,
    source: &Path,
    max: u64,
    work: &Path,
    root: &Path,
    category: &str,
) -> Result<NamedTempFile> {
    let size = file_size(source, max)?;
    ensure!(size != 0, "El MP3 está vacío.");
    ensure_space(&[(&directory.path, size + 8 * 1024 * 1024)])?;
    let id = Uuid::new_v4();
    let journal = Staging {
        id,
        root: root.to_path_buf(),
        category: category.to_owned(),
        identity: directory.identity()?,
    };
    let mut journal_file = File::create_new(work.join("staging.json"))?;
    serde_json::to_writer(&mut journal_file, &journal)?;
    journal_file.sync_all()?;
    let mut staged = tempfile::Builder::new()
        .prefix(&stage_prefix(id))
        .rand_bytes(0)
        .suffix(".tmp")
        .tempfile_in(&directory.path)
        .context("No se pudo escribir en la carpeta elegida")?;
    let mut source = lock_file(source)?;
    let mut buffer = [0_u8; 64 * 1024];
    let mut copied = 0;
    loop {
        operation.check()?;
        let count = source.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        copied += count as u64;
        ensure!(copied <= size, "El archivo cambió durante el guardado.");
        staged.write_all(&buffer[..count])?;
    }
    ensure!(copied == size, "El archivo cambió durante el guardado.");
    staged.as_file().sync_all()?;
    Ok(staged)
}

pub(super) fn recover_staging(work: &Path, root: Option<&Path>) -> bool {
    let journal = work.join("staging.json");
    let Ok(data) = read_limited(&journal, 32 * 1024) else {
        return true;
    };
    let Ok(staging) = serde_json::from_slice::<Staging>(&data) else {
        return true;
    };
    if root.is_some_and(|root| staging.root != root) {
        return false;
    }
    let directory = match Directory::destination(&staging.root, &staging.category) {
        Ok(directory) => directory,
        Err(_) => return false,
    };
    if directory.identity().ok() != Some(staging.identity) {
        return false;
    }
    let path = directory
        .path
        .join(format!("{}.tmp", stage_prefix(staging.id)));
    if let Ok(metadata) = fs::symlink_metadata(&path)
        && (!metadata.is_file() || is_reparse_point(&metadata))
    {
        return false;
    }
    match fs::remove_file(path) {
        Ok(()) => true,
        Err(error) => error.kind() == io::ErrorKind::NotFound,
    }
}

pub(super) fn publish(
    directory: &Directory,
    title: &str,
    mut staged: NamedTempFile,
) -> Result<String> {
    let base = sanitized_stem(title);
    for number in 1..=1000 {
        let name = if number == 1 {
            format!("{base}.mp3")
        } else {
            format!("{base} ({number}).mp3")
        };
        let path = directory.path.join(OsStr::new(&name));
        match staged.persist_noclobber(path) {
            Ok(_) => return Ok(name),
            Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => staged = error.file,
            Err(error) => {
                return Err(error.error)
                    .context("No se pudo incorporar el MP3 en la carpeta elegida");
            }
        }
    }
    bail!("Hay demasiados archivos con el mismo nombre en esa carpeta.");
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        sync::atomic::AtomicBool,
        time::{Duration, Instant},
    };

    #[test]
    fn rejects_traversal_and_missing_destinations() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().canonicalize().unwrap();
        assert_eq!(Directory::destination(&root, "").unwrap().path, root);
        for path in [
            r"..\fuera",
            r"C:\fuera",
            r"x\..\fuera",
            r"x\.\fuera",
            "x/fuera",
            "inexistente",
        ] {
            assert!(
                Directory::destination(&root, path).is_err(),
                "accepted {path}"
            );
        }
        assert!(ensure_space(&[(&root, u64::MAX)]).is_err());
    }

    #[test]
    fn space_on_the_same_disk_adds_up_and_reports_what_is_missing() {
        const GIB: u64 = 1024 * 1024 * 1024;
        let work = tempfile::tempdir().unwrap();
        let library = tempfile::tempdir().unwrap();
        let canonical = work.path().canonicalize().unwrap();
        let drive = canonical.to_string_lossy()[4..6].to_owned();
        assert_eq!(disk_name(work.path()).unwrap(), drive);
        assert_eq!(disk_name(&canonical).unwrap(), drive);
        let half = free_space(work.path()).unwrap() / 2 + GIB;
        ensure_space(&[(work.path(), half)]).unwrap();
        ensure_space(&[(library.path(), half)]).unwrap();
        // Both folders are on the same disk, so together they need two more gigabytes.
        let error = ensure_space(&[(work.path(), half), (library.path(), half)])
            .unwrap_err()
            .to_string();
        assert!(
            error.starts_with(&format!(
                "No hay espacio suficiente en el disco {drive}. Liberá 2."
            )) && error.ends_with(" GB y volvé a intentar."),
            "{error}"
        );
        assert_eq!(format_size(10), "1 MB");
        assert_eq!(format_size(5 * 1024 * 1024 + 1), "6 MB");
        assert_eq!(format_size(1536 * 1024 * 1024), "1.5 GB");
        assert_eq!(format_size(1536 * 1024 * 1024 + 1), "1.6 GB");
    }

    #[test]
    fn windows_junction_is_not_a_destination() {
        use std::{os::windows::process::CommandExt, process::Command};
        let sandbox = tempfile::tempdir().unwrap();
        let root = sandbox.path().join("library");
        let outside = sandbox.path().join("outside");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&outside).unwrap();
        let link = root.join("junction");
        // These arguments are temporary directories generated by the test; no user-supplied path reaches the shell.
        let command = format!(r#"mklink /J "{}" "{}""#, link.display(), outside.display());
        let output = Command::new(super::super::process::system_tool("cmd.exe").unwrap())
            .args(["/D", "/C"])
            .raw_arg(command)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            Directory::destination(&root.canonicalize().unwrap(), "junction")
                .unwrap_err()
                .to_string()
                .contains("enlace")
        );
        fs::remove_dir(link).unwrap();
    }

    #[test]
    fn publishes_without_overwriting_and_recovers_abandoned_staging() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().canonicalize().unwrap();
        let work = root.join("work");
        fs::create_dir(&work).unwrap();
        let source = work.join("validated.mp3");
        fs::write(&source, b"new").unwrap();
        fs::write(root.join("Audio importado.mp3"), b"old").unwrap();
        let destination = Directory::destination(&root, "").unwrap();
        let operation = Operation {
            cancelled: AtomicBool::new(false),
            deadline: Instant::now() + Duration::from_secs(4),
        };
        let staged = stage(&operation, &destination, &source, 50, &work, &root, "").unwrap();
        let name = publish(&destination, "NUL..", staged).unwrap();
        assert_eq!(name, "Audio importado (2).mp3");
        assert_eq!(fs::read(root.join("Audio importado.mp3")).unwrap(), b"old");
        assert_eq!(fs::read(root.join(name)).unwrap(), b"new");
        assert_eq!(sanitized_stem("  ../uno.exe\u{202e} /dos  "), "uno exe dos");
        assert_eq!(sanitized_stem("COM¹"), "Audio importado");
        let journal: Staging =
            serde_json::from_slice(&fs::read(work.join("staging.json")).unwrap()).unwrap();
        let abandoned = root.join(format!("{}.tmp", stage_prefix(journal.id)));
        fs::write(&abandoned, b"leftover").unwrap();
        drop(destination);
        assert!(recover_staging(&work, Some(&root)));
        assert!(!abandoned.exists());
    }
}
