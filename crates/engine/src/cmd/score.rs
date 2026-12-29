//! The Score Editor's own commands: the clef of a track, and notes put on its staves. Notes that are there already are
//! changed by the `midi.*` commands, as in the MIDI Editor.

use super::{CommandSpec, always, bad, i64_or, str_param, track_param};
use crate::score::{Clefs, NoteRef, clef_of, set_clef};
use crate::{Engine, Result, cmd};
use serde_json::{Value, json};
use soundcraft_midi::Note;
use soundcraft_model::{ClipContent, ClipId, TrackId};
use soundcraft_time::TICKS_PER_QUARTER;

const CLEF: &str = "score.clef";
const ADD: &str = "score.note_add";

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(
            "score.clef",
            "Clef",
            [],
            None,
            "{track, clef?: auto|treble|bass|piano|treble_8|bass_8|alto} (treble_8 and bass_8 sound an octave lower than written, as a guitar and a bass do) → {clef}",
            always,
            clef
        ),
        cmd!(
            "score.note_add",
            "Add Note",
            [],
            None,
            "{track, pitch, at_ticks: from the start of the session, length_ticks?: 960, velocity?: 90} — into the track's MIDI clip there, or a new one for that bar → {clip, index}",
            always,
            note_add
        ),
    ]
}

fn track(e: &Engine, p: &Value, cmd: &str) -> Result<TrackId> {
    let t = track_param(e, cmd, p, "track")?.ok_or_else(|| bad(cmd, "`track` is needed"))?;
    let midi = e.session().track(t).is_some_and(|t| t.kind.is_midi());
    if midi { Ok(t) } else { Err(bad(cmd, "not a MIDI or instrument track")) }
}

fn clef(e: &mut Engine, p: &Value) -> Result<Value> {
    let t = track(e, p, CLEF)?;
    if let Some(name) = str_param(p, "clef") {
        let clef = if name == "auto" { None } else { Some(Clefs::of_name(name).ok_or_else(|| bad(CLEF, format!("no clef `{name}`")))?) };
        set_clef(e.session_mut(), t, clef);
    }
    let now = clef_of(e.session(), t);
    let name = Clefs::ALL.iter().find(|c| Some(c.1) == now).map_or("auto", |c| c.0);
    Ok(json!({"clef": name}))
}

fn note_add(e: &mut Engine, p: &Value) -> Result<Value> {
    let t = track(e, p, ADD)?;
    let at = i64_or(p, "at_ticks", 0).max(0);
    let clip = match clip_at(e, t, at) {
        Some(id) => id,
        None => new_clip(e, t, at)?,
    };
    let s = e.session_mut();
    let (tempo, sr) = (s.tempo.clone(), s.sample_rate);
    let c = s.find_clip_mut(clip).ok_or_else(|| bad(ADD, "no clip there"))?;
    let base = tempo.samples_to_ticks(c.start, sr);
    let ClipContent::Midi { sequence } = &mut c.content else { return Err(bad(ADD, "no MIDI clip there")) };
    let n = Note {
        pitch: i64_or(p, "pitch", 60).clamp(0, 127) as u8,
        velocity: i64_or(p, "velocity", 90).clamp(1, 127) as u8,
        release_velocity: 64,
        channel: 0,
        start: (at - base).max(0),
        length: i64_or(p, "length_ticks", TICKS_PER_QUARTER).max(1),
    };
    // After those that start with it or before, as a sorted sequence has it.
    let index = sequence.notes.partition_point(|o| (o.start, o.pitch) <= (n.start, n.pitch));
    sequence.notes.insert(index, n);
    let moved = (0..sequence.notes.len() - 1).map(|i| Some(if i < index { i } else { i + 1 }));
    let map = super::midi::note_map(clip, moved);
    Ok(json!({"clip": clip, "index": index, "note_map": [map]}))
}

