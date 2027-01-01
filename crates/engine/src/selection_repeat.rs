//! Immutable, bounded arrangement duplication. General clipboard editing is independent.

use crate::clip_effects::STEP_ROW;
use crate::edit::keep_cut_crossfades;
use crate::{Engine, EngineError, Result, cmd};
use serde_json::{Value, json};
use soundcraft_model::{AutomationLane, AutomationPoint, Clip, ClipContent, ClipId, EditMode, Session, TrackId};
use soundcraft_time::Range;
use std::collections::{BTreeMap, BTreeSet};

const MAX_TRACKS: usize = 4096;
const MAX_CLIPS: usize = 100_000;
const MAX_POINTS: usize = 1_000_000;
const MAX_BYTES: usize = 128 * 1024 * 1024;
const MAX_METADATA: usize = 65_536;

#[derive(Clone, Copy)]
pub(crate) enum Kind {
    Duplicate,
    Repeat,
    Extend,
}

impl Kind {
    fn id(self) -> &'static str {
        match self {
            Self::Duplicate => "edit.duplicate",
            Self::Repeat => "edit.repeat",
            Self::Extend => "edit.duplicate_extend",
        }
    }
}

fn unsupported(message: &str) -> EngineError {
    EngineError::Unsupported(format!("selection repeat: {message}"))
}

fn add(a: i64, b: i64) -> Result<i64> {
    a.checked_add(b).filter(|v| (0..=cmd::MAX_POSITION).contains(v)).ok_or_else(|| unsupported("position exceeds the supported timeline"))
}

#[derive(Default)]
struct Budget {
    clips: usize,
    points: usize,
    bytes: usize,
    metadata: usize,
}

impl Budget {
    fn charge(&mut self, clips: usize, points: usize, bytes: usize, metadata: usize, copies: usize) -> Result<()> {
        self.clips = self
            .clips
            .checked_add(clips.checked_mul(copies).ok_or_else(|| unsupported("clip count overflow"))?)
            .filter(|n| *n <= MAX_CLIPS)
            .ok_or_else(|| unsupported("clip plan exceeds 100000 clips"))?;
        self.points = self
            .points
            .checked_add(points.checked_mul(copies).ok_or_else(|| unsupported("event count overflow"))?)
            .filter(|n| *n <= MAX_POINTS)
            .ok_or_else(|| unsupported("plan exceeds 1000000 automation/MIDI/envelope events"))?;
        self.bytes = self
            .bytes
            .checked_add(bytes.checked_mul(copies).ok_or_else(|| unsupported("plan size overflow"))?)
            .filter(|n| *n <= MAX_BYTES)
            .ok_or_else(|| unsupported("plan exceeds 128 MiB of document payload"))?;
        self.metadata = self
            .metadata
            .checked_add(metadata.checked_mul(copies).ok_or_else(|| unsupported("metadata count overflow"))?)
            .filter(|n| *n <= MAX_METADATA)
            .ok_or_else(|| unsupported("copied metadata exceeds 65536 entries"))?;
        Ok(())
    }
}

struct ClipMetadataKey<'a> {
    owner: u64,
    before_owner: &'static str,
    after_owner: &'a str,
}

impl ClipMetadataKey<'_> {
    fn parse<'k>(key: &'k str) -> Option<ClipMetadataKey<'k>> {
        Self::from_parts(metadata_parts(key)?)
    }

    /// Also the keys that only a copy of a whole track carries: the clip's length as session import saved it
    /// ([`crate::edit::IMPORT_SPAN`]).
    fn parse_for_track_copy<'k>(key: &'k str) -> Option<ClipMetadataKey<'k>> {
        Self::parse(key).or_else(|| {
            let rest = key.strip_prefix(crate::edit::IMPORT_SPAN)?;
            let (id, _) = rest.split_once('.')?;
            Self::from_parts((crate::edit::IMPORT_SPAN, id, &rest[id.len()..]))
        })
    }

    fn from_parts<'k>((before_owner, owner, after_owner): (&'static str, &'k str, &'k str)) -> Option<ClipMetadataKey<'k>> {
        let first = *owner.as_bytes().first()?;
        // Keys we can copy must spell the ID exactly as its decimal Display does.
        if !first.is_ascii_digit() || (first == b'0' && owner.len() > 1) {
            return None;
        }
        Some(ClipMetadataKey { owner: owner.parse().ok()?, before_owner, after_owner })
    }

    fn for_clip(&self, id: ClipId) -> String {
        format!("{}{}{}", self.before_owner, id.0, self.after_owner)
    }
}

fn metadata_parts(key: &str) -> Option<(&'static str, &str, &str)> {
    for prefix in ["clip_fx.bypass.", "clip_gain.bypass.", "clip.bpm.", "clip.len0.", "clip.conformed_len.", "clip.pitch.", "midi.step_swing."] {
        if let Some(id) = key.strip_prefix(prefix) {
            return Some((prefix, id, ""));
        }
    }
    for prefix in ["clip_fx.", "elastic.", STEP_ROW, "step_swing_state."] {
        if let Some(rest) = key.strip_prefix(prefix) {
            let (id, _) = rest.split_once('.')?;
            return Some((prefix, id, &rest[id.len()..]));
        }
    }
    None
}

/// The families of per-clip metadata whose keys are `<family>.<clip>.<setting>`.
const PREFIXED_FAMILIES: [&str; 4] = ["clip_fx", "elastic", "midi.step_row", "step_swing_state"];
/// The families whose key is `<family>.<clip>`.
const EXACT_FAMILIES: [&str; 7] =
    ["clip.bpm", "clip.len0", "clip.conformed_len", "clip.pitch", "clip_fx.bypass", "clip_gain.bypass", "midi.step_swing"];

/// The templates of the keys that hold the lengths Conform to Tempo recorded for a whole clip.
const CONFORMED_LENGTHS: [&str; 2] = ["clip.len0.", "clip.conformed_len."];

/// The keys of `edit.values` that belong to clip `id` (those `ClipMetadataKey` accepts), looked up by prefix, so the
/// work depends on the clip's own entries and not on the size of the session's metadata.
fn clip_value_keys(s: &Session, id: ClipId) -> Vec<(&String, f64)> {
    let mut out = Vec::new();
    for family in PREFIXED_FAMILIES {
        let prefix = format!("{family}.{}.", id.0);
        out.extend(s.edit.values.range(prefix.clone()..).take_while(|(key, _)| key.starts_with(&prefix)).map(|(key, value)| (key, *value)));
    }
    for family in EXACT_FAMILIES {
        if let Some((key, value)) = s.edit.values.get_key_value(format!("{family}.{}", id.0).as_str()) {
            out.push((key, *value));
        }
    }
    out
}

/// The keys of `edit.flags` that belong to clip `id`, looked up the same way.
fn clip_flag_keys(s: &Session, id: ClipId) -> Vec<&String> {
    let mut out = Vec::new();
    for family in PREFIXED_FAMILIES {
        let prefix = format!("{family}.{}.", id.0);
        out.extend(s.edit.flags.range(prefix.clone()..).take_while(|key| key.starts_with(&prefix)));
    }
    for family in EXACT_FAMILIES {
        if let Some(key) = s.edit.flags.get(format!("{family}.{}", id.0).as_str()) {
            out.push(key);
        }
    }
    out
}

