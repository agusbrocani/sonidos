import { useCallback, useEffect, useLayoutEffect, useRef, useState, type CSSProperties } from "react";
import { flushSync } from "react-dom";
import { api } from "./api/tauri";
import { Icon } from "./components/Icon";
import { ImportAudio } from "./components/ImportAudio";
import { ConfirmDialog, MoveDialog, NameDialog, ShortcutDialog, TrimDialog } from "./components/LibraryDialogs";
import { LibraryWarnings } from "./components/LibraryWarnings";
import { Player } from "./components/Player";
import { PreferencesPanel } from "./components/PreferencesPanel";
import { SettingsPanel } from "./components/SettingsPanel";
import { minSidebarWidth, Sidebar } from "./components/Sidebar";
import { SoundTable } from "./components/SoundTable";
import { TrashPanel } from "./components/TrashPanel";
import { useSonidos } from "./hooks/useSonidos";
import { usePreference } from "./hooks/usePreference";
import { useVolumes } from "./hooks/useVolumes";
import { displayPath, type SoundSort } from "./libraryDisplay";
import { defaultTableLayout, isTableLayout, type OptionalColumn } from "./tableLayout";
import type { AppSettings, OutputMode, Sound } from "./types";

type Editor = { kind: "category"; parent: string } | { kind: "rename" | "move" | "trim"; sound: Sound }
  | { kind: "shortcut"; target: string; label: string; shortcut?: string };
type Confirmation = { question: string; detail?: string; confirmLabel?: string; action: () => Promise<void> };
type Theme = "dark" | "light";
const isTheme = (value: unknown): value is Theme => value === "dark" || value === "light";

