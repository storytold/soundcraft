//! The drum grid of the MIDI Editor: a track's drums, one row per pitch, each with a name, a velocity, a grid, a mute and a
//! solo of its own, and hits written together.
//!
//! They are kept in the session's edit settings: numbers in `values`, a name as a flag `drum.<track>.name.<pitch>=<name>`,
//! and the mutes and solos as words of 32 pitches, which playback reads ([`soundcraft_mix::silenced_pitches`]).

use super::{CommandSpec, always, bad, clip_id, str_param, track_param};
use crate::{Engine, Result, cmd};
use serde_json::{Value, json};
use soundcraft_midi::Note;
use soundcraft_model::{ClipContent, Session, TrackId};

/// The rows of a track with no notes yet: a basic General MIDI kit.
const KIT: [u8; 12] = [36, 37, 38, 39, 41, 42, 44, 45, 46, 49, 50, 51];
/// The most characters a drum's name keeps.
const NAME_LEN: usize = 40;
const MOST_HITS: usize = 4096;

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(
            "midi.drum_row",
            "Set Drum",
            [],
            None,
            "{track, pitch: 0-127, name?: string (empty: the General MIDI name), velocity?: 1-127 (new hits), grid?: ticks (0: the editor's grid), mute?: bool, solo?: bool, shown?: bool (a row with notes always is)} → {pitch, name, velocity, grid, mute, solo, shown}",
            always,
            drum_row
        ),
        cmd!(
            "midi.hits_add",
            "Add Drum Hits",
            [],
            None,
            "{clip, pitch, starts: [ticks], length_ticks, velocity?: 100} — leaves out a start where that pitch has a note → {indices}",
            always,
            hits_add
        ),
    ]
}

/// A row of the drum grid.
#[derive(Debug, Clone, PartialEq)]
pub struct Drum {
    pub pitch: u8,
    /// The name given to it, if any.
    pub name: Option<String>,
    pub velocity: u8,
    /// Its own grid in ticks; 0 for the editor's.
    pub grid: i64,
    pub mute: bool,
    pub solo: bool,
}

fn key(track: TrackId, what: &str, pitch: u8) -> String {
    format!("drum.{}.{what}.{pitch}", track.0)
}

fn mask(s: &Session, track: TrackId, what: &str, pitch: u8) -> bool {
    let word = s.edit.value(&key(track, what, pitch / 32), 0.0).clamp(0.0, f64::from(u32::MAX)) as u32;
    word >> (pitch % 32) & 1 == 1
}

fn name_of(s: &Session, track: TrackId, pitch: u8) -> Option<String> {
    let start = format!("{}=", key(track, "name", pitch));
    s.edit.flags.range(start.clone()..).next().and_then(|f| f.strip_prefix(&start)).map(str::to_string)
}

fn drum(s: &Session, track: TrackId, pitch: u8) -> Drum {
    Drum {
        pitch,
        name: name_of(s, track, pitch),
        velocity: s.edit.value(&key(track, "velocity", pitch), 100.0).clamp(1.0, 127.0) as u8,
        grid: s.edit.value(&key(track, "grid", pitch), 0.0).clamp(0.0, 1e6) as i64,
        mute: mask(s, track, "mute", pitch),
        solo: mask(s, track, "solo", pitch),
    }
}

/// The rows of `track`'s drum grid from the highest pitch down: a basic kit and the drums added, less those hidden, and
/// every pitch in `used`.
pub fn midi_drum_rows(s: &Session, track: TrackId, used: &[Note]) -> Vec<Drum> {
    let used = used.iter().fold(0u128, |m, n| m | 1 << n.pitch.min(127));
    let shown = |p: &u8| used >> *p & 1 == 1 || s.edit.value(&key(track, "shown", *p), f64::from(u8::from(KIT.contains(p)))) > 0.5;
    (0..=127u8).rev().filter(shown).map(|p| drum(s, track, p)).collect()
}

fn pitch_param(p: &Value, cmd: &str) -> Result<u8> {
    p.get("pitch").and_then(Value::as_u64).and_then(|v| u8::try_from(v).ok()).filter(|v| *v <= 127).ok_or_else(|| bad(cmd, "`pitch` must be 0-127"))
}

