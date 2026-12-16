import { useRef } from "react";
import { displayPath, type SortField, type SoundSort } from "../libraryDisplay";
import type { PlaybackState, Sound } from "../types";
import { Icon } from "./Icon";

interface Props {
  sounds: Sound[];
  playback: PlaybackState;
  selectedId?: string;
  sort: SoundSort;
  onSort: (field: SortField) => void;
  onSelect: (sound: Sound) => void;
  onToggle: (sound: Sound) => void;
  onPlay: (sound: Sound) => void;
  onRename: (sound: Sound) => void;
  onMove: (sound: Sound) => void;
  onShortcut: (sound: Sound) => void;
  onTrash: (sound: Sound) => void;
}

export function SoundTable({ sounds, playback, selectedId, sort, onSort, onSelect, onToggle, onPlay, onRename, onMove, onShortcut, onTrash }: Props) {
  if (!sounds.length) {
    return (
      <div className="empty-state">
        <span>♫</span>
        <h2>No hay MP3 en esta vista</h2>
        <p>Copiá archivos MP3 a la carpeta elegida o seleccioná otra categoría.</p>
      </div>
    );
  }

  return (
    <div className="sound-table-wrap" onScroll={(event) => event.currentTarget.querySelector<HTMLDivElement>(".row-menu:popover-open")?.hidePopover()}>
      <table className="sound-table">
        <thead><tr>
          <th scope="col" aria-label="Reproducir" />
          <SortHeader label="Nombre" field="name" sort={sort} onSort={onSort} />
          <SortHeader label="Categoría" field="category" sort={sort} onSort={onSort} />
          <SortHeader label="Duración" field="duration" sort={sort} onSort={onSort} />
          <th scope="col">Atajo</th><th scope="col" aria-label="Acciones" />
        </tr></thead>
        <tbody>
          {sounds.map((sound) => {
            const active = playback.soundId === sound.id && playback.status !== "detenido";
            const playing = active && playback.status === "reproduciendo";
            const selected = selectedId === sound.id;
            const category = displayPath(sound.categoryPath) || "Raíz";
            const playLabel = playing ? "Pausar" : active ? "Reanudar" : "Reproducir";
            const className = [active ? "playing" : "", selected ? "selected" : ""].filter(Boolean).join(" ");
            return (
              <tr key={sound.id} className={className} aria-selected={selected}
                onClick={() => onSelect(sound)}
                onDoubleClick={(event) => { if (!(event.target as Element).closest("button, [popover]")) onPlay(sound); }}>
                <td><button type="button" className="play-button" aria-label={playLabel + " " + sound.name} title={playLabel}
                  onClick={() => onToggle(sound)}><Icon name={playing ? "pause" : "play"} size={14} /></button></td>
                <td><strong className="truncate" title={sound.name}>{sound.name}</strong><small>{formatSize(sound.size)}</small></td>
                <td className="truncate" title={category}>{category}</td>
                <td className="mono">{formatTime(sound.durationMs)}</td>
                <td><button type="button" className="text-button shortcut-cell truncate" onClick={() => onShortcut(sound)}
                  title={sound.shortcut ? "Editar " + sound.shortcut : undefined}>
                  {sound.shortcut ? <kbd>{sound.shortcut}</kbd> : "Asignar"}
                </button></td>
                <td>
                  <RowMenu sound={sound} onRename={onRename} onMove={onMove} onShortcut={onShortcut} onTrash={onTrash} />
                </td>
              </tr>
            );
          })}
        </tbody>
      </table>
    </div>
  );
}

function SortHeader({ label, field, sort, onSort }: { label: string; field: SortField; sort: SoundSort; onSort: Props["onSort"] }) {
  const direction = sort?.field === field ? sort.direction : undefined;
  const next = direction === "descending" ? "Restablecer orden del directorio"
    : "Ordenar por " + label.toLowerCase() + (direction === "ascending" ? " en orden descendente" : " en orden ascendente");
  return <th scope="col" aria-sort={direction}>
    <button type="button" className="sort-button" title={next} aria-label={next} onClick={() => onSort(field)}>
      {label}<span aria-hidden="true">{direction === "ascending" ? "↑" : direction === "descending" ? "↓" : "↕"}</span>
    </button>
  </th>;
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
