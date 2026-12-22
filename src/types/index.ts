export type OutputMode = "soloYo" | "soloOtros" | "todos";
export type PlaybackStatus = "detenido" | "reproduciendo" | "pausado";
export type ActionName = "playPause" | "stop" | "previous" | "next" | "shuffle" | "configureAudio";

export interface Sound {
  id: string;
  name: string;
  relativePath: string;
  categoryPath: string;
  durationMs: number;
  shortcut?: string;
  size: number;
  modifiedMs: number;
  addedAtMs: number | null;
  playCount: number;
  trim?: SoundTrim;
  sourceDurationMs?: number;
}

export interface SoundTrim { startMs: number; endMs: number; }

export interface Category {
  name: string;
  relativePath: string;
  childCount: number;
}

export interface LibrarySnapshot {
  root: string | null;
  categories: Category[];
  sounds: Sound[];
  warnings: string[];
  revision: number;
}

export interface AudioDevice {
  id: string;
  name: string;
  isDefault: boolean;
  isVirtual: boolean;
}

export interface AudioDevices {
  inputs: AudioDevice[];
  outputs: AudioDevice[];
  virtualAvailable: boolean;
  recommendedVirtualOutput?: string | null;
  recommendedChatInput?: string | null;
}

export interface AudioSettings {
  inputDevice?: string;
  localOutputDevice?: string;
  virtualOutputDevice?: string;
  outputMode: OutputMode;
  localVolume: number;
  transmitVolume: number;
}

export interface AppSettings {
  manageDefaultInput?: boolean;
  extraAudioFormats?: boolean;
  normalizeAudio?: boolean;
  root?: string;
  audio: AudioSettings;
  shortcutsEnabled: boolean;
  startMinimized: boolean;
  continuousPlayback: boolean;
  actionShortcuts: Partial<Record<ActionName, string>>;
}

export interface PlaybackState {
  revision: number;
  status: PlaybackStatus;
  soundId?: string;
  title?: string;
  positionMs: number;
  durationMs: number;
  outputMode: OutputMode;
  virtualOutputActive: boolean;
  localVolume: number;
  transmitVolume: number;
  error?: string;
}

export type OutputChange =
  | { status: "applied"; audio: AudioSettings; playback: PlaybackState }
  | { status: "setupRequired"; devices: AudioDevices };

export interface TrashEntry {
  id: string;
  soundId?: string;
  categorySounds?: unknown[];
  name: string;
  originalPath: string;
  trashedPath: string;
  deletedAt: string;
}

export interface BootstrapData {
  library: LibrarySnapshot;
  settings: AppSettings;
  playback: PlaybackState;
  repeatCurrent: boolean;
  devices: AudioDevices;
  trash: TrashEntry[];
  toolUpdatesAvailable?: boolean;
  recoveryWarning?: string;
}

export interface EmptyTrashResult {
  recycled: string[];
  failed: { name: string; reason: string }[];
}
