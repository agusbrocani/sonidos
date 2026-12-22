use crate::{
    explorer::FolderOrders,
    file_move::move_without_replace,
    models::{Category, Fingerprint, LibrarySnapshot, Sound, SoundIndexRecord, SoundTrim},
    settings::SettingsStore,
};
use anyhow::{Context, Result, bail, ensure};
use chrono::Utc;
use parking_lot::Mutex;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs,
    path::{Component, Path, PathBuf},
    time::UNIX_EPOCH,
};
use symphonia::core::{
    codecs::audio::AudioDecoderOptions,
    formats::{FormatOptions, TrackType},
};
use uuid::Uuid;
use walkdir::WalkDir;

/// How long the data of a sound whose file is missing waits for it.
const MISSING_RECORD_MS: i64 = 30 * 24 * 60 * 60 * 1000;

#[derive(Default)]
pub struct LibraryManager {
    snapshot: Mutex<LibrarySnapshot>,
    explorer_orders: Mutex<Option<(PathBuf, FolderOrders)>>,
    failures: Mutex<HashMap<String, (Fingerprint, String)>>,
    /// Shortcuts that returning sounds left with their new owner. They stay
    /// listed for the session, so a later scan publishes nothing new.
    notices: Mutex<Vec<String>>,
}

impl LibraryManager {
    pub fn observe_explorer_orders(&self, root: &Path, observed: FolderOrders) -> bool {
        let mut saved = self.explorer_orders.lock();
        if !saved.as_ref().is_some_and(|(folder, _)| folder == root) {
            *saved = Some((root.to_path_buf(), FolderOrders::new()));
        }
        let (_, saved) = saved.as_mut().unwrap();
        let mut changed = false;
        for (category, order) in observed {
            if saved.get(&category) != Some(&order) {
                saved.insert(category, order);
                changed = true;
            }
        }
        changed
    }

    pub fn snapshot(&self) -> LibrarySnapshot {
        self.snapshot.lock().clone()
    }

    pub fn revision(&self) -> u64 {
        self.snapshot.lock().revision
    }

    pub fn snapshot_after(&self, revision: u64) -> Option<LibrarySnapshot> {
        let snapshot = self.snapshot.lock();
        (snapshot.revision > revision).then(|| snapshot.clone())
    }

