use crate::{AppState, audio::TrackCompletion, models::PlaybackState};
use anyhow::{Context, Result};
use std::{collections::HashSet, thread, time::Duration};
use tauri::{AppHandle, Emitter, Manager};
use uuid::Uuid;

#[derive(Default)]
pub struct PlaybackQueue {
    visible: Option<Vec<String>>,
    shuffled: Option<ShuffledPlaylist>,
    pub repeat_current: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum AfterTrack {
    Stop,
    Advance,
    Repeat,
}

impl PlaybackQueue {
    pub fn shuffle_enabled(&self) -> bool {
        self.shuffled.is_some()
    }

    fn after_completion(&self, completion: TrackCompletion, continuous: bool) -> AfterTrack {
        match completion {
            TrackCompletion::Finished if self.repeat_current => AfterTrack::Repeat,
            TrackCompletion::Finished if continuous => AfterTrack::Advance,
            _ => AfterTrack::Stop,
        }
    }

    pub fn replace(&mut self, mut visible: Vec<String>, current: Option<&str>) {
        let mut ids = HashSet::new();
        visible.retain(|id| ids.insert(id.clone()));
        if self.shuffled.is_some()
            && self.visible.as_ref().is_none_or(|previous| {
                previous.len() != ids.len() || previous.iter().any(|id| !ids.contains(id))
            })
        {
            self.shuffled = Some(ShuffledPlaylist::new(&visible, current));
        }
        self.visible = Some(visible);
    }

    pub fn set_shuffle(&mut self, enabled: bool, current: Option<&str>) {
        if enabled {
            let visible = self.visible.as_deref().unwrap_or_default();
            self.shuffled
                .get_or_insert_with(|| ShuffledPlaylist::new(visible, current));
        } else {
            self.shuffled = None;
        }
    }

    pub fn record_selection(&mut self, id: &str) {
        if let Some(shuffled) = &mut self.shuffled {
            let visible = self.visible.as_deref().unwrap_or_default();
            if visible.iter().any(|sound| sound == id) {
                shuffled.record_selection(visible, id);
            }
        }
    }

    pub fn skip(
        &mut self,
        app: &AppHandle,
        state: &AppState,
        previous: bool,
    ) -> Result<Option<PlaybackState>> {
        let mut fallback = Vec::new();
        if self.visible.is_none() {
            fallback = state
                .library
                .snapshot()
                .sounds
                .into_iter()
                .map(|sound| sound.id)
                .collect();
        }
        let current = state.audio.current_sound_id();
        self.step(&fallback, current.as_deref(), previous, |id| {
            play(app, state, id)
        })
    }

    fn step<T>(
        &mut self,
        fallback: &[String],
        current: Option<&str>,
        previous: bool,
        mut play: impl FnMut(&str) -> Result<T>,
    ) -> Result<Option<T>> {
        let order = self.visible.as_deref().unwrap_or(fallback);
        if let Some(shuffled) = &mut self.shuffled {
            return shuffled.step(order, previous, play);
        }
        let mut first_error = None;
        for id in circular_order(order, current, previous) {
            if let Some(playback) = try_play(&mut play, id, &mut first_error) {
                return Ok(Some(playback));
            }
        }
        first_error.map_or(Ok(None), Err)
    }
}

struct ShuffledPlaylist {
    pending: Vec<String>,
    round: Vec<String>,
    history: Vec<String>,
    next_in_history: usize,
}

impl ShuffledPlaylist {
    fn new(visible: &[String], current: Option<&str>) -> Self {
        let mut playlist = Self {
            pending: Vec::new(),
            round: Vec::new(),
            history: Vec::new(),
            next_in_history: 0,
        };
        playlist.refill(visible, current);
        if let Some(id) = current.filter(|id| visible.iter().any(|sound| sound == id)) {
            playlist.record_selection(visible, id);
        }
        playlist
    }

    fn refill(&mut self, visible: &[String], current: Option<&str>) {
        let ordered_next = circular_order(visible, current, false).next();
        let current_in_view = visible.iter().any(|id| Some(id.as_str()) == current);
        // Leave the table's successor out of the first draw when there is
        // another choice, so switching modes changes what plays next.
        let can_avoid_ordered_next = visible.len() > if current_in_view { 2 } else { 1 };
        self.pending = visible.to_vec();
        self.pending.sort_by_cached_key(|_| Uuid::new_v4());
        if let Some(index) = self.pending.iter().position(|id| {
            Some(id.as_str()) != current
                && (!can_avoid_ordered_next || Some(id.as_str()) != ordered_next)
        }) {
            self.pending.swap(0, index);
        }
        // Keep the first track different from the one just heard, even when
        // changing a draw that happens to match the round just completed.
        if self.pending.len() > 2 && self.pending == self.round {
            self.pending.swap(1, 2);
        }
        self.round.clear();
    }

