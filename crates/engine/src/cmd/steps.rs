//! Step grid on a MIDI clip: set or clear one step of one pitch, fill or randomize rows, swing the off-beat steps, give a
//! row its own length and step width, and read the grid back.
//! Turning a step on adds a note at its start, one step long; a swung step's note starts later and ends with the step. A
//! note belongs to the step whose start is nearest, or the one it starts after by exactly the swing's delay.
use super::midi::{note_map, pressure_follows_swing, seq_mut, seq_ref};
use super::{CommandSpec, always, bad, clip_id};
use crate::clip_effects::{SwingState, SwungCtrl, SwungNote, set_swing_state, step_row_prefix, step_swing_key, swing_state};

use crate::{Engine, Result, cmd};
use serde_json::{Value, json};
use soundcraft_midi::{CtrlKind, MAX_EVENTS, Note, XorShift};
use soundcraft_model::{ClipId, Session};
use soundcraft_time::TICKS_PER_QUARTER;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(
            "midi.step_set",
            "Set Step",
            [],
            None,
            "{clip, pitch: 0..127, step: n, on: bool, velocity?: 1..127, grid?: \"1/1\"|\"1/2\"|\"1/4\"|\"1/8\"|\"1/16\" (default)|\"1/32\"|\"1/64\"} → {on, step, pitch, added, removed, updated, notes, note_map}; steps are 0-based and lie on the grid of the song's bars, so step 0 starts at the grid line nearest to the clip start (counted from the bar the clip begins in) and the others follow at even distances, also past a bar the grid doesn't fill, so there two clips can have their steps in different places; a step at either end counts when at least half of it is in the clip; a note belongs to the step whose start is nearest to its own, and one exactly as late as the clip's swing on any step belongs to that step; idempotent: on adds one note of that pitch, one step long (velocity default 100; a step 0 that starts before the clip gets its note at the clip start, shorter by the part before it; an off-beat step of a clip with a swing gets its note later, ending with the step, see midi.step_swing); if the step already holds one, nothing changes unless `velocity` is given, which changes only its velocity; off removes the notes of that pitch that belong to the step; a call that changes nothing adds no undo step; in a row set up with midi.step_row, without `grid`, `step` is one of the row's own steps and the change is made in every repeat",
            always,
            step_set
        ),
        cmd!(
            "midi.step_fill",
            "Fill Steps",
            [],
            None,
            "{clip, pitch: 0..127, every: n | pulses: n, over?: n (with `pulses`, default 16), rotation?: n (default 0), grid?: as midi.step_set} → {pitch, added, removed, notes, note_map}; sets the whole row: `every` turns on every n-th step, `pulses` spreads that many steps as evenly as they fit over each run of `over` steps; both count from the start of the bar step 0 is in, so a clip that begins off the beat is still filled on it, moved right by `rotation`; the other steps turn off; a step that stays on keeps its note; in a row set up with midi.step_row, without `grid`, the pattern is laid on the row's own steps and repeats with them",
            always,
            step_fill
        ),
        cmd!(
            "midi.step_randomize",
            "Randomize Steps",
            [],
            None,
            "{clip, pitches?: [0..127] (default: every pitch with a note in the clip), steps?: bool (default true), velocity?: bool (default true), density?: 0..100 (default 50), seed?: n, grid?: as midi.step_set} → {seed, added, removed, updated, notes, note_map}; `steps` turns each step on with a chance of `density` percent and off otherwise, `velocity` gives every step that is on a new velocity; the same seed on the same clip gives the same result, without `seed` a new one is used after every edit; a row set up with midi.step_row is randomized over its own steps, which repeat, unless `grid` is given",
            always,
            step_randomize
        ),
        cmd!(
            "midi.step_swing",
            "Step Swing",
            [],
            None,
            "{clip, amount: 0..100} → {swing, moved, note_map}; delays every second sixteenth, counted from the start of the bar the clip begins in, at 100 by a third of a sixteenth (as `swing` in event.quantize); moves the notes that start on those sixteenths and notes previously swung by Step Swing or step_set, and steps set later land there too; works in a clip too short for a step of the grid; a swung note keeps its original end-handling mode (keeping its end when it originally ended on a 1/32 line and its length otherwise) and its aftertouch ownership and timing across swing changes, so swinging back restores both; a swung note stays known through a transpose, a pitch or length edit, a start trim and a copy of part of its clip, and one a hand moves is placed by hand, while one deleted is forgotten, so a note drawn in its place is placed by hand too; notes placed elsewhere by hand stay, including one that starts exactly as late as the present swing, and so do notes the clip's end hides and aftertouch no swung note had; refused, with nothing changed, when more notes moved than the clip can remember",
            always,
            step_swing
        ),
        cmd!(
            "midi.step_row",
            "Set Up Step Row",
            [],
            None,
            "{clip, pitch: 0..127, length?: steps, step_size?: as `grid` in midi.step_set, also with T for triplets, reset?: bool} → {pitch, length, step_size, added, removed, notes, note_map}; gives the row of one pitch its own number of steps and step width: its first `length` steps, counted from step 0 of the clip, repeat forward to the end of the clip as plain notes; the steps lie on the grid of the song's bars as in midi.step_set, and the row's step numbers count from the start of the bar step 0 is in, so a repeat starts every `length` steps from that bar line; a new step width keeps the pattern step by step; of an ordinary row only the notes that start on a step (also a swung one) are repeated, moved or removed, others stay; in a row that already has a setting every note belongs to its nearest step, so nothing of the old pattern is left, the step numbers keep their content and a new one takes what is in the clip step where it first plays; changes to such a row are also made to its notes that a shorter clip end hides, but nothing is filled in past them when the end is pulled further out: call midi.step_row again for that; a `step_size` alone that the row's steps don't fit at is refused; `reset`: true makes it an ordinary row again and keeps its notes; a copy of the clip keeps the setting, a piece from its middle and a clip trimmed at the front do not",
            always,
            step_row
        ),
        cmd!(query "midi.step_grid", "Read Steps", [], None, "{clip, grid?: as midi.step_set} → {clip, grid, swing: 0..100, steps: total step count, origin_ticks: where step 0 starts, counted from the clip start (negative: before it), bar_step: steps from the start of its bar to step 0, rows: [{pitch, steps: [{step, velocity}], length?, step_size?}]} (only steps that hold a note, so the size follows the note count; a row set up with midi.step_row has `length` and `step_size`, is listed also when empty, and its `step`s are its own, on if any repeat holds a note; with `grid` every row is read as ordinary clip steps)", always, step_grid),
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
    /// Where the notes of the steps end: the clip's end, or past it for a row whose notes a shorter end hides.
    reach: i64,
    /// How many of the steps the clip shows: all but those a shorter end hides.
    visible: i64,
    /// The clip's swing in percent.
    percent: i64,
    /// Ticks a step on an off-beat sixteenth starts late: `percent` of the most, or 0 in a grid too fine for it.
    swing: i64,
    /// The number of steps of a row set up with `midi.step_row`; `None` for an ordinary row.
    row: Option<i64>,
}

