import { useEffect, useRef, useState } from "react";
import type { AppSettings, AudioDevice, AudioDevices, AudioSettings, OutputMode, PlaybackState } from "../types";

interface Props {
  devices: AudioDevices;
  settings: AppSettings;
  playback: PlaybackState;
  requestedMode?: OutputMode;
  error?: string;
  onClose: () => void;
  onRefresh: () => Promise<void>;
  onInstallCable: () => Promise<AudioDevices | undefined>;
  onSaveAudio: (audio: AudioSettings, manageDefaultInput: boolean) => Promise<boolean>;
  onOpenCableDownload: () => void;
}

export function SettingsPanel({
  devices, settings, playback, requestedMode, error, onClose, onRefresh, onInstallCable, onSaveAudio, onOpenCableDownload,
}: Props) {
  const dialog = useRef<HTMLDialogElement>(null);
  const [localDevice, setLocalDevice] = useState(settings.audio.localOutputDevice ?? "");
  const [inputDevice, setInputDevice] = useState(settings.audio.inputDevice ?? "");
  const [virtualDevice, setVirtualDevice] = useState<string>();
  const [manageDefaultInput, setManageDefaultInput] = useState(settings.manageDefaultInput ?? true);
  const [busy, setBusy] = useState(false);
  const [installing, setInstalling] = useState(false);
  const [message, setMessage] = useState("");

  useEffect(() => {
    if (dialog.current && !dialog.current.open) dialog.current.showModal();
  }, []);

  const headphones = devices.outputs.filter((device) => !device.isVirtual);
  const microphones = devices.inputs.filter((device) => !device.isVirtual);
  const cables = devices.outputs.filter((device) => device.isVirtual);
  const savedCable = cables.find((device) => device.id === settings.audio.virtualOutputDevice);
  const chosenCable = (virtualDevice ?? savedCable?.id) || devices.recommendedVirtualOutput || "";
  const cable = cables.find((device) => device.id === chosenCable);
  const hasLocal = localDevice ? headphones.some((device) => device.id === localDevice) : headphones.length > 0;
  const hasMic = inputDevice ? microphones.some((device) => device.id === inputDevice) : microphones.length > 0;
  const chatActive = playback.virtualOutputActive;
  const chatConfigured = Boolean(settings.audio.virtualOutputDevice);
  const readyForChat = hasLocal && hasMic && Boolean(cable);
  const isVbCable = cable && /cable input/i.test(cable.name);

  async function refresh() {
    setBusy(true);
    setMessage("");
    try {
      await onRefresh();
    } finally {
      setBusy(false);
    }
  }

  async function installCable() {
    setInstalling(true);
    setMessage("");
    try {
      const updated = await onInstallCable();
      if (updated) {
        setMessage(updated.virtualAvailable
          ? "Windows detectó el cable virtual. Ya podés activar la salida de chat."
          : "Si completaste la instalación, reiniciá Windows y volvé a buscar dispositivos.");
      }
    } finally {
      setInstalling(false);
    }
  }

  async function save(toChat: boolean) {
    setBusy(true);
    setMessage("");
    try {
      const saved = await onSaveAudio({
        inputDevice: inputDevice || undefined,
        localOutputDevice: localDevice || undefined,
        virtualOutputDevice: toChat ? chosenCable : undefined,
        outputMode: toChat ? requestedMode ?? (chatActive ? playback.outputMode : "todos") : "soloYo",
        localVolume: playback.localVolume,
        transmitVolume: playback.transmitVolume,
      }, manageDefaultInput);
      if (saved) {
        setMessage(toChat ? "Salida de chat guardada." : "Escucha local guardada.");
        if (!toChat) setVirtualDevice(undefined);
      }
    } finally {
      setBusy(false);
    }
  }

  return (
    <dialog
      ref={dialog}
      className="panel audio-panel"
      aria-labelledby="audio-settings-title"
      onCancel={(event) => { event.preventDefault(); onClose(); }}
      onClick={(event) => { if (event.target === event.currentTarget) onClose(); }}
    >
      <header>
        <div>
          <h2 id="audio-settings-title">Configurar audio</h2>
          <p>{requestedMode === "todos" ? "Para usar Todos, conectá la salida de chat."
            : requestedMode === "soloOtros" ? "Para usar Solo los demás, conectá la salida de chat."
            : "Elegí dónde escuchás los sonidos y cómo llegan al chat."}</p>
        </div>
        <button type="button" onClick={onClose} aria-label="Cerrar configuración">×</button>
      </header>
      <div className="audio-setup">
        <section className="audio-card" aria-labelledby="local-audio-title">
          <h3 id="local-audio-title">Escucha local (sólo para vos)</h3>
          <DeviceSelect label="Auriculares o parlantes" value={localDevice} devices={headphones} onChange={setLocalDevice} placeholder="Predeterminado de Windows" />
        </section>
        <section className="audio-card" aria-labelledby="chat-audio-title">
          <div className="audio-card-heading">
            <h3 id="chat-audio-title">Salida para Discord o juegos</h3>
            {chatActive && <span className="route-status ready">Cable activo</span>}
          </div>
          {cables.length === 0 ? (
            <div className="setup-notice">
              <strong>Instalá VB-CABLE para enviar sonidos al chat</strong>
              <p>Es un dispositivo virtual de Windows. Sonidos incluye el paquete de VB-Audio. Confirmá el permiso de administrador, pulsá <strong>Install Driver</strong> y reiniciá Windows al terminar.</p>
              <div className="setup-actions">
                <button type="button" className="accent" disabled={busy || installing} onClick={installCable}>
                  {installing ? "Instalador en curso…" : "Instalar VB-CABLE"}
                </button>
                <button type="button" className="secondary" onClick={onOpenCableDownload}>Apoyar a VB-Audio</button>
              </div>
              <p>VB-CABLE es donationware de VB-Audio.</p>
            </div>
          ) : (
            <>
              <DeviceSelect label="Tu micrófono" value={inputDevice} devices={microphones} onChange={setInputDevice} placeholder="Predeterminado de Windows" />
              {cable && <p>Salida para el chat: <strong>{cable.name}</strong></p>}
              <details className="audio-shortcuts" open={!cable ? true : undefined}>
                <summary>Salida de chat avanzada</summary>
                <DeviceSelect label="Dispositivo de chat" value={virtualDevice ?? chosenCable} devices={cables} onChange={setVirtualDevice} placeholder={devices.recommendedVirtualOutput ? "Automático" : "Elegí un dispositivo"} />
              </details>
              <label className="audio-default-input">
                <input type="checkbox" checked={manageDefaultInput} disabled={busy || installing}
                  onChange={(event) => setManageDefaultInput(event.target.checked)} />
                Cambiar automáticamente el micrófono predeterminado de Windows
              </label>
              {!hasMic && <p role="status">Elegí un micrófono físico disponible para activar el chat.</p>}
              {cable && (
                <div className="chat-instructions">
                  {isVbCable && !manageDefaultInput
                    ? <p>En Discord, elegí <strong>CABLE Output</strong> como micrófono.</p>
                    : isVbCable
                    ? <p>En Discord → Voz y video, dejá <strong>Micrófono</strong> y <strong>Altavoces</strong> en <strong>Predeterminado de Windows</strong>. Sonidos selecciona temporalmente <strong>CABLE Output</strong> como entrada y restaura tu micrófono al salir.</p>
                    : <p>En Discord → Voz y video, elegí como entrada el extremo de grabación de este cable.</p>}
                  <p>Tu micrófono físico se elige acá. En <strong>Solo yo</strong>, Discord recibe tu voz y el MP3 queda en tu escucha local. En <strong>Todos</strong>, el MP3 también va al chat.</p>
                </div>
              )}
            </>
          )}
        </section>
        {message && <p className="setup-feedback" role="status">{message}</p>}
        {error && <p className="setup-error" role="alert">{error}</p>}
      </div>
      <footer>
        <button type="button" className="secondary" disabled={busy || installing} onClick={refresh}>Buscar dispositivos</button>
        <button type="button" className={!cables.length && !chatConfigured ? "accent" : "secondary"} disabled={busy || installing || !hasLocal} onClick={() => save(false)}>
          {chatConfigured ? "Usar solo salida local" : "Guardar salida local"}
        </button>
        {cables.length > 0 && (
          <button type="button" className="accent" disabled={busy || installing || !readyForChat} onClick={() => save(true)}>
            {chatActive ? "Aplicar audio" : "Activar salida de chat"}
          </button>
        )}
      </footer>
    </dialog>
  );
}

function DeviceSelect({ label, value, devices, onChange, placeholder }: {
  label: string;
  value: string;
  devices: AudioDevice[];
  onChange: (value: string) => void;
  placeholder: string;
}) {
  const missing = value && !devices.some((device) => device.id === value);
  return (
    <label className="audio-device-select">
      <span>{label}</span>
      <select value={value} onChange={(event) => onChange(event.target.value)}>
        <option value="">{placeholder}</option>
        {missing && <option value={value} disabled>Dispositivo anterior desconectado</option>}
        {devices.map((device) => <option value={device.id} key={device.id}>
          {device.name}{device.isDefault ? " (predeterminado)" : ""}
        </option>)}
      </select>
    </label>
  );
}
