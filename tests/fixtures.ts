import { emit } from "@tauri-apps/api/event";
import { mockIPC } from "@tauri-apps/api/mocks";
import type { InvokeArgs } from "@tauri-apps/api/core";
import type { AudioSettings, BootstrapData, Category, LibrarySnapshot, PlaybackState, Sound } from "../src/types";

export const root = "C:\\Audio";

export function sound(id: string, properties: Partial<Sound> = {}): Sound {
  return {
    id, name: `Tema ${id}`, relativePath: `Tema ${id}.mp3`, categoryPath: "",
    durationMs: 125_000, size: 1_500_000, modifiedMs: 0, addedAtMs: null, playCount: 0,
    ...properties,
  };
}

export function category(relativePath: string, childCount = 0): Category {
  return { name: relativePath.split("\\").at(-1)!, relativePath, childCount };
}

export function library(properties: Partial<LibrarySnapshot> = {}): LibrarySnapshot {
  return { root, categories: [], sounds: [sound("1")], warnings: [], revision: 1, ...properties };
}

export function playback(properties: Partial<PlaybackState> = {}): PlaybackState {
  return {
    revision: 1, status: "detenido", positionMs: 0, durationMs: 0, outputMode: "soloYo",
    virtualOutputActive: false, localVolume: 0.8, transmitVolume: 0.7, ...properties,
  };
}

export function bootstrap(properties: Partial<BootstrapData> = {}): BootstrapData {
  return {
    library: library(),
    playback: playback(),
    settings: {
      root, audio: { outputMode: "soloYo", localVolume: 0.8, transmitVolume: 0.7 },
      shortcutsEnabled: true, startMinimized: false, continuousPlayback: true, actionShortcuts: {},
    },
    repeatCurrent: false,
    devices: { inputs: [], outputs: [], virtualAvailable: false },
    trash: [],
    ...properties,
  };
}

interface BackendEvents {
  "library-changed": LibrarySnapshot;
  "playback-changed": PlaybackState;
  "backend-error": string;
  "shuffle-changed": boolean;
  "configure-audio-requested": undefined;
  "audio-settings-changed": AudioSettings;
}

export function emitBackend<K extends keyof BackendEvents>(name: K, value: BackendEvents[K]) {
  return emit(name, value);
}

type Handler = (args?: InvokeArgs) => unknown;

export function mockBackend(overrides: Record<string, Handler> = {}) {
  const initial = bootstrap();
  const calls: { command: string; args?: InvokeArgs }[] = [];
  const commands: Record<string, Handler> = {
    bootstrap: () => initial,
    get_playback_state: () => initial.playback,
    library_snapshot: () => null,
    set_library_explorer_order: () => undefined,
    set_playback_queue: () => undefined,
    "plugin:app|version": () => "0.5.6",
    ...overrides,
  };
  mockIPC((command, args) => {
    calls.push({ command, args });
    if (!Object.hasOwn(commands, command)) throw new Error(`Unexpected IPC command: ${command}`);
    return commands[command](args);
  }, { shouldMockEvents: true });
  return calls;
}