export default function App() {
  const state = useSonidos();
  const { run, reportError, visibleSounds, setData, audioRequest, query, selectedCategory: categoryPath, sort } = state;
  const [panel, setPanel] = useState<"audio" | "preferences">();
  const [requestedMode, setRequestedMode] = useState<OutputMode>();
  const [connectingAudio, setConnectingAudio] = useState(false);
  const [trashOpen, setTrashOpen] = useState(false);
  const [editor, setEditor] = useState<Editor>();
  const [confirmation, setConfirmation] = useState<Confirmation>();
  const [selection, setSelection] = useState<string>();
  const [theme, setTheme] = usePreference<Theme>("sonidos.theme", "dark", isTheme);
  const [tableLayout, setTableLayout] = usePreference("sonidos.tableLayout", defaultTableLayout, isTableLayout);
  const [settingShuffle, setSettingShuffle] = useState(false);
  const [settingContinuous, setSettingContinuous] = useState(false);
  const [settingRepeat, setSettingRepeat] = useState(false);
  const [preferredSidebarWidth, setSidebarWidth] = useState(230);
  const [viewportWidth, setViewportWidth] = useState(window.innerWidth);
  const openingShortcut = useRef(false);
  const searchInput = useRef<HTMLInputElement>(null);
  const previousQueueView = useRef<{ ids: string[]; sort: SoundSort; categoryPath: string; query: string; root: string | null }>(undefined);
  const maxSidebarWidth = Math.max(minSidebarWidth, Math.min(420, Math.floor(viewportWidth * 0.4)));
  const sidebarWidth = Math.min(preferredSidebarWidth, maxSidebarWidth);
  const libraryReady = Boolean(state.data);
  const root = state.data?.library.root ?? null;
  const volumes = useVolumes(state.data?.playback, state.replacePlayback, reportError);

  useLayoutEffect(() => { document.documentElement.dataset.theme = theme; }, [theme]);

  const refreshAudioDevices = useCallback(async () => {
    await run(api.devices, (devices) => setData((current) => current && { ...current, devices }));
  }, [run, setData]);
  const openAudioSettings = useCallback((mode?: OutputMode) => {
    setRequestedMode(mode);
    setPanel("audio");
    void refreshAudioDevices();
  }, [refreshAudioDevices]);
  useEffect(() => { if (audioRequest) openAudioSettings(); }, [audioRequest, openAudioSettings]);

  useEffect(() => {
    const resize = () => setViewportWidth(window.innerWidth);
    window.addEventListener("resize", resize);
    return () => window.removeEventListener("resize", resize);
  }, []);

  useEffect(() => {
    if (!libraryReady) return;
    const ids = visibleSounds.map((sound) => sound.id);
    const previous = previousQueueView.current;
    // Keep the circular order when playing a track changes its own sort position.
    if (sort?.field === "playCount" && previous?.sort === sort && previous.root === root
      && previous.categoryPath === categoryPath && previous.query === query && previous.ids.length === ids.length) {
      const currentIds = new Set(ids);
      if (previous.ids.every((id) => currentIds.has(id))) return;
    }
    previousQueueView.current = { ids, sort, categoryPath, query, root };
    if (!previous || ids.length !== previous.ids.length || ids.some((id, index) => id !== previous.ids[index])) {
      // This runs on its own, so it must not clear a message the user has not read.
      void api.setPlaybackQueue(ids).catch((reason) => reportError(String(reason)));
    }
  }, [libraryReady, reportError, visibleSounds, sort, categoryPath, query, root]);

  const changeTheme = () => {
    const next = theme === "dark" ? "light" : "dark";
    if (document.startViewTransition && !window.matchMedia("(prefers-reduced-motion: reduce)").matches) {
      document.startViewTransition(() => flushSync(() => setTheme(next)));
    } else {
      setTheme(next);
    }
  };

  if (state.busy) return <div className="splash"><span>S</span><p>Preparando Sonidos…</p></div>;
  if (!state.data) return <div className="fatal"><h1>No se pudo iniciar Sonidos</h1><p>{state.error || "Abrí Sonidos desde el menú Inicio."}</p></div>;
  const { data } = state;

  const playAt = (previous: boolean) => state.run(() => api.skip(previous), state.replacePlayback);
  const toggleShuffle = async () => {
    setSettingShuffle(true);
    try {
      await run(() => api.toggleShuffle(visibleSounds.map((sound) => sound.id)));
    } finally {
      setSettingShuffle(false);
    }
  };
  const toggleContinuous = async () => {
    setSettingContinuous(true);
    try {
      await run(() => api.setContinuousPlayback(!data.settings.continuousPlayback), (continuousPlayback) => {
        setData((current) => current && { ...current, settings: { ...current.settings, continuousPlayback } });
      });
    } finally {
      setSettingContinuous(false);
    }
  };
  const toggleRepeat = async () => {
    setSettingRepeat(true);
    try {
      await run(() => api.setRepeatCurrent(!data.repeatCurrent), (repeatCurrent) => {
        setData((current) => current && { ...current, repeatCurrent });
      });
    } finally {
      setSettingRepeat(false);
    }
  };
  const setColumnVisibility = (column: OptionalColumn, visible: boolean) => {
    setTableLayout((layout) => {
      const current = layout.visibleOptional ?? [];
      return { ...layout, visibleOptional: visible ? [...current, column] : current.filter((id) => id !== column) };
    });
    if (!visible && sort?.field === column) state.clearSort();
  };
  const configureShortcut = async (target: string, label: string, shortcut?: string) => {
    if (openingShortcut.current) return;
    openingShortcut.current = true;
    const capturing = await state.run(() => api.setShortcutCapture(true));
    openingShortcut.current = false;
    if (capturing) setEditor({ kind: "shortcut", target, label, shortcut });
  };
  const closeEditor = () => {
    if (editor?.kind === "shortcut") void state.run(() => api.setShortcutCapture(false));
    setEditor(undefined);
  };
  const replaceSettings = (settings: AppSettings) => setData((current) => current && { ...current, settings });
  const setOutput = async (mode: OutputMode) => {
    const connecting = mode !== "soloYo" && !data.playback.virtualOutputActive;
    if (connecting) setConnectingAudio(true);
    try {
      const result = await state.run(() => api.setOutput(mode));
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
        setPanel("audio");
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
  const countLabel = query.trim()
    ? (count === 1 ? "sonido visible" : "sonidos visibles")
    : (count === 1 ? "sonido detectado" : "sonidos detectados");
  const selectedSound = visibleSounds.find((sound) => sound.id === selection);
  const trashCategory = () => {
    if (selectedCategory) setConfirmation({
      question: "¿Estás seguro de que querés enviar esta carpeta a la papelera?",
      detail: "Se moverá la carpeta «" + displayPath(selectedCategory.relativePath)
        + "» con sus subcarpetas. El contador muestra solo los "
        + (data.settings.extraAudioFormats ? "archivos de audio compatibles" : "MP3")
        + " detectados. Si hay otros archivos o enlaces, movelos fuera de la carpeta antes de continuar.",
      confirmLabel: "Enviar carpeta a papelera",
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
        importControls={<ImportAudio library={data.library} selected={state.selectedCategory} trashOpen={trashOpen} toolUpdatesAvailable={data.toolUpdatesAvailable} />}
        width={sidebarWidth}
        maxWidth={maxSidebarWidth}
        onResize={(width) => setSidebarWidth(Math.max(minSidebarWidth, Math.min(width, maxSidebarWidth)))}
      />
      <main className="main-content">
        <header className="topbar">
          <div className="topbar-title"><h1 className="truncate" title={heading}>{heading}</h1>
            <p>{count} {countLabel}</p>
          </div>
          <div className="top-actions">
            {selectedCategory && <button className="category-trash" onClick={trashCategory} aria-label="Enviar carpeta a papelera" title="Enviar carpeta a papelera"><Icon name="trash" /><span>Enviar carpeta a papelera</span></button>}
            <div className="search" role="search">
              <span aria-hidden="true">⌕</span>
              <input ref={searchInput} aria-label="Buscar sonidos" value={query} onChange={(event) => state.setQuery(event.target.value)}
                onKeyDown={(event) => { if (event.key === "Escape" && query) state.setQuery(""); }} placeholder="Buscar sonidos…" />
              {query && <button type="button" className="icon-button search-clear" aria-label="Limpiar búsqueda" title="Limpiar búsqueda"
                onClick={() => { state.setQuery(""); searchInput.current?.focus(); }}><Icon name="close" size={13} /></button>}
            </div>
            {data.library.root && <button type="button" className="icon-button" aria-label="Restablecer vista de sonidos" title="Restablecer columnas, orden y búsqueda"
              onClick={() => { setTableLayout(defaultTableLayout); state.clearTableFilters(); }}><Icon name="reset" /></button>}
            <button type="button" className="icon-button" aria-label={theme === "dark" ? "Cambiar a modo claro" : "Cambiar a modo oscuro"}
              title={theme === "dark" ? "Cambiar a modo claro" : "Cambiar a modo oscuro"}
              onClick={changeTheme}><Icon name={theme === "dark" ? "sun" : "moon"} /></button>
            <button type="button" className="icon-button" onClick={() => { state.dismissError(); setPanel("preferences"); }} title="Preferencias" aria-label="Preferencias"><Icon name="settings" /></button>
          </div>
        </header>
        <LibraryWarnings key={data.library.root ?? ""} warnings={data.library.warnings} />
        {!data.library.root
          ? <div className="onboarding"><span>S</span><h2>Elegí tu biblioteca</h2><p>Sonidos refleja automáticamente las carpetas y los {data.settings.extraAudioFormats ? "archivos de audio" : "MP3"} que ya tenés en el disco.</p><button onClick={chooseRoot}>Elegir carpeta raíz</button></div>
          : <SoundTable sounds={visibleSounds} playback={data.playback} selectedId={selectedSound?.id} sort={state.sort} onSort={state.cycleSort}
              layout={tableLayout} onLayout={setTableLayout} extraAudioFormats={data.settings.extraAudioFormats}
              onSelect={(sound) => setSelection(sound.id)}
              onPlay={(sound) => state.run(() => api.play(sound.id), state.replacePlayback)}
              onToggle={(sound) => state.run(() => api.play(sound.id, true), state.replacePlayback)}
              onRename={(sound) => setEditor({ kind: "rename", sound })}
              onMove={(sound) => setEditor({ kind: "move", sound })}
              onTrim={(sound) => setEditor({ kind: "trim", sound })}
              onShortcut={(sound) => configureShortcut("sound:" + sound.id, sound.name, sound.shortcut ?? undefined)} onTrash={trashSound} />}
      </main>
      <Player state={data.playback} audioStatus={audioStatus} connectingAudio={connectingAudio} canPlay={count > 0}
        shuffle={state.shuffle} settingShuffle={settingShuffle} onShuffle={toggleShuffle}
        repeatCurrent={data.repeatCurrent} settingRepeat={settingRepeat} onRepeat={toggleRepeat}
        continuous={data.settings.continuousPlayback} settingContinuous={settingContinuous} onContinuous={toggleContinuous}
        onConfigureAudio={() => openAudioSettings()} onToggle={togglePlayback}
        onStop={() => state.run(api.stop, state.replacePlayback)}
        onPrevious={() => playAt(true)} onNext={() => playAt(false)}
        onSeek={(ms) => state.run(() => api.seek(ms), state.replacePlayback)} onOutput={setOutput}
        localVolume={volumes.values.localVolume} transmitVolume={volumes.values.transmitVolume}
        linkedVolumes={volumes.linked} onVolume={volumes.change} onVolumeCommit={volumes.flush} onLinkVolumes={volumes.toggleLink} />
      {panel === "audio" && (
        <SettingsPanel
          devices={data.devices}
          settings={data.settings}
          playback={{ ...data.playback, localVolume: volumes.values.localVolume, transmitVolume: volumes.values.transmitVolume }}
          requestedMode={requestedMode}
          error={state.error}
          onClose={() => setPanel(undefined)}
          onRefresh={refreshAudioDevices}
          onInstallCable={() => state.run(
            api.installCable,
            (devices) => state.setData((current) => current && { ...current, devices }),
          )}
          onOpenCableDownload={() => { void state.run(api.openCableDownload); }}
          onSaveAudio={async (audio, manageDefaultInput) => !!await state.run(
            () => api.configureAudio(audio, manageDefaultInput),
            (settings) => state.setData((current) => current && { ...current, settings }),
          )}
        />
      )}
      {panel === "preferences" && <PreferencesPanel settings={data.settings} error={state.error}
        visibleColumns={tableLayout.visibleOptional ?? []} onColumnVisibility={setColumnVisibility}
        onClose={() => setPanel(undefined)}
        onStartMinimized={(enabled) => run(() => api.setStartMinimized(enabled), replaceSettings)}
        onMediaPreference={(preference, enabled) => run(() => api.setMediaPreferences({ [preference]: enabled }), replaceSettings)}
        onShortcutsEnabled={(enabled) => run(() => api.setShortcutsEnabled(enabled), replaceSettings)}
        onEditShortcut={(action, label, shortcut) => configureShortcut("action:" + action, label, shortcut)} />}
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
      {editor?.kind === "trim" && <TrimDialog sound={editor.sound} onClose={closeEditor}
        onSave={async (trim) => state.replaceLibrary(await api.setSoundTrim(editor.sound.id, trim))} />}
      {editor?.kind === "shortcut" && <ShortcutDialog label={editor.label} shortcut={editor.shortcut} onClose={closeEditor}
        onSave={async (shortcut) => {
          replaceSettings(await api.setShortcut(editor.target, shortcut));
        }} />}
      {confirmation && <ConfirmDialog question={confirmation.question} detail={confirmation.detail}
        confirmLabel={confirmation.confirmLabel}
        onClose={() => setConfirmation(undefined)} onConfirm={confirmation.action} />}
      {state.error && !panel && !trashOpen && <div className="toast" role="alert"><span>{state.error}</span><button onClick={state.dismissError} aria-label="Cerrar aviso">×</button></div>}
    </div>
  );
}
