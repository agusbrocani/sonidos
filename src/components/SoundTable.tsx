import { useEffect, useLayoutEffect, useRef, useState, type PointerEvent as ReactPointerEvent, type ReactNode } from "react";
import { displayPath, type SortField, type SoundSort } from "../libraryDisplay";
import { columns, fitWidths, minimumTableWidth, resizeColumn, swapColumns, visibleColumns, type Column, type ColumnWidths, type TableLayout } from "../tableLayout";
import type { PlaybackState, Sound } from "../types";
import { Icon } from "./Icon";

const dateFormat = new Intl.DateTimeFormat("es-AR", { dateStyle: "short" });
const countFormat = new Intl.NumberFormat("es-AR");

interface Props {
  sounds: Sound[];
  playback: PlaybackState;
  selectedId?: string;
  sort: SoundSort;
  layout: TableLayout;
  onLayout: (layout: TableLayout) => void;
  onSort: (field: SortField) => void;
  onSelect: (sound: Sound) => void;
  onToggle: (sound: Sound) => void;
  onPlay: (sound: Sound) => void;
  onRename: (sound: Sound) => void;
  onMove: (sound: Sound) => void;
  onShortcut: (sound: Sound) => void;
  onTrash: (sound: Sound) => void;
}

function columnAtPointer(section: HTMLTableSectionElement, event: PointerEvent) {
  const header = document.elementFromPoint(event.clientX, event.clientY)?.closest<HTMLTableCellElement>("th[data-column]");
  return header && section.contains(header) ? header.dataset.column as Column : undefined;
}

