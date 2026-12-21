use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    ffi::OsString,
    fs::{self, File},
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use super::{
    manifest::{Asset, Manifest},
    network::{Network, Proxy},
    process::{Operation, ProcessTimeout, system_tool},
    sandbox,
    storage::{file_size, lock_file, read_limited},
};

pub(super) const MIB: u64 = 1024 * 1024;
pub(super) const MAX_INPUT: u64 = 80 * MIB;
pub(super) const MAX_OUTPUT: u64 = 50 * MIB;
pub(super) const MAX_DURATION: f64 = 30.0 * 60.0;
pub(super) const MEDIA_DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(4 * 60);
const TRANSFER_IDLE_TIMEOUT: Duration = Duration::from_secs(35);
const MAX_BINARY: u64 = 180 * MIB;

struct Release<'a> {
    url: &'a str,
    sha256: &'a str,
    file: &'a str,
    maximum: u64,
}

struct VerifiedArchive<'a> {
    path: PathBuf,
    file: File,
    members: Option<&'a [String]>,
}

impl VerifiedArchive<'_> {
    fn unpack_path(&mut self, work: &Path, name: &str) -> Result<&Path> {
        if sandbox::enabled() {
            let destination = work.join(name);
            // The offline container can only open the job's copy of the verified archive.
            self.file.rewind()?;
            std::io::copy(&mut self.file, &mut File::create_new(&destination)?)?;
            self.path = destination;
        }
        Ok(&self.path)
    }
}

const YTDLP: Release<'static> = Release {
    url: "https://github.com/yt-dlp/yt-dlp/releases/download/2026.12.12/yt-dlp_win.zip",
    sha256: "838224680e56894d2873fad6441c29a6f52641d96f7ecfd03dd3c799be53a9d7",
    file: "yt-dlp-2026.12.12-win.zip",
    maximum: 27 * MIB,
};
const FFMPEG: Release<'static> = Release {
    url: "https://github.com/GyanD/codexffmpeg/releases/download/9.1/ffmpeg-9.1-essentials_build.zip",
    sha256: "b9bbbb3acece000cbeec994f856649354e52c773807841e78908374b24d658fd",
    file: "ffmpeg-9.1-essentials.zip",
    maximum: 125 * MIB,
};

pub(super) fn obsolete_archive(name: &str) -> bool {
    [
        (YTDLP.file, "yt-dlp-", "-win.zip"),
        (FFMPEG.file, "ffmpeg-", "-essentials.zip"),
    ]
    .into_iter()
    .any(|(current, prefix, suffix)| {
        name != current
            && name
                .strip_prefix(prefix)
                .and_then(|name| name.strip_suffix(suffix))
                .is_some_and(|version| {
                    version.split('.').count() >= 2
                        && version.split('.').all(|part| {
                            !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit())
                        })
                })
    })
}

pub(super) struct Tools {
    pub ffmpeg: PathBuf,
    pub ffprobe: PathBuf,
    _extracted: [File; 2],
}

fn prepare_archive(
    operation: &Operation,
    work: &Path,
    path: &Path,
    spec: &Release<'_>,
) -> Result<File> {
    if let Ok(file) = verified(operation, path, spec) {
        return Ok(file);
    }
    operation.check()?;
    let proxy = Proxy::start(Network::Tools, operation.deadline)?;
    provision(operation, &proxy, work, path, spec)
}

fn select_archive<'a>(
    operation: &Operation,
    cache: &Path,
    work: &Path,
    default: &Release<'_>,
    update: Option<&'a Asset>,
) -> Result<VerifiedArchive<'a>> {
    if let Some(update) = update {
        let spec = Release {
            url: &update.url,
            sha256: &update.sha256,
            file: &update.file,
            maximum: update.maximum,
        };
        let path = cache.join(spec.file);
        match prepare_archive(operation, work, &path, &spec) {
            Ok(file) => {
                return Ok(VerifiedArchive {
                    path,
                    file,
                    members: Some(&update.executables),
                });
            }
            Err(error) => eprintln!("Paquete actualizado no disponible: {error:#}"),
        }
    }
    let path = cache.join(default.file);
    let file = prepare_archive(operation, work, &path, default)?;
    Ok(VerifiedArchive {
        path,
        file,
        members: None,
    })
}