/// The swing delays every second one of these.
const SIXTEENTH: i64 = TICKS_PER_QUARTER / 4;
/// The delay at 100 % swing, as in `event.quantize`.
const MAX_SWING: i64 = SIXTEENTH / 3;
/// The shortest step the grid can swing: a shorter one would be delayed out of its own step.
const SHORTEST_SWUNG: i64 = SIXTEENTH / 2;

/// `tick` counts from the start of a bar.
fn off_beat(tick: i64) -> bool {
    tick.rem_euclid(2 * SIXTEENTH) == SIXTEENTH
}

fn swing_ticks(percent: i64) -> i64 {
    (percent * MAX_SWING + 50) / 100
}

impl Layout {
    /// The step of the row that plays at `step` of the clip: in a row with steps of its own, counted from the start of
    /// the bar step 0 is in, over and over; in an ordinary row the clip's step.
    fn cell(&self, step: i64) -> i64 {
        self.row.map_or(step, |n| self.bar_step.saturating_add(step).rem_euclid(n))
    }

    /// Takes in the notes of `pitch` that a shorter end of the clip hides, so that a change to the row is made to them
    /// too and they don't come back as they were when the end is pulled out again.
    fn reach_hidden<'a>(&mut self, notes: impl Iterator<Item = &'a Note>, pitch: u8) {
        if let Some(last) = notes.filter(|n| n.pitch == pitch).map(|n| n.start).max().filter(|last| *last >= self.reach) {
            self.reach = last.saturating_add(1);
            self.steps = self.nearest(last).saturating_add(1).min(MAX_STEPS).max(self.steps);
        }
    }

    /// The clip step that starts at `tick` without swing, if one does.
    fn on_step(&self, tick: i64) -> Option<i64> {
        self.step_at(tick).filter(|step| tick == self.start_at(*step, 0))
    }

    /// Ticks from the start of the bar step 0 is in to `tick`.
    fn since_bar(&self, tick: i64) -> i64 {
        tick.saturating_sub(self.origin).saturating_add(self.bar_step * self.len)
    }

    /// Whether the swing makes `step` start late.
    fn swings(&self, step: i64, swing: i64) -> bool {
        off_beat((self.bar_step + step) * self.len) && self.fits_late(self.origin + step * self.len, swing)
    }

    /// Whether a note of `line` that starts `swing` ticks late stays on its side of the clip's end.
    fn fits_late(&self, line: i64, swing: i64) -> bool {
        swing > 0 && (line.saturating_add(swing) < self.span || line >= self.span)
    }

    /// What the clip remembers of `n`, which [`Layout::note_at`] placed on a swung `step`: it ends with the step.
    fn swung(&self, step: i64, n: &Note) -> SwungNote {
        let line = self.origin + step * self.len;
        let orig_start = self.start_at(step, 0);
        SwungNote {
            id: 0,
            channel: n.channel,
            pitch: n.pitch,
            cur_start: n.start,
            cur_len: n.length,
            line,
            clamped_start: line < 0,
            orig_start,
            orig_len: n.start.saturating_add(n.length) - orig_start,
            keeps_end: true,
        }
    }

    /// The step whose start is nearest to `tick`, the earlier of two that are equally near, also outside the clip. A note
    /// where the swing puts an off-beat is that step's, also in a grid so fine that the next step's start is nearer. So is
    /// a note exactly as late as the swing on any step: a clip moved or a piece copied by an odd number of sixteenths has
    /// its swung notes on other steps than the off-beats of its new place, and two of them must not fall into one step.
    fn nearest(&self, tick: i64) -> i64 {
        let at = tick.saturating_sub(self.origin);
        if self.swing > 0 && at.rem_euclid(self.len) != 0 && at.saturating_sub(self.swing).rem_euclid(self.len) == 0 {
            return at.saturating_sub(self.swing).div_euclid(self.len);
        }
        let late = if off_beat(at.saturating_add(self.bar_step * self.len).saturating_sub(self.swing)) { self.swing } else { 0 };
        (at - late).saturating_add((self.len - 1) / 2).div_euclid(self.len)
    }

    /// Where a note of `step` starts when off-beats are `swing` ticks late. The first step's is not before the clip, and
    /// a step whose swung note would no longer be in the clip stays straight.
    fn start_at(&self, step: i64, swing: i64) -> i64 {
        let line = self.origin + step * self.len;
        let late = if self.swings(step, swing) { swing } else { 0 };
        if step == 0 { (line + late).max(0) } else { line + late }
    }

    /// The step a note that starts at `tick` belongs to: the one whose start is nearest, the earlier of two that are equally
    /// near. So a pattern whose hits lie one step apart keeps one hit per step, wherever its clip starts. The first and the last
    /// step also take what lies before and after them in the clip, so every note that sounds is in the grid. None for a
    /// note outside the clip, which does not sound.
    fn step_at(&self, tick: i64) -> Option<i64> {
        if !(0..self.reach).contains(&tick) {
            return None;
        }
        Some(self.nearest(tick).clamp(0, self.steps - 1))
    }

    /// Where the note of a step starts and how long it is: the step itself, without the part before the clip. A swung step
    /// still ends where the next one would start without swing.
    fn note_at(&self, step: i64) -> (i64, i64) {
        let start = self.start_at(step, self.swing);
        (start, self.origin + (step + 1) * self.len - start)
    }
}

/// What a command does to one step.
#[derive(Clone, Copy, Default)]
struct Change {
    /// Turn the step on or off; `None` leaves it as it is. A step that is already on keeps its note.
    on: Option<bool>,
    /// The velocity of a step that is on afterwards: of the note it holds, or of the one added.
    velocity: Option<u8>,
}

/// A note being edited, with its index before the edit; `None` for one the edit adds.
type Tracked = (Option<usize>, Note);

#[derive(Default)]
struct Counts {
    added: usize,
    removed: usize,
    updated: usize,
    added_swung: Vec<SwungNote>,
}