export function SoundTable({ sounds, playback, selectedId, sort, layout, onLayout, onSort, onSelect, onToggle, onPlay, onRename, onMove, onShortcut, onTrash }: Props) {
  const viewport = useRef<HTMLDivElement>(null);
  const [width, setWidth] = useState(0);
  const [dragged, setDragged] = useState<Column>();
  const [target, setTarget] = useState<Column>();
  const dragListeners = useRef<AbortController>(undefined);
  const suppressDragClick = useRef(false);
  const [resized, setResized] = useState<ColumnWidths>();
  const start = useRef<{ x: number; widths: ColumnWidths }>(undefined);
  const order = visibleColumns(layout);
  const widths = resized ?? fitWidths(width, order, layout.widths);

  useLayoutEffect(() => {
    const observer = new ResizeObserver(([entry]) => setWidth(entry.contentRect.width));
    if (viewport.current) observer.observe(viewport.current);
    return () => observer.disconnect();
  }, []);

  useEffect(() => () => dragListeners.current?.abort(), []);

  function startColumnDrag(event: ReactPointerEvent<HTMLTableSectionElement>) {
    if (!event.isPrimary || event.button !== 0) return;
    const origin = event.target as Element;
    const header = origin.closest<HTMLTableCellElement>("th[data-column]");
    const column = header?.dataset.column as Column | undefined;
    if (!header || !column) return;

    dragListeners.current?.abort();
    const controller = new AbortController();
    dragListeners.current = controller;
    const { signal } = controller;
    const { pointerId, clientX, clientY, currentTarget: section } = event;
    let moved = false;
    suppressDragClick.current = false;
    setDragged(undefined);
    setTarget(undefined);

    // Capture on the button itself so a click without movement still activates it.
    (origin.closest("button") ?? header).setPointerCapture(pointerId);

    function cancel() {
      controller.abort();
      setDragged(undefined);
      setTarget(undefined);
      suppressDragClick.current = moved;
    }

    document.addEventListener("pointermove", (pointer) => {
      if (pointer.pointerId !== pointerId) return;
      if (!moved) {
        if (Math.hypot(pointer.clientX - clientX, pointer.clientY - clientY) < 5) return;
        moved = true;
        setDragged(column);
      }
      setTarget(columnAtPointer(section, pointer));
    }, { signal });
    document.addEventListener("pointerup", (pointer) => {
      if (pointer.pointerId !== pointerId) return;
      cancel();
      if (!moved) return;
      const destination = columnAtPointer(section, pointer);
      if (destination && destination !== column) onLayout(swapColumns(layout, column, destination));
    }, { signal });
    document.addEventListener("pointercancel", (pointer) => {
      if (pointer.pointerId === pointerId) cancel();
    }, { signal });
    window.addEventListener("blur", cancel, { signal });
  }

  return (
    <div className="sound-table-wrap" ref={viewport}
      onScroll={(event) => event.currentTarget.querySelector<HTMLDivElement>(".row-menu:popover-open")?.hidePopover()}>
      {sounds.length ? <table className="sound-table" style={{ minWidth: minimumTableWidth(order) }}>
        <colgroup>{order.map((column) => <col key={column} style={{ width: widths[column] }} />)}</colgroup>
        <thead onPointerDown={startColumnDrag}
          onClickCapture={(event) => {
            if (!suppressDragClick.current || event.detail === 0) return;
            suppressDragClick.current = false;
            event.stopPropagation();
          }}><tr>
          {order.map((column, index) => {
            const { label, min } = columns[column];
            const field = column === "play" || column === "shortcut" || column === "actions" ? undefined : column;
            const direction = field && sort?.field === field ? sort.direction : undefined;
            const neighbor = order[index + 1];
            return (
              <th scope="col" key={column} aria-label={label} aria-sort={direction} data-column={column}
                title={column === "play" || column === "actions" ? label : undefined}
                aria-keyshortcuts="ArrowLeft ArrowRight" tabIndex={field ? undefined : 0}
                data-dragging={dragged === column} data-drop-target={target === column && dragged !== column}
                onKeyDown={(event) => {
                  if (event.defaultPrevented || (event.key !== "ArrowLeft" && event.key !== "ArrowRight")) return;
                  event.preventDefault();
                  const destination = order[index + (event.key === "ArrowRight" ? 1 : -1)];
                  if (destination) {
                    const focused = event.target as HTMLElement;
                    onLayout(swapColumns(layout, column, destination));
                    requestAnimationFrame(() => focused.focus());
                  }
                }}>
                <div className="column-heading">
                  {field ? <SortHeader label={label} field={field} direction={direction} onSort={onSort} />
                    : column === "shortcut" ? <span>{label}</span>
                    : <Icon name={column === "play" ? "play" : "settings"} size={14} />}
                </div>
                {neighbor && <div className="column-resizer" role="separator" tabIndex={0} aria-orientation="vertical"
                  title={"Ajustar ancho de " + label.toLowerCase()}
                  aria-label={"Ancho de " + label} aria-valuemin={min} aria-valuenow={Math.round(widths[column])}
                  aria-valuemax={Math.round(widths[column] + widths[neighbor] - columns[neighbor].min)}
                  onPointerDown={(event) => {
                    if (event.button !== 0) return;
                    event.stopPropagation();
                    event.preventDefault();
                    start.current = { x: event.clientX, widths };
                    event.currentTarget.setPointerCapture(event.pointerId);
                  }}
                  onPointerMove={(event) => {
                    if (start.current && event.currentTarget.hasPointerCapture(event.pointerId)) {
                      setResized(resizeColumn(start.current.widths, column, neighbor, event.clientX - start.current.x));
                    }
                  }}
                  onPointerUp={(event) => {
                    if (!start.current) return;
                    onLayout({ ...layout, widths: resizeColumn(start.current.widths, column, neighbor, event.clientX - start.current.x) });
                    start.current = undefined;
                    setResized(undefined);
                  }}
                  onLostPointerCapture={() => { start.current = undefined; setResized(undefined); }}
                  onKeyDown={(event) => {
                    if (event.key !== "ArrowLeft" && event.key !== "ArrowRight") return;
                    event.preventDefault();
                    onLayout({ ...layout, widths: resizeColumn(widths, column, neighbor, event.key === "ArrowRight" ? 12 : -12) });
                  }} />}
              </th>
            );
          })}
        </tr></thead>
        <tbody>
          {sounds.map((sound) => {
            const active = playback.soundId === sound.id && playback.status !== "detenido";
            const playing = active && playback.status === "reproduciendo";
            const selected = selectedId === sound.id;
            const category = displayPath(sound.categoryPath) || "Raíz";
            const playLabel = playing ? "Pausar" : active ? "Reanudar" : "Reproducir";
            const className = [active ? "playing" : "", selected ? "selected" : ""].filter(Boolean).join(" ");
            const cells: Record<Column, ReactNode> = {
              play: <button type="button" className="play-button" aria-label={playLabel + " " + sound.name} title={playLabel}
                onClick={() => onToggle(sound)}><Icon name={playing ? "pause" : "play"} size={14} /></button>,
              name: <><strong className="truncate" title={sound.name}>{sound.name}</strong><small>{formatSize(sound.size)}</small></>,
              category,
              duration: formatTime(sound.durationMs),
              addedAt: sound.addedAtMs == null ? "—" : dateFormat.format(sound.addedAtMs),
              playCount: countFormat.format(sound.playCount),
              shortcut: <button type="button" className="text-button shortcut-cell truncate" onClick={() => onShortcut(sound)}
                title={sound.shortcut ? "Editar " + sound.shortcut : undefined}>
                {sound.shortcut ? <kbd>{sound.shortcut}</kbd> : "Asignar"}
              </button>,
              actions: <RowMenu sound={sound} onRename={onRename} onMove={onMove} onShortcut={onShortcut} onTrash={onTrash} />,
            };
            return (
              <tr key={sound.id} className={className} aria-selected={selected}
                onClick={() => onSelect(sound)}
                onDoubleClick={(event) => { if (!(event.target as Element).closest("button, [popover]")) onPlay(sound); }}>
                {order.map((column) => <td key={column} data-column={column}
                  className={column === "category" ? "truncate" : column === "duration" || column === "addedAt" || column === "playCount" ? "mono truncate" : undefined}
                  title={column === "category" ? category : undefined}>{cells[column]}</td>)}
              </tr>
            );
          })}
        </tbody>
      </table> : <div className="empty-state">
        <span>♫</span><h2>No hay MP3 en esta vista</h2>
        <p>Copiá archivos MP3 a la carpeta elegida o seleccioná otra categoría.</p>
      </div>}
    </div>
  );
}

