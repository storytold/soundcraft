use super::{SoundApp, TrackId, json, mix_window};

/// The plugins whose state the session takes this frame, out of those changed in their editors
/// (`pending`, kept across frames). A plugin editor doesn't say when a gesture ends: a plugin's
/// gesture lasts while its editor reports a change every frame, and its state is read on the first
/// frame its editor reports none, or as soon as the editor is closed. A drag reads and stores the
/// state once, not every frame, and a plugin that keeps changing doesn't hold back the others.
pub(crate) fn editor_states_due(
    pending: &mut Vec<(TrackId, usize)>,
    edits: &[soundcraft_playback::EditorEdit],
    changed: Vec<(TrackId, usize)>,
    closed: impl Fn((TrackId, usize)) -> bool,
) -> Vec<(TrackId, usize)> {
    let instruments = edits.iter().filter(|e| e.1 == soundcraft_mix::INSTRUMENT_SLOT).map(|e| (e.0, e.1));
    let reported: Vec<(TrackId, usize)> = instruments.chain(changed).collect();
    for k in &reported {
        if !pending.contains(k) {
            pending.push(*k);
        }
    }
    let (due, rest) = std::mem::take(pending).into_iter().partition(|&k| !reported.contains(&k) || closed(k));
    *pending = rest;
    due
}

/// Collect one admitted editor poll. Both native hosting and the lifecycle test fixture use
/// this same gesture scheduler/state-capture route.
pub(crate) fn editor_changes(
    pending: &mut Vec<(TrackId, usize)>,
    edits: Vec<soundcraft_playback::EditorEdit>,
    changed: Vec<(TrackId, usize)>,
    closed: impl Fn((TrackId, usize)) -> bool,
    capture: impl FnOnce(&[(TrackId, usize)]) -> soundcraft_playback::PluginStates,
) -> (Vec<soundcraft_playback::EditorEdit>, soundcraft_playback::PluginStates) {
    let due = editor_states_due(pending, &edits, changed, closed);
    let states = if due.is_empty() { Vec::new() } else { capture(&due) };
    (edits, states)
}

impl SoundApp {
    /// Reads every live third-party plugin's state and stores it on its insert
    /// (`mix.insert_state`), so saves and bounces include it.
    pub fn capture_plugin_states(&mut self) {
        let Some(p) = &self.player else { return };
        let states = p.capture_states();
        self.store_plugin_states(states);
    }

    pub(crate) fn store_plugin_states(&mut self, states: soundcraft_playback::PluginStates) {
        for (t, slot, data) in states {
            let slot = if slot == soundcraft_mix::INSTRUMENT_SLOT { json!("instrument") } else { json!(slot) };
            let params = json!({"track": t.0, "slot": slot, "state": soundcraft_model::b64::encode(&data)});
            // A state read while a knob is dragged (or a pass recorded) joins that gesture, so it
            // stays one undo step.
            let stored = match self.engine.merge_key().map(str::to_string) {
                Some(key) => self.engine.execute_merged("mix.insert_state", &params, &key),
                None => self.engine.execute("mix.insert_state", &params),
            };
            if let Err(e) = stored {
                log::warn!("storing plugin state: {e}");
            }
        }
    }

    /// Opens the insert just picked from its menu in the reusable plugin window, and a hosted
    /// plugin's own editor with it. The editor belongs to that window (#2242): it closes when the
    /// window moves on to another insert or closes.
    pub(super) fn open_inserted(&mut self) {
        let Some((track, slot)) = self.pending_open.take() else { return };
        let Some(plugin) = self.engine.session().track(track).and_then(|t| t.mixer.inserts.get(slot).as_ref()?.as_ref().map(|i| i.plugin.clone()))
        else {
            return;
        };
        self.show_plugin_window((track, slot), false);
        if soundcraft_mix::is_third_party(&plugin)
            && let Some(p) = &self.player
            && p.has_editor(track, slot)
            && let Err(e) = p.open_editor(track, slot)
        {
            let name = mix_window::plugin_info(&plugin).map_or(plugin.as_str(), |i| i.name);
            let reason = crate::localization::error_text(&e.to_string());
            self.ui.status = format!("{name}: {reason}");
        }
    }