/// Apply `change` to the clip steps `among` of `pitch`: it is asked for the row's step that plays there. Of several notes a hand edit placed in one step, only the first changes
/// its velocity; turning the step off removes them all. Of notes that start together the last one counts: it is sent last,
/// so a synth plays it at its velocity.
fn change_row(notes: &mut Vec<Tracked>, l: &Layout, pitch: u8, among: std::ops::Range<i64>, change: impl Fn(i64) -> Change) -> Counts {
    let mut first: HashMap<i64, (usize, i64)> = HashMap::new();
    for (i, (_, n)) in notes.iter().enumerate().filter(|(_, (_, n))| n.pitch == pitch) {
        if let Some(step) = l.step_at(n.start) {
            let held = first.entry(step).or_insert((i, n.start));
            if n.start <= held.1 {
                *held = (i, n.start);
            }
        }
    }
    let mut counts = Counts::default();
    let mut new = Vec::new();
    for step in among.clone() {
        let c = change(l.cell(step));
        match first.get(&step).and_then(|(i, _)| notes.get_mut(*i)) {
            Some((_, n)) if c.on != Some(false) => {
                if let Some(v) = c.velocity.filter(|v| *v != n.velocity) {
                    n.velocity = v;
                    counts.updated += 1;
                }
            }
            None if c.on == Some(true) => {
                let (start, length) = l.note_at(step);
                let note = Note { pitch, velocity: c.velocity.unwrap_or(100), release_velocity: 64, channel: 0, start, length };
                if l.swings(step, l.swing) {
                    counts.added_swung.push(l.swung(step, &note));
                }
                new.push((None, note));
            }
            _ => {}
        }
    }
    let before = notes.len();
    notes.retain(|(_, n)| n.pitch != pitch || l.step_at(n.start).is_none_or(|step| !among.contains(&step) || change(l.cell(step)).on != Some(false)));
    counts.removed = before - notes.len();
    counts.added = new.len();
    notes.append(&mut new);
    counts
}

/// A note of a row as it is without swing.
struct Straight {
    note: Note,
    /// Where it would start if the clip start did not cut it.
    line: i64,
    /// How far it starts from the sixteenth it belongs to, for one the swing moves when that is an off-beat.
    beside: Option<i64>,
    /// Whether the clip remembers that it keeps its end; `None` for a note the swing has not moved.
    keeps_end: Option<bool>,
}

impl Straight {
    fn of(l: &Layout, n: &Note, entry: Option<&SwungNote>) -> Straight {
        match entry {
            Some(w) => Straight {
                note: Note { start: w.orig_start, length: w.orig_len, ..*n },
                line: w.line,
                // Of two sixteenths equally near the earlier one, as in `Layout::nearest`.
                beside: Some((l.since_bar(w.line) + SIXTEENTH / 2 - 1).rem_euclid(SIXTEENTH) - (SIXTEENTH / 2 - 1)),
                keeps_end: Some(w.keeps_end),
            },
            None => {
                let step = l.on_step(n.start);
                let line = step.map_or(n.start, |step| l.origin + step * l.len);
                Straight { note: *n, line, beside: step.map(|_| 0), keeps_end: None }
            }
        }
    }

    /// The note that plays on `step` of `new` as this one does on step `from` of `old`, and what the clip remembers of it
    /// when the swing moves it.
    fn moved(&self, old: &Layout, from: i64, new: &Layout, step: i64) -> (Note, Option<SwungNote>) {
        let n = self.note;
        let (old_line, step_line) = (old.origin + from * old.len, new.origin + step * new.len);
        // A note beside its step keeps its distance, as far as it stays that step's.
        let distance = (self.line - old_line).clamp(-((new.len - 1) / 2), new.len / 2);
        let line = step_line + distance;
        let orig_start = line.max(0);
        // A note one step long stays one step long.
        let whole = n.start.saturating_add(n.length) == old_line + old.len;
        // Any other ends as long after its line as it did, unless the clip start would cut all of it.
        let rest = n.length + (n.start - self.line) - (orig_start - line);
        let orig_len = if whole {
            step_line + new.len - orig_start
        } else if rest > 0 {
            rest
        } else {
            n.length
        };
        let straight = Note { start: orig_start, length: orig_len, ..n };
        if !new.fits_late(line, new.swing) || !self.beside.is_some_and(|by| off_beat(new.since_bar(line) - by)) {
            return (straight, None);
        }
        let start = line.saturating_add(new.swing).max(0);
        let end = orig_start.saturating_add(orig_len);
        // As in `step_swing`: one that ends on the grid keeps its end.
        let on_grid = || end.saturating_sub(new.origin).rem_euclid(SHORTEST_SWUNG) == 0 && end > start;
        let keeps_end = self.keeps_end.unwrap_or_else(|| whole || on_grid());
        let note = Note { start, length: if keeps_end && end > start { end - start } else { orig_len }, ..n };
        let entry = SwungNote {
            id: 0,
            channel: n.channel,
            pitch: n.pitch,
            cur_start: note.start,
            cur_len: note.length,
            line,
            clamped_start: line < 0,
            orig_start,
            orig_len,
            keeps_end,
        };
        (note, Some(entry))
    }

    /// The note, as it is without swing, that a repeat of this one from step `from` has on `step` of the same row.
    fn repeat(&self, l: &Layout, from: i64, step: i64) -> Note {
        let (note, entry) = self.moved(l, from, l, step);
        entry.map_or(note, |w| Note { start: w.orig_start, length: w.orig_len, ..note })
    }
}

/// Run `f` on a copy of the clip's notes and keep it only if it changed something, so a call that changes nothing
/// leaves no undo step. Returns the counts, the number of notes in the clip and the reply's `note_map`: where every
/// note went, so the MIDI Editor's selection follows its notes (#2836).
fn edit_notes(e: &mut Engine, cmd: &str, id: ClipId, f: impl FnOnce(&mut Vec<Tracked>) -> Counts) -> Result<(Counts, usize, Vec<Value>)> {
    let old = &seq_ref(e, id, cmd)?.notes;
    let mut new_of = vec![None; old.len()];
    let mut notes: Vec<Tracked> = old.iter().enumerate().map(|(i, n)| (Some(i), *n)).collect();
    let counts = f(&mut notes);
    let total = notes.len();
    if counts.added + counts.removed + counts.updated == 0 {
        return Ok((counts, total, Vec::new()));
    }
    // As when notes are pasted. A clip that has more already can still lose some.
    if counts.added > 0 && total > MAX_EVENTS {
        return Err(bad(cmd, "the clip cannot hold that many notes"));
    }
    // `Sequence::sort` also orders by velocity, so of two notes that start together the changed one
    // could trade places with the other, and the next call would change that one. This sort keeps them in place.
    notes.sort_by_key(|(_, n)| (n.start, n.pitch));
    for (now, (was, _)) in notes.iter().enumerate() {
        if let Some(slot) = was.and_then(|i| new_of.get_mut(i)) {
            *slot = Some(now);
        }
    }
    seq_mut(e, id, cmd)?.notes = notes.into_iter().map(|(_, n)| n).collect();
    Ok((counts, total, vec![note_map(id, new_of)]))
}

fn pitch_param(cmd: &str, p: &Value) -> Result<u8> {
    p.get("pitch").and_then(midi_byte).ok_or_else(|| bad(cmd, "`pitch` must be 0..127"))
}

fn midi_byte(v: &Value) -> Option<u8> {
    v.as_u64().and_then(|v| u8::try_from(v).ok()).filter(|v| *v <= 127)
}

