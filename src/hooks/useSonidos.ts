import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { api, listenForBackend } from "../api/tauri";
import { sortSounds, type SortField, type SoundSort } from "../libraryDisplay";
import type { BootstrapData, LibrarySnapshot, PlaybackState, TrashEntry } from "../types";

export function useSonidos() {
  const [data, setData] = useState<BootstrapData>();
  const [categoryPath, setSelectedCategory] = useState("");
  const [query, setQuery] = useState("");
  const [sort, setSort] = useState<SoundSort>(null);
  const [shuffle, setShuffle] = useState(false);
  const [audioRequest, setAudioRequest] = useState(0);
  const [busy, setBusy] = useState(true);
  const [error, setError] = useState<string>();
  const latestLibrary = useRef<LibrarySnapshot | undefined>(undefined);
  const playbackStatus = data?.playback.status;
  const directoryOrder = sort === null;
  const ready = data !== undefined;

  const replaceLibrary = useCallback((library: LibrarySnapshot) => {
    if (latestLibrary.current && latestLibrary.current.revision >= library.revision) return;
    latestLibrary.current = library;
    setData((current) => current && library.revision > current.library.revision
      ? { ...current, library }
      : current);
  }, []);
  const replacePlayback = useCallback((playback: PlaybackState) => {
    setData((current) => current && playback.revision > current.playback.revision
      ? { ...current, playback }
      : current);
    if (playback.error) setError(playback.error);
  }, []);

  useEffect(() => {
    let mounted = true;
    let unlisten: (() => void) | undefined;
    void (async () => {
      try {
        const unsubscribe = await listenForBackend(replaceLibrary, replacePlayback, setError, setShuffle,
          () => setAudioRequest((count) => count + 1),
          (audio) => setData((current) => current && { ...current, settings: { ...current.settings, audio } }));
        if (!mounted) {
          unsubscribe();
          return;
        }
        unlisten = unsubscribe;
        const initial = await api.bootstrap();
        if (mounted) {
          replaceLibrary(initial.library);
          setData({ ...initial, library: latestLibrary.current ?? initial.library });
          if (initial.recoveryWarning) setError(initial.recoveryWarning);
        }
      } catch (reason) {
        if (mounted) setError(String(reason));
      } finally {
        if (mounted) setBusy(false);
      }
    })();
    const refreshLibrary = async () => {
      try {
        const library = await api.librarySnapshot(latestLibrary.current?.revision ?? 0);
        if (mounted && library) replaceLibrary(library);
      } catch {
        // The bootstrap handles IPC errors while the application starts.
      }
    };
    const libraryTimer = window.setInterval(refreshLibrary, 1500);
    window.addEventListener("focus", refreshLibrary);
    return () => {
      mounted = false;
      unlisten?.();
      window.clearInterval(libraryTimer);
      window.removeEventListener("focus", refreshLibrary);
    };
  }, [replaceLibrary, replacePlayback]);

  useEffect(() => {
    if (ready) void api.setLibraryExplorerOrder(directoryOrder).catch(() => {});
  }, [directoryOrder, ready]);

  useEffect(() => {
    if (!playbackStatus) return;
    let poll: number | undefined;
    let resume: number | undefined;
    let active = true;
    let pending = false;
    const visible = () => document.visibilityState === "visible";

    async function refresh() {
      if (!visible() || pending) return;
      pending = true;
      try {
        const playback = await api.playbackState();
        if (active) replacePlayback(playback);
      } catch {
        // Live events remain available when a fallback query fails.
      } finally {
        pending = false;
      }
    }

    function startPolling() {
      window.clearInterval(poll);
      if (visible() && playbackStatus === "reproduciendo") {
        poll = window.setInterval(refresh, 1_000);
      }
    }

    function resync() {
      window.clearTimeout(resume);
      if (visible()) resume = window.setTimeout(refresh, 32);
    }

    function onVisibilityChange() {
      startPolling();
      resync();
    }

    startPolling();
    window.addEventListener("focus", resync);
    document.addEventListener("visibilitychange", onVisibilityChange);
    return () => {
      active = false;
      window.clearInterval(poll);
      window.clearTimeout(resume);
      window.removeEventListener("focus", resync);
      document.removeEventListener("visibilitychange", onVisibilityChange);
    };
  }, [playbackStatus, replacePlayback]);

  const selectedCategory = data?.library.categories.some((category) => category.relativePath === categoryPath)
    ? categoryPath : "";

  useEffect(() => {
    if (categoryPath && !selectedCategory) setSelectedCategory("");
  }, [categoryPath, selectedCategory]);

  const sounds = data?.library.sounds;
  const visibleSounds = useMemo(() => {
    if (!sounds) return [];
    const normalized = searchable(query.trim());
    const filtered = sounds
      .filter((sound) => !selectedCategory || sound.categoryPath === selectedCategory || sound.categoryPath.startsWith(`${selectedCategory}\\`))
      .filter((sound) => !normalized || searchable(sound.name).includes(normalized));
    return sortSounds(filtered, sort);
  }, [sounds, query, selectedCategory, sort]);

  const run = useCallback(async <T,>(operation: () => Promise<T>, apply?: (value: T) => void) => {
    setError(undefined);
    try {
      const result = await operation();
      apply?.(result);
      return result;
    } catch (reason) {
      setError(String(reason));
      return undefined;
    }
  }, []);

  return {
    data,
    setData,
    busy,
    error,
    dismissError: () => setError(undefined),
    reportError: setError,
    shuffle,
    audioRequest,
    selectedCategory,
    setSelectedCategory,
    query,
    setQuery,
    visibleSounds,
    sort,
    clearSort: () => setSort(null),
    clearTableFilters: () => { setSort(null); setQuery(""); },
    cycleSort: (field: SortField) => setSort((current) => {
      if (current?.field !== field) return { field, direction: "ascending" };
      return current.direction === "ascending" ? { field, direction: "descending" } : null;
    }),
    run,
    replaceLibrary,
    replacePlayback,
    replaceTrash: (trash: TrashEntry[]) => setData((current) => current ? { ...current, trash } : current),
  };
}

/** Ignores case and accents in the search, but keeps ñ apart from n. */
function searchable(text: string) {
  return text.toLocaleLowerCase("es").normalize("NFD")
    .replace(/(?<!n)\u0303|(?!\u0303)\p{Mn}/gu, "")
    .normalize("NFC");
}
