pub(crate) mod manifest;
mod network;
mod process;
mod provider;
mod sandbox;
mod storage;
mod tools;

use crate::{AppState, commands, library};
use anyhow::{Context, Result, ensure};
use network::{Network, Proxy};
use parking_lot::{Condvar, Mutex};
use process::{NO_TIMEOUT, Operation, Stall};
use serde::Serialize;
use std::{
    cell::Cell,
    ffi::OsString,
    fs::{self, File},
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::{Arc, atomic::Ordering},
    time::{Duration, Instant},
};
use storage::{Directory, ensure_space, file_size};
use tauri::{AppHandle, Manager, ipc::Channel};
use tools::{MIB, RateMeter, Tools, arguments, capture, fetch_chunked, prepare_yt_dlp};

pub(crate) const DATA_FOLDER: &str = "import-audio";
/// Space that the tools take in a job: yt-dlp and FFmpeg extracted, about
/// 250 MiB, and their packages when they are downloaded, about 137 MiB.
const TOOLS_SPACE: u64 = 420 * MIB;
/// The MP3 is encoded at 192 kb/s.
const MP3_BYTES_PER_SECOND: f64 = 24_000.0;

#[derive(Default)]
pub(crate) struct Imports {
    slot: Mutex<Slot>,
    idle: Condvar,
    recovery: Mutex<()>,
    manifest_update: Mutex<()>,
}

#[derive(Default)]
struct Slot {
    active: Option<Arc<Operation>>,
    closing: bool,
}

impl Imports {
    fn begin(&self) -> Result<Arc<Operation>> {
        let mut slot = self.slot.lock();
        ensure!(!slot.closing, "Sonidos se está cerrando.");
        ensure!(slot.active.is_none(), "Ya hay una importación en curso.");
        // Importing a long video takes long. It stops when cancelled or when
        // a step stops advancing, never after a fixed time.
        let operation = Arc::new(Operation::without_time_limit());
        slot.active = Some(operation.clone());
        Ok(operation)
    }

    fn cancel(&self) {
        if let Some(operation) = &self.slot.lock().active {
            operation.cancelled.store(true, Ordering::Release);
        }
    }

    pub(crate) fn shutdown(&self) {
        let mut slot = self.slot.lock();
        slot.closing = true;
        if let Some(operation) = &slot.active {
            operation.cancelled.store(true, Ordering::Release);
            let deadline = Instant::now() + Duration::from_secs(3);
            while slot.active.is_some() && !self.idle.wait_until(&mut slot, deadline).timed_out() {}
        }
    }
}

struct ReleaseSlot<'a>(&'a Imports);

impl Drop for ReleaseSlot<'_> {
    fn drop(&mut self) {
        self.0.slot.lock().active = None;
        self.0.idle.notify_all();
    }
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Stage {
    Validating,
    Preparing,
    Information,
    Connecting,
    Downloading,
    Converting,
    Checking,
    Saving,
}

impl Stage {
    fn failure(self) -> &'static str {
        match self {
            Self::Validating => "Falló la validación del enlace o del destino.",
            Self::Preparing => "Falló la preparación de las herramientas.",
            Self::Information => "Falló la consulta de información del enlace.",
            Self::Connecting => "No se pudo iniciar la descarga del audio.",
            Self::Downloading => "Falló la descarga del audio.",
            Self::Converting => "Falló la conversión a MP3.",
            Self::Checking => "Falló la validación del MP3.",
            Self::Saving => "Falló el guardado en la biblioteca.",
        }
    }
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Progress {
    stage: Stage,
    fraction: Option<f64>,
    /// Bytes received in a download stage.
    received: Option<u64>,
    /// Expected download size, when the server or YouTube informs it.
    total: Option<u64>,
    /// Recent average download speed in bytes per second.
    speed: Option<f64>,
}

impl Progress {
    fn stage(stage: Stage, fraction: Option<f64>) -> Self {
        Self {
            stage,
            fraction,
            received: None,
            total: None,
            speed: None,
        }
    }
}

/// Turns the byte counts of a download into throttled progress reports.
struct TransferReport<'a> {
    stage: Stage,
    total: Option<u64>,
    meter: RateMeter,
    last_report: Option<(Instant, Option<u64>)>,
    report: &'a dyn Fn(Progress),
}

impl<'a> TransferReport<'a> {
    const INTERVAL: Duration = Duration::from_millis(250);

    fn new(stage: Stage, total: Option<u64>, report: &'a dyn Fn(Progress)) -> Self {
        Self {
            stage,
            total: total.filter(|total| *total > 0),
            meter: RateMeter::new(),
            last_report: None,
            report,
        }
    }

    fn observe(&mut self, received: u64) {
        let now = Instant::now();
        let speed = self.meter.observe(now, received);
        let percent = self
            .total
            .map(|total| (received.saturating_mul(100) / total).min(100));
        // Report every percent and refresh the speed a few times per second.
        if self.last_report.is_some_and(|(at, previous)| {
            previous == percent && now.duration_since(at) < Self::INTERVAL
        }) {
            return;
        }
        self.last_report = Some((now, percent));
        (self.report)(Progress {
            stage: self.stage,
            fraction: self
                .total
                .map(|total| (received as f64 / total as f64).min(1.0)),
            received: Some(received),
            total: self.total,
            speed,
        });
    }
}

#[derive(Serialize)]
#[serde(
    tag = "status",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub(crate) enum Outcome {
    Completed {
        filename: String,
    },
    Cancelled,
    /// YouTube blocked the connection: the imports that wait should stop.
    Blocked {
        message: String,
    },
}

/// What the interface receives when an import ends.
fn finish(result: Result<Outcome>, cancelled: bool, stage: Stage) -> Result<Outcome, String> {
    match result {
        Ok(outcome) => Ok(outcome),
        Err(_) if cancelled => Ok(Outcome::Cancelled),
        Err(error) if error.is::<provider::Blocked>() => Ok(Outcome::Blocked {
            message: error.to_string(),
        }),
        Err(error) => Err(format!("{} {error}", stage.failure())),
    }
}