/// An optional whole number in `range`.
fn int_param(cmd: &str, p: &Value, key: &str, range: std::ops::RangeInclusive<i64>) -> Result<Option<i64>> {
    match p.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => match v.as_i64().filter(|v| range.contains(v)) {
            Some(v) => Ok(Some(v)),
            None => Err(bad(cmd, format!("`{key}` must be {}..{}", range.start(), range.end()))),
        },
    }
}

fn bool_param(cmd: &str, p: &Value, key: &str, default: bool) -> Result<bool> {
    match p.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(v) => v.as_bool().ok_or_else(|| bad(cmd, format!("`{key}` must be true or false"))),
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
    layout_of(e, cmd, id, TICKS_PER_QUARTER * 4 / denom, true)
}

/// The steps of width `len` ticks. `needs_step` refuses a clip too short to show one; the swing does not need one, as a
/// clip a sixteenth is too long for can still hold the delayed start of a note.
fn layout_of(e: &Engine, cmd: &str, id: ClipId, len: i64, needs_step: bool) -> Result<Layout> {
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
    if needs_step && (steps <= 0 || first < len / 2) {
        return Err(bad(cmd, "the clip is too short for a step of this grid"));
    }
    let percent = s.edit.values.get(&step_swing_key(id)).map_or(0, |v| (*v as i64).clamp(0, 100));
    // Only steps that the swung sixteenths fit: not triplets, nor steps finer than a thirty-second.
    let swing = if len % SHORTEST_SWUNG == 0 { swing_ticks(percent) } else { 0 };
    Ok(Layout {
        label: step_label(len).unwrap_or_default(),
        len,
        steps,
        origin,
        bar_step,
        span,
        reach: span,
        visible: steps,
        percent,
        swing,
        row: None,
    })
}

/// Ticks of a step width such as `1/16` or, a triplet, `1/8T`.
fn parse_step(label: &str) -> Option<i64> {
    let (label, triplet) = label.strip_suffix('T').map_or((label, false), |l| (l, true));
    let denom: i64 = label.strip_prefix("1/")?.parse().ok().filter(|d| [1, 2, 4, 8, 16, 32, 64].contains(d))?;
    let len = TICKS_PER_QUARTER * 4 / denom;
    Some(if triplet { len * 2 / 3 } else { len })
}

fn step_label(len: i64) -> Option<String> {
    [1, 2, 4, 8, 16, 32, 64].into_iter().flat_map(|d| [format!("1/{d}"), format!("1/{d}T")]).find(|l| parse_step(l) == Some(len))
}

/// The setting of a row: its number of steps and their width in ticks. A damaged one counts as none.
fn row_setting(s: &Session, id: ClipId, pitch: u8) -> Option<(i64, i64)> {
    let prefix = step_row_prefix(id);
    let get = |name| s.edit.values.get(&format!("{prefix}{pitch}.{name}")).copied().filter(|v| v.fract() == 0.0).map(|v| v as i64);
    let steps = get("length").filter(|n| (1..=MAX_STEPS).contains(n))?;
    Some((steps, get("size").filter(|len| step_label(*len).is_some())?))
}

/// The steps of the row of `pitch` with its setting. None without one, and in a clip too short for a step of its width:
/// there it is an ordinary row.
fn own_layout(e: &Engine, cmd: &str, id: ClipId, pitch: u8) -> Option<Layout> {
    let (steps, len) = row_setting(e.session(), id, pitch)?;
    layout_of(e, cmd, id, len, true).ok().map(|l| Layout { row: Some(steps), ..l })
}

/// The steps a command edits in the row of `pitch`: the row's own, unless `p` asks for a `grid`.
fn row_layout(e: &Engine, cmd: &str, p: &Value, id: ClipId, pitch: u8) -> Result<Layout> {
    let own = if p.get("grid").is_none_or(Value::is_null) { own_layout(e, cmd, id, pitch) } else { None };
    match own {
        // Every repeat is written at once.
        Some(l) if l.steps > MAX_STEPS => Err(bad(cmd, TOO_MANY)),
        Some(mut l) => {
            l.reach_hidden(seq_ref(e, id, cmd)?.notes.iter(), pitch);
            Ok(l)
        }
        None => layout(e, cmd, p, id),
    }
}

/// Said when the notes a swing moved are too many for the clip to remember where they were.
const TOO_MANY_SWUNG: &str = "the clip has too many swung notes to restore later: choose fewer pitches, a wider grid or a shorter clip";

/// Keeps `SwingState` consistent when step commands add swung notes or remove notes. An error when the state cannot be
/// kept, which takes the command's edit back: the notes would stay late for good.
fn sync_step_swing_state(e: &mut Engine, cmd: &str, id: ClipId, c: &Counts) -> Result<()> {
    if c.added_swung.is_empty() && c.removed == 0 {
        return Ok(());
    }
    let Some(mut state) = swing_state(e.session(), id).or_else(|| (!c.added_swung.is_empty()).then(SwingState::default)) else {
        return Ok(());
    };
    if c.removed > 0
        && let Ok(seq) = seq_ref(e, id, cmd)
    {
        state.retain_present(&seq.notes, &seq.ctrls);
    }
    let mut next_id = state.notes.iter().map(|n| n.id).max().unwrap_or(0).saturating_add(1);
    for n in &c.added_swung {
        state.notes.push(SwungNote { id: next_id, ..n.clone() });
        next_id = next_id.saturating_add(1);
    }
    if set_swing_state(e.session_mut(), id, &state) { Ok(()) } else { Err(bad(cmd, TOO_MANY_SWUNG)) }
}

fn step_set(e: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "midi.step_set";
    let id = clip_id(p, CMD)?;
    let pitch = pitch_param(CMD, p)?;
    let l = row_layout(e, CMD, p, id, pitch)?;
    let count = l.row.unwrap_or(l.steps);
    let step = p
        .get("step")
        .and_then(Value::as_i64)
        .filter(|v| (0..count).contains(v))
        .ok_or_else(|| bad(CMD, format!("`step` must be 0..{} for this clip and grid", count - 1)))?;
    if l.row.is_some_and(|n| step.saturating_sub(l.bar_step).rem_euclid(n) >= l.visible) {
        return Err(bad(CMD, "the clip ends before this step of the row plays"));
    }
    let on = p.get("on").and_then(Value::as_bool).ok_or_else(|| bad(CMD, "`on` (bool) required"))?;
    let velocity = int_param(CMD, p, "velocity", 1..=127)?.map(|v| v as u8);
    let among = if l.row.is_some() { 0..l.steps } else { step..step + 1 };
    let change = |s| if s == step { Change { on: Some(on), velocity } } else { Change::default() };
    let (c, total, note_map) = edit_notes(e, CMD, id, |notes| change_row(notes, &l, pitch, among, change))?;
    sync_step_swing_state(e, CMD, id, &c)?;
    Ok(
        json!({"on": on, "step": step, "pitch": pitch, "added": c.added, "removed": c.removed, "updated": c.updated, "notes": total, "note_map": note_map}),
    )
}

