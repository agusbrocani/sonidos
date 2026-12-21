use crate::models::{AppSettings, SoundIndexRecord, TrashEntry};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct PersistedData {
    pub settings: AppSettings,
    pub sounds: Vec<SoundIndexRecord>,
    pub trash: Vec<TrashEntry>,
    pub default_input_restore: Option<DefaultInputRestore>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase", default)]
pub struct DefaultInputRestore {
    pub target_endpoint: String,
    pub console: Option<String>,
    pub multimedia: Option<String>,
    pub communications: Option<String>,
}

pub struct SettingsStore {
    path: PathBuf,
    pub data: PersistedData,
    pub recovery_warning: Option<String>,
}

impl SettingsStore {
    pub fn load(data_dir: &Path) -> Result<Self> {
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
        })
    }

    pub fn save(&self) -> Result<()> {
        write_atomic(&self.path, &self.data)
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
