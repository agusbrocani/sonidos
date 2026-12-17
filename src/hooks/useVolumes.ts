import { useEffect, useRef, useState } from "react";
import { api } from "../api/tauri";
import type { PlaybackState } from "../types";
import { usePreference } from "./usePreference";

type Volumes = Pick<PlaybackState, "localVolume" | "transmitVolume">;
type Job = { volumes: Volumes; persist: boolean };
const initial = { localVolume: 0.8, transmitVolume: 0.8 };
const isBoolean = (value: unknown): value is boolean => typeof value === "boolean";

export function useVolumes(
  playback: PlaybackState | undefined,
  replacePlayback: (state: PlaybackState) => void,
  reportError: (message: string) => void,
) {
  const [linked, setLinked] = usePreference("sonidos.linkedVolumes", false, isBoolean);
  const [draft, setDraft] = useState<Volumes>();
  const latest = useRef<Volumes>(undefined);
  const timer = useRef<number>(undefined);
  const queued = useRef<Job>(undefined);
  const committing = useRef<Volumes>(undefined);
  const sending = useRef(false);

  useEffect(() => () => window.clearTimeout(timer.current), []);

  async function send(job: Job) {
    queued.current = job;
    if (sending.current) return;
    sending.current = true;
    try {
      while (queued.current) {
        const { volumes, persist } = queued.current;
        queued.current = undefined;
        try {
          replacePlayback(await api.setVolumes(volumes.localVolume, volumes.transmitVolume, persist));
        } catch (error) {
          if (persist && latest.current === volumes) reportError(String(error));
        }
        if (persist && latest.current === volumes) {
          latest.current = undefined;
          setDraft(undefined);
        }
        if (persist && committing.current === volumes) committing.current = undefined;
      }
    } finally {
      sending.current = false;
    }
  }

  function flush() {
    window.clearTimeout(timer.current);
    timer.current = undefined;
    if (latest.current && committing.current !== latest.current) {
      committing.current = latest.current;
      void send({ volumes: latest.current, persist: true });
    }
  }

  function change(channel: keyof Volumes, value: number, both = linked) {
    const current = latest.current ?? playback ?? initial;
    const volumes = both
      ? { localVolume: value, transmitVolume: value }
      : { localVolume: current.localVolume, transmitVolume: current.transmitVolume, [channel]: value };
    latest.current = volumes;
    setDraft(volumes);
    window.clearTimeout(timer.current);
    timer.current = window.setTimeout(flush, 180);
    void send({ volumes, persist: false });
  }

  function toggleLink() {
    setLinked(!linked);
    if (!linked) {
      change("localVolume", (latest.current ?? playback ?? initial).localVolume, true);
      flush();
    }
  }

  const values = draft ?? playback ?? initial;
  return { values, linked, change, flush, toggleLink };
}
