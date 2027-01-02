//! MIDI editing operations (Event Operations): quantize, transpose, reverse, invert, time scale, velocity,
//! duration, humanize, split.
//!
//! The note operations work in place on a slice of notes and never change the slice length, so they
//! can be applied to a selection. Randomised operations use a deterministic [`XorShift`] seeded
//! with [`DEFAULT_SEED`] (or an explicit seed via the `*_with_seed` variants).

use crate::{CtrlEvent, CtrlKind, Note, XorShift};
use std::cmp::Reverse;
use std::collections::BinaryHeap;

/// Seed used by [`quantize`] and [`change_velocity`] for their random components.
pub const DEFAULT_SEED: u64 = 0x5EED_50DC_4AF7_0001;

fn unit(x: f32) -> f64 {
    if x.is_finite() { f64::from(x).clamp(0.0, 1.0) } else { 0.0 }
}

fn round_i64(x: f64) -> i64 {
    if x.is_finite() { x.round().clamp(i64::MIN as f64, i64::MAX as f64) as i64 } else { 0 }
}

/// Options for [`quantize`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct QuantizeOptions {
    /// Grid spacing in ticks (e.g. 240 = 1/16 note at 960 PPQ). Values <= 0 make quantize a no-op.
    pub grid_ticks: i64,
    /// How far notes move towards the grid line, 0..=1 (1 = all the way).
    pub strength: f32,
    /// Swing, 0..=1: every second grid line is delayed by `swing * grid / 3`, so 1.0 gives a
    /// triplet feel.
    pub swing: f32,
    /// Only notes within this fraction of half a grid step of their target are moved
    /// (1 = all notes).
    pub include_within: f32,
    /// Notes closer than this fraction of half a grid step to their target are left alone
    /// (0 = none excluded).
    pub exclude_within: f32,
    /// Also quantize note ends to the grid.
    pub quantize_ends: bool,
    /// Keep each note's length when its start moves (otherwise the end stays put). Ignored when
    /// `quantize_ends` is set.
    pub preserve_duration: bool,
    /// Random offset after quantizing, 0..=1 fraction of half a grid step.
    pub random: f32,
}

impl Default for QuantizeOptions {
    fn default() -> Self {
        Self {
            grid_ticks: 240,
            strength: 1.0,
            swing: 0.0,
            include_within: 1.0,
            exclude_within: 0.0,
            quantize_ends: false,
            preserve_duration: true,
            random: 0.0,
        }
    }
}

/// The swung grid line nearest to `t`.
fn nearest_line(t: i64, grid: i64, swing: f64) -> i64 {
    let swing_off = round_i64(swing * grid as f64 / 3.0);
    let k = t.saturating_add(grid / 2).div_euclid(grid);
    let mut best = i64::MAX;
    let mut best_d = u64::MAX;
    for kk in [k.saturating_sub(1), k, k.saturating_add(1)] {
        let line = kk.saturating_mul(grid).saturating_add(if kk.rem_euclid(2) == 1 { swing_off } else { 0 });
        let d = line.abs_diff(t);
        if d < best_d {
            best_d = d;
            best = line;
        }
    }
    best
}

/// Quantizes note starts (and optionally ends) to a grid. See [`QuantizeOptions`].
pub fn quantize(notes: &mut [Note], opts: &QuantizeOptions) {
    quantize_with_seed(notes, opts, DEFAULT_SEED);
}