    pub fn scan(&self, store: &mut SettingsStore) -> Result<LibrarySnapshot> {
        let extra_audio = store.data.settings.extra_audio_formats;
        let Some(root_value) = store.data.settings.root.clone() else {
            return Ok(self.publish(LibrarySnapshot::default()));
        };
        let root = Path::new(&root_value)
            .canonicalize()
            .ok()
            .filter(|path| path.is_dir());
        let Some(root) = root else {
            return Ok(self.publish(LibrarySnapshot {
                root: Some(root_value),
                warnings: vec!["La carpeta raíz no está disponible. Podés conectarla nuevamente o elegir otra sin perder metadatos.".into()],
                ..Default::default()
            }));
        };
        let previous = self.snapshot();
        let cached: HashMap<&str, &Sound> = if previous.root.as_deref() == root.to_str() {
            previous
                .sounds
                .iter()
                .map(|sound| (sound.relative_path.as_str(), sound))
                .collect()
        } else {
            self.notices.lock().clear();
            HashMap::new()
        };
        let trash_root = store.data_dir().join("trash");
        #[cfg(windows)]
        let import_root = store.data_dir().join(crate::import_audio::DATA_FOLDER);
        if root.starts_with(&trash_root) {
            bail!("La papelera de Sonidos no se puede usar como biblioteca");
        }
        #[cfg(windows)]
        if root.starts_with(&import_root) {
            bail!("El espacio privado de importación no se puede usar como biblioteca");
        }
        let known = store.data.sounds.clone();
        let mut exact: HashMap<String, &SoundIndexRecord> = HashMap::new();
        for item in &known {
            let slot = exact
                .entry(path_key(Path::new(&item.absolute_path)))
                .or_insert(item);
            // A sound in the library wins over a missing one with its path.
            if slot.missing_since_ms.is_some() && item.missing_since_ms.is_none() {
                *slot = item;
            }
        }
        let mut fingerprint_matches: HashMap<Fingerprint, Vec<&SoundIndexRecord>> = HashMap::new();
        for item in &known {
            fingerprint_matches
                .entry(item.fingerprint.clone())
                .or_default()
                .push(item);
        }

        let mut dirs = BTreeMap::<String, usize>::new();
        let mut candidates = Vec::new();
        // Files and folders that exist but could not be read. Their sounds
        // leave the list and keep their saved metadata until they can be read.
        let mut unavailable_paths = HashSet::new();
        let mut unavailable_folders = Vec::new();
        let mut warnings = Vec::new();
        let failures = std::mem::take(&mut *self.failures.lock());
        let mut seen_failures = HashMap::new();
        for entry in WalkDir::new(&root)
            .follow_links(false)
            .into_iter()
            .filter_entry(|entry| {
                #[cfg(windows)]
                if entry.path() == import_root {
                    return false;
                }
                entry.path() != trash_root && !is_link(entry.path())
            })
        {
            let entry = match entry {
                Ok(value) => value,
                Err(error) => {
                    unavailable_folders.push(error.path().unwrap_or(&root).to_path_buf());
                    warnings.push(format!("No se pudo leer una ruta: {error}"));
                    continue;
                }
            };
            if entry.path() == root {
                continue;
            }
            if entry.file_type().is_dir() {
                if let Ok(relative) = entry.path().strip_prefix(&root) {
                    dirs.entry(relative_string(relative)).or_default();
                }
                continue;
            }
            if !entry.file_type().is_file() || !is_sound_file(entry.path(), extra_audio) {
                continue;
            }
            match candidate(entry.path(), &root, &cached, &failures) {
                Ok(Probe::Ready(value)) => candidates.push(value),
                Ok(Probe::Invalid(fingerprint, warning)) => {
                    warnings.push(warning.clone());
                    unavailable_paths.insert(path_key(entry.path()));
                    seen_failures.insert(path_key(entry.path()), (fingerprint, warning));
                }
                Err(error) => {
                    unavailable_paths.insert(path_key(entry.path()));
                    if !temporarily_unavailable(&error) {
                        warnings.push(format!("{}: {error:#}", entry.path().display()));
                    }
                }
            }
        }
        *self.failures.lock() = seen_failures;

        let candidate_counts =
            candidates
                .iter()
                .fold(HashMap::<Fingerprint, usize>::new(), |mut map, item| {
                    *map.entry(item.fingerprint.clone()).or_default() += 1;
                    map
                });
        let indexed_at_ms = Utc::now().timestamp_millis();
        let mut current_records = Vec::new();
        let mut sounds = Vec::new();
        for item in candidates {
            let key = path_key(&item.absolute);
            let relative_path = relative_string(&item.relative);
            let chosen = exact.get(&key).copied().or_else(|| {
                let matches = fingerprint_matches.get(&item.fingerprint)?;
                if matches.len() == 1
                    && candidate_counts.get(&item.fingerprint) == Some(&1)
                    && !Path::new(&matches[0].absolute_path).exists()
                {
                    Some(matches[0])
                } else {
                    None
                }
            });
            let cached_sound = cached.get(relative_path.as_str()).copied();
            let id = chosen
                .map(|known| known.id.clone())
                .or_else(|| cached_sound.map(|sound| sound.id.clone()))
                .unwrap_or_else(|| Uuid::new_v4().to_string());
            let mut shortcut = chosen.and_then(|known| known.shortcut.clone());
            // A missing sound freed its shortcut. If someone else took it,
            // the new owner keeps it.
            if chosen.is_some_and(|known| known.missing_since_ms.is_some())
                && let Some(value) = shortcut.as_deref()
                && (crate::shortcuts::in_use(&store.data, value)
                    || current_records.iter().any(|record: &SoundIndexRecord| {
                        record
                            .shortcut
                            .as_deref()
                            .is_some_and(|other| crate::shortcuts::same_shortcut(other, value))
                    }))
            {
                let name = item
                    .absolute
                    .file_stem()
                    .unwrap_or_default()
                    .to_string_lossy();
                self.notices.lock().push(format!(
                    "«{name}» volvió a la biblioteca sin el atajo {value}, porque ya lo usa otro sonido o acción."
                ));
                shortcut = None;
            }
            let loudness = chosen
                .filter(|record| record.fingerprint == item.fingerprint)
                .and_then(|record| record.loudness);
            let trim = chosen
                .and_then(|record| record.trim)
                .filter(|trim| trim.start_ms < trim.end_ms && trim.end_ms <= item.duration_ms);
            let mut stats = chosen
                .map(|record| record.stats)
                .or_else(|| cached_sound.map(|sound| sound.stats))
                .unwrap_or_default();
            stats.added_at_ms = stats
                .added_at_ms
                .or_else(|| {
                    cached_sound
                        .filter(|sound| sound.id == id)?
                        .stats
                        .added_at_ms
                })
                .or(Some(indexed_at_ms));
            let category = item
                .relative
                .parent()
                .filter(|path| !path.as_os_str().is_empty())
                .map(relative_string)
                .unwrap_or_default();
            if !category.is_empty() {
                *dirs.entry(category.clone()).or_default() += 1;
            }
            sounds.push(Sound {
                id: id.clone(),
                name: item
                    .absolute
                    .file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
                relative_path,
                category_path: category,
                duration_ms: trim.map_or(item.duration_ms, |trim| trim.end_ms - trim.start_ms),
                shortcut: shortcut.clone(),
                size: item.fingerprint.size,
                modified_ms: item.fingerprint.modified_ms,
                stats,
                trim,
                source_duration_ms: trim.map(|_| item.duration_ms),
            });
            current_records.push(SoundIndexRecord {
                id,
                absolute_path: item.absolute.to_string_lossy().into_owned(),
                fingerprint: item.fingerprint,
                shortcut,
                stats,
                trim,
                loudness,
                missing_since_ms: None,
            });
        }
        if let Some((folder, orders)) = self.explorer_orders.lock().as_ref()
            && folder == &root
        {
            apply_explorer_order(&mut sounds, orders);
        }
        let current_root_records: HashSet<String> = current_records
            .iter()
            .map(|record| record.id.clone())
            .collect();
        let current_paths: HashSet<String> = current_records
            .iter()
            .map(|record| path_key(Path::new(&record.absolute_path)))
            .collect();
        store.data.sounds.retain_mut(|record| {
            let path = Path::new(&record.absolute_path);
            if !path.starts_with(&root)
                || current_root_records.contains(&record.id)
                || unavailable_paths.contains(&path_key(path))
                || unavailable_folders
                    .iter()
                    .any(|folder| path.starts_with(folder))
                || (!extra_audio && is_sound_file(path, true) && !is_sound_file(path, false))
            {
                return true;
            }
            // The file is gone. Its data waits for it, unless another sound
            // took its path.
            if current_paths.contains(&path_key(path)) {
                return false;
            }
            let since = *record.missing_since_ms.get_or_insert(indexed_at_ms);
            indexed_at_ms - since < MISSING_RECORD_MS
        });
        let mut positions = HashMap::with_capacity(store.data.sounds.len());
        for (index, record) in store.data.sounds.iter().enumerate() {
            positions.entry(record.id.clone()).or_insert(index);
        }
        for record in current_records {
            match positions.entry(record.id.clone()) {
                std::collections::hash_map::Entry::Occupied(index) => {
                    store.data.sounds[*index.get()] = record;
                }
                std::collections::hash_map::Entry::Vacant(index) => {
                    index.insert(store.data.sounds.len());
                    store.data.sounds.push(record);
                }
            }
        }
        if store.data.sounds != known
            && let Err(error) = store.save()
        {
            store.data.sounds = known;
            // Explorer changes still need to be shown when the index cannot
            // be saved. Keep the previous saved IDs so the next scan can retry.
            warnings.push(format!(
                "No se pudo guardar el índice de Sonidos: {error:#}"
            ));
        }
        warnings.extend(self.notices.lock().iter().cloned());
        let categories = dirs
            .into_iter()
            .map(|(relative_path, child_count)| Category {
                name: Path::new(&relative_path)
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
                relative_path,
                child_count,
            })
            .collect();
        Ok(self.publish(LibrarySnapshot {
            root: Some(root.to_string_lossy().into_owned()),
            categories,
            sounds,
            warnings,
            ..Default::default()
        }))
    }

    pub fn sound_path(&self, id: &str) -> Result<PathBuf> {
        let snapshot = self.snapshot.lock();
        let root = snapshot
            .root
            .as_deref()
            .context("No hay una carpeta raíz activa")?;
        let sound = snapshot
            .sounds
            .iter()
            .find(|item| item.id == id)
            .context("El sonido ya no existe en la biblioteca")?;
        Ok(Path::new(root).join(&sound.relative_path))
    }

    /// Keeps the items whose sound is listed, without copying the library.
    pub fn retain_listed<T>(&self, items: &mut Vec<T>, id: impl Fn(&T) -> &str) {
        let snapshot = self.snapshot.lock();
        let listed: HashSet<&str> = snapshot
            .sounds
            .iter()
            .map(|sound| sound.id.as_str())
            .collect();
        items.retain(|item| listed.contains(id(item)));
    }

    pub fn sound(&self, id: &str) -> Option<Sound> {
        self.snapshot
            .lock()
            .sounds
            .iter()
            .find(|item| item.id == id)
            .cloned()
    }

    pub fn record_play(&self, store: &mut SettingsStore, id: &str) -> Result<()> {
        let mut snapshot = self.snapshot.lock();
        let Some(sound) = snapshot.sounds.iter_mut().find(|sound| sound.id == id) else {
            return Ok(());
        };
        sound.stats.play_count = sound.stats.play_count.saturating_add(1);
        let stats = sound.stats;
        snapshot.revision += 1;
        drop(snapshot);

        if let Some(record) = store.data.sounds.iter_mut().find(|record| record.id == id) {
            record.stats = stats;
            store.schedule_play_save();
        }
        Ok(())
    }

