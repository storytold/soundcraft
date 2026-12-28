//! Bands held soloed for listening while a control is down (a band soloed with Alt held on its
//! node). They are runtime state beside the session, never in it: no Undo step, no Redo cleared,
//! nothing journaled, saved or autosaved. Playback plays them over the insert's stored `solo`
//! ([`soundcraft_mix::BandAudition`]).
//!
//! The session gives inserts no identity of their own, so an audition stays on its slot. It moves
//! only with `mix.insert_move`, and lasts through a change only while its slot holds the same
//! insert, or one a parameter or bypass command edited in place. `mix.insert` on its slot ends it,
//! even with identical settings: that is a new insert. Anything else that touches the
//! slot (removing, replacing, Undo or Redo changing it) ends it: an edit can't be told from a
//! replacement there, and a released button ends it anyway.

use crate::Engine;
use soundcraft_mix::{Auditions, BandAudition, MAX_AUDITIONS};
use soundcraft_model::{Insert, Session, TrackId};

/// One audition and the id its start returned, so whoever started it can stop exactly it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Held {
    id: u64,
    track: TrackId,
    slot: usize,
    band: f32,
    /// The slot it held before the command running now moved it.
    moved_from: Option<usize>,
}

fn insert(s: &Session, track: TrackId, slot: usize) -> Option<&Insert> {
    s.track(track)?.mixer.inserts.get(slot)?.as_ref()
}

impl Engine {
    /// The auditions in force, for playback.
    pub fn auditions(&self) -> Auditions {
        let mut a = [None; MAX_AUDITIONS];
        for (d, x) in a.iter_mut().zip(&self.auditions) {
            *d = Some(BandAudition { track: x.track, slot: x.slot, band: x.band });
        }
        a
    }

    /// Bumps whenever [`Engine::auditions`] changes.
    pub fn auditions_rev(&self) -> u64 {
        self.auditions_rev
    }

    /// Where the audition `id` plays now, if it still does.
    pub fn audition_slot(&self, id: u64) -> Option<(TrackId, usize)> {
        self.auditions.iter().find(|a| a.id == id).map(|a| (a.track, a.slot))
    }

    /// Audition `band` on the insert in `slot` of `track` (returning its id), or stop auditioning
    /// it (`None`).
    pub(crate) fn set_audition(&mut self, track: TrackId, slot: usize, band: Option<f32>) -> Option<u64> {
        let before = self.auditions.len();
        self.auditions.retain(|a| (a.track, a.slot) != (track, slot));
        let mut changed = self.auditions.len() != before;
        let id = band.map(|band| {
            if self.auditions.len() == MAX_AUDITIONS {
                self.auditions.remove(0);
            }
            self.next_audition += 1;
            self.auditions.push(Held { id: self.next_audition, track, slot, band, moved_from: None });
            changed = true;
            self.next_audition
        });
        if changed {
            self.auditions_rev += 1;
        }
        id
    }

    /// `mix.insert_move` swapped the inserts in `a` and `b` of `track`: their auditions go along.
    pub(crate) fn swap_auditions(&mut self, track: TrackId, a: usize, b: usize) {
        for h in self.auditions.iter_mut().filter(|h| h.track == track && (h.slot == a || h.slot == b)) {
            // (one command may move it past several)
            h.moved_from.get_or_insert(h.slot);
            h.slot = if h.slot == a { b } else { a };
        }
    }

    /// After the document changed from `before`: an audition lasts only while its slot holds the
    /// same insert, or (`in_place`: a parameter or bypass command) the same plugin edited there.
    pub(crate) fn follow_auditions(&mut self, before: &Session, in_place: bool) {
        if self.auditions.is_empty() {
            return;
        }
        let doc = std::sync::Arc::clone(&self.doc);
        let n = self.auditions.len();
        let moved = self.auditions.iter().any(|a| a.moved_from.is_some());
        self.auditions.retain_mut(|a| {
            let was = insert(before, a.track, a.moved_from.take().unwrap_or(a.slot));
            let here = insert(&doc, a.track, a.slot);
            match (was, here) {
                (Some(w), Some(h)) => w == h || (in_place && w.plugin == h.plugin),
                _ => false,
            }
        });
        if moved || self.auditions.len() != n {
            self.auditions_rev += 1;
        }
    }

