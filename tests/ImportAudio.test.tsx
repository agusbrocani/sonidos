import { act, fireEvent, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { Channel } from "@tauri-apps/api/core";
import { expect, test, vi } from "vitest";
import type { ImportProgress } from "../src/api/tauri";
import { ImportAudio } from "../src/components/ImportAudio";
import { transferDetail } from "../src/importProgress";
import { category, library, mockBackend, root } from "./fixtures";

const link = "https://www.youtube.com/watch?v=U5HUuekZQlE&list=RDU5HUuekZQlE";
const importButton = () => screen.getByRole("button", { name: "Importar audio" });
const dialog = () => screen.getByRole("dialog", { name: "Importar audio" });
const urlInput = () => screen.getByLabelText("Enlace de YouTube");

test("marca enlaces inválidos y propone la categoría activa", async () => {
  const calls = mockBackend();
  render(<ImportAudio library={library({ categories: [category("Voces")] })} selected="Voces" trashOpen={false} />);
  await userEvent.click(importButton());
  expect(screen.getByLabelText("Carpeta de destino")).toHaveValue("Voces");
  expect(screen.getByLabelText("Ruta absoluta de destino")).toHaveTextContent("C:/Audio/Voces");
  fireEvent.change(urlInput(), { target: { value: "https://example.com/video" } });
  expect(urlInput()).toHaveAttribute("aria-invalid", "true");
  expect(within(dialog()).getByRole("button", { name: "Importar" })).toBeDisabled();
  expect(calls.some(({ command }) => command === "start_audio_import")).toBe(false);
});

function pendingImport() {
  type Outcome = { status: "completed"; filename: string } | { status: "cancelled" };
  let resolve!: (outcome: Outcome) => void;
  let reject!: (reason: string) => void;
  const outcome = new Promise<Outcome>((complete, fail) => { resolve = complete; reject = fail; });
  let channel: Channel<ImportProgress> | undefined;
  const calls = mockBackend({
    start_audio_import: (args) => {
      channel = (args as { progress: Channel<ImportProgress> }).progress;
      return outcome;
    },
    cancel_audio_import: () => { resolve({ status: "cancelled" }); },
  });
  return {
    calls, resolve, reject,
    async progress(stage: ImportProgress["stage"], fraction: number | null = null, transfer: Partial<ImportProgress> = {}) {
      if (!channel) throw new Error("The import has not started");
      await act(async () => channel?.onmessage({ stage, fraction, ...transfer }));
    },
  };
}

async function start() {
  const pending = pendingImport();
  const user = userEvent.setup();
  render(<ImportAudio library={library({ categories: [category("Voces")] })} selected="Voces" trashOpen={false} />);
  await user.click(importButton());
  fireEvent.change(urlInput(), { target: { value: link } });
  await user.click(within(dialog()).getByRole("button", { name: "Importar" }));
  expect(pending.calls).toContainEqual({
    command: "start_audio_import", args: { url: link, root, category: "Voces", progress: expect.any(Object) },
  });
  expect(urlInput()).toHaveAttribute("readonly");
  expect(screen.getByLabelText("Carpeta de destino")).toBeDisabled();
  return { pending, user };
}

test("continúa en segundo plano desde la consulta y avisa al guardar el MP3", async () => {
  const { pending, user } = await start();
  await pending.progress("information");
  expect(within(dialog()).getByText("Obteniendo información…")).toBeVisible();
  await user.click(screen.getByRole("button", { name: "Seguir en segundo plano" }));
  expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  expect(pending.calls.some(({ command }) => command === "cancel_audio_import")).toBe(false);
  await pending.progress("connecting");
  expect(screen.getByText("Esperando el audio de YouTube…")).toBeVisible();
  await pending.progress("downloading", 0.5);
  expect(screen.getByRole("progressbar", { name: "Descargando audio…" })).toHaveAttribute("value", "0.5");
  await act(async () => pending.resolve({ status: "completed", filename: "Tema.mp3" }));
  expect(screen.getByRole("status")).toHaveTextContent("Descarga completada. Se guardó Tema.mp3");
  expect(pending.calls.some(({ command }) => command === "play_sound")).toBe(false);
});

test("confirma la cancelación antes de llamar al backend", async () => {
  const { pending, user } = await start();
  await pending.progress("downloading");
  await user.click(screen.getByRole("button", { name: "Cancelar descarga" }));
  expect(pending.calls.some(({ command }) => command === "cancel_audio_import")).toBe(false);
  await user.click(within(screen.getByRole("alertdialog")).getByRole("button", { name: "Cancelar importación" }));
  expect(pending.calls.some(({ command }) => command === "cancel_audio_import")).toBe(true);
  expect(await screen.findByText("Importación cancelada.")).toBeVisible();
});

test("conserva el mensaje de etapa y ofrece reintentar si la transferencia falla", async () => {
  const { pending, user } = await start();
  await pending.progress("connecting");
  await user.click(screen.getByRole("button", { name: "Seguir en segundo plano" }));
  await act(async () => pending.reject("No se pudo iniciar la descarga del audio. El servidor rechazó el acceso al archivo (HTTP 403)."));
  expect(screen.getByRole("alert")).toHaveTextContent(/iniciar la descarga.*HTTP 403/);
  await user.click(screen.getByRole("button", { name: "Reintentar" }));
  // The retry imports again in the background, without opening the form.
  expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  const imports = pending.calls.filter(({ command }) => command === "start_audio_import");
  expect(imports).toHaveLength(2);
  expect({ ...imports[1].args, progress: undefined }).toEqual({ ...imports[0].args, progress: undefined });
});

test("el aviso de error queda hasta que lo cerrás y el de éxito se cierra solo", async () => {
  vi.useFakeTimers({ shouldAdvanceTime: true });
  try {
    const { pending, user } = await start();
    await act(async () => pending.reject("Falló la descarga del audio. El servidor rechazó el acceso al archivo (HTTP 403)."));
    await act(async () => { vi.advanceTimersByTime(10 * 60_000); });
    expect(screen.getByRole("alert")).toHaveTextContent("HTTP 403");
    await user.click(screen.getByRole("button", { name: "Cerrar aviso" }));
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();

    await user.click(importButton());
    fireEvent.change(urlInput(), { target: { value: link } });
    mockBackend({ start_audio_import: () => ({ status: "completed", filename: "Tema.mp3" }) });
    await user.click(within(dialog()).getByRole("button", { name: "Importar" }));
    expect(await screen.findByText(/Descarga completada/)).toBeVisible();
    await act(async () => { vi.advanceTimersByTime(6000); });
    expect(screen.queryByText(/Descarga completada/)).not.toBeInTheDocument();
  } finally {
    vi.useRealTimers();
  }
});

test("reintenta en segundo plano con el mismo enlace y la misma carpeta", async () => {
  let attempts = 0;
  const calls = mockBackend({
    start_audio_import: () => {
      attempts += 1;
      return attempts === 1 ? Promise.reject("Falló la descarga del audio. El servidor rechazó el acceso al archivo (HTTP 403).")
        : { status: "completed", filename: "Tema.mp3" };
    },
  });
  const user = userEvent.setup();
  render(<ImportAudio library={library({ categories: [category("Voces")] })} selected="" trashOpen={false} />);
  await user.click(importButton());
  fireEvent.change(urlInput(), { target: { value: link } });
  fireEvent.change(screen.getByLabelText("Carpeta de destino"), { target: { value: "Voces" } });
  await user.click(within(dialog()).getByRole("button", { name: "Importar" }));
  expect(await screen.findByRole("alert")).toHaveTextContent("HTTP 403");
  await user.click(screen.getByRole("button", { name: "Reintentar" }));
  expect(await screen.findByText(/Descarga completada/)).toBeVisible();
  expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  const imports = calls.filter(({ command }) => command === "start_audio_import");
  expect(imports.map(({ args }) => ({ ...args, progress: undefined }))).toEqual([
    { url: link, root, category: "Voces", progress: undefined },
    { url: link, root, category: "Voces", progress: undefined },
  ]);
});

test("Reintentar abre el formulario si la carpeta ya no existe o cambió la biblioteca", async () => {
  const calls = mockBackend({ start_audio_import: () => Promise.reject("Falló la descarga del audio.") });
  const user = userEvent.setup();
  const view = render(<ImportAudio library={library({ categories: [category("Voces")] })} selected="Voces" trashOpen={false} />);
  for (let attempt = 0; attempt < 2; attempt += 1) {
    await user.click(importButton());
    fireEvent.change(urlInput(), { target: { value: link } });
    await user.click(within(dialog()).getByRole("button", { name: "Importar" }));
  }
  await vi.waitFor(() => expect(screen.getAllByRole("alert")).toHaveLength(2));
  const started = () => calls.filter(({ command }) => command === "start_audio_import").length;
  expect(started()).toBe(2);

  // The folder was removed from the library.
  view.rerender(<ImportAudio library={library({ categories: [] })} selected="" trashOpen={false} />);
  await user.click(screen.getAllByRole("button", { name: "Reintentar" })[0]);
  expect(urlInput()).toHaveValue(link);
  expect(screen.getByLabelText("Carpeta de destino")).toHaveValue("Voces");
  expect(screen.getByText("La carpeta elegida ya no está disponible.")).toBeVisible();
  await user.click(within(dialog()).getByRole("button", { name: "Cancelar" }));

  // The library is another folder now: the form proposes the current category.
  view.rerender(<ImportAudio library={library({ root: "D:\\Otra", categories: [category("Voces")] })} selected="" trashOpen={false} />);
  await user.click(screen.getByRole("button", { name: "Reintentar" }));
  expect(urlInput()).toHaveValue(link);
  expect(screen.getByLabelText("Carpeta de destino")).toHaveValue("");
  expect(started()).toBe(2);
});

test("muestra el porcentaje, los megabytes y la velocidad de la descarga", async () => {
  const { pending, user } = await start();
  await pending.progress("downloading", 0.4234, { received: 1_887_437, total: 4_457_472, speed: 2_202_009 });
  const detail = "42 % · 1.8 MB de 4.3 MB · 2.1 MB/s";
  expect(within(dialog()).getByText(detail)).toBeVisible();
  expect(within(dialog()).getByRole("progressbar")).toHaveAttribute("aria-valuetext", detail);
  await user.click(screen.getByRole("button", { name: "Seguir en segundo plano" }));
  expect(screen.getByText(detail)).toBeVisible();
  await pending.progress("converting", 0.1);
  expect(screen.queryByText(/MB\/s/)).not.toBeInTheDocument();
});

test("muestra el avance de las herramientas cuando se desconoce el tamaño", () => {
  expect(transferDetail(undefined)).toBeUndefined();
  expect(transferDetail({ stage: "downloading", fraction: 0.5 })).toBeUndefined();
  expect(transferDetail({ stage: "preparing", fraction: null, received: 300_000, total: null, speed: 0 }))
    .toBe("293 KB · 0 KB/s");
  expect(transferDetail({ stage: "preparing", fraction: 1.2, received: 5 * 1024 * 1024, total: 5 * 1024 * 1024, speed: null }))
    .toBe("100 % · 5.0 MB de 5.0 MB");
});

test("reintenta con las herramientas actuales si no se pueden buscar actualizaciones", async () => {
  type Outcome = { status: "completed"; filename: string };
  let attempts = 0;
  const calls = mockBackend({
    start_audio_import: (args) => {
      attempts += 1;
      if (attempts > 1) return { status: "completed", filename: "Tema.mp3" } satisfies Outcome;
      (args as { progress: Channel<ImportProgress> }).progress.onmessage({ stage: "information", fraction: null });
      return Promise.reject("No se pudo obtener la información del video.");
    },
    refresh_import_tools: () => Promise.reject("Sin conexión"),
  });
  const user = userEvent.setup();
  render(<ImportAudio library={library({ categories: [category("Voces")] })} selected="Voces" trashOpen={false} toolUpdatesAvailable />);
  await user.click(importButton());
  fireEvent.change(urlInput(), { target: { value: link } });
  await user.click(within(dialog()).getByRole("button", { name: "Importar" }));
  await user.click(await screen.findByRole("button", { name: "Buscar herramientas actualizadas y reintentar" }));
  expect(await screen.findByText(/Descarga completada/)).toBeVisible();
  expect(calls.filter(({ command }) => command === "start_audio_import")).toHaveLength(2);
  expect(calls.some(({ command }) => command === "refresh_import_tools")).toBe(true);
});

const blocked = "YouTube bloqueó por un tiempo las descargas desde esta conexión. Probá de nuevo en unas horas.";
const links = ["a", "b", "c"].map((id) => `https://www.youtube.com/watch?v=${id.repeat(11)}`);
type QueuedOutcome = { status: "completed"; filename: string } | { status: "cancelled" }
  | { status: "blocked"; message: string };

/** Queues links in the background and ends each import on demand. The timers
 * are fake, so the pauses between imports take no real time. */
function queuedImports() {
  const finish: ((outcome: QueuedOutcome) => void)[] = [];
  const calls = mockBackend({
    start_audio_import: () => new Promise<QueuedOutcome>((resolve) => finish.push(resolve)),
  });
  render(<ImportAudio library={library({ categories: [category("Voces")] })} selected="Voces" trashOpen={false} />);
  return {
    calls,
    started: () => calls.filter(({ command }) => command === "start_audio_import")
      .map(({ args }) => (args as { url: string }).url),
    async queue(url: string) {
      fireEvent.click(importButton());
      fireEvent.change(urlInput(), { target: { value: url } });
      await act(async () => { fireEvent.click(within(dialog()).getByRole("button", { name: "Importar" })); });
      fireEvent.click(screen.getByRole("button", { name: "Seguir en segundo plano" }));
    },
    async end(index: number, outcome: QueuedOutcome) {
      await act(async () => finish[index](outcome));
    },
    async wait(milliseconds: number) {
      await act(async () => { vi.advanceTimersByTime(milliseconds); });
    },
  };
}

async function withFakeTimers(random: number, body: (setRandom: (value: number) => void) => Promise<void>) {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
  const spy = vi.spyOn(Math, "random").mockReturnValue(random);
  try {
    await body((value) => spy.mockReturnValue(value));
  } finally {
    spy.mockRestore();
    vi.useRealTimers();
  }
}

test("espera de 5 a 10 segundos al azar antes de cada importación en espera", () => withFakeTimers(0, async (setRandom) => {
  const imports = queuedImports();
  for (const url of links) await imports.queue(url);
  // The first one starts without a pause.
  expect(imports.started()).toEqual([links[0]]);
  await imports.end(0, { status: "completed", filename: "a.mp3" });
  expect(screen.getByText("Esperando para la próxima descarga… · 1 en espera")).toBeVisible();
  await imports.wait(4999);
  expect(imports.started()).toEqual([links[0]]);
  await imports.wait(1);
  expect(imports.started()).toEqual(links.slice(0, 2));
  setRandom(0.999);
  await imports.end(1, { status: "completed", filename: "b.mp3" });
  await imports.wait(9994);
  expect(imports.started()).toEqual(links.slice(0, 2));
  await imports.wait(1);
  expect(imports.started()).toEqual(links);
}));

test("cancelar durante la pausa saltea esa importación y sigue con la próxima", () => withFakeTimers(0.5, async () => {
  const imports = queuedImports();
  for (const url of links) await imports.queue(url);
  await imports.end(0, { status: "completed", filename: "a.mp3" });
  fireEvent.click(screen.getByRole("button", { name: "Ver descarga" }));
  expect(within(dialog()).getByText("Esperando para la próxima descarga…")).toBeVisible();
  fireEvent.click(within(dialog()).getByRole("button", { name: "Cancelar descarga" }));
  await act(async () => {
    fireEvent.click(within(screen.getByRole("alertdialog")).getByRole("button", { name: "Cancelar importación" }));
  });
  expect(screen.getByText("Importación cancelada.")).toBeVisible();
  // The skipped link never reached the backend, and the next one waits its own pause.
  await imports.wait(7499);
  expect(imports.started()).toEqual([links[0]]);
  await imports.wait(1);
  expect(imports.started()).toEqual([links[0], links[2]]);
}));

test("el bloqueo de YouTube frena la fila, conserva los enlaces y ofrece reanudar", () => withFakeTimers(0, async () => {
  const imports = queuedImports();
  for (const url of links) await imports.queue(url);
  await imports.end(0, { status: "blocked", message: blocked });
  expect(screen.getByRole("alert")).toHaveTextContent(blocked);
  expect(screen.queryByRole("button", { name: "Reintentar" })).not.toBeInTheDocument();
  expect(screen.getByText("Descargas detenidas · 3 en espera")).toBeVisible();
  await imports.wait(60 * 60_000);
  expect(imports.started()).toEqual([links[0]]);
  // Resuming starts again with the blocked link, without a pause.
  await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Reanudar" })); });
  expect(imports.started()).toEqual([links[0], links[0]]);
  expect(screen.queryByText(/Descargas detenidas/)).not.toBeInTheDocument();
  await imports.end(1, { status: "completed", filename: "a.mp3" });
  await imports.wait(5000);
  expect(imports.started()).toEqual([links[0], links[0], links[1]]);
}));

test("se pueden descartar los enlaces detenidos, o reanudarlos al importar otro", () => withFakeTimers(0, async () => {
  const imports = queuedImports();
  await imports.queue(links[0]);
  await imports.queue(links[1]);
  await imports.end(0, { status: "blocked", message: blocked });
  fireEvent.click(screen.getByRole("button", { name: "Descartar" }));
  expect(screen.queryByText(/Descargas detenidas/)).not.toBeInTheDocument();
  await imports.wait(60 * 60_000);
  expect(imports.started()).toEqual([links[0]]);

  // Blocked again: importing another link resumes the stopped ones first.
  await imports.queue(links[1]);
  await imports.end(1, { status: "blocked", message: blocked });
  expect(screen.getByText("Descargas detenidas · 1 en espera")).toBeVisible();
  await imports.queue(links[2]);
  expect(imports.started()).toEqual([links[0], links[1], links[1]]);
  await imports.end(2, { status: "completed", filename: "b.mp3" });
  await imports.wait(5000);
  expect(imports.started()).toEqual([links[0], links[1], links[1], links[2]]);
}));
