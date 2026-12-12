use super::{SoundApp, TrackId, json, mix_window};

/// The transport command for a Space press made in a plugin's editor window: the same ones Space
/// runs in the main window (see `shortcuts`).
pub(crate) fn editor_key_command(key: soundcraft_vst3_host::EditorTransportKey) -> &'static str {
    if key.command {
        "transport.record"
    } else if key.shift {
        "transport.half_speed"
    } else {
        "transport.toggle"
    }
}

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
    /// Reads the live plugins' settings into the session. `false` when one could not be stored
    /// (the engine refused it): what the session holds for that plugin is then older than the
    /// plugin's own settings.
    pub fn capture_plugin_states(&mut self) -> bool {
        let Some(p) = &self.player else { return true };
        let states = p.capture_states();
        self.store_plugin_states(states)
    }

    pub(crate) fn store_plugin_states(&mut self, states: soundcraft_playback::PluginStates) -> bool {
        let mut all = true;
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
                all = false;
            }
        }
        all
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

    /// Space typed in a plugin's editor window, which has the keyboard to itself, plays or stops
    /// just as it does in this window.
    pub(super) fn apply_editor_keys(&mut self) {
        if let Some(key) = soundcraft_vst3_host::take_editor_transport_key() {
            let _ = self.run(editor_key_command(key), json!({}));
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
        for (t, slot, param, value) in edits {
            if slot == soundcraft_mix::INSTRUMENT_SLOT {
                continue;
            }
            let key = format!("param:{}:{slot}:{param}", t.0);
            let _ = self.engine.execute_merged("mix.insert_param", &json!({"track": t.0, "slot": slot, "param": param, "value": value}), &key);
        }
        let _ = self.store_plugin_states(states);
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

#[cfg(test)]
mod editor_key_tests {
    use super::editor_key_command;
    use crate::{Services, SoundApp};
    use soundcraft_vst3_host::EditorTransportKey;

    /// Space, Shift+Space and Ctrl+Space in an editor window each run their own transport command,
    /// and every one of them is a command the app knows.
    #[test]
    fn each_editor_space_press_runs_its_own_registered_transport_command() {
        let keys = [(false, false), (true, false), (false, true)].map(|(shift, command)| editor_key_command(EditorTransportKey { shift, command }));
        assert!(keys[0] != keys[1] && keys[1] != keys[2] && keys[0] != keys[2], "{keys:?}");
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
        for id in keys {
            let result = app.run(id, serde_json::json!({}));
            assert!(result.as_ref().is_ok_and(|_| true) || !format!("{result:?}").to_lowercase().contains("unknown"), "{id}: {result:?}");
        }
    }
}