fn clip_at(e: &Engine, t: TrackId, at: i64) -> Option<ClipId> {
    let s = e.session();
    let from = |c: &soundcraft_model::Clip| s.tempo.samples_to_ticks(c.start, s.sample_rate);
    let to = |c: &soundcraft_model::Clip| s.tempo.samples_to_ticks(c.start.saturating_add(c.length), s.sample_rate);
    let clips = s.track(t)?.clips().iter().filter(|c| matches!(c.content, ClipContent::Midi { .. }) && !c.muted);
    clips.into_iter().find(|c| from(c) <= at && at < to(c)).map(|c| c.id)
}

/// A clip for the bar around `at`, as far as the clips beside it leave room.
fn new_clip(e: &mut Engine, t: TrackId, at: i64) -> Result<ClipId> {
    let s = e.session();
    let mut tempo = s.tempo.clone();
    tempo.set_first_bar(1);
    let bar = tempo.bar_beat_at_tick(at).bar;
    let place = |tick: i64| s.tempo.tick_to_samples(tick, s.sample_rate);
    let here = place(at);
    let (mut start, mut end) = (place(tempo.bar_start_tick(bar)), place(tempo.bar_start_tick(bar + 1)));
    for c in s.track(t).map(|t| t.clips()).unwrap_or_default() {
        let (from, to) = (c.start, c.start.saturating_add(c.length));
        if to <= here {
            start = start.max(to);
        } else if from > here {
            end = end.min(from);
        } else {
            return Err(bad(ADD, "that place is taken by a clip that isn't MIDI, or is muted"));
        }
    }
    let made = e.execute("midi.new_clip", &json!({"track": t, "start": start, "end": end}))?;
    made["clip"].as_u64().map(ClipId).ok_or_else(|| bad(ADD, "no clip there"))
}

/// The notes of `notes` by clip, as the `midi.*` commands take them.
pub fn by_clip(notes: &[NoteRef]) -> Vec<(ClipId, Vec<usize>)> {
    let mut sorted = notes.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    sorted.chunk_by(|a, b| a.clip == b.clip).filter_map(|c| Some((c.first()?.clip, c.iter().map(|n| n.index).collect()))).collect()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_note_goes_into_the_clip_there_or_a_new_one() {
        let mut e = Engine::default();
        let t = e.execute("track.new", &json!({"kind": "instrument"})).unwrap()["tracks"][0].clone();
        let a = e.execute(ADD, &json!({"track": t, "pitch": 64, "at_ticks": 5000})).unwrap();
        let b = e.execute(ADD, &json!({"track": t, "pitch": 60, "at_ticks": 4000, "length_ticks": 480})).unwrap();
        assert_eq!((&a["clip"], &a["index"]), (&b["clip"], &b["index"]), "the second comes before the first in the same bar");
        let c = e.execute(ADD, &json!({"track": t, "pitch": 60, "at_ticks": 100})).unwrap();
        assert_ne!(a["clip"], c["clip"]);
        let s = e.session();
        let (_, clip) = s.find_clip(ClipId(a["clip"].as_u64().unwrap())).unwrap();
        let ClipContent::Midi { sequence } = &clip.content else { panic!("not MIDI") };
        assert_eq!(sequence.notes.iter().map(|n| (n.pitch, n.start)).collect::<Vec<_>>(), [(60, 160), (64, 1160)]);
        assert!(e.undo());
        assert!(e.execute(ADD, &json!({"track": 99999, "pitch": 60, "at_ticks": 0})).is_err());
    }

    #[test]
    fn a_clef_is_kept_until_it_is_auto_again() {
        let mut e = Engine::default();
        let t = e.execute("track.new", &json!({"kind": "midi"})).unwrap()["tracks"][0].clone();
        let clef = |e: &mut Engine, p: Value| e.execute(CLEF, &p).map(|v| v["clef"].clone());
        assert_eq!(clef(&mut e, json!({"track": t})).unwrap(), "auto");
        assert_eq!(clef(&mut e, json!({"track": t, "clef": "bass_8"})).unwrap(), "bass_8");
        assert_eq!(clef(&mut e, json!({"track": t, "clef": "auto"})).unwrap(), "auto");
        assert!(clef(&mut e, json!({"track": t, "clef": "none"})).is_err());
    }
}
