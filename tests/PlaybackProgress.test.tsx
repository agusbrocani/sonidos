import { act, fireEvent, render, screen } from "@testing-library/react";
import { expect, test, vi } from "vitest";
import { PlaybackProgress } from "../src/components/Player";
import { playback } from "./fixtures";

test("interpela solo durante reproducción y se resincroniza al pausar o hacer seek", () => {
  vi.useFakeTimers({ toFake: ["requestAnimationFrame", "cancelAnimationFrame", "performance"] });
  const onSeek = vi.fn();
  const state = playback({ status: "reproduciendo", positionMs: 1_000, durationMs: 10_000 });
  const view = render(<PlaybackProgress state={state} onSeek={onSeek} />);
  const slider = screen.getByRole<HTMLInputElement>("slider", { name: "Progreso" });
  act(() => vi.advanceTimersByTime(192));
  expect(slider.valueAsNumber).toBe(1_192);

  view.rerender(<PlaybackProgress state={{ ...state, revision: 2, status: "pausado", positionMs: 1_251 }} onSeek={onSeek} />);
  act(() => vi.advanceTimersByTime(500));
  expect(slider.valueAsNumber).toBe(1_251);
  fireEvent.change(slider, { target: { value: "8000" } });
  expect(onSeek).toHaveBeenCalledWith(8_000);
  view.rerender(<PlaybackProgress state={{ ...state, revision: 3, positionMs: 8_000 }} onSeek={onSeek} />);
  act(() => vi.advanceTimersByTime(2_500));
  expect(slider.valueAsNumber).toBe(10_000);
});

test("arrastrar la barra envía un solo salto al soltar y el teclado salta en cada cambio", () => {
  const onSeek = vi.fn();
  render(<PlaybackProgress state={playback({ status: "pausado", positionMs: 1_000, durationMs: 10_000 })} onSeek={onSeek} />);
  const slider = screen.getByRole<HTMLInputElement>("slider", { name: "Progreso" });

  fireEvent.pointerDown(slider);
  for (const value of ["3000", "5000", "7000"]) fireEvent.change(slider, { target: { value } });
  expect(onSeek).not.toHaveBeenCalled();
  expect(slider.valueAsNumber).toBe(7_000);
  expect(screen.getByText("0:07")).toBeVisible();
  fireEvent.pointerUp(slider);
  expect(onSeek).toHaveBeenCalledTimes(1);
  expect(onSeek).toHaveBeenCalledWith(7_000);

  // Without a pointer drag, as with the arrow keys, every change seeks.
  fireEvent.change(slider, { target: { value: "8000" } });
  fireEvent.change(slider, { target: { value: "9000" } });
  expect(onSeek.mock.calls).toEqual([[7_000], [8_000], [9_000]]);
});

test("al soltar fuera de la barra el salto se envía al perder el foco", () => {
  const onSeek = vi.fn();
  render(<PlaybackProgress state={playback({ status: "reproduciendo", positionMs: 0, durationMs: 10_000 })} onSeek={onSeek} />);
  const slider = screen.getByRole<HTMLInputElement>("slider", { name: "Progreso" });
  fireEvent.pointerDown(slider);
  fireEvent.change(slider, { target: { value: "4000" } });
  fireEvent.blur(slider);
  fireEvent.blur(slider);
  expect(onSeek.mock.calls).toEqual([[4_000]]);
});

test("si el sonido se detiene durante el arrastre, la barra vuelve a la posición real", () => {
  const onSeek = vi.fn();
  const state = playback({ status: "reproduciendo", positionMs: 0, durationMs: 10_000 });
  const view = render(<PlaybackProgress state={state} onSeek={onSeek} />);
  const slider = screen.getByRole<HTMLInputElement>("slider", { name: "Progreso" });
  fireEvent.pointerDown(slider);
  fireEvent.change(slider, { target: { value: "6000" } });
  view.rerender(<PlaybackProgress state={{ ...state, revision: 2, status: "detenido", positionMs: 0 }} onSeek={onSeek} />);
  expect(slider.valueAsNumber).toBe(0);
  fireEvent.pointerUp(slider);
  expect(onSeek).not.toHaveBeenCalled();
});
