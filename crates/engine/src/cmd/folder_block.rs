//! A folder's clips as blocks: what a closed folder's lane draws where the clips of the tracks inside it overlap in
//! time, moved and trimmed together so they stay in sync.
use super::{CommandSpec, bad, flag_param, has_tracks, position_param, track_param};
use crate::edit as ops;
use crate::{Engine, Result, cmd};
use serde_json::{Value, json};
use soundcraft_model::{Clip, ClipId, EditMode, Session, TrackId};
use soundcraft_time::{Range, Samples};
use std::collections::HashSet;

/// Clips inside a folder that overlap in time, directly or through one another.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Block {
    pub range: Range,
    /// In order of their starts.
    pub clips: Vec<ClipId>,
}

const SHUFFLE: &str = "a folder's blocks can't be edited in Shuffle mode, which would shift each track by a different amount: use Slip or Grid";
const LOCKED: &str = "a clip in the block is locked: unlock it to edit the block";

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(
            "edit.move_block",
            "Move Folder Block",
            [],
            None,
            "{track: folder, at: position inside the block, by?: samples, to?: position for the block's start (Grid modes snap it), copy?: bool (copies them there and leaves them), clips?: [[id, track, start, end]] (the clips the block must still have, on those tracks and where they must still be, or it is refused)} — a folder's clips that overlap in time are one block, whichever of its tracks they are on; moves them all by the same amount, on their own tracks. Refused in Shuffle, and when one of them is locked",
            has_tracks,
            move_block
        ),
        cmd!(
            "edit.trim_block",
            "Trim Folder Block",
            [],
            None,
            "{track: folder, at: position inside the block, start?: position, end?: position, clips?: [[id, track, start, end]] (the clips the block must still have, on those tracks and where they must still be, or it is refused)} — moves an edge of the block (see edit.move_block) by trimming the clips that reach it, all to the same place and no further than each of them can go. Refused in Shuffle, and when one of those is Edit Locked (a Time Locked clip can be trimmed, as on its own track)",
            has_tracks,
            trim_block
        ),
    ]
}

/// The tracks inside `folder`, at any depth, that aren't folders themselves.
fn members(s: &Session, folder: TrackId) -> HashSet<TrackId> {
    let mut inside = HashSet::from([folder]);
    loop {
        let before = inside.len();
        let next: Vec<TrackId> = s.tracks.iter().filter(|t| t.folder.is_some_and(|f| inside.contains(&f))).map(|t| t.id).collect();
        inside.extend(next);
        if inside.len() == before {
            break;
        }
    }
    s.tracks.iter().filter(|t| !t.is_folder() && inside.contains(&t.id)).map(|t| t.id).collect()
}

/// The blocks of `folder`, from left to right. Clips that only touch are in blocks of their own.
pub fn blocks(s: &Session, folder: TrackId) -> Vec<Block> {
    let members = members(s, folder);
    let mut clips: Vec<&Clip> =
        s.tracks.iter().filter(|t| members.contains(&t.id)).flat_map(|t| t.clips()).filter(|c| !c.range().is_empty()).collect();
    clips.sort_by_key(|c| (c.start, c.id.0));
    let mut out: Vec<Block> = Vec::new();
    for c in clips {
        match out.last_mut() {
            Some(b) if c.start < b.range.end => {
                b.range.end = b.range.end.max(c.end());
                b.clips.push(c.id);
            }
            _ => out.push(Block { range: c.range(), clips: vec![c.id] }),
        }
    }
    out
}

pub fn block_at(s: &Session, folder: TrackId, at: Samples) -> Option<Block> {
    blocks(s, folder).into_iter().find(|b| b.range.contains(at))
}

/// The clips of `block` with their tracks, in the session's order.
pub fn clips_in<'a>(s: &'a Session, block: &Block) -> Vec<(TrackId, &'a Clip)> {
    let ids: HashSet<ClipId> = block.clips.iter().copied().collect();
    s.tracks.iter().flat_map(|t| t.clips().iter().map(move |c| (t.id, c))).filter(|(_, c)| ids.contains(&c.id)).collect()
}

