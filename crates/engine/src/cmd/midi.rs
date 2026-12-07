//! MIDI note editing (MIDI Editor, pencil on MIDI tracks).
use super::{CommandSpec, always, bad, clip_id, has_tracks, i64_or, range_param, tracks_required};

use super::more_util::{set_text, text};
use crate::{Engine, Result, cmd};
use serde_json::{Value, json};
use soundcraft_midi::{KeyScale, Note, Scale, Sequence, parse_pitch_class};
use soundcraft_model::{Clip, ClipContent, ClipId, EditState, Session};
use soundcraft_time::{Samples, TICKS_PER_QUARTER};

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(query "midi.notes", "List MIDI Notes", [], None, "{clip}", always, notes),
        cmd!(
            "midi.new_clip",
            "New MIDI Clip",
            ["Clip"],
            None,
            "{track, start?, end?|length?} (default: the edit selection, or 1 bar)",
            has_tracks,
            new_clip
        ),
        cmd!(
            "midi.note_add",
            "Add Note",
            [],
            None,
            "{clip, pitch, start_ticks, length_ticks?: 480, velocity?: 100, channel?: 0, to_scale?: false} (to_scale: the nearest pitch in the MIDI Editor's scale)",
            always,
            note_add
        ),
        cmd!("midi.note_edit", "Edit Note", [], None, "{clip, index, pitch?, start_ticks?, length_ticks?, velocity?}", always, note_edit),
        cmd!("midi.note_delete", "Delete Notes", [], None, "{clip, indices: [n]}", always, note_delete),
        cmd!(
            "midi.notes_move",
            "Move Notes",
            [],
            None,
            "{clip, indices: [n], ticks?: 0, semitones?: 0 | scale_steps?: 0} (scale_steps: degrees of the MIDI Editor's scale)",
            always,
            notes_move
        ),
        cmd!(
            noundo "midi.scale",
            "MIDI Editor Scale",
            [],
            None,
            "{scale: 'follow'|'none'|'major'|'natural_minor'|…, root?: 'C'…'B' or 0–11} — rows the MIDI Editor highlights; 'follow' uses the session key at the edited clip's start",
            always,
            set_scale
        ),
        cmd!(
            noundo "midi.scale_snap",
            "Snap to Scale",
            [],
            None,
            "{on?: bool} (toggles when omitted) — notes added with the pencil, dragged or moved with Up/Down in the MIDI Editor stay in its scale",
            always,
            set_scale_snap
        ),
    ]
}

/// `edit.flags` text setting holding the MIDI Editor's scale: absent follows the session key.
const SCALE_SETTING: &str = "midi_editor.scale";

/// The scale the MIDI Editor highlights, as chosen by the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScaleChoice {
    /// Not chosen: use the session key at the edited clip's start.
    Follow,
    /// Highlighting turned off.
    Off,
    Fixed(KeyScale),
}

impl ScaleChoice {
    /// The scale to highlight for a clip starting at `at`.
    pub fn resolve(self, s: &Session, at: Samples) -> Option<KeyScale> {
        match self {
            ScaleChoice::Follow => session_key_at(s, at),
            ScaleChoice::Off => None,
            ScaleChoice::Fixed(k) => Some(k),
        }
    }
}

/// `edit.flags` flag: the MIDI Editor snaps new and moved notes to its scale.
pub(crate) const SCALE_SNAP: &str = "midi_editor.scale_snap";

/// Whether the MIDI Editor snaps new and moved notes to its scale (when it shows one).
pub fn midi_editor_scale_snap(s: &Session) -> bool {
    s.edit.flag(SCALE_SNAP)
}

/// The scale the MIDI Editor highlights for clip `id`, if any.
pub fn clip_scale(s: &Session, id: ClipId) -> Option<KeyScale> {
    let (_, c) = s.find_clip(id)?;
    midi_editor_scale(s).resolve(s, c.start)
}

