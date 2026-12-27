//! The MIDI Editor's key, chords, humanizing and grooves.

use super::{CommandSpec, always, bad, clip_id, str_param};
use crate::{Engine, Result, cmd};
use serde_json::{Value, json};
use soundcraft_midi::feel::{GROOVE_STEPS, GROOVES, Groove, Humanize, humanize};
use soundcraft_midi::harmony::{Key, SCALES};
use soundcraft_midi::{Note, Sequence, is_muted, set_muted};
use soundcraft_model::{ClipContent, ClipId, Session};
use soundcraft_time::TICKS_PER_QUARTER;

pub(crate) const ROOT_KEY: &str = "midi.editor_scale.root";
pub(crate) const SCALE_KEY: &str = "midi.editor_scale.scale";
pub(crate) const HOLD_KEY: &str = "midi.editor_scale.hold";
const GROOVE_KEY: &str = "midi.groove";

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(noundo "midi.editor_scale", "MIDI Editor Key", [], None, "{root?: 0-11 (0 = C), scale?: major|minor|harmonic_minor|melodic_minor|major_pentatonic|minor_pentatonic|blues|dorian|phrygian|lydian|mixolydian|locrian|phrygian_dominant|hungarian_minor|whole_tone|diminished|none, hold?: bool (notes drawn or moved in the editor stay in the key)} → {root, scale, hold}", always, editor_scale),
        cmd!(
            "midi.notes_to_scale",
            "Move Notes into the Key",
            [],
            None,
            "{clip, indices: [n], root?, scale?} (default: the editor's key) — each note goes to the nearest pitch of the key → {indices, changed}",
            always,
            to_scale
        ),
        cmd!(
            "midi.chord_add",
            "Add Chord",
            [],
            None,
            "{clip, pitches: [0-127], start_ticks, length_ticks, velocity?: 100} → {indices}",
            always,
            chord_add
        ),
        cmd!(
            "midi.notes_mute",
            "Mute Notes",
            [],
            None,
            "{clip, indices: [n], muted?: bool (default: mute them, or let them play when all are muted)} — a muted note stays in its place but isn't played, bounced or exported → {indices, changed, muted}",
            always,
            notes_mute
        ),
        cmd!(
            "midi.notes_humanize",
            "Humanize Notes",
            [],
            None,
            "{clip, indices: [n], ticks?: 0-240, velocity?: 0-64, length?: 0-90 (per cent), seed?: n} — random changes of up to that much each way → {indices}",
            always,
            notes_humanize
        ),
        cmd!(
            "midi.notes_groove",
            "Apply Groove",
            [],
            None,
            "{clip, indices: [n], groove: swing8_light|swing8|swing8_triplet|swing16_light|swing16|swing16_hard|laid_back|pushed|accents|own (the one midi.groove_take kept), timing?: 0-100 (100), accents?: 0-100 (0)} → {indices}",
            always,
            notes_groove
        ),
        cmd!(
            "midi.groove_take",
            "Take Groove from Notes",
            [],
            None,
            "{clip, indices?: [n] (default: all)} — keeps how the notes are placed and accented in the session, for midi.notes_groove's `own`",
            always,
            groove_take
        ),
    ]
}

/// The key the MIDI Editor shows, if one is chosen.
pub fn midi_editor_key(s: &Session) -> Option<Key> {
    let scale = *SCALES.get((s.edit.value(SCALE_KEY, 0.0) as usize).checked_sub(1)?)?;
    Some(Key { root: (s.edit.value(ROOT_KEY, 0.0) as u8).min(11), scale })
}

/// The root chosen, also while no scale is.
pub fn midi_editor_root(s: &Session) -> u8 {
    (s.edit.value(ROOT_KEY, 0.0) as u8).min(11)
}

/// The key that notes drawn or moved in the editor stay in, if they do.
pub fn midi_editor_held_key(s: &Session) -> Option<Key> {
    midi_editor_key(s).filter(|_| s.edit.value(HOLD_KEY, 0.0) > 0.5)
}

/// Whether the session keeps a groove taken from notes.
pub fn midi_has_own_groove(s: &Session) -> bool {
    s.edit.values.contains_key(&format!("{GROOVE_KEY}.offset.0"))
}

fn root_param(p: &Value, cmd: &str) -> Result<Option<u8>> {
    match p.get("root") {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v.as_u64().and_then(|r| u8::try_from(r).ok()).filter(|r| *r < 12).map(Some).ok_or_else(|| bad(cmd, "`root` must be 0-11")),
    }
}

