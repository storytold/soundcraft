//! Options › Layered Editing: what a clip placed over others covers isn't lost. It waits in a playlist of its own, which
//! no playlist menu lists, and comes back where the clip on top moves away, is trimmed or is cleared.

use crate::edit::{TimeCtx, join, locked, split_clip, uncovered};
use soundcraft_model::{Clip, ClipId, EditMode, Playlist, Session, Track, TrackId};
use soundcraft_time::{Range, Samples};
use std::collections::HashMap;
use std::sync::Arc;

/// Ends the name of the playlist that holds what is covered on the one before it.
const SUFFIX: &str = " \u{2261} layers";
/// The edges of a waiting piece at which its clip was cut, and is joined again. Session content, by clip id.
const CUT_START: &str = "layer.cut_start.";
const CUT_END: &str = "layer.cut_end.";
/// The commands that take a clip off what it covers. After any other that empties a place, what was there stays gone.
const UNCOVER: [&str; 9] =
    ["edit.move", "edit.nudge", "edit.shift", "edit.clear", "edit.cut", "edit.trim", "edit.snap", "edit.space_clips", "clip.quantize"];

/// Whether `p` holds what is covered on another playlist: no list of playlists shows it.
pub fn is_layers(p: &Playlist) -> bool {
    p.name.ends_with(SUFFIX)
}

fn layers_of(t: &Track) -> Option<usize> {
    let name = format!("{}{SUFFIX}", t.playlist()?.name);
    t.playlists.iter().position(|p| p.name == name)
}

/// The spans a clip starts or ends inside when it is cut there, before `range` is cleared: whether each edge cuts one.
pub(crate) fn cuts(s: &Session, track: TrackId, range: Range) -> (bool, bool) {
    let inside = |at: Samples| s.track(track).is_some_and(|t| t.clips().iter().any(|c| !locked(c) && c.start < at && c.end() > at));
    (inside(range.start), inside(range.end))
}

/// Keeps `removed`, which a clip placed over `range` replaced ([`crate::edit::clear_range`], so counted from its start).
pub(crate) fn keep(s: &mut Session, track: TrackId, range: Range, removed: Vec<Clip>, (at_start, at_end): (bool, bool)) {
    if !s.edit.layered_editing || removed.is_empty() {
        return;
    }
    let Some(t) = s.track(track).filter(|t| t.playlist().is_some_and(|p| !is_layers(p))) else { return };
    let at = layers_of(t);
    let name = t.playlist().map(|p| format!("{}{SUFFIX}", p.name)).unwrap_or_default();
    for c in &removed {
        if at_start && c.start == 0 {
            s.edit.flags.insert(format!("{CUT_START}{}", c.id.0));
        }
        if at_end && c.end() == range.len() {
            s.edit.flags.insert(format!("{CUT_END}{}", c.id.0));
        }
    }
    let Some(t) = s.track_mut(track) else { return };
    let at = at.unwrap_or_else(|| {
        t.playlists.push(Playlist::new(name));
        t.playlists.len() - 1
    });
    if let Some(p) = t.playlists.get_mut(at) {
        p.clips.extend(removed.into_iter().map(|mut c| {
            c.start = c.start.saturating_add(range.start);
            c
        }));
    }
}

/// After the command `id` edited `before`: brings back what it uncovered, and forgets what nothing covers any more.
pub(crate) fn along(id: &str, before: &Session, now: &mut Arc<Session>) {
    let held = |s: &Session| s.tracks.iter().any(|t| t.playlists.iter().any(is_layers));
    if !held(before) && !held(now) {
        return;
    }
    let back = now.edit.layered_editing && now.edit.edit_mode != EditMode::Shuffle && UNCOVER.iter().any(|c| id.starts_with(c));
    let s = Arc::make_mut(now);
    for track in s.tracks.iter().map(|t| t.id).collect::<Vec<_>>() {
        let Some(was) = before.track(track) else { continue };
        rename(was, s, track);
        orphans(s, track);
        let Some(at) = s.track(track).filter(|t| t.active_playlist == was.active_playlist).and_then(layers_of) else { continue };
        if !back {
            shift(was, s, track, at);
        }
        let empty = if back { emptied(was, s, track) } else { Vec::new() };
        for hole in empty {
            uncover(s, track, at, hole);
        }
        forget(s, track, at);
    }
    let waiting: std::collections::HashSet<u64> =
        s.tracks.iter().flat_map(|t| &t.playlists).filter(|p| is_layers(p)).flat_map(|p| &p.clips).map(|c| c.id.0).collect();
    let stale = |f: &String| {
        let id = f.strip_prefix(CUT_START).or_else(|| f.strip_prefix(CUT_END));
        id.is_some_and(|id| id.parse().is_ok_and(|id: u64| !waiting.contains(&id)))
    };
    if s.edit.flags.iter().any(stale) {
        s.edit.flags.retain(|f| !stale(f));
    }
}