/// [`quantize`] with an explicit seed for the `random` component.
pub fn quantize_with_seed(notes: &mut [Note], opts: &QuantizeOptions, seed: u64) {
    let grid = opts.grid_ticks;
    if grid <= 0 {
        return;
    }
    let strength = unit(opts.strength);
    let swing = unit(opts.swing);
    let include = unit(opts.include_within);
    let exclude = unit(opts.exclude_within);
    let random = unit(opts.random);
    let half = grid as f64 / 2.0;
    let mut rng = XorShift::new(seed);

    for n in notes.iter_mut() {
        let old_start = n.start;
        let old_end = n.end();
        let target = nearest_line(old_start, grid, swing);
        let d = target.saturating_sub(old_start);
        let dist = d.unsigned_abs() as f64;
        if include < 1.0 && dist > include * half {
            continue;
        }
        if dist < exclude * half {
            continue;
        }
        let mut new_start = old_start.saturating_add(round_i64(d as f64 * strength));
        if random > 0.0 {
            new_start = new_start.saturating_add(round_i64(rng.next_signed() * random * half));
        }
        n.start = new_start;
        n.length = if opts.quantize_ends {
            let end_target = nearest_line(old_end, grid, swing);
            let new_end = old_end.saturating_add(round_i64(end_target.saturating_sub(old_end) as f64 * strength));
            new_end.saturating_sub(new_start)
        } else if opts.preserve_duration {
            n.length
        } else {
            old_end.saturating_sub(new_start)
        }
        .max(1);
    }
}

/// Transposes notes by `semitones`. Pitches are **clamped** to 0..=127 (notes are never
/// dropped, so the slice length is unchanged); notes pushed past either end pile up on 0 or 127.
pub fn transpose(notes: &mut [Note], semitones: i32) {
    for n in notes.iter_mut() {
        n.pitch = i32::from(n.pitch).saturating_add(semitones).clamp(0, 127) as u8;
    }
}

/// Plays the notes backwards within their own span, from the earliest start to the latest end:
/// the last note to end becomes the first to start. Each note keeps its length, pitch and
/// velocity, so reversing twice restores the notes. The caller re-sorts.
pub fn reverse(notes: &mut [Note]) {
    let (Some(first), Some(last)) = (notes.iter().map(|n| n.start).min(), notes.iter().map(Note::end).max()) else { return };
    for n in notes.iter_mut() {
        n.start = first.saturating_add(last.saturating_sub(n.end()));
    }
}

/// The lane `kind` belongs to when controllers are reversed in time, `None` for what stays put: polyphonic aftertouch
/// goes with its note, data entry and parameter selection (CC 6, 38, 96 to 101) only mean something in their order, and
/// the channel mode messages (CC 120 and up) hold no value. Bank select and program change are one lane, the patch.
fn reversed_lane(kind: CtrlKind) -> Option<u8> {
    match kind {
        CtrlKind::Cc(6 | 38 | 96..=101 | 120..) | CtrlKind::PolyPressure(_) => None,
        CtrlKind::Cc(0 | 32) | CtrlKind::Program => Some(PATCH),
        CtrlKind::Cc(n) => Some(n),
        CtrlKind::PitchBend => Some(128),
        CtrlKind::ChannelPressure => Some(129),
    }
}

const PATCH: u8 = 130;

/// The values of a lane in `span`, each from its tick up to the next one's, played backwards: where each begins now. The
/// value before the span, when there is one in `steps` (in tick order), goes to the end; otherwise the first one in the
/// span lasts until there. At `back` the lane gets the last value again, unless it has it. Empty when nothing in the span
/// sets a value.
fn backwards<T: Copy + PartialEq>(steps: &[(i64, T)], span: &std::ops::Range<i64>, back: i64) -> Vec<(i64, T)> {
    let before = steps.iter().rev().find(|(tick, _)| *tick < span.start).map(|(_, value)| *value);
    let mut inside: Vec<(i64, T)> = Vec::new();
    for step in steps.iter().filter(|(tick, _)| span.contains(tick)) {
        // Of the events on one tick only the last one's value is held.
        match inside.last_mut().filter(|held| held.0 == step.0) {
            Some(held) => *held = *step,
            None => inside.push(*step),
        }
    }
    let (Some(&(first, mut left)), Some(&(_, last))) = (inside.first(), inside.last()) else { return Vec::new() };
    let mirrored = |tick: i64| span.start.saturating_add(span.end.saturating_sub(tick));
    // Each value begins where the one after it did, and the last one at the start.
    let mut end = span.end;
    let mut reversed = Vec::with_capacity(inside.len() + 2);
    for (tick, value) in inside.into_iter().rev() {
        reversed.push((mirrored(end), value));
        end = tick;
    }
    if let Some(before) = before.filter(|_| first > span.start) {
        reversed.push((mirrored(first), before));
        left = before;
    }
    if left != last && back > span.start {
        reversed.push((back, last));
    }
    reversed
}

