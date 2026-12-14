//! Where a recorded take goes when it covers a time- or edit-locked clip. Edits leave a locked clip
//! whole and lay a new clip over it ([`crate::edit::place_clip`]); a take laid over one would play
//! together with it, so a take never overlaps a locked clip. A time lock keeps the clip's position:
//! the take replaces what it covers and the clip is cut around it, each piece keeping its lock and
//! position. An edit lock keeps the clip's content: an audio take is only placed that way when the
//! pass allows it ([`OverEditLocked`]); otherwise it is held off the timeline ([`HeldTake`]). A MIDI
//! take is recorded into an edit-locked MIDI clip directly ([`edit::record_midi_take`]), time-locked
//! too or not: the clip keeps its place and locks and its notes over the recorded range give way, so
//! nothing is held or asked.
use super::{Clip, Engine, Range, Samples, Session, TrackId};
use crate::edit;
use soundcraft_model::{ClipContent, ClipId, SourceId};
use std::path::{Path, PathBuf};

/// What a record pass does with an audio take that would change an edit-locked clip: the
/// `over_edit_locked` of `transport.record`. A MIDI take does not ask: it is recorded into the clip.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize)]
#[serde(rename_all = "lowercase")]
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

/// An audio take that was not placed because it would change an edit-locked clip. Its file is in the
/// session (the Clip List) all the same; the clip is kept here, with the names of the edit-locked
/// clips it covers, until the next record pass ends or the session is replaced. While it is held, its
/// file stays in the Clip List through Undo and Redo ([`LockedTakes::keep_files`]). Undo or Redo that
/// takes its track away lets it go: a track made afterwards can take the same id.
#[derive(Debug, Clone, PartialEq)]
pub struct HeldTake {
    pub track: TrackId,
    /// The playlist the take was recorded on: its place among the track's playlists, followed
    /// when Delete Unused Playlists moves it, and through Undo and Redo of that (playlists can
    /// share a name, so a name does not say which one it is). `None` once that playlist is
    /// deleted: the take is left out. A loop pass after the first makes a new playlist and shows
    /// it; the held pass still goes back to its own.
    pub playlist: Option<usize>,
    /// Where the take's playlist was before each Delete Unused Playlists that moved or deleted it
    /// while the take was held, the latest last: Undo of that step takes the take back there.
    pub before_deletes: Vec<Option<usize>>,
    /// The name of that playlist then: a check only. A take whose place now holds a playlist of
    /// another name is left out rather than placed there.
    pub playlist_name: String,
    /// Which take of the pass the clip is from: the clips of one take (one per file) are placed
    /// together or not at all.
    pub take: usize,
    pub clip: Clip,
    /// The clip's file, for an audio take, in full (a path the session names inside its folder is
    /// taken there): which file the clip's source id names. Save names it anew (inside the session
    /// folder, or a copy in another one for Save As), and the take follows ([`LockedTakes::follow_save`]).
    /// Undo and Redo can bring back another file under that id, and then the take's file is kept under
    /// a new one ([`LockedTakes::keep_files`]).
    pub file: Option<String>,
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
    /// Undo or Redo replaced `before` with `after`: let go of the takes whose track `after` does
    /// not have (a track made after that can take the same id, and a take must never land on
    /// another track), and follow each take's playlist to its place in `after`.
    ///
    /// Playlists are only added at the end (New, Duplicate, a loop pass) or all deleted but the
    /// one shown (Delete Unused Playlists), so the number of a track's playlists says what the
    /// step did: Undo that brings back more of them takes back a Delete Unused Playlists, and the
    /// take goes back to where it was before that step (a take deleted with its playlist comes
    /// back with it); for a Delete Unused Playlists made before the take was held, the playlist
    /// kept had been the one shown before it. Redo that leaves fewer does the step again. Any
    /// other change keeps the places of the playlists still there.
    pub(crate) fn follow_history(&mut self, before: &Session, after: &Session, undo: bool) {
        self.held.retain(|h| after.track(h.track).is_some());
        for h in &mut self.held {
            let (Some(b), Some(a)) = (before.track(h.track), after.track(h.track)) else { continue };
            let (was, now) = (b.playlists.len(), a.playlists.len());
            if undo && was == 1 && now > 1 {
                h.playlist = match h.before_deletes.pop() {
                    Some(at) => at,
                    None => h.playlist.filter(|at| *at == 0).map(|_| a.active_playlist),
                };
            } else if !undo && now == 1 && was > 1 {
                h.deleted_unused(b.active_playlist);
            } else {
                h.playlist = h.playlist.filter(|at| *at < now);
            }
        }
    }