/// The place in [`SCALES`] of `scale`, from 1; 0 for `none`.
fn scale_param(p: &Value, cmd: &str) -> Result<Option<usize>> {
    match str_param(p, "scale") {
        None => Ok(None),
        Some("none") => Ok(Some(0)),
        Some(id) => SCALES.iter().position(|s| s.id == id).map(|i| Some(i + 1)).ok_or_else(|| bad(cmd, "unknown scale")),
    }
}

fn editor_scale(e: &mut Engine, p: &Value) -> Result<Value> {
    const ID: &str = "midi.editor_scale";
    let (root, scale) = (root_param(p, ID)?, scale_param(p, ID)?);
    let hold = p.get("hold").and_then(Value::as_bool);
    let new = [(ROOT_KEY, root.map(f64::from)), (SCALE_KEY, scale.map(|s| s as f64)), (HOLD_KEY, hold.map(|h| f64::from(u8::from(h))))];
    for (key, value) in new {
        if let Some(v) = value.filter(|v| e.session().edit.value(key, 0.0) != *v) {
            e.session_mut().edit.values.insert(key.to_string(), v);
        }
    }
    let s = e.session();
    Ok(json!({
        "root": midi_editor_root(s),
        "scale": midi_editor_key(s).map_or("none", |k| k.scale.id),
        "hold": s.edit.value(HOLD_KEY, 0.0) > 0.5,
    }))
}

/// The clip's sequence to work on, and which of its notes are named.
fn named(e: &Engine, p: &Value, cmd: &str) -> Result<(ClipId, Sequence, Vec<bool>)> {
    let id = clip_id(p, cmd)?;
    let seq = match e.session().find_clip(id).map(|(_, c)| &c.content) {
        Some(ClipContent::Midi { sequence }) => sequence.clone(),
        Some(_) => return Err(bad(cmd, "not a MIDI clip")),
        None => return Err(bad(cmd, "no such clip")),
    };
    let indices: Vec<usize> =
        p.get("indices").and_then(|v| serde_json::from_value(v.clone()).ok()).ok_or_else(|| bad(cmd, "`indices` must be a list of note numbers"))?;
    let mut on = vec![false; seq.notes.len()];
    for i in indices {
        if let Some(slot) = on.get_mut(i) {
            *slot = true;
        }
    }
    Ok((id, seq, on))
}

/// Changes the named notes together with `f`, which may not add or drop any. Says where they are then.
fn change(e: &mut Engine, id: ClipId, mut seq: Sequence, on: &[bool], f: impl FnOnce(&mut [Note])) -> Value {
    let before = seq.notes.clone();
    let mut notes: Vec<Note> = seq.notes.iter().zip(on).filter(|(_, on)| **on).map(|(n, _)| *n).collect();
    f(&mut notes);
    for (slot, n) in seq.notes.iter_mut().zip(on).filter(|(_, on)| **on).map(|(s, _)| s).zip(notes) {
        *slot = n;
    }
    let changed = before.iter().zip(&seq.notes).filter(|(a, b)| a != b).count();
    if changed == 0 {
        let same: Vec<usize> = on.iter().enumerate().filter(|(_, on)| **on).map(|(i, _)| i).collect();
        return json!({"indices": same, "changed": 0});
    }
    super::midi::pressure_follows(&mut seq.ctrls, &before, &seq.notes, false);
    let new_of = super::midi::sort_tracked(&mut seq);
    let mut indices: Vec<usize> = new_of.iter().zip(on).filter(|(_, on)| **on).map(|(i, _)| *i).collect();
    indices.sort_unstable();
    if let Some(ClipContent::Midi { sequence }) = e.session_mut().find_clip_mut(id).map(|c| &mut c.content) {
        *sequence = seq;
    }
    json!({"indices": indices, "changed": changed, "note_map": [super::midi::note_map(id, new_of.into_iter().map(Some))]})
}

fn to_scale(e: &mut Engine, p: &Value) -> Result<Value> {
    const ID: &str = "midi.notes_to_scale";
    let (id, seq, on) = named(e, p, ID)?;
    let own = midi_editor_key(e.session());
    let scale = match scale_param(p, ID)? {
        Some(0) => None,
        Some(i) => SCALES.get(i - 1).copied(),
        None => own.map(|k| k.scale),
    };
    let scale = scale.ok_or_else(|| bad(ID, "choose a scale first"))?;
    let key = Key { root: root_param(p, ID)?.unwrap_or_else(|| midi_editor_root(e.session())), scale };
    Ok(change(e, id, seq, &on, |notes| notes.iter_mut().for_each(|n| n.pitch = key.snap(n.pitch, 0))))
}