/// [`backwards`] for the patch of one channel, whose bank selects and program changes are `events` in tick order. A bank
/// only counts from the next program change on, so each patch is written out as both, together. Without a program change
/// in the span nothing sounds different there and the banks stay: `None`.
fn patches_backwards(events: &[CtrlEvent], span: &std::ops::Range<i64>, back: i64) -> Option<Vec<CtrlEvent>> {
    const BANKS: [u8; 2] = [0, 32];
    let mut bank = [None; 2];
    let mut steps = Vec::new();
    for c in events.iter().filter(|c| c.tick < span.end) {
        match BANKS.iter().position(|n| c.kind == CtrlKind::Cc(*n)) {
            Some(part) => bank.iter_mut().skip(part).take(1).for_each(|b| *b = Some(c.value)),
            None => steps.push((c.tick, (bank, c.value))),
        }
    }
    let channel = events.first()?.channel;
    let patches = backwards(&steps, span, back);
    let selected = patches.last()?.1.0;
    let mut reversed = Vec::new();
    // A part of the bank that only some patches select is 0 for the others, as it is when nothing selects one.
    let used = [0, 1].map(|part| bank.get(part).is_some_and(Option::is_some));
    let select = |tick: i64, bank: [Option<i32>; 2]| {
        let parts = BANKS.into_iter().zip(bank).zip(used).filter(|(_, used)| *used);
        parts.map(move |((n, value), _)| CtrlEvent { tick, channel, kind: CtrlKind::Cc(n), value: value.unwrap_or(0) })
    };
    for (tick, (bank, value)) in patches {
        reversed.extend(select(tick, bank));
        reversed.push(CtrlEvent { tick, channel, kind: CtrlKind::Program, value });
    }
    // A bank that waits for a program change after the span.
    if bank != selected {
        reversed.extend(select(back, bank));
    }
    Some(reversed)
}

/// Plays each controller lane (one controller on one channel) backwards within `span`, the ticks its notes cover, in a
/// clip that plays the ticks before `end`. An event holds its value up to the next one, so the values keep the time they
/// are held for. A lane with no event before the span keeps its first value until the span ends, as the one before that
/// is not known. After the span, or on the last tick the clip plays, each lane gets back the value it had there: what
/// follows sounds as before, and no pedal stays down.
///
/// The events of polyphonic aftertouch keep their order, and the new events come before the others of their tick: sort by
/// tick (stably) afterwards.
pub fn reverse_ctrls(ctrls: &mut Vec<CtrlEvent>, span: std::ops::Range<i64>, end: i64) {
    let mut lanes = std::collections::BTreeMap::<(u8, u8), Vec<CtrlEvent>>::new();
    for c in ctrls.iter().filter(|c| c.tick >= 0 || span.contains(&c.tick)) {
        if let Some(lane) = reversed_lane(c.kind) {
            lanes.entry((c.channel, lane)).or_default().push(*c);
        }
    }
    let back = span.end.min(end.saturating_sub(1));
    let mut reversed = Vec::new();
    lanes.retain(|(channel, lane), events| {
        events.sort_by_key(|c| c.tick);
        if *lane == PATCH {
            return patches_backwards(events, &span, back).map(|patches| reversed.extend(patches)).is_some();
        }
        let Some(kind) = events.first().map(|c| c.kind) else { return false };
        let steps: Vec<_> = events.iter().map(|c| (c.tick, c.value)).collect();
        let values = backwards(&steps, &span, back);
        // The value the lane gets back is not needed where an event sets the next one.
        let follows = back == span.end && steps.iter().any(|(tick, _)| *tick == back);
        let channel = *channel;
        reversed.extend(values.into_iter().filter(|(tick, _)| !follows || *tick < back).map(|(tick, value)| CtrlEvent {
            tick,
            channel,
            kind,
            value,
        }));
        true
    });
    let moves = |c: &CtrlEvent| span.contains(&c.tick) && reversed_lane(c.kind).is_some_and(|lane| lanes.contains_key(&(c.channel, lane)));
    // Values that are the same backwards leave the list as it is.
    let sorted = |mut events: Vec<CtrlEvent>| {
        events.sort_by_key(|c| (c.channel, reversed_lane(c.kind), c.tick));
        events
    };
    if sorted(reversed.clone()) == sorted(ctrls.iter().copied().filter(|c| moves(c)).collect()) {
        return;
    }
    reversed.extend(ctrls.iter().filter(|c| !moves(c)));
    *ctrls = reversed;
}

