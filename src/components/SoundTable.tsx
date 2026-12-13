import type { Sound } from "../types";

interface Props {
  sounds: Sound[];
  playingId?: string;
  onPlay: (sound: Sound) => void;
  onRename: (sound: Sound) => void;
  onMove: (sound: Sound) => void;
  onShortcut: (sound: Sound) => void;
  onTrash: (sound: Sound) => void;
}

export function SoundTable({ sounds, playingId, onPlay, onRename, onMove, onShortcut, onTrash }: Props) {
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
    <div className="sound-table-wrap">
      <table className="sound-table">
        <thead><tr><th aria-label="Reproducir"/><th>Nombre</th><th>Categoría</th><th>Duración</th><th>Atajo</th><th aria-label="Acciones"/></tr></thead>
        <tbody>
          {sounds.map((sound) => (
            <tr key={sound.id} className={playingId === sound.id ? "playing" : ""} onDoubleClick={() => onPlay(sound)}>
              <td><button className="play-button" onClick={() => onPlay(sound)}>{playingId === sound.id ? "■" : "▶"}</button></td>
              <td><strong>{sound.name}</strong><small>{formatSize(sound.size)}</small></td>
              <td>{sound.categoryPath || "Raíz"}</td>
              <td className="mono">{formatTime(sound.durationMs)}</td>
              <td>{sound.shortcut ? <kbd>{sound.shortcut}</kbd> : <button className="text-button" onClick={() => onShortcut(sound)}>Asignar</button>}</td>
              <td>
                <details className="row-menu">
                  <summary aria-label={`Acciones para ${sound.name}`}>•••</summary>
                  <div>
                    <button onClick={() => onRename(sound)}>Renombrar</button>
                    <button onClick={() => onMove(sound)}>Mover</button>
                    <button onClick={() => onShortcut(sound)}>Atajo</button>
                    <button className="danger" onClick={() => onTrash(sound)}>Papelera</button>
                  </div>
                </details>
              </td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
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
