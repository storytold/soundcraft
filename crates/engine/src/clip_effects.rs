//! Clip Effects: a clip's own equalizer, compressor and gain. The session keeps them beside the clip, by its id: the
//! settings as `clip_fx.<clip>.<setting>` in `EditState::values`, and the flag `clip_fx.bypass.<clip>` while they are
//! bypassed. A piece or a copy of a clip has an id of its own, so whatever makes one gives it these as well, and with
//! them the tempo that Conform to Tempo recorded for the clip, `clip.bpm.<clip>`.

use soundcraft_model::{ClipId, Session};
use std::collections::BTreeSet;
use std::sync::Arc;

/// The Clip Effects of one clip, and the tempo recorded for its audio.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ClipEffects {
    settings: Vec<(String, f64)>,
    bypassed: bool,
    /// Not for a warped clip: its audio was rendered at another speed, and only the clip itself can go back to the original.
    tempo: Option<f64>,
}

impl ClipEffects {
    /// Those of `clip` in `s`.
    pub(crate) fn of(s: &Session, clip: ClipId) -> ClipEffects {
        let prefix = prefix(clip);
        let settings =
            s.edit.values.range(prefix.clone()..).map_while(|(key, value)| Some((key.strip_prefix(&prefix)?.to_string(), *value))).collect();
        let warped = s.edit.values.contains_key(&format!("elastic.{}.src", clip.0));
        let tempo = s.edit.values.get(&tempo(clip)).copied().filter(|_| !warped);
        ClipEffects { settings, bypassed: s.edit.flag(&bypass(clip)), tempo }
    }

    /// Gives them to `clip`, a new one.
    pub(crate) fn give(&self, s: &mut Session, clip: ClipId) {
        let prefix = prefix(clip);
        s.edit.values.extend(self.settings.iter().map(|(setting, value)| (format!("{prefix}{setting}"), *value)));
        if self.bypassed {
            s.edit.set_flag(&bypass(clip), true);
        }
        if let Some(bpm) = self.tempo {
            s.edit.values.insert(tempo(clip), bpm);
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

/// The clip whose Clip Effects or recorded tempo the key of a value, or a flag, belongs to.
fn owner(key: &str) -> Option<ClipId> {
    if let Some(id) = key.strip_prefix("clip.bpm.") {
        return id.parse().ok().map(ClipId);
    }
    let key = key.strip_prefix("clip_fx.")?;
    let id = key.strip_prefix("bypass.").or_else(|| Some(key.split_once('.')?.0))?;
    id.parse().ok().map(ClipId)
}

/// The clips that have Clip Effects or a recorded tempo in `s` but aren't in it.
fn left_behind(s: &Session) -> BTreeSet<ClipId> {
    let mut clips: BTreeSet<ClipId> = s.edit.values.keys().chain(&s.edit.flags).filter_map(|key| owner(key)).collect();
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
    edit.values.retain(|key, _| owner(key).is_none_or(|clip| !gone.contains(&clip)));
    edit.flags.retain(|key| owner(key).is_none_or(|clip| !gone.contains(&clip)));
}

/// The id for a copy of `clip`, which gets the same Clip Effects and recorded tempo.
pub(crate) fn id_for_copy(s: &mut Session, clip: ClipId) -> ClipId {
    let copy = s.new_clip_id();
    share(s, [(clip, copy)]);
    copy
}

/// Gives each new clip, the second of a pair, the Clip Effects and recorded tempo of the clip it was made from,
/// the first.
pub(crate) fn share(s: &mut Session, pairs: impl IntoIterator<Item = (ClipId, ClipId)>) {
    for (clip, new) in pairs {
        ClipEffects::of(s, clip).give(s, new);
    }
}
