export const columns = {
  play: { label: "Reproducir", min: 36, growth: 0 },
  name: { label: "Nombre", min: 76, growth: 57 },
  category: { label: "Categoría", min: 72, growth: 32 },
  duration: { label: "Duración", min: 70, growth: 3 },
  shortcut: { label: "Atajo", min: 59, growth: 8 },
  actions: { label: "Acciones", min: 36, growth: 0 },
} as const;
export type Column = keyof typeof columns;
export type ColumnWidths = Record<Column, number>;
export interface TableLayout {
  order: Column[];
  widths?: ColumnWidths;
}

const defaultOrder = Object.keys(columns) as Column[];
export const defaultTableLayout: TableLayout = { order: defaultOrder };
export const minimumTableWidth = defaultOrder.reduce((total, id) => total + columns[id].min, 0);

export function isTableLayout(value: unknown): value is TableLayout {
  if (!value || typeof value !== "object" || !("order" in value) || !Array.isArray(value.order)) return false;
  const order = value.order;
  if (order.length !== defaultOrder.length || !defaultOrder.every((id) => order.includes(id))) return false;
  if (!("widths" in value) || value.widths === undefined) return true;
  const widths = value.widths as Partial<ColumnWidths> | null;
  return Boolean(widths && defaultOrder.every((id) => {
    const width = widths[id];
    return typeof width === "number" && Number.isFinite(width) && width >= columns[id].min;
  }));
}

export function fitWidths(area: number, saved?: ColumnWidths): ColumnWidths {
  const weights = defaultOrder.map((id) => saved ? saved[id] - columns[id].min : columns[id].growth);
  const total = weights.reduce((sum, weight) => sum + weight, 0);
  const extra = Math.max(area - minimumTableWidth, 0);
  return Object.fromEntries(defaultOrder.map((id, index) => [
    id, columns[id].min + extra * (total ? weights[index] / total : columns[id].growth / 100),
  ])) as ColumnWidths;
}

export function resizeColumn(widths: ColumnWidths, column: Column, neighbor: Column, delta: number): ColumnWidths {
  const applied = Math.min(widths[neighbor] - columns[neighbor].min, Math.max(columns[column].min - widths[column], delta));
  return { ...widths, [column]: widths[column] + applied, [neighbor]: widths[neighbor] - applied };
}

export function swapColumns(layout: TableLayout, first: Column, second: Column): TableLayout {
  const order = layout.order.map((column) => column === first ? second : column === second ? first : column);
  return { ...layout, order };
}