/// A playlist that got another name takes what it covers along.
fn rename(was: &Track, s: &mut Session, track: TrackId) {
    let Some(t) = s.track_mut(track).filter(|t| t.playlists.len() == was.playlists.len()) else { return };
    let changed = |(old, new): (&Playlist, &Playlist)| (old.name != new.name && !is_layers(old)).then(|| (old.name.clone(), new.name.clone()));
    let names: Vec<(String, String)> = was.playlists.iter().zip(&t.playlists).filter_map(changed).collect();
    for (old, new) in names {
        if let Some(p) = t.playlists.iter_mut().find(|p| p.name == format!("{old}{SUFFIX}")) {
            p.name = format!("{new}{SUFFIX}");
        }
    }
}

/// What was covered on a playlist that was deleted goes too.
fn orphans(s: &mut Session, track: TrackId) {
    let Some(t) = s.track_mut(track) else { return };
    let names: Vec<String> = t.playlists.iter().filter(|p| !is_layers(p)).map(|p| format!("{}{SUFFIX}", p.name)).collect();
    while let Some(i) = t.playlists.iter().position(|p| is_layers(p) && !names.contains(&p.name)) {
        t.playlists.remove(i);
        if t.active_playlist > i {
            t.active_playlist -= 1;
        }
    }
}

/// Where clips were and none is now.
fn emptied(was: &Track, s: &Session, track: TrackId) -> Vec<Range> {
    let now: Vec<Range> = s.track(track).map_or(&[][..], |t| t.clips()).iter().map(Clip::range).collect();
    let mut taken = now.clone();
    let mut out = Vec::new();
    for c in was.clips() {
        let free = uncovered(c.range(), taken.clone());
        taken.extend(free.iter().copied());
        out.extend(free);
    }
    out
}

/// What waits under clips that all moved by the same time (Shuffle closing up, time inserted) moves with them.
fn shift(was: &Track, s: &mut Session, track: TrackId, at: usize) {
    let Some(t) = s.track_mut(track) else { return };
    let now: HashMap<ClipId, Samples> = t.clips().iter().map(|c| (c.id, c.start)).collect();
    let Some(p) = t.playlists.get_mut(at) else { return };
    for c in &mut p.clips {
        let mut by = was.clips().iter().filter(|top| top.range().overlaps(&c.range())).map(|top| now.get(&top.id).map(|at| at - top.start));
        if let Some(Some(first)) = by.next()
            && by.all(|b| b == Some(first))
        {
            c.start = c.start.saturating_add(first);
        }
    }
}

/// Puts what waits under `hole` back in it, the last covered first, joined to the clips it was cut from.
fn uncover(s: &mut Session, track: TrackId, at: usize, hole: Range) {
    let mut holes = vec![hole];
    let mut seams = Vec::new();
    while let Some(hole) = holes.pop() {
        let layers = s.track(track).and_then(|t| t.playlists.get(at)).map_or(&[][..], |p| &p.clips);
        let Some((i, on)) = layers.iter().enumerate().rev().find_map(|(i, c)| Some((i, c.range().intersect(&hole).filter(|r| !r.is_empty())?)))
        else {
            continue;
        };
        let Some(piece) = take_part(s, track, at, i, on) else { continue };
        holes.extend(uncovered(hole, vec![on]));
        if s.edit.flag(&format!("{CUT_START}{}", piece.id.0)) {
            seams.push(on.start);
        }
        if s.edit.flag(&format!("{CUT_END}{}", piece.id.0)) {
            seams.push(on.end);
        }
        if let Some(p) = s.track_mut(track).and_then(|t| t.playlist_mut()) {
            p.clips.push(piece);
            p.sort();
        }
    }
    seams.sort_unstable();
    for seam in seams {
        join(s, track, seam);
    }
}

