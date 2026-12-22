import { useLayoutEffect, useState } from "react";
import type { OutputMode, PlaybackState } from "../types";
import { Icon } from "./Icon";
import { formatTime } from "./SoundTable";

interface Props {
  state: PlaybackState;
  audioStatus: string;
  connectingAudio: boolean;
  canPlay: boolean;
  shuffle: boolean;
  settingShuffle: boolean;
  onShuffle: () => void;
  repeatCurrent: boolean;
  settingRepeat: boolean;
  onRepeat: () => void;
  continuous: boolean;
  settingContinuous: boolean;
  onContinuous: () => void;
  onConfigureAudio: () => void;
  onToggle: () => void;
  onStop: () => void;
  onPrevious: () => void;
  onNext: () => void;
  onSeek: (position: number) => void;
  onOutput: (mode: OutputMode) => void;
  localVolume: number;
  transmitVolume: number;
  linkedVolumes: boolean;
  onVolume: (channel: "localVolume" | "transmitVolume", value: number) => void;
  onVolumeCommit: () => void;
  onLinkVolumes: () => void;
}

export function Player({ state, audioStatus, connectingAudio, canPlay, shuffle, settingShuffle, onShuffle, repeatCurrent, settingRepeat, onRepeat,
  continuous, settingContinuous, onContinuous, onConfigureAudio, onToggle, onStop,
  onPrevious, onNext, onSeek, onOutput, localVolume, transmitVolume, linkedVolumes, onVolume, onVolumeCommit, onLinkVolumes }: Props) {
  const active = state.status !== "detenido";
  const playing = state.status === "reproduciendo";
  const toggleLabel = playing ? "Pausar" : active ? "Reanudar" : "Reproducir";
  return (
    <footer className="player">
      <div className="now-playing">
        <div className="cover">♫</div>
        <div><small>{playing ? "REPRODUCIENDO" : active ? "EN PAUSA" : "DETENIDO"}</small><strong title={state.title}>{state.title || "Ningún sonido"}</strong></div>
      </div>
      <div className="transport">
        <div className="transport-buttons">
          <button onClick={onPrevious} disabled={!canPlay} aria-label="Anterior" title="Anterior"><Icon name="previous" /></button>
          <button className="primary-play" onClick={onToggle} disabled={!active && !canPlay} aria-label={toggleLabel} title={toggleLabel}><Icon name={playing ? "pause" : "play"} size={18} /></button>
          <button onClick={onStop} disabled={!active} aria-label="Detener" title="Detener"><Icon name="stop" /></button>
          <button onClick={onNext} disabled={!canPlay} aria-label="Siguiente" title="Siguiente"><Icon name="next" /></button>
          <button className="shuffle-button" onClick={onShuffle} disabled={settingShuffle} aria-label="Reproducción aleatoria"
            aria-pressed={shuffle} title={shuffle ? "Aleatorio activado" : "Aleatorio desactivado"}><Icon name="shuffle" /></button>
          <button className="repeat-button" onClick={onRepeat} disabled={settingRepeat} aria-label="Bucle de este tema"
            aria-pressed={repeatCurrent} title={repeatCurrent ? "Desactivar el bucle" : "Repetir este tema en bucle"}><Icon name="repeat" /></button>
          <button className="continuous-button" onClick={onContinuous} disabled={settingContinuous}
            aria-label="Reproducción continua" aria-pressed={continuous}
            title={continuous ? "Detener al terminar este tema" : "Reproducir todos los sonidos visibles"}>
            {continuous ? "Continuar" : "Solo este"}
          </button>
        </div>
        <PlaybackProgress state={state} onSeek={onSeek} />
      </div>
      <div className="output-controls">
        <button className="audio-setup-button" type="button" onClick={onConfigureAudio}>
          <span>⚙ Configurar audio</span>
          <span aria-live="polite" className={state.virtualOutputActive ? "route-status ready" : "route-status"}>{connectingAudio ? "Conectando…" : audioStatus}</span>
        </button>
        <label>Destino
          <select disabled={connectingAudio} value={state.outputMode} onChange={(event) => onOutput(event.target.value as OutputMode)}>
            <option value="soloYo">Solo yo</option>
            <option value="soloOtros">Solo los demás</option>
            <option value="todos">Todos</option>
          </select>
        </label>
        <div className="volume-controls">
          <label title="Volumen de escucha local">Yo
            <input type="range" min="0" max="1" step="0.01" value={localVolume} disabled={connectingAudio}
              onChange={(event) => onVolume("localVolume", Number(event.target.value))}
              onPointerUp={onVolumeCommit} onBlur={onVolumeCommit} />
          </label>
          <label title="Volumen enviado a los demás">Otros
            <input type="range" min="0" max="1" step="0.01" value={transmitVolume} disabled={connectingAudio || !state.virtualOutputActive}
              onChange={(event) => onVolume("transmitVolume", Number(event.target.value))}
              onPointerUp={onVolumeCommit} onBlur={onVolumeCommit} />
          </label>
          <button type="button" className="icon-button volume-link" aria-label="Vincular volúmenes" aria-pressed={linkedVolumes}
            title={linkedVolumes ? "Desvincular volúmenes" : "Vincular volúmenes"} onClick={onLinkVolumes}><Icon name="linked" size={15} /></button>
        </div>
      </div>
    </footer>
  );
}

