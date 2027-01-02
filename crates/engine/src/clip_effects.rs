//! Clip Effects: a clip's own equalizer, compressor and gain. The session keeps them beside the clip, by its id: the
//! settings as `clip_fx.<clip>.<setting>` in `EditState::values`, and the flag `clip_fx.bypass.<clip>` while they are
//! bypassed. The flag `clip_gain.bypass.<clip>`, set while the clip's gain line is bypassed, goes with them.
//! A piece or a copy of a clip has an id of its own, so whatever makes one gives it these as well, and with them
//! the tempo that Conform to Tempo recorded for the clip, `clip.bpm.<clip>`.
//! The Step Sequencer's swing of a clip is kept beside it in the same way, as `midi.step_swing.<clip>`, and goes along.
//! So do its row settings, `midi.step_row.<clip>.<pitch>.<setting>`, but not to a piece that starts in the middle of the
//! clip, nor do they stay on a clip trimmed at the front: there the pattern no longer begins where it did.

use serde::{Deserialize, Serialize};
use soundcraft_midi::{CtrlEvent, CtrlKind, Note};
use soundcraft_model::{Clip, ClipContent, ClipId, Session, Track};
use soundcraft_time::Samples;
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::sync::Arc;

/// Max serialized bytes accepted for one clip's `SwingState` flag.
const MAX_SWING_STATE_BYTES: usize = 4 * 1024 * 1024;

/// A note touched by Step Swing, remembering its unswung step timing and end-handling mode.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SwungNote {
    pub(crate) id: u64,
    pub(crate) channel: u8,
    pub(crate) pitch: u8,
    pub(crate) cur_start: i64,
    pub(crate) cur_len: i64,
    /// Unswung grid line of the step (may be negative when step 0 begins before the clip start).
    pub(crate) line: i64,
    /// True when step 0 began before tick 0 so its unswung start is clamped to 0.
    pub(crate) clamped_start: bool,
    pub(crate) orig_start: i64,
    pub(crate) orig_len: i64,
    /// True when the original note ended on the 1/32 grid (keeps its end rather than its length).
    pub(crate) keeps_end: bool,
}

/// A polyphonic aftertouch event associated with a [`SwungNote`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SwungCtrl {
    pub(crate) note: u64,
    pub(crate) channel: u8,
    pub(crate) key: u8,
    pub(crate) value: i32,
    pub(crate) cur_tick: i64,
    pub(crate) orig_tick: i64,
    /// True when the event moves with the note's start; false when it keeps its time.
    pub(crate) follows: bool,
}

/// Per-clip state of notes and aftertouch moved or held by Step Swing.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SwingState {
    #[serde(default)]
    pub(crate) notes: Vec<SwungNote>,
    #[serde(default)]
    pub(crate) ctrls: Vec<SwungCtrl>,
}

impl SwingState {
    pub(crate) fn decode(raw: &str) -> Option<SwingState> {
        if raw.len() > MAX_SWING_STATE_BYTES {
            return None;
        }
        let state: SwingState = serde_json::from_str(raw).ok()?;
        if state.notes.len() > soundcraft_midi::MAX_EVENTS || state.ctrls.len() > soundcraft_midi::MAX_EVENTS {
            return None;
        }
        let valid_note =
            |n: &SwungNote| n.channel <= 15 && n.pitch <= 127 && n.cur_start >= 0 && n.cur_len > 0 && n.orig_start >= 0 && n.orig_len > 0;
        let valid_ctrl = |c: &SwungCtrl| c.channel <= 15 && c.key <= 127 && (0..=127).contains(&c.value) && c.cur_tick >= 0 && c.orig_tick >= 0;
        if !state.notes.iter().all(valid_note) || !state.ctrls.iter().all(valid_ctrl) {
            return None;
        }
        Some(state)
    }

    pub(crate) fn encode(&self) -> Option<String> {
        if self.notes.is_empty() {
            return None;
        }
        serde_json::to_string(self).ok().filter(|s| s.len() <= MAX_SWING_STATE_BYTES)
    }

