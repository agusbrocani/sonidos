import { act, renderHook, waitFor } from "@testing-library/react";
import { createRoot } from "react-dom/client";
import { mkdirSync, writeFileSync } from "node:fs";
import { afterAll, expect, test } from "vitest";
import { SoundTable } from "../src/components/SoundTable";
import { useSonidos } from "../src/hooks/useSonidos";
import { defaultTableLayout } from "../src/tableLayout";
import { bootstrap, library, mockBackend, playback, sound } from "./fixtures";

function tracks(count: number) {
  return Array.from({ length: count }, (_, index) => sound(String((index * 1741) % count)));
}

const results: Record<string, { samples: number; p50Ms: number; p95Ms: number; p99Ms: number; maxMs: number }> = {};

function record(name: string, samples: readonly number[]) {
  const ordered = [...samples].sort((a, b) => a - b);
  expect(ordered.length).toBeGreaterThan(0);
  const percentile = (fraction: number) => Number(ordered[Math.ceil(ordered.length * fraction) - 1].toFixed(4));
  results[name] = {
    samples: ordered.length, p50Ms: percentile(.50), p95Ms: percentile(.95),
    p99Ms: percentile(.99), maxMs: percentile(1),
  };
}

afterAll(() => {
  mkdirSync("coverage", { recursive: true });
  writeFileSync("coverage/sonidos-benchmarks.json", JSON.stringify(results, null, 2) + "\n");
});

for (const count of [100, 300, 5_000]) {
  test(`monta una SoundTable de ${count} filas`, { timeout: 120_000 }, async ({ bench }) => {
    const sounds = tracks(count);
    const noop = () => {};
    const container = document.createElement("div");
    document.body.append(container);
    let root: ReturnType<typeof createRoot>;
    const result = await bench(`render_${count}`, {
      retainSamples: true,
      beforeEach() {
        root = createRoot(container);
      },
      afterEach() {
        act(() => root.unmount());
      },
    }, () => {
      act(() => root.render(<SoundTable
        sounds={sounds} playback={playback()} layout={defaultTableLayout} sort={null}
        onLayout={noop} onSort={noop} onSelect={noop} onPlay={noop} onToggle={noop}
        onRename={noop} onMove={noop} onShortcut={noop} onTrash={noop}
      />));
    }).run({ iterations: count === 5_000 ? 12 : 30, time: 1, warmupIterations: 2, warmupTime: 1 });
    container.remove();
    record(result.name, result.latency.samples!);
  });
}

test("filtra y ordena una biblioteca de 5000 sonidos", { timeout: 120_000 }, async ({ bench }) => {
  mockBackend({ bootstrap: () => bootstrap({ library: library({ sounds: tracks(5_000) }) }) });
  const { result } = renderHook(useSonidos);
  await waitFor(() => expect(result.current.visibleSounds).toHaveLength(5_000));
  let query = "Tema";
  const measured = await bench("filter_sort_5000", { retainSamples: true }, () => {
    query = query === "Tema" ? " TEMA " : "Tema";
    act(() => {
      result.current.setQuery(query);
      result.current.cycleSort("name");
      if (result.current.sort?.direction === "descending") result.current.cycleSort("name");
    });
  }).run({ iterations: 100, time: 1, warmupIterations: 3, warmupTime: 1 });
  record(measured.name, measured.latency.samples!);
});