/// Mirrors the pitches between the highest and the lowest: those two swap and the rest follow,
/// so the notes keep their range (and stay within 0..=127). Inverting twice restores the notes.
pub fn invert(notes: &mut [Note]) {
    let (Some(low), Some(high)) = (notes.iter().map(|n| n.pitch).min(), notes.iter().map(|n| n.pitch).max()) else { return };
    for n in notes.iter_mut() {
        // `high - pitch` and the sum both stay within low..=high, so neither can overflow.
        n.pitch = low + (high - n.pitch);
    }
}

/// Where `tick` lands when its distance from `anchor` is scaled by `num / den`, rounded to the
/// nearest tick (halves round up). The result saturates at the ends of the `i64` range; a `den`
/// of 0 or less leaves the tick where it is.
pub fn scale_tick(tick: i64, anchor: i64, num: i64, den: i64) -> i64 {
    if den <= 0 {
        return tick;
    }
    let (offset, den) = (i128::from(tick) - i128::from(anchor), i128::from(den));
    // `offset * num / den` rounded half up is `floor((2 * offset * num + den) / (2 * den))`.
    let scaled = offset.checked_mul(i128::from(num)).and_then(|x| x.checked_mul(2)).and_then(|x| x.checked_add(den)).map(|x| x.div_euclid(2 * den));
    let scaled = scaled.unwrap_or(if (offset < 0) == (num < 0) { i128::MAX } else { i128::MIN });
    let at = i128::from(anchor).saturating_add(scaled);
    i64::try_from(at).unwrap_or(if at < 0 { i64::MIN } else { i64::MAX })
}

/// Scales the notes' timing by `num / den`, measured from `anchor`: with 2/1 they take twice as
/// long, with 1/2 half as long. Each note's start and end move with [`scale_tick`], so notes
/// that touched still touch and none of at least 2 ticks starts to overlap the next. A note keeps
/// at least 1 tick. A note of the same channel and pitch that began after another ended still
/// begins after it ends: when a note is scaled down to nothing and gets 1 tick, the notes that
/// would now overlap it are moved later to where it ends, each as far as the one before it needs.
/// That is the one case where a note ends up later than its scaled start, when the span the
/// notes are scaled into has less room than they need at 1 tick each. Returns how many notes
/// were moved later like that. Doubling then halving restores the notes. The caller re-sorts.
pub fn scale_time(notes: &mut [Note], anchor: i64, num: i64, den: i64) -> usize {
    let mut was = Vec::with_capacity(notes.len());
    for n in notes.iter_mut() {
        was.push((n.start, n.end()));
        let start = scale_tick(n.start, anchor, num, den);
        n.length = scale_tick(n.end(), anchor, num, den).saturating_sub(start).max(1);
        n.start = start;
    }
    // Per channel and pitch, in the order the notes began: a note that began after another ended
    // must still begin after it ends. `ended` holds the notes met so far by where they ended, so
    // that the ones that ended before this note began are the ones it has to clear.
    let keys: Vec<(u8, u8)> = notes.iter().map(|n| (n.channel, n.pitch)).collect();
    let mut order: Vec<usize> = (0..notes.len()).collect();
    order.sort_by_key(|&i| (keys[i], was[i].0));
    let mut moved = 0;
    for group in order.chunk_by(|&a, &b| keys[a] == keys[b]) {
        let mut ended: BinaryHeap<Reverse<(i64, i64)>> = BinaryHeap::new();
        let mut clear = i64::MIN;
        for &i in group {
            while let Some(&Reverse((was_end, now_end))) = ended.peek() {
                if was_end > was[i].0 {
                    break;
                }
                clear = clear.max(now_end);
                ended.pop();
            }
            let n = &mut notes[i];
            if n.start < clear {
                let end = n.end().max(clear.saturating_add(1));
                n.start = clear;
                n.length = end.saturating_sub(clear).max(1);
                moved += 1;
            }
            ended.push(Reverse((was[i].1, n.end())));
        }
    }
    moved
}