    pub fn set_trim(
        &self,
        store: &mut SettingsStore,
        id: &str,
        trim: Option<SoundTrim>,
    ) -> Result<LibrarySnapshot> {
        let sound = self
            .sound(id)
            .context("El sonido ya no está en la biblioteca")?;
        let duration = sound.source_duration_ms.unwrap_or(sound.duration_ms);
        if let Some(trim) = trim {
            ensure!(
                trim.start_ms < trim.end_ms && trim.end_ms <= duration,
                "El recorte debe quedar dentro de la duración del sonido"
            );
        }
        let record = store
            .data
            .sounds
            .iter_mut()
            .find(|record| record.id == id)
            .context("No se encontraron los metadatos del sonido")?;
        let previous = std::mem::replace(&mut record.trim, trim);
        if let Err(error) = store.save() {
            store
                .data
                .sounds
                .iter_mut()
                .find(|record| record.id == id)
                .unwrap()
                .trim = previous;
            return Err(error);
        }
        self.scan(store)
    }

    pub fn create_category(
        &self,
        store: &mut SettingsStore,
        parent: &str,
        name: &str,
    ) -> Result<LibrarySnapshot> {
        validate_name(name)?;
        let root = active_root(store)?;
        let parent = safe_relative(parent)?;
        let target = resolve_category_dir(&root, &parent)?.join(name);
        if let Err(error) = fs::create_dir(&target) {
            if error.kind() == std::io::ErrorKind::AlreadyExists {
                bail!("Ya existe una categoría con ese nombre");
            }
            return Err(error).context("No se pudo crear la categoría");
        }
        self.scan(store)
    }

    pub fn rename_category(
        &self,
        store: &mut SettingsStore,
        relative: &str,
        name: &str,
    ) -> Result<LibrarySnapshot> {
        validate_name(name)?;
        let root = active_root(store)?;
        let relative = safe_relative(relative)?;
        if relative.as_os_str().is_empty() {
            bail!("No se puede renombrar la carpeta raíz desde Sonidos");
        }
        let source = resolve_category_dir(&root, &relative)?;
        let target = source.parent().context("Categoría inválida")?.join(name);
        move_library_item(
            &source,
            &target,
            "Ya existe una categoría con ese nombre",
            "No se pudo renombrar la categoría; verificá permisos o archivos en uso",
        )?;
        let mut previous_paths = Vec::new();
        for (index, record) in store.data.sounds.iter_mut().enumerate() {
            if let Ok(suffix) = Path::new(&record.absolute_path).strip_prefix(&source) {
                let path = target.join(suffix).to_string_lossy().into_owned();
                previous_paths.push((index, std::mem::replace(&mut record.absolute_path, path)));
            }
        }
        save_moved_item(store, &source, &target, previous_paths)?;
        self.scan(store)
    }

    pub fn category_for_trash(&self, store: &SettingsStore, relative: &str) -> Result<PathBuf> {
        let root = active_root(store)?;
        let relative = safe_relative(relative)?;
        if relative.as_os_str().is_empty() {
            bail!("No se puede eliminar la carpeta raíz");
        }
        let source = resolve_category_dir(&root, &relative)?;
        for entry in WalkDir::new(&source).follow_links(false) {
            let entry = entry.context("No se pudo verificar todo el contenido de la categoría")?;
            let metadata = fs::symlink_metadata(entry.path())?;
            let relative = entry.path().strip_prefix(&source)?.display();
            if is_reparse_point(&metadata) {
                bail!(
                    "La carpeta contiene un enlace («{relative}»). Movelo fuera de la carpeta y volvé a intentar."
                );
            }
            if !metadata.is_dir()
                && (!metadata.is_file()
                    || !is_sound_file(entry.path(), store.data.settings.extra_audio_formats))
            {
                if store.data.settings.extra_audio_formats {
                    bail!(
                        "La carpeta contiene un archivo de un formato no admitido («{relative}»). Movelo fuera de la carpeta y volvé a intentar."
                    );
                }
                bail!(
                    "La carpeta contiene un archivo que no es MP3 («{relative}»). Mové los archivos que no son MP3 fuera de la carpeta y volvé a intentar."
                );
            }
        }
        Ok(source)
    }

    pub fn rename_sound(
        &self,
        store: &mut SettingsStore,
        id: &str,
        name: &str,
    ) -> Result<LibrarySnapshot> {
        validate_name(name)?;
        let root = active_root(store)?;
        let source = self.sound_path_for_edit(&root, id)?;
        let extension = source.extension().context("El sonido no tiene extensión")?;
        let mut filename = std::ffi::OsString::from(name);
        filename.push(".");
        filename.push(extension);
        let target = source.with_file_name(filename);
        move_file_preserving_id(store, id, &source, &target)?;
        self.scan(store)
    }

    pub fn move_sound(
        &self,
        store: &mut SettingsStore,
        id: &str,
        category: &str,
    ) -> Result<LibrarySnapshot> {
        let root = active_root(store)?;
        let source = self.sound_path_for_edit(&root, id)?;
        let target_dir = resolve_category_dir(&root, &safe_relative(category)?)?;
        let target = target_dir.join(source.file_name().context("Nombre de sonido inválido")?);
        move_file_preserving_id(store, id, &source, &target)?;
        self.scan(store)
    }

    fn sound_path_for_edit(&self, root: &Path, id: &str) -> Result<PathBuf> {
        let source = self.sound_path(id)?;
        let parent = source.parent().context("Ruta de sonido inválida")?;
        let directory = resolve_category_dir(root, parent.strip_prefix(root)?)?;
        let source = directory.join(source.file_name().context("Nombre de sonido inválido")?);
        let metadata = fs::symlink_metadata(&source).context("El sonido ya no está disponible")?;
        if !metadata.is_file() || is_reparse_point(&metadata) {
            bail!("El sonido debe ser un archivo sin enlaces dentro de la biblioteca");
        }
        Ok(source)
    }

    fn publish(&self, mut next: LibrarySnapshot) -> LibrarySnapshot {
        let mut current = self.snapshot.lock();
        next.revision = current.revision;
        if next != *current {
            next.revision += 1;
            *current = next;
        }
        current.clone()
    }
}

fn apply_explorer_order(sounds: &mut [Sound], orders: &FolderOrders) {
    let mut slots = HashMap::<String, Vec<usize>>::new();
    for (index, sound) in sounds.iter().enumerate() {
        let category = sound.category_path.to_lowercase();
        if orders.contains_key(&category) {
            slots.entry(category).or_default().push(index);
        }
    }
    for (category, indices) in slots {
        let ranks: HashMap<_, _> = orders[&category]
            .iter()
            .enumerate()
            .map(|(rank, name)| (name.as_str(), rank))
            .collect();
        let mut listed = Vec::new();
        for index in indices {
            let name = sounds[index]
                .relative_path
                .rsplit('\\')
                .next()
                .unwrap_or_default()
                .to_lowercase();
            if let Some(&rank) = ranks.get(name.as_str()) {
                listed.push((index, rank, sounds[index].clone()));
            }
        }
        let indices: Vec<_> = listed.iter().map(|(index, _, _)| *index).collect();
        listed.sort_by_key(|(_, rank, _)| *rank);
        for (index, (_, _, sound)) in indices.into_iter().zip(listed) {
            sounds[index] = sound;
        }
    }
}