    /// Keeps entries that fall inside a piece mapped by `in_piece`, rebasing unswung origins by `-delta`.
    pub(crate) fn slice(&self, in_piece: impl Fn(i64) -> Option<i64>, delta: i64) -> SwingState {
        let mut kept_ids = BTreeSet::new();
        let mut notes = Vec::new();
        for n in &self.notes {
            let Some(cur_start) = in_piece(n.cur_start) else { continue };
            let raw_orig_start = n.orig_start.saturating_sub(delta);
            let raw_orig_end = n.orig_start.saturating_add(n.orig_len).saturating_sub(delta);
            let clamped_start = n.clamped_start || raw_orig_start < 0;
            let orig_start = raw_orig_start.max(0);
            let orig_len = if n.keeps_end {
                if raw_orig_end <= orig_start {
                    continue;
                }
                raw_orig_end - orig_start
            } else {
                n.orig_len
            };
            kept_ids.insert(n.id);
            notes.push(SwungNote { cur_start, line: n.line.saturating_sub(delta), clamped_start, orig_start, orig_len, ..n.clone() });
        }
        let ctrls = self
            .ctrls
            .iter()
            .filter_map(|c| {
                if !kept_ids.contains(&c.note) {
                    return None;
                }
                let cur_tick = in_piece(c.cur_tick)?;
                Some(SwungCtrl { cur_tick, orig_tick: c.orig_tick.saturating_sub(delta).max(0), ..c.clone() })
            })
            .collect();
        SwingState { notes, ctrls }
    }

    /// The state of a MIDI clip whose first `delta` ticks were cut off its start, so that its notes count from the new
    /// start (a negative `delta` is a start moved earlier). Whatever the cut took out of the clip goes too.
    pub(crate) fn cut_start(&self, delta: i64) -> SwingState {
        self.slice(|tick| (tick >= delta).then(|| tick.saturating_sub(delta)), delta)
    }

    /// Drops what is remembered of notes and aftertouch that `notes` and `ctrls`, those of the clip, no longer hold as
    /// they were remembered: a note drawn later in the place of one must not inherit it.
    pub(crate) fn retain_present(&mut self, notes: &[Note], ctrls: &[CtrlEvent]) {
        let mut held: HashMap<(u8, u8, i64, i64), usize> = HashMap::new();
        for n in notes {
            *held.entry((n.channel, n.pitch, n.start, n.length)).or_insert(0) += 1;
        }
        let mut kept = BTreeSet::new();
        self.notes.retain(|n| {
            let Some(left) = held.get_mut(&(n.channel, n.pitch, n.cur_start, n.cur_len)).filter(|left| **left > 0) else { return false };
            *left -= 1;
            kept.insert(n.id);
            true
        });
        let mut pressed: HashMap<(u8, u8, i64, i32), usize> = HashMap::new();
        for c in ctrls {
            if let CtrlKind::PolyPressure(key) = c.kind {
                *pressed.entry((c.channel, key, c.tick, c.value)).or_insert(0) += 1;
            }
        }
        self.ctrls.retain(|c| {
            let Some(left) = pressed.get_mut(&(c.channel, c.key, c.cur_tick, c.value)).filter(|left| **left > 0) else { return false };
            *left -= 1;
            kept.contains(&c.note)
        });
    }

    /// Follows an edit that changed notes and aftertouch in place: `notes` and `ctrls` hold each one as it was and as it
    /// is. A note that now starts elsewhere or sits on another channel was placed by hand, so it leaves the state with its
    /// aftertouch. One that kept its start keeps its entry under the new key, and a new length is the one it keeps.
    /// Aftertouch that moved to another key or channel keeps its entry as well.
    pub(crate) fn follow(&mut self, notes: &[(Note, Note)], ctrls: &[(CtrlEvent, CtrlEvent)]) {
        let mut pool: HashMap<(u8, u8, i64, i64), VecDeque<usize>> = HashMap::new();
        for (i, n) in self.notes.iter().enumerate() {
            pool.entry((n.channel, n.pitch, n.cur_start, n.cur_len)).or_default().push_back(i);
        }
        let mut ctrl_pool: HashMap<(u8, u8, i64, i32), VecDeque<usize>> = HashMap::new();
        for (i, c) in self.ctrls.iter().enumerate() {
            ctrl_pool.entry((c.channel, c.key, c.cur_tick, c.value)).or_default().push_back(i);
        }
        let mut gone = BTreeSet::new();
        for (was, now) in notes {
            let Some(i) = pool.get_mut(&(was.channel, was.pitch, was.start, was.length)).and_then(VecDeque::pop_front) else { continue };
            let Some(entry) = self.notes.get_mut(i) else { continue };
            if (now.start, now.channel) != (was.start, was.channel) {
                gone.insert(entry.id);
                continue;
            }
            entry.pitch = now.pitch;
            if now.length != was.length {
                // It keeps the length it was given, whatever the original note did at its end.
                (entry.cur_len, entry.orig_len, entry.keeps_end) = (now.length, now.length, false);
            }
        }
        for (was, now) in ctrls {
            let (CtrlKind::PolyPressure(from), CtrlKind::PolyPressure(to)) = (was.kind, now.kind) else { continue };
            let Some(i) = ctrl_pool.get_mut(&(was.channel, from, was.tick, was.value)).and_then(VecDeque::pop_front) else { continue };
            if let Some(sc) = self.ctrls.get_mut(i) {
                (sc.channel, sc.key, sc.cur_tick) = (now.channel, to, now.tick);
            }
        }
        self.notes.retain(|n| !gone.contains(&n.id));
        self.ctrls.retain(|c| !gone.contains(&c.note));
    }
}

