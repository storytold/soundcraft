//! Step grid on a MIDI clip: set or clear one step of one pitch, and read the grid back.
//! A step is a note that starts in the step window and is one step long.
use super::midi::{note_map, seq_mut, seq_ref, sort_notes_by};
use super::{CommandSpec, always, bad, clip_id};

use crate::{Engine, Result, cmd};
use serde_json::{Value, json};
use soundcraft_midi::Note;
use soundcraft_model::ClipId;
use soundcraft_time::TICKS_PER_QUARTER;
use std::collections::BTreeMap;

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(
            "midi.step_set",
            "Set Step",
            [],
            None,
            "{clip, pitch: 0..127, step: n, on: bool, velocity?: 1..127, grid?: \"1/1\"|\"1/2\"|\"1/4\"|\"1/8\"|\"1/16\" (default)|\"1/32\"|\"1/64\"} → {on, step, pitch, added, removed, updated, notes, note_map}; steps count from the clip start, 0-based, and a partial last step cannot be addressed; idempotent: on adds one note of that pitch, one step long (velocity default 100); if the step already holds one, nothing changes unless `velocity` is given, which changes only its velocity; off removes the notes of that pitch starting in the step; a call that changes nothing adds no undo step",
            always,
            step_set
        ),
        cmd!(query "midi.step_grid", "Read Steps", [], None, "{clip, grid?: as midi.step_set} → {clip, grid, steps: total step count, rows: [{pitch, steps: [{step, velocity}]}]} (only steps that hold a note, so the size follows the note count)", always, step_grid),
    ]
}

/// A clip's step size in ticks and how many whole steps fit in it.
struct Layout {
    label: String,
    len: i64,
    steps: i64,
}

fn layout(e: &Engine, cmd: &str, p: &Value, id: ClipId) -> Result<Layout> {
    let denom: i64 = match p.get("grid") {
        None | Some(Value::Null) => 16,
        Some(v) => v
            .as_str()
            .and_then(|g| g.strip_prefix("1/"))
            .and_then(|d| d.parse().ok())
            .filter(|d| [1, 2, 4, 8, 16, 32, 64].contains(d))
            .ok_or_else(|| bad(cmd, "`grid` must be one of \"1/1\", \"1/2\", \"1/4\", \"1/8\", \"1/16\", \"1/32\", \"1/64\""))?,
    };
    let len = TICKS_PER_QUARTER * 4 / denom;
    seq_ref(e, id, cmd)?;
    let s = e.session();
    let clip = s.find_clip(id).map(|(_, c)| c).ok_or_else(|| bad(cmd, "no such clip"))?;
    // Notes count ticks from the clip start, so the clip's length in steps is measured from there.
    let span = s.tempo.samples_to_ticks(clip.end(), s.sample_rate).saturating_sub(s.tempo.samples_to_ticks(clip.start, s.sample_rate));
    let steps = span / len;
    if steps == 0 {
        return Err(bad(cmd, "the clip is shorter than one step of this grid"));
    }
    Ok(Layout { label: format!("1/{denom}"), len, steps })
}

