import { act, fireEvent, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { Channel } from "@tauri-apps/api/core";
import { expect, test } from "vitest";
import type { ImportProgress } from "../src/api/tauri";
import { ImportAudio } from "../src/components/ImportAudio";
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
    async progress(stage: ImportProgress["stage"], fraction: number | null = null) {
      if (!channel) throw new Error("The import has not started");
      await act(async () => channel?.onmessage({ stage, fraction }));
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
  expect(urlInput()).toHaveValue(link);
});