/// Velocity change for [`change_velocity`]. Results are clamped to 1..=127.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum VelocityOp {
    Set(u8),
    Add(i32),
    /// Multiply (non-finite factors leave velocities unchanged).
    Scale(f32),
    /// Clamp into `min..=max` (bounds are swapped if reversed).
    Limit {
        min: u8,
        max: u8,
    },
    /// Linear ramp over the notes' time span: the earliest note gets `from`, the latest `to`.
    Ramp {
        from: u8,
        to: u8,
    },
    /// Random offset of up to ± the amount.
    Humanize(u8),
}

fn clamp_vel(v: i64) -> u8 {
    v.clamp(1, 127) as u8
}

/// Changes note-on velocities. See [`VelocityOp`].
pub fn change_velocity(notes: &mut [Note], op: VelocityOp) {
    change_velocity_with_seed(notes, op, DEFAULT_SEED);
}

/// [`change_velocity`] with an explicit seed for [`VelocityOp::Humanize`].
pub fn change_velocity_with_seed(notes: &mut [Note], op: VelocityOp, seed: u64) {
    match op {
        VelocityOp::Set(v) => notes.iter_mut().for_each(|n| n.velocity = clamp_vel(i64::from(v))),
        VelocityOp::Add(d) => notes.iter_mut().for_each(|n| n.velocity = clamp_vel(i64::from(n.velocity) + i64::from(d))),
        VelocityOp::Scale(f) => {
            if f.is_finite() {
                notes.iter_mut().for_each(|n| n.velocity = clamp_vel(round_i64(f64::from(n.velocity) * f64::from(f))));
            }
        }
        VelocityOp::Limit { min, max } => {
            let (lo, hi) = if min <= max { (min, max) } else { (max, min) };
            notes.iter_mut().for_each(|n| n.velocity = clamp_vel(i64::from(n.velocity.clamp(lo, hi))));
        }
        VelocityOp::Ramp { from, to } => {
            let first = notes.iter().map(|n| n.start).min().unwrap_or(0);
            let last = notes.iter().map(|n| n.start).max().unwrap_or(0);
            let span = (i128::from(last) - i128::from(first)) as f64;
            for n in notes.iter_mut() {
                let offset = (i128::from(n.start) - i128::from(first)) as f64;
                let t = if span > 0.0 { offset / span } else { 0.0 };
                let v = f64::from(from) + (f64::from(to) - f64::from(from)) * t;
                n.velocity = clamp_vel(round_i64(v));
            }
        }
        VelocityOp::Humanize(amount) => {
            let mut rng = XorShift::new(seed);
            for n in notes.iter_mut() {
                n.velocity = jitter_velocity(n.velocity, amount, &mut rng);
            }
        }
    }
}

/// `velocity` moved by a random amount of up to ± `amount`, kept in 1..=127.
fn jitter_velocity(velocity: u8, amount: u8, rng: &mut XorShift) -> u8 {
    clamp_vel(i64::from(velocity) + round_i64(rng.next_signed() * f64::from(amount)))
}

