import { useLayoutEffect, useRef, useState, type FormEvent, type KeyboardEvent, type ReactNode } from "react";
import { displayPath, nameError } from "../libraryDisplay";
import type { Category, Sound, SoundTrim } from "../types";
import { Modal } from "./Modal";

type Save = (value: string) => Promise<void>;

function Editor({ title, hint, submitLabel, value, invalid, onClose, onSave, children, extra }: {
  title: string;
  hint?: string;
  submitLabel: string;
  value: string;
  invalid?: boolean;
  onClose: () => void;
  onSave: Save;
  children: (error: string | undefined, busy: boolean) => ReactNode;
  extra?: (save: Save, busy: boolean) => ReactNode;
}) {
  const [busy, setBusy] = useState(false);
  const [failure, setFailure] = useState<{ value: string; message: string }>();
  const error = failure?.value === value ? failure.message : undefined;
  const form = useRef<HTMLFormElement>(null);
  useLayoutEffect(() => {
    if (error) form.current?.querySelector<HTMLElement>("[data-editor-field]")?.focus();
  }, [error]);

  async function save(next: string) {
    setBusy(true);
    setFailure(undefined);
    try {
      await onSave(next);
      onClose();
    } catch (reason) {
      setFailure({ value, message: String(reason) });
    } finally {
      setBusy(false);
    }
  }

  function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (!invalid && !busy && !error) void save(value);
  }

  return (
    <Modal className="editor-panel" aria-labelledby="editor-title" onDismiss={() => { if (!busy) onClose(); }}>
      <form ref={form} onSubmit={submit}>
        <header><div><h2 id="editor-title">{title}</h2>{hint && <p>{hint}</p>}</div></header>
        <div className="editor-body">{children(error, busy)}</div>
        <footer>
          {extra?.(save, busy)}
          <button type="button" className="secondary" disabled={busy} onClick={onClose}>Cancelar</button>
          <button type="submit" className="accent" disabled={invalid || busy || Boolean(error)}>{submitLabel}</button>
        </footer>
      </form>
    </Modal>
  );
}

export function NameDialog({ sound, siblings, onClose, onSave }: {
  sound?: Sound;
  siblings: string[];
  onClose: () => void;
  onSave: Save;
}) {
  const [value, setValue] = useState(sound?.name ?? "");
  const [edited, setEdited] = useState(false);
  const validation = nameError(value, sound ? 251 : 255)
    ?? (siblings.some((name) => name.toLowerCase() === value.toLowerCase()) ? "Ya existe un elemento con ese nombre." : undefined);

  return (
    <Editor title={sound ? "Renombrar sonido" : "Nueva categoría"} submitLabel={sound ? "Guardar" : "Crear"}
      value={value} invalid={Boolean(validation) || value === sound?.name} onClose={onClose} onSave={onSave}>
      {(error, busy) => {
        const message = error || (edited ? validation : undefined);
        return (
          <>
            <label htmlFor="item-name">{sound ? "Nombre del sonido" : "Nombre de la categoría"}</label>
            <input id="item-name" data-editor-field autoFocus readOnly={busy} value={value} aria-invalid={Boolean(message)}
              aria-describedby={message ? "editor-error" : undefined}
              onChange={(event) => { setValue(event.target.value); setEdited(true); }} />
            {message && <FieldError>{message}</FieldError>}
          </>
        );
      }}
    </Editor>
  );
}

export function MoveDialog({ sound, categories, onClose, onSave }: {
  sound: Sound;
  categories: Category[];
  onClose: () => void;
  onSave: Save;
}) {
  const [value, setValue] = useState(sound.categoryPath);
  return (
    <Editor title="Mover sonido" hint={sound.name} value={value} submitLabel="Mover"
      invalid={value === sound.categoryPath} onClose={onClose} onSave={onSave}>
      {(error, busy) => (
        <>
          <label htmlFor="move-category">Categoría de destino</label>
          <select id="move-category" data-editor-field autoFocus disabled={busy} value={value} onChange={(event) => setValue(event.target.value)}
            aria-describedby={error ? "editor-error" : undefined}>
            <option value="">Raíz</option>
            {categories.map((category) => <option key={category.relativePath} value={category.relativePath}>{displayPath(category.relativePath)}</option>)}
          </select>
          {error && <FieldError>{error}</FieldError>}
        </>
      )}
    </Editor>
  );
}

export function TrimDialog({ sound, onClose, onSave }: {
  sound: Sound;
  onClose: () => void;
  onSave: (trim: SoundTrim | null) => Promise<void>;
}) {
  const duration = sound.sourceDurationMs ?? sound.durationMs;
  const [start, setStart] = useState(String((sound.trim?.startMs ?? 0) / 1000));
  const [end, setEnd] = useState(String((sound.trim?.endMs ?? duration) / 1000));
  const startMs = Math.round(Number(start) * 1000);
  const endMs = Math.round(Number(end) * 1000);
  const valid = start !== "" && end !== "" && startMs >= 0 && startMs < endMs && endMs <= duration;
  return (
    <Editor title="Recortar reproducción" hint={sound.name} submitLabel="Guardar recorte"
      value={`${start}|${end}`} invalid={!valid} onClose={onClose}
      onSave={(value) => onSave(value ? { startMs, endMs } : null)}
      extra={sound.trim ? (save, busy) => <button type="button" className="secondary" disabled={busy}
        onClick={() => void save("")}>Quitar recorte</button> : undefined}>
      {(error, busy) => <>
        <label htmlFor="trim-start">Inicio (segundos)</label>
        <input id="trim-start" data-editor-field autoFocus readOnly={busy} type="number" step="0.001" min="0"
          max={duration / 1000} value={start} onChange={(event) => setStart(event.target.value)} />
        <label htmlFor="trim-end">Fin (segundos)</label>
        <input id="trim-end" readOnly={busy} type="number" step="0.001" min="0"
          max={duration / 1000} value={end} onChange={(event) => setEnd(event.target.value)} />
        {error && <FieldError>{error}</FieldError>}
      </>}
    </Editor>
  );
}

