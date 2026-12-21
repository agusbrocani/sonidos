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

pub struct SettingsStore {
    path: PathBuf,
    pub data: PersistedData,
    pub recovery_warning: Option<String>,
    pending_plays: Cell<Option<Instant>>,
}

impl SettingsStore {
    pub fn load(data_dir: &Path) -> Result<Self> {
        let _lock = SettingsLock::acquire()?;
        fs::create_dir_all(data_dir).context("No se pudo crear el directorio local de Sonidos")?;
        let data_dir = data_dir
            .canonicalize()
            .context("No se pudo resolver el directorio local de Sonidos")?;
        let path = data_dir.join("sonidos.json");
        let backup = data_dir.join("sonidos.json.bak");
        let (data, recovery_warning) = if !path.exists() {
            (PersistedData::default(), None)
        } else {
            match read_json(&path) {
                Ok(data) => (data, None),
                Err(primary_error) => match read_json(&backup) {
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
            }
        };
        Ok(Self {
            path,
            data,
            recovery_warning,
            pending_plays: Cell::default(),
        })
    }

    pub fn save(&self) -> Result<()> {
        write_atomic(&self.path, &self.data)?;
        self.pending_plays.set(None);
        Ok(())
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

pub fn write_atomic<T: Serialize>(path: &Path, value: &T) -> Result<()> {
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
    if path.exists() {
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
mod tests {
    use super::*;

    #[test]
    fn preserves_the_v056_settings_format_and_values_on_save() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("sonidos.json");
        let fixture = include_bytes!("../tests/fixtures/sonidos.json");
        let expected: serde_json::Value = serde_json::from_slice(fixture).unwrap();
        fs::write(&path, fixture).unwrap();

        let store = SettingsStore::load(directory.path()).unwrap();
        assert!(store.recovery_warning.is_none());
        assert_eq!(serde_json::to_value(&store.data).unwrap(), expected);
        store.save().unwrap();

        let reloaded = SettingsStore::load(directory.path()).unwrap();
        assert!(reloaded.recovery_warning.is_none());
        assert_eq!(serde_json::to_value(reloaded.data).unwrap(), expected);
        assert_eq!(read_json::<serde_json::Value>(&path).unwrap(), expected);
    }

    #[test]
    fn recovers_from_backup_without_touching_media() {
        let dir = std::env::temp_dir().join(format!("sonidos-settings-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("sonidos.json");
        fs::write(&path, b"{broken").unwrap();
        write_atomic(&dir.join("sonidos.json.bak"), &PersistedData::default()).unwrap();
        let store = SettingsStore::load(&dir).unwrap();
        assert!(store.recovery_warning.is_some());
        fs::remove_dir_all(dir).unwrap();
    }
}
