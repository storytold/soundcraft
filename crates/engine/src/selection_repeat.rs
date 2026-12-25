//! Immutable, bounded arrangement duplication. General clipboard editing is independent.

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

impl<'a> ClipMetadataKey<'a> {
    fn parse(key: &'a str) -> Option<Self> {
        let (before_owner, owner, after_owner) = metadata_parts(key)?;
        let first = *owner.as_bytes().first()?;
        // Keys we can copy must spell the ID exactly as its decimal Display does.
        if !first.is_ascii_digit() || (first == b'0' && owner.len() > 1) {
            return None;
        }
        Some(Self { owner: owner.parse().ok()?, before_owner, after_owner })
    }

    fn for_clip(&self, id: ClipId) -> String {
        format!("{}{}{}", self.before_owner, id.0, self.after_owner)
    }
}

fn metadata_parts(key: &str) -> Option<(&'static str, &str, &str)> {
    for prefix in ["clip_fx.bypass.", "clip.bpm.", "clip.len0.", "clip.pitch."] {
        if let Some(id) = key.strip_prefix(prefix) {
            return Some((prefix, id, ""));
        }
    }
    for prefix in ["clip_fx.", "elastic."] {
        if let Some(rest) = key.strip_prefix(prefix) {
            let (id, _) = rest.split_once('.')?;
            return Some((prefix, id, &rest[id.len()..]));
        }
    }
    None
}

