mod network;
mod process;
mod provider;
mod spotify;
mod storage;
mod tools;

use crate::{AppState, library, models::LibrarySnapshot};
use anyhow::{Context, Result, ensure};
use network::{Proxy, Source};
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
use tauri::{AppHandle, Emitter, Manager, ipc::Channel};
use tools::{
    MAX_DURATION, MAX_INPUT, MAX_OUTPUT, MEDIA_DOWNLOAD_TIMEOUT, MIB, Tools, arguments, capture,
    fetch, prepare_yt_dlp,
};

const JOB_TIMEOUT: Duration = Duration::from_secs(8 * 60);
pub(crate) const DATA_FOLDER: &str = "import-audio";

#[derive(Default)]
pub(crate) struct Imports {
    slot: Mutex<Slot>,
    idle: Condvar,
    recovery: Mutex<()>,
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
    Downloading,
    Converting,
    Checking,
    Saving,
    Playing,
}

impl Stage {
    fn failure(self) -> &'static str {
        match self {
            Self::Validating => "Falló la validación del enlace o del destino.",
            Self::Preparing => "Falló la preparación de las herramientas.",
            Self::Information => "Falló la consulta de información del enlace.",
            Self::Downloading => "Falló la descarga del audio.",
            Self::Converting => "Falló la conversión a MP3.",
            Self::Checking => "Falló la validación del MP3.",
            Self::Saving => "Falló el guardado en la biblioteca.",
            Self::Playing => "Falló la reproducción del MP3.",
        }
    }
}

#[derive(Clone, Copy, Serialize)]
pub(crate) struct Progress {
    stage: Stage,
    fraction: Option<f64>,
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
        playback_error: Option<String>,
    },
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
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let _lease = ReleaseSlot(&state.imports);
        let current_stage = Cell::new(Stage::Validating);
        let report = |stage, fraction| {
            current_stage.set(stage);
            let _ = progress.send(Progress { stage, fraction });
        };
        match run(&app, &state, &operation, &url, &root, &category, report) {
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
    state: &AppState,
    operation: &Operation,
    url: &str,
    root: &str,
    category: &str,
    report: impl Fn(Stage, Option<f64>),
) -> Result<Outcome> {
    report(Stage::Validating, None);
    operation.check()?;
    let source = Source::parse(url)?;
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

    report(Stage::Preparing, None);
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
    let media = match source {
        Source::Youtube(id) => {
            let (yt_dlp, _executable) = prepare_yt_dlp(operation, &cache, working)?;
            report(Stage::Information, None);
            provider::youtube(&id, operation, working, &yt_dlp)?
        }
        Source::Spotify(id) => {
            report(Stage::Information, None);
            spotify::resolve(&id, operation, working)?
        }
    };
    report(Stage::Preparing, None);
    let tools = Tools::prepare(operation, &cache, working)?;
    report(Stage::Downloading, media.size.map(|_| 0.0));
    download_audio(operation, working, &media, |fraction| {
        report(Stage::Downloading, Some(fraction))
    })?;

    report(Stage::Converting, Some(0.0));
    let encoded = convert(operation, working, &tools, &media, |fraction| {
        report(Stage::Converting, Some(fraction))
    })?;
    report(Stage::Checking, None);
    verify(operation, working, &tools, &encoded, &media)?;

    report(Stage::Saving, None);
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
    report(Stage::Playing, None);
    let playback_error = play_imported(app, state, &root, category, &filename).err();
    Ok(Outcome::Completed {
        filename,
        playback_error,
    })
}

fn download_audio(
    operation: &Operation,
    work: &Path,
    media: &provider::Media,
    mut progress: impl FnMut(f64),
) -> Result<()> {
    let proxy = Proxy::start(media.network.clone(), operation.deadline)?;
    let content = work.join("source.media");
    let mut previous = 0_u64;
    let downloaded = fetch(
        operation,
        &proxy,
        &media.url,
        &content,
        MAX_INPUT,
        MEDIA_DOWNLOAD_TIMEOUT,
        |received| {
            if let Some(total) = media.size {
                let percent = received.saturating_mul(100) / total;
                if percent > previous && percent < 100 {
                    previous = percent;
                    progress(percent as f64 / 100.0);
                }
            }
        },
    )?;
    let length = file_size(&content, MAX_INPUT)?;
    ensure!(
        downloaded && length > 0,
        "No se pudo descargar el audio. Revisá la conexión o probá más tarde."
    );
    ensure!(
        !matches!(media.network, network::Network::AudiusDownload(_)) || media.size == Some(length),
        "El archivo descargado de Audius tiene un tamaño distinto del anunciado."
    );
    Ok(())
}

