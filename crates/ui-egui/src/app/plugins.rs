use super::{SoundApp, TrackId, json, mix_window};
use soundcraft_playback::{EditorEdit, EditorStates, PluginInstance};

/// Keep each reported editor instance pending until its state is stored. Read it when its
/// gesture ends or its editor closes, without holding back other instances.
pub(crate) fn editor_changes(
    pending: &mut Vec<PluginInstance>,
    mut edits: Vec<EditorEdit>,
    changed: Vec<(TrackId, usize)>,
    instance_at: impl Fn(TrackId, usize) -> Option<PluginInstance>,
    closed: impl Fn((TrackId, usize)) -> bool,
    capture: impl FnOnce(&[PluginInstance]) -> EditorStates,
) -> (Vec<EditorEdit>, EditorStates) {
    edits.retain(|&(track, slot, _, _)| instance_at(track, slot).is_some());
    let instruments = edits.iter().filter(|e| e.1 == soundcraft_mix::INSTRUMENT_SLOT).map(|e| (e.0, e.1));
    let reported: Vec<_> = instruments.chain(changed).filter_map(|(track, slot)| instance_at(track, slot)).collect();
    for &instance in &reported {
        if !pending.contains(&instance) {
            pending.push(instance);
        }
    }
    let due: Vec<_> = pending
        .iter()
        .copied()
        .filter(|instance| !reported.contains(instance) || closed((instance.track, instance.slot)))
        .collect();
    let states = if due.is_empty() { Vec::new() } else { capture(&due) };
    (edits, states)
}

impl SoundApp {
    /// Reads every live third-party plugin's state and stores it on its insert
    /// (`mix.insert_state`), so saves and bounces include it.
    pub fn capture_plugin_states(&mut self) {
        let Some(p) = &self.player else { return };
        let mut states = p.capture_states();
        states.retain(|&(track, slot, _)| p.plugin_instance(self.engine.session(), track, slot).is_some());
        self.store_plugin_states(states);
    }

    pub(crate) fn store_plugin_states(&mut self, states: soundcraft_playback::PluginStates) {
        for (t, slot, data) in states {
            self.store_plugin_state(t, slot, &data);
        }
    }

    fn store_plugin_state(&mut self, track: TrackId, slot: usize, data: &[u8]) -> bool {
        let slot = if slot == soundcraft_mix::INSTRUMENT_SLOT { json!("instrument") } else { json!(slot) };
        let params = json!({"track": track.0, "slot": slot, "state": soundcraft_model::b64::encode(data)});
        // A state read while a knob is dragged (or a pass recorded) joins that gesture, so it
        // stays one undo step.
        let stored = match self.engine.merge_key().map(str::to_string) {
            Some(key) => self.engine.execute_merged("mix.insert_state", &params, &key),
            None => self.engine.execute("mix.insert_state", &params),
        };
        if let Err(e) = stored {
            log::warn!("storing plugin state: {e}");
            return false;
        }
        true
    }