export function PlaybackProgress({ state, onSeek }: { state: PlaybackState; onSeek: Props["onSeek"] }) {
  const { status, soundId, positionMs, durationMs, revision } = state;
  const [position, setPosition] = useState(positionMs);
  // While the main button drags the thumb, the position stays local and a
  // single seek is sent on release. Keyboard changes still seek right away.
  // A discarded drag has no value and ignores its changes until the release.
  const [drag, setDrag] = useState<{ value?: number }>();
  const endDrag = (seek: boolean) => {
    if (drag === undefined) return;
    setDrag(undefined);
    if (seek && drag.value !== undefined) onSeek(drag.value);
  };

  // A drag that started over another sound must not seek in this one.
  useLayoutEffect(() => setDrag((current) => current && {}), [soundId]);

  useLayoutEffect(() => {
    setPosition(positionMs);
    // A stopped sound disables the bar, which may never report the release.
    if (status === "detenido") setDrag(undefined);
    if (status !== "reproduciendo") return;

    const startedAt = performance.now();
    let frame: number;
    const draw = (now: number) => {
      const elapsed = Math.max(0, Math.round(now - startedAt));
      const estimate = positionMs + elapsed;
      setPosition(durationMs > 0 ? Math.min(durationMs, estimate) : estimate);
      if (durationMs === 0 || estimate < durationMs) frame = requestAnimationFrame(draw);
    };
    frame = requestAnimationFrame(draw);
    return () => cancelAnimationFrame(frame);
  }, [positionMs, durationMs, status, revision]);

  return (
    <div className="progress-row">
      <span>{formatTime(drag?.value ?? position)}</span>
      <input
        aria-label="Progreso"
        type="range"
        min={0}
        max={Math.max(1, durationMs)}
        value={Math.min(drag?.value ?? position, durationMs)}
        onPointerDown={(event) => {
          if (event.button === 0) setDrag({ value: Number(event.currentTarget.value) });
        }}
        onChange={(event) => {
          const value = Number(event.target.value);
          if (drag === undefined) onSeek(value);
          else if (drag.value !== undefined) setDrag({ value });
        }}
        onPointerUp={() => endDrag(true)}
        onBlur={() => endDrag(true)}
        onPointerCancel={() => endDrag(false)}
        disabled={status === "detenido"}
      />
      <span>{formatTime(durationMs)}</span>
    </div>
  );
}