fn play_imported(
    app: &AppHandle,
    state: &AppState,
    root: &Path,
    category: &str,
    filename: &str,
) -> std::result::Result<(), String> {
    let snapshot = {
        let mut settings = state.settings.lock();
        if settings.data.settings.root.as_deref().map(Path::new) != Some(root) {
            return Err("La biblioteca cambió antes de reproducir el MP3.".into());
        }
        state
            .library
            .scan(&mut settings)
            .map_err(|error| error.to_string())?
    };
    let _ = app.emit("library-changed", &snapshot);
    let sound_id = imported_sound_id(&snapshot, category, filename)
        .ok_or_else(|| "La biblioteca no encontró el MP3 guardado.".to_owned())?;
    crate::commands::play_sound(app.clone(), app.state(), sound_id.to_owned(), None)?;
    Ok(())
}

fn imported_sound_id<'a>(
    snapshot: &'a LibrarySnapshot,
    category: &str,
    filename: &str,
) -> Option<&'a str> {
    let relative_path = Path::new(category).join(filename);
    snapshot
        .sounds
        .iter()
        .find(|sound| Path::new(&sound.relative_path) == relative_path)
        .map(|sound| sound.id.as_str())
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
        if storage::recover_staging(&path, root) {
            let _ = fs::remove_dir_all(path);
        }
    }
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
        "-i",
        "source.media",
        "-map",
        "0:a:0",
        "-vn",
        "-sn",
        "-dn",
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
    let tolerance = if matches!(media.network, network::Network::AudiusDownload(_)) {
        2.5
    } else {
        6.0
    };
    ensure!(
        duration.is_some_and(|d| d > 0.0
            && d <= MAX_DURATION + 0.25
            && (d - media.duration).abs() <= tolerance),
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
    use network::Network;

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

    #[test]
    fn autoplay_targets_the_new_file_in_its_destination() {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path().join("library");
        fs::create_dir_all(root.join("Categoría")).unwrap();
        library::write_test_mp3(&root.join("Pista (2).mp3"));
        library::write_test_mp3(&root.join("Categoría").join("Pista.mp3"));
        library::write_test_mp3(&root.join("Categoría").join("Pista (2).mp3"));
        let mut settings =
            crate::settings::SettingsStore::load(&scratch.path().join("settings")).unwrap();
        settings.data.settings.root = Some(root.to_string_lossy().into_owned());
        let library = library::LibraryManager::default();
        let snapshot = library.scan(&mut settings).unwrap();
        let imported = imported_sound_id(&snapshot, "Categoría", "Pista (2).mp3").unwrap();
        assert_eq!(
            library
                .sound_path(imported)
                .unwrap()
                .canonicalize()
                .unwrap(),
            root.join("Categoría")
                .join("Pista (2).mp3")
                .canonicalize()
                .unwrap()
        );
        assert!(imported_sound_id(&snapshot, "Inexistente", "Pista (2).mp3").is_none());
    }

    #[test]
    #[ignore = "requires explicitly downloaded, pinned tools in SONIDOS_IMPORT_TEST_TOOLS"]
    fn converts_and_registers_synthetic_audio_with_real_tools() {
        let operation = operation();
        let cache = PathBuf::from(std::env::var_os("SONIDOS_IMPORT_TEST_TOOLS").unwrap())
            .canonicalize()
            .unwrap();
        let job = tempfile::tempdir().unwrap();
        let work = job.path().canonicalize().unwrap();
        let tools = Tools::prepare(&operation, &cache, &work).unwrap();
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
        let media = provider::Media {
            title: "Tono de prueba".into(),
            duration: 1.0,
            input_format: "mov",
            input_codecs: "aac",
            size: None,
            url: String::new(),
            network: Network::Download,
        };
        let encoded = convert(&operation, &work, &tools, &media, |_| {}).unwrap();
        verify(&operation, &work, &tools, &encoded, &media).unwrap();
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
        let operation = operation();
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let cache = base.join("cache");
        let work = base.join("job");
        fs::create_dir(&cache).unwrap();
        fs::create_dir(&work).unwrap();
        let (yt_dlp, _executable) = prepare_yt_dlp(&operation, &cache, &work).unwrap();
        let _tools = Tools::prepare(&operation, &cache, &work).unwrap();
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
    #[ignore = "downloads the artist-enabled Audius recording identified by SONIDOS_IMPORT_TEST_SPOTIFY_URL"]
    fn imports_a_public_spotify_track_from_audius() {
        let operation = operation();
        let url = std::env::var("SONIDOS_IMPORT_TEST_SPOTIFY_URL").unwrap();
        let cache = PathBuf::from(std::env::var_os("SONIDOS_IMPORT_TEST_TOOLS").unwrap())
            .canonicalize()
            .unwrap();
        let scratch = tempfile::tempdir().unwrap();
        let work = scratch.path().join("work");
        let root = scratch.path().join("library");
        let category = "Importados";
        fs::create_dir(&work).unwrap();
        fs::create_dir_all(root.join(category)).unwrap();
        let root = root.canonicalize().unwrap();
        let work = work.canonicalize().unwrap();
        let Source::Spotify(id) = Source::parse(&url).unwrap() else {
            panic!("expected a Spotify URL")
        };
        let media = spotify::resolve(&id, &operation, &work).unwrap();
        assert!(matches!(media.network, Network::AudiusDownload(_)));
        download_audio(&operation, &work, &media, |_| {}).unwrap();
        let tools = Tools::prepare(&operation, &cache, &work).unwrap();
        let encoded = convert(&operation, &work, &tools, &media, |_| {}).unwrap();
        verify(&operation, &work, &tools, &encoded, &media).unwrap();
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
        let filename = storage::publish(&destination, &media.title, staged).unwrap();
        let mut settings =
            crate::settings::SettingsStore::load(&scratch.path().join("settings")).unwrap();
        settings.data.settings.root = Some(root.to_string_lossy().into_owned());
        let library = library::LibraryManager::default();
        let snapshot = library.scan(&mut settings).unwrap();
        let imported = imported_sound_id(&snapshot, category, &filename).unwrap();
        let path = library.sound_path(imported).unwrap();
        assert_eq!(path, root.join(category).join(filename));
        let duration = library::mp3_duration(&path).unwrap();
        assert!(duration > 0);
        if std::env::var_os("SONIDOS_IMPORT_TEST_PLAYBACK").is_some() {
            use crate::{
                audio::AudioEngine,
                models::{AudioSettings, OutputMode, PlaybackStatus},
            };
            let audio_settings = AudioSettings {
                output_mode: OutputMode::SoloYo,
                local_volume: 0.0,
                ..AudioSettings::default()
            };
            let audio = AudioEngine::new(&audio_settings);
            let playback = audio
                .play(
                    imported.to_owned(),
                    media.title,
                    path,
                    duration,
                    &audio_settings,
                    0,
                )
                .unwrap();
            assert_eq!(playback.status, PlaybackStatus::Reproduciendo);
            assert_eq!(playback.sound_id.as_deref(), Some(imported));
            let deadline = Instant::now() + Duration::from_secs(3);
            while audio.state().position_ms == 0 && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(25));
            }
            let playback = audio.state();
            assert!(playback.position_ms > 0);
            assert!(playback.error.is_none());
            audio.stop();
        }
        drop((tools, destination));
        scratch.close().unwrap();
    }

    #[test]
    #[ignore = "uses the public YouTube link set in SONIDOS_IMPORT_TEST_URL"]
    fn resolves_public_link_metadata() {
        let operation = operation();
        let url = std::env::var("SONIDOS_IMPORT_TEST_URL").unwrap();
        let cache = PathBuf::from(std::env::var_os("SONIDOS_IMPORT_TEST_TOOLS").unwrap())
            .canonicalize()
            .unwrap();
        let job = tempfile::tempdir().unwrap();
        let work = job.path().canonicalize().unwrap();
        let (yt_dlp, _executable) = prepare_yt_dlp(&operation, &cache, &work).unwrap();
        let Source::Youtube(id) = Source::parse(&url).unwrap() else {
            panic!("expected a YouTube URL")
        };
        let media = provider::youtube(&id, &operation, &work, &yt_dlp).unwrap();
        assert!(media.duration > 0.0);
        if std::env::var_os("SONIDOS_IMPORT_TEST_YOUTUBE_DOWNLOAD").is_some() {
            download_audio(&operation, &work, &media, |_| {}).unwrap();
            let tools = Tools::prepare(&operation, &cache, &work).unwrap();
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