    /// Capture reported editor changes before deciding whether a deferred Quit can close.
    /// Leave unreadable or unstorable slots pending so they still require a save decision.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn capture_pending_editor_states(&mut self) {
        self.prune_retired_editor_instances();
        if self.editor_states.is_empty() {
            return;
        }
        let states = self.read_pending_editor_states();
        self.store_pending_editor_states(states);
    }

    fn prune_retired_editor_instances(&mut self) {
        let mut pending = std::mem::take(&mut self.editor_states);
        pending.retain(|&instance| self.current_editor_instance(instance.track, instance.slot) == Some(instance));
        self.editor_states = pending;
    }

    fn current_editor_instance(&self, track: TrackId, slot: usize) -> Option<PluginInstance> {
        if let Some(p) = &self.player {
            return p.plugin_instance(self.engine.session(), track, slot);
        }
        #[cfg(test)]
        {
            let target = self.engine.session().track(track)?;
            if slot == soundcraft_mix::INSTRUMENT_SLOT {
                target.instrument.as_ref()?;
            } else {
                target.mixer.inserts.get(slot)?.as_ref()?;
            }
            // Device-free fixtures use a stable instance unless they model host replacement.
            return match &self.editor_instance_fixture {
                Some(instance_at) => instance_at(track, slot),
                None => Some(PluginInstance { track, slot, generation: 0 }),
            };
        }
        #[cfg(not(test))]
        None
    }

    fn store_pending_editor_states(&mut self, states: EditorStates) {
        for (instance, data) in states {
            if self.editor_states.contains(&instance)
                && self.current_editor_instance(instance.track, instance.slot) == Some(instance)
                && self.store_plugin_state(instance.track, instance.slot, &data)
            {
                self.editor_states.retain(|&pending| pending != instance);
            }
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn read_pending_editor_states(&self) -> EditorStates {
        #[cfg(test)]
        if let Some(capture) = &self.pending_editor_capture_fixture {
            return capture(&self.editor_states);
        }
        self.player.as_ref().map_or_else(Vec::new, |p| p.capture_states_of(&self.editor_states))
    }

    /// Opens the insert just picked from its menu: a hosted plugin's own editor, else (a built-in
    /// plugin, no audio engine, or an editor that can't open here) its plugin window.
    pub(super) fn open_inserted(&mut self) {
        let Some((track, slot)) = self.pending_open.take() else { return };
        let Some(plugin) = self.engine.session().track(track).and_then(|t| t.mixer.inserts.get(slot).cloned().flatten()).map(|i| i.plugin) else {
            return;
        };
        if soundcraft_mix::is_third_party(&plugin)
            && let Some(p) = &self.player
            && p.has_editor(track, slot)
        {
            match p.open_editor(track, slot) {
                Ok(()) => return,
                Err(e) => {
                    let name = mix_window::plugin_info(&plugin).map_or(plugin.as_str(), |i| i.name);
                    let reason = crate::localization::error_text(&e.to_string());
                    self.ui.status = format!("{name}: {reason}");
                }
            }
        }
        if !self.ui.plugin_windows.contains(&(track, slot)) {
            self.ui.plugin_windows.push((track, slot));
        }
    }

    /// Parameter edits made in plugin editors go into the session (one undo step per gesture).
    /// Hosted instruments keep their parameters in their own state, which the session takes
    /// instead, as it does for plugins that said their state changed: either way the session is
    /// modified, so it is autosaved and asks to be saved. The state is read once per gesture (see
    /// `editor_changes`).
    pub(super) fn apply_editor_edits(&mut self) {
        if !std::mem::take(&mut self.editor_poll_due) {
            return;
        }
        self.prune_retired_editor_instances();
        #[cfg(test)]
        if let Some(poll) = self.editor_poll_fixture.as_mut() {
            let (edits, states) = poll(&mut self.editor_states);
            self.store_editor_changes(edits, states);
            return;
        }
        let Some(p) = &self.player else {
            return;
        };
        let (edits, states) = editor_changes(
            &mut self.editor_states,
            p.idle(),
            p.changed_states(),
            |track, slot| p.plugin_instance(self.engine.session(), track, slot),
            |(t, slot)| !p.editor_open(t, slot),
            |due| p.capture_states_of(due),
        );
        self.store_editor_changes(edits, states);
    }

    pub(crate) fn store_editor_changes(&mut self, edits: Vec<EditorEdit>, states: EditorStates) {
        for (t, slot, param, value) in edits {
            if slot == soundcraft_mix::INSTRUMENT_SLOT {
                continue;
            }
            let key = format!("param:{}:{slot}:{param}", t.0);
            let _ = self.engine.execute_merged("mix.insert_param", &json!({"track": t.0, "slot": slot, "param": param, "value": value}), &key);
        }
        self.prune_retired_editor_instances();
        self.store_pending_editor_states(states);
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