/// The scale of clip `id` for a command that needs one.
fn scale_for(e: &Engine, id: ClipId, cmd: &str) -> Result<KeyScale> {
    clip_scale(e.session(), id).ok_or_else(|| bad(cmd, "the MIDI Editor highlights no scale for this clip; choose one with midi.scale"))
}

fn set_scale_snap(e: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "midi.scale_snap";
    let on = match p.get("on") {
        None | Some(Value::Null) => !midi_editor_scale_snap(e.session()),
        Some(v) => v.as_bool().ok_or_else(|| bad(CMD, "`on` must be true or false"))?,
    };
    e.session_mut().edit.set_flag(SCALE_SNAP, on);
    let choice = midi_editor_scale(e.session());
    let mut out = json!({"on": on, "scale": choice_text(choice)});
    if on && choice == ScaleChoice::Off {
        out["note"] = json!("no scale is highlighted, so notes are not snapped until one is chosen");
    }
    Ok(out)
}

/// The stored scale setting as it is, absent when following; Undo and Redo carry it over.
pub(crate) fn scale_setting(edit: &EditState) -> Option<String> {
    text(edit, SCALE_SETTING)
}

pub(crate) fn set_scale_setting(edit: &mut EditState, value: Option<&str>) {
    set_text(edit, SCALE_SETTING, value);
}

/// The MIDI Editor's scale choice. A saved value it can't read counts as not chosen.
pub fn midi_editor_scale(s: &Session) -> ScaleChoice {
    match text(&s.edit, SCALE_SETTING).as_deref() {
        None => ScaleChoice::Follow,
        Some("none") => ScaleChoice::Off,
        Some(v) => KeyScale::parse(v).map_or(ScaleChoice::Follow, ScaleChoice::Fixed),
    }
}

/// The session key in effect at `at`, if its text reads as a key ("D minor"); otherwise no key.
pub fn session_key_at(s: &Session, at: Samples) -> Option<KeyScale> {
    s.key_signatures.iter().rev().find(|(t, _)| *t <= at).and_then(|(_, k)| KeyScale::parse(k))
}

fn set_scale(e: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "midi.scale";
    let scale = p.get("scale").and_then(Value::as_str).ok_or_else(|| bad(CMD, "`scale` is required: follow, none or a scale id"))?;
    let root = match p.get("root") {
        None | Some(Value::Null) => None,
        Some(v) => Some(
            v.as_u64()
                .filter(|n| *n < 12)
                .and_then(|n| u8::try_from(n).ok())
                .or_else(|| v.as_str().and_then(parse_pitch_class))
                .ok_or_else(|| bad(CMD, "`root` must be a note name C to B or a number 0 to 11"))?,
        ),
    };
    let value = match scale {
        "follow" | "none" if root.is_some() => return Err(bad(CMD, format!("`root` does not apply to `{scale}`"))),
        "follow" => None,
        "none" => Some("none".to_string()),
        id => {
            let scale = Scale::from_id(id).ok_or_else(|| {
                let ids: Vec<_> = Scale::ALL.iter().map(|s| s.id()).collect();
                bad(CMD, format!("unknown scale `{id}`; use follow, none or one of {}", ids.join(", ")))
            })?;
            let root = root.unwrap_or(match midi_editor_scale(e.session()) {
                ScaleChoice::Fixed(k) => k.root,
                _ => 0,
            });
            Some(KeyScale::new(root, scale).storage())
        }
    };
    set_text(&mut e.session_mut().edit, SCALE_SETTING, value.as_deref());
    Ok(json!({"choice": choice_text(midi_editor_scale(e.session())), "scales": Scale::ALL.map(Scale::id)}))
}

fn choice_text(c: ScaleChoice) -> String {
    match c {
        ScaleChoice::Follow => "follow".into(),
        ScaleChoice::Off => "none".into(),
        ScaleChoice::Fixed(k) => k.storage(),
    }
}