fn drum_row(e: &mut Engine, p: &Value) -> Result<Value> {
    const ID: &str = "midi.drum_row";
    let track = track_param(e, ID, p, "track")?.ok_or_else(|| bad(ID, "`track` required"))?;
    if !e.session().track(track).is_some_and(|t| t.kind.is_midi()) {
        return Err(bad(ID, "not a MIDI or instrument track"));
    }
    let pitch = pitch_param(p, ID)?;
    let number = |name: &str, min: i64, max: i64| match p.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v.as_i64().filter(|x| (min..=max).contains(x)).map(Some).ok_or_else(|| bad(ID, format!("`{name}` must be {min} to {max}"))),
    };
    let velocity = number("velocity", 1, 127)?;
    let grid = number("grid", 0, 15_360)?;
    let flag = |name: &str| p.get(name).and_then(Value::as_bool);
    let mut new: Vec<(String, f64)> = Vec::new();
    new.extend(velocity.map(|v| (key(track, "velocity", pitch), v as f64)));
    new.extend(grid.map(|v| (key(track, "grid", pitch), v as f64)));
    new.extend(flag("shown").map(|v| (key(track, "shown", pitch), f64::from(u8::from(v)))));
    for what in ["mute", "solo"] {
        if let Some(on) = flag(what) {
            let word = key(track, what, pitch / 32);
            let bit = 1u32 << (pitch % 32);
            let old = e.session().edit.value(&word, 0.0).clamp(0.0, f64::from(u32::MAX)) as u32;
            new.push((word, f64::from(if on { old | bit } else { old & !bit })));
        }
    }
    let name = str_param(p, "name").map(|n| n.trim().chars().filter(|c| !c.is_control()).take(NAME_LEN).collect::<String>());
    let was = name_of(e.session(), track, pitch);
    let renamed = name.as_ref().is_some_and(|n| *n != was.clone().unwrap_or_default());
    // Only what is another value makes an undo step.
    new.retain(|(k, v)| e.session().edit.values.get(k) != Some(v));
    if renamed || !new.is_empty() {
        let edit = &mut e.session_mut().edit;
        edit.values.extend(new);
        if renamed {
            let start = format!("{}=", key(track, "name", pitch));
            edit.flags.retain(|f| !f.starts_with(&start));
            if let Some(n) = name.filter(|n| !n.is_empty()) {
                edit.flags.insert(format!("{start}{n}"));
            }
        }
    }
    let s = e.session();
    let d = drum(s, track, pitch);
    let shown = s.edit.value(&key(track, "shown", pitch), f64::from(u8::from(KIT.contains(&pitch)))) > 0.5;
    Ok(json!({"pitch": pitch, "name": d.name, "velocity": d.velocity, "grid": d.grid, "mute": d.mute, "solo": d.solo, "shown": shown}))
}