fn metadata_owner(key: &str) -> Option<u64> {
    // Reserve even a non-canonically spelled numeric owner when allocating IDs.
    metadata_parts(key)?.1.parse().ok()
}

/// The events and bytes of the clip itself, then the number of its metadata entries and their bytes.
fn clip_cost(s: &Session, c: &Clip) -> Result<(usize, usize, usize, usize)> {
    let mut points = c.gain_env.len();
    let mut bytes = std::mem::size_of::<Clip>().checked_add(c.name.len()).ok_or_else(|| unsupported("clip size overflow"))?;
    // SysEx events count as events, and their payloads, which a copy duplicates, as bytes.
    let sequences = match &c.content {
        ClipContent::Midi { sequence } => Some(sequence),
        _ => None,
    };
    for seq in sequences.into_iter().chain(s.midi_originals.get(&c.id.0)) {
        points = points
            .checked_add(seq.notes.len())
            .and_then(|n| n.checked_add(seq.ctrls.len()))
            .and_then(|n| n.checked_add(seq.sysex.len()))
            .ok_or_else(|| unsupported("MIDI count overflow"))?;
        for event in &seq.sysex {
            bytes = bytes.checked_add(event.data.len()).ok_or_else(|| unsupported("SysEx size overflow"))?;
        }
    }
    bytes = bytes
        .checked_add(points.checked_mul(64).ok_or_else(|| unsupported("event size overflow"))?)
        .ok_or_else(|| unsupported("clip size overflow"))?;
    let mut metadata = 0;
    let mut metadata_bytes = 0usize;
    for key in clip_value_keys(s, c.id).into_iter().map(|(key, _)| key).chain(clip_flag_keys(s, c.id)) {
        metadata += 1;
        metadata_bytes = metadata_bytes.checked_add(key.len().saturating_add(128)).ok_or_else(|| unsupported("metadata size overflow"))?;
    }
    Ok((points, bytes, metadata, metadata_bytes))
}

/// Event fields a copy can carry. Events past the clip's end are allowed: a trim that keeps the
/// sequence hides them, and playback skips them, so a whole copy keeps them hidden too
/// (`keep_hidden`).
/// Refuses events no clip can hold, or that lie before the tick `first`.
fn check_sequence(sequence: &soundcraft_midi::Sequence, first: i64) -> Result<()> {
    if sequence.notes.iter().any(|n| {
        n.start < first
            || n.length <= 0
            || n.start.checked_add(n.length).is_none()
            || n.pitch > 127
            || !(1..=127).contains(&n.velocity)
            || n.release_velocity > 127
            || n.channel > 15
    }) || sequence.ctrls.iter().any(|c| {
        c.tick < first
            || c.channel > 15
            || match c.kind {
                soundcraft_midi::CtrlKind::Cc(number) => number > 127 || !(0..=127).contains(&c.value),
                soundcraft_midi::CtrlKind::PitchBend => !(-8192..=8191).contains(&c.value),
                soundcraft_midi::CtrlKind::PolyPressure(pitch) => pitch > 127 || !(0..=127).contains(&c.value),
                _ => !(0..=127).contains(&c.value),
            }
    }) || sequence.sysex.iter().any(|e| e.tick < first)
    {
        return Err(unsupported("MIDI content contains invalid events"));
    }
    Ok(())
}

fn check_clip(s: &Session, c: &Clip) -> Result<()> {
    if c.start < 0
        || c.length <= 0
        || c.start.checked_add(c.length).is_none_or(|end| end > cmd::MAX_POSITION)
        || c.sync_point < 0
        // One past the end stays where Conform to Tempo or a slower speed left it.
        || c.sync_point > cmd::MAX_POSITION
        || !c.gain_db.is_finite()
        || !c.stretch.is_finite()
        || c.stretch <= 0.0
        || c.fade_in.len < 0
        || c.fade_in.len > c.length
        || !c.fade_in.curvature.is_finite()
        || !(-1.0..=1.0).contains(&c.fade_in.curvature)
        || c.fade_out.len < 0
        || c.fade_out.len > c.length
        || !c.fade_out.curvature.is_finite()
        || !(-1.0..=1.0).contains(&c.fade_out.curvature)
        // Points past either edge stay where Separate or a trim leaves them, and a piece keeps them too.
        || c.gain_env.iter().any(|(_, value)| !value.is_finite())
        || c.gain_env.windows(2).any(|w| w.first().zip(w.get(1)).is_some_and(|(a, b)| a.0 >= b.0))
    {
        return Err(unsupported("clip has invalid timing or processing"));
    }
    if c.edit_locked || c.time_locked || c.group.is_some() {
        return Err(unsupported("locked or grouped material requires a separate repeat policy"));
    }
    if c.loop_id.is_some() {
        return Err(unsupported("looped material requires a separate repeat policy"));
    }
    match &c.content {
        ClipContent::Audio { offset, .. } => {
            if *offset < 0 || offset.checked_add(c.length).is_none() {
                return Err(unsupported("audio source offset overflows"));
            }
        }
        ClipContent::Midi { sequence } => {
            check_sequence(sequence, 0)?;
            if let Some(original) = s.midi_originals.get(&c.id.0) {
                // What a start trim cut off is kept before the clip's start.
                check_sequence(original, -cmd::MAX_POSITION)?;
            }
        }
        ClipContent::Video { .. } => return Err(unsupported("video repetition is not supported by this planner")),
    }
    if clip_value_keys(s, c.id).iter().any(|(_, value)| !value.is_finite()) {
        return Err(unsupported("clip metadata contains a nonfinite value"));
    }
    Ok(())
}

fn check_fragment(s: &Session, c: &Clip, range: Range) -> Result<()> {
    check_clip(s, c)?;
    if range == c.range() {
        return Ok(());
    }
    // Per-clip effect and elastic settings describe the whole clip, so a piece can't carry them. The
    // tempo of its audio and a bypassed clip gain are the same for every piece, and the lengths that
    // Conform to Tempo recorded only count for a clip that is still that long. The swing of its steps
    // counts from the bar, and [`fragment`] says which pieces go without the step rows.
    let of_pieces = ["clip.bpm.", "clip.len0.", "clip.conformed_len.", "clip_gain.bypass.", "midi.step_swing.", "step_swing_state.", STEP_ROW];
    let whole_only = |key: &String| !of_pieces.iter().any(|c| key.starts_with(c));
    let keys = clip_value_keys(s, c.id).into_iter().map(|(key, _)| key).chain(clip_flag_keys(s, c.id));
    if keys.into_iter().any(whole_only) {
        return Err(unsupported("a piece of a clip with clip effects cannot be copied or split safely"));
    }
    Ok(())
}