/// The most steps a command writes at once.
const MAX_STEPS: i64 = MAX_EVENTS as i64;
/// Said when whole rows would hold more notes than a MIDI file may.
const TOO_MANY: &str = "the clip has too many steps for this: choose fewer pitches, a wider grid or a shorter clip";

fn step_fill(e: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "midi.step_fill";
    let id = clip_id(p, CMD)?;
    let pitch = pitch_param(CMD, p)?;
    let l = row_layout(e, CMD, p, id, pitch)?;
    // Not held to the clip's steps: a pattern counts from the bar, so a clip can hold only a part of its run.
    let over = int_param(CMD, p, "over", 1..=MAX_STEPS)?;
    let rotation = int_param(CMD, p, "rotation", 0..=MAX_STEPS)?.unwrap_or(0);
    let run = over.unwrap_or(16);
    let (pulses, run) = match (int_param(CMD, p, "every", 1..=MAX_STEPS)?, int_param(CMD, p, "pulses", 0..=run)?) {
        (Some(every), None) if over.is_none() => (1, every),
        (None, Some(pulses)) => (pulses, run),
        _ => return Err(bad(CMD, "give either `every`, or `pulses` with an optional `over`")),
    };
    if l.steps > MAX_STEPS {
        return Err(bad(CMD, TOO_MANY));
    }
    // Step i holds a pulse where the running count i * pulses / run goes up: gaps differ by at most one step.
    // A row's own steps already count from the bar.
    let from_bar = if l.row.is_some() { 0 } else { l.bar_step };
    let on = |step: i64| (from_bar + step - rotation).rem_euclid(run) * pulses % run < pulses;
    let (c, total, note_map) =
        edit_notes(e, CMD, id, |notes| change_row(notes, &l, pitch, 0..l.steps, |s| Change { on: Some(on(s)), velocity: None }))?;
    sync_step_swing_state(e, CMD, id, &c)?;
    Ok(json!({"pitch": pitch, "added": c.added, "removed": c.removed, "notes": total, "note_map": note_map}))
}

fn step_randomize(e: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "midi.step_randomize";
    /// The softest velocity it gives: below it a hit is easily lost in a mix.
    const SOFTEST: f64 = 50.0;
    let id = clip_id(p, CMD)?;
    let mut pitches: Vec<u8> = match p.get("pitches") {
        None | Some(Value::Null) => {
            let l = layout(e, CMD, p, id)?;
            seq_ref(e, id, CMD)?.notes.iter().filter(|n| l.step_at(n.start).is_some()).map(|n| n.pitch).collect()
        }
        Some(v) => {
            v.as_array().and_then(|a| a.iter().map(midi_byte).collect()).ok_or_else(|| bad(CMD, "`pitches` must be a list of pitches 0..127"))?
        }
    };
    pitches.sort_unstable();
    pitches.dedup();
    if pitches.is_empty() {
        return Err(bad(CMD, "no row to randomize: give at least one pitch in `pitches`, or add a note inside the clip"));
    }
    let rows = pitches.into_iter().map(|pitch| Ok((pitch, row_layout(e, CMD, p, id, pitch)?))).collect::<Result<Vec<_>>>()?;
    if rows.iter().fold(0_i64, |sum, (_, l)| sum.saturating_add(l.steps)) > MAX_STEPS {
        return Err(bad(CMD, TOO_MANY));
    }
    let (steps, velocity) = (bool_param(CMD, p, "steps", true)?, bool_param(CMD, p, "velocity", true)?);
    if !steps && !velocity {
        return Err(bad(CMD, "nothing to randomize: turn on `steps` or `velocity`"));
    }
    let density = int_param(CMD, p, "density", 0..=100)?.unwrap_or(50) as f64 / 100.0;
    let seed = match p.get("seed") {
        None | Some(Value::Null) => e.revision,
        Some(v) => v.as_u64().ok_or_else(|| bad(CMD, "`seed` must be a whole number, 0 or more"))?,
    };
    // Neighbouring seeds are spread apart first: the generator's first values from small seeds are alike.
    let mut rng = XorShift::new(seed.wrapping_add(1).wrapping_mul(0x9E37_79B9_7F4A_7C15));
    let mut unit = || (rng.next_signed() + 1.0) / 2.0;
    let (c, total, note_map) = edit_notes(e, CMD, id, |notes| {
        let mut sum = Counts::default();
        for (pitch, l) in rows {
            // Both values are drawn for every step, so `velocity` does not change which steps come on.
            let mut cells: Vec<i64> = (0..l.row.map_or(l.steps, |n| n.min(l.visible))).map(|s| l.cell(s)).collect();
            cells.sort_unstable();
            let drawn: HashMap<i64, Change> = cells
                .into_iter()
                .map(|cell| {
                    let (chance, v) = (unit(), SOFTEST + unit() * (128.0 - SOFTEST));
                    (cell, Change { on: steps.then_some(chance < density), velocity: velocity.then_some(v as u8) })
                })
                .collect();
            let c = change_row(notes, &l, pitch, 0..l.steps, |cell| drawn.get(&cell).copied().unwrap_or_default());
            sum.added += c.added;
            sum.removed += c.removed;
            sum.updated += c.updated;
            sum.added_swung.extend(c.added_swung);
        }
        sum
    })?;
    sync_step_swing_state(e, CMD, id, &c)?;
    Ok(json!({"seed": seed, "added": c.added, "removed": c.removed, "updated": c.updated, "notes": total, "note_map": note_map}))
}