    /// Parameter edits made in plugin editors go into the session (one undo step per gesture).
    /// Hosted instruments keep their parameters in their own state, which the session takes
    /// instead, as it does for plugins that said their state changed: either way the session is
    /// modified, so it is autosaved and asks to be saved. The state is read once per gesture (see
    /// `editor_states_due`).
    pub(super) fn apply_editor_edits(&mut self) {
        if !std::mem::take(&mut self.editor_poll_due) {
            return;
        }
        #[cfg(test)]
        if let Some(poll) = self.editor_poll_fixture.as_mut() {
            let (edits, states) = poll(&mut self.editor_states);
            self.store_editor_changes(edits, states);
            return;
        }
        let Some(p) = &self.player else {
            self.editor_states.clear();
            return;
        };
        let (edits, states) = editor_changes(
            &mut self.editor_states,
            p.idle(),
            p.changed_states(),
            |(t, slot)| !p.editor_open(t, slot),
            |due| p.capture_states_of(due),
        );
        self.store_editor_changes(edits, states);
    }

    pub(crate) fn store_editor_changes(&mut self, edits: Vec<soundcraft_playback::EditorEdit>, states: soundcraft_playback::PluginStates) {
        let now = self.clock_now();
        let session = self.engine.session();
        self.linked_echoes.prune(now, |(t, slot, param)| insert_value(session, *t, *slot, param));
        for (t, slot, param, value) in edits {
            if slot == soundcraft_mix::INSTRUMENT_SLOT {
                continue;
            }
            // A member's editor reporting a value a linked edit just gave it is that link's echo.
            let echo_key = (t, slot, param);
            if self.linked_echoes.is_echo(&echo_key, value) {
                // A report the guard takes for an echo but that the session no longer holds is a
                // late echo, or an edit back to a value just linked, which no report can tell
                // apart. Show the editor the held value again, so the plugin never keeps one the
                // session dropped. An editor that can't be shown a value (CLAP) keeps what it
                // reported, so take that as the edit: plugin and session must agree.
                let (_, _, param) = &echo_key;
                match insert_value(self.engine.session(), t, slot, param).filter(|h| !same_value(*h, value)) {
                    None => continue,
                    Some(held) if self.correct_editor(t, slot, param, held) => continue,
                    Some(_) => {}
                }
            }
            let (_, _, param) = echo_key;
            // A report of exactly the value the session holds changes nothing; linking it would
            // only bounce it between members' editors.
            if insert_value(self.engine.session(), t, slot, &param) == Some(value) {
                continue;
            }
            let key = format!("param:{}:{slot}:{param}", t.0);
            let Ok(r) = self.engine.execute_merged("mix.insert_param", &json!({"track": t.0, "slot": slot, "param": param, "value": value}), &key)
            else {
                continue;
            };
            let linked = r["linked"].as_array().map(Vec::as_slice).unwrap_or_default();
            if let Some(v) = r["value"].as_f64() {
                for id in linked.iter().filter_map(serde_json::Value::as_u64) {
                    self.linked_echoes.record((TrackId(id), slot, param.clone()), v as f32, now);
                    // A sibling's open editor shows the linked value too: setting the plugin's
                    // value doesn't reach a VST3 editor's controls by itself. Its report of the
                    // value is then the echo just recorded.
                    self.correct_editor(TrackId(id), slot, &param, v as f32);
                }
            }
        }
        self.store_plugin_states(states);
    }
}

impl SoundApp {
    /// Shows `held` in the editor of insert `slot` on `t`. False when that editor can't show it.
    fn correct_editor(&mut self, t: TrackId, slot: usize, param: &str, held: f32) -> bool {
        #[cfg(test)]
        if let Some(log) = self.editor_corrections.as_mut() {
            log.push((t, slot, param.to_string(), held));
            return true;
        }
        self.player.as_ref().is_some_and(|p| p.editor_set_param(t, slot, param, held))
    }
}

/// Whether a plugin's report of `b` is the value `a`, give or take its own rounding.
fn same_value(a: f32, b: f32) -> bool {
    (a - b).abs() <= 1e-4 * (1.0 + a.abs())
}

