import { fireEvent, render, screen } from "@testing-library/react";
import { useState } from "react";
import { expect, test, vi } from "vitest";
import { SoundTable } from "../src/components/SoundTable";
import type { SoundSort } from "../src/libraryDisplay";
import { defaultTableLayout } from "../src/tableLayout";
import { playback, sound } from "./fixtures";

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