fn step_swing(e: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "midi.step_swing";
    let id = clip_id(p, CMD)?;
    let percent = int_param(CMD, p, "amount", 0..=100)?.ok_or_else(|| bad(CMD, "`amount` must be 0..100"))?;
    // The sixteenths, whatever grid the steps were set with, and in a clip too short for one as well.
    let l = layout_of(e, CMD, id, SIXTEENTH, false)?;
    let new = swing_ticks(percent);
    // A row of triplets has no off-beat sixteenths, though one of its steps can start where a swung one would.
    let unswung: Vec<u8> = (0..=127).filter(|pitch| row_setting(e.session(), id, *pitch).is_some_and(|(_, len)| len % SHORTEST_SWUNG != 0)).collect();
    let old_state = swing_state(e.session(), id).unwrap_or_default();
    let mut next_id = old_state.notes.iter().map(|n| n.id).max().unwrap_or(0).saturating_add(1);
    let mut note_pool: HashMap<(u8, u8, i64, i64), VecDeque<SwungNote>> = HashMap::new();
    for entry in &old_state.notes {
        note_pool.entry((entry.channel, entry.pitch, entry.cur_start, entry.cur_len)).or_default().push_back(entry.clone());
    }
    let (mut before, mut after) = (Vec::new(), Vec::new());
    let mut keeps_end: Vec<bool> = Vec::new();
    let mut fresh: Vec<bool> = Vec::new();
    let mut hidden: BTreeSet<u64> = BTreeSet::new();
    let mut new_entries: Vec<Option<SwungNote>> = Vec::new();
    let mut note_orig_starts: Vec<Option<i64>> = Vec::new();
    let mut old_id_to_idx: HashMap<u64, usize> = HashMap::new();
    let (c, _, note_map) = edit_notes(e, CMD, id, |notes| {
        before = notes.iter().map(|(_, n)| *n).collect();
        keeps_end = vec![false; notes.len()];
        fresh = vec![false; notes.len()];
        new_entries = vec![None; notes.len()];
        note_orig_starts = vec![None; notes.len()];
        let mut counts = Counts::default();
        for (i, (_, n)) in notes.iter_mut().enumerate() {
            let tracked = note_pool.get_mut(&(n.channel, n.pitch, n.start, n.length)).and_then(VecDeque::pop_front);
            if let Some(mut entry) = tracked {
                // A note the clip hides stays where it is, and what is remembered of it stays too.
                if !(0..l.span).contains(&n.start) {
                    hidden.insert(entry.id);
                    if let Some(slot) = new_entries.get_mut(i) {
                        *slot = Some(entry);
                    }
                    continue;
                }
                // The nearest step decides, not an exact line: a clip moved a little off the grid keeps its swing.
                let step = l.nearest(entry.line);
                let on_off_beat = off_beat((l.bar_step + step) * l.len) && entry.line.saturating_add(new) < l.span;
                let delay = if on_off_beat { new } else { 0 };
                let start = if entry.clamped_start { entry.line.saturating_add(delay).max(0) } else { entry.line.saturating_add(delay) };
                let orig_end = entry.orig_start.saturating_add(entry.orig_len);
                let length = if entry.keeps_end && orig_end > start { orig_end - start } else { entry.orig_len };
                if let Some(slot) = keeps_end.get_mut(i) {
                    *slot = entry.keeps_end;
                }
                if let Some(slot) = note_orig_starts.get_mut(i) {
                    *slot = Some(entry.orig_start);
                }
                old_id_to_idx.insert(entry.id, i);
                if n.start != start || n.length != length {
                    n.start = start;
                    n.length = length;
                    counts.updated += 1;
                }
                if new > 0 && on_off_beat {
                    entry.cur_start = start;
                    entry.cur_len = length;
                    if let Some(slot) = new_entries.get_mut(i) {
                        *slot = Some(entry);
                    }
                }
                continue;
            }
            if !(0..l.span).contains(&n.start) || unswung.contains(&n.pitch) {
                continue;
            }
            let step = l.nearest(n.start);
            let start = l.start_at(step, new);
            if n.start == start || n.start != l.start_at(step, 0) {
                continue;
            }
            let end = n.start.saturating_add(n.length);
            let keeps = end.saturating_sub(l.origin).rem_euclid(SHORTEST_SWUNG) == 0 && end > start;
            let orig_start = n.start;
            let orig_len = n.length;
            let line = l.origin + step * l.len;
            let clamped_start = step == 0 && line < 0;
            if keeps {
                n.length = end - start;
            }
            n.start = start;
            counts.updated += 1;
            let note_id = next_id;
            next_id = next_id.saturating_add(1);
            if let Some(slot) = keeps_end.get_mut(i) {
                *slot = keeps;
            }
            if let Some(slot) = fresh.get_mut(i) {
                *slot = true;
            }
            if let Some(slot) = note_orig_starts.get_mut(i) {
                *slot = Some(orig_start);
            }
            if let Some(slot) = new_entries.get_mut(i) {
                *slot = Some(SwungNote {
                    id: note_id,
                    channel: n.channel,
                    pitch: n.pitch,
                    cur_start: n.start,
                    cur_len: n.length,
                    line,
                    clamped_start,
                    orig_start,
                    orig_len,
                    keeps_end: keeps,
                });
            }
        }
        after = notes.iter().map(|(_, n)| *n).collect();
        counts
    })?;
    if c.updated > 0 {
        let ctrls = &mut seq_mut(e, id, CMD)?.ctrls;
        let mut ctrl_pool: HashMap<(u8, u8, i64, i32), VecDeque<SwungCtrl>> = HashMap::new();
        for sc in &old_state.ctrls {
            ctrl_pool.entry((sc.channel, sc.key, sc.cur_tick, sc.value)).or_default().push_back(sc.clone());
        }
        let mut tracked_owners: Vec<Option<usize>> = vec![None; ctrls.len()];
        let mut target_ticks: Vec<Option<i64>> = vec![None; ctrls.len()];
        let mut old_ctrl_info: Vec<Option<(i64, bool)>> = vec![None; ctrls.len()];
        let old_ticks: Vec<i64> = ctrls.iter().map(|c| c.tick).collect();
        for (k, ctrl) in ctrls.iter().enumerate() {
            let CtrlKind::PolyPressure(key) = ctrl.kind else { continue };
            let Some(sc) = ctrl_pool.get_mut(&(ctrl.channel, key, ctrl.tick, ctrl.value)).and_then(VecDeque::pop_front) else {
                continue;
            };
            let Some(&note_idx) = old_id_to_idx.get(&sc.note) else { continue };
            if let Some(slot) = tracked_owners.get_mut(k) {
                *slot = Some(note_idx);
            }
            let target = if sc.follows {
                let orig_start = note_orig_starts.get(note_idx).and_then(|v| *v).unwrap_or(0);
                let after_start = after.get(note_idx).map_or(orig_start, |n| n.start);
                sc.orig_tick.saturating_add(after_start.saturating_sub(orig_start))
            } else {
                sc.orig_tick
            };
            if let Some(slot) = target_ticks.get_mut(k) {
                *slot = Some(target);
            }
            if let Some(slot) = old_ctrl_info.get_mut(k) {
                *slot = Some((sc.orig_tick, sc.follows));
            }
        }
        let outcomes = pressure_follows_swing(ctrls, &before, &after, (&keeps_end, &fresh), &tracked_owners, &target_ticks);
        let mut new_state = SwingState { notes: new_entries.iter().filter_map(Clone::clone).collect(), ctrls: Vec::new() };
        for (k, (ctrl, outcome)) in ctrls.iter().zip(outcomes).enumerate() {
            let (CtrlKind::PolyPressure(key), Some((note_idx, moved_with_owner))) = (ctrl.kind, outcome) else { continue };
            let Some(Some(note_e)) = new_entries.get(note_idx) else { continue };
            let was = old_ticks.get(k).copied().unwrap_or(ctrl.tick);
            // Where a move was held back by another note, the event keeps what it was recorded with: the next call decides again.
            let (orig_tick, follows) = match old_ctrl_info.get(k).and_then(|v| *v) {
                Some((orig, follows)) => (orig, follows),
                None => (was, moved_with_owner),
            };
            new_state.ctrls.push(SwungCtrl {
                note: note_e.id,
                channel: ctrl.channel,
                key,
                value: ctrl.value,
                cur_tick: ctrl.tick,
                orig_tick,
                follows,
            });
        }
        new_state.ctrls.extend(old_state.ctrls.iter().filter(|c| hidden.contains(&c.note)).cloned());
        ctrls.sort_by_key(|c| c.tick);
        if !set_swing_state(e.session_mut(), id, &new_state) {
            return Err(bad(CMD, TOO_MANY_SWUNG));
        }
    } else if percent == 0 {
        // Nothing sounding is late any more. What the clip's end hides stays remembered.
        let still = SwingState {
            notes: new_entries.into_iter().flatten().collect(),
            ctrls: old_state.ctrls.iter().filter(|c| hidden.contains(&c.note)).cloned().collect(),
        };
        if still != old_state {
            set_swing_state(e.session_mut(), id, &still);
        }
    }
    let key = step_swing_key(id);
    let kept = (percent > 0).then_some(percent as f64);
    if e.session().edit.values.get(&key).copied() != kept {
        let values = &mut e.session_mut().edit.values;
        match kept {
            Some(v) => values.insert(key, v),
            None => values.remove(&key),
        };
    }
    Ok(json!({"swing": percent, "moved": c.updated, "note_map": note_map}))
}

