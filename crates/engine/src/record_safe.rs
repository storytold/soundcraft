//! Record Safe: a track that nothing may record-enable. It is kept with the session's flags, by
//! track, so an older SoundCraft opens the session as before.

use soundcraft_model::{Session, TrackId};

/// Why `mix.record_arm` refuses when every track it is given is in Record Safe.
pub const REFUSAL: &str = "the track is in Record Safe: turn that off first (mix.record_safe)";

const FLAG: &str = "track.record_safe.";

fn key(t: TrackId) -> String {
    format!("{FLAG}{}", t.0)
}

/// Whether the session flag `flag` protects a track.
pub(crate) fn is_flag(flag: &str) -> bool {
    flag.starts_with(FLAG)
}

/// Whether `t` is in Record Safe.
pub fn is_on(s: &Session, t: TrackId) -> bool {
    s.edit.flag(&key(t))
}

/// Put `t` in Record Safe, which also takes it out of record, or release it.
pub(crate) fn set(s: &mut Session, t: TrackId, on: bool) {
    s.edit.set_flag(&key(t), on);
    if on && let Some(track) = s.track_mut(t) {
        track.mixer.record_arm = false;
    }
}