/// The Clip Effects of one clip, whether its clip gain is bypassed, its step settings, and the tempo recorded for its audio.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ClipEffects {
    settings: Vec<(String, f64)>,
    bypassed: bool,
    step_swing: Option<f64>,
    pub(crate) step_rows: Vec<(String, f64)>,
    step_swing_state: Option<String>,
    gain_bypassed: bool,
    /// Not for a warped clip: its audio was rendered at another speed, and only the clip itself can go back to the original.
    tempo: Option<f64>,
    /// Of a clip that is as long as Conform to Tempo made it: its length at the speed of its file, and the one it got. With
    /// them a clip that had to stop at the next one gets its end back.
    lengths: Option<(f64, f64)>,
}

// RoomTone stores the effective gain in the session document. Keep the rest in edit
// values so it survives deletion of the original clip and does not belong to any clip id.
const TONE_FX: &str = "room_tone.fx.";
const TONE_PARAMS: &str = "room_tone.fx.params.";
const TONE_BYPASS: &str = "room_tone.fx.bypass";
const TONE_BYPASSED_GAIN: &str = "room_tone.fx.bypassed_gain_db";

pub(crate) fn clear_room_tone(s: &mut Session) {
    s.room_tone = None;
    s.edit.values.retain(|key, _| !key.starts_with(TONE_FX));
}

fn params<'a>(s: &'a Session, prefix: &'a str) -> impl Iterator<Item = (&'a str, f64)> {
    s.edit.values.range(prefix.to_owned()..).map_while(move |(key, value)| Some((key.strip_prefix(prefix)?, *value)))
}

impl ClipEffects {
    /// Save just the audio settings. Bypassed clip gain still needs its original level
    /// when enabled again. Keeping the effective level in RoomTone also serves old readers.
    pub(crate) fn capture_tone(s: &mut Session, clip: ClipId, gain_db: f32) -> bool {
        if !gain_db.is_finite() {
            return false;
        }
        let bypassed = s.edit.flag(&bypass(clip));
        let gain_bypassed = soundcraft_mix::clip_gain_bypassed(s, clip);
        let Some(effects) = Self::tone_audio(s, &prefix(clip), bypassed, gain_bypassed, 1) else { return false };
        clear_room_tone(s);
        if bypassed {
            s.edit.values.insert(TONE_BYPASS.into(), 1.0);
        }
        if gain_bypassed {
            s.edit.values.insert(TONE_BYPASSED_GAIN.into(), f64::from(gain_db));
        }
        s.edit.values.extend(effects.settings.into_iter().map(|(key, value)| (format!("{TONE_PARAMS}{key}"), value)));
        true
    }

    pub(crate) fn for_fill(s: &Session, copies: usize) -> Option<(ClipEffects, f32)> {
        let tone = s.room_tone?;
        let saved_gain = s.edit.values.get(TONE_BYPASSED_GAIN).map(|&db| db as f32);
        let gain = saved_gain.unwrap_or(tone.gain_db);
        if !gain.is_finite() {
            return None;
        }
        let effects = Self::tone_audio(s, TONE_PARAMS, s.edit.values.contains_key(TONE_BYPASS), saved_gain.is_some(), copies)?;
        Some((effects, gain))
    }

