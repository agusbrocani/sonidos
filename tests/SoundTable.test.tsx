import { fireEvent, render, screen } from "@testing-library/react";
import { useState } from "react";
import { expect, test, vi } from "vitest";
import { SoundTable, formatTime } from "../src/components/SoundTable";
import type { SoundSort } from "../src/libraryDisplay";
import { defaultTableLayout } from "../src/tableLayout";
import { playback, sound } from "./fixtures";

test("muestra las duraciones de más de una hora como h:mm:ss", () => {
  expect(formatTime(7_000)).toBe("0:07");
  expect(formatTime(3_599_999)).toBe("59:59");
  expect(formatTime(3_600_000)).toBe("1:00:00");
  expect(formatTime(11_307_000)).toBe("3:08:27");
  expect(formatTime(-5)).toBe("0:00");
});

test("reordena columnas con el teclado y refleja la dirección de orden", () => {
  const changeSort = vi.fn();
  function Table() {
    const [sort, setSort] = useState<SoundSort>(null);
    const [layout, setLayout] = useState(defaultTableLayout);
    return <SoundTable
      sounds={[sound("1")]} playback={playback()} layout={layout} sort={sort}
      onLayout={setLayout} onSort={(field) => {
        changeSort(field);
        setSort({ field, direction: sort?.direction === "ascending" ? "descending" : "ascending" });
      }}
      onSelect={vi.fn()} onPlay={vi.fn()} onToggle={vi.fn()} onRename={vi.fn()}
      onMove={vi.fn()} onShortcut={vi.fn()} onTrash={vi.fn()}
    />;
  }
  render(<Table />);
  const header = screen.getByRole("columnheader", { name: "Nombre" });
  fireEvent.click(screen.getByRole("button", { name: "Ordenar por nombre en orden ascendente" }));
  expect(changeSort).toHaveBeenCalledWith("name");
  expect(header).toHaveAttribute("aria-sort", "ascending");
  fireEvent.click(screen.getByRole("button", { name: "Ordenar por nombre en orden descendente" }));
  expect(header).toHaveAttribute("aria-sort", "descending");
  fireEvent.keyDown(header, { key: "ArrowRight" });
  expect(screen.getAllByRole("columnheader").slice(1, 3).map((element) => element.getAttribute("aria-label")))
    .toEqual(["Categoría", "Nombre"]);
});

test("documenta el DOM de la tabla para 100 sonidos", () => {
  const noop = () => {};
  render(<SoundTable
    sounds={Array.from({ length: 100 }, (_, index) => sound(String(index + 1)))}
    playback={playback()} layout={defaultTableLayout} sort={null} selectedId="2"
    onLayout={noop} onSort={noop} onSelect={noop} onPlay={noop} onToggle={noop}
    onRename={noop} onMove={noop} onShortcut={noop} onTrash={noop}
  />);
  const table = screen.getByRole<HTMLTableElement>("table");
  expect(table.tBodies[0].rows).toHaveLength(100);
  const headers = [...table.tHead!.rows[0].cells].map((cell) => cell.getAttribute("aria-label"));
  // Record every rendered row without decorative SVG paths or generated popover IDs.
  const rows = [...table.tBodies[0].rows].map((row) => [
    row.getAttribute("aria-selected"),
    ...[...row.cells].map((cell) => cell.querySelector("button")?.getAttribute("aria-label") ?? cell.textContent),
  ].join(" | ")).join("\n");
  expect(`${headers.join(" | ")}\n${rows}`).toMatchSnapshot();
});

test("muestra solo las filas cercanas, conserva el orden y permite saltar con el teclado", () => {
  const tracks = Array.from({ length: 5_000 }, (_, index) => sound(String(index + 1)));
  const play = vi.fn();
  const noop = () => {};
  function Table() {
    const [selected, setSelected] = useState<string>();
    const [sort, setSort] = useState<SoundSort>(null);
    return <SoundTable
      sounds={sort ? [...tracks].reverse() : tracks} playback={playback()} layout={defaultTableLayout}
      selectedId={selected} sort={sort} onLayout={noop}
      onSort={(field) => setSort({ field, direction: "descending" })}
      onSelect={(track) => setSelected(track.id)} onPlay={play} onToggle={noop}
      onRename={noop} onMove={noop} onShortcut={noop} onTrash={noop}
    />;
  }
  render(<Table />);
  const table = screen.getByRole<HTMLTableElement>("table");
  const viewport = table.parentElement!;
  const rows = () => [...table.tBodies[0].rows].filter((row) => row.hasAttribute("aria-rowindex"));
  expect(table).toHaveAttribute("aria-rowcount", "5001");
  expect(table.tHead!.rows[0]).toHaveAttribute("aria-rowindex", "1");
  expect(rows().length).toBeLessThan(50);
  expect(rows().map((row) => Number(row.getAttribute("aria-rowindex")))).toEqual(rows().map((_, index) => index + 2));
  fireEvent.keyDown(viewport, { key: "End" });
  expect(viewport.scrollTop).toBeGreaterThan(200_000);
  const last = rows().at(-1)!;
  expect(last).toHaveAttribute("aria-rowindex", "5001");
  expect(last).toHaveAttribute("aria-selected", "true");
  expect(last).toHaveFocus();
  fireEvent.doubleClick(last.querySelector("strong")!);
  expect(play).toHaveBeenCalledWith(tracks.at(-1));
  fireEvent.click(screen.getByRole("button", { name: "Ordenar por nombre en orden ascendente" }));
  fireEvent.keyDown(viewport, { key: "Home" });
  expect(viewport.scrollTop).toBe(0);
  expect(rows()[0]).toHaveTextContent(tracks.at(-1)!.name);
  expect(screen.getByRole("columnheader", { name: "Nombre" })).toHaveAttribute("aria-sort", "descending");
});
