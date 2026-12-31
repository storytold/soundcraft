//! The MIDI Editor's toolbar settings: what colors the notes, how long new notes are, how strongly
//! Quantize pulls, and whether the editor follows the selected track. They are kept with the
//! session like the editor's view and tool, are not undo steps, and each command without its
//! parameters reports the current value.
use super::view::grid_param;
use super::{ClipId, CommandSpec, Engine, Result, Value, always, bad, edited_midi_clip};
use crate::cmd;
use serde_json::json;
use soundcraft_model::Session;
use soundcraft_time::{GridValue, NoteValue};

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(noundo "midi.note_color", "MIDI Editor Note Color", [], None, "{by?: track|velocity|pitch|channel} (without by: the current one)", always, note_color),
        cmd!(
            noundo
            "midi.note_length",
            "MIDI Editor Note Length",
            [],
            None,
            "{length?: grid|whole|1/2|1/4|1/8|1/16|1/32|1/64, with t for a triplet or . for dotted} (the length of notes drawn in the editor and of midi.fret_write; without length: the current one)",
            always,
            note_length
        ),
        cmd!(
            noundo
            "midi.quantize_settings",
            "MIDI Editor Quantize Settings",
            [],
            None,
            "{strength?: 1-100, swing?: 0-100} (percent, used by the editor's Quantize button; returns both)",
            always,
            quantize_settings
        ),
        cmd!(
            noundo
            "midi.follow_track",
            "MIDI Editor Follows Track Selection",
            [],
            None,
            "{on?: bool, clip?} (off: selecting a track keeps the clip being edited, or `clip`; selecting a MIDI clip still opens it; without on: the current setting)",
            always,
            follow_track
        ),
    ]
}

const COLOR_KEY: &str = "midi.note_color";
/// The fixed length in ticks; 0 (or absent) follows the grid.
const LENGTH_KEY: &str = "midi.note_length";
const STRENGTH_KEY: &str = "midi.quantize_strength";
const SWING_KEY: &str = "midi.quantize_swing";
const FOLLOW_KEY: &str = "midi.follow_track";
/// The clip the editor stays on while it does not follow the track selection.
pub(crate) const HELD_KEY: &str = "midi.held_clip";

/// Settings Undo and Redo leave as they are, as `midi::KEPT_BY_UNDO`.
pub(crate) const KEPT_BY_UNDO: [&str; 6] = [COLOR_KEY, LENGTH_KEY, STRENGTH_KEY, SWING_KEY, FOLLOW_KEY, HELD_KEY];

/// What a note's color tells in the MIDI Editor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MidiNoteColor {
    /// The track's color, darker for softer notes.
    Track,
    Velocity,
    /// The twelve pitch classes: every C alike.
    Pitch,
    Channel,
}

impl MidiNoteColor {
    pub const ALL: [MidiNoteColor; 4] = [MidiNoteColor::Track, MidiNoteColor::Velocity, MidiNoteColor::Pitch, MidiNoteColor::Channel];

    /// The id `midi.note_color` takes and returns.
    pub fn id(self) -> &'static str {
        match self {
            MidiNoteColor::Track => "track",
            MidiNoteColor::Velocity => "velocity",
            MidiNoteColor::Pitch => "pitch",
            MidiNoteColor::Channel => "channel",
        }
    }

    /// The setting in `s`; an unknown saved one (from a newer version, say) reads as Track.
    pub fn current(s: &Session) -> Self {
        let code = s.edit.value(COLOR_KEY, 0.0);
        Self::ALL.into_iter().find(|c| f64::from(*c as u8) == code).unwrap_or(MidiNoteColor::Track)
    }
}

/// The length the MIDI Editor gives a new note.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MidiNoteLength {
    /// One step of the grid.
    Grid,
    Note {
        value: NoteValue,
        dotted: bool,
        triplet: bool,
    },
}

impl MidiNoteLength {
    /// The note values a fixed length can have. A bar is left out: its length depends on the meter.
    pub const VALUES: [NoteValue; 7] = [
        NoteValue::Whole,
        NoteValue::Half,
        NoteValue::Quarter,
        NoteValue::Eighth,
        NoteValue::Sixteenth,
        NoteValue::ThirtySecond,
        NoteValue::SixtyFourth,
    ];

    fn from_id(id: &str) -> Option<Self> {
        if id.trim().eq_ignore_ascii_case("grid") {
            return Some(MidiNoteLength::Grid);
        }
        // `grid_param` reads only the last of these marks.
        if [".t", "t."].iter().any(|both| id.trim().to_ascii_lowercase().ends_with(both)) {
            return None;
        }
        match grid_param(&json!({"v": id}), "v")? {
            GridValue::Note { value, dotted, triplet } if Self::VALUES.contains(&value) && !(dotted && triplet) => {
                Some(MidiNoteLength::Note { value, dotted, triplet })
            }
            _ => None,
        }
    }

