//! Folder blocks in the track order.
//!
//! A folder's membership is a parent link on each member (`Track::folder`); the display order is
//! the flat `Session::tracks` list. The engine keeps one rule between the two: a folder's
//! descendants, nested folders included, directly follow it, in order. A track and its
//! descendants are its *block*. `track.move` moves whole blocks and a session that breaks the
//! rule (made by builds whose `track.move` moved a single row) is put back in order when the
//! engine takes it ([`normalize_folder_order`]).

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use soundcraft_model::{Session, TrackId};

/// How many folder levels a parent chain is followed: guards against a cyclic chain in a hostile
/// session file.
const MAX_DEPTH: usize = 64;

/// Whether `track` sits inside `folder`, directly or through nested folders.
pub fn is_inside(s: &Session, track: TrackId, folder: TrackId) -> bool {
    let mut current = s.track(track).and_then(|track| track.folder);
    for _ in 0..MAX_DEPTH {
        match current {
            Some(parent) if parent == folder => return true,
            Some(parent) => current = s.track(parent).and_then(|track| track.folder),
            None => return false,
        }
    }
    false
}

/// The rows `track` heads in `Session::tracks`: itself and the run of its descendants directly
/// after it. For a track that is not a folder (or an empty one) that is its own row.
pub fn track_block(s: &Session, track: TrackId) -> Option<Range<usize>> {
    let start = s.track_index(track)?;
    let members = s.tracks.iter().skip(start + 1).take_while(|candidate| is_inside(s, candidate.id, track)).count();
    Some(start..start + 1 + members)
}

/// The parent folder a track's link names, when that track is in the session (a link to a
/// missing track counts as the top level).
pub(crate) fn parent_of(s: &Session, track: TrackId) -> Option<TrackId> {
    s.track(track).and_then(|track| track.folder).filter(|parent| *parent != track && s.track(*parent).is_some())
}

/// The track order with every folder's descendants pulled to directly after it, each group keeping
/// its relative order. Tracks caught in a cyclic folder chain keep their place among the top level.
pub(crate) fn folder_order(s: &Session) -> Vec<TrackId> {
    let mut children: HashMap<TrackId, Vec<TrackId>> = HashMap::new();
    let mut roots = Vec::new();
    for track in &s.tracks {
        match parent_of(s, track.id) {
            Some(parent) => children.entry(parent).or_default().push(track.id),
            None => roots.push(track.id),
        }
    }
    let mut order = Vec::with_capacity(s.tracks.len());
    let mut seen = HashSet::with_capacity(s.tracks.len());
    // Roots first, then whatever a cycle kept unreached, in their session order.
    let starts: Vec<TrackId> = roots.into_iter().chain(s.tracks.iter().map(|track| track.id)).collect();
    for start in starts {
        // An explicit stack: a hostile file can nest folders far deeper than the call stack allows.
        let mut stack = vec![start];
        while let Some(id) = stack.pop() {
            if !seen.insert(id) {
                continue;
            }
            order.push(id);
            if let Some(kids) = children.get(&id) {
                stack.extend(kids.iter().rev().copied());
            }
        }
    }
    order
}

/// Reorder `tracks` to `order` (a permutation of their ids).
pub(crate) fn apply_order(s: &mut Session, order: &[TrackId]) {
    let rank: HashMap<TrackId, usize> = order.iter().enumerate().map(|(i, id)| (*id, i)).collect();
    s.tracks.sort_by_key(|track| rank.get(&track.id).copied().unwrap_or(usize::MAX));
}

/// Pull each folder's members to directly after it, keeping their relative order. Returns whether
/// the order changed.
pub fn normalize_folder_order(s: &mut Session) -> bool {
    let order = folder_order(s);
    if s.tracks.iter().map(|track| track.id).eq(order.iter().copied()) {
        return false;
    }
    apply_order(s, &order);
    true
}

/// The `track.move` `to` for dropping `track` (with its block) just before session row `before`
/// (`Session::tracks.len()` for the end), or `None` when the drop leaves it where it is: on its own
/// block, or in the gap just above or just below it. The Edit window and the Tracks list share it.
pub fn drop_index(s: &Session, track: TrackId, before: usize) -> Option<usize> {
    let block = track_block(s, track)?;
    if (block.start..=block.end).contains(&before) {
        return None;
    }
    Some(if before > block.end { before - block.len() } else { before })
}
