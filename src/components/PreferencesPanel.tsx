import type { ActionName, AppSettings } from "../types";
import { columns, optionalColumns, type OptionalColumn } from "../tableLayout";
import { Icon } from "./Icon";
import { Modal } from "./Modal";

const actions = [
  { id: "previous", label: "Anterior", icon: "previous" },
  { id: "playPause", label: "Reproducir o pausar", icon: "play" },
  { id: "stop", label: "Detener", icon: "stop" },
  { id: "next", label: "Siguiente", icon: "next" },
  { id: "shuffle", label: "Reproducción aleatoria", icon: "shuffle" },
  { id: "configureAudio", label: "Configurar audio", icon: "settings" },
] as const;

export function PreferencesPanel({ settings, error, visibleColumns, onColumnVisibility, onClose, onStartMinimized, onShortcutsEnabled, onMediaPreference, onEditShortcut }: {
  settings: AppSettings;
  error?: string;
  visibleColumns: readonly OptionalColumn[];
  onColumnVisibility: (column: OptionalColumn, visible: boolean) => void;
  onClose: () => void;
  onStartMinimized: (enabled: boolean) => void;
  onShortcutsEnabled: (enabled: boolean) => void;
  onMediaPreference: (preference: "extraAudioFormats" | "normalizeAudio", enabled: boolean) => void;
  onEditShortcut: (action: ActionName, label: string, shortcut?: string) => void;
}) {
  return (
    <Modal className="preferences-panel" aria-labelledby="preferences-title" onDismiss={onClose}>
      <header>
        <h2 id="preferences-title">Preferencias</h2>
        <button type="button" onClick={onClose} aria-label="Cerrar preferencias">×</button>
      </header>
      <div className="audio-setup">
        <section className="audio-card">
          <h3>Inicio</h3>
          <label className="preference-toggle">
            <span>Iniciar minimizada</span>
            <input type="checkbox" checked={settings.startMinimized} onChange={(event) => onStartMinimized(event.target.checked)} />
          </label>
        </section>
        <section className="audio-card">
          <h3>Sonidos</h3>
          <label className="preference-toggle">
            <span>Incluir WAV, OGG y FLAC</span>
            <input type="checkbox" checked={settings.extraAudioFormats ?? false}
              onChange={(event) => onMediaPreference("extraAudioFormats", event.target.checked)} />
          </label>
          <label className="preference-toggle">
            <span>Normalizar volumen</span>
            <input type="checkbox" checked={settings.normalizeAudio ?? false}
              onChange={(event) => onMediaPreference("normalizeAudio", event.target.checked)} />
          </label>
        </section>
        <section className="audio-card">
          <h3>Columnas de la biblioteca</h3>
          {optionalColumns.map((column) => (
            <label className="preference-toggle" key={column}>
              <span>{columns[column].label}</span>
              <input type="checkbox" checked={visibleColumns.includes(column)}
                onChange={(event) => onColumnVisibility(column, event.target.checked)} />
            </label>
          ))}
        </section>
        <section className="audio-card">
          <h3>Atajos del reproductor</h3>
          <label className="preference-toggle">
            <span>Atajos globales</span>
            <input type="checkbox" checked={settings.shortcutsEnabled} onChange={(event) => onShortcutsEnabled(event.target.checked)} />
          </label>
          <ul className="shortcut-list">
            {actions.map(({ id, label, icon }) => {
              const shortcut = settings.actionShortcuts[id];
              return <li key={id}>
                <span><Icon name={icon} />{label}</span>
                {shortcut && <kbd>{shortcut}</kbd>}
                <button type="button" className="secondary" aria-label={(shortcut ? "Editar atajo de " : "Asignar atajo a ") + label}
                  onClick={() => onEditShortcut(id, label, shortcut)}>{shortcut ? "Editar" : "Asignar"}</button>
              </li>;
            })}
          </ul>
        </section>
        {error && <p className="field-error" role="alert">{error}</p>}
      </div>
    </Modal>
  );
}