/// Options for [`humanize`]: how far each property may move, either way. Zero leaves it alone.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct HumanizeOptions {
    /// Velocity steps (results stay in 1..=127).
    pub velocity: u8,
    /// Ticks for note starts; lengths are kept. Notes never move below tick 0 (or below their own
    /// start, if that is already negative). Negative values count as 0.
    pub timing: i64,
    /// Fraction of each note's own length, 0..=1. Lengths stay >= 1 tick.
    pub duration: f32,
    /// Where the notes' clip stops playing them. `None`: no limit.
    pub clip_end: Option<ClipEnd>,
}

/// Where a clip stops playing its notes, for [`HumanizeOptions::clip_end`]. A note that played
/// whole still does, moved earlier rather than cut short where its length allows; one that only
/// started inside the clip still starts inside it; one that started at or after its end still
/// does, and is not moved later.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClipEnd {
    /// The first start at which the clip no longer plays a note.
    pub at: i64,
    /// The latest note-off the clip plays where it falls; a later one is cut short. `at - 1` when
    /// the clip ends between ticks, since a note-off on `at` then falls after its end.
    pub last_off: i64,
    /// The earliest start playback gives a note: one written before it starts there, and its
    /// note-off moves with it. 0 with no MIDI delay (playback starts no note before the clip
    /// does); `d` with a delay of `-d` ticks.
    pub first_on: i64,
    /// What playback multiplies each length by before it cuts the note-off (a track's duration
    /// setting, say), truncating to at least 1 tick. 1.0 plays lengths as written.
    pub length_scale: f64,
}

impl ClipEnd {
    /// How long playback holds a note of `length` ticks.
    fn played(&self, length: i64) -> i64 {
        let scale = if self.length_scale.is_finite() && self.length_scale > 0.0 { self.length_scale } else { 1.0 };
        ((length as f64 * scale) as i64).max(1)
    }

    /// Where playback starts a note written at `start`.
    fn onset(&self, start: i64) -> i64 {
        start.max(self.first_on)
    }

