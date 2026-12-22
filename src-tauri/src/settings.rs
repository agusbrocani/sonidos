use crate::models::{AppSettings, SoundIndexRecord, TrashEntry};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    cell::Cell,
    fs,
    io::Write,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct PersistedData {
    pub settings: AppSettings,
    pub sounds: Vec<SoundIndexRecord>,
    pub trash: Vec<TrashEntry>,
    pub default_input_restore: Option<DefaultInputRestore>,
    #[cfg(windows)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tools_manifest: Option<crate::import_audio::manifest::StoredManifest>,
    #[cfg(windows)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tools_manifest_checked_at: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase", default)]
pub struct DefaultInputRestore {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session: Option<uuid::Uuid>,
    pub target_endpoint: String,
    pub console: Option<String>,
    pub multimedia: Option<String>,
    pub communications: Option<String>,
}

/// Copy of a main settings file that could not be read, kept for inspection.
pub(crate) const DAMAGED_FILE: &str = "sonidos.json.dañado";

pub struct SettingsStore {
    path: PathBuf,
    pub data: PersistedData,
    pub recovery_warning: Option<String>,
    pending_plays: Cell<Option<Instant>>,
    /// The main file could not be read when loading, so its replacement must
    /// not become the backup.
    damaged: Cell<bool>,
}

impl SettingsStore {
    pub fn load(data_dir: &Path) -> Result<Self> {
        let _lock = SettingsLock::acquire()?;
        Self::load_unlocked(data_dir)
    }

    /// Reads the settings without waiting for other Sonidos processes. Every
    /// write replaces the file atomically, so the content read is complete.
    pub fn load_unlocked(data_dir: &Path) -> Result<Self> {
        fs::create_dir_all(data_dir).context("No se pudo crear el directorio local de Sonidos")?;
        let data_dir = data_dir
            .canonicalize()
            .context("No se pudo resolver el directorio local de Sonidos")?;
        let path = data_dir.join("sonidos.json");
        let backup = data_dir.join("sonidos.json.bak");
        let primary = path.exists().then(|| read_json(&path));
        let damaged = matches!(primary, Some(Err(_)));
        if damaged {
            // Keep the damaged file for inspection; the next save replaces it.
            let _ = fs::copy(&path, data_dir.join(DAMAGED_FILE));
        }
        let (data, recovery_warning) = match primary {
            Some(Ok(data)) => (data, None),
            None if !backup.exists() => (PersistedData::default(), None),
            Some(Err(primary_error)) => match read_json(&backup) {
                Ok(data) => (
                    data,
                    Some(format!(
                        "La configuración principal estaba dañada y se recuperó la copia de seguridad: {primary_error}"
                    )),
                ),
                Err(_) => (
                    PersistedData::default(),
                    Some(format!(
                        "La configuración estaba dañada. Se inició una nueva sin tocar los MP3: {primary_error}"
                    )),
                ),
            },
            None => match read_json(&backup) {
                Ok(data) => (
                    data,
                    Some(
                        "No se encontró la configuración principal y se recuperó la copia de seguridad."
                            .to_owned(),
                    ),
                ),
                Err(backup_error) => (
                    PersistedData::default(),
                    Some(format!(
                        "No se encontró la configuración principal y la copia de seguridad estaba dañada. Se inició una nueva sin tocar los MP3: {backup_error}"
                    )),
                ),
            },
        };
        Ok(Self {
            path,
            data,
            recovery_warning,
            pending_plays: Cell::default(),
            damaged: Cell::new(damaged),
        })
    }

    pub fn save(&self) -> Result<()> {
        write_atomic(&self.path, &self.data, !self.damaged.get())?;
        self.damaged.set(false);
        self.pending_plays.set(None);
        Ok(())
    }

    /// Applies `change` and saves the result. If either fails, the data goes
    /// back to how it was, so memory always matches what was saved.
    pub fn update<T>(&mut self, change: impl FnOnce(&mut PersistedData) -> Result<T>) -> Result<T> {
        let previous = self.data.clone();
        let result = change(&mut self.data).and_then(|value| self.save().map(|()| value));
        if result.is_err() {
            self.data = previous;
        }
        result
    }

    pub fn schedule_play_save(&self) {
        if self.pending_plays.get().is_none() {
            self.pending_plays.set(Some(Instant::now()));
        }
    }

    pub fn flush_plays(&self, force: bool) -> Result<()> {
        if self
            .pending_plays
            .get()
            .is_some_and(|since| force || since.elapsed() >= Duration::from_millis(900))
            && let Err(error) = self.save()
        {
            self.pending_plays.set(Some(Instant::now()));
            return Err(error);
        }
        Ok(())
    }

    pub fn data_dir(&self) -> &Path {
        self.path
            .parent()
            .expect("settings path always has a parent")
    }
}

fn read_json<T: for<'de> Deserialize<'de>>(path: &Path) -> Result<T> {
    let bytes = fs::read(path).with_context(|| format!("No se pudo leer {}", path.display()))?;
    serde_json::from_slice(&bytes).with_context(|| format!("JSON inválido en {}", path.display()))
}

/// Replaces the file atomically. The current file becomes the backup only
/// when `back_up_current` is set, so a damaged file never replaces a healthy
/// backup.
pub fn write_atomic<T: Serialize>(path: &Path, value: &T, back_up_current: bool) -> Result<()> {
    let _lock = SettingsLock::acquire()?;
    let parent = path
        .parent()
        .context("La ruta de configuración no tiene directorio padre")?;
    fs::create_dir_all(parent)?;
    let backup = path.with_extension("json.bak");
    let bytes = serde_json::to_vec_pretty(value)?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    temporary.write_all(&bytes)?;
    temporary.as_file().sync_all()?;
    if back_up_current && path.exists() {
        let _ = fs::copy(path, &backup);
    }
    temporary
        .persist(path)
        .map_err(|error| error.error)
        .context("No se pudo reemplazar el archivo de configuración")?;
    Ok(())
}

#[cfg(windows)]
pub(crate) struct SettingsLock(windows_sys::Win32::Foundation::HANDLE);

#[cfg(not(windows))]
pub(crate) struct SettingsLock;

impl SettingsLock {
    pub(crate) fn acquire() -> Result<Self> {
        #[cfg(windows)]
        {
            use windows_sys::Win32::{
                Foundation::{CloseHandle, WAIT_ABANDONED, WAIT_OBJECT_0, WAIT_TIMEOUT},
                System::Threading::{CreateMutexW, WaitForSingleObject},
            };
            let name: Vec<u16> = "Local\\com.sonidos.desktop.Settings\0"
                .encode_utf16()
                .collect();
            let handle = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
            if handle.is_null() {
                return Err(std::io::Error::last_os_error())
                    .context("No se pudo abrir el bloqueo de configuración");
            }
            let status = unsafe { WaitForSingleObject(handle, 5_000) };
            match status {
                WAIT_OBJECT_0 | WAIT_ABANDONED => Ok(Self(handle)),
                _ => {
                    let error = std::io::Error::last_os_error();
                    unsafe { CloseHandle(handle) };
                    if status == WAIT_TIMEOUT {
                        anyhow::bail!("Sonidos está usando la configuración en otro proceso");
                    }
                    Err(error).context("No se pudo bloquear la configuración de Sonidos")
                }
            }
        }
        #[cfg(not(windows))]
        Ok(Self)
    }
}

#[cfg(windows)]
impl Drop for SettingsLock {
    fn drop(&mut self) {
        use windows_sys::Win32::{Foundation::CloseHandle, System::Threading::ReleaseMutex};
        unsafe {
            ReleaseMutex(self.0);
            CloseHandle(self.0);
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn assert_round_trip(fixture: &[u8]) -> SettingsStore {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("sonidos.json");
        let expected: serde_json::Value = serde_json::from_slice(fixture).unwrap();
        fs::write(&path, fixture).unwrap();

        let store = SettingsStore::load(directory.path()).unwrap();
        assert!(store.recovery_warning.is_none());
        assert_eq!(serde_json::to_value(&store.data).unwrap(), expected);
        store.save().unwrap();

        let reloaded = SettingsStore::load(directory.path()).unwrap();
        assert!(reloaded.recovery_warning.is_none());
        assert_eq!(serde_json::to_value(&reloaded.data).unwrap(), expected);
        assert_eq!(read_json::<serde_json::Value>(&path).unwrap(), expected);
        reloaded
    }

    /// Makes the next saves fail by putting a folder where the file goes.
    pub(crate) fn break_saving(store: &SettingsStore) {
        let path = store.data_dir().join("sonidos.json");
        let _ = fs::remove_file(&path);
        fs::create_dir(&path).unwrap();
    }

    #[test]
    fn update_keeps_the_previous_data_when_the_change_or_the_save_fails() {
        let directory = tempfile::tempdir().unwrap();
        let mut store = SettingsStore::load(directory.path()).unwrap();
        let shown = store
            .update(|data| {
                data.settings.start_minimized = true;
                Ok(data.settings.start_minimized)
            })
            .unwrap();
        assert!(shown);
        let saved = SettingsStore::load(directory.path()).unwrap();
        assert!(saved.data.settings.start_minimized);

        let failed = store.update(|data| -> Result<()> {
            data.settings.start_minimized = false;
            data.sounds.clear();
            anyhow::bail!("cambio inválido")
        });
        assert!(failed.is_err());
        assert!(store.data.settings.start_minimized);

        break_saving(&store);
        let failed = store.update(|data| {
            data.settings.start_minimized = false;
            Ok(())
        });
        assert!(failed.is_err());
        assert!(store.data.settings.start_minimized);
    }

    #[test]
    fn preserves_the_v056_settings_format_and_values_on_save() {
        let store = assert_round_trip(include_bytes!("../tests/fixtures/sonidos.json"));
        // Options added later keep the behavior of v0.5.6.
        assert!(store.data.settings.manage_default_input);
        assert!(!store.data.settings.extra_audio_formats);
        assert!(!store.data.settings.normalize_audio);
    }

    #[test]
    fn preserves_every_v060_field_on_save() {
        let store = assert_round_trip(include_bytes!("../tests/fixtures/sonidos-v060.json"));
        let settings = &store.data.settings;
        assert!(!settings.manage_default_input);
        assert!(settings.extra_audio_formats && settings.normalize_audio);
        assert!(store.data.sounds[0].trim.is_some() && store.data.sounds[0].loudness.is_some());
        assert!(
            store
                .data
                .default_input_restore
                .as_ref()
                .is_some_and(|restore| restore.session.is_some())
        );
    }

    #[test]
    fn reads_the_settings_while_another_process_holds_them() {
        let directory = tempfile::tempdir().unwrap();
        fs::write(
            directory.path().join("sonidos.json"),
            include_bytes!("../tests/fixtures/sonidos-v060.json"),
        )
        .unwrap();
        let (held, release) = (
            std::sync::mpsc::channel::<()>(),
            std::sync::mpsc::channel::<()>(),
        );
        let (held_sender, held_receiver) = held;
        let (release_sender, release_receiver) = release;
        let holder = std::thread::spawn(move || {
            let _lock = SettingsLock::acquire().unwrap();
            held_sender.send(()).unwrap();
            let _ = release_receiver.recv_timeout(Duration::from_secs(10));
        });
        held_receiver.recv().unwrap();
        let started = Instant::now();
        let store = SettingsStore::load_unlocked(directory.path());
        release_sender.send(()).unwrap();
        holder.join().unwrap();
        assert!(started.elapsed() < Duration::from_secs(1));
        assert!(store.unwrap().data.settings.extra_audio_formats);
    }

    #[test]
    fn recovers_from_the_backup_when_the_main_file_is_missing() {
        let directory = tempfile::tempdir().unwrap();
        let healthy = include_bytes!("../tests/fixtures/sonidos-v060.json");
        fs::write(directory.path().join("sonidos.json.bak"), healthy).unwrap();
        let store = SettingsStore::load(directory.path()).unwrap();
        assert!(store.recovery_warning.is_some());
        let expected: serde_json::Value = serde_json::from_slice(healthy).unwrap();
        assert_eq!(serde_json::to_value(&store.data).unwrap(), expected);
    }

    #[test]
    fn a_damaged_file_never_replaces_the_backup_and_is_kept_aside() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("sonidos.json");
        let backup = directory.path().join("sonidos.json.bak");
        let healthy = include_bytes!("../tests/fixtures/sonidos-v060.json");
        fs::write(&path, b"{\"settings\": {").unwrap();
        fs::write(&backup, healthy).unwrap();

        let store = SettingsStore::load(directory.path()).unwrap();
        assert!(store.recovery_warning.is_some());
        store.save().unwrap();
        assert_eq!(fs::read(&backup).unwrap(), healthy);
        assert_eq!(
            fs::read(directory.path().join("sonidos.json.dañado")).unwrap(),
            b"{\"settings\": {"
        );

        // The main file is healthy again, so later saves back it up as usual.
        let reloaded = SettingsStore::load(directory.path()).unwrap();
        assert!(reloaded.recovery_warning.is_none());
        reloaded.save().unwrap();
        assert_eq!(fs::read(&backup).unwrap(), fs::read(&path).unwrap());
    }

    #[test]
    fn recovers_from_backup_without_touching_media() {
        let dir = std::env::temp_dir().join(format!("sonidos-settings-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("sonidos.json");
        fs::write(&path, b"{broken").unwrap();
        write_atomic(
            &dir.join("sonidos.json.bak"),
            &PersistedData::default(),
            true,
        )
        .unwrap();
        let store = SettingsStore::load(&dir).unwrap();
        assert!(store.recovery_warning.is_some());
        fs::remove_dir_all(dir).unwrap();
    }
}