#[tauri::command]
pub(crate) async fn start_audio_import(
    app: AppHandle,
    url: String,
    root: String,
    category: String,
    progress: Channel<Progress>,
) -> std::result::Result<Outcome, String> {
    let operation = app
        .state::<AppState>()
        .imports
        .begin()
        .map_err(|error| error.to_string())?;
    if manifest::enabled() {
        let app = app.clone();
        tauri::async_runtime::spawn_blocking(move || {
            if let Err(error) = refresh_manifest(&app, false) {
                eprintln!("Actualización de herramientas: {error:#}");
            }
        });
    }
    let (updates, mut pending) = tauri::async_runtime::channel(16);
    tauri::async_runtime::spawn(async move {
        while let Some(update) = pending.recv().await {
            let _ = progress.send(update);
        }
    });
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let _lease = ReleaseSlot(&state.imports);
        let current_stage = Cell::new(Stage::Validating);
        let report = |progress: Progress| {
            current_stage.set(progress.stage);
            // UI updates are best-effort and never hold up the download worker.
            let _ = updates.try_send(progress);
        };
        let result = run(&app, &operation, &url, &root, &category, &report);
        finish(
            result,
            operation.cancelled.load(Ordering::Acquire),
            current_stage.get(),
        )
    })
    .await
    .map_err(|_| "La importación se interrumpió inesperadamente.".to_owned())?
}

#[tauri::command]
pub(crate) fn cancel_audio_import(state: tauri::State<'_, AppState>) {
    state.imports.cancel();
}

#[tauri::command]
pub(crate) async fn refresh_import_tools(app: AppHandle) -> std::result::Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        refresh_manifest(&app, true).map_err(|error| format!("{error:#}"))
    })
    .await
    .map_err(|_| "Se interrumpió la búsqueda de herramientas.".to_owned())?
}

fn refresh_manifest(app: &AppHandle, force: bool) -> Result<()> {
    ensure!(
        manifest::enabled(),
        "La actualización de herramientas aún no está activada."
    );
    let state = app.state::<AppState>();
    let _update = state.imports.manifest_update.lock();
    let now = chrono::Utc::now().timestamp();
    let (data, minimum) = {
        let mut store = state.settings.lock();
        if !force
            && store
                .data
                .tools_manifest_checked_at
                .is_some_and(|last| (0..86_400).contains(&now.saturating_sub(last)))
        {
            return Ok(());
        }
        store.data.tools_manifest_checked_at = Some(now);
        store.save()?;
        (
            store.data_dir().to_path_buf(),
            store
                .data
                .tools_manifest
                .as_ref()
                .map_or(0, |value| value.serial),
        )
    };
    let update = manifest::download(&data, minimum)?;
    let mut store = state.settings.lock();
    let previous = store.data.tools_manifest.replace(update);
    if let Err(error) = store.save() {
        store.data.tools_manifest = previous;
        return Err(error);
    }
    Ok(())
}

pub(crate) fn recover_on_startup(app: AppHandle) {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let _guard = state.imports.recovery.lock();
        {
            let slot = state.imports.slot.lock();
            if slot.closing || slot.active.is_some() {
                return;
            }
        }
        let (jobs, root) = {
            let settings = state.settings.lock();
            let Some(root) = settings.data.settings.root.as_deref() else {
                return;
            };
            (
                settings.data_dir().join(DATA_FOLDER).join("jobs"),
                PathBuf::from(root),
            )
        };
        if let Ok(directory) = Directory::open(&jobs) {
            cleanup_jobs(&directory.path, &root);
        }
    });
}

fn run(
    app: &AppHandle,
    operation: &Operation,
    url: &str,
    root: &str,
    category: &str,
    report: &dyn Fn(Progress),
) -> Result<Outcome> {
    report(Progress::stage(Stage::Validating, None));
    operation.check()?;
    let id = network::parse_youtube_id(url)?;
    let state = app.state::<AppState>();
    let manifest = if manifest::enabled() {
        state
            .settings
            .lock()
            .data
            .tools_manifest
            .as_ref()
            .and_then(|value| manifest::cached(value).ok())
    } else {
        None
    };
    let (data_dir, root) = {
        let store = state.settings.lock();
        let current = store
            .data
            .settings
            .root
            .as_deref()
            .context("Elegí una carpeta de biblioteca para importar.")?;
        ensure!(
            current == root,
            "La biblioteca cambió. Volvé a elegir el destino."
        );
        if !category.is_empty() {
            ensure!(
                state
                    .library
                    .snapshot()
                    .categories
                    .iter()
                    .any(|known| known.relative_path == category),
                "La carpeta elegida ya no es una categoría de la biblioteca."
            );
        }
        (store.data_dir().to_path_buf(), PathBuf::from(current))
    };
    let destination = Directory::destination(&root, category)?;
    let destination_id = destination.identity()?;
    let destination_path = destination.path.clone();
    drop(destination);

    report(Progress::stage(Stage::Preparing, None));
    let base = data_dir.join(DATA_FOLDER);
    let cache = base.join("tools");
    let jobs = base.join("jobs");
    let _data =
        Directory::open(&data_dir).context("El directorio local de Sonidos no está disponible")?;
    let _base = subdirectory(&base)?;
    let _cache = subdirectory(&cache)?;
    let _jobs = subdirectory(&jobs)?;
    {
        let _guard = state.imports.recovery.lock();
        cleanup_jobs(&jobs, &root);
    }
    ensure_space(&[(&jobs, TOOLS_SPACE)])?;
    let work = tempfile::Builder::new()
        .prefix("job-")
        .tempdir_in(&jobs)
        .context("No se pudo preparar el espacio temporal de importación")?;
    let working = work.path();
    let (yt_dlp, _executable) = prepare_yt_dlp(
        operation,
        &cache,
        working,
        manifest.as_ref(),
        &mut tool_progress(report),
    )?;
    report(Progress::stage(Stage::Information, None));
    let mut media = provider::youtube(&id, operation, working, &yt_dlp)?;
    report(Progress::stage(Stage::Connecting, None));
    // Before downloading, both disks need room for the whole import: the
    // tools, the download and the MP3 in the job, and the copy in the library.
    let mp3 = encoded_size(&media);
    ensure_space(&[
        (&jobs, TOOLS_SPACE + media.download_size() + mp3),
        (&destination_path, mp3 + 8 * MIB),
    ])?;
    // Start using the temporary media URL before preparing the conversion tools.
    download_media(
        &mut media,
        &|wait| operation.pause(wait),
        &unix_now,
        |media| download_audio(operation, working, media, report),
        || provider::youtube(&id, operation, working, &yt_dlp),
    )?;

    report(Progress::stage(Stage::Preparing, None));
    let tools = Tools::prepare(
        operation,
        &cache,
        working,
        manifest.as_ref(),
        &mut tool_progress(report),
    )?;
    report(Progress::stage(Stage::Converting, Some(0.0)));
    let encoded = convert(operation, working, &tools, &media, |fraction| {
        report(Progress::stage(Stage::Converting, Some(fraction)))
    })?;
    report(Progress::stage(Stage::Checking, None));
    verify(operation, working, &tools, &encoded, &media)?;

    report(Progress::stage(Stage::Saving, None));
    let destination = Directory::destination(&root, category)?;
    ensure!(
        destination.identity()? == destination_id,
        "La carpeta de destino cambió durante la importación."
    );
    let staged = storage::stage(
        operation,
        &destination,
        &encoded,
        mp3,
        working,
        &root,
        category,
    )?;
    let filename = {
        let settings = state.settings.lock();
        operation.check()?;
        ensure!(
            settings.data.settings.root.as_deref().map(Path::new) == Some(root.as_path()),
            "La biblioteca cambió durante la importación."
        );
        storage::publish(&destination, &media.title, staged)?
    };
    drop(destination);
    if let Err(error) = commands::rescan_library(app.clone(), state) {
        crate::emit_error(
            app,
            format!("El MP3 se guardó. No se pudo actualizar la biblioteca: {error}"),
        );
    }
    Ok(Outcome::Completed { filename })
}