    /// The longest length up to `length` that playback holds for no more than `room` ticks; at
    /// least 1.
    fn longest_within(&self, length: i64, room: i64) -> i64 {
        let (mut lo, mut hi) = (1, length.max(1));
        while lo < hi {
            let mid = lo + (hi - lo + 1) / 2;
            if self.played(mid) <= room {
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        lo
    }
}

/// Seed offsets that give timing and duration their own random streams, so switching one property
/// on or off does not change what the others draw.
const TIMING_STREAM: u64 = 0x7153_D3A1_0000_0002;
const DURATION_STREAM: u64 = 0x0D0A_710E_0000_0003;

/// Randomises velocities, start times and lengths of `notes` (all of them, or the `targets`
/// indices; out-of-range indices are ignored) by up to the amounts in `opts`, deterministically for
/// a given `seed`.
///
/// Two notes of the same pitch and channel that did not overlap before never overlap after, so a
/// note-off never cuts the next note-on short: each changed note stays inside the span from the
/// middle of the gap before it to the middle of the gap after it, which the untouched notes also
/// bound. A note moves only as far as it still fits there at its length; one made longer than
/// fits is cut at the limit, never below its old length. Notes that already overlap a same-key
/// note (stacked duplicates, say) get no limit from it.
pub fn humanize(notes: &mut [Note], targets: Option<&[usize]>, opts: &HumanizeOptions, seed: u64) {
    let picked = match targets {
        None => vec![true; notes.len()],
        Some(t) => {
            let mut v = vec![false; notes.len()];
            for &i in t {
                if let Some(p) = v.get_mut(i) {
                    *p = true;
                }
            }
            v
        }
    };
    let timing = opts.timing.max(0);
    let duration = unit(opts.duration);
    let moves = timing > 0 || duration > 0.0;
    let windows = if moves { same_key_windows(notes) } else { Vec::new() };
    let mut vel_rng = XorShift::new(seed);
    let mut time_rng = XorShift::new(seed ^ TIMING_STREAM);
    let mut len_rng = XorShift::new(seed ^ DURATION_STREAM);
    for (i, n) in notes.iter_mut().enumerate() {
        if !picked.get(i).copied().unwrap_or(false) {
            continue;
        }
        if opts.velocity > 0 {
            n.velocity = jitter_velocity(n.velocity, opts.velocity, &mut vel_rng);
        }
        if !moves {
            continue;
        }
        let mut start = n.start;
        if timing > 0 {
            let d = round_i64(time_rng.next_signed() * timing as f64);
            start = start.saturating_add(d).max(n.start.min(0));
        }
        let mut length = n.length;
        if duration > 0.0 {
            length = round_i64(n.length as f64 * (1.0 + len_rng.next_signed() * duration)).max(1);
        }
        let (lo, hi) = windows.get(i).copied().unwrap_or((i64::MIN, i64::MAX));
        // Only as late as the note still fits at its old length, or its new one if shorter.
        let latest = hi.saturating_sub(length.min(n.length).max(1));
        start = if lo <= latest { start.clamp(lo, latest) } else { n.start };
        if let Some(clip_end) = &opts.clip_end {
            (start, length) = inside_clip(n, start, length, clip_end);
        }
        let end = start.saturating_add(length).min(hi);
        n.start = start;
        n.length = end.saturating_sub(start).max(1);
    }
}

/// `start` and `length` for the note `n`, kept where its clip plays it as before: see [`ClipEnd`].
/// The start lies between `start` and `n`'s own, and the length is no longer than `length`, so the
/// bounds [`humanize`] has already applied still hold.
fn inside_clip(n: &Note, start: i64, length: i64, clip: &ClipEnd) -> (i64, i64) {
    if n.start >= clip.at {
        return (start.min(n.start).max(clip.at), length);
    }
    if clip.onset(n.start).saturating_add(clip.played(n.length)) > clip.last_off {
        return (start.min(clip.at.saturating_sub(1)), length);
    }
    // It played whole, so it still does: no later than its new length fits (or its old start), and
    // cut to fit from where playback then starts it.
    let start = start.min(clip.last_off.saturating_sub(clip.played(length)).max(n.start));
    (start, clip.longest_within(length, clip.last_off.saturating_sub(clip.onset(start))))
}

/// For each note, the span `(earliest start, latest end)` it may occupy without reaching a note of
/// the same pitch and channel it does not already overlap: from the middle of the gap after the
/// latest such note that ends before it starts, to the middle of the gap before the earliest one
/// that starts after it ends. Unbounded sides are `i64::MIN` / `i64::MAX`.
fn same_key_windows(notes: &[Note]) -> Vec<(i64, i64)> {
    let mut windows = vec![(i64::MIN, i64::MAX); notes.len()];
    let mut by_start: Vec<(u8, u8, i64, usize)> = notes.iter().enumerate().map(|(i, n)| (n.channel, n.pitch, n.start, i)).collect();
    by_start.sort_unstable();
    for key in by_start.chunk_by(|a, b| (a.0, a.1) == (b.0, b.1)) {
        let mut by_end: Vec<(i64, usize)> = key.iter().filter_map(|&(.., i)| notes.get(i).map(|n| (n.end(), i))).collect();
        by_end.sort_unstable();
        for &(.., i) in key {
            let (Some(n), Some(w)) = (notes.get(i), windows.get_mut(i)) else { continue };
            let after = key.partition_point(|&(_, _, start, _)| start < n.end());
            if let Some(&(_, _, next, _)) = key.get(after..).and_then(|k| k.iter().find(|&&(.., j)| j != i)) {
                w.1 = middle(n.end(), next);
            }
            let before = by_end.partition_point(|&(end, _)| end <= n.start);
            if let Some(&(previous, _)) = by_end.get(..before).and_then(|k| k.iter().rev().find(|&&(_, j)| j != i)) {
                w.0 = middle(previous, n.start);
            }
        }
    }
    windows
}

/// The tick halfway from `a` to `b`.
fn middle(a: i64, b: i64) -> i64 {
    // Between `a` and `b`, so it fits in an i64.
    ((i128::from(a) + i128::from(b)) / 2) as i64
}

/// Duration change for [`change_duration`]. Lengths are always kept >= 1 tick.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DurationOp {
    Set(i64),
    Add(i64),
    /// Multiply (non-finite factors leave lengths unchanged).
    Scale(f32),
    /// Each note extends to `gap` ticks before the next later note start (any pitch). The last
    /// note(s) keep their length.
    Legato {
        gap: i64,
    },
    /// Shortens notes so they end no later than the next note of the same pitch and channel.
    RemoveOverlap,
}

/// Changes note lengths. See [`DurationOp`].
pub fn change_duration(notes: &mut [Note], op: DurationOp) {
    match op {
        DurationOp::Set(l) => notes.iter_mut().for_each(|n| n.length = l.max(1)),
        DurationOp::Add(d) => notes.iter_mut().for_each(|n| n.length = n.length.saturating_add(d).max(1)),
        DurationOp::Scale(f) => {
            if f.is_finite() {
                notes.iter_mut().for_each(|n| n.length = round_i64(n.length as f64 * f64::from(f)).max(1));
            }
        }
        DurationOp::Legato { gap } => {
            let mut starts: Vec<i64> = notes.iter().map(|n| n.start).collect();
            starts.sort_unstable();
            starts.dedup();
            for n in notes.iter_mut() {
                let idx = starts.partition_point(|&s| s <= n.start);
                if let Some(&next) = starts.get(idx) {
                    n.length = next.saturating_sub(gap).saturating_sub(n.start).max(1);
                }
            }
        }
        DurationOp::RemoveOverlap => {
            let mut order: Vec<usize> = (0..notes.len()).collect();
            order.sort_by_key(|&i| notes.get(i).map(|n| (n.channel, n.pitch, n.start)));
            for w in order.windows(2) {
                let (Some(&a), Some(&b)) = (w.first(), w.get(1)) else { continue };
                let Some(&nb) = notes.get(b) else { continue };
                if let Some(na) = notes.get_mut(a)
                    && na.channel == nb.channel
                    && na.pitch == nb.pitch
                    && na.end() > nb.start
                {
                    na.length = nb.start.saturating_sub(na.start).max(1);
                }
            }
        }
    }
}

/// Which notes Select/Split Notes picks: those inside every range at once, or, inverted, every
/// other note. Each range is inclusive, and its bounds are swapped if reversed. The default picks
/// every note.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoteFilter {
    pub pitch: (u8, u8),
    pub velocity: (u8, u8),
    /// Note length in ticks.
    pub length: (i64, i64),
    /// Pick the notes outside the ranges instead.
    pub invert: bool,
}