fn notes_mute(e: &mut Engine, p: &Value) -> Result<Value> {
    let (id, seq, on) = named(e, p, "midi.notes_mute")?;
    let all_muted = seq.notes.iter().zip(&on).filter(|(_, on)| **on).all(|(n, _)| is_muted(n));
    let muted = p.get("muted").and_then(Value::as_bool).unwrap_or(!all_muted);
    let mut reply = change(e, id, seq, &on, |notes| notes.iter_mut().for_each(|n| set_muted(n, muted)));
    reply["muted"] = json!(muted);
    Ok(reply)
}

fn chord_add(e: &mut Engine, p: &Value) -> Result<Value> {
    const ID: &str = "midi.chord_add";
    let mut all = p.clone();
    all["indices"] = json!([]);
    let (id, mut seq, _) = named(e, &all, ID)?;
    let pitches: Vec<u8> = p
        .get("pitches")
        .and_then(|v| serde_json::from_value::<Vec<u8>>(v.clone()).ok())
        .filter(|v| (1..=24).contains(&v.len()) && v.iter().all(|p| *p <= 127))
        .ok_or_else(|| bad(ID, "`pitches` must be 1 to 24 pitches, 0-127"))?;
    let whole = |key: &str| p.get(key).and_then(Value::as_i64);
    let start = whole("start_ticks").filter(|t| *t >= 0).ok_or_else(|| bad(ID, "`start_ticks` must be 0 or more"))?;
    let length = whole("length_ticks").filter(|t| *t >= 1).ok_or_else(|| bad(ID, "`length_ticks` must be 1 or more"))?;
    let velocity = whole("velocity").unwrap_or(100).clamp(1, 127) as u8;
    let channel = seq.notes.first().map_or(0, |n| n.channel);
    let old = seq.notes.len();
    seq.notes.extend(pitches.iter().map(|pitch| Note { pitch: *pitch, velocity, release_velocity: 64, channel, start, length }));
    let new_of = super::midi::sort_tracked(&mut seq);
    let mut indices: Vec<usize> = new_of.iter().skip(old).copied().collect();
    indices.sort_unstable();
    if let Some(ClipContent::Midi { sequence }) = e.session_mut().find_clip_mut(id).map(|c| &mut c.content) {
        *sequence = seq;
    }
    Ok(json!({"indices": indices, "note_map": [super::midi::note_map(id, new_of.into_iter().take(old).map(Some))]}))
}

fn amount(p: &Value, key: &str, default: i64, most: i64, cmd: &str) -> Result<i64> {
    match p.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(v) => v.as_i64().filter(|x| (0..=most).contains(x)).ok_or_else(|| bad(cmd, format!("`{key}` must be 0 to {most}"))),
    }
}

/// The last tick a note of the clip can start on, for the notes that did before.
fn keep_in(notes: &mut [Note], before: &[Note], len: i64) {
    for (n, was) in notes.iter_mut().zip(before).filter(|(n, was)| was.start < len && n.start >= len) {
        n.start = was.start;
    }
}

/// The clip's first tick in the session, and its length in ticks.
fn place(s: &Session, id: ClipId) -> (i64, i64) {
    let ticks = |at| s.tempo.samples_to_ticks(at, s.sample_rate);
    s.find_clip(id).map_or((0, i64::MAX), |(_, c)| (ticks(c.start), ticks(c.end()).saturating_sub(ticks(c.start))))
}

fn notes_humanize(e: &mut Engine, p: &Value) -> Result<Value> {
    const ID: &str = "midi.notes_humanize";
    let by = Humanize {
        ticks: amount(p, "ticks", 0, 240, ID)?,
        velocity: amount(p, "velocity", 0, 64, ID)? as u8,
        length: amount(p, "length", 0, 90, ID)? as u8,
    };
    let (id, seq, on) = named(e, p, ID)?;
    // Without a seed each time is another one, and the same notes still give the same result.
    let of_notes = |n: &Note| (n.start as u64).wrapping_mul(31).wrapping_add(u64::from(n.velocity)).wrapping_add(n.length as u64);
    let seed = p
        .get("seed")
        .and_then(Value::as_u64)
        .unwrap_or_else(|| seq.notes.iter().map(of_notes).fold(17, |a, b| a.wrapping_mul(1_099_511).wrapping_add(b)));
    let (_, len) = place(e.session(), id);
    Ok(change(e, id, seq, &on, |notes| {
        let before = notes.to_vec();
        humanize(notes, by, seed);
        keep_in(notes, &before, len);
    }))
}