/// Downloads the audio once YouTube makes it available. If the media server
/// keeps refusing the first range of the address, asks yt-dlp for a new
/// address once and downloads from it when it is available.
fn download_media(
    media: &mut provider::Media,
    pause: &dyn Fn(Duration) -> Result<()>,
    now: &dyn Fn() -> f64,
    mut download: impl FnMut(&provider::Media) -> Result<()>,
    refresh: impl FnOnce() -> Result<provider::Media>,
) -> Result<()> {
    wait_for_audio(media, pause, now)?;
    match download(media) {
        Err(error) if error.is::<tools::FirstRangeDenied>() => {
            eprintln!("Importación: {error} Se pide una dirección nueva a yt-dlp.");
            *media = refresh()?;
            wait_for_audio(media, pause, now)?;
            download(media)
        }
        other => other,
    }
}

/// YouTube serves the audio after the ads that would play first.
fn wait_for_audio(
    media: &provider::Media,
    pause: &dyn Fn(Duration) -> Result<()>,
    now: &dyn Fn() -> f64,
) -> Result<()> {
    let wait = media.wait_before_download(now());
    if !wait.is_zero() {
        eprintln!(
            "Importación: se espera {:.1} s al audio de YouTube.",
            wait.as_secs_f64()
        );
    }
    pause(wait)
}

fn download_audio(
    operation: &Operation,
    work: &Path,
    media: &provider::Media,
    report: &dyn Fn(Progress),
) -> Result<()> {
    let proxy = Proxy::start(Network::Download, operation.deadline)?;
    let content = work.join("source.media");
    let total = media.size.or_else(|| provider::declared_length(&media.url));
    let maximum = media.download_size();
    let mut transfer = TransferReport::new(Stage::Downloading, total, report);
    let downloaded = fetch_chunked(
        operation,
        &proxy,
        &media.url,
        &content,
        total,
        maximum,
        |received| {
            if received > 0 {
                transfer.observe(received);
            }
        },
    )?;
    ensure!(
        downloaded && file_size(&content, maximum)? > 0,
        "No se pudo descargar el audio. Revisá la conexión o probá más tarde."
    );
    Ok(())
}

/// Reports the progress of a verified tool download during preparation.
fn tool_progress(report: &dyn Fn(Progress)) -> impl FnMut(u64, Option<u64>) + '_ {
    let mut transfer = None;
    move |received, total| {
        transfer
            .get_or_insert_with(|| TransferReport::new(Stage::Preparing, total, report))
            .observe(received);
    }
}

fn subdirectory(path: &Path) -> Result<Directory> {
    match fs::create_dir(path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => {
            return Err(error).context("No se pudo preparar el directorio local de importación");
        }
    }
    Directory::open(path)
        .context("El directorio local de importación no es seguro o no está disponible")
}

fn cleanup_jobs(jobs: &Path, root: &Path) {
    let Ok(entries) = fs::read_dir(jobs) else {
        return;
    };
    for entry in entries.flatten() {
        if !entry.file_name().to_string_lossy().starts_with("job-") {
            continue;
        }
        let path = entry.path();
        if path.parent() != Some(jobs)
            || !fs::symlink_metadata(&path)
                .is_ok_and(|m| m.is_dir() && !library::is_reparse_point(&m))
        {
            continue;
        }
        if storage::recover_staging(&path, Some(root)) {
            let _ = fs::remove_dir_all(path);
        }
    }
}

