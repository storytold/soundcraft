//! Clip Effects: a clip's own equalizer, compressor and gain. The session keeps them beside the clip, by its id: the
//! settings as `clip_fx.<clip>.<setting>` in `EditState::values`, and the flag `clip_fx.bypass.<clip>` while they are
//! bypassed. A piece or a copy of a clip has an id of its own, so whatever makes one gives it these as well.

use soundcraft_model::{ClipId, Session};

/// The Clip Effects of one clip.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ClipEffects {
    settings: Vec<(String, f64)>,
    bypassed: bool,
}

impl ClipEffects {
    /// Those of `clip` in `s`.
    pub(crate) fn of(s: &Session, clip: ClipId) -> ClipEffects {
        let prefix = prefix(clip);
        let settings =
            s.edit.values.range(prefix.clone()..).map_while(|(key, value)| Some((key.strip_prefix(&prefix)?.to_string(), *value))).collect();
        ClipEffects { settings, bypassed: s.edit.flag(&bypass(clip)) }
    }

    /// Gives them to `clip`, a new one.
    pub(crate) fn give(&self, s: &mut Session, clip: ClipId) {
        let prefix = prefix(clip);
        s.edit.values.extend(self.settings.iter().map(|(setting, value)| (format!("{prefix}{setting}"), *value)));
        if self.bypassed {
            s.edit.set_flag(&bypass(clip), true);
        }
    }
}

fn prefix(clip: ClipId) -> String {
    format!("clip_fx.{}.", clip.0)
}

fn bypass(clip: ClipId) -> String {
    format!("clip_fx.bypass.{}", clip.0)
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