/// The value of `param` in insert `slot` of track `t`, as the session holds it.
fn insert_value(s: &soundcraft_model::Session, t: TrackId, slot: usize, param: &str) -> Option<f32> {
    s.track(t)?.mixer.inserts.get(slot)?.as_ref()?.params.get(param).copied()
}

type EchoKey = (TrackId, usize, String);

/// How long a linked value waits for its echo from a member's plugin editor.
const ECHO_TTL: std::time::Duration = std::time::Duration::from_millis(1500);
/// Linked values kept per parameter, oldest dropped first.
const ECHOES_PER_KEY: usize = 8;
/// Parameters with pending echoes; past this, expired echoes go first, then the parameter whose newest echo is oldest.
const ECHO_KEYS: usize = 256;

/// Values linked plugin-control edits just gave other group members, oldest first, per (track,
/// slot, parameter). A member's editor reports such a value back once the plugin takes it, maybe
/// late, maybe more than once, maybe rounded: that report is the link's echo, not the user's edit,
/// and must neither link again nor undo a newer link. Echoes are kept only briefly, and only while
/// the session still holds the last value linked to that parameter: once undo, a command or any
/// other edit changes it, a report of an old value is the user's again.
#[derive(Default)]
pub(crate) struct LinkEchoes(std::collections::HashMap<EchoKey, std::collections::VecDeque<(f32, web_time::Instant)>>);

impl LinkEchoes {
    pub(crate) fn record(&mut self, key: EchoKey, value: f32, now: web_time::Instant) {
        if self.0.len() >= ECHO_KEYS && !self.0.contains_key(&key) {
            // Expired echoes go first; if the map is still full, the parameter whose newest echo is oldest.
            self.0.retain(|_, q| q.back().is_some_and(|(_, at)| now.saturating_duration_since(*at) < ECHO_TTL));
            if self.0.len() >= ECHO_KEYS {
                let oldest = self.0.iter().filter_map(|(k, q)| q.back().map(|(_, at)| (*at, k.clone()))).min_by_key(|(at, _)| *at).map(|(_, k)| k);
                if let Some(oldest) = oldest {
                    self.0.remove(&oldest);
                }
            }
        }
        let q = self.0.entry(key).or_default();
        if q.len() >= ECHOES_PER_KEY {
            q.pop_front();
        }
        q.push_back((value, now));
    }

    /// Drops expired echoes, and every echo of a parameter whose value `held` is no longer the last
    /// one linked to it.
    fn prune(&mut self, now: web_time::Instant, held: impl Fn(&EchoKey) -> Option<f32>) {
        self.0.retain(|key, q| {
            q.retain(|(_, at)| now.saturating_duration_since(*at) < ECHO_TTL);
            q.back().is_some_and(|(v, _)| held(key) == Some(*v))
        });
    }

    /// Whether `value` is the echo of a pending link to `key`. Matching drops nothing: a plugin
    /// may report a value again, and may report an older link's value after a newer one's, so
    /// each pending value stays until it expires or the session moves off the last one linked.
    pub(crate) fn is_echo(&self, key: &EchoKey, value: f32) -> bool {
        self.0.get(key).is_some_and(|q| q.iter().any(|(v, _)| same_value(*v, value)))
    }
}

/// The status line naming the plugin in `slot` (an insert index or
/// [`soundcraft_mix::INSTRUMENT_SLOT`]), which the engine took out of the signal path.
pub(crate) fn failed_plugin_status(s: &soundcraft_model::Session, track: TrackId, slot: usize) -> Option<String> {
    let t = s.track(track)?;
    let ins = if slot == soundcraft_mix::INSTRUMENT_SLOT { t.instrument.as_ref() } else { t.mixer.inserts.get(slot)?.as_ref() }?;
    let name = crate::mix_window::plugin_info(&ins.plugin).map_or(ins.plugin.as_str(), |p| p.name);
    Some(crate::localized_format!(
        "{name} on {track} put out invalid audio, so it is bypassed until playback stops or starts again.",
        name = name,
        track = t.name
    ))
}