/// A note's ticks since the bar it is in began.
fn into_bar(s: &Session, base: i64) -> impl Fn(&Note) -> i64 + use<> {
    let tempo = s.tempo.clone();
    move |n| {
        // A note just ahead of a bar line belongs to that bar.
        let at = base.saturating_add(n.start);
        let bar = tempo.bar_beat_at_tick(at.saturating_add(TICKS_PER_QUARTER / 8)).bar;
        at.saturating_sub(tempo.bar_start_tick(bar))
    }
}

fn own_groove(s: &Session) -> Option<Groove> {
    if !midi_has_own_groove(s) {
        return None;
    }
    let value = |what: &str, i: usize, rest: f64| s.edit.value(&format!("{GROOVE_KEY}.{what}.{i}"), rest);
    Some(Groove {
        offset: std::array::from_fn(|i| value("offset", i, 0.0).clamp(-120.0, 120.0) as i64),
        accent: std::array::from_fn(|i| value("accent", i, 1.0).clamp(0.25, 4.0)),
    })
}

fn notes_groove(e: &mut Engine, p: &Value) -> Result<Value> {
    const ID: &str = "midi.notes_groove";
    let groove = match str_param(p, "groove") {
        Some("own") => own_groove(e.session()).ok_or_else(|| bad(ID, "take a groove from notes first"))?,
        Some(g) if GROOVES.iter().any(|(id, _)| *id == g) => Groove::of(g).ok_or_else(|| bad(ID, "unknown groove"))?,
        _ => return Err(bad(ID, "unknown groove")),
    };
    let timing = amount(p, "timing", 100, 100, ID)? as f64 / 100.0;
    let accents = amount(p, "accents", 0, 100, ID)? as f64 / 100.0;
    let (id, seq, on) = named(e, p, ID)?;
    let (base, len) = place(e.session(), id);
    let at = into_bar(e.session(), base);
    Ok(change(e, id, seq, &on, |notes| {
        let before = notes.to_vec();
        groove.apply(notes, timing, accents, at);
        keep_in(notes, &before, len);
    }))
}

