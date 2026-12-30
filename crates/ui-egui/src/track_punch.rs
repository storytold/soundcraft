//! Options › TrackPunch: tracks punched in and out one by one during a take, each by its record-enable button. Every ready
//! track is recorded all along the pass; what is kept is where it was record-enabled.

use soundcraft_engine::io::{Take, track_punch_ready};
use soundcraft_model::{Session, TrackId};
use soundcraft_time::{Range, Samples};

/// A track's spans so far: the last one has no end while the track is in.
type Punches = Vec<(TrackId, Range)>;

/// Whether a pass can start with no track record-enabled.
pub(crate) fn any_ready(s: &Session) -> bool {
    s.tracks.iter().any(|t| track_punch_ready(s, t))
}

fn armed(s: &Session, track: TrackId) -> bool {
    s.track(track).is_some_and(|t| t.mixer.record_arm)
}

fn is_in(punches: &Punches, track: TrackId) -> bool {
    punches.iter().rev().find(|(t, _)| *t == track).is_some_and(|(_, r)| r.end == Samples::MAX)
}

/// The spans as a pass of `takes` starts: the record-enabled tracks are in from the beginning. `None` without TrackPunch.
pub(crate) fn at_start(s: &Session, takes: &[Take]) -> Option<Punches> {
    let on = s.edit.record_mode == "trackpunch" && !s.edit.loop_record && !takes.is_empty();
    on.then(|| takes.iter().filter(|t| armed(s, t.track)).map(|t| (t.track, Range::new(Samples::MIN / 2, Samples::MAX))).collect())
}

/// Whether a track was switched and its punch isn't noted yet.
pub(crate) fn waiting(s: &Session, takes: &[Take], punches: &Punches) -> bool {
    takes.iter().any(|t| armed(s, t.track) != is_in(punches, t.track))
}

/// Punches in or out at `at` the tracks that were switched since the last call. Returns whether any was.
pub(crate) fn follow(s: &Session, takes: &[Take], punches: &mut Punches, at: Option<Samples>) -> bool {
    let Some(at) = at else { return false };
    let mut changed = false;
    for track in takes.iter().map(|t| t.track) {
        match (is_in(punches, track), armed(s, track)) {
            (false, true) => punches.push((track, Range::new(at, Samples::MAX))),
            (true, false) => {
                if let Some((_, r)) = punches.iter_mut().rev().find(|(t, _)| *t == track) {
                    r.end = at.max(r.start);
                }
            }
            _ => continue,
        }
        changed = true;
    }
    punches.retain(|(_, r)| !r.is_empty());
    changed
}
