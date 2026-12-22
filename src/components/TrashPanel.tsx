import { displayPath } from "../libraryDisplay";
import type { TrashEntry } from "../types";
import { Modal } from "./Modal";

export function TrashPanel({ open, entries, onClose, onRestore, onEmpty, error }: { open: boolean; entries: TrashEntry[]; onClose: () => void; onRestore: (id: string) => void; onEmpty: () => void; error?: string }) {
  if (!open) return null;
  return (
    <Modal className="trash-panel" aria-labelledby="trash-title" onDismiss={onClose}>
        <header>
          <div>
            <h2 id="trash-title">Papelera de Sonidos</h2>
            <p>Restaurar devuelve los archivos y conserva los atajos que sigan libres. Vaciar usa la Papelera de reciclaje de Windows.</p>
          </div>
          <button type="button" onClick={onClose} aria-label="Cerrar papelera">×</button>
        </header>
        <div className="trash-list">
          {entries.length === 0 ? <div className="empty-small">La papelera está vacía.</div> : entries.map((entry) => (
            <article key={entry.id}>
              <div>
                <strong className="truncate" title={entry.name}>{entry.name}</strong>
                {entry.categorySounds && <small>Carpeta</small>}
                <small title={displayPath(entry.originalPath)}>{displayPath(entry.originalPath)}</small>
                <small>{new Date(entry.deletedAt).toLocaleString("es-AR")}</small>
              </div>
              <button onClick={() => onRestore(entry.id)}>Restaurar</button>
            </article>
          ))}
        </div>
        {error && <p className="trash-error field-error" role="alert">{error}</p>}
        <footer>
          <button className="danger-button" disabled={!entries.length} onClick={onEmpty}>Vaciar a Papelera de reciclaje</button>
        </footer>
    </Modal>
  );
}