/// Why `block` can't be moved now, if it can't.
pub fn move_refusal(s: &Session, block: &Block) -> Option<&'static str> {
    if s.edit.edit_mode == EditMode::Shuffle {
        return Some(SHUFFLE);
    }
    clips_in(s, block).iter().any(|(_, c)| ops::locked(c)).then_some(LOCKED)
}

/// How far a drag by `raw` takes `block` when it snaps to the grid: its start lands on a line, or in Relative Grid it
/// moves by whole steps. A copy leaves the clips, so it can land on their edges too.
pub fn grid_delta(s: &Session, block: &Block, raw: Samples, copy: bool) -> Samples {
    let relative = s.edit.edit_mode == EditMode::GridRelative;
    let Some((_, first)) = block.clips.first().and_then(|id| s.find_clip(*id)) else { return raw };
    // The block goes by its own start, not by the sync point of one clip in it.
    let mut edge = first.clone();
    (edge.start, edge.sync_point) = (block.range.start, 0);
    ops::grid_delta(s, &edge, raw, relative, if copy { &[] } else { &block.clips })
}

/// The clips a trim of `block`'s start (or end) to `to` changes, as it leaves them: those that reach the edge. They
/// all go to the same place, so an edge dragged past what one of them can play stops there for all.
pub fn trimmed(s: &Session, block: &Block, start: bool, to: Samples) -> std::result::Result<Vec<Clip>, &'static str> {
    if s.edit.edit_mode == EditMode::Shuffle {
        return Err(SHUFFLE);
    }
    let edge = |c: &Clip| if start { c.start } else { c.end() };
    let from = if start { block.range.start } else { block.range.end };
    let reach: Vec<ClipId> = clips_in(s, block).iter().filter(|(_, c)| edge(c) == from).map(|(_, c)| c.id).collect();
    let trim = |to: Samples| -> std::result::Result<Vec<Clip>, &'static str> {
        let (a, b) = if start { (Some(to), None) } else { (None, Some(to)) };
        reach.iter().map(|id| ops::trimmed_with(s, *id, a, b, false, &reach).map(|(c, _)| c).ok_or(LOCKED)).collect()
    };
    let nearest = trim(to)?.iter().map(edge).min_by_key(|at| at.abs_diff(from)).unwrap_or(from);
    trim(nearest)
}

fn block_param(e: &Engine, cmd: &str, p: &Value) -> Result<Block> {
    let folder = track_param(e, cmd, p, "track")?.ok_or_else(|| bad(cmd, "`track` required"))?;
    let at = position_param(e, cmd, p, "at")?.ok_or_else(|| bad(cmd, "`at` required"))?;
    if !e.session().track(folder).is_some_and(|t| t.is_folder()) {
        return Err(bad(cmd, "`track` must be a folder"));
    }
    block_at(e.session(), folder, at).ok_or_else(|| bad(cmd, "the folder has no clips there"))
}

/// Refuses when `clips` was passed and `block` holds other clips by now, or holds them on other tracks or somewhere else.
fn unchanged(s: &Session, cmd: &str, block: &Block, p: &Value) -> Result<()> {
    let Some(expected) = p.get("clips") else { return Ok(()) };
    let expected: HashSet<&Value> = expected.as_array().into_iter().flatten().collect();
    let now: Vec<Value> = clips_in(s, block).iter().map(|(t, c)| json!([c.id, t.0, c.start, c.end()])).collect();
    if expected == now.iter().collect() { Ok(()) } else { Err(bad(cmd, "the folder's clips have changed since: try again")) }
}