struct Candidate {
    absolute: PathBuf,
    relative: PathBuf,
    fingerprint: Fingerprint,
    duration_ms: u64,
}

fn temporarily_unavailable(error: &anyhow::Error) -> bool {
    error.downcast_ref::<std::io::Error>().is_some_and(|io| {
        io.kind() == std::io::ErrorKind::NotFound
            || (cfg!(windows) && matches!(io.raw_os_error(), Some(32 | 33)))
    })
}

enum Probe {
    Ready(Candidate),
    /// The file could not be decoded. The warning is kept with the fingerprint
    /// so that an unchanged file is not probed again on every reconciliation.
    Invalid(Fingerprint, String),
}

fn candidate(
    path: &Path,
    root: &Path,
    cached: &HashMap<&str, &Sound>,
    failures: &HashMap<String, (Fingerprint, String)>,
) -> Result<Probe> {
    let fingerprint = fingerprint(path)?;
    let relative = path.strip_prefix(root)?.to_path_buf();
    let duration_ms = match cached.get(relative_string(&relative).as_str()) {
        Some(sound)
            if sound.size == fingerprint.size && sound.modified_ms == fingerprint.modified_ms =>
        {
            sound.source_duration_ms.unwrap_or(sound.duration_ms)
        }
        _ => {
            if let Some((known, warning)) = failures.get(&path_key(path))
                && known == &fingerprint
            {
                return Ok(Probe::Invalid(fingerprint, warning.clone()));
            }
            // The content decides how a file is decoded. Files that Windows
            // plays with a mismatched extension, such as AAC saved as .mp3,
            // are accepted like any other supported audio.
            match sound_duration(path, false) {
                Ok(duration) => duration,
                Err(error) => {
                    let error = error.context("Audio inválido o todavía en proceso de copia");
                    if temporarily_unavailable(&error) {
                        return Err(error);
                    }
                    let warning = format!("{}: {error:#}", path.display());
                    return Ok(Probe::Invalid(fingerprint, warning));
                }
            }
        }
    };
    Ok(Probe::Ready(Candidate {
        absolute: path.to_path_buf(),
        relative,
        fingerprint,
        duration_ms,
    }))
}

pub(crate) fn fingerprint(path: &Path) -> Result<Fingerprint> {
    let metadata = fs::metadata(path)?;
    let modified_ms = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |duration| duration.as_millis() as u64);
    Ok(Fingerprint {
        size: metadata.len(),
        modified_ms,
    })
}

#[cfg(windows)]
pub fn mp3_duration(path: &Path) -> Result<u64> {
    sound_duration(path, true)
}

fn sound_duration(path: &Path, require_mp3: bool) -> Result<u64> {
    let mut format = crate::audio::open_audio(path, FormatOptions::default())?;
    let track = format
        .default_track(TrackType::Audio)
        .context("el archivo no contiene una pista de audio")?
        .clone();
    let params = track
        .codec_params
        .as_ref()
        .and_then(|params| params.audio())
        .context("faltan parámetros de audio")?;
    ensure!(
        !require_mp3 || params.codec == symphonia::core::codecs::audio::well_known::CODEC_ID_MP3,
        "el contenido no es un MP3 compatible"
    );
    crate::audio::codecs()
        .make_audio_decoder(params, &AudioDecoderOptions::default())
        .context("no hay decodificador para esta pista")?;
    let declared = track
        .time_base
        .zip(track.duration)
        .and_then(|(base, duration)| base.calc_duration(duration));
    let seconds = match (declared, track.time_base) {
        (Some(time), _) => time.as_secs_f64(),
        // WebM files usually omit the track duration. Reading the packet
        // timestamps is enough and avoids decoding the audio.
        (None, Some(base)) => {
            let mut end = None;
            let mut packets = crate::audio::Packets::new(format.as_mut());
            while let Some(packet) = packets.next_packet()? {
                if packet.track_id == track.id {
                    let last = packet.pts.saturating_add(packet.dur);
                    end = Some(
                        end.map_or(last, |current: symphonia::core::units::Timestamp| {
                            current.max(last)
                        }),
                    );
                }
            }
            end.map_or(0.0, |end| base.calc_time_saturating(end).as_secs_f64())
        }
        (None, None) => 0.0,
    };
    Ok((seconds.max(0.0) * 1000.0).round() as u64)
}

pub fn is_sound_file(path: &Path, extra: bool) -> bool {
    let Some(ext) = path.extension() else {
        return false;
    };
    ext.eq_ignore_ascii_case("mp3")
        || (extra
            && ["wav", "ogg", "flac"]
                .iter()
                .any(|format| ext.eq_ignore_ascii_case(format)))
}
fn is_link(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .map(|meta| is_reparse_point(&meta))
        .unwrap_or(false)
}

#[cfg(windows)]
pub(crate) fn is_reparse_point(metadata: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;

    metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(not(windows))]
