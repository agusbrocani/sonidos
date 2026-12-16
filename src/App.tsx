import { useEffect, useRef, useState, type CSSProperties } from "react";
import { api } from "./api/tauri";
import { Icon } from "./components/Icon";
import { ConfirmDialog, MoveDialog, NameDialog, ShortcutDialog } from "./components/LibraryDialogs";
import { Player } from "./components/Player";
import { SettingsPanel } from "./components/SettingsPanel";
import { minSidebarWidth, Sidebar } from "./components/Sidebar";
import { SoundTable } from "./components/SoundTable";
import { TrashPanel } from "./components/TrashPanel";
import { useSonidos } from "./hooks/useSonidos";
import { displayPath } from "./libraryDisplay";
import type { OutputMode, Sound } from "./types";

type Editor = { kind: "category"; parent: string } | { kind: "rename" | "move" | "shortcut"; sound: Sound };
type Confirmation = { question: string; detail?: string; action: () => Promise<void> };

export default function App() {
  const state = useSonidos();
  const { run, visibleSounds } = state;
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [requestedMode, setRequestedMode] = useState<OutputMode>();
  const [connectingAudio, setConnectingAudio] = useState(false);
  const [trashOpen, setTrashOpen] = useState(false);
  const [editor, setEditor] = useState<Editor>();
  const [confirmation, setConfirmation] = useState<Confirmation>();
  const [selection, setSelection] = useState<string>();
  const [shuffle, setShuffle] = useState(false);
  const [settingShuffle, setSettingShuffle] = useState(false);
  const [preferredSidebarWidth, setSidebarWidth] = useState(230);
  const [viewportWidth, setViewportWidth] = useState(window.innerWidth);
  const openingShortcut = useRef(false);
  const maxSidebarWidth = Math.max(minSidebarWidth, Math.min(420, Math.floor(viewportWidth * 0.4)));
  const sidebarWidth = Math.min(preferredSidebarWidth, maxSidebarWidth);
  const libraryReady = Boolean(state.data);

  useEffect(() => {
    const resize = () => setViewportWidth(window.innerWidth);
    window.addEventListener("resize", resize);
    return () => window.removeEventListener("resize", resize);
  }, []);

  useEffect(() => {
    if (libraryReady) void run(() => api.setPlaybackQueue(visibleSounds.map((sound) => sound.id)));
  }, [libraryReady, run, visibleSounds]);

  if (state.busy) return <div className="splash"><span>S</span><p>Preparando Sonidos…</p></div>;
  if (!state.data) return <div className="fatal"><h1>No se pudo iniciar Sonidos</h1><p>{state.error || "Abrí Sonidos desde el menú Inicio."}</p></div>;
  const { data } = state;

  const playAt = (previous: boolean) => state.run(() => api.skip(previous), state.replacePlayback);
  const toggleShuffle = async () => {
    setSettingShuffle(true);
    try {
      await run(() => api.setShuffle(visibleSounds.map((sound) => sound.id), !shuffle), setShuffle);
    } finally {
      setSettingShuffle(false);
    }
  };
  const configureShortcut = async (sound: Sound) => {
    if (openingShortcut.current) return;
    openingShortcut.current = true;
    const capturing = await state.run(() => api.setShortcutCapture(true));
    openingShortcut.current = false;
    if (capturing) setEditor({ kind: "shortcut", sound });
  };
  const closeEditor = () => {
    if (editor?.kind === "shortcut") void state.run(() => api.setShortcutCapture(false));
    setEditor(undefined);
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
  const heading = selectedCategory?.name ?? "Todos los sonidos";
  const count = visibleSounds.length;
  const selectedSound = visibleSounds.find((sound) => sound.id === selection);
  const trashCategory = () => {
    if (selectedCategory) setConfirmation({
      question: "¿Estás seguro de que querés enviar esta carpeta a la papelera?",
      detail: displayPath(selectedCategory.relativePath) + " y sus sonidos se moverán a la papelera de Sonidos.",
      action: async () => state.replaceLibrary(await api.trashCategory(selectedCategory.relativePath)),
    });
  };
  const trashSound = (sound: Sound) => setConfirmation({
    question: "¿Estás seguro de que querés enviar este sonido a la papelera?",
    detail: sound.name,
    action: async () => state.replaceLibrary(await api.trashSound(sound.id)),
  });
  const emptyTrash = () => setConfirmation({
    question: "¿Estás seguro de que querés vaciar la papelera de Sonidos?",
    detail: "Los archivos se moverán a la Papelera de reciclaje de Windows.",
    action: async () => {
      const result = await api.emptyTrash();
      state.replaceTrash(await api.trash());
      if (result.failed.length) throw result.failed.map(({ name, reason }) => `${name}: ${reason}`).join("\n");
    },
  });
  const chooseRoot = () => state.run(api.chooseRoot, (library) => {
    if (library) {
      setSelection(undefined);
      state.setSelectedCategory("");
      state.replaceLibrary(library);
    }
  });
  const togglePlayback = () => {
    if (data.playback.status !== "detenido") return state.run(api.togglePause, state.replacePlayback);
    return selectedSound ? state.run(() => api.play(selectedSound.id), state.replacePlayback) : playAt(false);
  };

  return (
    <div className="app-shell" style={{ "--sidebar-width": sidebarWidth + "px" } as CSSProperties}>
      <Sidebar
        root={data.library.root}
        categories={data.library.categories}
        selected={state.selectedCategory}
        onSelect={state.setSelectedCategory}
        onChooseRoot={chooseRoot}
        onCreate={() => setEditor({ kind: "category", parent: state.selectedCategory })}
        onOpenTrash={() => { state.run(api.trash, state.replaceTrash); setTrashOpen(true); }}
        width={sidebarWidth}
        maxWidth={maxSidebarWidth}
        onResize={(width) => setSidebarWidth(Math.max(minSidebarWidth, Math.min(width, maxSidebarWidth)))}
      />
      <main className="main-content">
        <header className="topbar">
          <div className="topbar-title"><h1 className="truncate" title={heading}>{heading}</h1><p>{count === 1 ? "1 sonido detectado" : count + " sonidos detectados"}</p></div>
          <div className="top-actions">
            {selectedCategory && <button className="category-trash" onClick={trashCategory} aria-label="Enviar carpeta a papelera" title="Enviar carpeta a papelera"><Icon name="trash" /><span>Enviar carpeta a papelera</span></button>}
            <label className="search"><span aria-hidden="true">⌕</span><input aria-label="Buscar sonidos" value={state.query} onChange={(e) => state.setQuery(e.target.value)} placeholder="Buscar sonidos…" /></label>
            <button className="icon-button large" onClick={() => openAudioSettings()} title="Configuración" aria-label="Configuración">⚙</button>
          </div>
        </header>
        {data.library.warnings.map((warning) => <div className="inline-warning" key={warning}>{warning}</div>)}
        {!data.library.root
          ? <div className="onboarding"><span>S</span><h2>Elegí tu biblioteca</h2><p>Sonidos refleja automáticamente las carpetas y los MP3 que ya tenés en el disco.</p><button onClick={chooseRoot}>Elegir carpeta raíz</button></div>
          : <SoundTable sounds={visibleSounds} playback={data.playback} selectedId={selectedSound?.id} sort={state.sort} onSort={state.cycleSort}
              onSelect={(sound) => setSelection(sound.id)}
              onPlay={(sound) => state.run(() => api.play(sound.id), state.replacePlayback)}
              onToggle={(sound) => state.run(() => api.play(sound.id, true), state.replacePlayback)}
              onRename={(sound) => setEditor({ kind: "rename", sound })}
              onMove={(sound) => setEditor({ kind: "move", sound })}
              onShortcut={configureShortcut} onTrash={trashSound} />}
      </main>
      <Player state={data.playback} audioStatus={audioStatus} connectingAudio={connectingAudio} canPlay={count > 0}
        shuffle={shuffle} settingShuffle={settingShuffle} onShuffle={toggleShuffle}
        onConfigureAudio={() => openAudioSettings()} onToggle={togglePlayback}
        onStop={() => state.run(api.stop, state.replacePlayback)}
        onPrevious={() => playAt(true)} onNext={() => playAt(false)}
        onSeek={(ms) => state.run(() => api.seek(ms), state.replacePlayback)} onOutput={setOutput} />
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
      <TrashPanel open={trashOpen} entries={data.trash} onClose={() => setTrashOpen(false)}
        onRestore={(id) => state.run(async () => {
          state.replaceLibrary(await api.restoreTrash(id));
          state.replaceTrash(await api.trash());
        })} onEmpty={emptyTrash} error={state.error} />
      {editor?.kind === "category" && <NameDialog
        siblings={data.library.categories.filter((category) => category.relativePath.split("\\").slice(0, -1).join("\\") === editor.parent).map((category) => category.name)}
        onClose={closeEditor} onSave={async (name) => state.replaceLibrary(await api.createCategory(editor.parent, name))} />}
      {editor?.kind === "rename" && <NameDialog sound={editor.sound} siblings={data.library.sounds
        .filter((sound) => sound.categoryPath === editor.sound.categoryPath && sound.id !== editor.sound.id).map((sound) => sound.name)}
        onClose={closeEditor} onSave={async (name) => state.replaceLibrary(await api.renameSound(editor.sound.id, name))} />}
      {editor?.kind === "move" && <MoveDialog sound={editor.sound} categories={data.library.categories}
        onClose={closeEditor} onSave={async (path) => state.replaceLibrary(await api.moveSound(editor.sound.id, path))} />}
      {editor?.kind === "shortcut" && <ShortcutDialog sound={editor.sound} onClose={closeEditor}
        onSave={async (shortcut) => {
          const settings = await api.setShortcut("sound:" + editor.sound.id, shortcut);
          state.setData((current) => current && { ...current, settings });
        }} />}
      {confirmation && <ConfirmDialog question={confirmation.question} detail={confirmation.detail}
        onClose={() => setConfirmation(undefined)} onConfirm={confirmation.action} />}
      {state.error && !settingsOpen && !trashOpen && <div className="toast" role="alert"><span>{state.error}</span><button onClick={state.dismissError} aria-label="Cerrar aviso">×</button></div>}
    </div>
  );
}
