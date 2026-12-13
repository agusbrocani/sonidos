import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { api, listenForBackend } from "../api/tauri";
import type { BootstrapData, LibrarySnapshot, PlaybackState, TrashEntry } from "../types";

export function useSonidos() {
  const [data, setData] = useState<BootstrapData>();
  const [categoryPath, setSelectedCategory] = useState("");
  const [query, setQuery] = useState("");
  const [busy, setBusy] = useState(true);
  const [error, setError] = useState<string>();
  const latestLibrary = useRef<LibrarySnapshot | undefined>(undefined);

  const replaceLibrary = useCallback((library: LibrarySnapshot) => {
    if (latestLibrary.current && latestLibrary.current.revision >= library.revision) return;
    latestLibrary.current = library;
    setData((current) => current && library.revision > current.library.revision
      ? { ...current, library }
      : current);
  }, []);
  const replacePlayback = useCallback((playback: PlaybackState) => {
    setData((current) => (current ? { ...current, playback } : current));
    if (playback.error) setError(playback.error);
  }, []);

  useEffect(() => {
    let mounted = true;
    let unlisten: (() => void) | undefined;
    void (async () => {
      try {
        const unsubscribe = await listenForBackend(replaceLibrary, replacePlayback, setError);
        if (!mounted) {
          unsubscribe();
          return;
        }
        unlisten = unsubscribe;
        const initial = await api.bootstrap();
        if (mounted) {
          replaceLibrary(initial.library);
          setData({ ...initial, library: latestLibrary.current ?? initial.library });
        }
      } catch (reason) {
        if (mounted) setError(String(reason));
      } finally {
        if (mounted) setBusy(false);
      }
    })();
    const timer = window.setInterval(() => {
      if (mounted) invokePlayback(replacePlayback);
    }, 300);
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
      window.clearInterval(timer);
      window.clearInterval(libraryTimer);
      window.removeEventListener("focus", refreshLibrary);
    };
  }, [replaceLibrary, replacePlayback]);

  const selectedCategory = data?.library.categories.some((category) => category.relativePath === categoryPath)
    ? categoryPath : "";

  useEffect(() => {
    if (categoryPath && !selectedCategory) setSelectedCategory("");
  }, [categoryPath, selectedCategory]);

  const visibleSounds = useMemo(() => {
    if (!data) return [];
    const normalized = query.trim().toLocaleLowerCase("es");
    return data.library.sounds
      .filter((sound) => !selectedCategory || sound.categoryPath === selectedCategory || sound.categoryPath.startsWith(`${selectedCategory}\\`))
      .filter((sound) => !normalized || sound.name.toLocaleLowerCase("es").includes(normalized))
      .sort((a, b) => a.name.localeCompare(b.name, "es", { sensitivity: "base", numeric: true }));
  }, [data, query, selectedCategory]);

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
    selectedCategory,
    setSelectedCategory,
    query,
    setQuery,
    visibleSounds,
    run,
    replaceLibrary,
    replacePlayback,
    replaceTrash: (trash: TrashEntry[]) => setData((current) => current ? { ...current, trash } : current),
  };
}

async function invokePlayback(apply: (state: PlaybackState) => void) {
  try {
    apply(await api.playbackState());
  } catch {
    // El evento de error inicial ya informa si no se está ejecutando dentro de Tauri.
  }
}