    /// The id `midi.note_length` takes and returns.
    pub fn id(self) -> String {
        let MidiNoteLength::Note { value, dotted, triplet } = self else { return "grid".into() };
        let value = match value {
            NoteValue::Bar => "1 bar",
            NoteValue::Whole => "whole",
            NoteValue::Half => "1/2",
            NoteValue::Quarter => "1/4",
            NoteValue::Eighth => "1/8",
            NoteValue::Sixteenth => "1/16",
            NoteValue::ThirtySecond => "1/32",
            NoteValue::SixtyFourth => "1/64",
        };
        let suffix = if triplet {
            "t"
        } else if dotted {
            "."
        } else {
            ""
        };
        format!("{value}{suffix}")
    }

    /// The fixed length in ticks, or `None` for the grid's.
    pub fn ticks(self) -> Option<i64> {
        let MidiNoteLength::Note { value, dotted, triplet } = self else { return None };
        let ticks = value.ticks();
        Some(if triplet {
            ticks * 2 / 3
        } else if dotted {
            ticks * 3 / 2
        } else {
            ticks
        })
    }

    /// The setting in `s`; a saved length naming no note value reads as the grid.
    pub fn current(s: &Session) -> Self {
        let saved = s.edit.value(LENGTH_KEY, 0.0);
        let all = Self::VALUES.into_iter().flat_map(|value| {
            [(false, false), (true, false), (false, true)].map(|(dotted, triplet)| MidiNoteLength::Note { value, dotted, triplet })
        });
        all.into_iter().find(|l| l.ticks().is_some_and(|t| t as f64 == saved)).unwrap_or(MidiNoteLength::Grid)
    }
}

/// How the MIDI Editor's Quantize button moves notes, in percent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MidiQuantize {
    /// How much of the way to the grid a note moves.
    pub strength: u8,
    /// How far every second grid line is delayed.
    pub swing: u8,
}

impl MidiQuantize {
    pub fn current(s: &Session) -> Self {
        // `as` saturates a value out of range (a hand-edited session).
        let percent = |key, default: f64| s.edit.value(key, default).clamp(0.0, 100.0) as u8;
        MidiQuantize { strength: percent(STRENGTH_KEY, 100.0).max(1), swing: percent(SWING_KEY, 0.0) }
    }
}

/// Whether selecting a track shows its clip in the MIDI Editor.
pub fn midi_follows_track(s: &Session) -> bool {
    s.edit.value(FOLLOW_KEY, 1.0) != 0.0
}

/// The clip the editor stays on, while it does not follow the track selection. It may be gone.
pub(super) fn held_clip(s: &Session) -> Option<ClipId> {
    if midi_follows_track(s) {
        return None;
    }
    let id = s.edit.value(HELD_KEY, 0.0);
    // Ids count up from 1, far below where `f64` stops being exact.
    (id >= 1.0).then_some(ClipId(id as u64))
}

/// After a command, while the editor does not follow the track selection: stay on the clip it now
/// edits, whether the command selected it or the one before is gone.
pub(crate) fn hold_clip(e: &mut Engine) {
    if midi_follows_track(e.session()) {
        return;
    }
    // With no clip left to edit the old one is let go: after Undo a new clip can get its id.
    let now = edited_midi_clip(e.session());
    if now != held_clip(e.session()) {
        set(e, HELD_KEY, now.map_or(0.0, |id| id.0 as f64));
    }
}

fn set(e: &mut Engine, key: &str, value: f64) {
    if e.session().edit.values.get(key) != Some(&value) {
        e.session_mut().edit.values.insert(key.to_string(), value);
    }
}

/// `key` of `p`, with a JSON null read as absent.
fn given<'a>(p: &'a Value, key: &str) -> Option<&'a Value> {
    p.get(key).filter(|v| !v.is_null())
}

fn note_color(e: &mut Engine, p: &Value) -> Result<Value> {
    if let Some(by) = given(p, "by") {
        let color = by
            .as_str()
            .and_then(|id| MidiNoteColor::ALL.into_iter().find(|c| c.id() == id))
            .ok_or_else(|| bad("midi.note_color", "by must be track, velocity, pitch or channel"))?;
        set(e, COLOR_KEY, f64::from(color as u8));
    }
    Ok(json!({"by": MidiNoteColor::current(e.session()).id()}))
}

