//! Separate record and play fader levels for audio tracks (Pro Tools Reference Guide p.783–784).
//!
//! An audio track keeps two fader levels: the play level (`mixer.volume_db`) and a record level
//! that its fader shows, edits and monitors at while the track is record-enabled. Disarming brings
//! the fader back to the play level. With Preferences › Operation › Link Record and Play Faders
//! on, record-enabling has no effect on the fader: there is one level.
//!
//! The record level is saved in `edit.values` under [`RECORD_LEVEL_KEY`] + the track id, like
//! other per-track settings (`midi.offset.<id>`). A track without the key, which is every track of
//! a session saved before this, records at its play level. The fader is post-input: neither level
//! changes what is recorded, only what is heard.

use crate::Engine;
use soundcraft_model::{AutoParam, Session, Track, TrackId, TrackKind};
use std::sync::Arc;

/// `edit.values` key prefix of a track's record level in dB; the track id follows.
pub const RECORD_LEVEL_KEY: &str = "mix.record_volume_db.";

/// The key of `track`'s record level in `edit.values`.
pub fn record_level_key(track: TrackId) -> String {
    format!("{RECORD_LEVEL_KEY}{}", track.0)
}

/// `track`'s saved record level, as stored (before it is clamped on read).
pub(crate) fn stored_record_level(s: &Session, track: TrackId) -> Option<f64> {
    s.edit.values.get(&record_level_key(track)).copied()
}

/// Saves `level` as `track`'s record level; `None` leaves it without one (it records at its play level).
/// Used for a copy of a track, which gets a new id and so would lose the level kept under the old one.
pub(crate) fn store_record_level(s: &mut Session, track: TrackId, level: Option<f64>) {
    if let Some(level) = level {
        s.edit.values.insert(record_level_key(track), level);
    }
}

/// `tr`'s record level in dB: the saved one, or its play level when it has none.
pub fn record_volume_db(s: &Session, tr: &Track) -> f32 {
    s.edit.values.get(&record_level_key(tr.id)).copied().filter(|v| v.is_finite()).map_or(tr.mixer.volume_db, |v| v.clamp(-144.0, 12.0) as f32)
}

/// Stores `tr`'s record level. Only audio tracks have one.
pub(crate) fn set_record_volume_db(s: &mut Session, track: TrackId, db: f32) {
    if s.track(track).is_some_and(|tr| tr.kind == TrackKind::Audio) {
        s.edit.values.insert(record_level_key(track), f64::from(db.clamp(-144.0, 12.0)));
    }
}

/// Whether `tr`'s fader is on its record level: an armed audio track while the levels are unlinked.
pub fn uses_record_level(tr: &Track, linked: bool) -> bool {
    !linked && tr.kind == TrackKind::Audio && tr.mixer.record_arm
}

impl Engine {
    /// Preferences › Operation › Link Record and Play Faders (off by default, as in Pro Tools).
    pub fn link_record_play_faders(&self) -> bool {
        self.link_record_play_faders
    }

    /// Turns Link Record and Play Faders on or off. A change reaches playback with the next
    /// session snapshot; it is a preference, so it never marks the session modified.
    pub fn set_link_record_play_faders(&mut self, on: bool) {
        if self.link_record_play_faders != on {
            self.link_record_play_faders = on;
            self.revision = self.revision.wrapping_add(1);
        }
    }

    /// Whether `tr`'s fader shows, edits and plays its record level now.
    pub fn on_record_level(&self, tr: &Track) -> bool {
        uses_record_level(tr, self.link_record_play_faders)
    }

    /// The level `tr`'s fader shows now: the record level while it is on it, else the play level.
    pub fn fader_db(&self, tr: &Track) -> f32 {
        if self.on_record_level(tr) { record_volume_db(self.session(), tr) } else { tr.mixer.volume_db }
    }

