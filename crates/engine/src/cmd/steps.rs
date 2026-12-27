//! Step grid on a MIDI clip: set or clear one step of one pitch, fill or randomize rows, swing the off-beat steps, give a
//! row its own length and step width, and read the grid back.
//! Turning a step on adds a note at its start, one step long. A note belongs to the step whose start is nearest.
use super::midi::{note_map, pressure_follows, seq_mut, seq_ref};
use super::{CommandSpec, always, bad, clip_id};
use crate::clip_effects::{step_row_prefix, step_swing_key};

use crate::{Engine, Result, cmd};
use serde_json::{Value, json};
use soundcraft_midi::{CtrlKind, MAX_EVENTS, Note, XorShift};
use soundcraft_model::{ClipId, Session};
use soundcraft_time::TICKS_PER_QUARTER;
use std::collections::{BTreeMap, HashMap, HashSet};

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(
            "midi.step_set",
            "Set Step",
            [],
            None,
            "{clip, pitch: 0..127, step: n, on: bool, velocity?: 1..127, grid?: \"1/1\"|\"1/2\"|\"1/4\"|\"1/8\"|\"1/16\" (default)|\"1/32\"|\"1/64\"} → {on, step, pitch, added, removed, updated, notes, note_map}; steps are 0-based and lie on the grid of the song's bars, so step 0 starts at the grid line nearest to the clip start (counted from the bar the clip begins in) and the others follow at even distances, also past a bar the grid doesn't fill, so there two clips can have their steps in different places; a step at either end counts when at least half of it is in the clip; a note belongs to the step whose start is nearest to its own; idempotent: on adds one note of that pitch, one step long (velocity default 100; a step 0 that starts before the clip gets its note at the clip start, shorter by the part before it); if the step already holds one, nothing changes unless `velocity` is given, which changes only its velocity; off removes the notes of that pitch that belong to the step; a call that changes nothing adds no undo step; in a row set up with midi.step_row, without `grid`, `step` is one of the row's own steps and the change is made in every repeat",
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
            "{clip, amount: 0..100} → {swing, moved, note_map}; delays every second sixteenth, counted from the start of the bar the clip begins in, at 100 by a third of a sixteenth (as `swing` in event.quantize); moves the notes that start on those sixteenths or where the present swing puts them, and steps set later land there too; notes placed elsewhere by hand stay",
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

    /// The clip step `n` starts on, straight or swung, if it starts on one.
    fn on_step(&self, n: &Note) -> Option<i64> {
        self.step_at(n.start).filter(|step| n.start == self.start_at(*step, 0) || n.start == self.start_at(*step, self.swing))
    }

    /// The step whose start is nearest to `tick`, the earlier of two that are equally near, also outside the clip. A note
    /// where the swing puts an off-beat is that step's, also in a grid so fine that the next step's start is nearer.
    fn nearest(&self, tick: i64) -> i64 {
        let at = tick.saturating_sub(self.origin);
        let late = if off_beat(at.saturating_add(self.bar_step * self.len).saturating_sub(self.swing)) { self.swing } else { 0 };
        (at - late).saturating_add((self.len - 1) / 2).div_euclid(self.len)
    }

    /// Where a note of `step` starts when off-beats are `swing` ticks late. The first step's is not before the clip, and
    /// a step whose swung note would no longer be in the clip stays straight.
    fn start_at(&self, step: i64, swing: i64) -> i64 {
        let line = self.origin + step * self.len;
        let late = if off_beat((self.bar_step + step) * self.len) && (line + swing < self.span || line >= self.span) { swing } else { 0 };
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
                new.push((None, Note { pitch, velocity: c.velocity.unwrap_or(100), release_velocity: 64, channel: 0, start, length }));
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
    layout_of(e, cmd, id, TICKS_PER_QUARTER * 4 / denom)
}

/// The steps of width `len` ticks.
fn layout_of(e: &Engine, cmd: &str, id: ClipId, len: i64) -> Result<Layout> {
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
    layout_of(e, cmd, id, len).ok().map(|l| Layout { row: Some(steps), ..l })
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
        }
        sum
    })?;
    Ok(json!({"seed": seed, "added": c.added, "removed": c.removed, "updated": c.updated, "notes": total, "note_map": note_map}))
}