fn note_length(e: &mut Engine, p: &Value) -> Result<Value> {
    if let Some(length) = given(p, "length") {
        let length = length.as_str().and_then(MidiNoteLength::from_id).ok_or_else(|| {
            bad("midi.note_length", "length must be grid, whole, 1/2, 1/4, 1/8, 1/16, 1/32 or 1/64, with t for a triplet or . for dotted")
        })?;
        set(e, LENGTH_KEY, length.ticks().unwrap_or(0) as f64);
    }
    let now = MidiNoteLength::current(e.session());
    Ok(json!({"length": now.id(), "ticks": now.ticks()}))
}

fn quantize_settings(e: &mut Engine, p: &Value) -> Result<Value> {
    // Both are checked before either is set.
    let percent = |key: &str, min: i64| match given(p, key) {
        None => Ok(None),
        Some(v) => v
            .as_i64()
            .filter(|n| (min..=100).contains(n))
            .map(Some)
            .ok_or_else(|| bad("midi.quantize_settings", format!("{key} must be a whole percentage from {min} to 100"))),
    };
    let (strength, swing) = (percent("strength", 1)?, percent("swing", 0)?);
    for (key, value) in [(STRENGTH_KEY, strength), (SWING_KEY, swing)] {
        if let Some(value) = value {
            set(e, key, value as f64);
        }
    }
    let now = MidiQuantize::current(e.session());
    Ok(json!({"strength": now.strength, "swing": now.swing}))
}