pub(super) fn prepare_yt_dlp(
    operation: &Operation,
    cache: &Path,
    work: &Path,
    manifest: Option<&Manifest>,
) -> Result<(PathBuf, File)> {
    let mut archive = select_archive(
        operation,
        cache,
        work,
        &YTDLP,
        manifest.map(|item| &item.yt_dlp),
    )?;
    let path = archive.unpack_path(work, "yt-dlp-package.zip")?;
    let tar = system_tool("tar.exe")?;
    // The official onedir build avoids unpacking a one-file executable into the user's temp folder.
    let directory = work.join("yt-dlp");
    fs::create_dir(&directory)?;
    let args = [
        "-xf".into(),
        path.as_os_str().to_owned(),
        "-C".into(),
        "yt-dlp".into(),
        "--no-same-owner".into(),
        "--no-same-permissions".into(),
    ];
    ensure!(
        operation.run(&tar, &args, work, None, Duration::from_secs(35), || Ok(()))?,
        "No se pudo preparar la versión verificada de yt-dlp."
    );
    let path = directory.join(
        archive
            .members
            .map_or("yt-dlp.exe", |names| names[0].as_str()),
    );
    let file =
        lock_file(&path).context("Falta el ejecutable en el paquete verificado de yt-dlp")?;
    Ok((path, file))
}

impl Tools {
    pub fn prepare(
        operation: &Operation,
        cache: &Path,
        work: &Path,
        manifest: Option<&Manifest>,
    ) -> Result<Self> {
        let mut archive = select_archive(
            operation,
            cache,
            work,
            &FFMPEG,
            manifest.map(|item| &item.ffmpeg),
        )?;
        let path = archive
            .unpack_path(work, "ffmpeg-package.zip")?
            .as_os_str()
            .to_owned();
        let tar = system_tool("tar.exe")?;
        let ffmpeg = work.join("ffmpeg.exe");
        let ffprobe = work.join("ffprobe.exe");
        let members = archive.members.map_or(
            [
                "ffmpeg-9.1-essentials_build/bin/ffmpeg.exe",
                "ffmpeg-9.1-essentials_build/bin/ffprobe.exe",
            ],
            |names| [names[0].as_str(), names[1].as_str()],
        );
        for (output, member) in [&ffmpeg, &ffprobe].into_iter().zip(members) {
            let stream = File::create_new(output)?;
            let args = ["-xOf".into(), path.clone(), "--".into(), member.into()];
            let extracted = operation.run(
                &tar,
                &args,
                work,
                Some(&stream),
                Duration::from_secs(45),
                || {
                    file_size(output, MAX_BINARY)?;
                    Ok(())
                },
            )?;
            ensure!(
                extracted && file_size(output, MAX_BINARY)? > 0,
                "No se pudo preparar la versión verificada de FFmpeg."
            );
        }
        let extracted = [lock_file(&ffmpeg)?, lock_file(&ffprobe)?];
        Ok(Self {
            ffmpeg,
            ffprobe,
            _extracted: extracted,
        })
    }
}

fn verified(operation: &Operation, path: &Path, spec: &Release<'_>) -> Result<File> {
    ensure!(
        file_size(path, spec.maximum)? > 0,
        "Falta la herramienta de importación."
    );
    let mut file = lock_file(path)?;
    ensure!(
        (1..=spec.maximum).contains(&file.metadata()?.len()),
        "El tamaño del paquete no es válido."
    );
    let mut hasher = Sha256::new();
    let mut buffer = [0; 64 * 1024];
    loop {
        operation.check()?;
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        hasher.update(&buffer[..count]);
    }
    let digest: String = hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    ensure!(
        digest == spec.sha256,
        "La huella de la herramienta no coincide con la versión verificada."
    );
    file.seek(SeekFrom::Start(0))?;
    Ok(file)
}