    // Match selection_repeat's metadata budget across the whole fill, including both
    // flags. Bound each suffix before cloning it: effects_set accepts 64 Unicode
    // characters, so even with a 20-digit id every generated key is under 300 bytes.
    fn tone_audio(s: &Session, prefix: &str, bypassed: bool, gain_bypassed: bool, copies: usize) -> Option<ClipEffects> {
        const MAX_ENTRIES: usize = 65_536;
        let limit = (MAX_ENTRIES.checked_div(copies)?).checked_sub(usize::from(bypassed) + usize::from(gain_bypassed))?;
        let mut effects = ClipEffects { bypassed, gain_bypassed, ..Default::default() };
        for (key, value) in params(s, prefix) {
            if effects.settings.len() >= limit || key.len() > 64 * 4 || !value.is_finite() {
                return None;
            }
            effects.settings.push((key.to_owned(), value));
        }
        Some(effects)
    }

    /// Those of `clip` in `s`.
    pub(crate) fn of(s: &Session, clip: ClipId) -> ClipEffects {
        let under = |prefix: String| params(s, &prefix).map(|(key, value)| (key.to_owned(), value)).collect();
        let warped = s.edit.values.contains_key(&format!("elastic.{}.src", clip.0));
        let tempo = s.edit.values.get(&tempo(clip)).copied().filter(|_| !warped);
        ClipEffects {
            settings: under(prefix(clip)),
            bypassed: s.edit.flag(&bypass(clip)),
            step_swing: s.edit.values.get(&step_swing_key(clip)).copied(),
            step_rows: under(step_row_prefix(clip)),
            step_swing_state: raw_swing_state(s, clip),
            gain_bypassed: soundcraft_mix::clip_gain_bypassed(s, clip),
            tempo,
            lengths: None,
        }
    }

    /// Those of the part of `clip` from `from` on, as a copy of that range has them: a MIDI clip whose start the copy cuts
    /// off counts its notes from the new start, and so does its swing state. Its step rows are ordinary ones.
    pub(crate) fn of_copy(s: &Session, clip: &Clip, from: Samples) -> ClipEffects {
        let mut effects = ClipEffects::of(s, clip.id);
        effects.lengths = conformed_lengths(s, clip.id, clip.length, effects.tempo);
        let source = s.tracks.iter().flat_map(|t| &t.playlists).flat_map(|pl| &pl.clips).find(|c| c.id == clip.id);
        if let Some(c) = source.filter(|c| from > c.start && matches!(c.content, ClipContent::Midi { .. })) {
            let ticks = |at| s.tempo.samples_to_ticks(at, s.sample_rate);
            let delta = ticks(from).saturating_sub(ticks(c.start));
            effects.step_swing_state =
                effects.step_swing_state.as_deref().and_then(SwingState::decode).and_then(|state| state.cut_start(delta).encode());
            effects.step_rows.clear();
        }
        effects
    }

    /// Gives them to `clip`, a new one.
    pub(crate) fn give(&self, s: &mut Session, clip: ClipId) {
        let prefix = prefix(clip);
        s.edit.values.extend(self.settings.iter().map(|(setting, value)| (format!("{prefix}{setting}"), *value)));
        if self.bypassed {
            s.edit.set_flag(&bypass(clip), true);
        }
        if let Some(swing) = self.step_swing {
            s.edit.values.insert(step_swing_key(clip), swing);
        }
        let rows = step_row_prefix(clip);
        s.edit.values.extend(self.step_rows.iter().map(|(setting, value)| (format!("{rows}{setting}"), *value)));
        if let Some(state) = &self.step_swing_state {
            s.edit.flags.insert(format!("{}{state}", step_swing_state_prefix(clip)));
        }
        if self.gain_bypassed {
            bypass_gain(s, clip, true);
        }
        if let Some(bpm) = self.tempo {
            s.edit.values.insert(tempo(clip), bpm);
        }
        if let Some((len0, conformed)) = self.lengths {
            s.edit.values.insert(format!("clip.len0.{}", clip.0), len0);
            s.edit.values.insert(format!("clip.conformed_len.{}", clip.0), conformed);
        }
    }
}

fn prefix(clip: ClipId) -> String {
    format!("clip_fx.{}.", clip.0)
}

fn bypass(clip: ClipId) -> String {
    format!("clip_fx.bypass.{}", clip.0)
}

fn tempo(clip: ClipId) -> String {
    format!("clip.bpm.{}", clip.0)
}