fn groove_take(e: &mut Engine, p: &Value) -> Result<Value> {
    const ID: &str = "midi.groove_take";
    let mut all = p.clone();
    let every = p.get("indices").is_none_or(Value::is_null);
    if every {
        all["indices"] = json!([]);
    }
    let (id, seq, on) = named(e, &all, ID)?;
    let notes: Vec<Note> = seq.notes.iter().zip(&on).filter(|(_, on)| every || **on).map(|(n, _)| *n).collect();
    let (base, _) = place(e.session(), id);
    let groove = Groove::from_notes(&notes, into_bar(e.session(), base)).ok_or_else(|| bad(ID, "there are no notes to take a groove from"))?;
    let values = &mut e.session_mut().edit.values;
    for i in 0..GROOVE_STEPS {
        values.insert(format!("{GROOVE_KEY}.offset.{i}"), groove.offset.get(i).map_or(0.0, |o| *o as f64));
        values.insert(format!("{GROOVE_KEY}.accent.{i}"), groove.accent.get(i).copied().unwrap_or(1.0));
    }
    Ok(json!({"offsets": groove.offset, "accents": groove.accent}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use soundcraft_model::{ChannelFormat, TrackKind};

    fn clip(notes: &[(u8, i64)]) -> (Engine, u64) {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
        // From the second bar on, so a bar is counted from the session's bars.
        let clip = e.execute("midi.new_clip", &json!({"track": t.0, "start": 96_000, "end": 288_000})).unwrap()["clip"].as_u64().unwrap();
        for (pitch, start) in notes {
            e.execute("midi.note_add", &json!({"clip": clip, "pitch": pitch, "start_ticks": start, "length_ticks": 200, "velocity": 90})).unwrap();
        }
        (e, clip)
    }

    fn notes(e: &Engine, clip: u64) -> Vec<Note> {
        match e.session().find_clip(ClipId(clip)).map(|(_, c)| &c.content) {
            Some(ClipContent::Midi { sequence }) => sequence.notes.clone(),
            _ => Vec::new(),
        }
    }

    #[test]
    fn notes_go_into_the_editors_key() {
        let (mut e, clip) = clip(&[(60, 0), (61, 0), (66, 480)]);
        let p = json!({"clip": clip, "indices": [1, 2]});
        assert!(e.execute("midi.notes_to_scale", &p).unwrap_err().to_string().contains("choose a scale first"));
        let v = e.execute("midi.editor_scale", &json!({"root": 7, "scale": "major", "hold": true})).unwrap();
        assert_eq!(v, json!({"root": 7, "scale": "major", "hold": true}));
        e.execute("midi.notes_to_scale", &p).unwrap();
        assert_eq!(notes(&e, clip).iter().map(|n| n.pitch).collect::<Vec<_>>(), [60, 60, 66]);
        e.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(notes(&e, clip)[1].pitch, 61);
        assert_eq!(midi_editor_key(e.session()).map(|k| (k.root, k.scale.id)), Some((7, "major")), "Undo leaves the key");
        e.execute("midi.editor_scale", &json!({"scale": "none"})).unwrap();
        assert_eq!(midi_editor_held_key(e.session()), None);
        assert!(e.execute("midi.editor_scale", &json!({"scale": "polka"})).is_err());
    }

    #[test]
    fn a_muted_note_stays_muted_through_edits_and_is_left_out_of_an_export() {
        let (mut e, clip) = clip(&[(60, 0), (64, 480)]);
        let p = json!({"clip": clip, "indices": [0]});
        assert_eq!(e.execute("midi.notes_mute", &p).unwrap()["muted"], true);
        e.execute("midi.notes_move", &json!({"clip": clip, "indices": [0], "ticks": 960})).unwrap();
        e.execute("midi.notes_set", &json!({"clip": clip, "indices": [1], "release_velocity": 9})).unwrap();
        let n = notes(&e, clip)[1];
        assert_eq!((n.pitch, is_muted(&n), soundcraft_midi::release_velocity(&n)), (60, true, 9));
        let file = soundcraft_midi::read_smf(&crate::io::export_midi(&e, None).unwrap()).unwrap();
        let out: Vec<u8> = file.tracks.iter().flat_map(|t| t.sequence.notes.iter().map(|n| n.pitch)).collect();
        assert_eq!(out, [64]);
        assert_eq!(e.execute("midi.notes_mute", &json!({"clip": clip, "indices": [1]})).unwrap()["muted"], false);
        assert!(notes(&e, clip).iter().all(|n| !is_muted(n)));
        // Saved and read back.
        e.execute("midi.notes_mute", &json!({"clip": clip, "indices": [0, 1]})).unwrap();
        let text = serde_json::to_string(e.session()).unwrap();
        let back: Session = serde_json::from_str(&text).unwrap();
        let ClipContent::Midi { sequence } = &back.find_clip(ClipId(clip)).unwrap().1.content else { panic!("a MIDI clip") };
        assert!(sequence.notes.iter().all(is_muted));
    }

    #[test]
    fn a_chord_is_one_step_and_says_where_its_notes_are() {
        let (mut e, clip) = clip(&[(60, 0), (62, 960)]);
        let v = e.execute("midi.chord_add", &json!({"clip": clip, "pitches": [64, 57, 60], "start_ticks": 480, "length_ticks": 300})).unwrap();
        assert_eq!(v["indices"], json!([1, 2, 3]));
        assert_eq!(notes(&e, clip).iter().map(|n| n.pitch).collect::<Vec<_>>(), [60, 57, 60, 64, 62]);
        e.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(notes(&e, clip).len(), 2);
    }

    #[test]
    fn a_groove_counts_from_the_sessions_bars_and_can_be_taken_from_a_clip() {
        let (mut e, played) = clip(&[(60, 0), (60, 500), (60, 960), (60, 1460)]);
        assert!(e.execute("midi.notes_groove", &json!({"clip": played, "indices": [0], "groove": "own"})).is_err());
        e.execute("midi.groove_take", &json!({"clip": played})).unwrap();
        for (i, start) in [(1, 480), (3, 1440)] {
            e.execute("midi.note_edit", &json!({"clip": played, "index": i, "start_ticks": start})).unwrap();
        }
        e.execute("midi.notes_groove", &json!({"clip": played, "indices": [0, 1, 2, 3], "groove": "own"})).unwrap();
        assert_eq!(notes(&e, played).iter().map(|n| n.start).collect::<Vec<_>>(), [0, 500, 960, 1460]);
    }

    #[test]
    fn humanize_changes_only_the_named_notes_and_keeps_them_in_the_clip() {
        let (mut e, clip) = clip(&[(60, 0), (62, 960), (64, 7679)]);
        for _ in 0..20 {
            e.execute("midi.notes_humanize", &json!({"clip": clip, "indices": [0, 2], "ticks": 40, "velocity": 20})).unwrap();
        }
        let n = notes(&e, clip);
        let still = n.iter().find(|n| n.pitch == 62).unwrap();
        assert_eq!((still.start, still.velocity), (960, 90));
        assert!(n.iter().all(|n| (0..7680).contains(&n.start)), "{n:?}");
        assert!(n.iter().any(|n| n.velocity != 90));
        assert!(e.execute("midi.notes_humanize", &json!({"clip": clip, "indices": [0], "ticks": 1000})).is_err());
    }
}
