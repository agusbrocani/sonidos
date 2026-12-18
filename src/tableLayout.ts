export const columns = {
  play: { label: "Reproducir", min: 36, growth: 0 },
  name: { label: "Nombre", min: 76, growth: 57 },
  category: { label: "Categoría", min: 72, growth: 32 },
  duration: { label: "Duración", min: 70, growth: 3 },
  shortcut: { label: "Atajo", min: 59, growth: 8 },
  addedAt: { label: "Añadido a la lista", min: 156, growth: 5 },
  playCount: { label: "Reproducciones", min: 137, growth: 5 },
  actions: { label: "Acciones", min: 36, growth: 0 },
} as const;
export type Column = keyof typeof columns;
export type ColumnWidths = Record<Column, number>;
export const optionalColumns = ["addedAt", "playCount"] as const;
export type OptionalColumn = typeof optionalColumns[number];
export interface TableLayout {
  order: Column[];
  widths?: Partial<ColumnWidths>;
  visibleOptional?: OptionalColumn[];
}

const defaultOrder = Object.keys(columns) as Column[];
const baseOrder = defaultOrder.filter((id) => !optionalColumns.some((optional) => optional === id));
export const defaultTableLayout: TableLayout = { order: defaultOrder, visibleOptional: [] };

export function isTableLayout(value: unknown): value is TableLayout {
  if (!value || typeof value !== "object" || !("order" in value) || !Array.isArray(value.order)) return false;
  const order = value.order;
  if (new Set(order).size !== order.length || !baseOrder.every((id) => order.includes(id))
    || !order.every((id: Column) => defaultOrder.includes(id))) return false;
  if ("visibleOptional" in value && (!Array.isArray(value.visibleOptional)
    || !value.visibleOptional.every((id: OptionalColumn) => optionalColumns.includes(id)))) return false;
  if (!("widths" in value) || value.widths === undefined) return true;
  if (typeof value.widths !== "object" || value.widths === null || Array.isArray(value.widths)) return false;
  const widths = value.widths as Partial<ColumnWidths>;
  return order.every((id: Column) => {
    const width = widths[id];
    return width === undefined || (typeof width === "number" && Number.isFinite(width) && width >= columns[id].min);
  });
}

function completeOrder(order: Column[]) {
  const missing = optionalColumns.filter((id) => !order.includes(id));
  const actions = order.indexOf("actions");
  return [...order.slice(0, actions), ...missing, ...order.slice(actions)];
}

export function visibleColumns(layout: TableLayout) {
  return completeOrder(layout.order)
    .filter((id) => baseOrder.includes(id) || layout.visibleOptional?.some((optional) => optional === id));
}

export function minimumTableWidth(order: Column[]) {
  return order.reduce((total, id) => total + columns[id].min, 0);
}

export function fitWidths(area: number, order: Column[], saved?: Partial<ColumnWidths>): ColumnWidths {
  const weights = order.map((id) => saved?.[id] === undefined ? columns[id].growth : saved[id] - columns[id].min);
  const total = weights.reduce((sum, weight) => sum + weight, 0);
  const defaultGrowth = order.reduce((sum, id) => sum + columns[id].growth, 0);
  const extra = Math.max(area - minimumTableWidth(order), 0);
  return {
    ...Object.fromEntries(defaultOrder.map((id) => [id, saved?.[id] ?? columns[id].min])),
    ...Object.fromEntries(order.map((id, index) => [
      id, columns[id].min + extra * (total ? weights[index] / total : columns[id].growth / defaultGrowth),
    ])),
  } as ColumnWidths;
}

export function resizeColumn(widths: ColumnWidths, column: Column, neighbor: Column, delta: number): ColumnWidths {
  const applied = Math.min(widths[neighbor] - columns[neighbor].min, Math.max(columns[column].min - widths[column], delta));
  return { ...widths, [column]: widths[column] + applied, [neighbor]: widths[neighbor] - applied };
}

export function swapColumns(layout: TableLayout, first: Column, second: Column): TableLayout {
  const order = completeOrder(layout.order).map((column) => column === first ? second : column === second ? first : column);
  return { ...layout, order };
}
