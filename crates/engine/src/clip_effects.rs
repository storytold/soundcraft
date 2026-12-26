//! Clip Effects: a clip's own equalizer, compressor and gain. The session keeps them beside the clip, by its id: the
//! settings as `clip_fx.<clip>.<setting>` in `EditState::values`, and the flag `clip_fx.bypass.<clip>` while they are
//! bypassed. A piece or a copy of a clip has an id of its own, so whatever makes one gives it these as well.
//! The Step Sequencer's swing of a clip is kept beside it in the same way, as `midi.step_swing.<clip>`, and goes along.
//! So do its row settings, `midi.step_row.<clip>.<pitch>.<setting>`, but not to a piece that starts in the middle of the
//! clip, nor do they stay on a clip trimmed at the front: there the pattern no longer begins where it did.

use soundcraft_model::{ClipId, Session};
use soundcraft_time::Samples;
use std::collections::BTreeSet;
use std::sync::Arc;

/// The Clip Effects of one clip, and its step settings.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ClipEffects {
    settings: Vec<(String, f64)>,
    bypassed: bool,
    step_swing: Option<f64>,
    pub(crate) step_rows: Vec<(String, f64)>,
}

impl ClipEffects {
    /// Those of `clip` in `s`.
    pub(crate) fn of(s: &Session, clip: ClipId) -> ClipEffects {
        let under = |prefix: String| {
            s.edit.values.range(prefix.clone()..).map_while(|(key, value)| Some((key.strip_prefix(&prefix)?.to_string(), *value))).collect()
        };
        ClipEffects {
            settings: under(prefix(clip)),
            bypassed: s.edit.flag(&bypass(clip)),
            step_swing: s.edit.values.get(&step_swing_key(clip)).copied(),
            step_rows: under(step_row_prefix(clip)),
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
        let rows = step_row_prefix(clip);
        s.edit.values.extend(self.step_rows.iter().map(|(setting, value)| (format!("{rows}{setting}"), *value)));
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

pub(crate) const STEP_ROW: &str = "midi.step_row.";

pub(crate) fn step_row_prefix(clip: ClipId) -> String {
    format!("{STEP_ROW}{}.", clip.0)
}

/// Makes the step rows of `clip` ordinary ones; their notes stay.
pub(crate) fn drop_step_rows(s: &mut Session, clip: ClipId) {
    let prefix = step_row_prefix(clip);
    let keys: Vec<String> = s.edit.values.range(prefix.clone()..).map(|(key, _)| key).take_while(|key| key.starts_with(&prefix)).cloned().collect();
    for key in keys {
        s.edit.values.remove(&key);
    }
}

/// [`drop_step_rows`] for `new`, a copy of the part of clip `old` from `start` on, when that is past the clip's start.
pub(crate) fn drop_step_rows_if_cut(s: &mut Session, old: ClipId, start: Samples, new: ClipId) {
    let prefix = step_row_prefix(new);
    let has_rows = s.edit.values.range(prefix.clone()..).next().is_some_and(|(key, _)| key.starts_with(&prefix));
    if has_rows && s.all_clips().any(|c| c.id == old && c.start < start) {
        drop_step_rows(s, new);
    }
}

/// The clip whose Clip Effects the key of a value, or a flag, belongs to.
fn owner(key: &str) -> Option<ClipId> {
    if let Some(id) = key.strip_prefix(STEP_SWING) {
        return id.parse().ok().map(ClipId);
    }
    if let Some(key) = key.strip_prefix(STEP_ROW) {
        return key.split_once('.')?.0.parse().ok().map(ClipId);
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