/// The part of `c` inside `range`, placed at `start`. Source offset, stretch and gain follow
/// the trim; a fade at a cut edge is dropped. Gain points before the piece's start and past its end stay, hidden.
/// MIDI is assigned in the source before rebasing.
/// The same part of the clip's saved performance goes into `plan`, with what the end of the clip hides, after the
/// track's real-time `delay`, still hidden (see [`keep_hidden`]).
fn fragment(s: &Session, c: &Clip, range: Range, start: i64, id: ClipId, delay: i64, plan: &mut Plan) -> Result<Clip> {
    if range.is_empty() || range.start < c.start || range.end > c.end() {
        return Err(unsupported("fragment lies outside its clip"));
    }
    let mut out = c.clone();
    out.id = id;
    if range.start > out.start {
        plan.cut.insert(id);
        crate::edit::trim_start(&mut out, range.start);
        out.fade_in = soundcraft_model::Fade::default();
    }
    if range.end < out.end() {
        out.trim_end_to(range.end);
        out.fade_out = soundcraft_model::Fade::default();
    }
    if !out.gain_env.is_empty() && (range.start > c.start || range.end < c.end()) {
        // Keep the gain at both ends of the piece. The points the trim left before and past the piece stay
        // hidden, as Separate leaves them.
        let last = out.length.saturating_sub(1);
        let (first_db, last_db) = (out.env_db_at(0), out.env_db_at(last));
        for (at, db) in [(0, first_db), (last, last_db)] {
            if !out.gain_env.iter().any(|&(o, _)| o == at) {
                let place = out.gain_env.partition_point(|&(o, _)| o < at);
                out.gain_env.insert(place, (at, db));
            }
        }
    }
    if range != c.range()
        && let ClipContent::Midi { sequence } = &mut out.content
    {
        let source_base = s.tempo.samples_to_ticks(c.start, s.sample_rate);
        let piece_base = s.tempo.samples_to_ticks(range.start, s.sample_rate);
        // Use the same source-sample boundary for both sides of a split. A rounded tick
        // boundary can otherwise keep a note in the left piece and reintroduce it in the right.
        let in_piece = |tick: i64| {
            let source_tick = source_base.saturating_add(tick);
            // The clip's tick-zero event belongs to its leading edge even if the
            // clip start rounds down to a tick that falls slightly before it.
            let sample = s.tempo.tick_to_samples(source_tick, s.sample_rate).max(c.start);
            (range.start..range.end).contains(&sample).then_some(source_tick.saturating_sub(piece_base).max(0))
        };
        if let Some(played) = s.midi_originals.get(&c.id.0) {
            // Notes hidden past the clip's end stay with the piece that ends there.
            let open = range.end == c.end();
            let keep = |tick: i64| {
                in_piece(tick).is_some() || (open && s.tempo.tick_to_samples(source_base.saturating_add(tick), s.sample_rate) >= range.end)
            };
            let base = piece_base.saturating_sub(source_base);
            let cut = s.tempo.samples_to_ticks(range.end, s.sample_rate).saturating_sub(source_base);
            let shown = crate::edit::shown_starts(played, sequence, &[base, cut]);
            // The last tick inside the copy, as playback places it.
            let (to, stop) = (s.tempo.samples_to_ticks(start, s.sample_rate), start.saturating_add(range.len()));
            let mut last = s.tempo.samples_to_ticks(stop, s.sample_rate).saturating_sub(to);
            for _ in 0..4 {
                if s.tempo.tick_to_samples(to.saturating_add(last), s.sample_rate) < stop {
                    break;
                }
                last = last.saturating_sub(1);
            }
            // A note that belongs to the piece stays inside it, where the track's delay lets it play. One the
            // clip's end already hid stays hidden.
            let latest = |tick: i64| {
                let plays = source_base.saturating_add(soundcraft_mix::delayed_tick(tick, delay));
                let hidden = s.tempo.tick_to_samples(plays, s.sample_rate) >= c.end();
                if open || hidden { i64::MAX } else { last.saturating_sub(delay) }
            };
            let mut piece = crate::edit::performance_piece(played, &shown, keep, base, latest);
            if open {
                keep_hidden(s, &mut piece, range, start, delay);
            }
            plan.metadata.performances.push((id.0, piece));
        }
        if let Some(state) = crate::clip_effects::swing_state(s, c.id) {
            let delta = piece_base.saturating_sub(source_base);
            let sliced = state.slice(in_piece, delta);
            if let Some(encoded) = sliced.encode() {
                plan.metadata.flags.push(format!("{}{encoded}", crate::clip_effects::step_swing_state_prefix(id)));
            }
            plan.rebased_swing.insert(id.0);
        }
        sequence.notes.retain_mut(|n| {
            let Some(tick) = in_piece(n.start) else { return false };
            n.start = tick;
            true
        });
        sequence.ctrls.retain_mut(|c| {
            let Some(tick) = in_piece(c.tick) else { return false };
            c.tick = tick;
            true
        });
        sequence.sysex.retain_mut(|e| {
            let Some(tick) = in_piece(e.tick) else { return false };
            e.tick = tick;
            true
        });
    }
    out.start = start;
    Ok(out)
}

/// A copy placed at `start` of the material in `source`, which reaches its clip's end, keeps the events
/// hidden past that end hidden: the copy's origin can round to another tick, which would move such an event
/// inside the copy. Hidden and shown are judged where playback puts an event, after the track's real-time `delay`.
fn keep_hidden(s: &Session, sequence: &mut soundcraft_midi::Sequence, source: Range, start: i64, delay: i64) {
    let (sr, tempo) = (s.sample_rate, &s.tempo);
    let (from, to) = (tempo.samples_to_ticks(source.start, sr), tempo.samples_to_ticks(start, sr));
    let end = start.saturating_add(source.len());
    // Playback delays notes and controllers by the track's real-time delay; SysEx is not
    // scheduled by playback, and export judges it on its plain tick, so it takes no delay.
    let hidden = |tick: i64, delay: i64| tempo.tick_to_samples(from.saturating_add(soundcraft_mix::delayed_tick(tick, delay)), sr) >= source.end;
    // The first tick at or past the copy's end, as playback places it.
    let mut first = tempo.samples_to_ticks(end, sr).saturating_sub(to);
    for _ in 0..4 {
        if tempo.tick_to_samples(to.saturating_add(first), sr) >= end {
            break;
        }
        first = first.saturating_add(1);
    }
    let fix = |tick: &mut i64, delay: i64| {
        if hidden(*tick, delay) {
            *tick = (*tick).max(first.saturating_sub(delay));
        }
    };
    sequence.notes.iter_mut().for_each(|n| fix(&mut n.start, delay));
    sequence.ctrls.iter_mut().for_each(|c| fix(&mut c.tick, delay));
    sequence.sysex.iter_mut().for_each(|e| fix(&mut e.tick, 0));
}

struct Ids {
    next: u64,
}

impl Ids {
    fn take(&mut self) -> Result<ClipId> {
        let id = self.next;
        self.next = id.checked_add(1).ok_or_else(|| unsupported("clip id space exhausted"))?;
        Ok(ClipId(id))
    }
}

