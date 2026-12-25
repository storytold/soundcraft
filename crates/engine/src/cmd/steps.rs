//! Step grid on a MIDI clip: set or clear one step of one pitch, and read the grid back.
//! Turning a step on adds a note at its start, one step long. A note belongs to the step whose start is nearest.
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
            "{clip, pitch: 0..127, step: n, on: bool, velocity?: 1..127, grid?: \"1/1\"|\"1/2\"|\"1/4\"|\"1/8\"|\"1/16\" (default)|\"1/32\"|\"1/64\"} → {on, step, pitch, added, removed, updated, notes, note_map}; steps are 0-based and lie on the grid of the song's bars, so step 0 starts at the grid line nearest to the clip start (counted from the bar the clip begins in) and the others follow at even distances, also past a bar the grid doesn't fill, so there two clips can have their steps in different places; a step at either end counts when at least half of it is in the clip; a note belongs to the step whose start is nearest to its own; idempotent: on adds one note of that pitch, one step long (velocity default 100; a step 0 that starts before the clip gets its note at the clip start, shorter by the part before it); if the step already holds one, nothing changes unless `velocity` is given, which changes only its velocity; off removes the notes of that pitch that belong to the step; a call that changes nothing adds no undo step",
            always,
            step_set
        ),
        cmd!(query "midi.step_grid", "Read Steps", [], None, "{clip, grid?: as midi.step_set} → {clip, grid, steps: total step count, origin_ticks: where step 0 starts, counted from the clip start (negative: before it), bar_step: steps from the start of its bar to step 0, rows: [{pitch, steps: [{step, velocity}]}]} (only steps that hold a note, so the size follows the note count)", always, step_grid),
    ]
}

/// The steps of a clip. They lie on the grid of the song's bars, not on the clip's start, so a step is on the beat also in
/// a clip that begins off it. Ticks count from the clip start, as the notes do.
struct Layout {
    label: String,
    len: i64,
    steps: i64,
    /// Where step 0 starts: the grid line nearest to the clip start, up to half a step before or after it.
    origin: i64,
    /// Steps from the start of its bar to step 0.
    bar_step: i64,
    /// The clip's length.
    span: i64,
}

impl Layout {
    /// The step a note that starts at `tick` belongs to: the one whose start is nearest, the earlier of two that are equally
    /// near. So a pattern whose hits lie one step apart keeps one hit per step, wherever its clip starts. The first and the last
    /// step also take what lies before and after them in the clip, so every note that sounds is in the grid. None for a
    /// note outside the clip, which does not sound.
    fn step_at(&self, tick: i64) -> Option<i64> {
        if !(0..self.span).contains(&tick) {
            return None;
        }
        let at = tick - self.origin;
        Some((at + (self.len - 1) / 2).div_euclid(self.len).clamp(0, self.steps - 1))
    }

    /// Where the note of a step starts and how long it is: the step itself, without the part before the clip.
    fn note_at(&self, step: i64) -> (i64, i64) {
        let from = self.origin + step * self.len;
        (from.max(0), self.len + from.min(0))
    }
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
    let start = s.tempo.samples_to_ticks(clip.start, s.sample_rate);
    let span = s.tempo.samples_to_ticks(clip.end(), s.sample_rate).saturating_sub(start);
    // From the beat and not the bar's number, which a session can renumber past what an i64 holds.
    let (at, meter) = (s.tempo.bar_beat_at_tick(start), s.tempo.meter_at_tick(start));
    let into_bar = (at.beat - 1) * meter.ticks_per_beat() + at.tick;
    // A meter change starts a bar, also where the one before it isn't full.
    let full = start.saturating_sub(into_bar).saturating_add(meter.ticks_per_bar());
    let next_bar = s.tempo.meters().iter().map(|m| m.tick).find(|t| *t > start).map_or(full, |t| t.min(full));
    // The nearest grid line, the earlier of two that are equally near. The next bar starts the grid again.
    let line = (into_bar + (len - 1) / 2) / len;
    let to_next = next_bar.saturating_sub(start);
    let (origin, bar_step) =
        if to_next <= line * len - into_bar || to_next < into_bar - line * len { (to_next, 0) } else { (line * len - into_bar, line) };
    let steps = (span - origin + len / 2) / len;
    // The clip can also cut its only step at both ends.
    let first = span.min(origin + len) - origin.max(0);
    if steps <= 0 || first < len / 2 {
        return Err(bad(cmd, "the clip is too short for a step of this grid"));
    }
    Ok(Layout { label: format!("1/{denom}"), len, steps, origin, bar_step, span })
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
    let in_step = |n: &Note| n.pitch == pitch && l.step_at(n.start) == Some(step);
    let (start, length) = l.note_at(step);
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
            (true, None) => seq.notes.push(Note { pitch, velocity: velocity.unwrap_or(100), release_velocity: 64, channel: 0, start, length }),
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
        if let Some(step) = l.step_at(n.start) {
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
    Ok(json!({"clip": id, "grid": l.label, "steps": l.steps, "origin_ticks": l.origin, "bar_step": l.bar_step, "rows": rows}))
}