fn conformed_lengths(s: &Session, clip: ClipId, length: Samples, tempo: Option<f64>) -> Option<(f64, f64)> {
    tempo?;
    let value = |key: &str| s.edit.values.get(&format!("clip.{key}.{}", clip.0)).copied();
    let whole = || s.find_clip(clip).is_none_or(|(_, c)| c.length == length);
    value("len0").zip(value("conformed_len")).filter(|(_, len)| *len == length as f64 && whole())
}

const STEP_SWING: &str = "midi.step_swing.";
pub(crate) const STEP_SWING_STATE: &str = "step_swing_state.";

pub(crate) fn step_swing_key(clip: ClipId) -> String {
    format!("{STEP_SWING}{}", clip.0)
}

pub(crate) const STEP_ROW: &str = "midi.step_row.";

pub(crate) fn step_row_prefix(clip: ClipId) -> String {
    format!("{STEP_ROW}{}.", clip.0)
}

/// Whether `clip` has rows with steps of their own.
pub(crate) fn has_step_rows(s: &Session, clip: ClipId) -> bool {
    let prefix = step_row_prefix(clip);
    s.edit.values.range(prefix.clone()..).next().is_some_and(|(key, _)| key.starts_with(&prefix))
}

/// Makes the step rows of `clip` ordinary ones; their notes stay.
pub(crate) fn drop_step_rows(s: &mut Session, clip: ClipId) {
    let prefix = step_row_prefix(clip);
    let keys: Vec<String> = s.edit.values.range(prefix.clone()..).map(|(key, _)| key).take_while(|key| key.starts_with(&prefix)).cloned().collect();
    for key in keys {
        s.edit.values.remove(&key);
    }
}

/// Moves the step rows of `clip` with its notes before all of them are transposed. A row whose pitch would leave the key
/// range has its notes pressed onto the last key: they are an ordinary row there, and so is a row that shares that key
/// with other notes pressed onto it, which would otherwise count as its own.
pub(crate) fn transpose_step_rows(s: &mut Session, clip: ClipId, semitones: i64) {
    let rows = ClipEffects::of(s, clip).step_rows;
    if rows.is_empty() {
        return;
    }
    let pitches: std::collections::BTreeSet<i64> = match s.find_clip(clip).map(|(_, c)| &c.content) {
        Some(ClipContent::Midi { sequence }) => sequence.notes.iter().map(|n| i64::from(n.pitch)).collect(),
        _ => return,
    };
    // Whether notes from further out than `from` are pressed onto the key that its row moves to.
    let shared = |from: i64| match from + semitones {
        0 if semitones < 0 => pitches.range(..from).next().is_some(),
        127 if semitones > 0 => pitches.range(from + 1..).next().is_some(),
        _ => false,
    };
    move_step_rows(s, clip, rows, |pitch| (!shared(pitch)).then_some(pitch + semitones));
}

/// Moves the step rows of `clip` with its notes after all that play were inverted; `sum` is their lowest and highest
/// pitch together, so a note goes from `pitch` to `sum - pitch`. The notes that don't play keep their pitch: a row that
/// would come to one of these `hidden` pitches becomes an ordinary one, as its next edit would take their notes along.
pub(crate) fn invert_step_rows(s: &mut Session, clip: ClipId, sum: i64, hidden: &BTreeSet<i64>) {
    let rows = ClipEffects::of(s, clip).step_rows;
    move_step_rows(s, clip, rows, |pitch| Some(sum - pitch).filter(|to| *to == pitch || !hidden.contains(to)));
}

/// Puts each of `rows` at the pitch `to` gives for its own; one without a pitch there becomes an ordinary row.
fn move_step_rows(s: &mut Session, clip: ClipId, rows: Vec<(String, f64)>, to: impl Fn(i64) -> Option<i64>) {
    drop_step_rows(s, clip);
    let prefix = step_row_prefix(clip);
    for (setting, value) in rows {
        let Some((pitch, name)) = setting.split_once('.') else { continue };
        let Some(moved) = pitch.parse().ok().and_then(&to) else { continue };
        if (0..=127).contains(&moved) {
            s.edit.values.insert(format!("{prefix}{moved}.{name}"), value);
        }
    }
}

pub(crate) fn step_swing_state_prefix(clip: ClipId) -> String {
    format!("{STEP_SWING_STATE}{}.", clip.0)
}