struct TrackPlan {
    id: TrackId,
    clips: Vec<Clip>,
    automation: Option<Vec<AutomationLane>>,
}

struct Plan {
    tracks: Vec<TrackPlan>,
    /// Each new clip identity, the clip it came from, and whether it is all of that clip (not a piece of it).
    mappings: Vec<(ClipId, ClipId, bool)>,
    removed: BTreeSet<ClipId>,
    /// The identities of the pieces that start mid-clip: they have ordinary step rows.
    cut: BTreeSet<ClipId>,
    metadata: CopiedClipMetadata,
    rebased_swing: BTreeSet<u64>,
    next_id: u64,
    selection: Range,
    selected_clips: Vec<ClipId>,
    copies: usize,
    count: usize,
    destination: Range,
    musical: bool,
}

fn count(kind: Kind, p: &Value) -> Result<usize> {
    if !matches!(kind, Kind::Repeat) {
        return Ok(1);
    }
    let Some(value) = p.get("count") else { return Ok(1) };
    let number = value
        .as_f64()
        .filter(|n| n.is_finite() && n.fract() == 0.0 && (1.0..=999.0).contains(n))
        .ok_or_else(|| cmd::bad(kind.id(), "count must be an integer from 1 through 999"))?;
    Ok(number as usize)
}

fn boundaries(s: &Session, p: &Value, range: Range, count: usize) -> Result<(Vec<i64>, bool)> {
    let musical = match p.get("timebase") {
        Some(Value::String(v)) if v == "samples" => false,
        Some(Value::String(v)) if v == "ticks" => true,
        Some(_) => return Err(cmd::bad("selection repeat", "timebase must be samples or ticks")),
        // Samples unless asked: callers that don't pass a timebase keep their behaviour.
        None => false,
    };
    let mut positions = Vec::with_capacity(count + 1);
    if !musical {
        for k in 0..=count {
            let delta = i64::try_from(k).ok().and_then(|k| range.len().checked_mul(k)).ok_or_else(|| unsupported("repeat duration overflow"))?;
            positions.push(add(range.end, delta)?);
        }
    } else {
        if s.tempo.tempos().len() != 1 {
            return Err(unsupported("musical repeat across tempo changes needs material remapping"));
        }
        let start = s.tempo.samples_to_ticks(range.start, s.sample_rate);
        let end = s.tempo.samples_to_ticks(range.end, s.sample_rate);
        let span = end.checked_sub(start).filter(|n| *n > 0).ok_or_else(|| unsupported("selection has no positive musical duration"))?;
        if s.tempo.tick_to_samples(start, s.sample_rate) != range.start || s.tempo.tick_to_samples(end, s.sample_rate) != range.end {
            return Err(unsupported("musical selection boundaries do not round-trip exactly"));
        }
        for k in 0..=count {
            let tick = i64::try_from(k)
                .ok()
                .and_then(|k| span.checked_mul(k))
                .and_then(|delta| end.checked_add(delta))
                .ok_or_else(|| unsupported("musical duration overflow"))?;
            let at = s.tempo.tick_to_samples(tick, s.sample_rate);
            if !(0..=cmd::MAX_POSITION).contains(&at) || positions.last().is_some_and(|previous| at.checked_sub(*previous) != Some(range.len())) {
                return Err(unsupported("musical iterations change sample width; remapping is not yet supported"));
            }
            positions.push(at);
        }
    }
    Ok((positions, musical))
}

fn validate_tempo(s: &Session) -> Result<()> {
    if !(8_000..=768_000).contains(&s.sample_rate.hz())
        || s.tempo.tempos().len().saturating_add(s.tempo.meters().len()) > MAX_METADATA
        || s.tempo.meters().is_empty()
        || s.tempo.meters().first().is_none_or(|m| m.tick != 0)
        || s.tempo.meters().iter().any(|m| {
            m.tick < 0 || m.tick > cmd::MAX_POSITION || !(1..=64).contains(&m.numerator) || ![1, 2, 4, 8, 16, 32, 64].contains(&m.denominator)
        })
        || s.tempo.meters().windows(2).any(|w| w.first().zip(w.get(1)).is_some_and(|(a, b)| a.tick >= b.tick))
        || s.tempo.tempos().is_empty()
        || s.tempo.tempos().first().is_none_or(|t| t.tick != 0)
        || s.tempo.tempos().iter().any(|t| t.tick < 0 || t.tick > cmd::MAX_POSITION || !t.bpm.is_finite() || !(5.0..=1000.0).contains(&t.bpm))
        || s.tempo.tempos().windows(2).any(|w| w.first().zip(w.get(1)).is_some_and(|(a, b)| a.tick >= b.tick))
    {
        return Err(unsupported("invalid tempo map"));
    }
    Ok(())
}

fn shuffle_limit(s: &Session, track: TrackId, at: i64, length: i64) -> Result<i64> {
    let clips = s.track(track).map(|t| t.clips()).unwrap_or_default();
    if clips.iter().filter(|c| c.start <= at && at < c.end()).count() > 1 {
        return Err(unsupported(crate::edit::IN_CROSSFADE));
    }
    if crate::edit::shuffle_room(s, track, at) < length {
        return Err(unsupported(crate::edit::NO_ROOM));
    }
    Ok(clips.iter().filter(|c| crate::edit::locked(c) && c.end() > at).map(|c| c.start).min().unwrap_or(i64::MAX))
}

fn lane_plan(lane: &AutomationLane, source: Range, destination: Range, count: usize, shuffle: bool, limit: i64) -> Result<AutomationLane> {
    if lane.points.is_empty() {
        return Ok(lane.clone());
    }
    let default = lane.param.range().2;
    let mut points = BTreeMap::new();
    for p in &lane.points {
        if p.at < destination.start {
            points.insert(p.at, p.value);
        } else if shuffle {
            if p.at >= limit {
                points.insert(p.at, p.value);
            } else {
                // A point that would move onto or past the barrier is dropped: the moved curve is
                // pinned just before the barrier and the barrier keeps its own value (below).
                let moved = add(p.at, destination.len())?;
                if moved < limit {
                    points.insert(moved, p.value);
                }
            }
        } else if p.at >= destination.end {
            points.insert(p.at, p.value);
        }
    }
    if destination.start > 0 {
        points.insert(destination.start - 1, lane.value_at(destination.start - 1, default));
    }
    for k in 0..count {
        let delta = source
            .len()
            .checked_mul(i64::try_from(k).map_err(|_| unsupported("iteration overflow"))?)
            .ok_or_else(|| unsupported("iteration overflow"))?;
        let at = add(destination.start, delta)?;
        points.insert(at, lane.value_at(source.start, default));
        for p in lane.points.iter().filter(|p| p.at > source.start && p.at < source.end - 1) {
            points.insert(add(at, p.at - source.start)?, p.value);
        }
        points.insert(add(at, source.len() - 1)?, lane.value_at(source.end - 1, default));
    }
    points.insert(destination.end, lane.value_at(if shuffle && destination.end < limit { destination.start } else { destination.end }, default));
    if shuffle && limit != i64::MAX {
        // The moved curve ends just before the barrier with the value it had there before it
        // moved, so the moved material keeps the slope it heard instead of ramping to the barrier.
        if limit - 1 > destination.end {
            points.insert(limit - 1, lane.value_at(limit - 1 - destination.len(), default));
        }
        points.insert(limit, lane.value_at(limit, default));
    }
    Ok(AutomationLane {
        param: lane.param.clone(),
        enabled: lane.enabled,
        points: points.into_iter().map(|(at, value)| AutomationPoint { at, value }).collect(),
    })
}

