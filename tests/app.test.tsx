import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { expect, test } from "vitest";
import App from "../src/App";
import { bootstrap, category, emitBackend, library, mockBackend, playback, root, sound } from "./fixtures";

const button = (name: string | RegExp) => screen.getByRole("button", { name });
const ready = () => screen.findByRole("heading", { name: "Todos los sonidos" });

test("las opciones de formatos y normalización arrancan desactivadas y se guardan por separado", async () => {
  const initial = bootstrap();
  let current = initial.settings;
  const calls = mockBackend({ set_media_preferences: (args) => (current = { ...current, ...args }) });
  render(<App />);
  await ready();
  const user = userEvent.setup();
  await user.click(button("Preferencias"));
  const formats = screen.getByRole("checkbox", { name: "Incluir WAV, OGG y FLAC" });
  const normal = screen.getByRole("checkbox", { name: "Normalizar volumen" });
  expect(formats).not.toBeChecked();
  expect(normal).not.toBeChecked();
  await user.click(formats);
  await user.click(normal);
  expect(formats).toBeChecked();
  expect(normal).toBeChecked();
  expect(calls).toContainEqual({ command: "set_media_preferences", args: { extraAudioFormats: true } });
  expect(calls).toContainEqual({ command: "set_media_preferences", args: { normalizeAudio: true } });
});

test("arranca con el snapshot del backend e informa si falla", async () => {
  const calls = mockBackend();
  const app = render(<App />);
  expect(screen.getByText("Preparando Sonidos…")).toBeVisible();
  await ready();
  expect(screen.getByText("Tema 1")).toBeVisible();
  expect(calls[0].command).toBe("bootstrap");
  app.unmount();

  mockBackend({ bootstrap: () => { throw new Error("Biblioteca no disponible"); } });
  render(<App />);
  expect(await screen.findByText("No se pudo iniciar Sonidos")).toBeVisible();
  expect(screen.getByText(/Biblioteca no disponible/)).toBeVisible();
});

test("selecciona, reproduce, pausa y reanuda desde la tabla", async () => {
  let revision = 1;
  const calls = mockBackend({
    play_sound: (args) => {
      revision += 1;
      return playback({ soundId: String((args as { soundId: string }).soundId), revision,
        status: revision === 3 ? "pausado" : "reproduciendo" });
    },
  });
  render(<App />);
  await ready();
  const user = userEvent.setup();
  const row = screen.getByRole("row", { name: /Tema 1/ });
  await user.click(within(row).getByText("Tema 1"));
  expect(row).toHaveAttribute("aria-selected", "true");
  expect(calls.some(({ command }) => command === "play_sound")).toBe(false);
  await user.dblClick(within(row).getByText("Tema 1"));
  expect(calls).toContainEqual({ command: "play_sound", args: { soundId: "1", toggleExisting: false } });
  await user.click(within(row).getByRole("button", { name: "Pausar Tema 1" }));
  await user.click(await within(row).findByRole("button", { name: "Reanudar Tema 1" }));
  expect(calls.filter(({ command, args }) => command === "play_sound" && (args as { toggleExisting: boolean }).toggleExisting))
    .toHaveLength(2);
});

test("valida los nombres y envía renombrado, movimiento y creación al backend", async () => {
  const initial = bootstrap({ library: library({
    categories: [category("Voces")], sounds: [sound("1"), sound("2")],
  }) });
  const calls = mockBackend({
    bootstrap: () => initial, rename_sound: () => initial.library,
    move_sound: () => initial.library, create_category: () => initial.library,
  });
  render(<App />);
  await ready();
  const user = userEvent.setup();
  const actions = within(screen.getByRole("row", { name: /Tema 1/ }));
  await user.click(actions.getByRole("button", { name: "Acciones para Tema 1" }));
  await user.click(actions.getByText("Renombrar"));
  expect(button("Guardar")).toBeDisabled();
  const name = screen.getByLabelText("Nombre del sonido");
  fireEvent.change(name, { target: { value: "tEMA 2" } });
  expect(screen.getByText("Ya existe un elemento con ese nombre.")).toBeVisible();
  expect(button("Guardar")).toBeDisabled();
  fireEvent.change(name, { target: { value: "Tema v1.2" } });
  await user.click(button("Guardar"));
  expect(calls).toContainEqual({ command: "rename_sound", args: { soundId: "1", name: "Tema v1.2" } });
  await user.click(actions.getByRole("button", { name: "Acciones para Tema 1" }));
  await user.click(actions.getByText("Renombrar"));
  fireEvent.change(screen.getByLabelText("Nombre del sonido"), { target: { value: "tema 1" } });
  await user.click(button("Guardar"));
  expect(calls).toContainEqual({ command: "rename_sound", args: { soundId: "1", name: "tema 1" } });
  await user.click(actions.getByRole("button", { name: "Acciones para Tema 1" }));
  await user.click(actions.getByText("Mover"));
  expect(button("Mover")).toBeDisabled();
  await user.selectOptions(screen.getByLabelText("Categoría de destino"), "Voces");
  await user.click(button("Mover"));
  expect(calls).toContainEqual({ command: "move_sound", args: { soundId: "1", category: "Voces" } });
  await user.click(screen.getByTitle("Nueva categoría"));
  fireEvent.change(screen.getByLabelText("Nombre de la categoría"), { target: { value: "Cortos" } });
  await user.click(button("Crear"));
  expect(calls).toContainEqual({ command: "create_category", args: { parent: "", name: "Cortos" } });
});

