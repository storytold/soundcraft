//! Clip Effects: a clip's own equalizer, compressor and gain. The session keeps them beside the clip, by its id: the
//! settings as `clip_fx.<clip>.<setting>` in `EditState::values`, and the flag `clip_fx.bypass.<clip>` while they are
//! bypassed. The flag `clip_gain.bypass.<clip>`, set while the clip's gain line is bypassed, goes with them.
//! A piece or a copy of a clip has an id of its own, so whatever makes one gives it these as well.
//! The Step Sequencer's swing of a clip is kept beside it in the same way, as `midi.step_swing.<clip>`, and goes along.

use serde::{Deserialize, Serialize};
use soundcraft_model::{ClipId, Session, Track};
use soundcraft_time::Samples;
use std::collections::{BTreeMap, BTreeSet};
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
}

/// The Clip Effects of one clip, whether its clip gain is bypassed, and its step swing.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ClipEffects {
    settings: Vec<(String, f64)>,
    bypassed: bool,
    step_swing: Option<f64>,
    step_swing_state: Option<String>,
    gain_bypassed: bool,
}

impl ClipEffects {
    /// Those of `clip` in `s`.
    pub(crate) fn of(s: &Session, clip: ClipId) -> ClipEffects {
        let prefix = prefix(clip);
        let settings =
            s.edit.values.range(prefix.clone()..).map_while(|(key, value)| Some((key.strip_prefix(&prefix)?.to_string(), *value))).collect();
        let swing_prefix = step_swing_state_prefix(clip);
        let step_swing_state = s
            .edit
            .flags
            .range(swing_prefix.clone()..)
            .take_while(|key| key.starts_with(&swing_prefix))
            .find_map(|key| key.strip_prefix(&swing_prefix).map(str::to_string));
        ClipEffects {
            settings,
            bypassed: s.edit.flag(&bypass(clip)),
            step_swing: s.edit.values.get(&step_swing_key(clip)).copied(),
            step_swing_state,
            gain_bypassed: soundcraft_mix::clip_gain_bypassed(s, clip),
        }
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
        if let Some(state) = &self.step_swing_state {
            s.edit.flags.insert(format!("{}{state}", step_swing_state_prefix(clip)));
        }
        if self.gain_bypassed {
            bypass_gain(s, clip, true);
        }
    }
}

fn prefix(clip: ClipId) -> String {
    format!("clip_fx.{}.", clip.0)
}

fn bypass(clip: ClipId) -> String {
    format!("clip_fx.bypass.{}", clip.0)
}

const STEP_SWING: &str = "midi.step_swing.";
pub(crate) const STEP_SWING_STATE: &str = "step_swing_state.";

pub(crate) fn step_swing_key(clip: ClipId) -> String {
    format!("{STEP_SWING}{}", clip.0)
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

pub(crate) fn set_swing_state(s: &mut Session, clip: ClipId, state: &SwingState) {
    let prefix = step_swing_state_prefix(clip);
    s.edit.flags.retain(|key| !key.starts_with(&prefix));
    if let Some(encoded) = state.encode() {
        s.edit.flags.insert(format!("{prefix}{encoded}"));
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

/// The clip whose Clip Effects the key of a value, or a flag, belongs to.
fn owner(key: &str) -> Option<ClipId> {
    if let Some(id) = key.strip_prefix(GAIN_BYPASS).or_else(|| key.strip_prefix(STEP_SWING)) {
        return id.parse().ok().map(ClipId);
    }
    if let Some(rest) = key.strip_prefix(STEP_SWING_STATE) {
        return rest.split_once('.').and_then(|(id, _)| id.parse().ok()).map(ClipId);
    }
    let key = key.strip_prefix("clip_fx.")?;
    let id = key.strip_prefix("bypass.").or_else(|| Some(key.split_once('.')?.0))?;
    id.parse().ok().map(ClipId)
}

/// The clips that have Clip Effects in `s` but aren't in it.
fn left_behind(s: &Session) -> BTreeSet<ClipId> {
    let mut clips: BTreeSet<ClipId> = s.edit.values.keys().chain(&s.edit.flags).filter_map(|key| owner(key)).collect();
    if !clips.is_empty() {
        for clip in s.tracks.iter().flat_map(|t| &t.playlists).flat_map(|pl| &pl.clips) {
            clips.remove(&clip.id);
        }
    }
    clips
}

/// Drops the Clip Effects of the clips that an edit, which found the session as `before`, took out of `s`. Many an edit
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
    edit.values.retain(|key, _| owner(key).is_none_or(|clip| !gone.contains(&clip)));
    edit.flags.retain(|key| owner(key).is_none_or(|clip| !gone.contains(&clip)));
}

/// The id for a copy of `clip`, which gets the same Clip Effects.
pub(crate) fn id_for_copy(s: &mut Session, clip: ClipId) -> ClipId {
    let copy = s.new_clip_id();
    share(s, [(clip, copy)]);
    copy
}

/// Gives each new clip, the second of a pair, the Clip Effects of the clip it was made from, the first.
pub(crate) fn share(s: &mut Session, pairs: impl IntoIterator<Item = (ClipId, ClipId)>) {
    for (clip, new) in pairs {
        ClipEffects::of(s, clip).give(s, new);
    }
}