/// Parameter shape, position text and the target count (the selected tracks are the only part of
/// the session read here), checked before any clip is read.
fn check_params(s: &Session, p: &Value, kind: Kind) -> Result<()> {
    if !p.is_object() {
        return Err(cmd::bad(kind.id(), "parameters must be an object"));
    }
    if p.get("tracks").and_then(Value::as_array).is_some_and(|a| a.len() > MAX_TRACKS) || s.edit.selected_tracks.len() > MAX_TRACKS {
        return Err(unsupported("too many targets"));
    }
    if p.get("tracks").is_some_and(|v| !v.is_array()) || ["indices", "notes", "clip", "clips"].iter().any(|key| p.get(key).is_some()) {
        return Err(cmd::bad(kind.id(), "use an arrangement track/time range, not a note/clip-index selection"));
    }
    for key in ["start", "end", "length"] {
        let Some(text) = p.get(key).and_then(Value::as_str) else { continue };
        if text.len() > 256 {
            return Err(cmd::bad(kind.id(), "position text exceeds 256 bytes"));
        }
        let body = text.split_once(':').filter(|(prefix, _)| soundcraft_time::TimeFormat::from_id(prefix).is_some()).map_or(text, |(_, body)| body);
        if body.split(['|', '.', ' ']).filter_map(|part| part.parse::<i64>().ok()).any(|n| !(-cmd::MAX_POSITION..=cmd::MAX_POSITION).contains(&n)) {
            return Err(cmd::bad(kind.id(), "position component exceeds the supported bound"));
        }
    }
    Ok(())
}

/// Every clip identity in the document, and the first identity the plan may hand out.
struct Inventory {
    all_ids: BTreeSet<ClipId>,
    first_id: u64,
}

fn inventory(s: &Session) -> Result<Inventory> {
    let mut all_ids = BTreeSet::new();
    let mut max_clip_id = 0;
    let mut max_other_id = 0;
    if s.edit.selected_clips.len() > MAX_CLIPS || s.midi_originals.len() > MAX_CLIPS {
        return Err(unsupported("selected clip or original performance inventory exceeds 100000 entries"));
    }
    if s.tracks.len() > MAX_TRACKS
        || s.tracks.iter().map(|t| t.playlists.len()).try_fold(0usize, |a, n| a.checked_add(n)).is_none_or(|n| n > MAX_CLIPS)
    {
        return Err(unsupported("document has too many tracks/playlists"));
    }
    for t in &s.tracks {
        max_other_id = max_other_id.max(t.id.0);
        for c in t.playlists.iter().flat_map(|playlist| &playlist.clips) {
            if all_ids.len() >= MAX_CLIPS || !all_ids.insert(c.id) || c.id.0 == 0 {
                return Err(unsupported("too many clips or ambiguous clip identities"));
            }
            max_clip_id = max_clip_id.max(c.id.0).max(c.loop_id.unwrap_or(0));
        }
    }
    if s.sources.len().saturating_add(s.videos.len()).saturating_add(s.busses.len()).saturating_add(s.markers.len()).saturating_add(s.groups.len())
        > MAX_CLIPS
    {
        return Err(unsupported("document identity inventory exceeds 100000 entries"));
    }
    let others = s
        .sources
        .iter()
        .map(|x| x.id.0)
        .chain(s.videos.iter().map(|x| x.id.0))
        .chain(s.busses.iter().map(|x| x.id.0))
        .chain(s.markers.iter().map(|x| x.id.0))
        .chain(s.groups.iter().map(|x| x.id.0));
    max_other_id = others.fold(max_other_id, u64::max);
    let owners = s.edit.values.keys().chain(s.edit.flags.iter()).filter_map(|key| metadata_owner(key)).chain(s.midi_originals.keys().copied());
    max_clip_id = owners.fold(max_clip_id, u64::max);
    if s.next_id == 0 || s.next_id <= max_clip_id {
        return Err(unsupported("next clip identity collides with the document"));
    }
    let first_id = s.next_id.max(max_other_id.checked_add(1).ok_or_else(|| unsupported("document identity space exhausted"))?);
    Ok(Inventory { all_ids, first_id })
}

/// Where one plan copies from and to.
#[derive(Clone, Copy)]
struct Span {
    range: Range,
    destination: Range,
    count: usize,
    shuffle: bool,
    /// The target track's MIDI real-time delay, in ticks (set per track while placing).
    delay: i64,
}

fn check_target(s: &Session, track: &soundcraft_model::Track) -> Result<()> {
    if !matches!(track.kind, soundcraft_model::TrackKind::Audio | soundcraft_model::TrackKind::Midi | soundcraft_model::TrackKind::Instrument) {
        return Err(unsupported("only audio, MIDI and instrument tracks are supported"));
    }
    // Every clip view (waveform, blocks, notes, regions, clip gain, playlists) edits the active
    // playlist; an automation view would mean editing that lane alone, which this planner doesn't.
    if soundcraft_model::parse_auto_param(&track.view).is_some() {
        return Err(unsupported("tracks shown in an automation view are not supported"));
    }
    if s.edit.tool == soundcraft_model::Tool::Grabber && track.kind.is_midi() {
        return Err(unsupported("MIDI Grabber note selection requires a separate merge policy"));
    }
    if track.kind.is_midi() && s.tempo.tempos().len() != 1 {
        return Err(unsupported("MIDI repeat across tempo changes requires event remapping"));
    }
    Ok(())
}

/// The gain points a crossfade that an edge of `range` cuts adds to `c`.
fn added_points(s: &Session, c: &Clip, clips: &[Clip], range: Range) -> usize {
    keep_cut_crossfades(s, c, clips, range).map_or(0, |kept| kept.gain_env.len().saturating_sub(c.gain_env.len()))
}