test("reproduce, pausa, salta, busca y alterna los modos desde el reproductor", async () => {
  const current = playback({ soundId: "1", revision: 2, durationMs: 125_000, status: "reproduciendo" });
  const calls = mockBackend({
    skip_playback: () => current,
    toggle_pause: () => ({ ...current, revision: 3, status: "pausado" }),
    stop_playback: () => playback({ revision: 4 }),
    seek_playback: () => ({ ...current, revision: 5 }),
    set_continuous_playback: (args) => (args as { enabled: boolean }).enabled,
    set_repeat_current: (args) => (args as { enabled: boolean }).enabled,
    set_shuffle: () => emitBackend("shuffle-changed", true),
  });
  render(<App />);
  await ready();
  const user = userEvent.setup();
  await user.click(button("Reproducir"));
  await user.click(await screen.findByRole("button", { name: "Pausar" }));
  await screen.findByRole("button", { name: "Reanudar" });
  fireEvent.change(screen.getByRole("slider", { name: "Progreso" }), { target: { value: "12000" } });
  await user.click(button("Anterior"));
  await user.click(button("Siguiente"));
  await user.click(button("Detener"));
  await user.click(button("Reproducción continua"));
  expect(button("Reproducción continua")).toHaveTextContent("Solo este");
  await user.click(button("Reproducción continua"));
  expect(button("Reproducción continua")).toHaveTextContent("Continuar");
  await user.click(button("Bucle de este tema"));
  await user.click(button("Reproducción aleatoria"));
  expect(button("Bucle de este tema")).toHaveAttribute("aria-pressed", "true");
  expect(button("Reproducción aleatoria")).toHaveAttribute("aria-pressed", "true");
  expect(calls).toEqual(expect.arrayContaining([
    { command: "skip_playback", args: { previous: true } },
    { command: "skip_playback", args: { previous: false } },
    { command: "toggle_pause", args: {} },
    { command: "stop_playback", args: {} },
    { command: "seek_playback", args: { positionMs: 12000 } },
    { command: "set_shuffle", args: { soundIds: ["1"] } },
  ]));
});

test("conserva el flujo de configuración de audio cuando falta el cable", async () => {
  const initial = bootstrap();
  const speaker = { id: "speakers", name: "Parlantes", isDefault: true, isVirtual: false };
  const devices = { ...initial.devices, outputs: [speaker] };
  const calls = mockBackend({
    bootstrap: () => bootstrap({ devices }),
    list_audio_devices: () => devices,
    install_vb_cable: () => devices,
    set_output: () => ({ status: "setupRequired", devices }),
    configure_audio: (args) => ({ ...initial.settings, audio: (args as { audio: unknown }).audio }),
  });
  render(<App />);
  await ready();
  const user = userEvent.setup();
  expect(screen.getByRole("slider", { name: "Yo" })).toHaveAttribute("min", "0");
  expect(screen.getByRole("slider", { name: "Yo" })).toHaveAttribute("max", "1");
  await user.selectOptions(screen.getByLabelText("Destino"), "soloOtros");
  expect(await screen.findByText("Para usar Solo los demás, conectá la salida de chat.")).toBeVisible();
  await user.click(button("Instalar VB-CABLE"));
  await user.click(button("Guardar salida local"));
  expect(calls).toContainEqual({ command: "set_output", args: { outputMode: "soloOtros" } });
  expect(calls.some(({ command }) => command === "install_vb_cable")).toBe(true);
  expect(calls).toContainEqual({
    command: "configure_audio", args: { audio: expect.objectContaining({ outputMode: "soloYo" }), manageDefaultInput: true },
  });
});

test("permite conservar el micrófono predeterminado al activar el chat", async () => {
  const initial = bootstrap();
  const speaker = { id: "speakers", name: "Parlantes", isDefault: true, isVirtual: false };
  const microphone = { id: "mic", name: "Micrófono", isDefault: true, isVirtual: false };
  const cable = { id: "cable", name: "CABLE Input", isDefault: false, isVirtual: true };
  const devices = { ...initial.devices, outputs: [speaker, cable], inputs: [microphone], virtualAvailable: true,
    recommendedVirtualOutput: cable.id };
  const calls = mockBackend({
    bootstrap: () => bootstrap({ devices }),
    list_audio_devices: () => devices,
    configure_audio: (args) => ({ ...initial.settings, ...(args as object) }),
  });
  render(<App />);
  await ready();
  const user = userEvent.setup();
  await user.click(button(/Configurar audio/));
  const toggle = await screen.findByRole("checkbox", { name: "Cambiar automáticamente el micrófono predeterminado de Windows" });
  expect(toggle).toBeChecked();
  await user.click(toggle);
  expect(screen.getByText("En Discord, elegí", { exact: false })).toHaveTextContent("En Discord, elegí CABLE Output como micrófono.");
  await user.click(button("Activar salida de chat"));
  expect(calls).toContainEqual({
    command: "configure_audio", args: { audio: expect.objectContaining({ virtualOutputDevice: cable.id }), manageDefaultInput: false },
  });
});

