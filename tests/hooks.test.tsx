import { act, renderHook, waitFor } from "@testing-library/react";
import { expect, test, vi } from "vitest";
import { usePreference } from "../src/hooks/usePreference";
import { useSonidos } from "../src/hooks/useSonidos";
import { useVolumes } from "../src/hooks/useVolumes";
import { bootstrap, category, emitBackend, library, mockBackend, playback, sound } from "./fixtures";

test("actualiza la ruta de audio elegida desde la bandeja sin perder las preferencias", async () => {
  const settings = bootstrap().settings;
  mockBackend({ bootstrap: () => bootstrap({ settings: { ...settings, manageDefaultInput: false,
    audio: { ...settings.audio, virtualOutputDevice: "cable" } } }) });
  const { result } = renderHook(useSonidos);
  await waitFor(() => expect(result.current.data?.settings.audio.virtualOutputDevice).toBe("cable"));
  await act(async () => emitBackend("audio-settings-changed", settings.audio));
  expect(result.current.data?.settings.audio).toEqual(settings.audio);
  expect(result.current.data?.settings.manageDefaultInput).toBe(false);
  expect(result.current.data?.settings.root).toBe(settings.root);
});

test("muestra al abrir el aviso de la configuración recuperada", async () => {
  const warning = "La configuración principal estaba dañada y se recuperó la copia de seguridad.";
  mockBackend({ bootstrap: () => bootstrap({ recoveryWarning: warning }) });
  const { result } = renderHook(useSonidos);
  await waitFor(() => expect(result.current.data).toBeDefined());
  expect(result.current.error).toBe(warning);
});

test("consulta al reproducir en pantalla y reúne las resincronizaciones de foco y visibilidad", async () => {
  vi.useFakeTimers();
  const visibility = vi.spyOn(document, "visibilityState", "get").mockReturnValue("visible");
  const calls = mockBackend();
  const count = () => calls.filter(({ command }) => command === "get_playback_state").length;
  const advance = (ms: number) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
  const visibilityChange = () => document.dispatchEvent(new Event("visibilitychange"));
  const { result } = renderHook(useSonidos);
  await act(async () => {});
  expect(result.current.data).toBeDefined();
  await advance(1500);
  expect(count()).toBe(0);
  await act(async () => emitBackend("playback-changed", playback({ status: "reproduciendo", revision: 2 })));
  await advance(999);
  expect(count()).toBe(0);
  await advance(1);
  expect(count()).toBe(1);

  visibility.mockReturnValue("hidden");
  act(() => { visibilityChange(); });
  await advance(1500);
  expect(count()).toBe(1);
  visibility.mockReturnValue("visible");
  act(() => { visibilityChange(); window.dispatchEvent(new Event("focus")); });
  await advance(40);
  expect(count()).toBe(2);
  await act(async () => emitBackend("playback-changed", playback({ status: "pausado", revision: 3 })));
  await advance(1500);
  expect(count()).toBe(2);
});

test("acepta solo snapshots más recientes y procesa los eventos del backend", async () => {
  mockBackend();
  const { result } = renderHook(useSonidos);
  await waitFor(() => expect(result.current.data).toBeDefined());
  await act(async () => {
    await emitBackend("library-changed", library({ revision: 3, sounds: [sound("nuevo")] }));
    await emitBackend("library-changed", library({ revision: 2 }));
    await emitBackend("library-changed", library({ revision: 3 }));
    await emitBackend("playback-changed", playback({ revision: 4, status: "reproduciendo" }));
    await emitBackend("playback-changed", playback({ revision: 2 }));
    await emitBackend("playback-changed", playback({ revision: 4 }));
    await emitBackend("shuffle-changed", true);
    await emitBackend("configure-audio-requested", undefined);
    await emitBackend("backend-error", "Dispositivo no disponible");
  });
  expect(result.current.data?.library.sounds[0].id).toBe("nuevo");
  expect(result.current.data?.playback.status).toBe("reproduciendo");
  expect(result.current.shuffle).toBe(true);
  expect(result.current.audioRequest).toBe(1);
  expect(result.current.error).toBe("Dispositivo no disponible");
});