/// Check and cost one clip of a target track: its copies, and how the destination edit touches it.
fn cost_clip(s: &Session, c: &Clip, clips: &[Clip], span: Span, limit: i64, budget: &mut Budget) -> Result<()> {
    let Span { range, destination, count, shuffle, .. } = span;
    let end = c
        .start
        .checked_add(c.length)
        .filter(|end| c.start >= 0 && c.length > 0 && *end <= cmd::MAX_POSITION)
        .ok_or_else(|| unsupported("invalid destination clip timing"))?;
    let (points, bytes, metadata, metadata_bytes) = clip_cost(s, c)?;
    let touched = if shuffle { end > destination.start && c.start < limit } else { c.range().overlaps(&destination) };
    // The clip stays once; a touched one may be split into two pieces. The session already holds its
    // metadata (a split piece carries at most its tempo and gain bypass, which `CopiedClipMetadata::collect` counts), so only the
    // copies add entries and their bytes.
    let pieces = if touched { 2 } else { 1 };
    // A crossfade at an edge of the destination (outside Shuffle) adds points to the pieces that stay.
    let added = if shuffle || !touched { 0 } else { added_points(s, c, clips, destination) };
    let (kept_points, kept_bytes) = (points.saturating_add(added), bytes.saturating_add(added.saturating_mul(64)));
    budget.charge(pieces, kept_points.saturating_mul(pieces), kept_bytes.saturating_mul(pieces), 0, 1)?;
    if let Some(piece) = c.range().intersect(&range) {
        check_fragment(s, c, piece)?;
        // A crossfade the selection cuts adds points to the copy's gain line.
        let added = added_points(s, c, clips, range);
        let (points, bytes) = (points.saturating_add(added), bytes.saturating_add(added.saturating_mul(64)));
        budget.charge(1, points, bytes.saturating_add(metadata_bytes), metadata, count)?;
    }
    if !touched {
        return Ok(());
    }
    check_clip(s, c)?;
    if shuffle && c.start >= destination.start {
        add(c.start, destination.len())?;
        add(end, destination.len())?;
        return Ok(());
    }
    // In Slip a piece that keeps the clip's own identity keeps its per-clip settings, as when Clear or Paste trim a clip. Only a piece that gets a new identity (the
    // suffix of a clip the destination cuts in two, or the one Shuffle moves) must be copyable.
    if shuffle || (c.start < destination.start && end > destination.end) {
        let start = if shuffle { destination.start } else { destination.end };
        check_fragment(s, c, Range::new(start, end))?;
        if shuffle {
            add(end, destination.len())?;
        }
    }
    Ok(())
}

fn cost_lane(lane: &AutomationLane, span: Span, limit: i64, budget: &mut Budget) -> Result<()> {
    let destination = span.destination;
    if matches!(lane.param, soundcraft_model::AutoParam::Pan(index) if index > 1)
        || matches!(&lane.param, soundcraft_model::AutoParam::Plugin { param, .. } if param.len() > 4096)
        || (!matches!(lane.param, soundcraft_model::AutoParam::Mute | soundcraft_model::AutoParam::SendMute(_))
            && lane.points.windows(2).any(|w| w.first().zip(w.get(1)).is_some_and(|(a, b)| !(b.value - a.value).is_finite())))
    {
        return Err(unsupported("automation parameter or interpolation exceeds the supported bounds"));
    }
    // A point before zero can exist (a range write is clamped only to the timeline bound); the
    // plan keeps every point before the destination as it is, so it is no reason to refuse.
    if lane.points.iter().any(|p| p.at > cmd::MAX_POSITION || !p.value.is_finite())
        || lane.points.windows(2).any(|w| w.first().zip(w.get(1)).is_some_and(|(a, b)| a.at >= b.at))
    {
        return Err(unsupported("automation points must be finite and uniquely ordered"));
    }
    if span.shuffle {
        for point in lane.points.iter().filter(|p| p.at >= destination.start && p.at < limit) {
            add(point.at, destination.len())?;
        }
    }
    // An empty lane stays empty (`lane_plan`), so it costs only the lane itself, no events.
    if lane.points.is_empty() {
        return budget.charge(0, 0, lane.param.label().len(), 0, 1);
    }
    let new_points =
        lane.points.len().checked_add(3).and_then(|n| n.checked_mul(span.count + 1)).ok_or_else(|| unsupported("automation count overflow"))?;
    budget.charge(0, new_points, new_points.saturating_mul(64).saturating_add(lane.param.label().len()), 0, 1)
}

/// The existing clip `c` after the destination is cleared (Slip) or opened (Shuffle).
fn place_existing(s: &Session, c: &Clip, span: Span, limit: i64, ids: &mut Ids, plan: &mut Plan, clips: &mut Vec<Clip>) -> Result<()> {
    let destination = span.destination;
    if span.shuffle {
        if c.end() <= destination.start || c.start >= limit {
            clips.push(c.clone());
        } else if c.start >= destination.start {
            let mut moved = c.clone();
            moved.start = add(c.start, destination.len())?;
            check_clip(s, &moved)?;
            clips.push(moved);
        } else {
            clips.push(fragment(s, c, Range::new(c.start, destination.start), c.start, c.id, span.delay, plan)?);
            let fresh = ids.take()?;
            clips.push(fragment(s, c, Range::new(destination.start, c.end()), destination.end, fresh, span.delay, plan)?);
            plan.mappings.push((c.id, fresh, false));
        }
        return Ok(());
    }
    if !c.range().overlaps(&destination) {
        clips.push(c.clone());
        return Ok(());
    }
    let left = c.start < destination.start;
    let right = c.end() > destination.end;
    if left {
        clips.push(fragment(s, c, Range::new(c.start, destination.start), c.start, c.id, span.delay, plan)?);
    }
    if right {
        let retained = if left { ids.take()? } else { c.id };
        clips.push(fragment(s, c, Range::new(destination.end, c.end()), destination.end, retained, span.delay, plan)?);
        if retained != c.id {
            plan.mappings.push((c.id, retained, false));
        }
    }
    if !left && !right {
        plan.removed.insert(c.id);
    }
    Ok(())
}

/// The copies of the part of `c` inside the selection, one at each destination position.
fn place_copies(s: &Session, c: &Clip, span: Span, positions: &[i64], ids: &mut Ids, plan: &mut Plan, clips: &mut Vec<Clip>) -> Result<Vec<ClipId>> {
    let mut copied_ids = Vec::new();
    let Some(piece) = c.range().intersect(&span.range) else { return Ok(copied_ids) };
    for at in positions.iter().take(span.count) {
        let fresh = ids.take()?;
        let start = add(*at, piece.start - span.range.start)?;
        add(start, piece.len())?;
        let mut copied = fragment(s, c, piece, start, fresh, span.delay, plan)?;
        if piece == c.range()
            && let ClipContent::Midi { sequence } = &mut copied.content
        {
            keep_hidden(s, sequence, piece, start, span.delay);
            if let Some(played) = s.midi_originals.get(&c.id.0) {
                let mut played = played.clone();
                keep_hidden(s, &mut played, piece, start, span.delay);
                plan.metadata.performances.push((fresh.0, played));
            }
        }
        check_clip(s, &copied)?;
        clips.push(copied);
        plan.mappings.push((c.id, fresh, piece == c.range()));
        copied_ids.push(fresh);
        plan.copies += 1;
    }
    Ok(copied_ids)
}

type ParseKey = for<'a> fn(&'a str) -> Option<ClipMetadataKey<'a>>;