/// The families of per-clip metadata whose keys are `<family>.<clip>.<setting>`.
const PREFIXED_FAMILIES: [&str; 2] = ["clip_fx", "elastic"];
/// The families whose key is `<family>.<clip>`.
const EXACT_FAMILIES: [&str; 4] = ["clip.bpm", "clip.len0", "clip.pitch", "clip_fx.bypass"];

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
fn check_sequence(sequence: &soundcraft_midi::Sequence) -> Result<()> {
    if sequence.notes.iter().any(|n| {
        n.start < 0
            || n.length <= 0
            || n.start.checked_add(n.length).is_none()
            || n.pitch > 127
            || !(1..=127).contains(&n.velocity)
            || n.release_velocity > 127
            || n.channel > 15
    }) || sequence.ctrls.iter().any(|c| {
        c.tick < 0
            || c.channel > 15
            || match c.kind {
                soundcraft_midi::CtrlKind::Cc(number) => number > 127 || !(0..=127).contains(&c.value),
                soundcraft_midi::CtrlKind::PitchBend => !(-8192..=8191).contains(&c.value),
                soundcraft_midi::CtrlKind::PolyPressure(pitch) => pitch > 127 || !(0..=127).contains(&c.value),
                _ => !(0..=127).contains(&c.value),
            }
    }) || sequence.sysex.iter().any(|e| e.tick < 0)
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
        || c.sync_point > c.length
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
            check_sequence(sequence)?;
            if let Some(original) = s.midi_originals.get(&c.id.0) {
                check_sequence(original)?;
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
    // Per-clip effect, elastic and saved-performance settings describe the whole clip,
    // so a piece can't carry them.
    if s.midi_originals.contains_key(&c.id.0) || !clip_value_keys(s, c.id).is_empty() || !clip_flag_keys(s, c.id).is_empty() {
        return Err(unsupported("a piece of a clip with clip effects or a saved performance cannot be copied or split safely"));
    }
    Ok(())
}

/// The part of `c` inside `range`, placed at `start`. Source offset, stretch and gain follow
/// the trim; a fade at a cut edge is dropped. Gain points before the piece's start and past its end stay, hidden.
/// MIDI is assigned in the source before rebasing.
fn fragment(s: &Session, c: &Clip, range: Range, start: i64, id: ClipId) -> Result<Clip> {
    if range.is_empty() || range.start < c.start || range.end > c.end() {
        return Err(unsupported("fragment lies outside its clip"));
    }
    let mut out = c.clone();
    out.id = id;
    if range.start > out.start {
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

/// A whole copy of `c` placed at `start` keeps the events hidden past `c`'s end hidden: the copy's
/// origin can round to another tick, which would move such an event inside the copy. Hidden and
/// shown are judged where playback puts an event, after the track's real-time `delay`.
fn keep_hidden(s: &Session, sequence: &mut soundcraft_midi::Sequence, c: &Clip, start: i64, delay: i64) {
    let (sr, tempo) = (s.sample_rate, &s.tempo);
    let (from, to) = (tempo.samples_to_ticks(c.start, sr), tempo.samples_to_ticks(start, sr));
    let end = start.saturating_add(c.length);
    // Playback delays notes and controllers by the track's real-time delay; SysEx is not
    // scheduled by playback, and export judges it on its plain tick, so it takes no delay.
    let hidden = |tick: i64, delay: i64| tempo.tick_to_samples(from.saturating_add(soundcraft_mix::delayed_tick(tick, delay)), sr) >= c.end();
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
    mappings: Vec<(ClipId, ClipId)>,
    removed: BTreeSet<ClipId>,
    metadata: CopiedClipMetadata,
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

/// Check and cost one clip of a target track: its copies, and how the destination edit touches it.
fn cost_clip(s: &Session, c: &Clip, span: Span, limit: i64, budget: &mut Budget) -> Result<()> {
    let Span { range, destination, count, shuffle, .. } = span;
    let end = c
        .start
        .checked_add(c.length)
        .filter(|end| c.start >= 0 && c.length > 0 && *end <= cmd::MAX_POSITION)
        .ok_or_else(|| unsupported("invalid destination clip timing"))?;
    let (points, bytes, metadata, metadata_bytes) = clip_cost(s, c)?;
    let touched = if shuffle { end > destination.start && c.start < limit } else { c.range().overlaps(&destination) };
    // The clip stays once; a touched one may be split into two pieces. The session already holds its
    // metadata (a split piece carries none), so only the copies add entries and their bytes.
    let pieces = if touched { 2 } else { 1 };
    budget.charge(pieces, points.saturating_mul(pieces), bytes.saturating_mul(pieces), 0, 1)?;
    if let Some(piece) = c.range().intersect(&range) {
        check_fragment(s, c, piece)?;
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
    // In Slip a piece that keeps the clip's own identity keeps its per-clip settings and saved
    // performance, as when Clear or Paste trim a clip. Only a piece that gets a new identity (the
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
            clips.push(fragment(s, c, Range::new(c.start, destination.start), c.start, c.id)?);
            let fresh = ids.take()?;
            clips.push(fragment(s, c, Range::new(destination.start, c.end()), destination.end, fresh)?);
            plan.mappings.push((c.id, fresh));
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
        clips.push(fragment(s, c, Range::new(c.start, destination.start), c.start, c.id)?);
    }
    if right {
        let retained = if left { ids.take()? } else { c.id };
        clips.push(fragment(s, c, Range::new(destination.end, c.end()), destination.end, retained)?);
        if retained != c.id {
            plan.mappings.push((c.id, retained));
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
        let mut copied = fragment(s, c, piece, start, fresh)?;
        if piece == c.range()
            && let ClipContent::Midi { sequence } = &mut copied.content
        {
            keep_hidden(s, sequence, c, start, span.delay);
        }
        check_clip(s, &copied)?;
        clips.push(copied);
        plan.mappings.push((c.id, fresh));
        copied_ids.push(fresh);
        plan.copies += 1;
    }
    Ok(copied_ids)
}

fn metadata_targets<'key, 'copies, T>(key: &'key str, copies: &'copies BTreeMap<u64, T>) -> Option<(ClipMetadataKey<'key>, &'copies T)> {
    let key = ClipMetadataKey::parse(key)?;
    let targets = copies.get(&key.owner)?;
    Some((key, targets))
}

fn clip_metadata_count(s: &Session) -> usize {
    s.edit.values.len().saturating_add(s.edit.flags.len())
}

fn duplicate_track_metadata_limit() -> EngineError {
    cmd::bad("track.duplicate", "resulting clip metadata exceeds 65536 entries")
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

    let mut remaining = MAX_METADATA.saturating_sub(existing);
    // Each metadata key belongs to at most one clip ID. Scan the keys only if
    // the upper bound across all keys can't prove there is room.
    if existing.saturating_mul(most_copies) <= remaining {
        return Ok(());
    }
    for key in s.edit.values.keys().chain(s.edit.flags.iter()) {
        if let Some((_, count)) = metadata_targets(key, &copies) {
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

impl CopiedClipMetadata {
    /// Refuses with `capacity_error` when the copies need more than `room` entries.
    fn collect(s: &Session, mappings: &[(ClipId, ClipId)], room: usize, capacity_error: impl Fn() -> EngineError) -> Result<Self> {
        let mut copies = BTreeMap::<u64, Vec<ClipId>>::new();
        for (old, new) in mappings {
            copies.entry(old.0).or_default().push(*new);
        }
        let mut metadata = Self::default();
        if copies.is_empty() {
            return Ok(metadata);
        }

        let check_capacity = |used: usize, additional: usize| {
            if used.saturating_add(additional) > room {
                return Err(capacity_error());
            }
            Ok(())
        };
        for (key, value) in &s.edit.values {
            if let Some((metadata_key, targets)) = metadata_targets(key, &copies) {
                check_capacity(metadata.values.len(), targets.len())?;
                metadata.values.extend(targets.iter().map(|id| (metadata_key.for_clip(*id), *value)));
            }
        }
        for key in &s.edit.flags {
            if let Some((metadata_key, targets)) = metadata_targets(key, &copies) {
                check_capacity(metadata.values.len().saturating_add(metadata.flags.len()), targets.len())?;
                metadata.flags.extend(targets.iter().map(|id| metadata_key.for_clip(*id)));
            }
        }
        for (old, targets) in copies {
            if let Some(performance) = s.midi_originals.get(&old) {
                metadata.performances.extend(targets.into_iter().map(|id| (id.0, performance.clone())));
            }
        }
        Ok(metadata)
    }

    fn install(self, s: &mut Session) {
        s.edit.values.extend(self.values);
        s.edit.flags.extend(self.flags);
        s.midi_originals.extend(self.performances);
    }
}

/// Copy the settings of whole clips to IDs allocated by a track duplication.
pub(crate) fn duplicate_whole_clip_metadata(s: &mut Session, mappings: &[(ClipId, ClipId)]) -> Result<()> {
    let room = MAX_METADATA.saturating_sub(clip_metadata_count(s));
    CopiedClipMetadata::collect(s, mappings, room, duplicate_track_metadata_limit)?.install(s);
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
            cost_clip(s, c, span, limit, &mut budget)?;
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
        for c in track.clips() {
            place_existing(s, c, span, limit, &mut ids, &mut plan, &mut clips)?;
        }
        let span = Span { delay: soundcraft_mix::rtp_delay(s, id), ..span };
        for c in track.clips() {
            copied_ids.extend(place_copies(s, c, span, &positions, &mut ids, &mut plan, &mut clips)?);
        }
        clips.sort_by_key(|c| (c.start, c.id.0));
        let automation = if follow {
            Some(track.automation.iter().map(|l| lane_plan(l, range, destination, count, span.shuffle, limit)).collect::<Result<Vec<_>>>()?)
        } else {
            None
        };
        plan.tracks.push(TrackPlan { id, clips, automation });
    }
    plan.metadata = CopiedClipMetadata::collect(s, &plan.mappings, MAX_METADATA, || unsupported("copied clip metadata exceeds 65536 entries"))?;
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
    s.edit.values.retain(|key, _| !ClipMetadataKey::parse(key).is_some_and(|key| plan.removed.contains(&ClipId(key.owner))));
    s.edit.flags.retain(|key| !ClipMetadataKey::parse(key).is_some_and(|key| plan.removed.contains(&ClipId(key.owner))));
    s.midi_originals.retain(|id, _| !plan.removed.contains(&ClipId(*id)));
    plan.metadata.install(s);
    s.next_id = plan.next_id;
    s.edit.selection = plan.selection;
    s.edit.selected_clips = plan.selected_clips;
    if s.edit.link_timeline_edit {
        s.edit.timeline_selection = plan.selection;
    }
    Ok(response)
}
