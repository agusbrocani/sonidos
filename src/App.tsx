import { useState } from "react";
import { api } from "./api/tauri";
import { Player } from "./components/Player";
import { SettingsPanel } from "./components/SettingsPanel";
import { Sidebar } from "./components/Sidebar";
import { SoundTable } from "./components/SoundTable";
import { TrashPanel } from "./components/TrashPanel";
import { useSonidos } from "./hooks/useSonidos";
import type { OutputMode, Sound } from "./types";

export default function App() {
  const state = useSonidos();
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [requestedMode, setRequestedMode] = useState<OutputMode>();
  const [connectingAudio, setConnectingAudio] = useState(false);
  const [trashOpen, setTrashOpen] = useState(false);

  if (state.busy) return <div className="splash"><span>S</span><p>Preparando Sonidos…</p></div>;
  if (!state.data) return <div className="fatal"><h1>No se pudo iniciar Sonidos</h1><p>{state.error || "Abrí la aplicación desde Tauri."}</p></div>;
  const { data } = state;

  const playAt = (offset: number) => {
    const current = state.visibleSounds.findIndex((sound) => sound.id === data.playback.soundId);
    if (!state.visibleSounds.length) return;
    const next = current < 0 ? 0 : (current + offset + state.visibleSounds.length) % state.visibleSounds.length;
    state.run(() => api.play(state.visibleSounds[next].id), state.replacePlayback);
  };
  const configureShortcut = (sound: Sound) => {
    const value = window.prompt("Atajo (ej.: Control+Shift+Numpad1). Dejá vacío para quitarlo:", sound.shortcut || "");
    if (value !== null) state.run(() => api.setShortcut(`sound:${sound.id}`, value), (settings) => state.setData((current) => current && { ...current, settings }));
  };
  const refreshAudioDevices = async () => {
    await state.run(api.devices, (devices) => state.setData((current) => current && { ...current, devices }));
  };
  const openAudioSettings = (mode?: OutputMode) => {
    setRequestedMode(mode);
    setSettingsOpen(true);
    void refreshAudioDevices();
  };
  const setOutput = async (mode: OutputMode, local: number, transmit: number) => {
    const connecting = mode !== "soloYo" && !data.playback.virtualOutputActive;
    if (connecting) setConnectingAudio(true);
    try {
      const result = await state.run(() => api.setOutput(mode, local, transmit));
      if (result?.status === "applied") {
        state.setData((current) => current && {
          ...current,
          settings: { ...current.settings, audio: result.audio },
        });
        state.replacePlayback(result.playback);
      } else if (connecting || result?.status === "setupRequired") {
        if (result?.status === "setupRequired") {
          state.setData((current) => current && { ...current, devices: result.devices });
        }
        setRequestedMode(mode);
        setSettingsOpen(true);
      }
    } finally {
      if (connecting) setConnectingAudio(false);
    }
  };
  const audioStatus = data.playback.virtualOutputActive ? "Cable activo"
    : data.settings.audio.virtualOutputDevice ? "Chat desconectado"
    : data.devices.virtualAvailable ? "Chat sin activar" : "Solo local";
  const selectedCategory = data.library.categories.find((category) => category.relativePath === state.selectedCategory);
  const trashCategory = () => {
    if (selectedCategory && window.confirm(`¿Mover la carpeta “${selectedCategory.name}” y sus MP3 a la papelera de Sonidos?`)) {
      void state.run(() => api.trashCategory(selectedCategory.relativePath), state.replaceLibrary);
    }
  };

  return (
    <div className="app-shell">
      <Sidebar
        root={data.library.root}
        categories={data.library.categories}
        selected={state.selectedCategory}
        onSelect={state.setSelectedCategory}
        onChooseRoot={() => state.run(api.chooseRoot, (library) => library && state.replaceLibrary(library))}
        onCreate={() => {
          const name = window.prompt("Nombre de la categoría:");
          if (name) state.run(() => api.createCategory(state.selectedCategory, name), state.replaceLibrary);
        }}
        onOpenTrash={() => { state.run(api.trash, state.replaceTrash); setTrashOpen(true); }}
      />
      <main className="main-content">
        <header className="topbar">
          <div><h1>{state.selectedCategory ? state.selectedCategory.split("\\").at(-1) : "Todos los sonidos"}</h1><p>{state.visibleSounds.length} sonidos · {data.greeting}</p></div>
          <div className="top-actions">
            {selectedCategory && <button className="category-trash" onClick={trashCategory}>Enviar carpeta a papelera</button>}
            <label className="search"><span>⌕</span><input value={state.query} onChange={(e) => state.setQuery(e.target.value)} placeholder="Buscar sonidos…" /></label>
            <button className="icon-button large" onClick={() => openAudioSettings()} title="Configuración">⚙</button>
          </div>
        </header>
        {data.library.warnings.map((warning) => <div className="inline-warning" key={warning}>{warning}</div>)}
        {!data.library.root ? <div className="onboarding"><span>S</span><h2>Elegí tu biblioteca</h2><p>Sonidos refleja automáticamente las carpetas y los MP3 que ya tenés en el disco.</p><button onClick={() => state.run(api.chooseRoot, (library) => library && state.replaceLibrary(library))}>Elegir carpeta raíz</button></div> : <SoundTable sounds={state.visibleSounds} playingId={data.playback.soundId} onPlay={(sound) => state.run(() => api.play(sound.id), state.replacePlayback)} onRename={(sound) => { const name = window.prompt("Nuevo nombre:", sound.name); if (name) state.run(() => api.renameSound(sound.id, name), state.replaceLibrary); }} onMove={(sound) => { const category = window.prompt("Categoría de destino (vacío = raíz):", sound.categoryPath); if (category !== null) state.run(() => api.moveSound(sound.id, category), state.replaceLibrary); }} onShortcut={configureShortcut} onTrash={(sound) => { if (window.confirm(`¿Mover “${sound.name}” a la papelera de Sonidos?`)) state.run(() => api.trashSound(sound.id), state.replaceLibrary); }} />}
      </main>
      <Player state={data.playback} audioStatus={audioStatus} connectingAudio={connectingAudio} onConfigureAudio={() => openAudioSettings()} onToggle={() => state.run(api.togglePause, state.replacePlayback)} onStop={() => state.run(api.stop, state.replacePlayback)} onPrevious={() => playAt(-1)} onNext={() => playAt(1)} onSeek={(ms) => state.run(() => api.seek(ms), state.replacePlayback)} onOutput={setOutput} />
      {settingsOpen && (
        <SettingsPanel
          devices={data.devices}
          settings={data.settings}
          playback={data.playback}
          requestedMode={requestedMode}
          error={state.error}
          onClose={() => setSettingsOpen(false)}
          onRefresh={refreshAudioDevices}
          onInstallCable={() => state.run(
            api.installCable,
            (devices) => state.setData((current) => current && { ...current, devices }),
          )}
          onOpenCableDownload={() => { void state.run(api.openCableDownload); }}
          onSaveAudio={async (audio) => !!await state.run(
            () => api.configureAudio(audio),
            (settings) => state.setData((current) => current && { ...current, settings }),
          )}
          onShortcutsEnabled={(enabled) => state.run(
            () => api.setShortcutsEnabled(enabled),
            (settings) => state.setData((current) => current && { ...current, settings }),
          )}
        />
      )}
      <TrashPanel open={trashOpen} entries={data.trash} onClose={() => setTrashOpen(false)} onRestore={(id) => state.run(() => api.restoreTrash(id), (library) => { state.replaceLibrary(library); state.run(api.trash, state.replaceTrash); })} onEmpty={() => state.run(api.emptyTrash, () => state.run(api.trash, state.replaceTrash))} />
      {state.error && !settingsOpen && <div className="toast" role="alert"><span>{state.error}</span><button onClick={state.dismissError}>×</button></div>}
    </div>
  );
}
