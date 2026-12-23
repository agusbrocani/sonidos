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
    process::{NO_TIMEOUT, Operation, ProcessTimeout, Stall, system_tool},
    sandbox,
    storage::{file_size, lock_file, read_limited},
};

pub(super) const MIB: u64 = 1024 * 1024;
/// Upper limit for each tool package. A stalled transfer stops much earlier,
/// after `Stall::LIMIT`, so this only has to allow slow connections.
pub(super) const TOOL_DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(15 * 60);
/// The range size used by yt-dlp for YouTube. Larger requests are throttled.
pub(super) const DOWNLOAD_CHUNK: u64 = 10 * MIB;
/// Pauses before repeating a range that the media server refused or that the
/// connection cut. A valid address is sometimes refused for a few seconds.
const RETRY_PAUSES: [Duration; 3] = [
    Duration::from_secs(2),
    Duration::from_secs(4),
    Duration::from_secs(8),
];
const STALLED_TRANSFER: &str =
    "La transferencia dejó de recibir datos durante 35 segundos. Podés volver a intentarlo.";
const MAX_BINARY: u64 = 180 * MIB;

struct Release<'a> {
    url: &'a str,
    sha256: &'a str,
    file: &'a str,
    maximum: u64,
    /// Exact size of the pinned asset, used to show download progress.
    size: Option<u64>,
}

/// Receives the bytes downloaded so far and the expected size, if known.
pub(super) type DownloadProgress<'a> = &'a mut dyn FnMut(u64, Option<u64>);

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
    size: Some(23_971_608),
};
const FFMPEG: Release<'static> = Release {
    url: "https://github.com/GyanD/codexffmpeg/releases/download/9.1/ffmpeg-9.1-essentials_build.zip",
    sha256: "b9bbbb3acece000cbeec994f856649354e52c773807841e78908374b24d658fd",
    file: "ffmpeg-9.1-essentials.zip",
    maximum: 125 * MIB,
    size: Some(119_467_219),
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
    progress: DownloadProgress<'_>,
) -> Result<File> {
    if let Ok(file) = verified(operation, path, spec) {
        return Ok(file);
    }
    operation.check()?;
    let proxy = Proxy::start(Network::Tools, operation.deadline)?;
    provision(operation, &proxy, work, path, spec, progress)
}

