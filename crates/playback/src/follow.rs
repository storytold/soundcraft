//! A hosted instance's parameter values as the UI thread knows them. The mix engine sends the
//! session's values to the instance's processor only; this keeps its editor (for VST3, the
//! controller) in step, on Undo and Redo too, and answers what a parameter the session stores no
//! value for holds.

use soundcraft_dsp::{Plugin, PluginEditor};
use std::collections::{BTreeMap, HashMap};

/// One instance's parameters.
#[derive(Default)]
pub(crate) struct SlotParams {
    /// What the instance held when it was created, with its stored state restored.
    created: HashMap<&'static str, f32>,
    /// The session's values last followed.
    stored: BTreeMap<String, f32>,
    /// What the editor holds, as far as the host set it or the editor reported it.
    shown: HashMap<String, f32>,
}

impl SlotParams {
    /// Read a new instance's values, before it goes to the audio thread.
    pub(crate) fn new(plugin: &dyn Plugin) -> SlotParams {
        let created = plugin.info().params.iter().filter_map(|p| Some((p.id, plugin.param(p.id)?))).collect();
        SlotParams { created, ..SlotParams::default() }
    }

    /// What the instance held for `id` when it was created.
    pub(crate) fn created(&self, id: &str) -> Option<f32> {
        self.created.get(id).copied()
    }

    /// The host stored `value` in the session and gave it to the editor.
    pub(crate) fn set_by_host(&mut self, id: &str, value: f32) {
        self.stored.insert(id.to_string(), value);
        self.shown.insert(id.to_string(), value);
    }

    /// The editor reported `value`: it is not sent back when the session stores it.
    pub(crate) fn reported(&mut self, id: &str, value: f32) {
        self.shown.insert(id.to_string(), value);
    }

    /// Give the editor what the session's values changed to since the last call. A parameter
    /// that left them (an Undo of its first move) goes back to what the instance held, as the
    /// mix engine does for the processor. Edits the session has not stored yet stay.
    pub(crate) fn follow(&mut self, params: &BTreeMap<String, f32>, editor: &mut dyn PluginEditor) {
        for (id, &value) in params {
            if self.stored.get(id).is_some_and(|old| old.to_bits() == value.to_bits()) {
                continue;
            }
            if self.shown.get(id).is_none_or(|old| old.to_bits() != value.to_bits()) {
                editor.set_param(id, value);
                self.shown.insert(id.clone(), value);
            }
            self.stored.insert(id.clone(), value);
        }
        let (created, shown) = (&self.created, &mut self.shown);
        self.stored.retain(|id, _| {
            let kept = params.contains_key(id);
            if !kept {
                shown.remove(id);
                if let Some(&value) = created.get(id.as_str()) {
                    editor.set_param(id, value);
                    shown.insert(id.clone(), value);
                }
            }
            kept
        });
    }
}
