import { useEffect, useRef, useState, type FormEvent } from "react";
import { api, type ImportProgress } from "../api/tauri";
import { transferDetail } from "../importProgress";
import { importUrlError, maxImportUrlLength } from "../importUrl";
import { displayPath } from "../libraryDisplay";
import type { LibrarySnapshot } from "../types";
import { Icon } from "./Icon";
import { ConfirmDialog } from "./LibraryDialogs";
import { Modal } from "./Modal";

const noticeDuration = 6000;
/** A random pause of 5 to 10 seconds before each import that was waiting, so
 * YouTube does not receive a burst of requests from the same connection. */
const queuePause = { minimum: 5000, spread: 5000 };
const pauseLabel = "Esperando para la próxima descarga…";

const progressLabels: Record<ImportProgress["stage"], string> = {
  validating: "Validando enlace y destino…",
  preparing: "Preparando herramientas de importación…",
  information: "Obteniendo información…",
  connecting: "Esperando el audio de YouTube…",
  downloading: "Descargando audio…",
  converting: "Convirtiendo a MP3…",
  checking: "Validando el MP3…",
  saving: "Guardando en la biblioteca…",
};

interface ImportRequest {
  url: string;
  root: string;
  category: string;
  refreshTools?: boolean;
}

interface ImportForm {
  url: string;
  category: string;
  request?: ImportRequest;
  refreshTools?: boolean;
}

type Notice = { kind: "success" | "cancelled"; message: string }
  | { kind: "error"; message: string; request?: ImportRequest; suggestRefresh?: boolean };

function ImportNotice({ notice, paused, dismiss, retry }: {
  notice: Notice;
  paused: boolean;
  dismiss: () => void;
  retry: (request: ImportRequest, refreshTools?: boolean) => void;
}) {
  const [hovered, setHovered] = useState(false);
  const [focused, setFocused] = useState(false);
  const remaining = useRef(noticeDuration);
  const retryRequest = notice.kind === "error" ? notice.request : undefined;
  useEffect(() => {
    // An error stays until it is closed or retried, so it is not missed while
    // the import runs in the background.
    if (notice.kind === "error" || paused || hovered || focused) return;
    const startedAt = performance.now();
    const timer = window.setTimeout(dismiss, remaining.current);
    return () => {
      window.clearTimeout(timer);
      remaining.current = Math.max(0, remaining.current - (performance.now() - startedAt));
    };
  }, [dismiss, focused, hovered, notice.kind, paused]);

  return (
    <div className={`import-notice import-notice-${notice.kind}`}
      onPointerEnter={() => setHovered(true)} onPointerLeave={() => setHovered(false)}
      onFocus={() => setFocused(true)} onBlur={(event) => {
        if (!event.currentTarget.contains(event.relatedTarget)) setFocused(false);
      }}>
      <span role={notice.kind === "error" ? "alert" : "status"}>{notice.message}</span>
      <button type="button" className="icon-button" title="Cerrar aviso" aria-label="Cerrar aviso"
        onClick={dismiss}><Icon name="close" /></button>
      {retryRequest && (
        <button type="button" className="text-button import-retry" onClick={() => {
          retry(retryRequest);
          dismiss();
        }}>Reintentar</button>
      )}
      {retryRequest && notice.kind === "error" && notice.suggestRefresh && <button type="button"
        className="text-button import-retry" onClick={() => { retry(retryRequest, true); dismiss(); }}>
        Buscar herramientas actualizadas y reintentar
      </button>}
    </div>
  );
}

