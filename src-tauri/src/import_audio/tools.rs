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
    network::{Network, Proxy},
    process::{Operation, ProcessTimeout, system_tool},
    storage::{file_size, lock_file, read_limited},
};

pub(super) const MIB: u64 = 1024 * 1024;
pub(super) const MAX_INPUT: u64 = 80 * MIB;
pub(super) const MAX_OUTPUT: u64 = 50 * MIB;
pub(super) const MAX_DURATION: f64 = 30.0 * 60.0;
pub(super) const MEDIA_DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(4 * 60);
const TRANSFER_IDLE_TIMEOUT: Duration = Duration::from_secs(35);
const MAX_BINARY: u64 = 180 * MIB;

struct Release {
    url: &'static str,
    sha256: &'static str,
    file: &'static str,
    maximum: u64,
}

const YTDLP: Release = Release {
    url: "https://github.com/yt-dlp/yt-dlp/releases/download/2026.12.12/yt-dlp_win.zip",
    sha256: "838224680e56894d2873fad6441c29a6f52641d96f7ecfd03dd3c799be53a9d7",
    file: "yt-dlp-2026.12.12-win.zip",
    maximum: 27 * MIB,
};
const FFMPEG: Release = Release {
    url: "https://github.com/GyanD/codexffmpeg/releases/download/9.1/ffmpeg-9.1-essentials_build.zip",
    sha256: "b9bbbb3acece000cbeec994f856649354e52c773807841e78908374b24d658fd",
    file: "ffmpeg-9.1-essentials.zip",
    maximum: 125 * MIB,
};

pub(super) struct Tools {
    pub yt_dlp: PathBuf,
    pub ffmpeg: PathBuf,
    pub ffprobe: PathBuf,
    _verified_yt_dlp: File,
    _extracted: [File; 2],
}

impl Tools {
    pub fn prepare(
        operation: &Operation,
        cache: &Path,
        work: &Path,
        progress: impl FnOnce(),
    ) -> Result<Self> {
        let yt_package = cache.join(YTDLP.file);
        let archive = cache.join(FFMPEG.file);
        let yt_dlp_file = verified(operation, &yt_package, &YTDLP).ok();
        let archive_file = verified(operation, &archive, &FFMPEG).ok();
        let (_yt_archive, _archive_file) = match (yt_dlp_file, archive_file) {
            (Some(yt), Some(ffmpeg)) => (yt, ffmpeg),
            (yt, ffmpeg) => {
                operation.check()?;
                progress();
                let proxy = Proxy::start(Network::Tools, operation.deadline)?;
                let yt = match yt {
                    Some(file) => file,
                    None => provision(operation, &proxy, work, &yt_package, &YTDLP)?,
                };
                let ffmpeg = match ffmpeg {
                    Some(file) => file,
                    None => provision(operation, &proxy, work, &archive, &FFMPEG)?,
                };
                (yt, ffmpeg)
            }
        };
        let tar = system_tool("tar.exe")?;
        // The official onedir build ships its own interpreter and libraries. It avoids
        // PyInstaller unpacking a one-file executable into the user's temporary folder.
        let yt_directory = work.join("yt-dlp");
        fs::create_dir(&yt_directory)?;
        let args = [
            "-xf".into(),
            yt_package.into_os_string(),
            "-C".into(),
            "yt-dlp".into(),
            "--no-same-owner".into(),
            "--no-same-permissions".into(),
        ];
        ensure!(
            operation.run(&tar, &args, work, None, Duration::from_secs(35), || Ok(()))?,
            "No se pudo preparar la versión verificada de yt-dlp."
        );
        let yt_dlp = yt_directory.join("yt-dlp.exe");
        let yt_dlp_file =
            lock_file(&yt_dlp).context("Falta el ejecutable en el paquete verificado de yt-dlp")?;
        let ffmpeg = work.join("ffmpeg.exe");
        let ffprobe = work.join("ffprobe.exe");
        for (output, member) in [
            (&ffmpeg, "ffmpeg-9.1-essentials_build/bin/ffmpeg.exe"),
            (&ffprobe, "ffmpeg-9.1-essentials_build/bin/ffprobe.exe"),
        ] {
            let stream = File::create_new(output)?;
            let args = [
                "-xOf".into(),
                archive.as_os_str().to_owned(),
                "--".into(),
                member.into(),
            ];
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
            yt_dlp,
            ffmpeg,
            ffprobe,
            _verified_yt_dlp: yt_dlp_file,
            _extracted: extracted,
        })
    }
}

fn verified(operation: &Operation, path: &Path, spec: &Release) -> Result<File> {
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
    spec: &Release,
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
    let status = operation
        .run_status(&curl, &args, work, None, timeout, || {
            let size = file_size(output, maximum)?;
            transfer.observe(size, Instant::now())?;
            observed(size);
            Ok(())
        })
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
    match status {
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