    /// The session as playback must hear it: every track on its record level plays at that level,
    /// without its volume automation (that belongs to the play level). Shares the document when no
    /// track is on its record level. Saving, bouncing and editing use [`Engine::session_arc`].
    pub fn audio_session_arc(&self) -> Arc<Session> {
        let s = self.session();
        if !s.tracks.iter().any(|tr| self.on_record_level(tr)) {
            return self.session_arc();
        }
        let mut heard = s.clone();
        for tr in &mut heard.tracks {
            if self.on_record_level(tr) {
                tr.mixer.volume_db = record_volume_db(s, tr);
                tr.automation.retain(|lane| lane.param != AutoParam::Volume);
            }
        }
        Arc::new(heard)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use soundcraft_model::ChannelFormat;

    fn armed_engine() -> (Engine, TrackId) {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Vox"));
        s.track_mut(t).unwrap().mixer.volume_db = -6.0;
        s.edit.selected_tracks = vec![t];
        (Engine::new(s), t)
    }

    #[test]
    fn a_track_without_a_saved_record_level_records_at_its_play_level() {
        let (mut e, t) = armed_engine();
        e.execute("mix.record_arm", &json!({"track": t.0, "value": true})).unwrap();
        let tr = e.session().track(t).unwrap();
        assert_eq!(record_volume_db(e.session(), tr), -6.0);
        assert_eq!(e.fader_db(tr), -6.0);
    }

    #[test]
    fn arming_switches_the_fader_to_the_record_level_and_disarming_back() {
        let (mut e, t) = armed_engine();
        e.execute("mix.record_arm", &json!({"track": t.0, "value": true})).unwrap();
        e.execute("mix.volume", &json!({"track": t.0, "db": -20.0})).unwrap();
        let tr = e.session().track(t).unwrap();
        assert_eq!((e.fader_db(tr), tr.mixer.volume_db), (-20.0, -6.0), "the armed fader moved the record level only");
        e.execute("mix.record_arm", &json!({"track": t.0, "value": false})).unwrap();
        let tr = e.session().track(t).unwrap();
        assert_eq!(e.fader_db(tr), -6.0, "disarmed, the fader returns to its play level");
        e.execute("mix.volume", &json!({"track": t.0, "db": -3.0})).unwrap();
        e.execute("mix.record_arm", &json!({"track": t.0, "value": true})).unwrap();
        let tr = e.session().track(t).unwrap();
        assert_eq!(e.fader_db(tr), -20.0, "re-armed, the fader recalls the record level");
    }

    #[test]
    fn linked_faders_keep_one_level() {
        let (mut e, t) = armed_engine();
        e.set_link_record_play_faders(true);
        e.execute("mix.record_arm", &json!({"track": t.0, "value": true})).unwrap();
        e.execute("mix.volume", &json!({"track": t.0, "db": -20.0})).unwrap();
        let tr = e.session().track(t).unwrap();
        assert_eq!((e.fader_db(tr), tr.mixer.volume_db), (-20.0, -20.0));
        assert!(!e.session().edit.values.contains_key(&record_level_key(t)), "no record level was stored");
        assert!(Arc::ptr_eq(&e.audio_session_arc(), &e.session_arc()), "playback hears the document");
    }

    #[test]
    fn link_is_a_preference_that_does_not_dirty_the_session() {
        let (mut e, _) = armed_engine();
        let rev = e.revision;
        e.set_link_record_play_faders(true);
        assert!(e.revision != rev, "the change reaches playback");
        assert!(!e.is_dirty());
    }

    #[test]
    fn playback_hears_the_record_level_without_volume_automation() {
        let (mut e, t) = armed_engine();
        e.session_mut().track_mut(t).unwrap().lane_mut(&AutoParam::Volume).set_point(0, -40.0);
        e.execute("mix.record_arm", &json!({"track": t.0, "value": true})).unwrap();
        e.execute("mix.volume", &json!({"track": t.0, "db": -12.0})).unwrap();
        let heard = e.audio_session_arc();
        let tr = heard.track(t).unwrap();
        assert_eq!(tr.mixer.volume_db, -12.0);
        assert!(tr.lane(&AutoParam::Volume).is_none(), "the play level's automation is not read while armed");
        let doc = e.session().track(t).unwrap();
        assert_eq!(doc.mixer.volume_db, -6.0, "the document keeps the play level");
        assert!(doc.lane(&AutoParam::Volume).is_some(), "and its automation");
    }

    #[test]
    fn midi_and_aux_tracks_have_one_level() {
        let mut s = Session::default();
        let m = s.add_track(TrackKind::Midi, ChannelFormat::Mono, Some("Keys"));
        let i = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Synth"));
        let mut e = Engine::new(s);
        e.execute("mix.record_arm", &json!({"tracks": [m.0, i.0], "value": true})).unwrap();
        e.execute("mix.volume", &json!({"tracks": [m.0, i.0], "db": -9.0})).unwrap();
        for t in [m, i] {
            let tr = e.session().track(t).unwrap();
            assert!(!e.on_record_level(tr));
            assert_eq!(tr.mixer.volume_db, -9.0);
        }
    }

    #[test]
    fn the_record_level_is_saved_and_old_sessions_load_with_play_levels() {
        let (mut e, t) = armed_engine();
        e.execute("mix.record_arm", &json!({"track": t.0, "value": true})).unwrap();
        e.execute("mix.volume", &json!({"track": t.0, "db": -18.5})).unwrap();
        let text = e.session().to_json().unwrap();
        let back = Session::from_json(&text).unwrap();
        let tr = back.track(t).unwrap();
        assert_eq!((tr.mixer.volume_db, record_volume_db(&back, tr)), (-6.0, -18.5), "both levels survive a save");
        assert!(!tr.mixer.record_arm, "opening a session never arms it");

        let mut old: serde_json::Value = serde_json::from_str(&text).unwrap();
        old["edit"]["values"].as_object_mut().unwrap().clear();
        let old = Session::from_json(&old.to_string()).unwrap();
        let tr = old.track(t).unwrap();
        assert_eq!(record_volume_db(&old, tr), -6.0, "a session saved before record levels records at its play level");
    }

    #[test]
    fn a_copy_of_a_track_keeps_its_record_level() {
        let (mut e, t) = armed_engine();
        e.execute("mix.record_arm", &json!({"track": t.0, "value": true})).unwrap();
        e.execute("mix.volume", &json!({"track": t.0, "db": -18.5})).unwrap();
        e.execute("track.duplicate", &json!({"track": t.0})).unwrap();
        let copy = e.session().tracks.iter().find(|tr| tr.id != t).unwrap();
        assert_eq!(record_volume_db(e.session(), copy), -18.5, "Duplicate");

        let dir = std::env::temp_dir().join(format!("sc-record-level-import-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("donor.scraft").to_string_lossy().into_owned();
        crate::io::save_session(&mut e, &path).unwrap();
        let mut other = Engine::default();
        other.execute("file.import_session_data", &json!({"path": path, "tracks": ["Vox"]})).unwrap();
        let imported = other.session().track_by_name("Vox").unwrap();
        assert_eq!(record_volume_db(other.session(), imported), -18.5, "Import Session Data");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_hostile_record_level_is_clamped() {
        let (mut e, t) = armed_engine();
        e.session_mut().edit.values.insert(record_level_key(t), 99.0);
        let tr = e.session().track(t).unwrap();
        assert_eq!(record_volume_db(e.session(), tr), 12.0);
        for (huge, clamped) in [(1e39, 12.0), (-1e39, -144.0), (f64::MAX, 12.0), (f64::MIN, -144.0)] {
            e.session_mut().edit.values.insert(record_level_key(t), huge);
            let tr = e.session().track(t).unwrap();
            assert_eq!(record_volume_db(e.session(), tr), clamped, "{huge} is clamped, not ignored");
        }
        e.session_mut().edit.values.insert(record_level_key(t), f64::INFINITY);
        let tr = e.session().track(t).unwrap();
        assert_eq!(record_volume_db(e.session(), tr), -6.0);
        e.session_mut().edit.values.insert(record_level_key(t), f64::NAN);
        let tr = e.session().track(t).unwrap();
        assert_eq!(record_volume_db(e.session(), tr), -6.0);
    }

    #[test]
    fn scripts_can_name_the_level_they_set() {
        let (mut e, t) = armed_engine();
        e.execute("mix.record_arm", &json!({"track": t.0, "value": true})).unwrap();
        let r = e.execute("mix.volume", &json!({"track": t.0, "db": -2.0, "level": "play"})).unwrap();
        assert_eq!(r["volumes"][0], json!({"track": t.0, "db": -2.0, "level": "play"}));
        let r = e.execute("mix.volume", &json!({"track": t.0, "delta_db": -4.0})).unwrap();
        assert_eq!(r["volumes"][0], json!({"track": t.0, "db": -6.0, "level": "record"}), "the default is the level the fader shows");
        e.execute("mix.record_arm", &json!({"track": t.0, "value": false})).unwrap();
        e.execute("mix.volume", &json!({"track": t.0, "db": -30.0, "level": "record"})).unwrap();
        let tr = e.session().track(t).unwrap();
        assert_eq!((tr.mixer.volume_db, record_volume_db(e.session(), tr)), (-2.0, -30.0), "a disarmed track's record level can be preset");
        for bad in [json!("monitor"), json!(1), json!(true)] {
            assert!(e.execute("mix.volume", &json!({"track": t.0, "db": 0.0, "level": bad})).is_err(), "{bad} accepted");
        }
        assert_eq!(e.session().track(t).unwrap().mixer.volume_db, -2.0, "a rejected level changes nothing");
    }

    #[test]
    fn a_grouped_move_follows_each_faders_own_level() {
        let (mut e, a) = armed_engine();
        let b = e.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Gtr"));
        e.execute("track.group", &json!({"tracks": [a.0, b.0], "name": "Band"})).unwrap();
        // The group arms both; leave the sibling disarmed.
        e.execute("mix.record_arm", &json!({"track": a.0, "value": true})).unwrap();
        e.runtime_session_mut().track_mut(b).unwrap().mixer.record_arm = false;
        e.execute("mix.volume", &json!({"track": a.0, "delta_db": -3.0})).unwrap();
        let s = e.session();
        let (ta, tb) = (s.track(a).unwrap(), s.track(b).unwrap());
        assert_eq!((e.fader_db(ta), ta.mixer.volume_db), (-9.0, -6.0), "the armed track moved its record level");
        assert_eq!(tb.mixer.volume_db, -3.0, "the disarmed sibling moved its play level");
    }

    #[test]
    fn the_record_level_sets_what_is_heard() {
        use soundcraft_model::{Clip, SourceAudio, SourceId};
        let (mut e, t) = armed_engine();
        let n = 4096;
        let tone: Vec<f32> = (0..n).map(|i| (i as f32 * 0.07).sin() * 0.25).collect();
        let s = e.session_mut();
        s.pool.insert(SourceId(77), Arc::new(SourceAudio::new(craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![tone] })));
        let id = s.new_clip_id();
        s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(id, "tone", SourceId(77), 0, 0, n as i64));
        let peak = |s: &Session| {
            let out = soundcraft_mix::render_range(s, soundcraft_time::Range::new(0, n as i64), 1024);
            out.iter().flatten().fold(0.0f32, |m, x| m.max(x.abs()))
        };
        let play = peak(&e.audio_session_arc());
        e.execute("mix.record_arm", &json!({"track": t.0, "value": true})).unwrap();
        e.execute("mix.volume", &json!({"track": t.0, "db": -26.0})).unwrap();
        let record = peak(&e.audio_session_arc());
        let db = 20.0 * (record / play).log10();
        assert!((db + 20.0).abs() < 0.1, "armed, the track sounds 20 dB lower: {db}");
        assert!((peak(&e.session_arc()) - play).abs() < 1e-6, "a bounce of the document still uses the play level");
    }

    #[test]
    fn inspect_reports_the_record_level_and_the_faders_level() {
        let (mut e, t) = armed_engine();
        let track = |e: &Engine| crate::inspect::session(e, false)["tracks"][0].clone();
        assert_eq!((track(&e)["record_volume_db"].clone(), track(&e)["fader_level"].clone()), (json!(-6.0), json!("play")));
        e.execute("mix.record_arm", &json!({"track": t.0, "value": true})).unwrap();
        e.execute("mix.volume", &json!({"track": t.0, "db": -11.0})).unwrap();
        assert_eq!((track(&e)["record_volume_db"].clone(), track(&e)["fader_level"].clone()), (json!(-11.0), json!("record")));
        assert_eq!(track(&e)["volume_db"], json!(-6.0));
    }
}
