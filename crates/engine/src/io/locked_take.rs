//! Where a recorded take goes when it covers a time- or edit-locked clip. Edits leave a locked clip
//! whole and lay a new clip over it ([`crate::edit::place_clip`]); a take laid over one would play
//! together with it, so a take never overlaps a locked clip. A time lock keeps the clip's position:
//! the take replaces what it covers and the clip is cut around it, each piece keeping its lock and
//! position. An edit lock keeps the clip's content: the take is only placed that way when the pass
//! allows it ([`OverEditLocked`]); otherwise it is held off the timeline ([`HeldTake`]).
use super::{Clip, Engine, Range, Samples, Session, TrackId};
use crate::edit;
use soundcraft_model::{ClipContent, ClipId};

/// What a record pass does with a take that would change an edit-locked clip: the
/// `over_edit_locked` of `transport.record`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OverEditLocked {
    /// Hold the take off the timeline ([`HeldTake`]): what a pass nobody can be asked about does.
    #[default]
    Keep,
    /// Place it, cutting the edit-locked clip around it; the pieces stay edit-locked.
    Place,
    /// Hold it, and the window asks at the end of the pass whether to place it.
    Ask,
}

impl OverEditLocked {
    /// The choice named `name` (`keep`, `place` or `ask`).
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "keep" => Some(Self::Keep),
            "place" => Some(Self::Place),
            "ask" => Some(Self::Ask),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Keep => "keep",
            Self::Place => "place",
            Self::Ask => "ask",
        }
    }
}

/// A take that was not placed because it would change an edit-locked clip. An audio take's file is
/// in the session (the Clip List) all the same; the clip is kept here, with the names of the
/// edit-locked clips it covers, until the next record pass ends or the session is replaced. Undo
/// or Redo that takes its track away lets it go: a track made afterwards can take the same id.
#[derive(Debug, Clone, PartialEq)]
pub struct HeldTake {
    pub track: TrackId,
    /// The playlist the take was recorded on: its place among the track's playlists, and its name
    /// then, by which it is found again when Delete Unused Playlists has moved it. A loop pass after
    /// the first makes a new playlist and shows it; the held pass still goes back to its own.
    pub playlist: usize,
    pub playlist_name: String,
    /// Which take of the pass the clip is from: the clips of one take (one per file) are placed
    /// together or not at all.
    pub take: usize,
    pub clip: Clip,
    pub locked: Vec<String>,
}

/// What placing the takes of a record pass did about locked clips: how many takes cut a locked clip
/// to make room, and the takes it held.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LockedTakes {
    pub cut: usize,
    pub held: Vec<HeldTake>,
}

impl LockedTakes {
    /// Whether a MIDI take is among the held ones: it has no file, so only this list keeps it.
    pub fn holds_midi(&self) -> bool {
        self.held.iter().any(|h| matches!(h.clip.content, ClipContent::Midi { .. }))
    }

    /// Whether an audio take is among the held ones (its file is in the Clip List).
    pub fn holds_audio(&self) -> bool {
        self.held.iter().any(|h| h.clip.source().is_some())
    }

    /// Undo or Redo put `s` in place: let go of the takes whose track it does not have. A track
    /// made after that can take the same id, and a take must never land on another track.
    pub(crate) fn drop_takes_without_track(&mut self, s: &Session) {
        self.held.retain(|h| s.track(h.track).is_some());
    }
}

/// How the takes of a record pass go over locked clips (`over`), and where what that did is noted.
pub(crate) struct TakesOverLocked<'a> {
    pub over: OverEditLocked,
    pub report: &'a mut LockedTakes,
}

#[cfg(test)]
impl<'a> TakesOverLocked<'a> {
    /// The default: hold a take that would change an edit-locked clip.
    pub fn keep(report: &'a mut LockedTakes) -> Self {
        TakesOverLocked { over: OverEditLocked::Keep, report }
    }
}

/// The names of the edit-locked clips on `track` that any of `ranges` covers, each once.
fn edit_locked_under(s: &Session, track: TrackId, ranges: &[Range]) -> Vec<String> {
    let Some(t) = s.track(track) else { return Vec::new() };
    let mut names: Vec<String> = Vec::new();
    for c in t.clips().iter().filter(|c| c.edit_locked && ranges.iter().any(|r| c.start < r.end && c.end() > r.start)) {
        if !names.contains(&c.name) {
            names.push(c.name.clone());
        }
    }
    names
}