    /// Stop every audition (a session replaced or closed).
    pub(crate) fn clear_auditions(&mut self) {
        if !self.auditions.is_empty() {
            self.auditions.clear();
            self.auditions_rev += 1;
        }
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

    fn stored_solo(e: &Engine, t: TrackId, slot: usize) -> Option<f32> {
        insert(e.session(), t, slot)?.params.get("solo").copied()
    }

    fn audition(e: &mut Engine, t: TrackId, slot: usize, band: Option<f32>) {
        e.execute("mix.insert_audition", &json!({"track": t.0, "insert": slot, "band": band})).unwrap();
    }

    fn playing(e: &Engine) -> Vec<(usize, f32)> {
        e.auditions().iter().flatten().map(|a| (a.slot, a.band)).collect()
    }

    #[test]
    fn an_audition_never_touches_the_session_history_or_merge() {
        let (mut e, t) = engine();
        e.history_limit = 2;
        e.execute("mix.insert_params", &json!({"track": t.0, "slot": 0, "params": {"output_gain": -1.0}})).unwrap();
        e.execute("mix.insert_params", &json!({"track": t.0, "slot": 0, "params": {"output_gain": -2.0}})).unwrap();
        e.undo();
        e.hold_merge(Some("pass"));
        e.execute_merged("mix.insert_params", &json!({"track": t.0, "slot": 0, "params": {"output_gain": -3.0}}), "out").unwrap();
        let (doc, history, rev) = (e.session_arc(), e.undo_history(), e.revision);
        audition(&mut e, t, 0, Some(3.0));
        assert_eq!(playing(&e), [(0, 3.0)]);
        audition(&mut e, t, 0, None);
        assert!(playing(&e).is_empty());
        assert!(std::sync::Arc::ptr_eq(&doc, &e.session_arc()), "the document is untouched");
        assert_eq!((e.undo_history(), e.revision), (history, rev));
        assert_eq!(e.merge_key(), Some("pass"), "the pass goes on");
        e.hold_merge(None);
    }

    #[test]
    fn a_hold_keeps_redo() {
        let (mut e, t) = engine();
        e.execute("mix.insert_params", &json!({"track": t.0, "slot": 0, "params": {"output_gain": -1.0}})).unwrap();
        e.undo();
        audition(&mut e, t, 0, Some(1.0));
        audition(&mut e, t, 0, None);
        assert!(e.can_redo());
    }

    #[test]
    fn a_solo_set_while_auditioning_is_the_sessions_own() {
        let (mut e, t) = engine();
        audition(&mut e, t, 0, Some(2.0));
        for v in [6.0, 2.0] {
            e.execute("mix.insert_params", &json!({"track": t.0, "slot": 0, "params": {"solo": v}})).unwrap();
            assert_eq!(playing(&e), [(0, 2.0)], "the audition plays on over it");
        }
        audition(&mut e, t, 0, None);
        assert_eq!(stored_solo(&e, t, 0), Some(2.0), "the explicit set stays");
        assert!(e.undo());
        assert_eq!(stored_solo(&e, t, 0), Some(6.0));
        assert!(e.undo());
        assert_eq!(stored_solo(&e, t, 0), Some(0.0), "Undo never meets the auditioned band");
    }

    #[test]
    fn an_audition_moves_with_move_insert_only() {
        let (mut e, t) = engine();
        e.execute("mix.insert", &json!({"track": t.0, "slot": 3, "plugin": "cleanq", "params": {"output_gain": -4.0}})).unwrap();
        audition(&mut e, t, 0, Some(2.0));
        e.execute("mix.insert_move", &json!({"track": t.0, "from": 0, "to": 5})).unwrap();
        assert_eq!(playing(&e), [(5, 2.0)], "to an empty slot");
        e.execute("mix.insert_move", &json!({"track": t.0, "from": 5, "to": 3})).unwrap();
        assert_eq!(playing(&e), [(3, 2.0)], "swapped with another CleanQ");
        e.execute("mix.insert", &json!({"track": t.0, "slot": 4, "plugin": "gain"})).unwrap();
        e.execute("mix.insert_move", &json!({"track": t.0, "from": 3, "to": 5, "shift": true})).unwrap();
        assert_eq!(playing(&e), [(5, 2.0)], "past another");
        e.execute("mix.insert_move", &json!({"track": t.0, "from": 5, "to": 3, "shift": true})).unwrap();
        e.execute("mix.insert_params", &json!({"track": t.0, "slot": 3, "params": {"output_gain": -1.0}})).unwrap();
        assert_eq!(playing(&e), [(3, 2.0)], "an edit in place keeps it");
        assert!(e.undo());
        assert!(playing(&e).is_empty(), "Undo changed its slot: it ends");
        assert_eq!(stored_solo(&e, t, 3), Some(0.0));
    }

    #[test]
    fn an_edit_keeps_an_audition_on_its_own_slot_beside_an_identical_copy() {
        let (mut e, t) = engine();
        e.execute("mix.insert", &json!({"track": t.0, "slot": 1, "plugin": "cleanq"})).unwrap();
        audition(&mut e, t, 0, Some(2.0));
        e.execute("mix.insert_params", &json!({"track": t.0, "slot": 0, "params": {"output_gain": -3.0}})).unwrap();
        assert_eq!(playing(&e), [(0, 2.0)], "not the identical copy in slot 1");
    }

    #[test]
    fn a_replacement_with_the_same_plugin_ends_the_audition() {
        let (mut e, t) = engine();
        audition(&mut e, t, 0, Some(2.0));
        e.execute("mix.insert", &json!({"track": t.0, "slot": 0, "plugin": "cleanq", "params": {"output_gain": -6.0}})).unwrap();
        assert!(playing(&e).is_empty());
    }

    #[test]
    fn an_identical_replacement_ends_the_audition() {
        let (mut e, t) = engine();
        let was = insert(e.session(), t, 0).cloned();
        audition(&mut e, t, 0, Some(2.0));
        e.execute("mix.insert", &json!({"track": t.0, "slot": 0, "plugin": "cleanq"})).unwrap();
        assert_eq!(insert(e.session(), t, 0).cloned(), was, "set exactly like the last");
        assert!(playing(&e).is_empty());
    }

    #[test]
    fn an_audition_is_stopped_by_its_id_wherever_it_moved() {
        let (mut e, t) = engine();
        e.execute("mix.insert", &json!({"track": t.0, "slot": 1, "plugin": "cleanq"})).unwrap();
        audition(&mut e, t, 1, Some(4.0));
        let id = e.execute("mix.insert_audition", &json!({"track": t.0, "insert": 0, "band": 2})).unwrap()["id"].as_u64().unwrap();
        e.execute("mix.insert_move", &json!({"track": t.0, "from": 0, "to": 6})).unwrap();
        assert_eq!(e.audition_slot(id), Some((t, 6)));
        audition(&mut e, t, 6, None);
        assert_eq!(e.audition_slot(id), None);
        assert_eq!(playing(&e), [(1, 4.0)], "the other audition goes on");
    }

    #[test]
    fn an_audition_ends_with_its_insert() {
        let (mut e, t) = engine();
        audition(&mut e, t, 0, Some(2.0));
        e.execute("mix.insert_remove", &json!({"track": t.0, "slot": 0})).unwrap();
        assert!(playing(&e).is_empty(), "removed");
        e.undo();
        audition(&mut e, t, 0, Some(2.0));
        e.execute("mix.insert", &json!({"track": t.0, "slot": 0, "plugin": "compressor"})).unwrap();
        assert!(playing(&e).is_empty(), "replaced");
    }

    #[test]
    fn saving_while_auditioning_saves_the_stored_solo() {
        let (mut e, t) = engine();
        let dir = std::env::temp_dir().join(format!("sc-audition-save-{}", std::process::id()));
        let path = dir.join("audition.scraft");
        audition(&mut e, t, 0, Some(2.0));
        e.execute("session.save_as", &json!({"path": path.to_string_lossy()})).unwrap();
        let mut opened = Engine::default();
        crate::io::open_session(&mut opened, &path).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(stored_solo(&opened, t, 0), Some(0.0));
        assert!(opened.auditions().iter().all(Option::is_none));
    }

    #[test]
    fn a_band_the_plugin_lacks_is_refused() {
        let (mut e, t) = engine();
        assert!(e.execute("mix.insert_audition", &json!({"track": t.0, "insert": 0, "band": 99})).is_err());
        assert!(e.execute("mix.insert_audition", &json!({"track": t.0, "insert": 1, "band": 1})).is_err(), "empty slot");
    }
}
