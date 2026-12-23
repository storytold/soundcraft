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

/// Whether `track` sits inside `folder`, directly or through nested folders.
pub fn is_inside(s: &Session, track: TrackId, folder: TrackId) -> bool {
    let mut current = s.track(track).and_then(|track| track.folder);
    // Most chains are shallow: walk them directly.
    for _ in 0..SHORT_WALK {
        match current {
            Some(parent) if parent == folder => return true,
            Some(parent) => current = s.track(parent).and_then(|track| track.folder),
            None => return false,
        }
    }
    // A deep chain, or a cycle in a hostile session file: finish the walk on a parent map, so each
    // step is a lookup and not a search of the track list, and stop at the first repeat.
    let parents = parent_links(s);
    let mut seen = HashSet::new();
    while let Some(parent) = current {
        if parent == folder {
            return true;
        }
        if !seen.insert(parent) {
            return false;
        }
        current = parents.get(&parent).copied();
    }
    false
}

/// How far [`is_inside`] walks a folder chain on the track list before it switches to a parent map.
const SHORT_WALK: usize = 64;

/// The rows `track` heads in `Session::tracks`: itself and the run of its descendants directly
/// after it. For a track nothing links to (any track that is not a folder, unless a hand-edited
/// file links tracks to it, or an empty folder) that is its own row.
pub fn track_block(s: &Session, track: TrackId) -> Option<Range<usize>> {
    let start = s.track_index(track)?;
    let members = s.tracks.iter().skip(start + 1).take_while(|candidate| is_inside(s, candidate.id, track)).count();
    Some(start..start + 1 + members)
}

/// Each track's parent folder, built in one pass. A track at the top level has no entry, and a link
/// to itself or to a missing track counts as the top level.
pub(crate) fn parent_links(s: &Session) -> HashMap<TrackId, TrackId> {
    let ids: HashSet<TrackId> = s.tracks.iter().map(|track| track.id).collect();
    s.tracks
        .iter()
        .filter_map(|track| track.folder.filter(|parent| *parent != track.id && ids.contains(parent)).map(|parent| (track.id, parent)))
        .collect()
}

/// How many of `rows` (the rows after `head` in [`folder_order`]) are `head`'s descendants. In that
/// order they run straight after it and each one's parent comes before it, so a row belongs while
/// its parent does: one pass, with no walk up each row's folder chain.
pub(crate) fn block_len(parents: &HashMap<TrackId, TrackId>, head: TrackId, rows: &[TrackId]) -> usize {
    let mut block: HashSet<TrackId> = HashSet::from([head]);
    rows.iter().take_while(|id| parents.get(id).is_some_and(|parent| block.contains(parent)) && block.insert(**id)).count()
}

/// The track order with every folder's descendants pulled to directly after it, each group keeping
/// its relative order. Tracks caught in a cyclic folder chain, which no top-level track reaches,
/// go after all the top-level blocks, in their session order.
pub(crate) fn folder_order(s: &Session) -> Vec<TrackId> {
    let parents = parent_links(s);
    let mut children: HashMap<TrackId, Vec<TrackId>> = HashMap::new();
    let mut roots = Vec::new();
    for track in &s.tracks {
        match parents.get(&track.id) {
            Some(parent) => children.entry(*parent).or_default().push(track.id),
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

/// Whether the track order or any folder link differs between two documents: a cheap test, with no
/// allocation, for whether the folder order needs checking after a command.
pub(crate) fn tracks_changed(before: &Session, after: &Session) -> bool {
    before.tracks.len() != after.tracks.len() || before.tracks.iter().zip(&after.tracks).any(|(a, b)| a.id != b.id || a.folder != b.folder)
}

/// Whether every folder's descendants directly follow it.
pub(crate) fn in_folder_order(s: &Session) -> bool {
    s.tracks.iter().map(|track| track.id).eq(folder_order(s))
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

/// The tracks a move of `tracks` carries, in `order` (the session's [`folder_order`]): each one with
/// its block, the descendants that follow it there. A track inside another one's block moves as
/// part of it.
pub(crate) fn moved_with(s: &Session, order: &[TrackId], tracks: &[TrackId]) -> Vec<TrackId> {
    let picked: HashSet<TrackId> = tracks.iter().copied().collect();
    let parents = parent_links(s);
    let mut moved = Vec::new();
    let mut i = 0;
    while let Some(id) = order.get(i) {
        if picked.contains(id) {
            let end = i + 1 + block_len(&parents, *id, order.get(i + 1..).unwrap_or_default());
            moved.extend_from_slice(order.get(i..end).unwrap_or_default());
            i = end;
        } else {
            i += 1;
        }
    }
    moved
}

/// The tracks a drag of `dragged` moves: the selection, in its order, when `dragged` is in it, else
/// just `dragged`. A selected id the session no longer has (a stale selection in an opened file) is
/// left out, since `track.move` refuses a list that names a missing track.
pub fn dragged_tracks(s: &Session, dragged: TrackId) -> Vec<TrackId> {
    if s.edit.selected_tracks.contains(&dragged) {
        s.edit.selected_tracks.iter().copied().filter(|id| s.track(*id).is_some()).collect()
    } else {
        vec![dragged]
    }
}

/// The `track.move` `to` for dropping `tracks` (each with its block) just before session row
/// `before` (`Session::tracks.len()` for the end), or `None` when the drop is on a moved row and
/// wouldn't change the order: dropping a track in the gap just above itself leaves it, and its
/// folder, where they are. `to` names the place by the row the tracks land before (the first row
/// at or after `before` that doesn't move), so it holds even while the session order splits a
/// folder. The Edit window and the Tracks list share it.
pub fn drop_index(s: &Session, tracks: &[TrackId], before: usize) -> Option<usize> {
    let order = folder_order(s);
    let moved = moved_with(s, &order, tracks);
    let carried: HashSet<TrackId> = moved.iter().copied().collect();
    if carried.is_empty() {
        return None;
    }
    let rest: Vec<TrackId> = order.iter().filter(|id| !carried.contains(id)).copied().collect();
    let Some(next) = s.tracks.get(before) else { return Some(rest.len()) };
    if !carried.contains(&next.id) {
        return rest.iter().position(|id| *id == next.id);
    }
    // On a moved row: land before the first row after it that stays, if that changes the order.
    let from = order.iter().position(|id| *id == next.id)?;
    let to = order.iter().skip(from).find(|id| !carried.contains(id)).and_then(|id| rest.iter().position(|r| r == id)).unwrap_or(rest.len());
    let mut new_order = rest;
    new_order.splice(to..to, moved);
    (new_order != order).then_some(to)
}