pub(crate) fn raw_swing_state(s: &Session, clip: ClipId) -> Option<String> {
    let prefix = step_swing_state_prefix(clip);
    s.edit.flags.range(prefix.clone()..).take_while(|key| key.starts_with(&prefix)).find_map(|key| key.strip_prefix(&prefix).map(str::to_string))
}

pub(crate) fn swing_state(s: &Session, clip: ClipId) -> Option<SwingState> {
    raw_swing_state(s, clip).and_then(|raw| SwingState::decode(&raw))
}

/// Keeps `state` as the swing state of `clip` in place of the one it had. False when the state has notes but is too
/// large to keep: the clip then has none, and a command that needs to restore its notes later refuses ([`SwingState::encode`]).
pub(crate) fn set_swing_state(s: &mut Session, clip: ClipId, state: &SwingState) -> bool {
    let prefix = step_swing_state_prefix(clip);
    s.edit.flags.retain(|key| !key.starts_with(&prefix));
    match state.encode() {
        Some(encoded) => {
            s.edit.flags.insert(format!("{prefix}{encoded}"));
            true
        }
        None => state.notes.is_empty(),
    }
}

/// Bypasses the clip gain of `clip`, or makes it count again.
pub(crate) fn bypass_gain(s: &mut Session, clip: ClipId, on: bool) {
    s.edit.set_flag(&format!("{GAIN_BYPASS}{}", clip.0), on);
}

/// The clips whose clip gain is bypassed.
pub(crate) fn bypassed_gains(s: &Session) -> BTreeSet<ClipId> {
    s.edit.flags.iter().filter_map(|key| key.strip_prefix(GAIN_BYPASS)?.parse().ok().map(ClipId)).collect()
}

/// The gains that [`lift_bypassed_gains`] took off: the clip, its gain and its gain line.
pub(crate) type LiftedGains = Vec<(ClipId, f32, Vec<(Samples, f32)>)>;

/// Takes the gain off the `bypassed` clips of `tr` while the others' gain moves to the volume line, so that they count
/// as what they sound like: clips without a gain. [`put_back_gains`] ends it.
pub(crate) fn lift_bypassed_gains(tr: &mut Track, bypassed: &BTreeSet<ClipId>) -> LiftedGains {
    let clips = tr.playlist_mut().map(|pl| pl.clips.iter_mut()).into_iter().flatten();
    clips.filter(|c| bypassed.contains(&c.id)).map(|c| (c.id, std::mem::take(&mut c.gain_db), std::mem::take(&mut c.gain_env))).collect()
}

/// Gives the clips of `tr` their gains back.
pub(crate) fn put_back_gains(tr: &mut Track, lifted: LiftedGains) {
    let mut lifted: BTreeMap<_, _> = lifted.into_iter().map(|(clip, db, line)| (clip, (db, line))).collect();
    for c in tr.playlist_mut().map(|pl| pl.clips.iter_mut()).into_iter().flatten() {
        if let Some(gain) = lifted.remove(&c.id) {
            (c.gain_db, c.gain_env) = gain;
        }
    }
}

const GAIN_BYPASS: &str = "clip_gain.bypass.";

/// The clip whose Clip Effects or recorded tempo the key of a value, or a flag, belongs to.
fn owner(key: &str) -> Option<ClipId> {
    if let Some(id) = ["clip.bpm.", "clip.len0.", "clip.conformed_len."].iter().find_map(|family| key.strip_prefix(family)) {
        return id.parse().ok().map(ClipId);
    }
    if let Some(id) = key.strip_prefix(GAIN_BYPASS).or_else(|| key.strip_prefix(STEP_SWING)) {
        return id.parse().ok().map(ClipId);
    }
    if let Some(key) = key.strip_prefix(STEP_ROW) {
        return key.split_once('.')?.0.parse().ok().map(ClipId);
    }
    if let Some(rest) = key.strip_prefix(STEP_SWING_STATE) {
        return rest.split_once('.').and_then(|(id, _)| id.parse().ok()).map(ClipId);
    }
    let key = key.strip_prefix("clip_fx.")?;
    let id = key.strip_prefix("bypass.").or_else(|| Some(key.split_once('.')?.0))?;
    id.parse().ok().map(ClipId)
}