pub(crate) fn recover_for_maintenance(data_dir: &Path) -> Result<()> {
    let jobs = data_dir.canonicalize()?.join(DATA_FOLDER).join("jobs");
    let jobs = match fs::symlink_metadata(&jobs) {
        Ok(metadata) if metadata.is_dir() && !library::is_reparse_point(&metadata) => jobs,
        Ok(_) => anyhow::bail!("El espacio temporal de importación contiene un enlace."),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    let jobs = Directory::open(&jobs)?;
    for entry in fs::read_dir(&jobs.path)? {
        let entry = entry?;
        let metadata = fs::symlink_metadata(entry.path())?;
        if entry.file_name().to_string_lossy().starts_with("job-")
            && metadata.is_dir()
            && !library::is_reparse_point(&metadata)
        {
            ensure!(
                storage::recover_staging(&entry.path(), None),
                "No se pudo limpiar un temporal de importación. Verificá que la carpeta donde lo guardaste siga disponible."
            );
        }
    }
    Ok(())
}

pub(crate) fn remove_obsolete_archives(cache: &Path) -> Result<()> {
    let cache = Directory::open(cache)?;
    for entry in fs::read_dir(&cache.path)? {
        let entry = entry?;
        let metadata = fs::symlink_metadata(entry.path())?;
        if metadata.is_file()
            && !library::is_reparse_point(&metadata)
            && entry
                .file_name()
                .to_str()
                .is_some_and(tools::obsolete_archive)
        {
            fs::remove_file(entry.path())
                .context("No se pudo quitar un paquete viejo de importación")?;
        }
    }
    Ok(())
}

fn unix_now() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |elapsed| elapsed.as_secs_f64())
}

/// Upper size of the MP3, with a margin over the duration that `verify` accepts.
/// It replaces a fixed limit: a source that lasts longer than YouTube informed
/// cannot fill the disk.
fn encoded_size(media: &provider::Media) -> u64 {
    ((media.duration + 10.0) * MP3_BYTES_PER_SECOND) as u64 + MIB
}

/// Runs FFmpeg with a progress report and stops it when its position stops
/// advancing. A longer audio takes longer, so there is no fixed time limit.
fn run_ffmpeg(
    operation: &Operation,
    ffmpeg: &Path,
    args: &[OsString],
    work: &Path,
    report: &str,
    stalled: &'static str,
    mut position: impl FnMut(u64) -> Result<()>,
) -> Result<bool> {
    let report = work.join(report);
    let stream = File::create_new(&report)?;
    let mut stall = Stall::new(Instant::now(), stalled);
    operation.run(ffmpeg, args, work, Some(&stream), NO_TIMEOUT, || {
        let micros = reported_position(&report)?.unwrap_or(0);
        stall.observe(micros, Instant::now())?;
        position(micros)
    })
}

/// The last position that FFmpeg wrote to its progress report, in
/// microseconds. Only the end is read, because the report grows with the audio.
fn reported_position(report: &Path) -> Result<Option<u64>> {
    const TAIL: u64 = 4096;
    let length = file_size(report, u64::MAX)?;
    let mut file = File::open(report)?;
    file.seek(SeekFrom::Start(length.saturating_sub(TAIL)))?;
    let mut tail = Vec::new();
    file.take(TAIL).read_to_end(&mut tail)?;
    let text = String::from_utf8_lossy(&tail);
    // FFmpeg may still be writing the last line.
    let complete = text.rsplit_once('\n').map_or("", |(lines, _)| lines);
    Ok(complete
        .lines()
        .rev()
        .find_map(|line| line.strip_prefix("out_time_us=")?.parse().ok()))
}

fn convert(
    operation: &Operation,
    work: &Path,
    tools: &Tools,
    media: &provider::Media,
    mut progress: impl FnMut(f64),
) -> Result<PathBuf> {
    let path = work.join("encoded.mp3");
    let args = arguments(&[
        "-nostdin",
        "-hide_banner",
        "-loglevel",
        "error",
        "-xerror",
        "-n",
        "-nostats",
        "-progress",
        "pipe:1",
        "-max_alloc",
        "67108864",
        "-filter_threads",
        "1",
        "-threads",
        "1",
        "-protocol_whitelist",
        "file",
        "-f",
        media.input_format,
        "-codec_whitelist",
        media.input_codecs,
        "-vn",
        "-sn",
        "-dn",
        "-i",
        "source.media",
        "-map",
        "0:a:0",
        "-map_metadata",
        "-1",
        "-map_chapters",
        "-1",
        "-ac",
        "2",
        "-ar",
        "44100",
        "-c:a",
        "libmp3lame",
        "-b:a",
        "192k",
        "-threads",
        "1",
        "-f",
        "mp3",
        "encoded.mp3",
    ]);
    let maximum = encoded_size(media);
    let mut previous = 0_u64;
    let ok = run_ffmpeg(
        operation,
        &tools.ffmpeg,
        &args,
        work,
        "conversion.txt",
        "La conversión dejó de avanzar durante 35 segundos. Podés volver a intentarlo.",
        |micros| {
            file_size(&path, maximum)?;
            let percent = (micros as f64 / (media.duration * 1_000_000.0) * 100.0).floor() as u64;
            if percent > previous && percent < 100 {
                previous = percent;
                progress(percent as f64 / 100.0);
            }
            Ok(())
        },
    )?;
    ensure!(
        ok && file_size(&path, maximum)? > 0,
        "No se pudo convertir el audio a MP3. El archivo puede estar dañado."
    );
    Ok(path)
}

