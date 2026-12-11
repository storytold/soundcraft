//! Plugin parameter values held only while a control is down (a band soloed while Alt is held on
//! its node). They reach playback like any value but stay out of Undo, Redo, the saved document
//! and the gesture being merged: every snapshot that enters history is cleaned of them, Undo and
//! Redo hold them again over what they restore, and a command that sets one of them itself takes
//! it over.

use crate::Engine;
use soundcraft_model::{Session, TrackId};
use std::sync::Arc;

/// One held value and the value it covers (`None`: the parameter was not stored).
#[derive(Clone, Debug)]
pub(crate) struct HeldParam {
    track: TrackId,
    slot: usize,
    key: String,
    real: Option<f32>,
    held: f32,
}

fn stored(doc: &Session, track: TrackId, slot: usize, key: &str) -> Option<f32> {
    doc.track(track)?.mixer.inserts.get(slot)?.as_ref()?.params.get(key).copied()
}

fn store(doc: &mut Session, track: TrackId, slot: usize, key: &str, value: Option<f32>) {
    if let Some(ins) = doc.track_mut(track).and_then(|t| t.mixer.inserts.get_mut(slot)).and_then(Option::as_mut) {
        match value {
            Some(v) => {
                ins.params.insert(key.to_string(), v);
            }
            None => {
                ins.params.remove(key);
            }
        }
    }
}

impl Engine {
    /// Hold `values` on the insert in `slot` of `track` until [`Engine::release_held`].
    pub(crate) fn hold_params(&mut self, track: TrackId, slot: usize, values: Vec<(String, f32)>) {
        for (key, v) in values {
            let real = match self.held.iter().position(|h| h.track == track && h.slot == slot && h.key == key) {
                Some(i) => self.held.remove(i).real,
                None => stored(&self.doc, track, slot, &key),
            };
            if stored(&self.doc, track, slot, &key) != Some(v) {
                store(self.runtime_session_mut(), track, slot, &key, Some(v));
            }
            self.held.push(HeldParam { track, slot, key, real, held: v });
        }
    }

    /// Put back what every held value covers; returns how many were held.
    pub(crate) fn release_held(&mut self) -> usize {
        let held = std::mem::take(&mut self.held);
        for h in &held {
            if stored(&self.doc, h.track, h.slot, &h.key) == Some(h.held) {
                store(self.runtime_session_mut(), h.track, h.slot, &h.key, h.real);
            }
        }
        held.len()
    }

    /// `doc` as it would be with nothing held: what history and the saved comparison see.
    pub(crate) fn without_held(&self, doc: Arc<Session>) -> Arc<Session> {
        let covers = |s: &Session, h: &HeldParam| stored(s, h.track, h.slot, &h.key) == Some(h.held);
        if !self.held.iter().any(|h| covers(&doc, h)) {
            return doc;
        }
        let mut doc = doc;
        let s = Arc::make_mut(&mut doc);
        for h in &self.held {
            if covers(s, h) {
                store(s, h.track, h.slot, &h.key, h.real);
            }
        }
        doc
    }

    /// After Undo or Redo replaced the document: what it restored becomes the covered value and
    /// the held value goes back over it.
    pub(crate) fn hold_again(&mut self) {
        let mut held = std::mem::take(&mut self.held);
        for h in &mut held {
            h.real = stored(&self.doc, h.track, h.slot, &h.key);
            if h.real != Some(h.held) {
                store(self.runtime_session_mut(), h.track, h.slot, &h.key, Some(h.held));
            }
        }
        self.held = held;
    }

    /// After a command changed the document: a held value it overwrote is its own now.
    pub(crate) fn drop_overwritten_held(&mut self) {
        let doc = Arc::clone(&self.doc);
        self.held.retain(|h| stored(&doc, h.track, h.slot, &h.key) == Some(h.held));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// An engine with CleanQ in slot 0 of an audio track, and the track.
    fn engine() -> (Engine, TrackId) {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Mono, None);
        e.execute("mix.insert", &json!({"track": t.0, "slot": 0, "plugin": "cleanq"})).unwrap();
        (e, t)
    }

    fn solo(e: &Engine, t: TrackId) -> f32 {
        stored(e.session(), t, 0, "solo").unwrap_or(0.0)
    }

    fn hold(e: &mut Engine, t: TrackId, band: f32) {
        e.execute("mix.insert_hold", &json!({"track": t.0, "slot": 0, "params": {"solo": band}})).unwrap();
    }

