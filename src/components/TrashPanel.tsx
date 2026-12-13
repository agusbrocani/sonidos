import type { TrashEntry } from "../types";

export function TrashPanel({ open, entries, onClose, onRestore, onEmpty }: { open: boolean; entries: TrashEntry[]; onClose: () => void; onRestore: (id: string) => void; onEmpty: () => void }) {
  if (!open) return null;
  return (
    <div className="modal-backdrop" onMouseDown={onClose}>
      <section className="panel trash-panel" onMouseDown={(event) => event.stopPropagation()}>
        <header>
          <div>
            <h2>Papelera de Sonidos</h2>
            <p>Restaurar devuelve los archivos y conserva sus atajos. Vaciar usa la Papelera de reciclaje de Windows.</p>
          </div>
          <button onClick={onClose} aria-label="Cerrar papelera">×</button>
        </header>
        <div className="trash-list">
          {entries.length === 0 ? <div className="empty-small">La papelera está vacía.</div> : entries.map((entry) => (
            <article key={entry.id}>
              <div>
                <strong>{entry.name}</strong>
                {entry.categorySounds && <small>Carpeta</small>}
                <small>{entry.originalPath}</small>
                <small>{new Date(entry.deletedAt).toLocaleString("es-AR")}</small>
              </div>
              <button onClick={() => onRestore(entry.id)}>Restaurar</button>
            </article>
          ))}
        </div>
        <footer>
          <button className="danger-button" disabled={!entries.length} onClick={onEmpty}>Vaciar a Papelera de reciclaje</button>
        </footer>
      </section>
    </div>
  );
}