const supportedKeys = /^(?:Key[A-Z]|Digit[0-9]|F(?:[1-9]|1[0-9]|2[0-4])|Numpad(?:[0-9]|Add|Decimal|Divide|Enter|Equal|Multiply|Subtract)|Arrow(?:Up|Down|Left|Right)|Backquote|Backslash|BracketLeft|BracketRight|Pause|Comma|Equal|Minus|Period|Quote|Semicolon|Slash|Backspace|CapsLock|Enter|Space|Tab|Delete|End|Home|Insert|PageDown|PageUp|PrintScreen|ScrollLock|NumLock|AudioVolume(?:Down|Up|Mute)|Media(?:Play|Pause|PlayPause|Stop|TrackNext|TrackPrevious))$/;

function pressedModifiers(event: KeyboardEvent<HTMLButtonElement>) {
  const keys: string[] = [];
  if (event.ctrlKey) keys.push("Control");
  if (event.altKey) keys.push("Alt");
  if (event.shiftKey) keys.push("Shift");
  if (event.metaKey) keys.push("Super");
  return keys;
}

export function ShortcutDialog({ label, shortcut, onClose, onSave }: { label: string; shortcut?: string; onClose: () => void; onSave: Save }) {
  const [value, setValue] = useState(shortcut ?? "");
  const [preview, setPreview] = useState<string[]>();
  const [captureError, setCaptureError] = useState<string>();
  const keys = preview ?? (value ? value.split("+") : []);

  function capture(event: KeyboardEvent<HTMLButtonElement>) {
    if (event.key === "Escape" || (event.key === "Tab" && !event.ctrlKey && !event.altKey && !event.metaKey)) return;
    event.preventDefault();
    if (event.repeat || event.nativeEvent.isComposing) return;
    const keys = pressedModifiers(event);

    setCaptureError(undefined);
    if (["Control", "Alt", "Shift", "Meta", "AltGraph"].includes(event.key)) {
      setPreview(keys);
    } else if (supportedKeys.test(event.code)) {
      keys.push(event.code.replace(/^(?:Key|Digit)(?=[A-Z0-9]$)/, ""));
      setValue(keys.join("+"));
      setPreview(undefined);
    } else {
      setPreview(keys);
      setCaptureError("Esa tecla no se puede asignar. Probá otra combinación.");
    }
  }

  return (
    <Editor title={shortcut ? "Editar atajo" : "Asignar atajo"} hint={label} submitLabel="Guardar" value={value}
      invalid={!value || value === shortcut || Boolean(preview) || Boolean(captureError)} onClose={onClose} onSave={onSave}
      extra={shortcut ? (save, busy) => (
        <button type="button" className="text-button remove-shortcut" disabled={busy} onClick={() => void save("")}>Quitar atajo</button>
      ) : undefined}>
      {(error, busy) => (
        <>
          <p id="shortcut-help">Presioná la combinación que querés asignar. Presioná Esc para cancelar.</p>
          <button type="button" className="shortcut-capture" data-editor-field autoFocus disabled={busy} onKeyDown={capture}
            onKeyUp={(event) => {
              if (preview) {
                const modifiers = pressedModifiers(event);
                setPreview(modifiers.length ? modifiers : undefined);
              }
            }}
            onBlur={() => setPreview(undefined)}
            aria-describedby={error || captureError ? "shortcut-help editor-error" : "shortcut-help"}>
            {keys.length ? keys.map((key) => (
              <kbd key={key}>{key === "Control" ? "Ctrl" : key === "Super" ? "Windows" : key}</kbd>
            )) : "Presioná el atajo acá"}
          </button>
          {(captureError || error) && <FieldError>{captureError || error}</FieldError>}
        </>
      )}
    </Editor>
  );
}

function FieldError({ children }: { children: ReactNode }) {
  return <p id="editor-error" className="field-error" role="status">{children}</p>;
}

export function ConfirmDialog({ question, detail, confirmLabel = "Sí", dismissLabel = "Cancelar", onClose, onConfirm }: {
  question: string;
  detail?: string;
  confirmLabel?: string;
  dismissLabel?: string;
  onClose: () => void;
  onConfirm: () => Promise<void>;
}) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string>();

  async function confirm() {
    setBusy(true);
    setError(undefined);
    try {
      await onConfirm();
      onClose();
    } catch (reason) {
      setError(String(reason));
    } finally {
      setBusy(false);
    }
  }

  return (
    <Modal className="editor-panel" role="alertdialog" aria-labelledby="confirm-title"
      aria-describedby={detail ? "confirm-detail" : undefined} onDismiss={() => { if (!busy) onClose(); }}>
      <header><h2 id="confirm-title">{question}</h2></header>
      {(detail || error) && <div className="editor-body">
        {detail && <p id="confirm-detail">{detail}</p>}
        {error && <FieldError>{error}</FieldError>}
      </div>}
      <footer>
        <button type="button" className="secondary" autoFocus disabled={busy} onClick={onClose}>{dismissLabel}</button>
        <button type="button" className="danger-button" disabled={busy} onClick={() => void confirm()}>{busy ? "Procesando…" : confirmLabel}</button>
      </footer>
    </Modal>
  );
}