    fn current(&self) -> Option<&str> {
        self.history[..self.next_in_history]
            .last()
            .map(String::as_str)
    }

    fn record_selection(&mut self, visible: &[String], id: &str) {
        if self.current() == Some(id) {
            return;
        }
        if self.pending.is_empty() {
            let current = self.current().map(str::to_owned);
            self.refill(visible, current.as_deref());
        }
        self.remember(visible.len(), id);
    }

    fn remember(&mut self, track_count: usize, id: &str) {
        if let Some(index) = self.pending.iter().position(|sound| sound == id) {
            self.round.push(self.pending.remove(index));
        }
        self.history.truncate(self.next_in_history);
        self.history.push(id.to_owned());
        let excess = self.history.len().saturating_sub(2 * track_count.max(1));
        self.history.drain(..excess);
        self.next_in_history = self.history.len();
    }

    fn step<T>(
        &mut self,
        visible: &[String],
        previous: bool,
        mut play: impl FnMut(&str) -> Result<T>,
    ) -> Result<Option<T>> {
        let mut first_error = None;
        let mut attempted = HashSet::new();
        let history_len = if previous {
            self.next_in_history.saturating_sub(1)
        } else {
            self.history.len() - self.next_in_history
        };
        for offset in 0..history_len {
            let index = if previous {
                history_len - 1 - offset
            } else {
                self.next_in_history + offset
            };
            let id = &self.history[index];
            if attempted.insert(id.clone())
                && let Some(playback) = try_play(&mut play, id, &mut first_error)
            {
                self.next_in_history = index + 1;
                return Ok(Some(playback));
            }
        }

        // Try the rest of this round, then start another if none of its
        // remaining files can still be played.
        for _ in 0..2 {
            if self.pending.is_empty() {
                let current = self.current().map(str::to_owned);
                self.refill(visible, current.as_deref());
            }
            if previous
                && self.pending.len() > 1
                && self.pending.last().map(String::as_str) == self.current()
            {
                let last = self.pending.len() - 1;
                self.pending.swap(0, last);
            }
            while !self.pending.is_empty() {
                let index = if previous { self.pending.len() - 1 } else { 0 };
                let id = self.pending[index].clone();
                if attempted.insert(id.clone())
                    && let Some(playback) = try_play(&mut play, &id, &mut first_error)
                {
                    self.remember(visible.len(), &id);
                    return Ok(Some(playback));
                }
                self.pending.remove(index);
            }
        }
        first_error.map_or(Ok(None), Err)
    }
}

fn try_play<T>(
    play: &mut impl FnMut(&str) -> Result<T>,
    id: &str,
    first_error: &mut Option<anyhow::Error>,
) -> Option<T> {
    match play(id) {
        Ok(playback) => Some(playback),
        Err(error) => {
            first_error.get_or_insert(error);
            None
        }
    }
}

fn circular_order<'a>(
    order: &'a [String],
    current: Option<&str>,
    previous: bool,
) -> impl Iterator<Item = &'a str> {
    let len = order.len();
    let index = order.iter().position(|id| Some(id.as_str()) == current);
    let first = match (index, previous) {
        (Some(index), true) => (index + len - 1) % len,
        (Some(index), false) => (index + 1) % len,
        (None, true) => len.saturating_sub(1),
        (None, false) => 0,
    };
    (0..len).map(move |step| {
        let index = if previous {
            (first + len - step) % len
        } else {
            (first + step) % len
        };
        order[index].as_str()
    })
}

pub fn play(app: &AppHandle, state: &AppState, id: &str) -> Result<PlaybackState> {
    let mut store = state.settings.lock();
    let sound = state
        .library
        .sound(id)
        .context("El sonido ya no existe en la biblioteca")?;
    let path = state.library.sound_path(id)?;
    let settings = &store.data.settings.audio;
    let gain = if store.data.settings.normalize_audio {
        crate::loudness::gain(
            store
                .data
                .sounds
                .iter()
                .find(|record| record.id == id)
                .and_then(|record| record.loudness),
        )
    } else {
        1.0
    };
    let playback = state.audio.play(
        crate::audio::CurrentTrack {
            id: sound.id,
            title: sound.name,
            path,
            duration_ms: sound.duration_ms,
            trim: sound.trim,
            gain,
        },
        settings,
        0,
    )?;
    let result = state.library.record_play(&mut store, id);
    drop(store);
    if let Err(error) = result {
        crate::emit_error(app, format!("{error:#}"));
    }
    Ok(playback)
}