function SortHeader({ label, field, direction, onSort }: { label: string; field: SortField; direction?: "ascending" | "descending"; onSort: Props["onSort"] }) {
  const next = direction === "descending" ? "Restablecer orden del directorio"
    : "Ordenar por " + label.toLowerCase() + (direction === "ascending" ? " en orden descendente" : " en orden ascendente");
  return <button type="button" className="sort-button" title={next} aria-label={next} onClick={() => onSort(field)}>
    <span className="truncate">{label}</span><span aria-hidden="true">{direction === "ascending" ? "↑" : direction === "descending" ? "↓" : "↕"}</span>
  </button>;
}

function RowMenu({ sound, onRename, onMove, onShortcut, onTrash }: Pick<Props, "onRename" | "onMove" | "onShortcut" | "onTrash"> & { sound: Sound }) {
  const id = "sound-actions-" + sound.id;
  const menu = useRef<HTMLDivElement>(null);
  function run(action: (sound: Sound) => void) {
    menu.current?.hidePopover();
    action(sound);
  }
  return (
    <>
      <button type="button" className="icon-button row-menu-trigger" popoverTarget={id}
        aria-label={`Acciones para ${sound.name}`}
        onClick={(event) => {
          const { top, bottom, right } = event.currentTarget.getBoundingClientRect();
          const style = menu.current!.style;
          style.right = Math.max(8, window.innerWidth - right) + "px";
          const above = window.innerHeight - bottom < 154 && top > 154;
          style.top = above ? "auto" : (bottom + 4) + "px";
          style.bottom = above ? (window.innerHeight - top + 4) + "px" : "auto";
        }}><Icon name="more" /></button>
      <div ref={menu} id={id} popover="auto" className="row-menu" aria-label="Acciones del sonido">
        <button onClick={() => run(onRename)}>Renombrar</button>
        <button onClick={() => run(onMove)}>Mover</button>
        <button onClick={() => run(onShortcut)}>Atajo</button>
        <button className="danger" onClick={() => run(onTrash)}>Enviar a papelera</button>
      </div>
    </>
  );
}

export function formatTime(ms: number) {
  const total = Math.max(0, Math.floor(ms / 1000));
  return `${Math.floor(total / 60)}:${String(total % 60).padStart(2, "0")}`;
}

function formatSize(bytes: number) {
  if (bytes < 1024 * 1024) return `${Math.max(1, Math.round(bytes / 1024))} KB`;
  return `${(bytes / 1024 / 1024).toFixed(1)} MB`;
}