/// Whole lengths saved by session import go away with the clips they describe.
fn setting_owner(key: &str) -> Option<ClipId> {
    if let Some(rest) = key.strip_prefix(crate::edit::IMPORT_SPAN) {
        return rest.split_once('.').and_then(|(id, _)| id.parse().ok()).map(ClipId);
    }
    owner(key)
}

/// The clips whose settings survive them.
fn left_behind(s: &Session) -> BTreeSet<ClipId> {
    let mut clips: BTreeSet<ClipId> = s.edit.values.keys().chain(&s.edit.flags).filter_map(|key| setting_owner(key)).collect();
    if !clips.is_empty() {
        for clip in s.tracks.iter().flat_map(|t| &t.playlists).flat_map(|pl| &pl.clips) {
            clips.remove(&clip.id);
        }
    }
    clips
}

/// Drops the Clip Effects and recorded tempos of the clips that an edit, which found the session as `before`, took out of `s`. Many an edit
/// makes pieces only to throw them away, so what they leave behind would add up.
pub(crate) fn forget_gone(before: &Session, s: &mut Arc<Session>) {
    let mut gone = left_behind(s);
    if !gone.is_empty() {
        let earlier = left_behind(before);
        gone.retain(|clip| !earlier.contains(clip));
    }
    if gone.is_empty() {
        return;
    }
    let edit = &mut Arc::make_mut(s).edit;
    edit.values.retain(|key, _| setting_owner(key).is_none_or(|clip| !gone.contains(&clip)));
    edit.flags.retain(|key| owner(key).is_none_or(|clip| !gone.contains(&clip)));
}

/// Restore the settings and performances that Record removed when it covered or cut clips.
/// Leave later changes to surviving clips alone. The caller drops the new clips' settings with [`forget_gone`].
pub(crate) fn bring_back(before: &Session, s: &mut Session, was: &[Clip], now: &[Clip]) {
    let mut added: HashMap<_, _> = now.iter().map(|c| (c.id, c)).collect();
    let mut covered = BTreeSet::new();
    for clip in was {
        let kept = added.remove(&clip.id);
        if kept == Some(clip) {
            continue;
        }
        if let Some(played) = before.midi_originals.get(&clip.id.0) {
            s.midi_originals.insert(clip.id.0, played.clone());
        }
        if kept.is_none() {
            covered.insert(clip.id);
        } else if kept.is_some_and(|c| c.content != clip.content)
            && let Some(raw) = raw_swing_state(before, clip.id)
        {
            let prefix = step_swing_state_prefix(clip.id);
            s.edit.flags.retain(|key| !key.starts_with(&prefix));
            s.edit.flags.insert(format!("{prefix}{raw}"));
        }
    }
    if !covered.is_empty() {
        let restore = |key: &str| setting_owner(key).is_some_and(|id| covered.contains(&id));
        s.edit.values.extend(before.edit.values.iter().filter(|(key, _)| restore(key)).map(|(key, value)| (key.clone(), *value)));
        s.edit.flags.extend(before.edit.flags.iter().filter(|key| restore(key)).cloned());
    }
    // The take and any new pieces left by the punch also had their own copy for Restore Performance.
    for id in added.keys() {
        s.midi_originals.remove(&id.0);
    }
}

/// Drops what Step Swing remembers of the notes and aftertouch that an edit, which found the session as `before`, took
/// out or changed ([`SwingState::retain_present`]). An edit that keeps a note known through a change of its pitch or
/// length tells [`follow_swing`] first.
pub(crate) fn forget_edited_swing(before: &Session, s: &mut Arc<Session>) {
    let states = s.edit.flags.range(STEP_SWING_STATE.to_string()..).take_while(|key| key.starts_with(STEP_SWING_STATE));
    let clips: Vec<ClipId> = states.filter_map(|key| owner(key)).collect();
    for id in clips {
        let Some(clip) = s.all_clips().find(|c| c.id == id) else { continue };
        let ClipContent::Midi { sequence } = &clip.content else { continue };
        // Nothing to look at where the edit left both the clip and its state alone.
        let as_it_was = before.all_clips().find(|c| c.id == id).is_some_and(|c| c.content == clip.content);
        if as_it_was && raw_swing_state(before, id) == raw_swing_state(s, id) {
            continue;
        }
        let Some(mut state) = swing_state(s, id) else { continue };
        let had = (state.notes.len(), state.ctrls.len());
        state.retain_present(&sequence.notes, &sequence.ctrls);
        if (state.notes.len(), state.ctrls.len()) != had {
            set_swing_state(Arc::make_mut(s), id, &state);
        }
    }
}