fn provision(
    operation: &Operation,
    proxy: &Proxy,
    work: &Path,
    destination: &Path,
    spec: &Release<'_>,
) -> Result<File> {
    let download = work.join(spec.file);
    let transferred = fetch(
        operation,
        proxy,
        spec.url,
        &download,
        spec.maximum,
        Duration::from_secs(100),
        |_| {},
    )?;
    ensure!(
        transferred,
        "No se pudieron descargar las herramientas de importación. Revisá la conexión y volvé a intentar."
    );
    drop(verified(operation, &download, spec)?);
    // The same-volume rename publishes only a complete, verified release asset.
    fs::rename(&download, destination).context("No se pudo guardar la herramienta en Sonidos")?;
    verified(operation, destination, spec)
}

#[derive(Debug, thiserror::Error)]
#[error("La conexión se interrumpió durante la descarga.")]
pub(super) struct InterruptedTransfer;

pub(super) fn fetch(
    operation: &Operation,
    proxy: &Proxy,
    url: &str,
    output: &Path,
    maximum: u64,
    timeout: Duration,
    mut observed: impl FnMut(u64),
) -> Result<bool> {
    let curl = system_tool("curl.exe")?;
    let work = output
        .parent()
        .context("Falta el directorio del archivo temporal")?;
    let name = output
        .file_name()
        .context("Falta el nombre del archivo temporal")?;
    ensure!(!output.exists(), "El archivo temporal ya existe.");
    let mut args = arguments(&[
        "-q",
        "--silent",
        "--globoff",
        "--fail",
        "--location",
        "--max-redirs",
        "3",
        "--proto",
        "=https",
        "--proto-redir",
        "=https",
        "--connect-timeout",
        "10",
        "--retry",
        "0",
        "--noproxy",
        "",
        "--proxy",
        &proxy.url,
        "--write-out",
        "%{http_code}",
    ]);
    args.extend([
        "--max-filesize".into(),
        maximum.to_string().into(),
        "--output".into(),
        name.to_owned(),
        "--".into(),
        url.into(),
    ]);
    let mut transfer = TransferProgress::new(Instant::now());
    let response = tempfile::Builder::new().prefix("http-").tempfile_in(work)?;
    let status = operation
        .run_status(
            &curl,
            &args,
            work,
            Some(response.as_file()),
            timeout,
            || {
                let size = file_size(output, maximum)?;
                transfer.observe(size, Instant::now())?;
                observed(size);
                Ok(())
            },
        )
        .map_err(|error| {
            if error.is::<ProcessTimeout>() {
                anyhow::anyhow!("La transferencia superó el tiempo máximo de esta etapa.")
            } else {
                error
            }
        })?;
    if status != 0 {
        eprintln!("La transferencia HTTPS del importador terminó con código {status}.");
    }
    let http_status = || -> Result<Option<u16>> {
        let output = read_limited(response.path(), 8)?;
        Ok(std::str::from_utf8(&output)
            .ok()
            .and_then(|value| value.parse().ok()))
    };
    match status {
        18 | 56 if matches!(http_status()?, Some(200 | 206)) && file_size(output, maximum)? > 0 => {
            return Err(InterruptedTransfer.into());
        }
        22 => match http_status()? {
            Some(code @ (401 | 403)) => {
                anyhow::bail!("El servidor rechazó el acceso al archivo (HTTP {code}).")
            }
            Some(code @ (404 | 410)) => {
                anyhow::bail!("El archivo ya no está disponible en el servidor (HTTP {code}).")
            }
            Some(429) => anyhow::bail!(
                "El servidor limitó temporalmente las descargas (HTTP 429). Probá más tarde."
            ),
            Some(code @ 400..=599) => {
                anyhow::bail!("El servidor no pudo entregar el archivo (HTTP {code}).")
            }
            _ => anyhow::bail!("El servidor rechazó la descarga."),
        },
        23 => anyhow::bail!("No se pudo escribir la descarga en disco."),
        28 => anyhow::bail!("Se agotó el tiempo de espera de la conexión."),
        35 | 51 | 60 => anyhow::bail!("No se pudo verificar la conexión HTTPS."),
        63 => anyhow::bail!("El archivo supera el tamaño máximo permitido."),
        _ => {}
    }
    Ok(status == 0)
}

