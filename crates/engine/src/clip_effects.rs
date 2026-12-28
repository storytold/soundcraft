//! Clip Effects: a clip's own equalizer, compressor and gain. The session keeps them beside the clip, by its id: the
//! settings as `clip_fx.<clip>.<setting>` in `EditState::values`, and the flag `clip_fx.bypass.<clip>` while they are
//! bypassed. The flag `clip_gain.bypass.<clip>`, set while the clip's gain line is bypassed, goes with them.
//! A piece or a copy of a clip has an id of its own, so whatever makes one gives it these as well.
//! The Step Sequencer's swing of a clip is kept beside it in the same way, as `midi.step_swing.<clip>`, and goes along.

use soundcraft_model::{ClipId, Session, Track};
use soundcraft_time::Samples;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// The Clip Effects of one clip, whether its clip gain is bypassed, and its step swing.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ClipEffects {
    settings: Vec<(String, f64)>,
    bypassed: bool,
    step_swing: Option<f64>,
    gain_bypassed: bool,
}

impl ClipEffects {
    /// Those of `clip` in `s`.
    pub(crate) fn of(s: &Session, clip: ClipId) -> ClipEffects {
        let prefix = prefix(clip);
        let settings =
            s.edit.values.range(prefix.clone()..).map_while(|(key, value)| Some((key.strip_prefix(&prefix)?.to_string(), *value))).collect();
        ClipEffects {
            settings,
            bypassed: s.edit.flag(&bypass(clip)),
            step_swing: s.edit.values.get(&step_swing_key(clip)).copied(),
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

pub(crate) fn step_swing_key(clip: ClipId) -> String {
    format!("{STEP_SWING}{}", clip.0)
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