fn step_row(e: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "midi.step_row";
    let id = clip_id(p, CMD)?;
    let pitch = pitch_param(CMD, p)?;
    let total = seq_ref(e, id, CMD)?.notes.len();
    let prefix = step_row_prefix(id);
    let [length_key, size_key] = ["length", "size"].map(|name| format!("{prefix}{pitch}.{name}"));
    if bool_param(CMD, p, "reset", false)? {
        if [&length_key, &size_key].iter().any(|key| e.session().edit.values.contains_key(*key)) {
            let values = &mut e.session_mut().edit.values;
            values.remove(&length_key);
            values.remove(&size_key);
        }
        return Ok(json!({"pitch": pitch, "length": null, "step_size": null, "added": 0, "removed": 0, "notes": total, "note_map": []}));
    }
    let given = |key| p.get(key).filter(|v| !v.is_null());
    if given("length").is_none() && given("step_size").is_none() {
        return Err(bad(CMD, "give `length`, `step_size` or `reset`"));
    }
    let setting = row_setting(e.session(), id, pitch);
    let width = match given("step_size") {
        None => setting.map_or(SIXTEENTH, |(_, len)| len),
        Some(v) => v.as_str().and_then(parse_step).ok_or_else(|| {
            bad(
                CMD,
                "`step_size` must be one of \"1/1\", \"1/2\", \"1/4\", \"1/8\", \"1/16\", \"1/32\", \"1/64\", or one of them with T for triplets",
            )
        })?,
    };
    let mut new = layout_of(e, CMD, id, width, true)?;
    if new.steps > MAX_STEPS {
        return Err(bad(CMD, TOO_MANY));
    }
    let length = match int_param(CMD, p, "length", 1..=new.steps)? {
        Some(n) => n,
        None => match setting {
            Some((n, _)) if n > new.steps => {
                return Err(bad(CMD, format!("the row's {n} steps don't fit in the clip at this width: give `length` too")));
            }
            Some((n, _)) => n,
            None => new.steps,
        },
    };
    // The steps as they are now: the row's own, or the sixteenths of an ordinary row.
    let own = own_layout(e, CMD, id, pitch);
    let existing = own.is_some();
    let mut old = match own {
        Some(l) => l,
        None => layout_of(e, CMD, id, SIXTEENTH, true).or_else(|_| layout_of(e, CMD, id, width, true))?,
    };
    let visible = old.visible;
    let seq = &seq_ref(e, id, CMD)?.notes;
    // What the clip's end hides of an ordinary row is no repeat of the pattern: it stays as it is.
    if existing {
        old.reach_hidden(seq.iter(), pitch);
    }
    new.row = Some(length);
    let before = swing_state(e.session(), id).unwrap_or_default();
    let key = |n: &Note| (n.channel, n.start, n.length);
    let entry_key = |w: &SwungNote| (w.channel, w.cur_start, w.cur_len);
    let remembered: HashMap<_, &SwungNote> = before.notes.iter().filter(|w| w.pitch == pitch).map(|w| (entry_key(w), w)).collect();
    // In a row every note that sounds belongs to a step. In an ordinary row only one that starts on a step is taken up.
    let step_of = |n: &Note| {
        old.step_at(n.start)?;
        let start = remembered.get(&key(n)).map_or(n.start, |w| w.orig_start);
        if existing { old.step_at(start) } else { old.on_step(start) }
    };
    // Each with its index in the clip.
    let mut held: BTreeMap<i64, Vec<(usize, Straight)>> = BTreeMap::new();
    for (i, n) in seq.iter().enumerate().filter(|(_, n)| n.pitch == pitch) {
        if let Some(step) = step_of(n) {
            held.entry(step).or_default().push((i, Straight::of(&old, n, remembered.get(&key(n)).copied())));
        }
    }
    // For each step number of a row, the first clip step that holds a note, one the clip shows before a hidden one.
    let mut firsts: HashMap<i64, i64> = HashMap::new();
    // A first step that the clip start cuts holds its note at the start, wherever its step is: a full one comes first.
    let cut = i64::from(old.origin < 0);
    for step in held.range(cut..).chain(held.range(..cut)).map(|(step, _)| step) {
        let cell = old.cell(*step);
        if *step < visible || old.row.is_some_and(|n| cell.saturating_sub(old.bar_step).rem_euclid(n) >= visible) {
            firsts.entry(cell).or_insert(*step);
        }
    }
    // Whether the notes of `step` are those a repeat of step `from` has there.
    let repeats = |from: i64, step: i64| match (held.get(&from), held.get(&step)) {
        (Some(a), Some(b)) => a.len() == b.len() && a.iter().zip(b).all(|((_, a), (_, b))| a.repeat(&old, from, step) == b.note),
        _ => false,
    };
    // The clip start also cuts the repeat of a note that lies before its step: the pattern is then taken from a full one.
    let full = held.range(1..visible).map(|(step, _)| *step).find(|step| old.cell(*step) == old.cell(0));
    if let Some(full) = full.filter(|full| firsts.get(&old.cell(0)) == Some(&0) && repeats(*full, 0)) {
        firsts.insert(old.cell(0), full);
    }
    // A hidden note that is no repeat was there before the row was set up: it stays as it is.
    let own = |step: i64| step < visible || firsts.get(&old.cell(step)).is_some_and(|from| *from == step || repeats(*from, step));
    let foreign: Vec<i64> = held.keys().copied().filter(|step| existing && !own(*step)).collect();
    held.retain(|step, _| !foreign.contains(step));
    let in_row: HashSet<usize> = held.values().flatten().map(|(i, _)| *i).collect();
    if existing {
        new.reach_hidden(in_row.iter().filter_map(|i| seq.get(*i)), pitch);
    }
    let moved_keys: HashSet<_> = in_row.iter().filter_map(|i| seq.get(*i)).map(key).collect();
    // The clip step each step of the new pattern is taken from. A step number the row had keeps its content; any other
    // takes what is in the clip step where it first plays.
    let source = |cell: i64| match old.row {
        Some(n) if cell < n => firsts.get(&cell).copied(),
        _ => Some(cell.saturating_sub(new.bar_step).rem_euclid(length)),
    };
    let pattern = |step: i64| source(new.cell(step)).and_then(|from| Some((from, held.get(&from)?)));
    let total_after = (0..new.steps).fold(seq.len() - held.values().map(Vec::len).sum::<usize>(), |sum, step| {
        sum.saturating_add(pattern(step).map_or(0, |(_, notes)| notes.len()))
    });
    if total_after > seq.len().max(MAX_EVENTS) {
        return Err(bad(CMD, "the clip cannot hold that many notes"));
    }
    let (mut added, mut removed) = (0, 0);
    let mut swung = Vec::new();
    let (_, total, note_map) = edit_notes(e, CMD, id, |notes| {
        let (row, mut rest): (Vec<Tracked>, Vec<Tracked>) =
            std::mem::take(notes).into_iter().partition(|(was, _)| was.is_some_and(|i| in_row.contains(&i)));
        // The notes that stay, so that no repeat lands on one of them.
        let stay: HashSet<(u8, i64)> = rest.iter().filter(|(_, n)| n.pitch == pitch).map(|(_, n)| (n.channel, n.start)).collect();
        let place = |n: &Note| (n.channel, n.start, n.length, n.velocity, n.release_velocity);
        let mut were: HashMap<_, Vec<Tracked>> = HashMap::new();
        for was in row {
            were.entry(place(&was.1)).or_default().push(was);
        }
        for step in 0..new.steps {
            let Some((from, pattern)) = pattern(step) else { continue };
            for (_, n) in pattern {
                let (note, entry) = n.moved(&old, from, &new, step);
                if stay.contains(&(note.channel, note.start)) {
                    continue;
                }
                swung.extend(entry);
                // A note that is as it was keeps its place in the MIDI Editor's selection.
                match were.get_mut(&place(&note)).and_then(Vec::pop) {
                    Some(was) => rest.push(was),
                    None => {
                        added += 1;
                        rest.push((None, note));
                    }
                }
            }
        }
        removed = were.values().map(Vec::len).sum();
        *notes = rest;
        Counts { added, removed, ..Counts::default() }
    })?;
    // The clip forgets where the notes of the row were and remembers the new ones. One that stayed keeps its entry, which its
    // aftertouch belongs to.
    let mut next_id = before.notes.iter().map(|n| n.id).max().unwrap_or(0).saturating_add(1);
    let (mut were, mut kept): (Vec<_>, Vec<_>) = before.notes.iter().cloned().partition(|w| w.pitch == pitch && moved_keys.contains(&entry_key(w)));
    for n in swung {
        if let Some(i) = were.iter().position(|w| *w == SwungNote { id: w.id, ..n.clone() }) {
            kept.push(were.swap_remove(i));
        } else {
            kept.push(SwungNote { id: next_id, ..n });
            next_id = next_id.saturating_add(1);
        }
    }
    kept.sort_by_key(|n| n.id);
    let ids: HashSet<u64> = kept.iter().map(|n| n.id).collect();
    let ctrls = before.ctrls.iter().filter(|c| ids.contains(&c.note)).cloned().collect();
    let state = SwingState { notes: kept, ctrls };
    if state != before && !set_swing_state(e.session_mut(), id, &state) {
        return Err(bad(CMD, TOO_MANY_SWUNG));
    }
    if setting != Some((length, width)) {
        let values = &mut e.session_mut().edit.values;
        values.insert(length_key, length as f64);
        values.insert(size_key, width as f64);
    }
    Ok(json!({"pitch": pitch, "length": length, "step_size": new.label, "added": added, "removed": removed, "notes": total, "note_map": note_map}))
}