fn step_set(e: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "midi.step_set";
    let id = clip_id(p, CMD)?;
    let l = layout(e, CMD, p, id)?;
    let pitch = p.get("pitch").and_then(Value::as_i64).filter(|v| (0..=127).contains(v)).ok_or_else(|| bad(CMD, "`pitch` must be 0..127"))? as u8;
    let step = p
        .get("step")
        .and_then(Value::as_i64)
        .filter(|v| (0..l.steps).contains(v))
        .ok_or_else(|| bad(CMD, format!("`step` must be 0..{} for this clip and grid", l.steps - 1)))?;
    let on = p.get("on").and_then(Value::as_bool).ok_or_else(|| bad(CMD, "`on` (bool) required"))?;
    let velocity = match p.get("velocity") {
        None | Some(Value::Null) => None,
        Some(v) => Some(v.as_i64().filter(|v| (1..=127).contains(v)).ok_or_else(|| bad(CMD, "`velocity` must be 1..127"))? as u8),
    };
    let (from, to) = (step * l.len, (step + 1) * l.len);
    let in_step = |n: &Note| n.pitch == pitch && (from..to).contains(&n.start);
    // Decide on the shared session first: only a real change may touch it, so a no-op leaves no undo step.
    let held: Vec<Note> = seq_ref(e, id, CMD)?.notes.iter().filter(|n| in_step(n)).copied().collect();
    // Of notes that start together the last one counts: it is sent last, so a synth plays it at its velocity.
    let first = held.iter().rev().min_by_key(|n| n.start).copied();
    let (added, removed, updated) = match (on, first) {
        (false, _) => (0, held.len(), 0),
        (true, None) => (1, 0, 0),
        (true, Some(f)) => (0, 0, usize::from(velocity.is_some_and(|v| v != f.velocity))),
    };
    let changes = added + removed + updated > 0;
    let mut total = seq_ref(e, id, CMD)?.notes.len();
    let mut note_maps = Vec::new();
    if changes {
        let seq = seq_mut(e, id, CMD)?;
        // Where each note sits once the step is edited, before the sort: a cleared note is gone,
        // the others keep their order.
        let mut kept = 0;
        let kept_of: Vec<Option<usize>> = seq
            .notes
            .iter()
            .map(|n| {
                (on || !in_step(n)).then(|| {
                    kept += 1;
                    kept - 1
                })
            })
            .collect();
        match (on, first) {
            (false, _) => seq.notes.retain(|n| !in_step(n)),
            (true, None) => {
                seq.notes.push(Note { pitch, velocity: velocity.unwrap_or(100), release_velocity: 64, channel: 0, start: from, length: l.len })
            }
            (true, Some(f)) => {
                // Only the first note's velocity changes; extra notes a hand edit placed in the step stay.
                if let Some(n) = seq.notes.iter_mut().rfind(|n| **n == f) {
                    n.velocity = velocity.unwrap_or(n.velocity);
                }
            }
        }
        // `Sequence::sort` also orders by velocity, so of two notes that start together the changed one
        // could trade places with the other, and the next call would change that one. This sort keeps them in place.
        let sorted = sort_notes_by(seq, |n| (n.start, n.pitch));
        total = seq.notes.len();
        // Like the other note commands, say where every note went, so the MIDI Editor's selection
        // follows its notes (#2836).
        note_maps.push(note_map(id, kept_of.into_iter().map(|k| k.and_then(|k| sorted.get(k).copied()))));
    }
    Ok(json!({"on": on, "step": step, "pitch": pitch, "added": added, "removed": removed, "updated": updated, "notes": total, "note_map": note_maps}))
}

fn step_grid(e: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "midi.step_grid";
    let id = clip_id(p, CMD)?;
    let l = layout(e, CMD, p, id)?;
    let seq = seq_ref(e, id, CMD)?;
    // One entry per (pitch, step): a step holds at most one note in the grid, the earliest.
    // The notes may be unsorted (a loader or a hand edit), so the earliest start decides, and the last of notes that
    // start together, as in `step_set`.
    let mut rows: BTreeMap<u8, BTreeMap<i64, (i64, u8)>> = BTreeMap::new();
    for n in &seq.notes {
        let step = n.start / l.len;
        if n.start >= 0 && step < l.steps {
            let held = rows.entry(n.pitch).or_default().entry(step).or_insert((n.start, n.velocity));
            if n.start <= held.0 {
                *held = (n.start, n.velocity);
            }
        }
    }
    let rows: Vec<Value> = rows
        .into_iter()
        .map(|(pitch, steps)| json!({"pitch": pitch, "steps": steps.into_iter().map(|(step, (_, velocity))| json!({"step": step, "velocity": velocity})).collect::<Vec<_>>()}))
        .collect();
    Ok(json!({"clip": id, "grid": l.label, "steps": l.steps, "rows": rows}))
}