impl Default for NoteFilter {
    fn default() -> Self {
        NoteFilter { pitch: (0, 127), velocity: (0, 127), length: (0, i64::MAX), invert: false }
    }
}

fn inside<T: PartialOrd>(x: T, (a, b): (T, T)) -> bool {
    if a <= b { a <= x && x <= b } else { b <= x && x <= a }
}

impl NoteFilter {
    pub fn matches(&self, n: &Note) -> bool {
        let inside_all = inside(n.pitch, self.pitch) && inside(n.velocity, self.velocity) && inside(n.length, self.length);
        inside_all != self.invert
    }
}

/// Select/Split Notes: returns the notes `filter` picks and the rest, both in input order.
pub fn split_notes_by(notes: &[Note], filter: &NoteFilter) -> (Vec<Note>, Vec<Note>) {
    notes.iter().partition(|n| filter.matches(n))
}

/// Select/Split Notes by pitch: returns `(notes with pitch in pitch_from..=pitch_to, the rest)`,
/// both in input order. The bounds are swapped if reversed.
pub fn split_notes(notes: &[Note], pitch_from: u8, pitch_to: u8) -> (Vec<Note>, Vec<Note>) {
    split_notes_by(notes, &NoteFilter { pitch: (pitch_from, pitch_to), ..NoteFilter::default() })
}