/// Place the clips of one take on `track` (one pass of it: its files, one after another), as
/// `locks.over` says for an edit-locked clip they cover. They are placed or held together.
/// Returns the ids of the clips placed.
pub(crate) fn place_take_clips(s: &mut Session, track: TrackId, clips: Vec<Clip>, locks: &mut TakesOverLocked<'_>) -> Vec<ClipId> {
    let ranges: Vec<Range> = clips.iter().map(Clip::range).collect();
    let locked = edit_locked_under(s, track, &ranges);
    if !locked.is_empty() && locks.over != OverEditLocked::Place {
        let (playlist, playlist_name) =
            s.track(track).map_or((0, String::new()), |t| (t.active_playlist, t.playlist().map_or_else(String::new, |p| p.name.clone())));
        let take = locks.report.held.last().map_or(0, |h| h.take + 1);
        let held =
            clips.into_iter().map(|clip| HeldTake { track, playlist, playlist_name: playlist_name.clone(), take, clip, locked: locked.clone() });
        locks.report.held.extend(held);
        return Vec::new();
    }
    let mut ids = Vec::with_capacity(clips.len());
    for clip in clips {
        ids.push(clip.id);
        if edit::place_take(s, track, clip) {
            locks.report.cut += 1;
        }
    }
    ids
}

/// Where held take `h` can still go: the place among its track's playlists of the playlist it was
/// recorded on, found by its name (a playlist has no other identity) at its old place or, when
/// Delete Unused Playlists has moved it, at the one place that has that name. None when its track,
/// that playlist or its file is no longer in the session.
fn destination(s: &Session, h: &HeldTake) -> Option<usize> {
    let t = s.track(h.track)?;
    let at_its_place = t.playlists.get(h.playlist).is_some_and(|p| p.name == h.playlist_name);
    let playlist = if at_its_place {
        h.playlist
    } else {
        let mut named = t.playlists.iter().enumerate().filter(|(_, p)| p.name == h.playlist_name);
        match (named.next(), named.next()) {
            (Some((i, _)), None) => i,
            _ => return None,
        }
    };
    h.clip.source().is_none_or(|src| s.source(src).is_some()).then_some(playlist)
}

/// The edit-locked clips that placing the held takes would cut now, on the playlists they would go
/// to, each once, as (id, start, end). The window compares what it asked about with this before it
/// places them: Undo or a lock may change the clips under a take while the takes stay held.
pub fn edit_locked_under_held(s: &Session, held: &[HeldTake]) -> Vec<(ClipId, Samples, Samples)> {
    let mut under: Vec<(ClipId, Samples, Samples)> = Vec::new();
    for h in held {
        let Some(p) = destination(s, h).and_then(|i| s.track(h.track)?.playlists.get(i)) else { continue };
        let r = h.clip.range();
        for c in p.clips.iter().filter(|c| c.edit_locked && c.start < r.end && c.end() > r.start) {
            if !under.iter().any(|u| u.0 == c.id) {
                under.push((c.id, c.start, c.end()));
            }
        }
    }
    under.sort_unstable();
    under
}

/// What [`place_held_takes`] did: the clips placed, how many takes were left out (their track,
/// playlist or file is gone), and how many of the clips placed cut a locked clip.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PlacedHeldTakes {
    pub clips: Vec<ClipId>,
    pub left_out: usize,
    pub cut: usize,
}

/// Place the takes held by the last record pass, each on the playlist it was recorded on, cutting
/// the edit-locked clips they cover (the pieces stay edit-locked). A take is placed whole: one of
/// whose clips has lost its track, its playlist or its file is left out, all its clips with it.
/// The takes are no longer held afterwards.
pub fn place_held_takes(e: &mut Engine) -> PlacedHeldTakes {
    let held = std::mem::take(&mut e.locked_takes.held);
    let mut out = PlacedHeldTakes::default();
    let s = e.session_mut();
    for take in held.chunk_by(|a, b| (a.take, a.track) == (b.take, b.track)) {
        let Some(playlists) = take.iter().map(|h| destination(s, h)).collect::<Option<Vec<usize>>>() else {
            out.left_out += 1;
            continue;
        };
        for (h, playlist) in take.iter().zip(playlists) {
            let mut clip = h.clip.clone();
            clip.id = s.new_clip_id();
            let id = clip.id;
            // Placed on its own playlist, whichever one the track shows now.
            let shown = s.track(h.track).map_or(0, |t| t.active_playlist);
            if let Some(t) = s.track_mut(h.track) {
                t.active_playlist = playlist;
            }
            if edit::place_take(s, h.track, clip) {
                out.cut += 1;
            }
            if let Some(t) = s.track_mut(h.track) {
                t.active_playlist = shown;
            }
            out.clips.push(id);
        }
    }
    e.locked_takes.cut += out.cut;
    out
}