fn step_grid(e: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "midi.step_grid";
    let id = clip_id(p, CMD)?;
    let mut own: BTreeMap<u8, Layout> = BTreeMap::new();
    if p.get("grid").is_none_or(Value::is_null) {
        own.extend((0..=127).filter_map(|pitch| Some((pitch, own_layout(e, CMD, id, pitch)?))));
    }
    // A clip too short for a sixteenth can still hold rows of a finer width: the grid is then the first of theirs.
    let l = layout(e, CMD, p, id).or_else(|err| {
        let first = own.keys().next().and_then(|pitch| own_layout(e, CMD, id, *pitch));
        first.map(|l| Layout { row: None, ..l }).ok_or(err)
    })?;
    let seq = seq_ref(e, id, CMD)?;
    // One entry per (pitch, step): a step holds at most one note in the grid, the earliest.
    // The notes may be unsorted (a loader or a hand edit), so the earliest start decides, and the last of notes that
    // start together, as in `step_set`.
    let mut rows: BTreeMap<u8, BTreeMap<i64, (i64, u8)>> = BTreeMap::new();
    rows.extend(own.keys().map(|pitch| (*pitch, BTreeMap::new())));
    for n in &seq.notes {
        let row = own.get(&n.pitch).unwrap_or(&l);
        if let Some(step) = row.step_at(n.start).map(|step| row.cell(step)) {
            let held = rows.entry(n.pitch).or_default().entry(step).or_insert((n.start, n.velocity));
            if n.start <= held.0 {
                *held = (n.start, n.velocity);
            }
        }
    }
    let rows: Vec<Value> = rows
        .into_iter()
        .map(|(pitch, steps)| {
            let steps: Vec<Value> = steps.into_iter().map(|(step, (_, velocity))| json!({"step": step, "velocity": velocity})).collect();
            let mut row = json!({"pitch": pitch, "steps": steps});
            if let Some(l) = own.get(&pitch) {
                row["length"] = l.row.into();
                row["step_size"] = l.label.clone().into();
            }
            row
        })
        .collect();
    Ok(json!({"clip": id, "grid": l.label, "swing": l.percent, "steps": l.steps, "origin_ticks": l.origin, "bar_step": l.bar_step, "rows": rows}))
}
