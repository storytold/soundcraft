//! Bands held soloed for listening while a control is down (a band soloed with Alt held on its
//! node). They are runtime state beside the session, never in it: no Undo step, no Redo cleared,
//! nothing journaled, saved or autosaved. Playback plays them over the insert's stored `solo`
//! ([`soundcraft_mix::Audition`]).
//!
//! The session gives inserts no identity of their own, so an audition follows its insert by
//! content: after any change it stays on its slot while the same insert is there, moves to the one
//! slot that now holds that exact insert (a moved insert), and is dropped otherwise (removed or
//! replaced).

use crate::Engine;
use soundcraft_mix::{Audition, Auditions, MAX_AUDITIONS};
use soundcraft_model::{Insert, Session, TrackId};

fn insert(s: &Session, track: TrackId, slot: usize) -> Option<&Insert> {
    s.track(track)?.mixer.inserts.get(slot)?.as_ref()
}

impl Engine {
    /// The auditions in force, for playback.
    pub fn auditions(&self) -> Auditions {
        let mut a = [None; MAX_AUDITIONS];
        for (d, x) in a.iter_mut().zip(&self.auditions) {
            *d = Some(*x);
        }
        a
    }

    /// Bumps whenever [`Engine::auditions`] changes.
    pub fn auditions_rev(&self) -> u64 {
        self.auditions_rev
    }

    /// Audition `band` on the insert in `slot` of `track`, or stop auditioning it (`None`).
    pub(crate) fn set_audition(&mut self, track: TrackId, slot: usize, band: Option<f32>) {
        let before = self.auditions.clone();
        self.auditions.retain(|a| (a.track, a.slot) != (track, slot));
        if let Some(band) = band {
            if self.auditions.len() == MAX_AUDITIONS {
                self.auditions.remove(0);
            }
            self.auditions.push(Audition { track, slot, band });
        }
        if self.auditions != before {
            self.auditions_rev += 1;
        }
    }

    /// After the document changed from `before`: each audition follows its insert (see the module
    /// documentation).
    pub(crate) fn follow_auditions(&mut self, before: &Session) {
        if self.auditions.is_empty() {
            return;
        }
        let doc = std::sync::Arc::clone(&self.doc);
        let old = self.auditions.clone();
        self.auditions.retain_mut(|a| {
            let Some(was) = insert(before, a.track, a.slot) else { return false };
            let here = insert(&doc, a.track, a.slot);
            if here == Some(was) {
                return true;
            }
            let Some(track) = doc.track(a.track) else { return false };
            let mut same = track.mixer.inserts.iter().enumerate().filter(|(_, i)| i.as_ref() == Some(was));
            match (same.next(), same.next()) {
                (Some((to, _)), None) => {
                    a.slot = to;
                    true
                }
                // Edited where it stands (a parameter, bypass): the same insert.
                _ => here.is_some_and(|h| h.plugin == was.plugin),
            }
        });
        if self.auditions != old {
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
    fn an_audition_follows_its_insert_when_it_moves() {
        let (mut e, t) = engine();
        e.execute("mix.insert", &json!({"track": t.0, "slot": 3, "plugin": "cleanq", "params": {"output_gain": -4.0}})).unwrap();
        audition(&mut e, t, 0, Some(2.0));
        e.execute("mix.insert_move", &json!({"track": t.0, "from": 0, "to": 5})).unwrap();
        assert_eq!(playing(&e), [(5, 2.0)], "to an empty slot");
        e.execute("mix.insert_move", &json!({"track": t.0, "from": 5, "to": 3})).unwrap();
        assert_eq!(playing(&e), [(3, 2.0)], "swapped with another CleanQ");
        assert!(e.undo());
        assert_eq!(playing(&e), [(5, 2.0)], "Undo moves it back with its insert");
        e.execute("mix.insert_params", &json!({"track": t.0, "slot": 5, "params": {"output_gain": -1.0}})).unwrap();
        assert_eq!(playing(&e), [(5, 2.0)], "an edit keeps it");
        audition(&mut e, t, 5, None);
        assert!(playing(&e).is_empty());
        assert_eq!(stored_solo(&e, t, 5), Some(0.0));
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