fn select_archive<'a>(
    operation: &Operation,
    cache: &Path,
    work: &Path,
    default: &Release<'_>,
    update: Option<&'a Asset>,
    progress: DownloadProgress<'_>,
) -> Result<VerifiedArchive<'a>> {
    if let Some(update) = update {
        let spec = Release {
            url: &update.url,
            sha256: &update.sha256,
            file: &update.file,
            maximum: update.maximum,
            size: None,
        };
        let path = cache.join(spec.file);
        match prepare_archive(operation, work, &path, &spec, &mut *progress) {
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
    let file = prepare_archive(operation, work, &path, default, progress)?;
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
    progress: DownloadProgress<'_>,
) -> Result<(PathBuf, File)> {
    let mut archive = select_archive(
        operation,
        cache,
        work,
        &YTDLP,
        manifest.map(|item| &item.yt_dlp),
        progress,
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
        progress: DownloadProgress<'_>,
    ) -> Result<Self> {
        let mut archive = select_archive(
            operation,
            cache,
            work,
            &FFMPEG,
            manifest.map(|item| &item.ffmpeg),
            progress,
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
    progress: DownloadProgress<'_>,
) -> Result<File> {
    let download = work.join(spec.file);
    let transferred = fetch(
        operation,
        proxy,
        spec.url,
        &download,
        spec.maximum,
        TOOL_DOWNLOAD_TIMEOUT,
        |received| {
            if received > 0 {
                progress(received, spec.size);
            }
        },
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

/// The media server kept refusing the first range of an address: yt-dlp can
/// give a new address for the same audio.
#[derive(Debug, thiserror::Error)]
#[error("El servidor rechazó el acceso al archivo (HTTP {0}).")]
pub(super) struct FirstRangeDenied(pub(super) u16);

/// Repeats `attempt` after each of `RETRY_PAUSES` while the server refuses the
/// access or the connection is cut. Other errors are returned at once.
pub(super) fn with_retries<T>(
    pause: &dyn Fn(Duration) -> Result<()>,
    mut attempt: impl FnMut() -> Result<T>,
) -> Result<T> {
    for wait in RETRY_PAUSES {
        match attempt() {
            Err(error) if error.is::<InterruptedTransfer>() || error.is::<AccessDenied>() => {
                eprintln!(
                    "Importación: se repite la parte en {} s: {error}",
                    wait.as_secs()
                );
                pause(wait)?;
            }
            other => return other,
        }
    }
    attempt()
}

pub(super) fn fetch(
    operation: &Operation,
    proxy: &Proxy,
    url: &str,
    output: &Path,
    maximum: u64,
    timeout: Duration,
    observed: impl FnMut(u64),
) -> Result<bool> {
    let (status, _) = transfer(
        operation, proxy, url, output, maximum, timeout, None, observed,
    )?;
    Ok(status == 0)
}

/// Downloads `url` with consecutive HTTP range requests of at most
/// `DOWNLOAD_CHUNK` bytes. YouTube's media servers throttle a single request
/// for the whole file to roughly real-time speed, while bounded ranges are
/// served at the connection's full speed. There is no total time limit: a long
/// audio takes long, and a transfer stops when it receives no data.
pub(super) fn fetch_chunked(
    operation: &Operation,
    proxy: &Proxy,
    url: &str,
    output: &Path,
    total: Option<u64>,
    maximum: u64,
    mut observed: impl FnMut(u64),
) -> Result<bool> {
    ensure!(!output.exists(), "El archivo temporal ya existe.");
    ensure!(
        total.is_none_or(|total| total <= maximum),
        "El archivo supera el tamaño máximo permitido."
    );
    let part = output.with_extension("part");
    let mut file = File::create_new(output)?;
    let mut received = 0_u64;
    loop {
        operation.check()?;
        let end = total.unwrap_or(maximum).min(maximum);
        if received >= end {
            break;
        }
        let last = (received + DOWNLOAD_CHUNK).min(end) - 1;
        let expected = last - received + 1;
        // Media servers occasionally refuse a single range of a valid
        // address; a new request for the same range usually succeeds.
        let result = with_retries(&|wait| operation.pause(wait), || {
            if part.exists() {
                fs::remove_file(&part).context("No se pudo limpiar la descarga incompleta")?;
            }
            transfer(
                operation,
                proxy,
                url,
                &part,
                maximum - received,
                NO_TIMEOUT,
                Some((received, last)),
                |size| observed(received + size),
            )
        });
        let (status, http) = match result {
            // A range that starts at the end of a resource of unknown size.
            Err(error) if error.is::<RangeNotSatisfiable>() && received > 0 && total.is_none() => {
                let _ = fs::remove_file(&part);
                break;
            }
            // The address itself is refused. Nothing was saved, so the same
            // output can receive the download from a new address.
            Err(error) if received == 0 && error.is::<AccessDenied>() => {
                let code = error
                    .downcast::<AccessDenied>()
                    .map_or(0, |denied| denied.0);
                drop(file);
                let _ = fs::remove_file(&part);
                fs::remove_file(output).context("No se pudo limpiar la descarga rechazada")?;
                return Err(FirstRangeDenied(code).into());
            }
            other => other?,
        };
        if status != 0 {
            let _ = fs::remove_file(&part);
            return Ok(false);
        }
        let size = file_size(&part, maximum - received)?;
        let whole = match http {
            Some(206) => false,
            // The server ignored the range and sent the complete resource.
            Some(200) if received == 0 => true,
            _ => {
                anyhow::bail!("El servidor respondió de forma inesperada a la descarga por partes.")
            }
        };
        ensure!(
            whole || size <= expected,
            "El servidor envió más datos que los solicitados."
        );
        std::io::copy(&mut File::open(&part)?, &mut file)
            .context("No se pudo escribir la descarga en disco.")?;
        fs::remove_file(&part).context("No se pudo limpiar la descarga parcial")?;
        received += size;
        observed(received);
        if whole || size < expected || size == 0 {
            break;
        }
    }
    file.sync_all()?;
    ensure!(
        total.is_none_or(|total| received == total),
        "La descarga terminó incompleta. Revisá la conexión y volvé a intentar."
    );
    Ok(received > 0)
}

#[allow(clippy::too_many_arguments)]
fn transfer(
    operation: &Operation,
    proxy: &Proxy,
    url: &str,
    output: &Path,
    maximum: u64,
    timeout: Duration,
    range: Option<(u64, u64)>,
    mut observed: impl FnMut(u64),
) -> Result<(u32, Option<u16>)> {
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
    if let Some((first, last)) = range {
        args.extend(["--range".into(), format!("{first}-{last}").into()]);
    }
    args.extend([
        "--max-filesize".into(),
        maximum.to_string().into(),
        "--output".into(),
        name.to_owned(),
        "--".into(),
        url.into(),
    ]);
    let mut transfer = Stall::new(Instant::now(), STALLED_TRANSFER);
    let response = tempfile::Builder::new().prefix("http-").tempfile_in(work)?;
    let status = operation
        .run_status(
            &curl,
            &args,
            work,
            Some(response.as_file()),
            None,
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
        18 | 56 if connection_cut(http_status()?) => return Err(InterruptedTransfer.into()),
        22 => match http_status()? {
            Some(code @ (401 | 403)) => return Err(AccessDenied(code).into()),
            Some(code @ (404 | 410)) => {
                anyhow::bail!("El archivo ya no está disponible en el servidor (HTTP {code}).")
            }
            Some(429) => anyhow::bail!(
                "El servidor limitó temporalmente las descargas (HTTP 429). Probá más tarde."
            ),
            Some(416) if range.is_some() => return Err(RangeNotSatisfiable.into()),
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
    Ok((status, http_status()?))
}

/// Whether curl's error 18 or 56 means that the connection was cut, and not
/// that the server refused the file. A long audio needs many ranges, so a cut
/// before the answer is retried like a cut in the middle of the data.
fn connection_cut(http: Option<u16>) -> bool {
    !matches!(http, Some(400..))
}

#[derive(Debug, thiserror::Error)]
#[error("El servidor no tiene más datos para la descarga.")]
struct RangeNotSatisfiable;

#[derive(Debug, thiserror::Error)]
#[error("El servidor rechazó el acceso al archivo (HTTP {0}).")]
struct AccessDenied(u16);

/// Average transfer speed over the last seconds, for progress reports.
pub(super) struct RateMeter {
    samples: std::collections::VecDeque<(Instant, u64)>,
}

impl RateMeter {
    const WINDOW: Duration = Duration::from_secs(2);
    const MINIMUM_SPAN: Duration = Duration::from_millis(250);

    pub(super) fn new() -> Self {
        Self {
            samples: std::collections::VecDeque::new(),
        }
    }

    /// Records the bytes received so far and returns bytes per second.
    pub(super) fn observe(&mut self, now: Instant, received: u64) -> Option<f64> {
        if self
            .samples
            .back()
            .is_none_or(|&(_, previous)| received >= previous)
        {
            self.samples.push_back((now, received));
        }
        while self.samples.len() > 2 && now.duration_since(self.samples[1].0) >= Self::WINDOW {
            self.samples.pop_front();
        }
        let &(start, first) = self.samples.front()?;
        let span = now.duration_since(start);
        (span >= Self::MINIMUM_SPAN)
            .then(|| received.saturating_sub(first) as f64 / span.as_secs_f64())
    }
}

pub(super) fn arguments(values: &[&str]) -> Vec<OsString> {
    values.iter().map(OsString::from).collect()
}

/// Runs a tool and returns its output. If the tool fails, `failure` explains
/// why from the start of its error output.
pub(super) fn capture(
    operation: &Operation,
    executable: &Path,
    args: &[OsString],
    work: &Path,
    timeout: Duration,
    maximum: u64,
    failure: impl FnOnce(&str) -> &'static str,
) -> Result<Vec<u8>> {
    const ERRORS_READ: u64 = 64 * 1024;
    let output = tempfile::Builder::new()
        .prefix("capture-")
        .tempfile_in(work)?;
    let errors = tempfile::Builder::new()
        .prefix("capture-")
        .tempfile_in(work)?;
    let status = operation.run_status(
        executable,
        args,
        work,
        Some(output.as_file()),
        Some(errors.as_file()),
        timeout,
        || {
            file_size(output.path(), maximum)?;
            file_size(errors.path(), maximum)?;
            Ok(())
        },
    )?;
    if status != 0 {
        let mut start = Vec::new();
        File::open(errors.path())?
            .take(ERRORS_READ)
            .read_to_end(&mut start)?;
        anyhow::bail!("{}", failure(&String::from_utf8_lossy(&start)));
    }
    read_limited(output.path(), maximum)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    #[test]
    fn a_two_megabit_connection_can_download_every_tool() {
        let speed = 2_000_000 / 8;
        for tool in [&YTDLP, &FFMPEG] {
            let needed = Duration::from_secs(tool.size.unwrap().div_ceil(speed));
            assert!(needed < TOOL_DOWNLOAD_TIMEOUT, "{}: {needed:?}", tool.file);
        }
    }

    #[test]
    fn retries_a_range_whose_connection_was_cut_before_the_answer() {
        // Cut before the server answered, or while it sent the range.
        assert!(connection_cut(None));
        assert!(connection_cut(Some(200)));
        assert!(connection_cut(Some(206)));
        // The server refused the file.
        assert!(!connection_cut(Some(403)));
        assert!(!connection_cut(Some(500)));
    }

    #[test]
    fn repeats_a_refused_or_cut_range_with_the_same_address_after_two_four_and_eight_seconds() {
        let pauses = std::cell::RefCell::new(Vec::new());
        let pause = |wait: Duration| -> Result<()> {
            pauses.borrow_mut().push(wait.as_secs());
            Ok(())
        };
        // Refused, then cut, then served.
        let mut answers = [
            Err(AccessDenied(403).into()),
            Err(InterruptedTransfer.into()),
            Ok(206),
        ]
        .into_iter();
        assert_eq!(
            with_retries(&pause, || answers.next().unwrap()).unwrap(),
            206
        );
        assert_eq!(*pauses.borrow(), [2, 4]);

        // Refused every time: four attempts, then the error.
        pauses.borrow_mut().clear();
        let mut attempts = 0;
        let error = with_retries(&pause, || -> Result<u16> {
            attempts += 1;
            Err(AccessDenied(401).into())
        })
        .unwrap_err();
        assert!(error.is::<AccessDenied>());
        assert_eq!(attempts, 4);
        assert_eq!(*pauses.borrow(), [2, 4, 8]);

        // Other answers, such as 404 or 429, are not repeated.
        pauses.borrow_mut().clear();
        attempts = 0;
        let error = with_retries(&pause, || -> Result<u16> {
            attempts += 1;
            anyhow::bail!("El servidor limitó temporalmente las descargas (HTTP 429).")
        })
        .unwrap_err();
        assert!(error.to_string().contains("429"));
        assert_eq!(attempts, 1);
        assert!(pauses.borrow().is_empty());
    }

    #[test]
    fn cancelling_ends_the_wait_between_retries() {
        let operation = Operation::without_time_limit();
        operation
            .cancelled
            .store(true, std::sync::atomic::Ordering::Release);
        let mut attempts = 0;
        let error = with_retries(&|wait| operation.pause(wait), || -> Result<u16> {
            attempts += 1;
            Err(AccessDenied(403).into())
        })
        .unwrap_err();
        assert!(error.to_string().contains("cancelada"), "{error}");
        assert_eq!(attempts, 1);
    }

    #[test]
    fn download_speed_averages_the_recent_window() {
        let started = Instant::now();
        let mut meter = RateMeter::new();
        assert_eq!(meter.observe(started, 0), None);
        assert_eq!(
            meter.observe(started + Duration::from_millis(100), 50_000),
            None
        );
        let speed = meter
            .observe(started + Duration::from_millis(500), 1_000_000)
            .unwrap();
        assert!((speed - 2_000_000.0).abs() < 1.0, "{speed}");
        // Older samples leave the two-second window, so a stall lowers the speed.
        for second in 1..=4 {
            meter.observe(started + Duration::from_secs(second), 1_000_000);
        }
        let stalled = meter
            .observe(started + Duration::from_secs(5), 1_000_000)
            .unwrap();
        assert_eq!(stalled, 0.0);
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
