import { useRef, useState, type FormEvent } from "react";
import { api, type ImportProgress } from "../api/tauri";
import { importUrlError, maxImportUrlLength } from "../importUrl";
import { displayPath } from "../libraryDisplay";
import type { LibrarySnapshot } from "../types";
import { Icon } from "./Icon";
import { ConfirmDialog } from "./LibraryDialogs";
import { Modal } from "./Modal";

const progressLabels: Record<ImportProgress["stage"], string> = {
  validating: "Validando enlace y destino…",
  preparing: "Preparando herramientas de importación…",
  information: "Obteniendo información…",
  downloading: "Descargando audio…",
  converting: "Convirtiendo a MP3…",
  checking: "Validando el MP3…",
  saving: "Guardando en la biblioteca…",
  playing: "Iniciando la reproducción…",
};

type Result = { status: "completed" | "cancelled" | "error"; text: string };

function absolutePath(root: string, category: string) {
  const path = root.startsWith("\\\\?\\UNC\\") ? "\\\\" + root.slice(8) : root.replace(/^\\\\\?\\/, "");
  return category ? `${path}${path.endsWith("\\") ? "" : "\\"}${category}` : path;
}

export function ImportAudio({ library, selected, trashOpen }: { library: LibrarySnapshot; selected: string; trashOpen: boolean }) {
  const [open, setOpen] = useState(false);
  const [url, setUrl] = useState("");
  const [category, setCategory] = useState("");
  const [busy, setBusy] = useState(false);
  const [jobRoot, setJobRoot] = useState<string>();
  const [progress, setProgress] = useState<ImportProgress>();
  const [cancelling, setCancelling] = useState(false);
  const [confirmCancel, setConfirmCancel] = useState(false);
  const [result, setResult] = useState<Result>();
  const inFlight = useRef(false);
  const root = jobRoot ?? library.root;
  const categoryMissing = Boolean(category && !library.categories.some((item) => item.relativePath === category));
  const validation = importUrlError(url);
  const spotify = !validation && new URL(url.trim()).hostname === "open.spotify.com";
  const canCancel = Boolean(progress && progress.stage !== "playing" && !cancelling);
  const status = cancelling ? "Cancelando…"
    : progress?.stage === "information" && spotify ? "Identificando la pista y consultando las descargas públicas de Audius…"
    : progress ? progressLabels[progress.stage] : "Validando enlace y destino…";

  function show() {
    if (!busy && !result) setCategory(selected);
    setOpen(true);
  }

  function dismiss() {
    setOpen(false);
    setConfirmCancel(false);
    if (!busy) {
      setJobRoot(undefined);
      setUrl("");
      setResult(undefined);
    }
  }

  function clearResult() {
    setJobRoot(undefined);
    setResult(undefined);
  }

  async function start(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (inFlight.current || validation || !library.root || categoryMissing) return;
    inFlight.current = true;
    setBusy(true);
    setJobRoot(library.root);
    setResult(undefined);
    setProgress(undefined);
    try {
      const outcome = await api.importAudio(url, library.root, category, setProgress);
      setResult(outcome.status === "completed"
        ? { status: "completed", text: outcome.playbackError
            ? `Se guardó ${outcome.filename}. No se pudo iniciar la reproducción. ${outcome.playbackError}`
            : `Se guardó ${outcome.filename} y empezó a sonar.` }
        : { status: "cancelled", text: "Importación cancelada." });
    } catch (error) {
      setResult({ status: "error", text: String(error) });
    } finally {
      inFlight.current = false;
      setBusy(false);
      setCancelling(false);
      setConfirmCancel(false);
    }
  }

  async function cancel() {
    if (!inFlight.current) return;
    setCancelling(true);
    try {
      await api.cancelImport();
    } catch (error) {
      setCancelling(false);
      throw error;
    }
  }

  const error = url.trim() && validation ? validation : categoryMissing && !busy && !result ? "La carpeta elegida ya no está disponible." : undefined;
  const buttonLabel = busy ? "Importación en curso" : result ? "Ver resultado de importación" : "Importar audio";
  return (
    <>
      <button type="button" className="import-button secondary" disabled={trashOpen || (!library.root && !busy && !result)}
        title={buttonLabel} aria-label={buttonLabel} onClick={show}>
        <Icon name="download" /> <span>{busy ? "Importando…" : result ? "Ver importación" : "Importar audio"}</span>
      </button>
      {open && <Modal className="editor-panel" aria-labelledby="import-title" onDismiss={dismiss}>
        <form onSubmit={(event) => void start(event)} noValidate>
          <header><h2 id="import-title">Importar audio</h2></header>
          <div className="editor-body">
            <label htmlFor="import-url">Enlace de YouTube o Spotify</label>
            <input id="import-url" type="url" inputMode="url" autoFocus value={url} maxLength={maxImportUrlLength}
              readOnly={busy} aria-invalid={Boolean(url.trim() && validation)} aria-describedby={error ? "import-error" : undefined}
              onChange={(event) => { setUrl(event.target.value); clearResult(); }} />
            <label htmlFor="import-destination">Carpeta de destino</label>
            <select id="import-destination" value={category} disabled={busy}
              onChange={(event) => { setCategory(event.target.value); clearResult(); }}>
              <option value="">Raíz de la biblioteca</option>
              {categoryMissing && <option value={category}>{displayPath(category)} (no disponible)</option>}
              {library.categories.map((item) => <option key={item.relativePath} value={item.relativePath}>{displayPath(item.relativePath)}</option>)}
            </select>
            <output className="import-path" aria-label="Ruta absoluta de destino">{root ? absolutePath(root, category) : "Elegí una carpeta de biblioteca"}</output>
            <p>Formato de salida <strong>MP3</strong></p>
            {spotify && !busy && !result && <p>La pista debe tener una coincidencia con descarga pública habilitada en Audius.</p>}
            {!busy && !result && <p>El primer uso puede requerir descargar herramientas verificadas. Importá solo contenido cuya descarga estés autorizado a realizar.</p>}
            {error && <p id="import-error" className="field-error" role="status">{error}</p>}
            {busy && <div className="import-progress">
              <p role="status">{status}</p>
              <progress aria-label={status} max={1} value={cancelling ? undefined : progress?.fraction ?? undefined} />
            </div>}
            {result && <p className={result.status === "error" ? "field-error" : "import-result"} role="status">{result.text}</p>}
          </div>
          <footer>
            {busy ? <>
              <button type="button" className="secondary" onClick={dismiss}>Seguir en segundo plano</button>
              <button type="button" className="danger-button" disabled={!canCancel} onClick={() => setConfirmCancel(true)}>Cancelar</button>
            </> : <>
              <button type="button" className="secondary" onClick={dismiss}>{result ? "Cerrar" : "Cancelar"}</button>
              {result?.status !== "completed" && <button type="submit" className="accent"
                disabled={Boolean(validation) || !library.root || categoryMissing}>Importar</button>}
            </>}
          </footer>
        </form>
      </Modal>}
      {open && busy && confirmCancel && progress?.stage !== "playing" && <ConfirmDialog question="¿Estás seguro de que querés cancelar la importación?"
        confirmLabel="Cancelar importación" dismissLabel="Seguir importando"
        onClose={() => setConfirmCancel(false)} onConfirm={cancel} />}
    </>
  );
}