/// Takes the part `on` of waiting clip `i` out of the layers; what is left of it on either side stays.
fn take_part(s: &mut Session, track: TrackId, at: usize, i: usize, on: Range) -> Option<Clip> {
    let mut part = s.track_mut(track)?.playlists.get_mut(at).filter(|p| i < p.clips.len())?.clips.remove(i);
    let end_was_cut = s.edit.flag(&format!("{CUT_END}{}", part.id.0));
    let mut left = Vec::new();
    // Each piece after a cut has a new id, and the last one keeps what the clip had at its end.
    for (cut, keep_right) in [(on.start, true), (on.end, false)] {
        let new = s.new_clip_id();
        let Some((before, after)) = split_clip(&part, cut, new, TimeCtx::of(s)) else { continue };
        s.edit.flags.insert(format!("{CUT_END}{}", before.id.0));
        s.edit.flags.insert(format!("{CUT_START}{}", after.id.0));
        if end_was_cut {
            s.edit.flags.insert(format!("{CUT_END}{}", after.id.0));
        }
        let (kept, rest) = if keep_right { (after, before) } else { (before, after) };
        part = kept;
        left.push(rest);
    }
    let p = s.track_mut(track)?.playlists.get_mut(at)?;
    for (n, rest) in left.into_iter().enumerate() {
        p.clips.insert(i + n, rest);
    }
    Some(part)
}

