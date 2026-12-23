import { Channel, invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { open } from "@tauri-apps/plugin-dialog";
import type {
  AppSettings,
  AudioDevices,
  AudioSettings,
  BootstrapData,
  EmptyTrashResult,
  LibrarySnapshot,
  OutputChange,
  OutputMode,
  PlaybackState,
  SoundTrim,
  TrashEntry,
} from "../types";

export interface ImportProgress {
  stage: "validating" | "preparing" | "information" | "connecting" | "downloading" | "converting" | "checking" | "saving";
  fraction: number | null;
  /** Bytes received while downloading the audio or the import tools. */
  received?: number | null;
  /** Expected download size in bytes, when it is known. */
  total?: number | null;
  /** Recent average download speed in bytes per second. */
  speed?: number | null;
}

type ImportOutcome = { status: "completed"; filename: string } | { status: "cancelled" }
  | { status: "blocked"; message: string };

export const api = {
  bootstrap: () => invoke<BootstrapData>("bootstrap"),
  importAudio: (url: string, root: string, category: string, onProgress: (value: ImportProgress) => void) =>
    invoke<ImportOutcome>("start_audio_import", { url, root, category, progress: new Channel(onProgress) }),
  cancelImport: () => invoke<void>("cancel_audio_import"),
  refreshImportTools: () => invoke<void>("refresh_import_tools"),
  chooseRoot: async () => {
    const selected = await open({ directory: true, multiple: false, title: "Elegí la carpeta de sonidos" });
    return typeof selected === "string" ? invoke<LibrarySnapshot>("set_library_root", { path: selected }) : null;
  },
  rescan: () => invoke<LibrarySnapshot>("rescan_library"),
  librarySnapshot: (afterRevision: number) =>
    invoke<LibrarySnapshot | null>("library_snapshot", { afterRevision }),
  setLibraryExplorerOrder: (enabled: boolean) => invoke<void>("set_library_explorer_order", { enabled }),
  createCategory: (parent: string, name: string) =>
    invoke<LibrarySnapshot>("create_category", { parent, name }),
  renameCategory: (path: string, name: string) =>
    invoke<LibrarySnapshot>("rename_category", { path, name }),
  trashCategory: (path: string) => invoke<LibrarySnapshot>("delete_category", { path }),
  moveSound: (soundId: string, category: string) =>
    invoke<LibrarySnapshot>("move_sound", { soundId, category }),
  renameSound: (soundId: string, name: string) =>
    invoke<LibrarySnapshot>("rename_sound", { soundId, name }),
  play: (soundId: string, toggleExisting = false) => invoke<PlaybackState>("play_sound", { soundId, toggleExisting }),
  setPlaybackQueue: (soundIds: string[]) => invoke<void>("set_playback_queue", { soundIds }),
  setContinuousPlayback: (enabled: boolean) => invoke<boolean>("set_continuous_playback", { enabled }),
  setRepeatCurrent: (enabled: boolean) => invoke<boolean>("set_repeat_current", { enabled }),
  toggleShuffle: (soundIds: string[]) => invoke<void>("set_shuffle", { soundIds }),
  skip: (previous: boolean) => invoke<PlaybackState>("skip_playback", { previous }),
  togglePause: () => invoke<PlaybackState>("toggle_pause"),
  stop: () => invoke<PlaybackState>("stop_playback"),
  seek: (positionMs: number) => invoke<PlaybackState>("seek_playback", { positionMs }),
  playbackState: () => invoke<PlaybackState>("get_playback_state"),
  setOutput: (outputMode: OutputMode) => invoke<OutputChange>("set_output", { outputMode }),
  setVolumes: (localVolume: number, transmitVolume: number, persist: boolean) =>
    invoke<PlaybackState>("set_volumes", { localVolume, transmitVolume, persist }),
  devices: () => invoke<AudioDevices>("list_audio_devices"),
  installCable: () => invoke<AudioDevices>("install_vb_cable"),
  configureAudio: (audio: AudioSettings, manageDefaultInput: boolean) =>
    invoke<AppSettings>("configure_audio", { audio, manageDefaultInput }),
  openCableDownload: () => invoke<void>("open_vb_cable_download"),
  setShortcut: (target: string, accelerator?: string) =>
    invoke<AppSettings>("set_shortcut", { target, accelerator: accelerator || null }),
  setShortcutCapture: (active: boolean) => invoke<boolean>("set_shortcut_capture", { active }),
  setShortcutsEnabled: (enabled: boolean) =>
    invoke<AppSettings>("set_shortcuts_enabled", { enabled }),
  setStartMinimized: (enabled: boolean) => invoke<AppSettings>("set_start_minimized", { enabled }),
  setMediaPreferences: (prefs: Pick<AppSettings, "extraAudioFormats" | "normalizeAudio">) =>
    invoke<AppSettings>("set_media_preferences", prefs),
  setSoundTrim: (soundId: string, trim: SoundTrim | null) =>
    invoke<LibrarySnapshot>("set_sound_trim", { soundId, trim }),
  trashSound: (soundId: string) => invoke<LibrarySnapshot>("trash_sound", { soundId }),
  restoreTrash: (entryId: string) => invoke<LibrarySnapshot>("restore_trash", { entryId }),
  emptyTrash: () => invoke<EmptyTrashResult>("empty_trash"),
  trash: () => invoke<TrashEntry[]>("get_trash"),
};

export async function listenForBackend(
  onLibrary: (value: LibrarySnapshot) => void,
  onPlayback: (value: PlaybackState) => void,
  onError: (message: string) => void,
  onShuffle: (enabled: boolean) => void,
  onConfigureAudio: () => void,
  onAudioSettings: (audio: AudioSettings) => void,
): Promise<UnlistenFn> {
  const unlisteners = await Promise.all([
    listen<LibrarySnapshot>("library-changed", (event) => onLibrary(event.payload)),
    listen<PlaybackState>("playback-changed", (event) => onPlayback(event.payload)),
    listen<string>("backend-error", (event) => onError(event.payload)),
    listen<boolean>("shuffle-changed", (event) => onShuffle(event.payload)),
    listen("configure-audio-requested", onConfigureAudio),
    listen<AudioSettings>("audio-settings-changed", (event) => onAudioSettings(event.payload)),
  ]);
  return () => unlisteners.forEach((unlisten) => unlisten());
}