    /// Delete Unused Playlists kept only playlist `kept` of `track`, now its first, and deleted at
    /// least one other: the takes held on it go there, those held on another one are left out until
    /// Undo brings their playlist back.
    pub(crate) fn playlists_deleted(&mut self, track: TrackId, kept: usize) {
        for h in self.held.iter_mut().filter(|h| h.track == track) {
            h.deleted_unused(kept);
        }
    }

    /// Undo or Redo replaced `before` with `after`: a held take's file that `after` no longer has
    /// (the file came in with the pass, which made no undo step) is put back, with its audio, and
    /// `after`'s next id is moved past it, so the take stays placeable with its own audio and no
    /// later file takes its id. When `after` has another file under that id (a step on the Redo
    /// list, which a pass of held takes leaves, made it before the pass), the take's file is put
    /// back under a new id and the take's clips follow it. So it is when `after` names the same file
    /// under that id with other audio: an undone take whose file left the folder, so the held take
    /// was written under its name. The takes whose track went are already let go.
    pub(crate) fn keep_files(&mut self, before: &Session, after: &mut std::sync::Arc<Session>) {
        // (the id in `before`, the id in `after`) of each file put back.
        let mut moved: Vec<(SourceId, SourceId)> = Vec::new();
        for h in &mut self.held {
            let (Some(id), Some(path)) = (h.clip.source(), h.file.as_deref()) else { continue };
            let held = names_file(before, id, path);
            if names_file(after, id, path) && !(held && other_audio(before, after, id)) {
                continue;
            }
            let Some(src) = before.source(id).filter(|_| held) else { continue };
            let to = match moved.iter().find(|m| m.0 == id) {
                Some(m) => m.1,
                None => {
                    // `after` may name files from another folder, or from none (a step before the
                    // first Save): the file put back is named in full unless it is found the same.
                    let file = if is_file(after, &src.path, path) { src.path.clone() } else { path.to_string() };
                    let s = std::sync::Arc::make_mut(after);
                    let to = if s.source(id).is_none() {
                        s.next_id = s.next_id.max(id.0.saturating_add(1));
                        id
                    } else {
                        SourceId(s.alloc())
                    };
                    s.sources.push(soundcraft_model::Source { id: to, path: file, ..src.clone() });
                    if let Some(audio) = before.pool.get(id) {
                        s.pool.insert(to, std::sync::Arc::clone(audio));
                    }
                    moved.push((id, to));
                    to
                }
            };
            if let ClipContent::Audio { source, .. } = &mut h.clip.content {
                *source = to;
            }
        }
    }

    /// Save replaced `before` with `after`, which names the files anew: inside the session folder,
    /// or copies in another folder for Save As. A held take whose id named its file in `before`
    /// follows that id to the file `after` names.
    pub(crate) fn follow_save(&mut self, before: &Session, after: &Session) {
        for h in &mut self.held {
            let (Some(id), Some(file)) = (h.clip.source(), h.file.as_mut()) else { continue };
            if names_file(before, id, file)
                && let Some(src) = after.source(id)
            {
                *file = file_at(after, &src.path).to_string_lossy().into_owned();
            }
        }
    }
}

/// Where `path`, as `s` names a file, is: a path relative to the session (what Save writes) is
/// inside the session's folder.
fn file_at(s: &Session, path: &str) -> PathBuf {
    match &s.folder {
        Some(dir) if Path::new(path).is_relative() => dir.join(path),
        _ => PathBuf::from(path),
    }
}