    fn release(e: &mut Engine, t: TrackId) {
        e.execute("mix.insert_hold", &json!({"track": t.0, "slot": 0})).unwrap();
    }

    fn gain(e: &mut Engine, t: TrackId, db: f32) {
        e.execute("mix.insert_params", &json!({"track": t.0, "slot": 0, "params": {"output_gain": db}})).unwrap();
    }

    #[test]
    fn a_hold_at_the_history_limit_leaves_history_alone() {
        let (mut e, t) = engine();
        e.history_limit = 2;
        gain(&mut e, t, -1.0);
        gain(&mut e, t, -2.0);
        let before = e.undo_history();
        hold(&mut e, t, 3.0);
        assert_eq!(solo(&e, t), 3.0, "the held value plays");
        release(&mut e, t);
        assert_eq!(solo(&e, t), 0.0);
        assert_eq!(e.undo_history(), before);
        assert!(e.undo());
        assert_eq!(stored(e.session(), t, 0, "output_gain"), Some(-1.0), "the newest edit is still the one undone");
    }

    #[test]
    fn a_hold_keeps_redo() {
        let (mut e, t) = engine();
        gain(&mut e, t, -1.0);
        e.undo();
        hold(&mut e, t, 1.0);
        release(&mut e, t);
        assert!(e.can_redo());
        assert!(e.redo());
        assert_eq!(stored(e.session(), t, 0, "output_gain"), Some(-1.0));
    }

    #[test]
    fn an_edit_during_a_hold_does_not_keep_the_held_value() {
        let (mut e, t) = engine();
        e.mark_clean();
        hold(&mut e, t, 2.0);
        assert!(!e.is_dirty(), "a held value is not a change to the document");
        e.execute("track.rename", &json!({"track": t.0, "name": "Lead"})).unwrap();
        release(&mut e, t);
        assert_eq!(solo(&e, t), 0.0);
        assert!(e.undo());
        assert_eq!(solo(&e, t), 0.0, "undoing the edit does not bring the held solo back");
        assert!(e.redo());
        assert_eq!(solo(&e, t), 0.0);
    }

    #[test]
    fn undo_during_a_hold_keeps_holding_over_what_it_restores() {
        let (mut e, t) = engine();
        e.execute("mix.insert_params", &json!({"track": t.0, "slot": 0, "params": {"solo": 4.0}})).unwrap();
        e.execute("mix.insert_params", &json!({"track": t.0, "slot": 0, "params": {"solo": 5.0}})).unwrap();
        hold(&mut e, t, 1.0);
        assert!(e.undo());
        assert_eq!(solo(&e, t), 1.0, "still held");
        release(&mut e, t);
        assert_eq!(solo(&e, t), 4.0, "the value Undo restored");
    }

    #[test]
    fn a_hold_during_an_automation_pass_keeps_the_pass_one_step() {
        let (mut e, t) = engine();
        e.hold_merge(Some("pass"));
        e.execute_merged("mix.insert_params", &json!({"track": t.0, "slot": 0, "params": {"output_gain": -1.0}}), "out").unwrap();
        let steps = e.undo_history().len();
        hold(&mut e, t, 2.0);
        release(&mut e, t);
        assert_eq!(e.merge_key(), Some("pass"));
        e.execute_merged("mix.insert_params", &json!({"track": t.0, "slot": 0, "params": {"output_gain": -2.0}}), "out").unwrap();
        e.hold_merge(None);
        assert_eq!(e.undo_history().len(), steps, "one step for the whole pass");
        assert!(e.undo());
        assert_eq!(solo(&e, t), 0.0);
    }

    #[test]
    fn saving_during_a_hold_saves_what_it_covers() {
        let (mut e, t) = engine();
        let dir = std::env::temp_dir().join(format!("sc-held-save-{}", std::process::id()));
        let path = dir.join("held.scraft");
        hold(&mut e, t, 2.0);
        e.execute("session.save_as", &json!({"path": path.to_string_lossy()})).unwrap();
        let mut opened = Engine::default();
        crate::io::open_session(&mut opened, &path).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(solo(&opened, t), 0.0, "the held solo was not saved");
    }

    #[test]
    fn a_command_that_sets_a_held_value_takes_it_over() {
        let (mut e, t) = engine();
        hold(&mut e, t, 2.0);
        e.execute("mix.insert_params", &json!({"track": t.0, "slot": 0, "params": {"solo": 6.0}})).unwrap();
        release(&mut e, t);
        assert_eq!(solo(&e, t), 6.0);
    }
}