fn seq_mut<'a>(e: &'a mut Engine, id: ClipId, cmd: &str) -> Result<&'a mut Sequence> {
    match e.session_mut().find_clip_mut(id).map(|c| &mut c.content) {
        Some(ClipContent::Midi { sequence }) => Ok(sequence),
        Some(_) => Err(bad(cmd, "not a MIDI clip")),
        None => Err(bad(cmd, "no such clip")),
    }
}

fn notes(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = clip_id(p, "midi.notes")?;
    match e.session().find_clip(id).map(|(_, c)| &c.content) {
        Some(ClipContent::Midi { sequence }) => Ok(json!({"notes": sequence.notes})),
        _ => Err(bad("midi.notes", "not a MIDI clip")),
    }
}

fn new_clip(e: &mut Engine, p: &Value) -> Result<Value> {
    let t = tracks_required(e, "midi.new_clip", p)?.first().copied().ok_or_else(|| bad("midi.new_clip", "no track"))?;
    if !e.session().track(t).is_some_and(|x| x.kind.is_midi()) {
        return Err(bad("midi.new_clip", "not a MIDI or instrument track"));
    }
    let mut r = range_param(e, "midi.new_clip", p)?;
    if r.is_empty() {
        let s = e.session();
        let bar = soundcraft_time::GridValue::Note { value: soundcraft_time::NoteValue::Bar, dotted: false, triplet: false };
        let start = bar.line_at_or_before(r.start, s.sample_rate, &s.tempo, s.frame_rate);
        r = soundcraft_time::Range::new(start, bar.next_line(start, s.sample_rate, &s.tempo, s.frame_rate));
    }
    let s = e.session_mut();
    let id = s.new_clip_id();
    let name = s.track(t).map(|x| x.name.clone()).unwrap_or_default();
    crate::edit::place_clip(s, t, Clip::midi(id, name, r.start, r.len(), Sequence::default()));
    Ok(json!({"clip": id, "start": r.start, "end": r.end}))
}

fn note_add(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = clip_id(p, "midi.note_add")?;
    let pitch = i64_or(p, "pitch", 60).clamp(0, 127);
    let pitch = match p.get("to_scale").and_then(Value::as_bool) {
        Some(true) => scale_for(e, id, "midi.note_add")?.clamp_midi(pitch),
        _ => pitch as u8,
    };
    let n = Note {
        pitch,
        velocity: i64_or(p, "velocity", 100).clamp(1, 127) as u8,
        release_velocity: 64,
        channel: i64_or(p, "channel", 0).clamp(0, 15) as u8,
        start: i64_or(p, "start_ticks", 0).max(0),
        length: i64_or(p, "length_ticks", TICKS_PER_QUARTER / 2).max(1),
    };
    let seq = seq_mut(e, id, "midi.note_add")?;
    seq.notes.push(n);
    seq.sort();
    let index = seq.notes.iter().position(|x| *x == n).unwrap_or(0);
    Ok(json!({"index": index, "notes": seq.notes.len()}))
}

fn note_edit(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = clip_id(p, "midi.note_edit")?;
    let idx = p.get("index").and_then(Value::as_u64).ok_or_else(|| bad("midi.note_edit", "`index` required"))? as usize;
    let seq = seq_mut(e, id, "midi.note_edit")?;
    let n = seq.notes.get_mut(idx).ok_or_else(|| bad("midi.note_edit", "index out of range"))?;
    if let Some(v) = p.get("pitch").and_then(Value::as_i64) {
        n.pitch = v.clamp(0, 127) as u8;
    }
    if let Some(v) = p.get("start_ticks").and_then(Value::as_i64) {
        n.start = v.max(0);
    }
    if let Some(v) = p.get("length_ticks").and_then(Value::as_i64) {
        n.length = v.max(1);
    }
    if let Some(v) = p.get("velocity").and_then(Value::as_i64) {
        n.velocity = v.clamp(1, 127) as u8;
    }
    let edited = *n;
    seq.sort();
    Ok(json!({"note": edited, "index": seq.notes.iter().position(|x| *x == edited)}))
}