/// Whether `path`, as `s` names a file, is `file` (a held take's, [`HeldTake::file`]), however
/// the session names it.
fn is_file(s: &Session, path: &str, file: &str) -> bool {
    path == file || super::same_path(&file_at(s, path), Path::new(file))
}

/// Whether source `id` has other audio in `after` than in `before`: another recording under the same
/// name, not the one held.
fn other_audio(before: &Session, after: &Session, id: SourceId) -> bool {
    match (before.pool.get(id), after.pool.get(id)) {
        (Some(a), Some(b)) => !std::sync::Arc::ptr_eq(a, b),
        _ => false,
    }
}

/// Whether source `id` of `s` names `file`.
fn names_file(s: &Session, id: SourceId, file: &str) -> bool {
    s.source(id).is_some_and(|src| is_file(s, &src.path, file))
}

impl HeldTake {
    /// Delete Unused Playlists kept the playlist at `kept` only, now first.
    fn deleted_unused(&mut self, kept: usize) {
        self.before_deletes.push(self.playlist);
        self.playlist = self.playlist.filter(|at| *at == kept).map(|_| 0);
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
/// `locks.over` says for an edit-locked clip they cover. They are placed or held together. A MIDI
/// take is recorded into the edit-locked MIDI clips it covers ([`edit::record_midi_take`]). Returns
/// the ids of the clips placed or recorded into.
pub(crate) fn place_take_clips(s: &mut Session, track: TrackId, clips: Vec<Clip>, locks: &mut TakesOverLocked<'_>) -> Vec<ClipId> {
    if clips.iter().all(|c| matches!(c.content, ClipContent::Midi { .. })) {
        let mut ids = Vec::with_capacity(clips.len());
        for clip in clips {
            let (into, cut) = edit::record_midi_take(s, track, clip);
            ids.extend(into);
            locks.report.cut += cut;
        }
        return ids;
    }
    let ranges: Vec<Range> = clips.iter().map(Clip::range).collect();
    let locked = edit_locked_under(s, track, &ranges);
    if !locked.is_empty() && locks.over != OverEditLocked::Place {
        let (playlist, playlist_name) =
            s.track(track).map_or((0, String::new()), |t| (t.active_playlist, t.playlist().map_or_else(String::new, |p| p.name.clone())));
        let take = locks.report.held.last().map_or(0, |h| h.take + 1);
        let held = clips.into_iter().map(|clip| HeldTake {
            file: clip.source().and_then(|id| s.source(id)).map(|src| file_at(s, &src.path).to_string_lossy().into_owned()),
            track,
            playlist: Some(playlist),
            before_deletes: Vec::new(),
            playlist_name: playlist_name.clone(),
            take,
            clip,
            locked: locked.clone(),
        });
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
/// recorded on, as followed through Delete Unused Playlists and Undo ([`HeldTake::playlist`]).
/// None when its track, that playlist or its file is no longer in the session (the clip's source id
/// no longer names its file), or when the playlist at that place no longer has the name it had.
fn destination(s: &Session, h: &HeldTake) -> Option<usize> {
    let playlist = h.playlist?;
    let t = s.track(h.track)?;
    let named = t.playlists.get(playlist).is_some_and(|p| p.name == h.playlist_name);
    let file = h.clip.source().is_none_or(|id| h.file.as_deref().map_or(s.source(id).is_some(), |path| names_file(s, id, path)));
    (named && file).then_some(playlist)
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
/// The takes are no longer held afterwards. When every take is left out, the session is not
/// touched, so the command makes no undo step.
pub fn place_held_takes(e: &mut Engine) -> PlacedHeldTakes {
    let held = std::mem::take(&mut e.locked_takes.held);
    let mut out = PlacedHeldTakes::default();
    let mut placeable = Vec::new();
    for take in held.chunk_by(|a, b| (a.take, a.track) == (b.take, b.track)) {
        match take.iter().map(|h| destination(e.session(), h)).collect::<Option<Vec<usize>>>() {
            Some(playlists) => placeable.push((take, playlists)),
            None => out.left_out += 1,
        }
    }
    if placeable.is_empty() {
        return out;
    }
    let s = e.session_mut();
    for (take, playlists) in placeable {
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