fn hits_add(e: &mut Engine, p: &Value) -> Result<Value> {
    const ID: &str = "midi.hits_add";
    let id = clip_id(p, ID)?;
    let pitch = pitch_param(p, ID)?;
    let whole = |key: &str| p.get(key).and_then(Value::as_i64);
    let length = whole("length_ticks").filter(|t| *t >= 1).ok_or_else(|| bad(ID, "`length_ticks` must be 1 or more"))?;
    let velocity = whole("velocity").unwrap_or(100).clamp(1, 127) as u8;
    let mut starts: Vec<i64> = p
        .get("starts")
        .and_then(|v| serde_json::from_value::<Vec<i64>>(v.clone()).ok())
        .filter(|v| v.len() <= MOST_HITS && v.iter().all(|t| *t >= 0))
        .ok_or_else(|| bad(ID, "`starts` must be a list of ticks of 0 or more"))?;
    let mut seq = match e.session().find_clip(id).map(|(_, c)| &c.content) {
        Some(ClipContent::Midi { sequence }) => sequence.clone(),
        Some(_) => return Err(bad(ID, "not a MIDI clip")),
        None => return Err(bad(ID, "no such clip")),
    };
    starts.sort_unstable();
    starts.dedup();
    let taken: std::collections::HashSet<i64> = seq.notes.iter().filter(|n| n.pitch == pitch).map(|n| n.start).collect();
    starts.retain(|t| !taken.contains(t));
    if starts.is_empty() {
        return Ok(json!({"indices": []}));
    }
    let old = seq.notes.len();
    let channel = seq.notes.first().map_or(0, |n| n.channel);
    seq.notes.extend(starts.into_iter().map(|start| Note { pitch, velocity, release_velocity: 64, channel, start, length }));
    let new_of = super::midi::sort_tracked(&mut seq);
    let mut indices: Vec<usize> = new_of.iter().skip(old).copied().collect();
    indices.sort_unstable();
    if let Some(ClipContent::Midi { sequence }) = e.session_mut().find_clip_mut(id).map(|c| &mut c.content) {
        *sequence = seq;
    }
    Ok(json!({"indices": indices, "note_map": [super::midi::note_map(id, new_of.into_iter().take(old).map(Some))]}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use soundcraft_model::{ChannelFormat, TrackKind};

    #[test]
    fn a_drum_keeps_its_name_and_settings_and_undo_takes_them_back() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Drums"));
        let v = e
            .execute("midi.drum_row", &json!({"track": t.0, "pitch": 36, "name": " Kick = big ", "velocity": 120, "grid": 480, "mute": true}))
            .unwrap();
        assert_eq!(
            (v["name"].as_str(), v["velocity"].as_i64(), v["grid"].as_i64(), v["mute"].as_bool()),
            (Some("Kick = big"), Some(120), Some(480), Some(true))
        );
        // Another pitch whose number begins alike is not mixed up with it.
        e.execute("midi.drum_row", &json!({"track": t.0, "pitch": 3, "name": "Low"})).unwrap();
        let rows = midi_drum_rows(e.session(), t, &[]);
        assert_eq!(rows.len(), KIT.len());
        assert!(rows.is_sorted_by(|a, b| a.pitch > b.pitch));
        assert_eq!(rows.last().and_then(|r| r.name.as_deref()), Some("Kick = big"));
        assert_eq!(soundcraft_mix::silenced_pitches(e.session(), t), 1 << 36);
        e.execute("midi.drum_row", &json!({"track": t.0, "pitch": 38, "solo": true})).unwrap();
        assert_eq!(soundcraft_mix::silenced_pitches(e.session(), t), !(1 << 38));
        e.execute("edit.undo", &json!({})).unwrap();
        e.execute("midi.drum_row", &json!({"track": t.0, "pitch": 36, "name": "", "mute": false})).unwrap();
        assert_eq!(
            midi_drum_rows(e.session(), t, &[]).last(),
            Some(&Drum { pitch: 36, name: None, velocity: 120, grid: 480, mute: false, solo: false })
        );
        assert_eq!(soundcraft_mix::silenced_pitches(e.session(), t), 0);
        // Hidden, unless it has notes.
        e.execute("midi.drum_row", &json!({"track": t.0, "pitch": 36, "shown": false})).unwrap();
        assert!(midi_drum_rows(e.session(), t, &[]).iter().all(|r| r.pitch != 36));
        let hit = Note { pitch: 36, velocity: 90, release_velocity: 64, channel: 0, start: 0, length: 9 };
        assert!(midi_drum_rows(e.session(), t, &[hit]).iter().any(|r| r.pitch == 36));
    }

    #[test]
    fn hits_go_in_together_and_never_twice() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Drums"));
        let clip = e.execute("midi.new_clip", &json!({"track": t.0, "start": 0, "end": 96_000})).unwrap()["clip"].as_u64().unwrap();
        let p = |starts: Value| json!({"clip": clip, "pitch": 42, "starts": starts, "length_ticks": 120, "velocity": 70});
        assert_eq!(e.execute("midi.hits_add", &p(json!([0, 480, 240]))).unwrap()["indices"], json!([0, 1, 2]));
        assert_eq!(e.execute("midi.hits_add", &p(json!([240, 720]))).unwrap()["indices"], json!([3]));
        e.execute("edit.undo", &json!({})).unwrap();
        let undo = e.undo_label().map(str::to_string);
        assert_eq!(e.execute("midi.hits_add", &p(json!([240]))).unwrap()["indices"], json!([]));
        assert_eq!(e.undo_label().map(str::to_string), undo, "nothing added, no step");
    }
}
