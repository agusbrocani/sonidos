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
  onConfigureAudio: () => void;
  onToggle: () => void;
  onStop: () => void;
  onPrevious: () => void;
  onNext: () => void;
  onSeek: (position: number) => void;
  onOutput: (mode: OutputMode, local: number, transmit: number) => void;
}

export function Player({ state, audioStatus, connectingAudio, canPlay, shuffle, settingShuffle, onShuffle, onConfigureAudio, onToggle, onStop, onPrevious, onNext, onSeek, onOutput }: Props) {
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
        </div>
        <div className="progress-row">
          <span>{formatTime(state.positionMs)}</span>
          <input
            aria-label="Progreso"
            type="range"
            min={0}
            max={Math.max(1, state.durationMs)}
            value={Math.min(state.positionMs, state.durationMs)}
            onChange={(event) => onSeek(Number(event.target.value))}
            disabled={!active}
          />
          <span>{formatTime(state.durationMs)}</span>
        </div>
      </div>
      <div className="output-controls">
        <button className="audio-setup-button" type="button" onClick={onConfigureAudio}>
          <span>⚙ Configurar audio</span>
          <span aria-live="polite" className={state.virtualOutputActive ? "route-status ready" : "route-status"}>{connectingAudio ? "Conectando…" : audioStatus}</span>
        </button>
        <label>Destino
          <select disabled={connectingAudio} value={state.outputMode} onChange={(event) => onOutput(event.target.value as OutputMode, state.localVolume, state.transmitVolume)}>
            <option value="soloYo">Solo yo</option>
            <option value="soloOtros">Solo los demás</option>
            <option value="todos">Todos</option>
          </select>
        </label>
        <label title="Volumen de escucha local">Yo
          <input type="range" min="0" max="1" step="0.01" value={state.localVolume} disabled={connectingAudio} onChange={(e) => onOutput(state.outputMode, Number(e.target.value), state.transmitVolume)} />
        </label>
        <label title="Volumen enviado al dispositivo virtual">Chat
          <input type="range" min="0" max="1" step="0.01" value={state.transmitVolume} disabled={connectingAudio || !state.virtualOutputActive} onChange={(e) => onOutput(state.outputMode, state.localVolume, Number(e.target.value))} />
        </label>
      </div>
    </footer>
  );
}