/// Lets go of what no clip covers now, and of the playlist once it is empty.
fn forget(s: &mut Session, track: TrackId, at: usize) {
    let Some(t) = s.track(track) else { return };
    let tops: Vec<Range> = t.clips().iter().map(Clip::range).collect();
    let mut i = 0;
    while let Some(range) = s.track(track).and_then(|t| t.playlists.get(at)).and_then(|p| p.clips.get(i)).map(Clip::range) {
        match uncovered(range, tops.clone()).first() {
            Some(bare) => {
                take_part(s, track, at, i, *bare);
            }
            None => i += 1,
        }
    }
    let Some(t) = s.track_mut(track) else { return };
    if t.playlists.get(at).is_some_and(|p| p.clips.is_empty()) && t.active_playlist != at {
        t.playlists.remove(at);
        if t.active_playlist > at {
            t.active_playlist -= 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Engine;
    use serde_json::json;
    use soundcraft_model::{ChannelFormat, ClipContent, TrackKind};

    const LEN: Samples = 30_000;

    fn run(e: &mut Engine, id: &str, p: serde_json::Value) {
        e.execute(id, &p).unwrap_or_else(|why| panic!("{id}: {why}"));
    }

    /// A long clip and a short one after it.
    fn two(kind: TrackKind) -> (Engine, TrackId, ClipId, ClipId) {
        let mut e = Engine::default();
        let s = e.session_mut();
        let audio = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.1; LEN as usize * 2]] };
        let source = crate::io::add_source(s, "Long", audio, None, soundcraft_model::FileFormat::Wav);
        let t = s.add_track(kind, ChannelFormat::Mono, None);
        let (long, short) = (s.new_clip_id(), s.new_clip_id());
        let make = |id, name: &str, start, len, pitch| {
            if kind == TrackKind::Audio {
                return Clip::audio(id, name, source, 0, start, len);
            }
            let mut notes = soundcraft_midi::Sequence::default();
            notes.notes.extend((0..4).map(|n| soundcraft_midi::Note {
                pitch,
                velocity: 90,
                start: n * 250,
                length: 400,
                channel: 0,
                release_velocity: 64,
            }));
            Clip::midi(id, name, start, len, notes)
        };
        let clips = [make(long, "Long", 0, LEN, 60), make(short, "Short", 50_000, 6_000, 70)];
        s.track_mut(t).unwrap().playlists[0].clips.extend(clips);
        s.edit.layered_editing = true;
        (e, t, long, short)
    }

    fn shown(e: &Engine, t: TrackId) -> Vec<(String, Samples, Samples)> {
        e.session().track(t).unwrap().clips().iter().map(|c| (c.name.clone(), c.start, c.end())).collect()
    }

    fn move_by(e: &mut Engine, clip: ClipId, by: Samples) {
        run(e, "edit.move_clips", json!({"clips": [clip.0], "by": by}));
    }

    #[test]
    fn what_a_clip_covered_is_whole_again_once_it_moves_on() {
        for kind in [TrackKind::Audio, TrackKind::Midi] {
            let (mut e, t, long, short) = two(kind);
            let was = e.session().track(t).unwrap().clips().to_vec();
            move_by(&mut e, short, -40_000);
            assert_eq!(shown(&e, t).len(), 3, "{kind:?}: the long clip on either side of the short one");
            // Further along over the same clip, past its end, then away.
            move_by(&mut e, short, 3_000);
            move_by(&mut e, short, 15_000);
            assert_eq!(shown(&e, t), [("Long".into(), 0, 28_000), ("Short".into(), 28_000, 34_000)], "{kind:?}");
            move_by(&mut e, short, 22_000);
            let now = e.session().track(t).unwrap();
            let ids: Vec<_> = now.clips().iter().map(|c| (c.id, c.range())).collect();
            assert_eq!(ids, [(long, Range::new(0, LEN)), (short, Range::new(50_000, 56_000))], "{kind:?}");
            let sorted = |c: &Clip| match &c.content {
                ClipContent::Midi { sequence } => {
                    let mut notes: Vec<_> = sequence.notes.iter().map(|n| (n.start, n.pitch, n.length)).collect();
                    notes.sort_unstable();
                    format!("{notes:?}")
                }
                other => format!("{other:?}"),
            };
            assert_eq!(now.clips().iter().map(sorted).collect::<Vec<_>>(), was.iter().map(sorted).collect::<Vec<_>>(), "{kind:?}");
            assert!(now.playlists.len() == 1 && !e.session().edit.flags.iter().any(|f| f.starts_with("layer.")), "nothing waits any more");
        }
    }

    #[test]
    fn clearing_or_trimming_the_clip_on_top_shows_what_is_under_it() {
        let (mut e, t, _, short) = two(TrackKind::Audio);
        move_by(&mut e, short, -40_000);
        run(&mut e, "edit.trim_clip", json!({"clip": short.0, "end": 13_000}));
        assert_eq!(shown(&e, t), [("Long".into(), 0, 10_000), ("Short".into(), 10_000, 13_000), ("Long".into(), 13_000, LEN)]);
        run(&mut e, "edit.clear", json!({"clips": [short.0]}));
        assert_eq!(shown(&e, t), [("Long".into(), 0, LEN)]);
        for _ in 0..3 {
            run(&mut e, "edit.undo", json!({}));
        }
        assert_eq!(shown(&e, t), [("Long".into(), 0, LEN), ("Short".into(), 50_000, 56_000)]);
    }

    #[test]
    fn a_clip_covered_whole_comes_back_as_it_was_and_neighbours_are_not_joined() {
        let (mut e, t, long, short) = two(TrackKind::Audio);
        run(&mut e, "edit.separate", json!({"at": 12_000, "tracks": [t.0]}));
        let cut = shown(&e, t);
        assert_eq!(cut.len(), 3, "{cut:?}");
        // The long clip's own first half goes over the second one's place, exactly.
        run(&mut e, "edit.trim_clip", json!({"clip": short.0, "end": 52_000}));
        move_by(&mut e, short, -50_000 + 12_000);
        move_by(&mut e, short, 38_000);
        assert_eq!(shown(&e, t).len(), 3, "the user's own cut stays: {:?}", shown(&e, t));
        let _ = long;
    }

    #[test]
    fn without_the_option_what_is_covered_is_cut_off() {
        let (mut e, t, _, short) = two(TrackKind::Audio);
        run(&mut e, "options.layered_editing", json!({"value": false}));
        move_by(&mut e, short, -40_000);
        move_by(&mut e, short, 40_000);
        assert_eq!(shown(&e, t), [("Long".into(), 0, 10_000), ("Long".into(), 16_000, LEN), ("Short".into(), 50_000, 56_000)]);
    }

    #[test]
    fn what_waits_survives_saving_and_a_playlist_s_new_name() {
        let (mut e, t, _, short) = two(TrackKind::Audio);
        move_by(&mut e, short, -40_000);
        let text = serde_json::to_string(e.session()).unwrap();
        let read: Session = serde_json::from_str(&text).unwrap();
        assert_eq!(read.track(t).unwrap().playlists.len(), 2);
        run(&mut e, "track.rename", json!({"track": t.0, "name": "Vox"}));
        move_by(&mut e, short, 40_000);
        assert_eq!(shown(&e, t).len(), 2, "{:?}", shown(&e, t));
    }
}
