//! Clip Effects: a clip's own equalizer, compressor and gain. The session keeps them beside the clip, by its id: the
//! settings as `clip_fx.<clip>.<setting>` in `EditState::values`, and the flag `clip_fx.bypass.<clip>` while they are
//! bypassed. The flag `clip_gain.bypass.<clip>`, set while the clip's gain line is bypassed, goes with them. A piece or a copy of a clip has an id of its own, so whatever makes one gives it these as well.

use soundcraft_model::{ClipId, Session};
use std::collections::BTreeSet;
use std::sync::Arc;

/// The Clip Effects of one clip, and whether its clip gain is bypassed.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ClipEffects {
    settings: Vec<(String, f64)>,
    bypassed: bool,
    gain_bypassed: bool,
}

impl ClipEffects {
    /// Those of `clip` in `s`.
    pub(crate) fn of(s: &Session, clip: ClipId) -> ClipEffects {
        let prefix = prefix(clip);
        let settings =
            s.edit.values.range(prefix.clone()..).map_while(|(key, value)| Some((key.strip_prefix(&prefix)?.to_string(), *value))).collect();
        ClipEffects { settings, bypassed: s.edit.flag(&bypass(clip)), gain_bypassed: soundcraft_mix::clip_gain_bypassed(s, clip) }
    }

    /// Gives them to `clip`, a new one.
    pub(crate) fn give(&self, s: &mut Session, clip: ClipId) {
        let prefix = prefix(clip);
        s.edit.values.extend(self.settings.iter().map(|(setting, value)| (format!("{prefix}{setting}"), *value)));
        if self.bypassed {
            s.edit.set_flag(&bypass(clip), true);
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

/// Bypasses the clip gain of `clip`, or makes it count again.
pub(crate) fn bypass_gain(s: &mut Session, clip: ClipId, on: bool) {
    s.edit.set_flag(&format!("{GAIN_BYPASS}{}", clip.0), on);
}

/// The clips whose clip gain is bypassed.
pub(crate) fn bypassed_gains(s: &Session) -> BTreeSet<ClipId> {
    s.edit.flags.iter().filter_map(|key| key.strip_prefix(GAIN_BYPASS)?.parse().ok().map(ClipId)).collect()
}

/// Refuses to move clip gain onto a track's volume when a clip that would move overlaps a clip with a bypassed gain.
/// The volume is one line for the whole track, so it would change what the bypassed clip sounds like, and switching its
/// gain on again would not undo that. `moving` says which clips of `tr` would move. Nothing has changed when it refuses.
pub(crate) fn refuse_over_bypassed(
    command: &str,
    tr: &soundcraft_model::Track,
    bypassed: &BTreeSet<ClipId>,
    moving: impl Fn(&soundcraft_model::Clip) -> bool,
) -> crate::Result<()> {
    if bypassed.is_empty() {
        return Ok(());
    }
    let clips = tr.clips();
    let over = clips.iter().filter(|c| moving(c)).find_map(|c| clips.iter().find(|b| bypassed.contains(&b.id) && b.range().overlaps(&c.range())));
    match over {
        Some(b) => Err(crate::cmd::bad(
            command,
            format!(
                "`{}` has a bypassed clip gain and overlaps a clip whose gain would move to the volume; end the bypass or move the clips apart first",
                b.name
            ),
        )),
        None => Ok(()),
    }
}

const GAIN_BYPASS: &str = "clip_gain.bypass.";

/// The clip whose Clip Effects the key of a value, or a flag, belongs to.
fn owner(key: &str) -> Option<ClipId> {
    if let Some(id) = key.strip_prefix(GAIN_BYPASS) {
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