fn follow_track(e: &mut Engine, p: &Value) -> Result<Value> {
    let clip = given(p, "clip")
        .map(|v| v.as_u64().map(ClipId).ok_or_else(|| bad("midi.follow_track", "`clip` must be a clip id (a number)")))
        .transpose()?;
    if let Some(on) = given(p, "on") {
        let on = on.as_bool().ok_or_else(|| bad("midi.follow_track", "on must be true or false"))?;
        // Checked before anything is set.
        if clip.is_some_and(|id| e.session().find_clip(id).is_none()) {
            return Err(bad("midi.follow_track", "no such clip"));
        }
        if on != midi_follows_track(e.session()) {
            // The clip to stay on is the one edited now; `hold_clip` runs after this command.
            e.session_mut().edit.values.remove(HELD_KEY);
            set(e, FOLLOW_KEY, f64::from(u8::from(on)));
            if let Some(clip) = clip.filter(|_| !on) {
                set(e, HELD_KEY, clip.0 as f64);
            }
        }
    }
    let s = e.session();
    Ok(json!({"on": midi_follows_track(s), "clip": edited_midi_clip(s)}))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Tracks A and B with a MIDI clip each, and the clips.
    fn two_tracks() -> (Engine, ClipId, ClipId) {
        let mut e = Engine::default();
        let mut clips = ["A", "B"].map(|name| {
            e.execute("track.new", &json!({"kind": "midi", "name": name})).unwrap();
            let made = e.execute("midi.new_clip", &json!({"track": name, "start": 0, "end": 96_000})).unwrap();
            ClipId(made["clip"].as_u64().unwrap())
        });
        clips.sort_unstable_by_key(|c| c.0);
        e.execute("edit.select", &json!({"tracks": ["A"], "start": 0})).unwrap();
        (e, clips[0], clips[1])
    }

    #[test]
    fn each_setting_reads_back_and_a_bad_value_changes_nothing() {
        let mut e = Engine::default();
        for (cmd, good, bad) in [
            ("midi.note_color", json!({"by": "channel"}), [json!({"by": "mood"}), json!({"by": 2})]),
            ("midi.note_length", json!({"length": "1/8t"}), [json!({"length": "1/8.t"}), json!({"length": 480})]),
            ("midi.quantize_settings", json!({"strength": 60, "swing": 30}), [json!({"strength": 50, "swing": 101}), json!({"strength": 0})]),
            ("midi.follow_track", json!({"on": false}), [json!({"on": "no"}), json!({"on": 1})]),
        ] {
            let before = e.execute(cmd, &json!({})).unwrap();
            let set = e.execute(cmd, &good).unwrap();
            assert_ne!(set, before, "{cmd}");
            for (key, value) in good.as_object().unwrap() {
                assert_eq!(&set[key], value, "{cmd}");
            }
            for bad in bad {
                assert!(e.execute(cmd, &bad).is_err(), "{cmd} {bad}");
                assert_eq!(e.execute(cmd, &json!({})).unwrap(), set, "{cmd} {bad}");
            }
        }
        assert!(!e.can_undo(), "settings are not undo steps");
    }

    #[test]
    fn every_length_offered_is_told_apart() {
        let mut e = Engine::default();
        for value in ["whole", "1/2", "1/4", "1/8", "1/16", "1/32", "1/64"] {
            for suffix in ["", ".", "t"] {
                let id = format!("{value}{suffix}");
                assert_eq!(e.execute("midi.note_length", &json!({"length": id})).unwrap()["length"], id.as_str());
            }
        }
    }

    #[test]
    fn a_fret_is_written_with_the_fixed_length() {
        let (mut e, a, _) = two_tracks();
        e.execute("view.grid", &json!({"value": "1/16"})).unwrap();
        let mut written = |length: &str| {
            e.execute("midi.note_length", &json!({"length": length})).unwrap();
            let reply = e.execute("midi.fret_write", &json!({"clip": a, "string": 1, "fret": 0, "start_ticks": 0})).unwrap();
            reply["length_ticks"].as_i64().unwrap()
        };
        assert_eq!(written("1/4"), 4 * written("grid"));
    }

    #[test]
    fn following_the_track_selection_can_be_turned_off() {
        let (mut e, a, b) = two_tracks();
        assert_eq!(edited_midi_clip(e.session()), Some(a));
        e.execute("midi.follow_track", &json!({"on": false})).unwrap();
        e.execute("edit.select", &json!({"tracks": ["B"], "start": 0})).unwrap();
        assert_eq!(edited_midi_clip(e.session()), Some(a), "selecting a track keeps the clip");
        e.execute("edit.select", &json!({"clips": [b]})).unwrap();
        e.execute("edit.select", &json!({"tracks": ["A"], "start": 0})).unwrap();
        assert_eq!(edited_midi_clip(e.session()), Some(b), "a selected clip opens, and is the one kept from then on");
        e.execute("midi.follow_track", &json!({"on": true})).unwrap();
        assert_eq!(edited_midi_clip(e.session()), Some(a), "on again, the selected track's clip shows");
    }

    #[test]
    fn when_the_kept_clip_goes_the_editor_settles_on_another() {
        let (mut e, a, b) = two_tracks();
        e.execute("midi.follow_track", &json!({"on": false})).unwrap();
        e.execute("track.delete", &json!({"tracks": ["A"]})).unwrap();
        e.execute("edit.select", &json!({"tracks": ["B"], "start": 0})).unwrap();
        assert_eq!(edited_midi_clip(e.session()), Some(b));
        assert_ne!(edited_midi_clip(e.session()), Some(a));
        e.execute("edit.select_none", &json!({})).unwrap();
        assert_eq!(edited_midi_clip(e.session()), Some(b), "and stays there");
    }

    /// After Undo a new clip can get the id of the one that went, and it was not chosen to stay.
    #[test]
    fn the_last_clip_undone_is_let_go() {
        let mut e = Engine::default();
        e.execute("track.new", &json!({"name": "A", "kind": "midi"})).unwrap();
        e.execute("midi.new_clip", &json!({"track": "A", "start": 0, "end": 96_000})).unwrap();
        e.execute("edit.select", &json!({"tracks": ["A"], "start": 0})).unwrap();
        e.execute("midi.follow_track", &json!({"on": false})).unwrap();
        assert!(held_clip(e.session()).is_some());
        e.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(edited_midi_clip(e.session()), None);
        assert_eq!(held_clip(e.session()), None);
    }

    #[test]
    fn a_length_is_neither_a_bar_nor_dotted_and_triplet_at_once() {
        for id in ["1 bar", "1/8.t", "1/8t."] {
            assert_eq!(MidiNoteLength::from_id(id), None, "{id}");
        }
    }

    #[test]
    fn selecting_another_clip_leaves_a_saved_session_clean() {
        let (mut e, a, b) = two_tracks();
        e.execute("midi.follow_track", &json!({"on": false})).unwrap();
        e.mark_clean();
        for id in [b, a] {
            e.execute("edit.select", &json!({"clips": [id]})).unwrap();
            assert_eq!(held_clip(e.session()), Some(id));
            assert!(!e.is_dirty(), "the clip kept is navigation, as the selection is");
        }
        e.execute("midi.follow_track", &json!({"on": true})).unwrap();
        assert!(e.is_dirty(), "the setting itself is saved");
    }

    #[test]
    fn undo_and_redo_keep_the_settings() {
        let (mut e, a, _) = two_tracks();
        e.execute("midi.note_add", &json!({"clip": a, "pitch": 60})).unwrap();
        let set = [
            ("midi.note_color", json!({"by": "pitch"})),
            ("midi.note_length", json!({"length": "1/2"})),
            ("midi.quantize_settings", json!({"strength": 40, "swing": 20})),
            ("midi.follow_track", json!({"on": false})),
        ]
        .map(|(cmd, p)| (cmd, e.execute(cmd, &p).unwrap()));
        for step in ["edit.undo", "edit.redo"] {
            e.execute(step, &json!({})).unwrap();
            for (cmd, was) in &set {
                assert_eq!(&e.execute(cmd, &json!({})).unwrap(), was, "{step} {cmd}");
            }
        }
    }
}