test("busca incluyendo subcategorías, alterna el orden y restablece filtros", async () => {
  const sounds = [sound("3", { categoryPath: "Voces\\Cortas" }), sound("1", { categoryPath: "Voces" }), sound("2")];
  mockBackend({ bootstrap: () => bootstrap({ library: library({ sounds, categories: [category("Voces")] }) }) });
  const { result } = renderHook(useSonidos);
  await waitFor(() => expect(result.current.visibleSounds).toHaveLength(3));
  act(() => {
    result.current.setSelectedCategory("Voces");
    result.current.setQuery(" TEMA ");
  });
  const visible = () => result.current.visibleSounds.map(({ id }) => id);
  expect(visible()).toEqual(["3", "1"]);
  act(() => result.current.cycleSort("name"));
  expect(visible()).toEqual(["1", "3"]);
  act(() => result.current.cycleSort("name"));
  expect(result.current.sort?.direction).toBe("descending");
  act(() => result.current.cycleSort("name"));
  expect(result.current.sort).toBeNull();
  act(() => result.current.cycleSort("name"));
  act(() => result.current.clearTableFilters());
  expect(result.current.query).toBe("");
  expect(result.current.sort).toBeNull();
  expect(result.current.selectedCategory).toBe("Voces");
});

test("busca sin distinguir tildes, también en Unicode descompuesto, y distingue la ñ", async () => {
  const sounds = [
    sound("1", { name: "Canción" }), sound("2", { name: "Cancio\u0301n del día" }), sound("3", { name: "Cancion vieja" }),
    sound("4", { name: "Niño" }), sound("5", { name: "Nin\u0303o" }), sound("6", { name: "Nino" }),
  ];
  mockBackend({ bootstrap: () => bootstrap({ library: library({ sounds }) }) });
  const { result } = renderHook(useSonidos);
  await waitFor(() => expect(result.current.visibleSounds).toHaveLength(6));
  const search = (query: string) => {
    act(() => result.current.setQuery(query));
    return result.current.visibleSounds.map(({ id }) => id);
  };
  expect(search("cancion")).toEqual(["1", "2", "3"]);
  expect(search("CANCIÓN")).toEqual(["1", "2", "3"]);
  expect(search("Cancio\u0301n")).toEqual(["1", "2", "3"]);
  expect(search("niño")).toEqual(["4", "5"]);
  expect(search("Nin\u0303o")).toEqual(["4", "5"]);
  expect(search("nino")).toEqual(["6"]);
  expect(search("nin")).toEqual(["6"]);
});

const isBoolean = (value: unknown): value is boolean => typeof value === "boolean";

test("lee preferencias y tolera JSON inválido o almacenamiento inaccesible", () => {
  localStorage.setItem("test.preference", "true");
  const load = () => renderHook(() => usePreference("test.preference", false, isBoolean));
  const stored = load();
  expect(stored.result.current[0]).toBe(true);
  stored.unmount();
  localStorage.setItem("test.preference", "{");
  const invalid = load();
  expect(invalid.result.current[0]).toBe(false);
  invalid.unmount();
  vi.spyOn(Storage.prototype, "getItem").mockImplementation(() => { throw new Error("denied"); });
  vi.spyOn(Storage.prototype, "setItem").mockImplementation(() => { throw new Error("denied"); });
  const unavailable = load();
  act(() => unavailable.result.current[1](true));
  expect(unavailable.result.current[0]).toBe(true);
});

test("actualiza y persiste los volúmenes separados y vinculados", async () => {
  const calls = mockBackend({ set_volumes: () => playback() });
  const { result } = renderHook(() => useVolumes(playback(), vi.fn(), vi.fn()));
  await act(async () => result.current.change("localVolume", 0));
  expect(result.current.values).toMatchObject({ localVolume: 0, transmitVolume: 0.7 });
  await act(async () => result.current.flush());
  expect(calls.at(-1)).toEqual({
    command: "set_volumes", args: { localVolume: 0, transmitVolume: 0.7, persist: true },
  });
  await act(async () => result.current.toggleLink());
  await act(async () => result.current.change("transmitVolume", 1));
  expect(result.current.values).toMatchObject({ localVolume: 1, transmitVolume: 1 });
  await act(async () => result.current.flush());
  expect(calls.at(-1)).toEqual({
    command: "set_volumes", args: { localVolume: 1, transmitVolume: 1, persist: true },
  });
});