fn move_block(e: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "edit.move_block";
    let block = block_param(e, CMD, p)?;
    let (by, to) = (position_param(e, CMD, p, "by")?, position_param(e, CMD, p, "to")?);
    let copy = flag_param(p, CMD, "copy")?;
    let s = e.session();
    unchanged(s, CMD, &block, p)?;
    if let Some(why) = move_refusal(s, &block) {
        return Err(bad(CMD, why));
    }
    let by = match (by, to) {
        (Some(by), _) => by,
        (None, Some(to)) => {
            let raw = to.saturating_sub(block.range.start);
            if s.edit.edit_mode.is_grid() && raw != 0 { grid_delta(s, &block, raw, copy) } else { raw }
        }
        _ => return Err(bad(CMD, "pass `by` or `to`")),
    };
    let by = by.max(block.range.start.saturating_neg());
    if by == 0 {
        return Ok(json!({"moved": 0, "by": 0}));
    }
    super::edit::move_clips(e, &json!({"clips": block.clips, "by": by, "copy": copy}))
}

fn trim_block(e: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "edit.trim_block";
    let mut block = block_param(e, CMD, p)?;
    let (start, end) = (position_param(e, CMD, p, "start")?, position_param(e, CMD, p, "end")?);
    if start.is_none() && end.is_none() {
        return Err(bad(CMD, "pass `start` and/or `end`"));
    }
    unchanged(e.session(), CMD, &block, p)?;
    // Both edges are worked out before the session changes, so a refusal leaves it alone.
    let mut s = e.session().clone();
    let mut changed = HashSet::new();
    for (is_start, to) in [(true, start), (false, end)] {
        let Some(to) = to else { continue };
        for c in trimmed(&s, &block, is_start, to).map_err(|why| bad(CMD, why))? {
            let Some((track, _)) = s.find_clip(c.id).filter(|(_, old)| old.range() != c.range()) else { continue };
            ops::trim_kept_performance(&mut s, c.id, c.start);
            ops::trim_kept_swing(&mut s, c.id, c.start);
            let Some(playlist) = s.track_mut(track).and_then(|t| t.playlist_mut()) else { continue };
            // As worked out above: a second trim would stop at the first of two clips stacked on one track.
            if let Some(old) = playlist.clip_mut(c.id) {
                *old = c;
                changed.insert(old.id);
            }
            playlist.sort();
        }
        let ranges: Vec<Range> = clips_in(&s, &block).iter().map(|(_, c)| c.range()).collect();
        block.range.start = ranges.iter().map(|r| r.start).min().unwrap_or(block.range.start);
        block.range.end = ranges.iter().map(|r| r.end).max().unwrap_or(block.range.end);
    }
    if !changed.is_empty() {
        *e.session_mut() = s;
    }
    Ok(json!({"trimmed": changed.len(), "start": block.range.start, "end": block.range.end}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use soundcraft_model::{ChannelFormat, ClipContent, TrackKind};

    /// Folder "Drums" (closed) with Kick, Snare and a folder inside it holding Room; Bass is outside.
    /// Kick 10,000..20,000 and 60,000..70,000; Snare 10,000..24,000; Room 18,000..30,000; Bass 5,000..40,000.
    fn drums() -> (Engine, TrackId) {
        let mut e = crate::demo::demo_engine();
        let model = e.session().track_by_name("Kick").unwrap().clips()[0].clone();
        let mut s = Session::new("Blocks", e.session().sample_rate);
        s.sources = e.session().sources.clone();
        let add = |s: &mut Session, name: &str, folder: Option<TrackId>, clips: &[(Samples, Samples)]| {
            let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some(name));
            for &(start, end) in clips {
                let mut c = model.clone();
                (c.id, c.start, c.length) = (s.new_clip_id(), start, end - start);
                (c.fade_in, c.fade_out) = Default::default();
                if let ClipContent::Audio { offset, .. } = &mut c.content {
                    *offset = 4_000;
                }
                s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(c);
            }
            s.track_mut(t).unwrap().folder = folder;
        };
        let drums = s.add_track(TrackKind::Folder, ChannelFormat::Mono, Some("Drums"));
        let inner = s.add_track(TrackKind::Folder, ChannelFormat::Mono, Some("Rooms"));
        s.track_mut(inner).unwrap().folder = Some(drums);
        s.track_mut(drums).unwrap().folder_open = false;
        add(&mut s, "Kick", Some(drums), &[(10_000, 20_000), (60_000, 70_000)]);
        add(&mut s, "Snare", Some(drums), &[(10_000, 24_000)]);
        add(&mut s, "Room", Some(inner), &[(18_000, 30_000)]);
        add(&mut s, "Bass", None, &[(5_000, 40_000)]);
        s.edit.edit_mode = EditMode::Slip;
        e = Engine::new(s);
        (e, drums)
    }

    fn spans(e: &Engine) -> Vec<(String, Vec<(Samples, Samples)>)> {
        e.session()
            .tracks
            .iter()
            .filter(|t| !t.is_folder())
            .map(|t| (t.name.clone(), t.clips().iter().map(|c| (c.start, c.end())).collect()))
            .collect()
    }

    fn expect(kick: &[(Samples, Samples)], snare: (Samples, Samples), room: (Samples, Samples)) -> Vec<(String, Vec<(Samples, Samples)>)> {
        let mut v = vec![
            ("Kick".to_owned(), kick.to_vec()),
            ("Snare".to_owned(), vec![snare]),
            ("Room".to_owned(), vec![room]),
            ("Bass".to_owned(), vec![(5_000, 40_000)]),
        ];
        v.sort();
        v
    }

    fn sorted(e: &Engine) -> Vec<(String, Vec<(Samples, Samples)>)> {
        let mut v = spans(e);
        v.sort();
        v
    }

    #[test]
    fn clips_that_overlap_at_any_depth_are_one_block() {
        let (e, drums) = drums();
        let ranges: Vec<_> = blocks(e.session(), drums).iter().map(|b| (b.range.start, b.range.end, b.clips.len())).collect();
        assert_eq!(ranges, [(10_000, 30_000, 3), (60_000, 70_000, 1)]);
    }

    #[test]
    fn moving_a_block_moves_its_clips_alike_and_nothing_else_in_one_undo_step() {
        let (mut e, drums) = drums();
        let before = e.session().clone();
        let v = e.execute("edit.move_block", &json!({"track": drums, "at": 25_000, "by": 2_500})).unwrap();
        assert_eq!((&v["moved"], &v["by"]), (&json!(3), &json!(2_500)));
        assert_eq!(e.session().edit.selected_clips.len(), 3, "what moved is what the next edit acts on");
        assert_eq!(sorted(&e), expect(&[(12_500, 22_500), (60_000, 70_000)], (12_500, 26_500), (20_500, 32_500)));
        e.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(e.session().tracks, before.tracks);
        // Held at the session start together, not each on its own.
        e.execute("edit.move_block", &json!({"track": drums, "at": 25_000, "by": -50_000})).unwrap();
        assert_eq!(sorted(&e), expect(&[(0, 10_000), (60_000, 70_000)], (0, 14_000), (8_000, 20_000)));
    }

    #[test]
    fn a_block_copied_leaves_the_one_it_came_from() {
        let (mut e, drums) = drums();
        let before = blocks(e.session(), drums);
        let v = e.execute("edit.move_block", &json!({"track": drums, "at": 12_000, "by": 100_000, "copy": true})).unwrap();
        assert_eq!((&v["moved"], &v["copy"]), (&json!(3), &json!(true)));
        let after = blocks(e.session(), drums);
        assert_eq!(after[..2], before[..]);
        assert_eq!((after[2].range, after[2].clips.len()), (Range::new(110_000, 130_000), 3));
        e.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(blocks(e.session(), drums), before);
    }

    #[test]
    fn clips_stacked_on_one_track_are_trimmed_together() {
        let (mut e, drums) = drums();
        let snare = e.session().track_by_name("Snare").unwrap().id;
        let mut under = e.session().track(snare).unwrap().clips()[0].clone();
        (under.id, under.length) = (e.session_mut().new_clip_id(), 5_000);
        e.session_mut().track_mut(snare).unwrap().playlist_mut().unwrap().clips.push(under);
        let v = e.execute("edit.trim_block", &json!({"track": drums, "at": 25_000, "start": 8_000})).unwrap();
        assert_eq!((&v["trimmed"], &v["start"]), (&json!(3), &json!(8_000)));
        assert!(e.session().track(snare).unwrap().clips().iter().all(|c| c.start == 8_000));
    }

    #[test]
    fn clips_that_overlap_on_one_track_dont_stop_each_others_trim() {
        let (mut e, drums) = drums();
        let snare = e.session().track_by_name("Snare").unwrap().id;
        // Both end at 24,000, and the later one starts inside the first; Room, further on, goes.
        let mut over = e.session().track(snare).unwrap().clips()[0].clone();
        over.id = e.session_mut().new_clip_id();
        over.trim_start_to(16_000);
        e.session_mut().track_mut(snare).unwrap().playlist_mut().unwrap().clips.push(over);
        let room = e.session().track_by_name("Room").unwrap().id;
        e.session_mut().track_mut(room).unwrap().playlist_mut().unwrap().clips.clear();
        let places = |e: &Engine| {
            clips_in(e.session(), &blocks(e.session(), drums)[0]).iter().map(|(t, c)| json!([c.id, t.0, c.start, c.end()])).collect::<Vec<_>>()
        };
        let before = places(&e);
        let v = e.execute("edit.trim_block", &json!({"track": drums, "at": 12_000, "end": 26_000, "clips": before})).unwrap();
        assert_eq!((&v["trimmed"], &v["end"]), (&json!(2), &json!(26_000)));
        assert!(e.session().track(snare).unwrap().clips().iter().all(|c| c.end() == 26_000));
        // Asked for a block that isn't there any more, and for one with the same clips in other places.
        let (now, session) = (places(&e), e.session().clone());
        for (at, end, clips) in [(65_000, 66_000, &now), (12_000, 27_000, &before)] {
            assert!(e.execute("edit.trim_block", &json!({"track": drums, "at": at, "end": end, "clips": clips})).is_err());
        }
        assert!(*e.session() == session);
    }

    /// The same clips at the same times, but one of them on another track by now: the block is not what was asked for.
    #[test]
    fn a_clip_on_another_track_than_asked_for_refuses_the_block() {
        let (mut e, drums) = drums();
        let places = |e: &Engine| {
            clips_in(e.session(), &blocks(e.session(), drums)[0]).iter().map(|(t, c)| json!([c.id, t.0, c.start, c.end()])).collect::<Vec<_>>()
        };
        let before = places(&e);
        let (kick, snare) = (e.session().track_by_name("Kick").unwrap().id, e.session().track_by_name("Snare").unwrap().id);
        let first = e.session().track(kick).unwrap().clips()[0].clone();
        e.session_mut().track_mut(kick).unwrap().playlist_mut().unwrap().clips.retain(|c| c.id != first.id);
        e.session_mut().track_mut(snare).unwrap().playlist_mut().unwrap().clips.push(first);
        let session = e.session().clone();
        for (cmd, p) in [
            ("edit.move_block", json!({"track": drums, "at": 12_000, "by": 500, "clips": before})),
            ("edit.trim_block", json!({"track": drums, "at": 12_000, "start": 9_000, "clips": before})),
        ] {
            assert!(e.execute(cmd, &p).unwrap_err().to_string().contains("changed"), "{cmd}");
        }
        assert!(*e.session() == session);
        let now = places(&e);
        e.execute("edit.move_block", &json!({"track": drums, "at": 12_000, "by": 500, "clips": now})).unwrap();
    }

    #[test]
    fn in_grid_mode_the_blocks_start_lands_on_a_line() {
        let (mut e, drums) = drums();
        e.session_mut().edit.edit_mode = EditMode::Grid;
        e.session_mut().edit.grid = soundcraft_time::GridValue::Samples(1_000);
        e.execute("edit.move_block", &json!({"track": drums, "at": 10_000, "to": 12_300})).unwrap();
        assert_eq!(blocks(e.session(), drums)[0].range, Range::new(12_000, 32_000));
    }

    #[test]
    fn trimming_an_edge_trims_only_the_clips_that_reach_it_in_one_undo_step() {
        let (mut e, drums) = drums();
        let before = e.session().clone();
        e.execute("edit.trim_block", &json!({"track": drums, "at": 25_000, "start": 13_000})).unwrap();
        assert_eq!(sorted(&e), expect(&[(13_000, 20_000), (60_000, 70_000)], (13_000, 24_000), (18_000, 30_000)));
        e.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(e.session().tracks, before.tracks);
        e.execute("edit.trim_block", &json!({"track": drums, "at": 25_000, "end": 27_000})).unwrap();
        assert_eq!(sorted(&e), expect(&[(10_000, 20_000), (60_000, 70_000)], (10_000, 24_000), (18_000, 27_000)));
    }

    /// Snare has only 1,000 samples of audio before its start, Kick has 4,000: the edge stops at 9,000 for both.
    #[test]
    fn an_edge_stops_for_all_where_one_clip_runs_out_of_audio() {
        let (mut e, drums) = drums();
        let snare = e.session().track_by_name("Snare").unwrap().clips()[0].id;
        if let ClipContent::Audio { offset, .. } = &mut e.session_mut().find_clip_mut(snare).unwrap().content {
            *offset = 1_000;
        }
        e.execute("edit.trim_block", &json!({"track": drums, "at": 25_000, "start": 7_000})).unwrap();
        assert_eq!(sorted(&e), expect(&[(9_000, 20_000), (60_000, 70_000)], (9_000, 24_000), (18_000, 30_000)));
    }

    #[test]
    fn a_locked_clip_or_shuffle_refuses_the_whole_block() {
        let (mut e, drums) = drums();
        let room = e.session().track_by_name("Room").unwrap().clips()[0].id;
        e.session_mut().find_clip_mut(room).unwrap().edit_locked = true;
        let before = e.session().clone();
        for (cmd, p) in [
            ("edit.move_block", json!({"track": drums, "at": 12_000, "by": 500})),
            ("edit.trim_block", json!({"track": drums, "at": 12_000, "start": 12_000, "end": 29_000})),
        ] {
            assert!(e.execute(cmd, &p).unwrap_err().to_string().contains("locked"));
            assert_eq!(e.session().tracks, before.tracks, "{cmd} changed nothing");
        }
        e.session_mut().find_clip_mut(room).unwrap().edit_locked = false;
        // Time Lock only keeps a clip from moving: it is trimmed here as it is on its own track.
        e.session_mut().find_clip_mut(room).unwrap().time_locked = true;
        assert!(e.execute("edit.move_block", &json!({"track": drums, "at": 12_000, "by": 500})).unwrap_err().to_string().contains("locked"));
        let trimmed = e.execute("edit.trim_block", &json!({"track": drums, "at": 12_000, "end": 29_000})).unwrap();
        assert!(trimmed["trimmed"].as_u64() > Some(0), "{trimmed}");
        e.session_mut().find_clip_mut(room).unwrap().time_locked = false;
        e.session_mut().edit.edit_mode = EditMode::Shuffle;
        assert!(e.execute("edit.move_block", &json!({"track": drums, "at": 12_000, "by": 500})).unwrap_err().to_string().contains("Shuffle"));
    }
}