struct TransferProgress {
    bytes_received: u64,
    last_progress: Instant,
}

impl TransferProgress {
    fn new(started: Instant) -> Self {
        Self {
            bytes_received: 0,
            last_progress: started,
        }
    }

    fn observe(&mut self, size: u64, now: Instant) -> Result<()> {
        if size > self.bytes_received {
            self.bytes_received = size;
            self.last_progress = now;
        }
        ensure!(
            now.duration_since(self.last_progress) < TRANSFER_IDLE_TIMEOUT,
            "La transferencia dejó de recibir datos durante 35 segundos. Podés volver a intentarlo."
        );
        Ok(())
    }
}

pub(super) fn arguments(values: &[&str]) -> Vec<OsString> {
    values.iter().map(OsString::from).collect()
}

pub(super) fn capture(
    operation: &Operation,
    executable: &Path,
    args: &[OsString],
    work: &Path,
    timeout: Duration,
    maximum: u64,
    failure: &'static str,
) -> Result<Vec<u8>> {
    let output = tempfile::Builder::new()
        .prefix("capture-")
        .tempfile_in(work)?;
    let ok = operation.run(
        executable,
        args,
        work,
        Some(output.as_file()),
        timeout,
        || {
            file_size(output.path(), maximum)?;
            Ok(())
        },
    )?;
    ensure!(ok, "{failure}");
    read_limited(output.path(), maximum)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    #[test]
    fn allows_a_slow_transfer_beyond_the_old_ninety_second_limit() {
        let started = Instant::now();
        let mut transfer = TransferProgress::new(started);
        let total = 3_086_676_u64;
        let speed = 32 * 1024_u64;
        let finish = Duration::from_secs(total.div_ceil(speed));
        assert!(finish > Duration::from_secs(90));
        assert!(finish < MEDIA_DOWNLOAD_TIMEOUT);
        for second in 0..=finish.as_secs() {
            transfer
                .observe(
                    (speed * second).min(total),
                    started + Duration::from_secs(second),
                )
                .unwrap();
        }
        assert_eq!(transfer.bytes_received, total);
    }

    #[test]
    fn stops_an_idle_transfer_and_resets_the_timer_after_progress() {
        let started = Instant::now();
        let mut transfer = TransferProgress::new(started);
        let progress_at = started + TRANSFER_IDLE_TIMEOUT - Duration::from_secs(1);
        transfer.observe(128, progress_at).unwrap();
        transfer
            .observe(
                128,
                progress_at + TRANSFER_IDLE_TIMEOUT - Duration::from_secs(1),
            )
            .unwrap();
        let error = transfer
            .observe(128, progress_at + TRANSFER_IDLE_TIMEOUT)
            .unwrap_err();
        assert!(error.to_string().contains("dejó de recibir datos"));
        assert!(
            TransferProgress::new(started)
                .observe(0, started + TRANSFER_IDLE_TIMEOUT)
                .is_err()
        );
    }

    #[test]
    fn rejects_unverified_executables() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("yt-dlp.exe");
        let operation = Operation {
            cancelled: AtomicBool::new(false),
            deadline: Instant::now() + Duration::from_secs(3),
        };
        assert!(verified(&operation, &path, &YTDLP).is_err());
        fs::write(&path, b"wrong file").unwrap();
        assert!(
            verified(&operation, &path, &YTDLP)
                .unwrap_err()
                .to_string()
                .contains("huella")
        );
    }
}