fn indices(p: &Value) -> Vec<usize> {
    p.get("indices").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_u64).map(|x| x as usize).collect()).unwrap_or_default()
}

fn note_delete(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = clip_id(p, "midi.note_delete")?;
    let idx = indices(p);
    let seq = seq_mut(e, id, "midi.note_delete")?;
    let before = seq.notes.len();
    let mut i = 0;
    seq.notes.retain(|_| {
        let keep = !idx.contains(&i);
        i += 1;
        keep
    });
    Ok(json!({"deleted": before - seq.notes.len()}))
}

fn notes_move(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = clip_id(p, "midi.notes_move")?;
    let idx = indices(p);
    let dt = i64_or(p, "ticks", 0);
    let ds = i64_or(p, "semitones", 0);
    let steps = match p.get("scale_steps") {
        None | Some(Value::Null) => None,
        Some(_) if p.get("semitones").is_some_and(|v| !v.is_null()) => {
            return Err(bad("midi.notes_move", "give `semitones` or `scale_steps`, not both"));
        }
        Some(v) => {
            let n = v.as_i64().ok_or_else(|| bad("midi.notes_move", "`scale_steps` must be a whole number"))?;
            Some((scale_for(e, id, "midi.notes_move")?, n))
        }
    };
    let seq = seq_mut(e, id, "midi.notes_move")?;
    // Clamp the shared delta so the earliest selected note stops at tick 0 and the selection keeps its spacing.
    let earliest = seq.notes.iter().enumerate().filter(|(i, _)| idx.contains(i)).map(|(_, n)| n.start).min();
    let dt = match earliest {
        Some(m) => dt.max(0i64.saturating_sub(m).min(0)),
        None => dt,
    };
    for (i, n) in seq.notes.iter_mut().enumerate() {
        if idx.contains(&i) {
            n.start = n.start.saturating_add(dt).max(0);
            n.pitch = match steps {
                Some((k, steps)) => k.step_midi(n.pitch, steps),
                None => i64::from(n.pitch).saturating_add(ds).clamp(0, 127) as u8,
            };
        }
    }
    let moved: Vec<Note> = seq.notes.iter().enumerate().filter(|(i, _)| idx.contains(i)).map(|(_, n)| *n).collect();
    seq.sort();
    // Where the moved notes ended up after sorting, so the editor can keep them selected.
    let mut taken = vec![false; seq.notes.len()];
    let mut indices = Vec::with_capacity(moved.len());
    for m in &moved {
        if let Some(j) = seq.notes.iter().enumerate().position(|(j, n)| !taken[j] && n == m) {
            taken[j] = true;
            indices.push(j);
        }
    }
    indices.sort_unstable();
    Ok(json!({"moved": idx.len(), "indices": indices}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use soundcraft_model::{ChannelFormat, TrackKind};

    #[test]
    fn the_scale_choice_is_saved_and_can_follow_the_session_key_again() {
        let mut e = Engine::default();
        assert_eq!(midi_editor_scale(e.session()), ScaleChoice::Follow);
        let r = e.execute("midi.scale", &json!({"scale": "dorian", "root": "D"})).unwrap();
        assert_eq!(r["choice"], "D dorian");
        let dorian = ScaleChoice::Fixed(KeyScale::new(2, Scale::Dorian));
        let back = Session::from_json(&e.session().to_json().unwrap()).unwrap();
        assert_eq!(midi_editor_scale(&back), dorian, "the choice is saved with the session");
        // A new scale keeps the chosen root; a flat name picks the same root as its sharp.
        e.execute("midi.scale", &json!({"scale": "blues"})).unwrap();
        assert_eq!(midi_editor_scale(e.session()), ScaleChoice::Fixed(KeyScale::new(2, Scale::Blues)));
        e.execute("midi.scale", &json!({"scale": "major", "root": "Eb"})).unwrap();
        assert_eq!(midi_editor_scale(e.session()), ScaleChoice::Fixed(KeyScale::new(3, Scale::Major)));
        e.execute("midi.scale", &json!({"scale": "none"})).unwrap();
        assert_eq!(midi_editor_scale(e.session()), ScaleChoice::Off);
        e.execute("midi.scale", &json!({"scale": "follow"})).unwrap();
        assert_eq!(midi_editor_scale(e.session()), ScaleChoice::Follow);
    }

    #[test]
    fn undo_and_redo_keep_the_scale_choice() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
        e.execute("midi.new_clip", &json!({"track": t.0})).unwrap();
        e.execute("midi.scale", &json!({"scale": "dorian", "root": "D"})).unwrap();
        let dorian = ScaleChoice::Fixed(KeyScale::new(2, Scale::Dorian));
        assert!(e.undo());
        assert_eq!(midi_editor_scale(e.session()), dorian, "undoing an edit keeps the scale");
        e.execute("midi.scale", &json!({"scale": "follow"})).unwrap();
        assert!(e.redo());
        assert_eq!(midi_editor_scale(e.session()), ScaleChoice::Follow, "redoing an edit keeps following");
    }

    /// An engine with one MIDI clip holding C–E–G (60, 64, 67), in C major.
    fn c_major_chord() -> (Engine, u64) {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
        let clip = e.execute("midi.new_clip", &json!({"track": t.0})).unwrap()["clip"].as_u64().unwrap();
        for pitch in [60, 64, 67] {
            e.execute("midi.note_add", &json!({"clip": clip, "pitch": pitch, "start_ticks": 0})).unwrap();
        }
        e.execute("midi.scale", &json!({"scale": "major", "root": "C"})).unwrap();
        (e, clip)
    }

    fn pitches(e: &mut Engine, clip: u64) -> Vec<u64> {
        let r = e.execute("midi.notes", &json!({"clip": clip})).unwrap();
        r["notes"].as_array().unwrap().iter().map(|n| n["pitch"].as_u64().unwrap()).collect()
    }

    #[test]
    fn notes_move_by_scale_steps_and_keep_the_chord_in_key() {
        let (mut e, clip) = c_major_chord();
        e.execute("midi.notes_move", &json!({"clip": clip, "indices": [0, 1, 2], "scale_steps": 1})).unwrap();
        assert_eq!(pitches(&mut e, clip), [62, 65, 69], "C–E–G up one step is D–F–A");
        // Far past the top, each note stops at the highest C-major pitch in MIDI range (127, G).
        e.execute("midi.notes_move", &json!({"clip": clip, "indices": [0, 1, 2], "scale_steps": i64::MAX})).unwrap();
        assert_eq!(pitches(&mut e, clip), [127, 127, 127]);
    }

    #[test]
    fn a_move_of_zero_scale_steps_keeps_an_off_scale_pitch() {
        let (mut e, clip) = c_major_chord();
        e.execute("midi.note_add", &json!({"clip": clip, "pitch": 61, "start_ticks": 960})).unwrap();
        // A drag that only moves notes in time sends zero steps.
        e.execute("midi.notes_move", &json!({"clip": clip, "indices": [3], "ticks": 480, "scale_steps": 0})).unwrap();
        assert_eq!(pitches(&mut e, clip), [60, 64, 67, 61], "C♯ stays C♯");
    }

    #[test]
    fn scale_steps_without_a_scale_or_with_semitones_change_nothing() {
        let (mut e, clip) = c_major_chord();
        let both = json!({"clip": clip, "indices": [0], "semitones": 1, "scale_steps": 1});
        assert!(e.execute("midi.notes_move", &both).is_err());
        e.execute("midi.scale", &json!({"scale": "none"})).unwrap();
        assert!(e.execute("midi.notes_move", &json!({"clip": clip, "indices": [0], "scale_steps": 1})).is_err());
        assert!(e.execute("midi.note_add", &json!({"clip": clip, "pitch": 61, "to_scale": true})).is_err());
        assert_eq!(pitches(&mut e, clip), [60, 64, 67]);
    }

    #[test]
    fn a_note_added_to_the_scale_takes_the_nearest_scale_pitch() {
        let (mut e, clip) = c_major_chord();
        e.execute("midi.note_add", &json!({"clip": clip, "pitch": 70, "start_ticks": 960, "to_scale": true})).unwrap();
        assert_eq!(pitches(&mut e, clip), [60, 64, 67, 69], "B♭ is between A and B: the lower one");
        // Following the session key works the same way.
        e.execute("event.add_key_change", &json!({"key": "D major", "at": 0})).unwrap();
        e.execute("midi.scale", &json!({"scale": "follow"})).unwrap();
        e.execute("midi.note_add", &json!({"clip": clip, "pitch": 65, "start_ticks": 1920, "to_scale": true})).unwrap();
        assert_eq!(pitches(&mut e, clip), [60, 64, 67, 69, 64], "F is between E and F♯ in D major: the lower one");
    }

    #[test]
    fn snap_to_scale_is_saved_and_kept_by_undo() {
        let (mut e, clip) = c_major_chord();
        assert!(!midi_editor_scale_snap(e.session()));
        e.execute("midi.scale_snap", &json!({})).unwrap();
        assert!(midi_editor_scale_snap(e.session()));
        let back = Session::from_json(&e.session().to_json().unwrap()).unwrap();
        assert!(midi_editor_scale_snap(&back), "saved with the session");
        e.execute("midi.notes_move", &json!({"clip": clip, "indices": [0], "semitones": 2})).unwrap();
        assert!(e.undo());
        assert!(midi_editor_scale_snap(e.session()), "undoing an edit keeps Snap to Scale");
        let r = e.execute("midi.scale", &json!({"scale": "none"})).unwrap();
        assert_eq!(r["choice"], "none");
        let r = e.execute("midi.scale_snap", &json!({"on": true})).unwrap();
        assert!(r["note"].is_string(), "turning it on with no scale says it has no effect");
        assert!(e.execute("midi.scale_snap", &json!({"on": "yes"})).is_err());
    }

    #[test]
    fn a_bad_scale_or_root_changes_nothing() {
        let mut e = Engine::default();
        e.execute("midi.scale", &json!({"scale": "lydian", "root": 5})).unwrap();
        let before = e.session().edit.flags.clone();
        for p in [
            json!({}),
            json!({"scale": "klezmer"}),
            json!({"scale": "major", "root": "H"}),
            json!({"scale": "major", "root": 12}),
            json!({"scale": "none", "root": "C"}),
        ] {
            assert!(e.execute("midi.scale", &p).is_err(), "{p}");
            assert_eq!(e.session().edit.flags, before, "{p}");
        }
    }

    #[test]
    fn following_uses_the_key_in_effect_and_ignores_unreadable_keys() {
        let mut e = Engine::default();
        e.execute("event.add_key_change", &json!({"key": "D minor", "at": 0})).unwrap();
        e.execute("event.add_key_change", &json!({"key": "my own key", "at": 48000})).unwrap();
        e.execute("event.add_key_change", &json!({"key": "Bb major", "at": 96000})).unwrap();
        let s = e.session();
        assert_eq!(session_key_at(s, 47999), Some(KeyScale::new(2, Scale::NaturalMinor)));
        assert_eq!(session_key_at(s, 48000), None, "unreadable key text is no key");
        assert_eq!(ScaleChoice::Follow.resolve(s, 96000), Some(KeyScale::new(10, Scale::Major)));
        assert_eq!(ScaleChoice::Off.resolve(s, 96000), None);
    }

    #[test]
    fn create_clip_add_edit_move_delete() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
        let r = e.execute("midi.new_clip", &json!({"track": t.0})).unwrap();
        let clip = r["clip"].as_u64().unwrap();
        e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": 0})).unwrap();
        e.execute("midi.note_add", &json!({"clip": clip, "pitch": 64, "start_ticks": 480})).unwrap();
        e.execute("midi.note_edit", &json!({"clip": clip, "index": 0, "velocity": 30})).unwrap();
        e.execute("midi.notes_move", &json!({"clip": clip, "indices": [1], "semitones": 3})).unwrap();
        let n = e.execute("midi.notes", &json!({"clip": clip})).unwrap();
        assert_eq!(n["notes"][0]["velocity"], 30);
        assert_eq!(n["notes"][1]["pitch"], 67);
        e.execute("midi.note_delete", &json!({"clip": clip, "indices": [0]})).unwrap();
        assert_eq!(e.execute("midi.notes", &json!({"clip": clip})).unwrap()["notes"].as_array().map(Vec::len), Some(1));
        assert!(e.execute("midi.note_edit", &json!({"clip": clip, "index": 99})).is_err());
    }

    #[test]
    fn notes_move_left_past_zero_keeps_spacing() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
        let r = e.execute("midi.new_clip", &json!({"track": t.0})).unwrap();
        let clip = r["clip"].as_u64().unwrap();
        for s in [100, 200, 300] {
            e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": s})).unwrap();
        }
        e.execute("midi.notes_move", &json!({"clip": clip, "indices": [0, 1], "ticks": -150})).unwrap();
        let n = e.execute("midi.notes", &json!({"clip": clip})).unwrap();
        let starts: Vec<i64> = n["notes"].as_array().unwrap().iter().map(|x| x["start"].as_i64().unwrap()).collect();
        assert_eq!(starts, [0, 100, 300]);
    }

    #[test]
    fn notes_move_without_left_overflow_does_not_shift_selection() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
        let clip = e.execute("midi.new_clip", &json!({"track": t.0})).unwrap()["clip"].as_u64().unwrap();
        for s in [0, 100] {
            e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": s})).unwrap();
        }
        seq_mut(&mut e, ClipId(clip), "test").unwrap().notes[0].start = -50;
        e.execute("midi.notes_move", &json!({"clip": clip, "indices": [0, 1], "ticks": 0})).unwrap();
        let n = e.execute("midi.notes", &json!({"clip": clip})).unwrap();
        let starts: Vec<i64> = n["notes"].as_array().unwrap().iter().map(|x| x["start"].as_i64().unwrap()).collect();
        assert_eq!(starts, [0, 100]);
    }

    #[test]
    fn notes_move_huge_params_do_not_overflow() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
        let r = e.execute("midi.new_clip", &json!({"track": t.0})).unwrap();
        let clip = r["clip"].as_u64().unwrap();
        e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": 480})).unwrap();
        e.execute("midi.notes_move", &json!({"clip": clip, "indices": [0], "ticks": i64::MAX})).unwrap();
        let n = e.execute("midi.notes", &json!({"clip": clip})).unwrap();
        assert_eq!(n["notes"][0]["start"], i64::MAX);
        e.execute("midi.notes_move", &json!({"clip": clip, "indices": [0], "semitones": i64::MAX})).unwrap();
        let n = e.execute("midi.notes", &json!({"clip": clip})).unwrap();
        assert_eq!(n["notes"][0]["pitch"], 127);
    }

    #[test]
    fn notes_move_reports_where_the_moved_notes_went() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
        let clip = e.execute("midi.new_clip", &json!({"track": t.0})).unwrap()["clip"].as_u64().unwrap();
        for start in [0, 480, 960] {
            e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": start})).unwrap();
        }
        let r = e.execute("midi.notes_move", &json!({"clip": clip, "indices": [0], "ticks": 720})).unwrap();
        assert_eq!(r["indices"], json!([1]));
        let notes = e.execute("midi.notes", &json!({"clip": clip})).unwrap();
        assert_eq!(notes["notes"][1]["start"], 720);
    }

    #[test]
    fn rejects_audio_tracks() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        assert!(e.execute("midi.new_clip", &json!({"track": t.0})).is_err());
    }
}