pub fn skip(app: &AppHandle, state: &AppState, previous: bool) -> Result<PlaybackState> {
    let mut queue = state.playback_queue.lock();
    if let Some(playback) = queue.skip(app, state, previous)? {
        app.emit("playback-changed", &playback)?;
        Ok(playback)
    } else {
        Ok(state.audio.state())
    }
}

pub fn toggle_shuffle(
    app: &AppHandle,
    state: &AppState,
    sound_ids: Option<Vec<String>>,
) -> Result<()> {
    let mut queue = state.playback_queue.lock();
    let current = state.audio.current_sound_id();
    if let Some(sound_ids) = sound_ids {
        queue.replace(sound_ids, current.as_deref());
    }
    let enabled = !queue.shuffle_enabled();
    queue.set_shuffle(enabled, current.as_deref());
    app.emit("shuffle-changed", enabled)?;
    Ok(())
}

pub fn monitor(app: AppHandle) -> Result<()> {
    thread::Builder::new()
        .name("sonidos-playback".into())
        .spawn(move || {
            let mut recover_chat_default = false;
            loop {
                thread::sleep(Duration::from_millis(70));
                let state = app.state::<AppState>();
                if let Some(store) = state.settings.try_lock()
                    && let Err(error) = store.flush_plays(false)
                {
                    crate::emit_error(
                        &app,
                        format!("No se pudo guardar el conteo de reproducciones: {error:#}"),
                    );
                }
                let Some(mut queue) = state.playback_queue.try_lock() else {
                    continue;
                };
                if let Some(restored) = state.audio.on_chat_stream_failure(|| {
                    crate::chat_route::restore_after_chat_failure(&app, &state)
                }) {
                    recover_chat_default |= restored;
                } else if recover_chat_default && state.audio.has_virtual_output() {
                    crate::chat_route::recover_chat_default(&app, &state);
                    recover_chat_default = false;
                }
                let Some(completion) = state.audio.completion() else {
                    if state.audio.has_stream_error() {
                        let _ = app.emit("playback-changed", state.audio.state());
                    }
                    continue;
                };
                let continuous = state.settings.lock().data.settings.continuous_playback;
                let next = match queue.after_completion(completion, continuous) {
                    AfterTrack::Repeat => state
                        .audio
                        .current_sound_id()
                        .map(|id| play(&app, &state, &id))
                        .transpose(),
                    AfterTrack::Advance => queue.skip(&app, &state, false),
                    AfterTrack::Stop => Ok(None),
                };
                let playback = match next {
                    Ok(Some(playback)) => playback,
                    Ok(None) => state.audio.stop(),
                    Err(error) => {
                        crate::emit_error(&app, error);
                        state.audio.stop()
                    }
                };
                let _ = app.emit("playback-changed", playback);
            }
        })
        .context("No se pudo iniciar la reproducción continua")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeat_takes_priority_on_natural_completion_and_preserves_shuffle() {
        let mut queue = PlaybackQueue::default();
        queue.replace(ids(&["a", "b", "c"]), Some("a"));
        queue.set_shuffle(true, Some("a"));
        queue.repeat_current = true;

        for continuous in [true, false] {
            assert_eq!(
                queue.after_completion(TrackCompletion::Finished, continuous),
                AfterTrack::Repeat
            );
            assert_eq!(
                queue.after_completion(TrackCompletion::Failed, continuous),
                AfterTrack::Stop
            );
        }
        assert_eq!(skip(&mut queue, Some("a"), false), "c");

        queue.repeat_current = false;
        assert_eq!(
            queue.after_completion(TrackCompletion::Finished, false),
            AfterTrack::Stop
        );
        assert_eq!(
            queue.after_completion(TrackCompletion::Finished, true),
            AfterTrack::Advance
        );
        assert_eq!(skip(&mut queue, Some("c"), false), "b");
    }

    #[test]
    fn play_order_wraps_in_both_directions() {
        let order = ["a", "b", "c"].map(String::from);
        assert_eq!(
            circular_order(&order, Some("c"), false).collect::<Vec<_>>(),
            ["a", "b", "c"]
        );
        assert_eq!(
            circular_order(&order, Some("a"), true).collect::<Vec<_>>(),
            ["c", "b", "a"]
        );
        assert_eq!(
            circular_order(&order, Some("hidden"), false).next(),
            Some("a")
        );
        assert_eq!(
            circular_order(&order[..1], Some("a"), false).next(),
            Some("a")
        );
        assert_eq!(circular_order(&[], None, false).next(), None);
    }

    #[test]
    fn enabling_shuffle_mid_track_takes_a_different_path_from_table_order() {
        let mut queue = PlaybackQueue::default();
        queue.replace(ids(&["a", "b", "c"]), Some("a"));
        queue.set_shuffle(true, Some("a"));
        assert_eq!(skip(&mut queue, Some("a"), false), "c");
        assert_eq!(skip(&mut queue, Some("c"), false), "b");
        assert_eq!(skip(&mut queue, Some("b"), false), "a");
    }

    #[test]
    fn shuffle_keeps_playing_with_a_fresh_order_each_round() {
        let visible = ids(&["a", "b", "c", "d", "e"]);
        let mut queue = PlaybackQueue::default();
        queue.replace(visible.clone(), None);
        queue.set_shuffle(true, None);

        let mut previous = Vec::new();
        for _ in 0..16 {
            let round: Vec<_> = (0..visible.len())
                .map(|_| skip(&mut queue, None, false))
                .collect();
            let mut sorted = round.clone();
            sorted.sort();
            assert_eq!(sorted, visible);
            let table_order: Vec<_> =
                circular_order(&visible, previous.last().map(String::as_str), false).collect();
            assert_ne!(round, table_order);
            assert_ne!(round, previous);
            assert_ne!(round.first(), previous.last());
            previous = round;
        }
    }

    #[test]
    fn previous_uses_the_actual_history_across_a_round_boundary() {
        let mut queue = PlaybackQueue::default();
        queue.replace(ids(&["a", "b", "c"]), Some("a"));
        queue.set_shuffle(true, Some("a"));
        let second = skip(&mut queue, None, false);
        let third = skip(&mut queue, None, false);
        let fourth = skip(&mut queue, None, false);
        assert_eq!(skip(&mut queue, None, true), third);
        assert_eq!(skip(&mut queue, None, true), second);
        assert_eq!(skip(&mut queue, None, false), third);
        assert_eq!(skip(&mut queue, None, false), fourth);
    }

    #[test]
    fn sorting_keeps_the_shuffle_round_and_disabling_uses_the_visible_order() {
        let mut queue = PlaybackQueue::default();
        queue.replace(ids(&["a", "b", "c"]), Some("a"));
        queue.set_shuffle(true, Some("a"));
        let pending = queue.shuffled.as_ref().unwrap().pending.clone();
        queue.replace(ids(&["c", "b", "a"]), Some("a"));
        assert_eq!(queue.shuffled.as_ref().unwrap().pending, pending);
        queue.set_shuffle(false, Some("a"));
        assert_eq!(skip(&mut queue, Some("a"), false), "c");
        assert_eq!(skip(&mut queue, Some("c"), false), "b");
    }

    #[test]
    fn shuffle_counts_manual_selection_and_uses_only_the_visible_sounds() {
        let mut queue = PlaybackQueue::default();
        queue.replace(ids(&["a", "b", "c"]), None);
        queue.set_shuffle(true, None);
        queue.record_selection("c");
        queue.record_selection("outside");
        let played = [
            skip(&mut queue, Some("c"), false),
            skip(&mut queue, None, false),
        ];
        assert!(played[0] != played[1] && played.iter().all(|id| id != "c"));

        queue.replace(ids(&["c", "d"]), Some("c"));
        assert_eq!(skip(&mut queue, Some("c"), false), "d");
        assert_eq!(skip(&mut queue, Some("d"), false), "c");
        queue.replace(ids(&["c"]), Some("c"));
        assert_eq!(skip(&mut queue, Some("c"), false), "c");
    }

    #[test]
    fn shuffle_skips_a_missing_sound_and_continues_rounds() {
        let mut queue = PlaybackQueue::default();
        queue.replace(ids(&["a", "b"]), Some("a"));
        queue.set_shuffle(true, Some("a"));
        let mut tried = Vec::new();
        let next = queue
            .step(&[], Some("a"), false, |id| {
                tried.push(id.to_owned());
                if id == "b" {
                    anyhow::bail!("missing sound");
                }
                Ok(id.to_owned())
            })
            .unwrap();
        assert_eq!(next.as_deref(), Some("a"));
        assert_eq!(tried, ["b", "a"]);
    }

    fn ids(values: &[&str]) -> Vec<String> {
        values.iter().map(|id| (*id).to_owned()).collect()
    }

    fn skip(queue: &mut PlaybackQueue, current: Option<&str>, previous: bool) -> String {
        queue
            .step(&[], current, previous, |id| Ok(id.to_owned()))
            .unwrap()
            .unwrap()
    }
}