fn step_swing(e: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "midi.step_swing";
    let id = clip_id(p, CMD)?;
    let percent = int_param(CMD, p, "amount", 0..=100)?.ok_or_else(|| bad(CMD, "`amount` must be 0..100"))?;
    // The sixteenths, whatever grid the steps were set with.
    let l = layout(e, CMD, &json!({}), id)?;
    let new = swing_ticks(percent);
    // A row of triplets has no off-beat sixteenths, though one of its steps can start where a swung one would.
    let unswung: Vec<u8> = (0..=127).filter(|pitch| row_setting(e.session(), id, *pitch).is_some_and(|(_, len)| len % SHORTEST_SWUNG != 0)).collect();
    let (mut before, mut after, mut ends) = (Vec::new(), Vec::new(), BTreeMap::new());
    let (c, _, note_map) = edit_notes(e, CMD, id, |notes| {
        before = notes.iter().map(|(_, n)| *n).collect();
        let mut counts = Counts::default();
        for (_, n) in notes.iter_mut().filter(|(_, n)| (0..l.span).contains(&n.start) && !unswung.contains(&n.pitch)) {
            let step = l.nearest(n.start);
            let start = l.start_at(step, new);
            // Late on a step that is no off-beat, too: the clip was moved by a sixteenth after it got its swing.
            let late = l.origin + step * l.len + l.swing;
            if n.start == start || ![l.start_at(step, 0), l.start_at(step, l.swing), late].contains(&n.start) {
                continue;
            }
            // A note that ends on the grid keeps its end, so it does not run into the next step; any other keeps its length.
            let end = n.start.saturating_add(n.length);
            if end.saturating_sub(l.origin).rem_euclid(SHORTEST_SWUNG) == 0 && end > start {
                n.length = end - start;
            }
            n.start = start;
            let end = start.saturating_add(n.length);
            ends.entry((n.channel, n.pitch, start)).and_modify(|e: &mut i64| *e = end.max(*e)).or_insert(end);
            counts.updated += 1;
        }
        // With the lengths they had: a start that moves while the end stays is no trim here.
        after = before.iter().zip(notes.iter()).map(|(old, (_, new))| Note { start: new.start, ..*old }).collect();
        counts
    })?;
    if c.updated > 0 {
        let ctrls = &mut seq_mut(e, id, CMD)?.ctrls;
        let ticks: Vec<i64> = ctrls.iter().map(|c| c.tick).collect();
        pressure_follows(ctrls, &before, &after, false);
        // Where the note's end stayed, what would go past it stops there, still on the note unless it is the release.
        for (c, was) in ctrls.iter_mut().zip(ticks).filter(|(c, was)| c.tick > *was) {
            let CtrlKind::PolyPressure(key) = c.kind else { continue };
            let last = i64::from(c.value != 0);
            let begun = ends.range((c.channel, key, i64::MIN)..=(c.channel, key, c.tick));
            // A shorter note can begin and end while the one the event belongs to goes on.
            let note = begun.clone().rev().find(|(_, end)| **end - last >= was).or_else(|| begun.clone().next_back());
            if let Some((_, end)) = note {
                c.tick = c.tick.min(end - last).max(was);
            }
        }
        ctrls.sort_by_key(|c| c.tick);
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
    let mut new = layout_of(e, CMD, id, width)?;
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
        None => layout_of(e, CMD, id, SIXTEENTH).or_else(|_| layout_of(e, CMD, id, width))?,
    };
    let visible = old.visible;
    let seq = &seq_ref(e, id, CMD)?.notes;
    // What the clip's end hides of an ordinary row is no repeat of the pattern: it stays as it is.
    if existing {
        old.reach_hidden(seq.iter(), pitch);
        new.reach_hidden(seq.iter(), pitch);
    }
    new.row = Some(length);
    // In a row every note that sounds belongs to a step. In an ordinary row only one that starts on a step is taken up.
    let step_of = |n: &Note| if existing { old.step_at(n.start) } else { old.on_step(n) };
    let mut held: BTreeMap<i64, Vec<Note>> = BTreeMap::new();
    for n in seq.iter().filter(|n| n.pitch == pitch) {
        if let Some(step) = step_of(n) {
            held.entry(step).or_default().push(*n);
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
    let (_, total, note_map) = edit_notes(e, CMD, id, |notes| {
        let (row, mut rest): (Vec<Tracked>, Vec<Tracked>) =
            std::mem::take(notes).into_iter().partition(|(_, n)| n.pitch == pitch && step_of(n).is_some());
        // The notes that stay, so that no repeat lands on one of them.
        let stay: HashSet<(u8, i64)> = rest.iter().filter(|(_, n)| n.pitch == pitch).map(|(_, n)| (n.channel, n.start)).collect();
        let place = |n: &Note| (n.channel, n.start, n.length, n.velocity, n.release_velocity);
        let mut were: HashMap<_, Vec<Tracked>> = HashMap::new();
        for was in row {
            were.entry(place(&was.1)).or_default().push(was);
        }
        for step in 0..new.steps {
            let Some((from, pattern)) = pattern(step) else { continue };
            let (old_line, line) = (old.origin + from * old.len, new.origin + step * new.len);
            for n in pattern {
                let start = if old.on_step(n).is_some() {
                    new.start_at(step, new.swing)
                } else {
                    // A note beside its step keeps its distance, as far as it stays that step's.
                    (line + (n.start - old_line).clamp(-((new.len - 1) / 2), new.len / 2)).max(0)
                };
                // A note one step long stays one step long.
                let whole = n.start.saturating_add(n.length) == old_line + old.len;
                let length = if whole { line + new.len - start } else { n.length };
                if stay.contains(&(n.channel, start)) {
                    continue;
                }
                let note = Note { start, length, ..*n };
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
        Counts { added, removed, updated: 0 }
    })?;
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