fn verify(
    operation: &Operation,
    work: &Path,
    tools: &Tools,
    path: &Path,
    media: &provider::Media,
) -> Result<()> {
    let invalid = "El resultado no es un MP3 válido y reproducible.";
    let args = arguments(&[
        "-v",
        "error",
        "-protocol_whitelist",
        "file",
        "-f",
        "mp3",
        "-show_entries",
        "format=duration:stream=codec_type,codec_name",
        "-of",
        "json",
        "encoded.mp3",
    ]);
    // FFprobe reads the MP3 header, so its time does not grow with the duration.
    let json = capture(
        operation,
        &tools.ffprobe,
        &args,
        work,
        Duration::from_secs(15),
        64 * 1024,
        |_| anyhow::anyhow!(invalid),
    )?;
    let data: serde_json::Value =
        serde_json::from_slice(&json).map_err(|_| anyhow::anyhow!(invalid))?;
    let duration = data
        .pointer("/format/duration")
        .and_then(|value| value.as_str())
        .and_then(|value| value.parse::<f64>().ok());
    ensure!(
        duration.is_some_and(|d| d > 0.0 && (d - media.duration).abs() <= 6.0),
        "El MP3 resultante está incompleto o tiene una duración inesperada."
    );
    ensure!(
        data["streams"]
            .as_array()
            .is_some_and(|streams| streams.len() == 1
                && streams[0]["codec_type"] == "audio"
                && streams[0]["codec_name"] == "mp3"),
        "{invalid}"
    );
    ensure!(library::mp3_duration(path).is_ok(), "{invalid}");
    let args = arguments(&[
        "-nostdin",
        "-hide_banner",
        "-loglevel",
        "error",
        "-xerror",
        "-nostats",
        "-progress",
        "pipe:1",
        "-max_alloc",
        "67108864",
        "-threads",
        "1",
        "-protocol_whitelist",
        "file",
        "-f",
        "mp3",
        "-i",
        "encoded.mp3",
        "-map",
        "0:a:0",
        "-f",
        "null",
        "-",
    ]);
    ensure!(
        run_ffmpeg(
            operation,
            &tools.ffmpeg,
            &args,
            work,
            "validation.txt",
            "La validación del MP3 dejó de avanzar durante 35 segundos. Podés volver a intentarlo.",
            |_| Ok(())
        )?,
        "{invalid}"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn operation() -> Operation {
        Operation::without_time_limit()
    }

    #[test]
    fn an_import_has_no_total_time_limit() {
        let imports = Imports::default();
        let operation = imports.begin().unwrap();
        let _lease = ReleaseSlot(&imports);
        assert!(operation.deadline > Instant::now() + Duration::from_secs(365 * 24 * 60 * 60));
    }

    const NOW: f64 = 1_797_990_000.0;

    fn media(url: &str, available_at: Option<f64>) -> provider::Media {
        provider::Media {
            title: "Demo".into(),
            duration: 100.0,
            input_format: "mov",
            input_codecs: "aac",
            size: None,
            url: url.into(),
            available_at,
        }
    }

    /// Runs `download_media` with fake time: records each wait, and each
    /// address requested, and fails the pause number `cancel_at`.
    fn download_with(
        first: provider::Media,
        refused: &[&str],
        cancel_at: Option<usize>,
    ) -> (Result<()>, Vec<u64>, Vec<String>, usize) {
        let pauses = std::cell::RefCell::new(Vec::new());
        let pause = |wait: Duration| -> Result<()> {
            pauses.borrow_mut().push(wait.as_secs());
            ensure!(
                Some(pauses.borrow().len()) != cancel_at,
                "Importación cancelada."
            );
            Ok(())
        };
        let mut requested = Vec::new();
        let mut renewed = 0;
        let mut current = first;
        let result = download_media(
            &mut current,
            &pause,
            &|| NOW,
            |media| {
                requested.push(media.url.clone());
                if refused.contains(&media.url.as_str()) {
                    return Err(tools::FirstRangeDenied(403).into());
                }
                Ok(())
            },
            || {
                renewed += 1;
                Ok(media("segunda", Some(NOW + 5.0)))
            },
        );
        (result, pauses.into_inner(), requested, renewed)
    }

    #[test]
    fn waits_for_the_audio_before_the_first_request() {
        // Fifteen seconds of ads, plus a second of margin.
        let (result, pauses, requested, renewed) =
            download_with(media("primera", Some(NOW + 15.0)), &[], None);
        result.unwrap();
        assert_eq!(
            (pauses, requested, renewed),
            (vec![16], vec!["primera".into()], 0)
        );
        // Without available_at, or already available: no wait.
        for available_at in [None, Some(NOW - 30.0)] {
            let (result, pauses, ..) = download_with(media("primera", available_at), &[], None);
            result.unwrap();
            assert_eq!(pauses, [0]);
        }
    }

    #[test]
    fn asks_yt_dlp_for_one_new_address_when_the_first_range_stays_refused() {
        // The new address works after waiting for its own available_at.
        let (result, pauses, requested, renewed) =
            download_with(media("primera", Some(NOW + 15.0)), &["primera"], None);
        result.unwrap();
        assert_eq!(pauses, [16, 6]);
        assert_eq!(requested, ["primera", "segunda"]);
        assert_eq!(renewed, 1);

        // The new one is refused too: the error, without a third address.
        let (result, _, requested, renewed) =
            download_with(media("primera", None), &["primera", "segunda"], None);
        assert!(result.unwrap_err().is::<tools::FirstRangeDenied>());
        assert_eq!(requested, ["primera", "segunda"]);
        assert_eq!(renewed, 1);
    }

    #[test]
    fn other_download_errors_do_not_ask_for_a_new_address() {
        let pause = |_: Duration| Ok(());
        let mut renewed = 0;
        let mut current = media("primera", None);
        let error = download_media(
            &mut current,
            &pause,
            &|| NOW,
            |_| anyhow::bail!("El archivo ya no está disponible en el servidor (HTTP 404)."),
            || {
                renewed += 1;
                Ok(media("segunda", None))
            },
        )
        .unwrap_err();
        assert!(error.to_string().contains("404"));
        assert_eq!(renewed, 0);
    }

    #[test]
    fn a_blocked_connection_is_reported_without_asking_again() {
        let mut downloads = 0;
        let mut renewed = 0;
        let mut current = media("primera", None);
        let error = download_media(
            &mut current,
            &|_| Ok(()),
            &|| NOW,
            |_| {
                downloads += 1;
                Err(tools::FirstRangeDenied(403).into())
            },
            || {
                renewed += 1;
                Err(provider::Blocked.into())
            },
        )
        .unwrap_err();
        assert!(error.is::<provider::Blocked>());
        assert_eq!((downloads, renewed), (1, 1));
    }

    #[test]
    fn a_blocked_connection_ends_as_its_own_outcome_so_the_queue_stops() {
        let blocked = finish(Err(provider::Blocked.into()), false, Stage::Information).unwrap();
        assert_eq!(
            serde_json::to_value(blocked).unwrap(),
            serde_json::json!({
                "status": "blocked",
                "message": "YouTube bloqueó por un tiempo las descargas desde esta conexión. Probá de nuevo en unas horas."
            })
        );
        // Other errors keep the stage that failed.
        let failed = finish(
            Err(anyhow::anyhow!("Sin audio.")),
            false,
            Stage::Information,
        );
        assert_eq!(
            failed.err().unwrap(),
            "Falló la consulta de información del enlace. Sin audio."
        );
        let cancelled = finish(Err(provider::Blocked.into()), true, Stage::Connecting).unwrap();
        assert_eq!(
            serde_json::to_value(cancelled).unwrap(),
            serde_json::json!({ "status": "cancelled" })
        );
    }

    #[test]
    fn cancelling_ends_each_wait_for_the_audio() {
        // During the wait for the first address: nothing is requested.
        let (result, _, requested, renewed) =
            download_with(media("primera", Some(NOW + 15.0)), &["primera"], Some(1));
        assert!(result.unwrap_err().to_string().contains("cancelada"));
        assert!(requested.is_empty());
        assert_eq!(renewed, 0);
        // During the wait for the new address: it is never requested.
        let (result, _, requested, renewed) =
            download_with(media("primera", Some(NOW + 15.0)), &["primera"], Some(2));
        assert!(result.unwrap_err().to_string().contains("cancelada"));
        assert_eq!(requested, ["primera"]);
        assert_eq!(renewed, 1);
    }

    #[test]
    fn reads_the_last_position_of_a_long_progress_report() {
        let work = tempfile::tempdir().unwrap();
        let report = work.path().join("conversion.txt");
        fs::write(&report, "progress=continue\n").unwrap();
        assert_eq!(reported_position(&report).unwrap(), None);
        // FFmpeg writes a report every half second, so a slow conversion of a
        // long audio writes several megabytes.
        let mut text = String::new();
        for half_second in 0..3 * 60 * 60 * 2_u64 {
            let micros = half_second * 500_000;
            text.push_str(&format!(
                "bitrate= 192.0kbits/s\ntotal_size={}\nout_time_us={micros}\nout_time_ms={micros}\nout_time=00:00:00.000000\ndup_frames=0\ndrop_frames=0\nspeed=1x\nprogress=continue\n",
                micros / 1_000_000 * 24_000
            ));
        }
        assert!(text.len() as u64 > 2 * MIB);
        // FFmpeg may be writing the last line.
        text.push_str("out_time_us=1");
        fs::write(&report, text).unwrap();
        assert_eq!(
            reported_position(&report).unwrap(),
            Some((3 * 60 * 60 * 2 - 1) * 500_000)
        );
    }

    #[test]
    fn bounds_the_mp3_by_the_informed_duration() {
        let media = |duration: f64| provider::Media {
            title: "Demo".into(),
            duration,
            input_format: "mov",
            input_codecs: "aac",
            size: None,
            url: String::new(),
            available_at: None,
        };
        // 192 kb/s for three hours and ten seconds of margin, plus one MiB.
        assert_eq!(encoded_size(&media(3.0 * 60.0 * 60.0)), 259_440_000 + MIB);
        assert!(encoded_size(&media(14.0)) < 2 * MIB);
    }

    #[test]
    fn only_one_import_runs_and_shutdown_cancels_it() {
        let imports = Imports::default();
        let first = imports.begin().unwrap();
        let lease = ReleaseSlot(&imports);
        assert!(imports.begin().is_err());
        imports.cancel();
        assert!(first.check().is_err());
        drop(lease);
        let second = imports.begin().unwrap();
        let lease = ReleaseSlot(&imports);
        assert!(second.check().is_ok());
        std::thread::scope(|scope| {
            scope.spawn(|| imports.shutdown());
            let start = Instant::now();
            while second.check().is_ok() && start.elapsed() < Duration::from_secs(1) {
                std::thread::yield_now();
            }
            assert!(second.check().is_err());
            drop(lease);
        });
        assert!(imports.begin().is_err());
    }

    struct TestIsolation(bool);

    impl TestIsolation {
        fn from_environment() -> Self {
            let enabled = std::env::var_os("SONIDOS_IMPORT_TEST_ISOLATION").is_some();
            let previous = sandbox::ENABLE_FOR_TEST.swap(enabled, Ordering::Relaxed);
            Self(previous)
        }
    }

    impl Drop for TestIsolation {
        fn drop(&mut self) {
            sandbox::ENABLE_FOR_TEST.store(self.0, Ordering::Relaxed);
        }
    }

    #[test]
    #[ignore = "requires explicitly downloaded, pinned tools in SONIDOS_IMPORT_TEST_TOOLS"]
    fn converts_and_registers_synthetic_audio_with_real_tools() {
        let _isolation = TestIsolation::from_environment();
        let operation = operation();
        let cache = PathBuf::from(std::env::var_os("SONIDOS_IMPORT_TEST_TOOLS").unwrap())
            .canonicalize()
            .unwrap();
        let job = tempfile::tempdir().unwrap();
        let work = job.path().canonicalize().unwrap();
        let tools = Tools::prepare(&operation, &cache, &work, None, &mut |_, _| {}).unwrap();
        let generate = arguments(&[
            "-nostdin",
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:duration=1",
            "-c:a",
            "aac",
            "-f",
            "mp4",
            "source.media",
        ]);
        assert!(
            operation
                .run(
                    &tools.ffmpeg,
                    &generate,
                    &work,
                    None,
                    Duration::from_secs(10),
                    || Ok(())
                )
                .unwrap()
        );
        let mut media = provider::Media {
            title: "Tono de prueba".into(),
            duration: 1.0,
            input_format: "mov",
            input_codecs: "aac",
            size: None,
            url: String::new(),
            available_at: None,
        };
        let encoded = convert(&operation, &work, &tools, &media, |_| {}).unwrap();
        verify(&operation, &work, &tools, &encoded, &media).unwrap();
        media.duration = 8.0;
        assert!(verify(&operation, &work, &tools, &encoded, &media).is_err());
        media.duration = 1.0;
        let webm = arguments(&[
            "-nostdin",
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:duration=1",
            "-c:a",
            "libopus",
            "-f",
            "webm",
            "source.media",
        ]);
        assert!(
            operation
                .run(
                    &tools.ffmpeg,
                    &webm,
                    &work,
                    None,
                    Duration::from_secs(10),
                    || Ok(())
                )
                .unwrap()
        );

        let library_dir = tempfile::tempdir().unwrap();
        let root = library_dir.path().canonicalize().unwrap();
        fs::create_dir(root.join("Categoría")).unwrap();
        let category = "Categoría";
        let destination = Directory::destination(&root, category).unwrap();
        let staged = storage::stage(
            &operation,
            &destination,
            &encoded,
            encoded_size(&media),
            &work,
            &root,
            category,
        )
        .unwrap();
        let name = storage::publish(&destination, &media.title, staged).unwrap();
        assert!(destination.path.join(&name).is_file());
        let settings_dir = tempfile::tempdir().unwrap();
        let mut settings = crate::settings::SettingsStore::load(settings_dir.path()).unwrap();
        settings.data.settings.root = Some(root.to_string_lossy().into_owned());
        let catalog = library::LibraryManager::default()
            .scan(&mut settings)
            .unwrap();
        assert_eq!(catalog.sounds.len(), 1);
        assert_eq!(catalog.sounds[0].name, "Tono de prueba");
        assert_eq!(catalog.sounds[0].category_path, category);

        fs::remove_file(&encoded).unwrap();
        fs::remove_file(work.join("conversion.txt")).unwrap();
        fs::remove_file(work.join("validation.txt")).unwrap();
        let webm = provider::Media {
            input_format: "matroska",
            input_codecs: "opus",
            ..media
        };
        let encoded = convert(&operation, &work, &tools, &webm, |_| {}).unwrap();
        verify(&operation, &work, &tools, &encoded, &webm).unwrap();
        fs::write(&encoded, b"damaged MP3").unwrap();
        assert!(verify(&operation, &work, &tools, &encoded, &webm).is_err());
        drop(tools);
        job.close().unwrap();
        assert!(!work.exists());
    }

    #[test]
    #[ignore = "requires explicitly downloaded, pinned tools in SONIDOS_IMPORT_TEST_TOOLS"]
    fn converts_audio_longer_than_two_hours_with_real_tools() {
        let _isolation = TestIsolation::from_environment();
        let operation = operation();
        let cache = PathBuf::from(std::env::var_os("SONIDOS_IMPORT_TEST_TOOLS").unwrap())
            .canonicalize()
            .unwrap();
        let job = tempfile::tempdir().unwrap();
        let work = job.path().canonicalize().unwrap();
        let tools = Tools::prepare(&operation, &cache, &work, None, &mut |_, _| {}).unwrap();
        let seconds = 2 * 60 * 60 + 60;
        let sine = format!("sine=frequency=440:duration={seconds}");
        let generate = arguments(&[
            "-nostdin",
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            &sine,
            "-c:a",
            "aac",
            "-b:a",
            "32k",
            "-f",
            "mp4",
            "source.media",
        ]);
        assert!(
            operation
                .run(
                    &tools.ffmpeg,
                    &generate,
                    &work,
                    None,
                    Duration::from_secs(600),
                    || Ok(())
                )
                .unwrap()
        );
        let media = provider::Media {
            title: "Tono largo".into(),
            duration: seconds as f64,
            input_format: "mov",
            input_codecs: "aac",
            size: None,
            url: String::new(),
            available_at: None,
        };
        let started = Instant::now();
        let mut fractions = Vec::new();
        let encoded = convert(&operation, &work, &tools, &media, |fraction| {
            fractions.push(fraction)
        })
        .unwrap();
        eprintln!("Conversión de {seconds} s en {:?}", started.elapsed());
        let started = Instant::now();
        verify(&operation, &work, &tools, &encoded, &media).unwrap();
        eprintln!("Validación en {:?}", started.elapsed());
        assert!(fractions.len() > 50, "{fractions:?}");
        assert!(fractions.windows(2).all(|pair| pair[0] < pair[1]));
        let listed = library::mp3_duration(&encoded).unwrap();
        assert!(listed.abs_diff(seconds * 1000) < 1000, "{listed} ms");
    }

    #[test]
    #[ignore = "uses the public YouTube link set in SONIDOS_IMPORT_TEST_URL and the tools in SONIDOS_IMPORT_TEST_TOOLS"]
    fn cancels_the_download_and_the_conversion_of_a_long_video() {
        let _isolation = TestIsolation::from_environment();
        let url = std::env::var("SONIDOS_IMPORT_TEST_URL").unwrap();
        let cache = PathBuf::from(std::env::var_os("SONIDOS_IMPORT_TEST_TOOLS").unwrap())
            .canonicalize()
            .unwrap();
        let job = tempfile::tempdir().unwrap();
        let work = job.path().canonicalize().unwrap();
        let cancel_after =
            |operation: &Operation, delay: Duration, step: &dyn Fn() -> Result<()>| {
                std::thread::scope(|scope| {
                    scope.spawn(|| {
                        std::thread::sleep(delay);
                        operation.cancelled.store(true, Ordering::Release);
                    });
                    let error = step().unwrap_err();
                    let cancelled = Instant::now();
                    assert!(error.to_string().contains("cancelada"), "{error}");
                    cancelled
                })
            };
        let operation = operation();
        let (yt_dlp, _executable) =
            prepare_yt_dlp(&operation, &cache, &work, None, &mut |_, _| {}).unwrap();
        let tools = Tools::prepare(&operation, &cache, &work, None, &mut |_, _| {}).unwrap();
        let id = network::parse_youtube_id(&url).unwrap();
        let media = provider::youtube(&id, &operation, &work, &yt_dlp).unwrap();
        let started = Instant::now();
        let ended = cancel_after(&operation, Duration::from_secs(2), &|| {
            download_audio(&operation, &work, &media, &|_| {})
        });
        let received = fs::metadata(work.join("source.media")).map_or(0, |m| m.len());
        eprintln!(
            "Descarga cancelada con {received} de {} bytes, {:?} después de pedirlo",
            media.download_size(),
            ended - started - Duration::from_secs(2)
        );
        assert!(received < media.download_size());
        assert!(ended - started < Duration::from_secs(4));

        // A complete source of the same length, to cancel its conversion.
        let operation = Operation::without_time_limit();
        let seconds = media.duration.round();
        let sine = format!("sine=frequency=440:duration={seconds}");
        let generate = arguments(&[
            "-nostdin",
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            &sine,
            "-c:a",
            "aac",
            "-b:a",
            "32k",
            "-f",
            "mp4",
            "source.media",
        ]);
        assert!(
            operation
                .run(&tools.ffmpeg, &generate, &work, None, NO_TIMEOUT, || Ok(()))
                .unwrap()
        );
        let source = provider::Media {
            input_format: "mov",
            input_codecs: "aac",
            ..media
        };
        let started = Instant::now();
        let ended = cancel_after(&operation, Duration::from_secs(2), &|| {
            convert(&operation, &work, &tools, &source, |_| {}).map(drop)
        });
        eprintln!(
            "Conversión cancelada {:?} después de pedirlo",
            ended - started - Duration::from_secs(2)
        );
        assert!(ended - started < Duration::from_secs(4));
        // The tools ended, so nothing keeps the job's files open.
        drop(tools);
        drop(_executable);
        job.close().unwrap();
    }

    #[test]
    #[ignore = "downloads the pinned releases from GitHub, requires network access"]
    fn provisions_verified_tools_from_github() {
        let _isolation = TestIsolation::from_environment();
        let operation = operation();
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let cache = base.join("cache");
        let work = base.join("job");
        fs::create_dir(&cache).unwrap();
        fs::create_dir(&work).unwrap();
        let (yt_dlp, _executable) =
            prepare_yt_dlp(&operation, &cache, &work, None, &mut |_, _| {}).unwrap();
        let _tools = Tools::prepare(&operation, &cache, &work, None, &mut |_, _| {}).unwrap();
        let args = arguments(&["--version"]);
        let version = capture(
            &operation,
            &yt_dlp,
            &args,
            &work,
            Duration::from_secs(10),
            1024,
            |_| anyhow::anyhow!("yt-dlp version check failed"),
        )
        .unwrap();
        assert_eq!(std::str::from_utf8(&version).unwrap().trim(), "2026.12.12");
    }

    #[test]
    #[ignore = "uses the public YouTube link set in SONIDOS_IMPORT_TEST_URL"]
    fn resolves_public_link_metadata() {
        let _isolation = TestIsolation::from_environment();
        let operation = operation();
        let url = std::env::var("SONIDOS_IMPORT_TEST_URL").unwrap();
        let cache = PathBuf::from(std::env::var_os("SONIDOS_IMPORT_TEST_TOOLS").unwrap())
            .canonicalize()
            .unwrap();
        let job = tempfile::tempdir().unwrap();
        let work = job.path().canonicalize().unwrap();
        let (yt_dlp, _executable) =
            prepare_yt_dlp(&operation, &cache, &work, None, &mut |_, _| {}).unwrap();
        let id = network::parse_youtube_id(&url).unwrap();
        let media = provider::youtube(&id, &operation, &work, &yt_dlp).unwrap();
        assert!(media.duration > 0.0);
        if std::env::var_os("SONIDOS_IMPORT_TEST_YOUTUBE_DOWNLOAD").is_some() {
            let started = Instant::now();
            download_audio(&operation, &work, &media, &|_| {}).unwrap();
            eprintln!(
                "{:.0} s de audio, {} bytes descargados en {:?}",
                media.duration,
                media.download_size(),
                started.elapsed()
            );
            let tools = Tools::prepare(&operation, &cache, &work, None, &mut |_, _| {}).unwrap();
            let started = Instant::now();
            let encoded = convert(&operation, &work, &tools, &media, |_| {}).unwrap();
            eprintln!("Conversión en {:?}", started.elapsed());
            let started = Instant::now();
            verify(&operation, &work, &tools, &encoded, &media).unwrap();
            eprintln!("Validación en {:?}", started.elapsed());
            let listed = library::mp3_duration(&encoded).unwrap();
            assert!((listed as f64 / 1000.0 - media.duration).abs() <= 6.0);
            // Saves the MP3 like an import, in a folder of a test library.
            if let Some(folder) = std::env::var_os("SONIDOS_IMPORT_TEST_LIBRARY") {
                let root = PathBuf::from(folder).canonicalize().unwrap();
                let destination = Directory::destination(&root, "").unwrap();
                let staged = storage::stage(
                    &operation,
                    &destination,
                    &encoded,
                    encoded_size(&media),
                    &work,
                    &root,
                    "",
                )
                .unwrap();
                let name = storage::publish(&destination, &media.title, staged).unwrap();
                eprintln!("Guardado como «{name}», {listed} ms");
            }
        }
        if std::env::var_os("SONIDOS_IMPORT_TEST_CDN_HEAD").is_some() {
            let proxy = Proxy::start(Network::Download, operation.deadline).unwrap();
            let curl = process::system_tool("curl.exe").unwrap();
            let args = arguments(&[
                "-q",
                "--silent",
                "--head",
                "--globoff",
                "--location",
                "--max-redirs",
                "3",
                "--proto",
                "=https",
                "--proto-redir",
                "=https",
                "--connect-timeout",
                "10",
                "--noproxy",
                "",
                "--proxy",
                &proxy.url,
                "--output",
                "NUL",
                "--write-out",
                "HTTP %{http_code}, primera respuesta %{time_starttransfer}s",
                "--",
                &media.url,
            ]);
            let result = capture(
                &operation,
                &curl,
                &args,
                &work,
                Duration::from_secs(30),
                1024,
                |_| anyhow::anyhow!("El CDN no respondió a la solicitud de cabeceras."),
            )
            .unwrap();
            let headers = String::from_utf8(result).unwrap();
            assert!(
                headers.starts_with("HTTP 200,") || headers.starts_with("HTTP 206,"),
                "{headers}"
            );
            eprintln!(
                "{headers}, duración {:.1}s, tamaño {:?}",
                media.duration, media.size
            );
        }
    }
}
