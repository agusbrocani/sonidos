import { describe, expect, test } from "vitest";
import { displayPath, nameError, sortSounds, type SortField } from "../src/libraryDisplay";
import {
  columns, defaultTableLayout, fitWidths, isTableLayout, minimumTableWidth,
  resizeColumn, swapColumns, visibleColumns,
} from "../src/tableLayout";
import { sound } from "./fixtures";

describe("biblioteca", () => {
  const sounds = [
    sound("3", { name: "Tema 10", categoryPath: "Voces", durationMs: 20, addedAtMs: 3, playCount: 1 }),
    sound("1", { name: "Tema 2", categoryPath: "Audios", durationMs: 30, addedAtMs: 1, playCount: 2 }),
    sound("2", { name: "Tema 1", categoryPath: "Música", durationMs: 10, addedAtMs: null, playCount: 3 }),
  ];
  const fields: [SortField, string[]][] = [
    ["name", ["2", "1", "3"]], ["category", ["1", "2", "3"]],
    ["duration", ["2", "3", "1"]], ["addedAt", ["2", "1", "3"]],
    ["playCount", ["3", "1", "2"]],
  ];

  test.each(fields)("ordena por %s en ambos sentidos sin mutar el orden original", (field, ascending) => {
    expect(sortSounds(sounds, { field, direction: "ascending" }).map(({ id }) => id)).toEqual(ascending);
    expect(sortSounds(sounds, { field, direction: "descending" }).map(({ id }) => id)).toEqual([...ascending].reverse());
    expect(sortSounds(sounds, null)).toBe(sounds);
    expect(sounds.map(({ id }) => id)).toEqual(["3", "1", "2"]);
  });

  test.each(["a:b", "a/b", " COM", "Hola ", "Hola.", "CON.txt", "LPT²", "a".repeat(256)])(
    "rechaza el nombre %j", (name) => expect(nameError(name)).toBeTruthy(),
  );

  test("permite puntos internos y presenta rutas locales y UNC", () => {
    expect(nameError("Tema v1.2")).toBeUndefined();
    expect(displayPath(String.raw`\\?\C:\Audio\a.mp3`)).toBe("C:/Audio/a.mp3");
    expect(displayPath(String.raw`\\?\UNC\servidor\Audio\a.mp3`)).toBe("//servidor/Audio/a.mp3");
  });
});

describe("columnas", () => {
  const order = visibleColumns(defaultTableLayout);
  const minimum = minimumTableWidth(order);

  test("respeta los mínimos y reparte el ancho disponible", () => {
    const narrow = fitWidths(0, order);
    expect(order.map((id) => narrow[id])).toEqual(order.map((id) => columns[id].min));
    const wide = fitWidths(minimum + 100, order);
    expect(wide.name).toBeCloseTo(columns.name.min + 57);
    expect(order.reduce((width, id) => width + wide[id], 0)).toBeCloseTo(minimum + 100);
    const resized = resizeColumn(wide, "name", "category", 999);
    expect(resized.category).toBe(columns.category.min);
    expect(resized.name + resized.category).toBeCloseTo(wide.name + wide.category);
  });

  test("restaura un orden anterior y mantiene las columnas opcionales", () => {
    const legacy = { order, visibleOptional: ["playCount"] } as const;
    const restored = { order: [...legacy.order], visibleOptional: [...legacy.visibleOptional] };
    expect(isTableLayout(restored)).toBe(true);
    expect(isTableLayout({ ...restored, order: [...order, "name"] })).toBe(false);
    expect(isTableLayout({ ...restored, widths: { name: 10 } })).toBe(false);
    expect(visibleColumns(swapColumns(restored, "name", "category"))).toEqual([
      "play", "category", "name", "duration", "shortcut", "playCount", "actions",
    ]);
  });
});