fn metadata_targets<'key, 'copies, T>(
    key: &'key str,
    parse: ParseKey,
    copies: &'copies BTreeMap<u64, T>,
) -> Option<(ClipMetadataKey<'key>, &'copies T)> {
    let key = parse(key)?;
    let targets = copies.get(&key.owner)?;
    Some((key, targets))
}

fn clip_metadata_count(s: &Session) -> usize {
    s.edit.values.len().saturating_add(s.edit.flags.len())
}

fn duplicate_track_metadata_limit() -> EngineError {
    cmd::bad("track.duplicate", "copied clip metadata exceeds 65536 entries")
}

/// Check the playlist metadata count before the command changes the document.
pub(crate) fn check_duplicate_track_metadata(s: &Session, tracks: &[TrackId]) -> Result<()> {
    let existing = clip_metadata_count(s);
    if existing == 0 {
        return Ok(());
    }

    let mut copies = BTreeMap::<u64, usize>::new();
    let mut most_copies = 0;
    for track in tracks.iter().filter_map(|id| s.track(*id)) {
        for clip in track.playlists.iter().flat_map(|playlist| &playlist.clips) {
            let count = copies.entry(clip.id.0).or_default();
            *count += 1;
            most_copies = most_copies.max(*count);
        }
    }

    // As for Duplicate and Repeat, only what the copies add counts, not what the session holds.
    let mut remaining = MAX_METADATA;
    // Each metadata key belongs to at most one clip ID. Scan the keys only if
    // the upper bound across all keys can't prove there is room.
    if existing.saturating_mul(most_copies) <= remaining {
        return Ok(());
    }
    for key in s.edit.values.keys().chain(s.edit.flags.iter()) {
        if let Some((_, count)) = metadata_targets(key, ClipMetadataKey::parse_for_track_copy, &copies) {
            remaining = remaining.checked_sub(*count).ok_or_else(duplicate_track_metadata_limit)?;
        }
    }
    Ok(())
}

/// Settings stored by clip ID instead of in the clip record.
#[derive(Default)]
struct CopiedClipMetadata {
    values: Vec<(String, f64)>,
    flags: Vec<String>,
    performances: Vec<(u64, soundcraft_midi::Sequence)>,
}

/// The new identities that are pieces of a clip, and what they keep of its settings.
struct PieceIds<'a> {
    /// The identities whose swing state was rebased (see [`fragment`]).
    rebased_swing: &'a BTreeSet<u64>,
    /// The identities of the pieces that start mid-clip: they have ordinary step rows.
    cut: &'a BTreeSet<ClipId>,
}

impl CopiedClipMetadata {
    /// Gives every new clip identity the per-clip settings and saved performance of the clip it came from. Each mapping
    /// holds that clip, the new identity, and whether the new clip is all of it. A piece keeps the tempo of the clip's
    /// audio, but not the lengths that Conform to Tempo recorded for the whole clip, and it already has its part of the
    /// performance and, for an identity in `pieces.rebased_swing`, of the swing state (see [`fragment`]). A piece in
    /// `pieces.cut` does not take the step rows. Refuses with
    /// `capacity_error` when the copies need more than `room` entries.
    fn collect(
        &mut self,
        s: &Session,
        mappings: &[(ClipId, ClipId, bool)],
        pieces: PieceIds,
        parse: ParseKey,
        room: usize,
        capacity_error: impl Fn() -> EngineError,
    ) -> Result<()> {
        let mut copies = BTreeMap::<u64, Vec<(ClipId, bool)>>::new();
        for (old, new, whole) in mappings {
            copies.entry(old.0).or_default().push((*new, *whole));
        }

        let check_capacity = |used: usize, additional: usize| {
            if used.saturating_add(additional) > room {
                return Err(capacity_error());
            }
            Ok(())
        };
        // The pieces brought their part of the swing state with them.
        check_capacity(self.values.len(), self.flags.len())?;
        if copies.is_empty() {
            return Ok(());
        }
        for (key, value) in &s.edit.values {
            if let Some((metadata_key, targets)) = metadata_targets(key, parse, &copies) {
                let conformed = CONFORMED_LENGTHS.contains(&metadata_key.before_owner);
                let step_row = metadata_key.before_owner == STEP_ROW;
                let takes = |(id, whole): &&(ClipId, bool)| (*whole || !conformed) && !(step_row && pieces.cut.contains(id));
                check_capacity(self.values.len().saturating_add(self.flags.len()), targets.iter().filter(takes).count())?;
                self.values.extend(targets.iter().filter(takes).map(|(id, _)| (metadata_key.for_clip(*id), *value)));
            }
        }
        for key in &s.edit.flags {
            if let Some((metadata_key, targets)) = metadata_targets(key, parse, &copies) {
                let swing = metadata_key.before_owner == crate::clip_effects::STEP_SWING_STATE;
                let takes = |(id, _): &&(ClipId, bool)| !swing || !pieces.rebased_swing.contains(&id.0);
                check_capacity(self.values.len().saturating_add(self.flags.len()), targets.iter().filter(takes).count())?;
                self.flags.extend(targets.iter().filter(takes).map(|(id, _)| metadata_key.for_clip(*id)));
            }
        }
        let with_performance: BTreeSet<u64> = self.performances.iter().map(|(id, _)| *id).collect();
        for (old, targets) in copies {
            if let Some(performance) = s.midi_originals.get(&old) {
                let others = targets.into_iter().filter(|(id, _)| !with_performance.contains(&id.0));
                self.performances.extend(others.map(|(id, _)| (id.0, performance.clone())));
            }
        }
        Ok(())
    }

    fn install(self, s: &mut Session) {
        s.edit.values.extend(self.values);
        s.edit.flags.extend(self.flags);
        s.midi_originals.extend(self.performances);
    }
}

/// Copy the settings of whole clips to IDs allocated by a track duplication.
pub(crate) fn duplicate_whole_clip_metadata(s: &mut Session, mappings: &[(ClipId, ClipId)]) -> Result<()> {
    let mappings: Vec<_> = mappings.iter().map(|&(old, new)| (old, new, true)).collect();
    let mut metadata = CopiedClipMetadata::default();
    metadata.collect(
        s,
        &mappings,
        PieceIds { rebased_swing: &BTreeSet::new(), cut: &BTreeSet::new() },
        ClipMetadataKey::parse_for_track_copy,
        MAX_METADATA,
        duplicate_track_metadata_limit,
    )?;
    metadata.install(s);
    Ok(())
}

