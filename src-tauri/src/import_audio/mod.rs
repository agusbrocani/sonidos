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
use process::Operation;
use serde::Serialize;
use std::{
    cell::Cell,
    fs::{self, File},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use storage::{Directory, ensure_space, file_size, read_limited};
use tauri::{AppHandle, Manager, ipc::Channel};
use tools::{
    MAX_DURATION, MAX_INPUT, MAX_OUTPUT, MEDIA_DOWNLOAD_TIMEOUT, MIB, RateMeter,
    TOOL_DOWNLOAD_TIMEOUT, Tools, arguments, capture, fetch_chunked, prepare_yt_dlp,
};

/// Eight minutes for the audio, plus the two tool packages of the first use.
const JOB_TIMEOUT: Duration = Duration::from_secs(8 * 60 + 2 * TOOL_DOWNLOAD_TIMEOUT.as_secs());
pub(crate) const DATA_FOLDER: &str = "import-audio";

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
        let operation = Arc::new(Operation {
            cancelled: AtomicBool::new(false),
            deadline: Instant::now() + JOB_TIMEOUT,
        });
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
    Completed { filename: String },
    Cancelled,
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
        match run(&app, &operation, &url, &root, &category, &report) {
            Ok(outcome) => Ok(outcome),
            Err(_) if operation.cancelled.load(Ordering::Acquire) => Ok(Outcome::Cancelled),
            Err(error) => Err(format!("{} {error}", current_stage.get().failure())),
        }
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
    ensure_space(&destination.path, MAX_OUTPUT + 8 * MIB)?;
    let destination_id = destination.identity()?;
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
    ensure_space(&jobs, 600 * MIB)?;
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
    let media = provider::youtube(&id, operation, working, &yt_dlp)?;
    // Start using the temporary media URL before preparing the conversion tools.
    download_audio(operation, working, &media, report)?;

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
        MAX_OUTPUT,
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
        commands::emit_error(
            app,
            format!("El MP3 se guardó. No se pudo actualizar la biblioteca: {error}"),
        );
    }
    Ok(Outcome::Completed { filename })
}

fn download_audio(
    operation: &Operation,
    work: &Path,
    media: &provider::Media,
    report: &dyn Fn(Progress),
) -> Result<()> {
    report(Progress::stage(Stage::Connecting, None));
    let proxy = Proxy::start(Network::Download, operation.deadline)?;
    let content = work.join("source.media");
    let deadline = operation
        .deadline
        .min(Instant::now() + MEDIA_DOWNLOAD_TIMEOUT);
    let total = media.size.or_else(|| provider::declared_length(&media.url));
    let mut transfer = TransferReport::new(Stage::Downloading, total, report);
    let downloaded = fetch_chunked(
        operation,
        &proxy,
        &media.url,
        &content,
        total,
        MAX_INPUT,
        deadline,
        |received| {
            if received > 0 {
                transfer.observe(received);
            }
        },
    )?;
    ensure!(
        downloaded && file_size(&content, MAX_INPUT)? > 0,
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
        "-t",
        "1801",
        "-f",
        "mp3",
        "encoded.mp3",
    ]);
    let stats = work.join("conversion.txt");
    let stream = File::create_new(&stats)?;
    let mut previous = 0_u64;
    let ok = operation.run(
        &tools.ffmpeg,
        &args,
        work,
        Some(&stream),
        Duration::from_secs(90),
        || {
            file_size(&path, MAX_OUTPUT)?;
            let metadata = read_limited(&stats, MIB)?;
            if let Some(micros) = String::from_utf8_lossy(&metadata)
                .lines()
                .rev()
                .find_map(|line| line.strip_prefix("out_time_us=")?.parse::<u64>().ok())
            {
                let percent =
                    (micros as f64 / (media.duration * 1_000_000.0) * 100.0).floor() as u64;
                if percent > previous && percent < 100 {
                    previous = percent;
                    progress(percent as f64 / 100.0);
                }
            }
            Ok(())
        },
    )?;
    ensure!(
        ok && file_size(&path, MAX_OUTPUT)? > 0,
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
    let json = capture(
        operation,
        &tools.ffprobe,
        &args,
        work,
        Duration::from_secs(15),
        64 * 1024,
        invalid,
    )?;
    let data: serde_json::Value =
        serde_json::from_slice(&json).map_err(|_| anyhow::anyhow!(invalid))?;
    let duration = data
        .pointer("/format/duration")
        .and_then(|value| value.as_str())
        .and_then(|value| value.parse::<f64>().ok());
    ensure!(
        duration.is_some_and(|d| d > 0.0
            && d <= MAX_DURATION + 0.25
            && (d - media.duration).abs() <= 6.0),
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
        operation.run(
            &tools.ffmpeg,
            &args,
            work,
            None,
            Duration::from_secs(60),
            || Ok(())
        )?,
        "{invalid}"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn operation() -> Operation {
        Operation {
            cancelled: AtomicBool::new(false),
            deadline: Instant::now() + JOB_TIMEOUT,
        }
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
            MAX_OUTPUT,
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
            "yt-dlp version check failed",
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
            download_audio(&operation, &work, &media, &|_| {}).unwrap();
            let tools = Tools::prepare(&operation, &cache, &work, None, &mut |_, _| {}).unwrap();
            let encoded = convert(&operation, &work, &tools, &media, |_| {}).unwrap();
            verify(&operation, &work, &tools, &encoded, &media).unwrap();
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
                "El CDN no respondió a la solicitud de cabeceras.",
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