/// The id for a copy of `clip`, which gets the same Clip Effects and recorded tempo.
pub(crate) fn id_for_copy(s: &mut Session, clip: ClipId) -> ClipId {
    let copy = s.new_clip_id();
    share(s, [(clip, copy)]);
    if let Some((_, c)) = s.find_clip(clip)
        && let Some((len0, conformed)) = conformed_lengths(s, clip, c.length, s.edit.values.get(&tempo(copy)).copied())
    {
        s.edit.values.insert(format!("clip.len0.{}", copy.0), len0);
        s.edit.values.insert(format!("clip.conformed_len.{}", copy.0), conformed);
    }
    copy
}

/// The id for a copy of the material of `clip` from `from` on, which gets the Clip Effects as [`share_copy`] gives them.
pub(crate) fn id_for_part(s: &mut Session, clip: &Clip, from: Samples) -> ClipId {
    let copy = s.new_clip_id();
    share_copy(s, [(clip, copy)], from);
    copy
}

/// Gives each new clip, the second of a pair, the Clip Effects and recorded tempo of the clip it was made from, the first.
pub(crate) fn share(s: &mut Session, pairs: impl IntoIterator<Item = (ClipId, ClipId)>) {
    for (clip, new) in pairs {
        ClipEffects::of(s, clip).give(s, new);
        // A copy starts at the same file and stretch. A later cut compares its own length to this span.
        let prefix = format!("{}{id}.", crate::edit::IMPORT_SPAN, id = clip.0);
        if let Some((key, &length)) = s.edit.values.range(prefix.clone()..).next()
            && let Some(rest) = key.strip_prefix(&prefix)
        {
            s.edit.values.insert(format!("{}{id}.{rest}", crate::edit::IMPORT_SPAN, id = new.0), length);
        }
    }
}

/// [`share`] for new clips made from the material of the clips of `pairs` from `from` on ([`ClipEffects::of_copy`]).
pub(crate) fn share_copy<'a>(s: &mut Session, pairs: impl IntoIterator<Item = (&'a Clip, ClipId)>, from: Samples) {
    for (clip, new) in pairs {
        ClipEffects::of_copy(s, clip, from).give(s, new);
    }
}

/// Keeps the swing state of a MIDI clip in step with an edit that changed its notes and aftertouch in place: `before`
/// and `after` hold them as they were and as they are, each list in the same order ([`SwingState::follow`]). The other
/// controllers, which no swing moves, may come and go between them.
pub(crate) fn follow_swing(s: &mut Session, clip: ClipId, before: (&[Note], &[Note]), ctrls: (&[CtrlEvent], &[CtrlEvent])) {
    let same = |a: &Note, b: &Note| (a.channel, a.pitch, a.start, a.length) == (b.channel, b.pitch, b.start, b.length);
    let notes: Vec<(Note, Note)> = before.0.iter().zip(before.1).filter(|(a, b)| !same(a, b)).map(|(a, b)| (*a, *b)).collect();
    if notes.is_empty() {
        return;
    }
    let Some(mut state) = swing_state(s, clip) else { return };
    let pressure = |c: &&CtrlEvent| matches!(c.kind, CtrlKind::PolyPressure(_));
    let ctrls: Vec<(CtrlEvent, CtrlEvent)> = ctrls
        .0
        .iter()
        .filter(pressure)
        .zip(ctrls.1.iter().filter(pressure))
        .filter(|(a, b)| (a.channel, a.tick, a.kind) != (b.channel, b.tick, b.kind))
        .map(|(a, b)| (*a, *b))
        .collect();
    state.follow(&notes, &ctrls);
    set_swing_state(s, clip, &state);
}

/// Counts the swing state of a MIDI clip from its new start after a trim cut `delta` ticks off it, and makes its step
/// rows ordinary ones.
pub(crate) fn cut_step_start(s: &mut Session, clip: ClipId, delta: i64) {
    if delta == 0 {
        return;
    }
    drop_step_rows(s, clip);
    if let Some(state) = swing_state(s, clip) {
        set_swing_state(s, clip, &state.cut_start(delta));
    }
}