pub(crate) fn is_reparse_point(metadata: &fs::Metadata) -> bool {
    metadata.file_type().is_symlink()
}
fn path_key(path: &Path) -> String {
    path.to_string_lossy().replace('/', "\\").to_lowercase()
}
fn relative_string(path: &Path) -> String {
    path.components()
        .filter_map(|part| match part {
            Component::Normal(value) => Some(value.to_string_lossy()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\\")
}

pub(crate) fn safe_relative(value: &str) -> Result<PathBuf> {
    let path = Path::new(value);
    if path.is_absolute()
        || (!value.is_empty()
            && path
                .components()
                .any(|part| !matches!(part, Component::Normal(_))))
    {
        bail!("La ruta relativa no es segura");
    }
    for part in path.components() {
        if let Component::Normal(name) = part {
            validate_name(
                name.to_str()
                    .context("La ruta contiene un nombre inválido")?,
            )?;
        }
    }
    Ok(path.to_path_buf())
}

pub(crate) fn validate_name(name: &str) -> Result<()> {
    let trimmed = name.trim();
    if name.encode_utf16().count() > 255 {
        bail!("El nombre supera los 255 caracteres");
    }
    if trimmed.is_empty()
        || trimmed != name
        || name.chars().any(|value| {
            value <= '\u{1f}' || ['/', '\\', ':', '*', '?', '"', '<', '>', '|'].contains(&value)
        })
        || name.ends_with('.')
        || name.ends_with(' ')
    {
        bail!("El nombre contiene caracteres no permitidos por Windows");
    }
    let upper = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    if [
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
        "COM9", "COM¹", "COM²", "COM³", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7",
        "LPT8", "LPT9", "LPT¹", "LPT²", "LPT³",
    ]
    .contains(&upper.as_str())
    {
        bail!("Ese nombre está reservado por Windows");
    }
    Ok(())
}

fn active_root(store: &SettingsStore) -> Result<PathBuf> {
    let root = store
        .data
        .settings
        .root
        .as_deref()
        .context("No hay una carpeta raíz activa")?;
    let root = PathBuf::from(root);
    if !root.is_dir() {
        bail!("La carpeta raíz no está disponible");
    }
    root.canonicalize()
        .context("No se pudo resolver la carpeta raíz")
}

fn resolve_category_dir(root: &Path, relative: &Path) -> Result<PathBuf> {
    let mut directory = root.to_path_buf();
    for part in relative.components() {
        let Component::Normal(part) = part else {
            bail!("La categoría debe estar dentro de la biblioteca");
        };
        directory.push(part);
        let metadata = fs::symlink_metadata(&directory)
            .context("La categoría no existe o no se puede abrir")?;
        if !metadata.is_dir() || is_reparse_point(&metadata) {
            bail!("La categoría debe ser una carpeta sin enlaces dentro de la biblioteca");
        }
    }
    let directory = directory.canonicalize()?;
    if !directory.starts_with(root) {
        bail!("La categoría quedó fuera de la biblioteca");
    }
    Ok(directory)
}

fn move_library_item(source: &Path, target: &Path, collision: &str, failure: &str) -> Result<()> {
    if source == target {
        bail!("{collision}");
    }
    match move_without_replace(source, target) {
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => bail!("{collision}"),
        result => result.with_context(|| failure.to_owned()),
    }
}

fn move_file_preserving_id(
    store: &mut SettingsStore,
    id: &str,
    source: &Path,
    target: &Path,
) -> Result<()> {
    let index = store
        .data
        .sounds
        .iter()
        .position(|item| item.id == id)
        .context("No se encontraron los metadatos del sonido")?;
    move_library_item(
        source,
        target,
        "Ya existe un archivo con ese nombre en el destino",
        "No se pudo mover el archivo; verificá permisos o si está en uso",
    )?;
    let previous_path = std::mem::replace(
        &mut store.data.sounds[index].absolute_path,
        target.to_string_lossy().into_owned(),
    );
    save_moved_item(store, source, target, vec![(index, previous_path)])
}

fn save_moved_item(
    store: &mut SettingsStore,
    source: &Path,
    target: &Path,
    previous_paths: Vec<(usize, String)>,
) -> Result<()> {
    if !previous_paths.is_empty()
        && let Err(error) = store.save()
    {
        if let Err(rollback) = move_without_replace(target, source) {
            return Err(error).context(format!(
                "El elemento quedó en «{}» porque no se pudo devolver a su ubicación anterior: {rollback}",
                target.display()
            ));
        }
        for (index, previous_path) in previous_paths {
            store.data.sounds[index].absolute_path = previous_path;
        }
        return Err(error);
    }
    Ok(())
}

#[cfg(test)]
pub(crate) fn write_test_mp3(path: &Path) {
    // MPEG-1 Layer III, 128 kb/s at 44.1 kHz. Empty audio data in each frame.
    let mut frame = [0; 417];
    frame[..4].copy_from_slice(&[0xff, 0xfb, 0x90, 0x64]);
    fs::write(path, frame.repeat(6)).unwrap();
}

#[cfg(test)]
pub(crate) fn write_test_wav(path: &Path, milliseconds: usize) {
    let frames = milliseconds * 48;
    let payload = (frames * 2) as u32;
    let mut wav = Vec::with_capacity(payload as usize + 44);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(payload + 36).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&48_000u32.to_le_bytes());
    wav.extend_from_slice(&96_000u32.to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&payload.to_le_bytes());
    for index in 0..frames {
        let value = (8_000.0 * (index as f32 * std::f32::consts::TAU / 48.0).sin()) as i16;
        wav.extend_from_slice(&value.to_le_bytes());
    }
    fs::write(path, wav).unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wav_and_nondestructive_trim_keep_metadata_when_formats_are_hidden() {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path().join("Temas");
        fs::create_dir(&root).unwrap();
        let path = root.join("pulso.WAV");
        write_test_wav(&path, 1_000);
        let original = fs::read(&path).unwrap();
        let mut store = SettingsStore::load(&scratch.path().join("settings")).unwrap();
        store.data.settings.root = Some(root.to_string_lossy().into_owned());
        let library = LibraryManager::default();
        assert!(library.scan(&mut store).unwrap().sounds.is_empty());
        store.data.settings.extra_audio_formats = true;
        let sound = library.scan(&mut store).unwrap().sounds.remove(0);
        assert_eq!(sound.duration_ms, 1_000);
        let trim = SoundTrim {
            start_ms: 100,
            end_ms: 350,
        };
        let edited = library
            .set_trim(&mut store, &sound.id, Some(trim))
            .unwrap()
            .sounds
            .remove(0);
        assert_eq!(edited.duration_ms, 250);
        assert_eq!(edited.source_duration_ms, Some(1_000));
        store.data.settings.extra_audio_formats = false;
        assert!(library.scan(&mut store).unwrap().sounds.is_empty());
        store.data.settings.extra_audio_formats = true;
        let again = library.scan(&mut store).unwrap().sounds.remove(0);
        assert_eq!(again.id, sound.id);
        assert_eq!(again.trim, Some(trim));
        assert_eq!(fs::read(&path).unwrap(), original);
    }

    #[test]
    fn play_counts_are_batched_and_an_exit_flush_preserves_them() {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path().join("audio");
        fs::create_dir(&root).unwrap();
        write_test_mp3(&root.join("example.mp3"));
        let settings = scratch.path().join("settings");
        let mut store = SettingsStore::load(&settings).unwrap();
        store.data.settings.root = Some(root.to_string_lossy().into_owned());
        let library = LibraryManager::default();
        let sound = library.scan(&mut store).unwrap().sounds.remove(0);
        for _ in 0..3 {
            library.record_play(&mut store, &sound.id).unwrap();
        }
        assert_eq!(
            SettingsStore::load(&settings).unwrap().data.sounds[0]
                .stats
                .play_count,
            0
        );
        store.flush_plays(true).unwrap();
        assert_eq!(
            SettingsStore::load(&settings).unwrap().data.sounds[0]
                .stats
                .play_count,
            3
        );
        let saved = fs::read(settings.join("sonidos.json.bak")).unwrap();
        store.flush_plays(true).unwrap();
        assert_eq!(fs::read(settings.join("sonidos.json.bak")).unwrap(), saved);
    }

    fn edit_fixture() -> (tempfile::TempDir, PathBuf, SettingsStore, LibraryManager) {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path().join("library");
        fs::create_dir(&root).unwrap();
        let mut store = SettingsStore::load(&scratch.path().join("settings")).unwrap();
        store.data.settings.root = Some(root.to_string_lossy().into_owned());
        (scratch, root, store, LibraryManager::default())
    }

    #[test]
    fn a_file_read_while_it_is_rewritten_keeps_its_metadata() {
        let (_scratch, root, mut store, library) = edit_fixture();
        let path = root.join("hola.mp3");
        write_test_mp3(&path);
        let complete = fs::read(&path).unwrap();
        let first = library.scan(&mut store).unwrap().sounds.remove(0);
        store.data.sounds[0].shortcut = Some("Control+1".into());
        library.record_play(&mut store, &first.id).unwrap();

        fs::write(&path, b"").unwrap();
        let rewriting = library.scan(&mut store).unwrap();
        assert!(rewriting.sounds.is_empty());
        assert_eq!(rewriting.warnings.len(), 1);

        fs::write(&path, complete).unwrap();
        let finished = library.scan(&mut store).unwrap();
        assert!(finished.warnings.is_empty());
        assert_eq!(finished.sounds[0].id, first.id);
        assert_eq!(finished.sounds[0].shortcut.as_deref(), Some("Control+1"));
        assert_eq!(finished.sounds[0].stats.play_count, 1);
        assert_eq!(
            finished.sounds[0].stats.added_at_ms,
            first.stats.added_at_ms
        );

        // A file that is really gone leaves the list, and its data waits.
        fs::remove_file(&path).unwrap();
        assert!(library.scan(&mut store).unwrap().sounds.is_empty());
        assert!(store.data.sounds[0].missing_since_ms.is_some());
    }

    fn assign_shortcut(store: &mut SettingsStore, file: &str, value: &str) {
        let record = store
            .data
            .sounds
            .iter_mut()
            .find(|record| record.absolute_path.ends_with(file))
            .unwrap();
        record.shortcut = Some(value.into());
    }

    #[test]
    fn a_sound_that_leaves_and_returns_keeps_its_data() {
        let (scratch, root, mut store, library) = edit_fixture();
        let path = root.join("hola.mp3");
        write_test_mp3(&path);
        let first = library.scan(&mut store).unwrap().sounds.remove(0);
        let trim = SoundTrim {
            start_ms: 0,
            end_ms: 50,
        };
        store.data.sounds[0].shortcut = Some("Control+1".into());
        store.data.sounds[0].trim = Some(trim);
        library.record_play(&mut store, &first.id).unwrap();

        let outside = scratch.path().join("hola.mp3");
        fs::rename(&path, &outside).unwrap();
        let gone = library.scan(&mut store).unwrap();
        assert!(gone.sounds.is_empty());
        assert_eq!(store.data.sounds.len(), 1);
        assert!(store.data.sounds[0].missing_since_ms.is_some());

        // A scan without changes neither saves nor publishes.
        let settings = store.data_dir().join("sonidos.json");
        let saved_at = fs::metadata(&settings).unwrap().modified().unwrap();
        let backup = fs::read(store.data_dir().join("sonidos.json.bak")).unwrap();
        assert_eq!(library.scan(&mut store).unwrap().revision, gone.revision);
        assert_eq!(
            fs::metadata(&settings).unwrap().modified().unwrap(),
            saved_at
        );
        assert_eq!(
            fs::read(store.data_dir().join("sonidos.json.bak")).unwrap(),
            backup
        );

        fs::rename(&outside, &path).unwrap();
        let back = library.scan(&mut store).unwrap().sounds.remove(0);
        assert_eq!(back.id, first.id);
        assert_eq!(back.shortcut.as_deref(), Some("Control+1"));
        assert_eq!(back.trim, Some(trim));
        assert_eq!(back.stats.play_count, 1);
        assert_eq!(back.stats.added_at_ms, first.stats.added_at_ms);
        assert_eq!(store.data.sounds.len(), 1);
        assert_eq!(store.data.sounds[0].missing_since_ms, None);
    }

    #[test]
    fn a_returning_sound_is_found_by_fingerprint_in_another_folder() {
        let (scratch, root, mut store, library) = edit_fixture();
        fs::create_dir(root.join("Otra")).unwrap();
        let path = root.join("hola.mp3");
        write_test_mp3(&path);
        let first = library.scan(&mut store).unwrap().sounds.remove(0);
        assign_shortcut(&mut store, "hola.mp3", "Control+1");
        let outside = scratch.path().join("hola.mp3");
        fs::rename(&path, &outside).unwrap();
        library.scan(&mut store).unwrap();

        fs::rename(&outside, root.join("Otra").join("renombrado.mp3")).unwrap();
        let back = library.scan(&mut store).unwrap().sounds.remove(0);
        assert_eq!(back.id, first.id);
        assert_eq!(back.shortcut.as_deref(), Some("Control+1"));
        assert_eq!(store.data.sounds.len(), 1);
    }

    #[test]
    fn a_missing_sound_is_forgotten_after_30_days() {
        let (_scratch, root, mut store, library) = edit_fixture();
        for name in ["reciente.mp3", "viejo.mp3"] {
            write_test_mp3(&root.join(name));
        }
        library.scan(&mut store).unwrap();
        for name in ["reciente.mp3", "viejo.mp3"] {
            fs::remove_file(root.join(name)).unwrap();
        }
        library.scan(&mut store).unwrap();
        assert_eq!(store.data.sounds.len(), 2);

        let day = 24 * 60 * 60 * 1000;
        let now = Utc::now().timestamp_millis();
        for record in &mut store.data.sounds {
            let days = if record.absolute_path.ends_with("viejo.mp3") {
                31
            } else {
                29
            };
            record.missing_since_ms = Some(now - days * day);
        }
        library.scan(&mut store).unwrap();
        assert_eq!(store.data.sounds.len(), 1);
        assert!(store.data.sounds[0].absolute_path.ends_with("reciente.mp3"));
    }

    #[test]
    fn a_missing_sound_frees_its_shortcut_and_returns_without_a_taken_one() {
        let (scratch, root, mut store, library) = edit_fixture();
        write_test_mp3(&root.join("primero.mp3"));
        write_test_mp3(&root.join("segundo.mp3"));
        // A different size gives the second sound its own fingerprint.
        let mut longer = fs::read(root.join("segundo.mp3")).unwrap();
        longer.extend_from_within(..417);
        fs::write(root.join("segundo.mp3"), longer).unwrap();
        library.scan(&mut store).unwrap();
        assign_shortcut(&mut store, "primero.mp3", "Control+1");

        let outside = scratch.path().join("primero.mp3");
        fs::rename(root.join("primero.mp3"), &outside).unwrap();
        library.scan(&mut store).unwrap();
        assert!(!crate::shortcuts::in_use(&store.data, "Control+1"));
        let sounds = crate::shortcuts::assignments(&store.data);
        assert!(
            !sounds
                .iter()
                .any(|(target, _)| target.starts_with("sound:"))
        );

        assign_shortcut(&mut store, "segundo.mp3", "Control+1");
        fs::rename(&outside, root.join("primero.mp3")).unwrap();
        let back = library.scan(&mut store).unwrap();
        let shortcut = |name: &str| {
            let sound = back.sounds.iter().find(|sound| sound.name == name);
            sound.unwrap().shortcut.as_deref()
        };
        assert_eq!(shortcut("primero"), None);
        assert_eq!(shortcut("segundo"), Some("Control+1"));
        assert!(
            back.warnings
                .iter()
                .any(|warning| warning.contains("primero") && warning.contains("Control+1"))
        );
        // The notice stays without publishing the same library again.
        assert_eq!(library.scan(&mut store).unwrap().revision, back.revision);
    }

    #[cfg(unix)]
    #[test]
    fn an_unreadable_folder_keeps_the_metadata_of_its_sounds() {
        use std::os::unix::fs::PermissionsExt;

        let (_scratch, root, mut store, library) = edit_fixture();
        let folder = root.join("Voces");
        fs::create_dir(&folder).unwrap();
        write_test_mp3(&folder.join("hola.mp3"));
        let first = library.scan(&mut store).unwrap().sounds.remove(0);
        store.data.sounds[0].shortcut = Some("Control+1".into());

        fs::set_permissions(&folder, fs::Permissions::from_mode(0o000)).unwrap();
        // The administrator can read the folder anyway.
        let unreadable = fs::read_dir(&folder).is_err();
        let hidden = library.scan(&mut store).unwrap();
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o755)).unwrap();
        if unreadable {
            assert!(hidden.sounds.is_empty() && !hidden.warnings.is_empty());
        }
        let recovered = library.scan(&mut store).unwrap();
        assert_eq!(recovered.sounds[0].id, first.id);
        assert_eq!(recovered.sounds[0].shortcut.as_deref(), Some("Control+1"));
    }

    #[test]
    fn rename_keeps_dots_extension_spelling_and_sound_id() {
        let (_scratch, root, mut store, library) = edit_fixture();
        write_test_mp3(&root.join("hola.MP3"));
        let first = library.scan(&mut store).unwrap().sounds.remove(0);
        for name in ["Hola", "Song v1.2", "Intro 2.0 remix", "a.b.c"] {
            let snapshot = library.rename_sound(&mut store, &first.id, name).unwrap();
            let sound = &snapshot.sounds[0];
            assert_eq!(sound.id, first.id);
            assert_eq!(sound.name, name);
            assert_eq!(sound.relative_path, format!("{name}.MP3"));
            assert!(
                fs::read_dir(&root)
                    .unwrap()
                    .any(|entry| { entry.unwrap().file_name() == format!("{name}.MP3").as_str() })
            );
        }
    }

    #[test]
    fn rename_and_move_leave_existing_targets_intact() {
        let (_scratch, root, mut store, library) = edit_fixture();
        fs::create_dir(root.join("destino")).unwrap();
        let source = root.join("hola.mp3");
        write_test_mp3(&source);
        let data = fs::read(&source).unwrap();
        let targets = [root.join("ocupado.mp3"), root.join("destino/hola.mp3")];
        for target in &targets {
            fs::write(target, b"unrelated data").unwrap();
        }
        let sound = library
            .scan(&mut store)
            .unwrap()
            .sounds
            .into_iter()
            .find(|sound| sound.name == "hola")
            .unwrap();
        assert!(
            library
                .rename_sound(&mut store, &sound.id, "ocupado")
                .unwrap_err()
                .to_string()
                .contains("Ya existe")
        );
        assert!(
            library
                .move_sound(&mut store, &sound.id, "destino")
                .unwrap_err()
                .to_string()
                .contains("Ya existe")
        );
        assert_eq!(fs::read(&source).unwrap(), data);
        for target in targets {
            assert_eq!(fs::read(target).unwrap(), b"unrelated data");
        }
    }

    #[test]
    fn category_rename_keeps_ids_in_the_persisted_index() {
        let (_scratch, root, mut store, library) = edit_fixture();
        fs::create_dir(root.join("voces")).unwrap();
        fs::create_dir(root.join("ocupada")).unwrap();
        write_test_mp3(&root.join("voces/hola.mp3"));
        write_test_mp3(&root.join("voces/adiós.mp3"));
        let before = library.scan(&mut store).unwrap();
        assert!(
            library
                .rename_category(&mut store, "voces", "ocupada")
                .is_err()
        );
        let renamed = library
            .rename_category(&mut store, "voces", "Voces")
            .unwrap();
        let reloaded = SettingsStore::load(store.data_dir()).unwrap();
        for sound in before.sounds {
            assert!(
                renamed
                    .sounds
                    .iter()
                    .any(|entry| entry.id == sound.id && entry.category_path == "Voces")
            );
            assert!(reloaded.data.sounds.iter().any(|entry| {
                entry.id == sound.id
                    && Path::new(&entry.absolute_path)
                        .parent()
                        .unwrap()
                        .ends_with("Voces")
            }));
        }
    }

    #[cfg(windows)]
    #[test]
    fn category_edits_reject_junctions_in_the_selected_path() {
        use std::os::windows::process::CommandExt;

        let (scratch, root, mut store, library) = edit_fixture();
        let outside = scratch.path().join("outside");
        fs::create_dir_all(outside.join("nested")).unwrap();
        let junction = root.join("alias");
        let result = std::process::Command::new("cmd.exe")
            .args(["/C", "mklink", "/J"])
            .arg(&junction)
            .arg(&outside)
            .creation_flags(0x08000000)
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        write_test_mp3(&root.join("hola.mp3"));
        let sound = library.scan(&mut store).unwrap().sounds.remove(0);
        let parent = r"alias\nested";
        for result in [
            library.create_category(&mut store, parent, "Voces"),
            library.move_sound(&mut store, &sound.id, parent),
            library.rename_category(&mut store, parent, "Voces"),
            library
                .category_for_trash(&store, parent)
                .map(|_| LibrarySnapshot::default()),
        ] {
            assert!(result.unwrap_err().to_string().contains("sin enlaces"));
        }
        assert!(root.join("hola.mp3").is_file());
        assert!(
            fs::read_dir(outside.join("nested"))
                .unwrap()
                .next()
                .is_none()
        );
        fs::remove_dir(junction).unwrap();
    }
    fn copy_fixture(name: &str, target: &Path) {
        let source = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(name);
        fs::copy(source, target).unwrap();
    }

    fn decoded_tone(path: &Path) -> (usize, f32) {
        let mut format = crate::audio::open_audio(path, FormatOptions::default()).unwrap();
        let track = format.default_track(TrackType::Audio).unwrap().clone();
        let params = track.codec_params.as_ref().unwrap().audio().unwrap();
        let mut decoder = crate::audio::codecs()
            .make_audio_decoder(params, &AudioDecoderOptions::default())
            .unwrap();
        let (mut frames, mut peak, mut samples) = (0, 0.0_f32, Vec::<f32>::new());
        while let Some(packet) = format.next_packet().unwrap() {
            let decoded = decoder.decode(&packet).unwrap();
            samples.clear();
            decoded.copy_to_vec_interleaved(&mut samples);
            frames += samples.len() / decoded.spec().channels().count();
            peak = samples
                .iter()
                .fold(peak, |peak, value| peak.max(value.abs()));
        }
        (frames, peak)
    }

    #[test]
    fn opus_ogg_and_mislabeled_mp3_files_are_playable_without_warnings() {
        let (_scratch, root, mut store, library) = edit_fixture();
        copy_fixture("opus-tone.ogg", &root.join("whatsapp.ogg"));
        copy_fixture("aac-tone-as-mp3.mp3", &root.join("china theme.mp3"));
        copy_fixture("webm-tone-as-mp3.mp3", &root.join("Memory.mp3"));
        for name in ["whatsapp.ogg", "china theme.mp3", "Memory.mp3"] {
            let (frames, peak) = decoded_tone(&root.join(name));
            assert!(frames >= 20_000, "{name}: {frames} frames");
            assert!((0.09..0.2).contains(&peak), "{name}: peak {peak}");
        }

        let only_mp3 = library.scan(&mut store).unwrap();
        assert!(only_mp3.warnings.is_empty(), "{:?}", only_mp3.warnings);
        let mut names: Vec<_> = only_mp3.sounds.iter().map(|sound| &sound.name).collect();
        names.sort();
        assert_eq!(names, ["Memory", "china theme"]);

        store.data.settings.extra_audio_formats = true;
        let all = library.scan(&mut store).unwrap();
        assert!(all.warnings.is_empty(), "{:?}", all.warnings);
        assert_eq!(all.sounds.len(), 3);
        for sound in &all.sounds {
            assert!(
                (480..=540).contains(&sound.duration_ms),
                "{}: {} ms",
                sound.name,
                sound.duration_ms
            );
        }
    }

    #[test]
    fn an_ogg_without_its_end_flag_is_listed_with_its_duration() {
        let (_scratch, root, mut store, library) = edit_fixture();
        store.data.settings.extra_audio_formats = true;
        crate::audio::write_ogg_without_end_flag(&root.join("nota de voz.ogg"));
        crate::audio::write_ogg_without_packets(&root.join("sin audio.ogg"));
        let snapshot = library.scan(&mut store).unwrap();
        let names: Vec<_> = snapshot.sounds.iter().map(|sound| &sound.name).collect();
        assert_eq!(names, ["nota de voz"]);
        let duration = snapshot.sounds[0].duration_ms;
        assert!((480..=540).contains(&duration), "{duration} ms");
        assert_eq!(snapshot.warnings.len(), 1, "{:?}", snapshot.warnings);
        assert!(snapshot.warnings[0].contains("sin audio.ogg"));
    }

    #[test]
    fn invalid_audio_is_reported_once_per_version_of_the_file() {
        let (_scratch, root, mut store, library) = edit_fixture();
        let broken = root.join("roto.mp3");
        fs::write(&broken, b"not audio at all").unwrap();
        let first = library.scan(&mut store).unwrap();
        assert_eq!(first.warnings.len(), 1);
        assert!(first.warnings[0].contains("roto.mp3"));
        assert!(
            library
                .failures
                .lock()
                .keys()
                .any(|key| key.ends_with("roto.mp3"))
        );
        // An unchanged file keeps its warning without being decoded again.
        assert_eq!(library.scan(&mut store).unwrap().warnings, first.warnings);

        write_test_mp3(&broken);
        let repaired = library.scan(&mut store).unwrap();
        assert!(repaired.warnings.is_empty());
        assert_eq!(repaired.sounds.len(), 1);
        assert!(library.failures.lock().is_empty());
    }

    #[test]
    fn explorer_type_order_groups_every_supported_format() {
        let sound = |name: &str| Sound {
            id: name.into(),
            name: name.into(),
            relative_path: name.into(),
            category_path: String::new(),
            duration_ms: 1,
            shortcut: None,
            size: 1,
            modified_ms: 0,
            stats: Default::default(),
            trim: None,
            source_duration_ms: None,
        };
        let mut sounds = vec![
            sound("a.ogg"),
            sound("b.mp3"),
            sound("c.wav"),
            sound("d.ogg"),
            sound("e.mp3"),
        ];
        let by_type = ["b.mp3", "e.mp3", "a.ogg", "d.ogg", "c.wav"];
        let orders = [(
            String::new(),
            by_type.iter().map(|name| name.to_string()).collect(),
        )]
        .into();
        apply_explorer_order(&mut sounds, &orders);
        let ordered: Vec<_> = sounds.iter().map(|sound| sound.name.as_str()).collect();
        assert_eq!(ordered, by_type);
    }

    #[test]
    fn extension_is_case_insensitive() {
        assert!(is_sound_file(Path::new("ok.Mp3"), false));
        assert!(!is_sound_file(Path::new("no.wav"), false));
        assert!(is_sound_file(Path::new("ok.WAV"), true));
        assert!(is_sound_file(Path::new("ok.OGG"), true));
        assert!(is_sound_file(Path::new("ok.FLAC"), true));
    }

    #[cfg(windows)]
    #[test]
    fn private_import_work_is_never_catalogued() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().join("sonidos-data");
        let mut store = SettingsStore::load(&data).unwrap();
        store.data.settings.root = Some(temp.path().to_string_lossy().into_owned());
        let private = data
            .join(crate::import_audio::DATA_FOLDER)
            .join("jobs")
            .join("job-test");
        fs::create_dir_all(&private).unwrap();
        write_test_mp3(&private.join("encoded.mp3"));
        write_test_mp3(&temp.path().join("visible.mp3"));
        let catalog = LibraryManager::default().scan(&mut store).unwrap();
        assert_eq!(catalog.sounds.len(), 1);
        assert_eq!(catalog.sounds[0].name, "visible");
        assert!(
            !catalog
                .categories
                .iter()
                .any(|category| category.name == crate::import_audio::DATA_FOLDER)
        );
    }
    #[test]
    fn rejects_traversal_and_reserved_names() {
        assert!(safe_relative("..\\fuera").is_err());
        assert!(validate_name("CON").is_err());
        assert!(validate_name("com¹.txt").is_err());
        assert!(validate_name("NUL .mp3").is_err());
        assert!(validate_name("final.").is_err());
        assert!(validate_name("carpeta\u{1f}inválida").is_err());
        assert!(validate_name(&"🎵".repeat(128)).is_err());
        assert!(validate_name("válido").is_ok());
        assert!(validate_name(".mezclas").is_ok());
    }

    #[test]
    fn move_keeps_the_stable_id() {
        let dir = std::env::temp_dir().join(format!("sonidos-move-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let source = dir.join("before.mp3");
        let target = dir.join("after.mp3");
        fs::write(&source, b"test only").unwrap();
        let mut store = SettingsStore::load(&dir).unwrap();
        store.data.sounds.push(SoundIndexRecord {
            id: "stable-id".into(),
            absolute_path: source.to_string_lossy().into_owned(),
            fingerprint: Fingerprint {
                size: 9,
                modified_ms: 0,
            },
            shortcut: Some("Control+Numpad1".into()),
            stats: Default::default(),
            trim: None,
            loudness: None,
            missing_since_ms: None,
        });
        move_file_preserving_id(&mut store, "stable-id", &source, &target).unwrap();
        let record = store
            .data
            .sounds
            .iter()
            .find(|item| item.id == "stable-id")
            .unwrap();
        assert_eq!(record.absolute_path, target.to_string_lossy());
        assert_eq!(record.shortcut.as_deref(), Some("Control+Numpad1"));
        assert!(target.exists() && !source.exists());
        fs::remove_dir_all(dir).unwrap();
    }
}