test("permite cancelar la captura de atajos y guardar una combinación", async () => {
  const calls = mockBackend({
    set_shortcut_capture: () => true,
    set_shortcut: () => bootstrap().settings,
  });
  render(<App />);
  await ready();
  const user = userEvent.setup();
  await user.click(button("Preferencias"));
  const assign = button("Asignar atajo a Detener");
  await user.click(assign);
  const dialog = await screen.findByRole("dialog", { name: "Asignar atajo" });
  // Native Escape dispatches a cancel event on HTMLDialogElement.
  fireEvent(dialog, new Event("cancel", { cancelable: true }));
  await waitFor(() => expect(dialog).not.toBeInTheDocument());
  expect(calls).toContainEqual({ command: "set_shortcut_capture", args: { active: false } });
  await user.click(assign);
  const capture = await screen.findByRole("button", { name: "Presioná el atajo acá" });
  fireEvent.keyDown(capture, { key: "k", code: "KeyK", ctrlKey: true, altKey: true });
  await user.click(button("Guardar"));
  expect(calls).toContainEqual({ command: "set_shortcut_capture", args: { active: true } });
  expect(calls).toContainEqual({
    command: "set_shortcut", args: { target: "action:stop", accelerator: "Control+Alt+K" },
  });
});

test("restaura la papelera y confirma antes de vaciarla", async () => {
  const entry = { id: "deleted", name: "Audio de prueba", originalPath: `${root}\\audio.mp3`,
    trashedPath: "trash/audio.mp3", deletedAt: "2025-01-01T12:00:00Z" };
  const calls = mockBackend({
    get_trash: () => [entry],
    restore_trash: () => library(),
    empty_trash: () => ({ recycled: [entry.name], failed: [] }),
  });
  render(<App />);
  await ready();
  const user = userEvent.setup();
  await user.click(button("Papelera"));
  await user.click(await screen.findByRole("button", { name: "Restaurar" }));
  expect(calls).toContainEqual({ command: "restore_trash", args: { entryId: entry.id } });
  await user.click(button("Vaciar a Papelera de reciclaje"));
  expect(calls.some(({ command }) => command === "empty_trash")).toBe(false);
  const confirmation = screen.getByRole("alertdialog");
  await user.click(within(confirmation).getByRole("button", { name: "Sí" }));
  expect(calls.some(({ command }) => command === "empty_trash")).toBe(true);
});

test("lee y conserva las claves y los formatos de personalización existentes", async () => {
  const layout = { order: ["play", "category", "name", "duration", "shortcut", "actions"],
    widths: { name: 245 }, visibleOptional: ["playCount"] };
  localStorage.setItem("sonidos.theme", '"light"');
  localStorage.setItem("sonidos.tableLayout", JSON.stringify(layout));
  localStorage.setItem("sonidos.linkedVolumes", "true");
  mockBackend();
  render(<App />);
  await ready();
  expect(button("Cambiar a modo oscuro")).toBeVisible();
  expect(button("Vincular volúmenes")).toHaveAttribute("aria-pressed", "true");
  expect(screen.getAllByRole("columnheader").map((header) => header.getAttribute("aria-label")))
    .toEqual(["Reproducir", "Categoría", "Nombre", "Duración", "Atajo", "Reproducciones", "Acciones"]);
  expect(JSON.parse(localStorage.getItem("sonidos.theme")!)).toBe("light");
  expect(JSON.parse(localStorage.getItem("sonidos.tableLayout")!)).toEqual(layout);
  expect(JSON.parse(localStorage.getItem("sonidos.linkedVolumes")!)).toBe(true);
  await act(async () => emitBackend("backend-error", "Mensaje de prueba"));
  expect(screen.getByRole("alert")).toHaveTextContent("Mensaje de prueba");
});

test("un aviso emitido al iniciar sigue visible después de cargar la biblioteca", async () => {
  const warning = "No se activaron todos los atajos. Control+1: Windows u otra aplicación ya lo usa";
  const calls = mockBackend({ bootstrap: async () => {
    await emitBackend("backend-error", warning);
    return bootstrap();
  } });
  render(<App />);
  await ready();
  await waitFor(() => expect(calls.some(({ command }) => command === "set_playback_queue")).toBe(true));
  expect(screen.getByRole("alert")).toHaveTextContent(warning);
});
