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