fn prepare(e: &Engine, p: &Value, kind: Kind) -> Result<Plan> {
    let s = e.session();
    check_params(s, p, kind)?;
    let count = count(kind, p)?;
    validate_tempo(s)?;
    let range = cmd::range_param(e, kind.id(), p)?;
    if range.is_empty() || range.start < 0 || range.end > cmd::MAX_POSITION {
        return Err(cmd::bad(kind.id(), "selection must be a nonempty supported nonnegative range"));
    }
    let (positions, musical) = boundaries(s, p, range, count)?;
    let final_end = positions.last().copied().ok_or_else(|| unsupported("no destination"))?;
    let destination = Range::new(range.end, final_end);
    let span = Span { range, destination, count, shuffle: s.edit.edit_mode == EditMode::Shuffle, delay: 0 };
    let follow = s.edit.automation_follows_edit;
    let mut targets = cmd::tracks_required(e, kind.id(), p)?;
    targets.sort();
    targets.dedup();
    // Track kinds that can't hold clips (folders, auxes, VCAs; Select All selects them) are skipped.
    // An empty audio, MIDI or instrument track still counts.
    targets.retain(|id| s.track(*id).is_none_or(|t| t.kind.has_playlist()));
    if targets.is_empty() {
        return Err(unsupported("no selected track is of a kind that holds clips"));
    }
    if targets.len() > MAX_TRACKS {
        return Err(unsupported("target limit exceeded"));
    }
    let Inventory { all_ids, first_id } = inventory(s)?;
    // Each clip's metadata is looked up by its prefix, so the scanning work is the clip's own entries. The budget
    // bounds the clips and the entries the copies add, not what the session already holds.
    let mut budget = Budget::default();
    let mut shuffle_limits = BTreeMap::new();
    // Cost the entire plan before cloning clip sequences, envelopes or metadata.
    for id in &targets {
        let track = s.track(*id).ok_or_else(|| unsupported("target disappeared"))?;
        check_target(s, track)?;
        let playlist = track.playlist().ok_or_else(|| unsupported("target has no active playlist"))?;
        let limit = if span.shuffle { shuffle_limit(s, *id, destination.start, destination.len())? } else { i64::MAX };
        shuffle_limits.insert(*id, limit);
        for c in &playlist.clips {
            cost_clip(s, c, &playlist.clips, span, limit, &mut budget)?;
        }
        if follow {
            for lane in &track.automation {
                cost_lane(lane, span, limit, &mut budget)?;
            }
        }
    }
    first_id
        .checked_add(u64::try_from(budget.clips).map_err(|_| unsupported("clip id count overflow"))?)
        .ok_or_else(|| unsupported("clip id reservation overflows"))?;
    let mut ids = Ids { next: first_id };
    let mut plan = Plan {
        tracks: Vec::new(),
        mappings: Vec::new(),
        removed: BTreeSet::new(),
        metadata: CopiedClipMetadata::default(),
        cut: BTreeSet::new(),
        rebased_swing: BTreeSet::new(),
        next_id: first_id,
        selection: range,
        selected_clips: Vec::new(),
        copies: 0,
        count,
        destination,
        musical,
    };
    let mut copied_ids = Vec::new();
    for id in targets {
        let track = s.track(id).ok_or_else(|| unsupported("target disappeared"))?;
        let limit = shuffle_limits.get(&id).copied().ok_or_else(|| unsupported("target insertion boundary disappeared"))?;
        let mut clips = Vec::new();
        let span = Span { delay: soundcraft_mix::rtp_delay(s, id), ..span };
        for c in track.clips() {
            // Outside Shuffle the destination cuts the clips it overlaps, so a crossfade at its edges keeps its
            // level as a gain line, like the copies. Shuffle cuts them at its insertion point instead.
            let kept = if span.shuffle { None } else { keep_cut_crossfades(s, c, track.clips(), destination) };
            place_existing(s, kept.as_ref().unwrap_or(c), span, limit, &mut ids, &mut plan, &mut clips)?;
        }
        for c in track.clips() {
            let kept = keep_cut_crossfades(s, c, track.clips(), range);
            copied_ids.extend(place_copies(s, kept.as_ref().unwrap_or(c), span, &positions, &mut ids, &mut plan, &mut clips)?);
        }
        clips.sort_by_key(|c| (c.start, c.id.0));
        let automation = if follow {
            Some(track.automation.iter().map(|l| lane_plan(l, range, destination, count, span.shuffle, limit)).collect::<Result<Vec<_>>>()?)
        } else {
            None
        };
        plan.tracks.push(TrackPlan { id, clips, automation });
    }
    plan.metadata.collect(
        s,
        &plan.mappings,
        PieceIds { rebased_swing: &plan.rebased_swing, cut: &plan.cut },
        ClipMetadataKey::parse,
        MAX_METADATA,
        || unsupported("copied clip metadata exceeds 65536 entries"),
    )?;
    plan.next_id = ids.next;
    plan.selection = match kind {
        Kind::Duplicate => destination,
        Kind::Repeat => s.edit.selection,
        Kind::Extend => Range::new(range.start, destination.end),
    };
    // A selected clip that no longer exists (another edit removed it) is dropped, not an error.
    let kept = s.edit.selected_clips.iter().filter(|id| all_ids.contains(id) && !plan.removed.contains(id)).copied();
    plan.selected_clips = match kind {
        Kind::Duplicate => copied_ids,
        Kind::Repeat => kept.collect(),
        Kind::Extend => kept.chain(copied_ids).collect::<BTreeSet<_>>().into_iter().collect(),
    };
    Ok(plan)
}

pub(crate) fn run(e: &mut Engine, p: &Value, kind: Kind) -> Result<Value> {
    let plan = prepare(e, p, kind)?;
    let response = match kind {
        Kind::Repeat => json!({"repeats": plan.count, "clips": plan.copies, "destination": plan.destination, "musical": plan.musical}),
        _ => json!({"clips": plan.copies, "selection": plan.selection, "destination": plan.destination, "musical": plan.musical}),
    };
    let s = e.session_mut();
    for track in plan.tracks {
        if let Some(target) = s.track_mut(track.id) {
            if let Some(playlist) = target.playlist_mut() {
                playlist.clips = track.clips;
            }
            if let Some(lanes) = track.automation {
                target.automation = lanes;
            }
        }
    }
    // A piece that keeps its clip's identity but not its start loses the step rows.
    let cut_row = |key: &ClipMetadataKey| key.before_owner == STEP_ROW && plan.cut.contains(&ClipId(key.owner));
    let removed_or_cut = |key: &ClipMetadataKey| plan.removed.contains(&ClipId(key.owner)) || cut_row(key);
    s.edit.values.retain(|key, _| !ClipMetadataKey::parse(key).is_some_and(|key| removed_or_cut(&key)));
    s.edit.flags.retain(|key| !ClipMetadataKey::parse(key).is_some_and(|key| plan.removed.contains(&ClipId(key.owner))));
    s.midi_originals.retain(|id, _| !plan.removed.contains(&ClipId(*id)));
    // A clip that keeps its id has the swing state of its piece in place of the one it had.
    for id in &plan.rebased_swing {
        let prefix = crate::clip_effects::step_swing_state_prefix(ClipId(*id));
        s.edit.flags.retain(|key| !key.starts_with(&prefix));
    }
    plan.metadata.install(s);
    s.next_id = plan.next_id;
    s.edit.selection = plan.selection;
    s.edit.selected_clips = plan.selected_clips;
    if s.edit.link_timeline_edit {
        s.edit.timeline_selection = plan.selection;
    }
    Ok(response)
}