export function ImportAudio({ library, selected, trashOpen, toolUpdatesAvailable }: {
  library: LibrarySnapshot;
  selected: string;
  trashOpen: boolean;
  toolUpdatesAvailable?: boolean;
}) {
  const [form, setForm] = useState<ImportForm>();
  const [active, setActive] = useState<ImportRequest>();
  const [waiting, setWaiting] = useState(0);
  const [progress, setProgress] = useState<ImportProgress>();
  const [cancelling, setCancelling] = useState(false);
  const [pausing, setPausing] = useState(false);
  const [held, setHeld] = useState(0);
  const [confirmCancel, setConfirmCancel] = useState<ImportRequest>();
  const [notices, setNotices] = useState<{ id: number; notice: Notice; dismiss: () => void }[]>([]);
  const queue = useRef<ImportRequest[]>([]);
  const running = useRef<ImportRequest | undefined>(undefined);
  const cancellation = useRef<Promise<void> | undefined>(undefined);
  const skipPause = useRef<(() => void) | undefined>(undefined);
  const nextNoticeId = useRef(0);
  const locked = form?.request;
  const root = locked?.root ?? library.root;
  const category = form?.category ?? "";
  const categoryMissing = Boolean(category && !library.categories.some((item) => item.relativePath === category));
  const validation = importUrlError(form?.url ?? "");
  const error = form?.url.trim() && validation ? validation
    : categoryMissing ? "La carpeta elegida ya no está disponible." : undefined;
  const destination = root ? displayPath(category ? `${root}${root.endsWith("\\") || root.endsWith("/") ? "" : "/"}${category}` : root) : "";
  const canCancel = pausing || Boolean(progress && progress.stage !== "saving" && !cancelling);
  const status = cancelling ? "Cancelando…" : pausing ? pauseLabel
    : progress ? progressLabels[progress.stage] : progressLabels.validating;
  const detail = cancelling ? undefined : transferDetail(progress);

  function notify(notice: Notice) {
    const id = nextNoticeId.current++;
    const dismiss = () => setNotices((items) => items.filter((item) => item.id !== id));
    setNotices((items) => [{ id, notice, dismiss }, ...items]);
  }

  /** Waits before an import that was waiting. Resolves false if it is cancelled. */
  function pauseBeforeNext() {
    setPausing(true);
    return new Promise<boolean>((resolve) => {
      const timer = window.setTimeout(() => resolve(true), queuePause.minimum + Math.random() * queuePause.spread);
      skipPause.current = () => {
        window.clearTimeout(timer);
        resolve(false);
      };
    }).finally(() => {
      skipPause.current = undefined;
      setPausing(false);
    });
  }

  async function downloadQueue() {
    for (let first = true; ; first = false) {
      const request = queue.current.shift();
      if (!request) break;
      running.current = request;
      setActive(request);
      setWaiting(queue.current.length);
      setProgress(undefined);
      let lastStage: ImportProgress["stage"] | undefined;
      try {
        if (!first && !await pauseBeforeNext()) {
          notify({ kind: "cancelled", message: "Importación cancelada." });
          continue;
        }
        // A failed lookup keeps the verified tools already installed, so the retry still runs.
        if (request.refreshTools) await api.refreshImportTools().catch(() => {});
        const outcome = await api.importAudio(request.url, request.root, request.category, (value) => {
          lastStage = value.stage;
          if (running.current === request) setProgress(value);
        });
        if (outcome.status === "blocked") {
          // Asking again would extend the block: keep this link and the
          // waiting ones until the user resumes.
          queue.current.unshift(request);
          setHeld(queue.current.length);
          notify({ kind: "error", message: outcome.message });
          break;
        }
        if (outcome.status === "completed") {
          notify({ kind: "success", message: `Descarga completada. Se guardó ${outcome.filename} en tu biblioteca.` });
        } else {
          notify({ kind: "cancelled", message: "Importación cancelada." });
        }
      } catch (failure) {
        notify({ kind: "error", message: String(failure), request,
          suggestRefresh: toolUpdatesAvailable && (lastStage === "information" || lastStage === "downloading") });
      } finally {
        const completed = request;
        setForm((current) => current?.request === completed ? undefined : current);
        setConfirmCancel((current) => current === completed ? undefined : current);
        // Wait for a cancellation already sent before the backend can start the next item.
        if (cancellation.current) await cancellation.current.catch(() => {});
        cancellation.current = undefined;
        setCancelling(false);
      }
    }
    running.current = undefined;
    setActive(undefined);
    setProgress(undefined);
  }

  function enqueue(request: ImportRequest) {
    queue.current.push(request);
    setWaiting(queue.current.length);
    if (!running.current) resume();
  }

  /** Starts the queue again, with the links that a block stopped. */
  function resume() {
    setHeld(0);
    void downloadQueue();
  }

  function discard() {
    queue.current = [];
    setHeld(0);
    // Without an active import, a locked form belongs to a discarded link.
    setForm((current) => current?.request ? undefined : current);
  }

  function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (!form || locked || validation || !library.root || categoryMissing) return;
    const request = { url: form.url.trim(), root: library.root, category, refreshTools: form.refreshTools };
    setForm({ ...form, url: request.url, request });
    enqueue(request);
  }

  /** Imports the same link into the same folder again, in the background. If
   * the library changed or the folder is gone, the form lets the user choose. */
  function retry(request: ImportRequest, refreshTools?: boolean) {
    const sameLibrary = Boolean(library.root) && request.root === library.root;
    const folderExists = !request.category || library.categories.some((item) => item.relativePath === request.category);
    if (sameLibrary && folderExists) {
      enqueue({ url: request.url, root: request.root, category: request.category, refreshTools });
    } else {
      setForm({ url: request.url, category: sameLibrary ? request.category : selected, refreshTools });
    }
  }

  async function cancel(request: ImportRequest) {
    if (running.current !== request) {
      queue.current = queue.current.filter((item) => item !== request);
      setWaiting(queue.current.length);
      if (!running.current) setHeld(queue.current.length);
      setForm((current) => current?.request === request ? undefined : current);
      return;
    }
    if (skipPause.current) {
      skipPause.current();
      return;
    }
    if (cancellation.current) return;
    setCancelling(true);
    cancellation.current = api.cancelImport();
    try {
      await cancellation.current;
    } catch (failure) {
      cancellation.current = undefined;
      setCancelling(false);
      throw failure;
    }
  }

  return (
    <>
      <section className="sidebar-import" aria-label="Descargas de audio">
        {notices.length > 0 && <div className="import-notice-list">
          {notices.map(({ id, notice, dismiss }) => <ImportNotice key={id} notice={notice}
            paused={Boolean(form || confirmCancel)} dismiss={dismiss} retry={retry} />)}
        </div>}
        {active && <div className="import-active">
          <span role="status">{status}{waiting > 0 && ` · ${waiting} en espera`}</span>
          {detail && <small className="import-transfer">{detail}</small>}
          <div className="import-active-controls">
            <progress aria-label={status} aria-valuetext={detail} max={1}
              value={cancelling ? undefined : progress?.fraction ?? undefined} />
            <button type="button" className="text-button"
              onClick={() => setForm({ url: active.url, category: active.category, request: active })}>Ver descarga</button>
          </div>
        </div>}
        {!active && held > 0 && <div className="import-active">
          <span role="status">Descargas detenidas · {held} en espera</span>
          <div className="import-active-controls">
            <button type="button" className="text-button" onClick={resume}>Reanudar</button>
            <button type="button" className="text-button" onClick={discard}>Descartar</button>
          </div>
        </div>}
        <button type="button" className="import-button" disabled={trashOpen || !library.root}
          title="Importar audio" aria-label="Importar audio" onClick={() => setForm({ url: "", category: selected })}>
          <Icon name="download" /> <span>Importar audio</span>
        </button>
      </section>
      {form && <Modal className="editor-panel" aria-labelledby="import-title" onDismiss={() => setForm(undefined)}>
        <form onSubmit={submit} noValidate>
          <header><h2 id="import-title">Importar audio</h2></header>
          <div className="editor-body">
            <label htmlFor="import-url">Enlace de YouTube</label>
            <input id="import-url" type="url" inputMode="url" autoFocus value={form.url} maxLength={maxImportUrlLength}
              readOnly={Boolean(locked)} aria-invalid={!locked && Boolean(form.url.trim() && validation)}
              aria-describedby={!locked && error ? "import-error" : undefined}
              onChange={(event) => setForm({ ...form, url: event.target.value })} />
            <label htmlFor="import-destination">Carpeta de destino</label>
            <select id="import-destination" value={category} disabled={Boolean(locked)}
              onChange={(event) => setForm({ ...form, category: event.target.value })}>
              <option value="">Raíz de la biblioteca</option>
              {categoryMissing && <option value={category}>{displayPath(category)} (no disponible)</option>}
              {library.categories.map((item) => <option key={item.relativePath} value={item.relativePath}>{displayPath(item.relativePath)}</option>)}
            </select>
            <output className={`import-path${locked ? " import-path-locked" : ""}`}
              aria-label="Ruta absoluta de destino">{destination || "Elegí una carpeta de biblioteca"}</output>
            <p>Formato de salida <strong>MP3</strong></p>
            {!locked && <p>El primer uso puede requerir descargar herramientas verificadas. Importá solo contenido cuya descarga estés autorizado a realizar.</p>}
            {!locked && error && <p id="import-error" className="field-error" role="status">{error}</p>}
            {locked && <div className="import-progress">
              <p role="status">{locked === active ? status : "Descarga en espera…"}</p>
              {locked === active && <progress aria-label={status} aria-valuetext={detail} max={1}
                value={cancelling ? undefined : progress?.fraction ?? undefined} />}
              {locked === active && detail && <p className="import-transfer">{detail}</p>}
            </div>}
          </div>
          <footer>
            {locked ? <>
              <button type="button" className="secondary" onClick={() => setForm(undefined)}>Seguir en segundo plano</button>
              <button type="button" className="danger-button" disabled={locked === active && !canCancel}
                onClick={() => setConfirmCancel(locked)}>Cancelar descarga</button>
            </> : <>
              <button type="button" className="secondary" onClick={() => setForm(undefined)}>Cancelar</button>
              <button type="submit" className="accent" disabled={Boolean(validation) || !library.root || categoryMissing}>Importar</button>
            </>}
          </footer>
        </form>
      </Modal>}
      {confirmCancel && <ConfirmDialog question="¿Estás seguro de que querés cancelar la importación?"
        confirmLabel="Cancelar importación" dismissLabel="Seguir importando"
        onClose={() => setConfirmCancel(undefined)} onConfirm={() => cancel(confirmCancel)} />}
    </>
  );
}
