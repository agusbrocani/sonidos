use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub enum OutputMode {
    SoloYo,
    SoloOtros,
    #[default]
    Todos,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct AudioSettings {
    pub input_device: Option<String>,
    pub local_output_device: Option<String>,
    pub virtual_output_device: Option<String>,
    pub output_mode: OutputMode,
    pub local_volume: f32,
    pub transmit_volume: f32,
}

impl Default for AudioSettings {
    fn default() -> Self {
        Self {
            input_device: None,
            local_output_device: None,
            virtual_output_device: None,
            output_mode: OutputMode::Todos,
            local_volume: 0.8,
            transmit_volume: 0.8,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AppSettings {
    pub root: Option<String>,
    pub audio: AudioSettings,
    #[serde(skip_serializing_if = "is_enabled")]
    pub manage_default_input: bool,
    #[serde(skip_serializing_if = "is_disabled")]
    pub extra_audio_formats: bool,
    #[serde(skip_serializing_if = "is_disabled")]
    pub normalize_audio: bool,
    pub shortcuts_enabled: bool,
    pub start_minimized: bool,
    pub continuous_playback: bool,
    pub action_shortcuts: BTreeMap<String, String>,
}

fn is_enabled(value: &bool) -> bool {
    *value
}

fn is_disabled(value: &bool) -> bool {
    !value
}

impl Default for AppSettings {
    fn default() -> Self {
        let action_shortcuts = BTreeMap::from([
            ("playPause".into(), "Control+Shift+Space".into()),
            ("stop".into(), "Control+Shift+Backspace".into()),
        ]);
        Self {
            root: None,
            audio: AudioSettings::default(),
            manage_default_input: true,
            extra_audio_formats: false,
            normalize_audio: false,
            shortcuts_enabled: true,
            start_minimized: false,
            continuous_playback: true,
            action_shortcuts,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "camelCase")]
pub struct Fingerprint {
    pub size: u64,
    pub modified_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SoundIndexRecord {
    pub id: String,
    pub absolute_path: String,
    pub fingerprint: Fingerprint,
    #[serde(default)]
    pub shortcut: Option<String>,
    #[serde(flatten)]
    pub stats: SoundStats,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trim: Option<SoundTrim>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loudness: Option<MeasuredLoudness>,
    /// When the file was first missing, in milliseconds since the epoch. The
    /// record keeps the sound's data in case the file returns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub missing_since_ms: Option<i64>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SoundTrim {
    pub start_ms: u64,
    pub end_ms: u64,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct MeasuredLoudness {
    pub centi_lufs: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub centi_dbtp: Option<i32>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase", default)]
pub struct SoundStats {
    pub added_at_ms: Option<i64>,
    pub play_count: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Sound {
    pub id: String,
    pub name: String,
    pub relative_path: String,
    pub category_path: String,
    pub duration_ms: u64,
    pub shortcut: Option<String>,
    pub size: u64,
    pub modified_ms: u64,
    #[serde(flatten)]
    pub stats: SoundStats,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trim: Option<SoundTrim>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_duration_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Category {
    pub name: String,
    pub relative_path: String,
    pub child_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct LibrarySnapshot {
    pub root: Option<String>,
    pub categories: Vec<Category>,
    pub sounds: Vec<Sound>,
    pub warnings: Vec<String>,
    pub revision: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrashEntry {
    pub id: String,
    pub name: String,
    pub original_path: String,
    pub trashed_path: String,
    pub deleted_at: String,
    #[serde(flatten)]
    pub contents: TrashContents,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged, rename_all_fields = "camelCase")]
pub enum TrashContents {
    Category {
        category_sounds: Vec<SoundIndexRecord>,
    },
    Sound {
        sound_id: String,
        fingerprint: Fingerprint,
        shortcut: Option<String>,
        #[serde(flatten)]
        stats: SoundStats,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        trim: Option<SoundTrim>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        loudness: Option<MeasuredLoudness>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioDevice {
    pub id: String,
    pub name: String,
    pub is_default: bool,
    pub is_virtual: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct AudioDevices {
    pub inputs: Vec<AudioDevice>,
    pub outputs: Vec<AudioDevice>,
    pub virtual_available: bool,
    pub recommended_virtual_output: Option<String>,
    pub recommended_chat_input: Option<String>,
}

impl AudioDevices {
    pub fn virtual_output_for_chat(&self, saved: Option<&str>) -> Option<&str> {
        saved
            .and_then(|id| {
                self.outputs
                    .iter()
                    .find(|device| device.is_virtual && device.id == id)
            })
            .map(|device| device.id.as_str())
            .or(self.recommended_virtual_output.as_deref())
    }

    pub fn chat_input_for_default(&self) -> Option<&str> {
        self.recommended_chat_input.as_deref()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub enum PlaybackStatus {
    #[default]
    Detenido,
    Reproduciendo,
    Pausado,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaybackState {
    pub revision: u64,
    pub status: PlaybackStatus,
    pub sound_id: Option<String>,
    pub title: Option<String>,
    pub position_ms: u64,
    pub duration_ms: u64,
    pub output_mode: OutputMode,
    pub virtual_output_active: bool,
    pub local_volume: f32,
    pub transmit_volume: f32,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum OutputChange {
    Applied {
        audio: AudioSettings,
        playback: PlaybackState,
    },
    SetupRequired {
        devices: AudioDevices,
    },
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BootstrapData {
    pub library: LibrarySnapshot,
    pub settings: AppSettings,
    pub playback: PlaybackState,
    pub repeat_current: bool,
    pub devices: AudioDevices,
    pub trash: Vec<TrashEntry>,
    #[cfg(windows)]
    pub tool_updates_available: bool,
    /// Sent with the first data because the window is not listening to
    /// events while the settings load.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recovery_warning: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EmptyTrashFailure {
    pub name: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EmptyTrashResult {
    pub recycled: Vec<String>,
    pub failed: Vec<EmptyTrashFailure>,
}
