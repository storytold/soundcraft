//! Editing the clip gain line in the Clip Gain track view: adding, moving and deleting its breakpoints,
//! and dragging the line to raise or lower the clip's gain. Every change goes through `clip.gain_point`,
//! `clip.gain_point_remove` or `clip.gain`.
use super::clips::clip_rect;
use super::input::{clip_at, snap};
use super::layout::{lane_rect, rect, sample_at, x_of};
use super::{Clip, ClipId, Gesture, Pos2, Rect, Samples, Session, SoundApp, Tool, Track, json, pos2};

/// The line spans this many dB above and below 0 dB; the engine takes more (−144…+36 dB).
const SHOWN_DB: f32 = 36.0;
/// How far from a breakpoint a press still grabs it.
const POINT_GRAB: f32 = 6.0;
/// How far from the line a press still grabs it.
const LINE_GRAB: f32 = 4.0;
/// A clip body shorter than this draws no line, so has none to edit.
const MIN_BODY: f32 = 12.0;

/// Where the gain line draws `db` in a clip body.
pub(crate) fn gain_y(body: Rect, db: f32) -> f32 {
    body.max.y - 3.0 - ((db.clamp(-SHOWN_DB, SHOWN_DB) + SHOWN_DB) / (2.0 * SHOWN_DB)) * (body.height() - 6.0)
}

/// The level at height `y` in a clip body: the inverse of [`gain_y`].
pub(crate) fn db_at_y(body: Rect, y: f32) -> f32 {
    let k = ((body.max.y - 3.0 - y) / (body.height() - 6.0).max(1.0)).clamp(0.0, 1.0);
    k * 2.0 * SHOWN_DB - SHOWN_DB
}

/// The gain line's level `rel` samples into the clip: the clip gain plus its envelope.
fn line_db(clip: &Clip, rel: Samples) -> f32 {
    clip.gain_db + clip.env_db_at(rel)
}

/// dB per point of vertical pointer travel in a clip body.
fn db_per_point(body: Rect) -> f32 {
    2.0 * SHOWN_DB / (body.height() - 6.0).max(1.0)
}

/// The gain line as drawn over `body`: from the clip's left edge through each breakpoint in sight to its right edge.
/// Those a trim has left past the edges only shape the levels there.
/// Levels past the shown range sit at its edge, so a segment that crosses it bends there on screen.
pub(super) fn line_points(s: &Session, tl: Rect, clip: &Clip, body: Rect) -> Vec<Pos2> {
    let y = |db: f32| gain_y(body, clip.gain_db + db);
    let mut pts = vec![pos2(body.min.x, y(clip.env_db_at(0)))];
    pts.extend(
        clip.gain_env
            .iter()
            .filter(|(at, _)| (0..=clip.length).contains(at))
            .map(|&(at, db)| pos2(x_of(s, tl, clip.start.saturating_add(at)), y(db))),
    );
    pts.push(pos2(body.max.x, y(clip.env_db_at(clip.length))));
    pts
}

/// The height of the drawn line `pts` at `x`.
fn drawn_y(pts: &[Pos2], x: f32) -> Option<f32> {
    let i = pts.iter().position(|q| q.x >= x).unwrap_or(pts.len());
    match (i.checked_sub(1).and_then(|j| pts.get(j)), pts.get(i)) {
        (Some(a), Some(b)) if b.x > a.x => Some(a.y + (b.y - a.y) * (x - a.x) / (b.x - a.x)),
        (_, Some(b)) => Some(b.y),
        (Some(a), None) => Some(a.y),
        (None, None) => None,
    }
}

/// Whether `track`'s lane edits the gain line: the Clip Gain view, with View › Clip › Clip Gain Line on.
pub(super) fn editable(s: &Session, track: &Track) -> bool {
    track.view == "clip_gain" && s.edit.flag("view.clip.gain_line")
}

/// The lane a gain-line press lands in.
pub(super) struct GainLane<'a> {
    pub(super) s: &'a Session,
    pub(super) track: &'a Track,
    pub(super) tl: Rect,
    pub(super) lane: Rect,
}

impl GainLane<'_> {
    /// The body of `clip` when it is tall enough to carry the line.
    fn body(&self, clip: &Clip) -> Option<Rect> {
        let b = clip_rect(self.s, self.tl, self.lane, clip);
        (clip.is_audio() && b.height() > MIN_BODY).then_some(b)
    }

    /// The audio clip under `p`, with its body.
    fn clip_under(&self, p: Pos2) -> Option<(&Clip, Rect)> {
        let c = clip_at(self.track, sample_at(self.s, self.tl, p.x).max(0))?;
        self.body(c).map(|b| (c, b))
    }
}

/// What a press on the gain line grabs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum GainHit {
    /// The breakpoint `at` samples from the start of `clip`.
    Point { clip: ClipId, at: Samples },
    /// The line of `clip` away from its breakpoints.
    Line { clip: ClipId },
}

/// The breakpoint nearest `p` within grabbing distance, else the line under `p`.
pub(super) fn hit(gl: &GainLane<'_>, p: Pos2) -> Option<GainHit> {
    if !editable(gl.s, gl.track) {
        return None;
    }
    let clips = gl.track.clips();
    let mut best: Option<(f32, GainHit)> = None;
    for (i, c) in clips.iter().enumerate() {
        let Some(b) = gl.body(c).filter(|b| b.expand(POINT_GRAB).contains(p)) else { continue };
        // As in `clip_at`, a later clip in the playlist is drawn over an earlier one and hides its points.
        let later = clips.get(i + 1..).unwrap_or_default();
        // Breakpoints a trim has left past the clip's edges are not drawn, so they cannot be grabbed.
        for &(at, db) in c.gain_env.iter().filter(|(at, _)| (0..=c.length).contains(at)) {
            let pos = c.start.saturating_add(at);
            let d = pos2(x_of(gl.s, gl.tl, pos), gain_y(b, c.gain_db + db)).distance(p);
            // Distance first, so only a point that would win scans the later clips.
            if d > POINT_GRAB || best.is_some_and(|(bd, _)| d >= bd) {
                continue;
            }
            // The same range test as `clip_at`: a point at a later clip's start is under that clip.
            if later.iter().any(|o| o.range().contains(pos)) {
                continue;
            }
            best = Some((d, GainHit::Point { clip: c.id, at }));
        }
    }
    if let Some((_, h)) = best {
        return Some(h);
    }
    let (c, b) = gl.clip_under(p)?;
    let y = drawn_y(&line_points(gl.s, gl.tl, c, b), p.x)?;
    ((y - p.y).abs() <= LINE_GRAB).then_some(GainHit::Line { clip: c.id })
}

/// Whether a Ctrl/Cmd-click at `p` would add a breakpoint: over an audio clip, not on a breakpoint.
pub(super) fn adds_on_click(gl: &GainLane<'_>, p: Pos2, hit: Option<GainHit>) -> bool {
    editable(gl.s, gl.track) && !matches!(hit, Some(GainHit::Point { .. })) && gl.clip_under(p).is_some()
}

/// A click that edits the line: Alt-click deletes a breakpoint, and Ctrl/Cmd-click or a Pencil click adds
/// one at that time and height. Returns whether the click was used.
pub(super) fn click(app: &mut SoundApp, gl: &GainLane<'_>, hit: Option<GainHit>, p: Pos2, mods: egui::Modifiers) -> bool {
    if !editable(gl.s, gl.track) {
        return false;
    }
    match hit {
        Some(GainHit::Point { clip, at }) if mods.alt => {
            let Some((_, c)) = gl.s.find_clip(clip) else { return false };
            let _ = app.run("clip.gain_point_remove", json!({"clip": clip.0, "at": c.start.saturating_add(at)}));
            true
        }
        Some(GainHit::Point { .. }) => false,
        _ if mods.command || gl.s.edit.tool == Tool::Pencil => {
            let Some((c, b)) = gl.clip_under(p) else { return false };
            let at = sample_at(gl.s, gl.tl, p.x).clamp(c.start, c.end());
            let _ = app.run("clip.gain_point", json!({"clip": c.id.0, "at": at, "db": db_at_y(b, p.y)}));
            true
        }
        _ => false,
    }
}

/// Start dragging what `hit` grabbed at `origin`.
pub(super) fn start_drag(app: &mut SoundApp, gl: &GainLane<'_>, hit: GainHit, origin: Pos2) {
    let track = gl.track.id;
    app.gesture = match hit {
        GainHit::Point { clip, at } => gl.s.find_clip(clip).map(|(_, c)| Gesture::GainPoint {
            clip,
            track,
            at,
            start_db: line_db(c, at),
            anchor_x: origin.x,
            anchor_y: origin.y,
            slid: false,
        }),
        GainHit::Line { clip } => {
            // `clip.gain` refuses to run with nothing selected.
            if gl.s.edit.selected_tracks.is_empty() && gl.s.edit.selected_clips.is_empty() {
                let _ = app.engine.execute("edit.select", &json!({"clips": [clip.0]}));
            }
            gl.s.find_clip(clip).map(|(_, c)| Gesture::GainLine { clip, track, start_db: c.gain_db, anchor_y: origin.y })
        }
    };
}

/// How far the pointer moves sideways before a dragged breakpoint follows it in time.
pub(super) const SLIDE: f32 = 3.0;

/// Follow the pointer at `p` (session position `at`) with a gain-line drag. Returns whether the gesture is one.
pub(super) fn drive(app: &mut SoundApp, s: &Session, tl: Rect, p: Pos2, at: Samples) -> bool {
    let (clip, track) = match app.gesture {
        Some(Gesture::GainPoint { clip, track, .. } | Gesture::GainLine { clip, track, .. }) => (clip, track),
        _ => return false,
    };
    let body = (|| {
        let t = s.track(track)?;
        let row = app.edit_layout.rows.iter().find(|(i, _)| *i == track.0)?.1;
        let c = s.find_clip(clip)?.1;
        Some((c, clip_rect(s, tl, lane_rect(s, t, rect(row), tl), c)))
    })();
    let Some((c, body)) = body else { return true };
    match &mut app.gesture {
        Some(Gesture::GainPoint { at: from, start_db, anchor_x, anchor_y, slid, .. }) => {
            let env = &c.gain_env;
            let Some(i) = env.iter().position(|pt| pt.0 == *from) else { return true };
            let lo = i.checked_sub(1).and_then(|j| env.get(j)).map_or(0, |pt| pt.0.saturating_add(1).max(0));
            let hi = env.get(i + 1).map_or(c.length, |pt| pt.0.saturating_sub(1));
            // A straight-up or -down drag only changes the level: the point keeps its time, unsnapped,
            // until the pointer moves sideways, and then follows it.
            *slid |= (p.x - *anchor_x).abs() >= SLIDE;
            let to = if *slid { snap(s, at).saturating_sub(c.start).clamp(lo, hi.max(lo)) } else { *from };
            // Only vertical travel changes the level: a point below the shown range keeps its level
            // when it is dragged sideways, rather than jumping to the height it is drawn at.
            let db = (*start_db + (*anchor_y - p.y) * db_per_point(body)).clamp(-144.0, 36.0);
            if to != *from || (line_db(c, *from) - db).abs() > 1e-3 {
                let params = json!({"clip": clip.0, "from": c.start.saturating_add(*from), "at": c.start.saturating_add(to), "db": db});
                if app.engine.execute_merged("clip.gain_point", &params, &format!("gain_point:{}", clip.0)).is_ok() {
                    *from = to;
                }
            }
        }
        Some(Gesture::GainLine { start_db, anchor_y, .. }) => {
            let db = *start_db + (*anchor_y - p.y) * db_per_point(body);
            if (c.gain_db - db.clamp(-144.0, 36.0)).abs() > 1e-3 {
                let _ = app.engine.execute_merged("clip.gain", &json!({"clips": [clip.0], "db": db}), &format!("gain_line:{}", clip.0));
            }
        }
        _ => {}
    }
    true
}

#[cfg(test)]
mod tests {
    use super::{GainHit, GainLane, drawn_y, gain_y, hit, line_points};
    use egui::{Rect, pos2};
    use soundcraft_model::{Clip, ClipId, Session, TrackId};

    /// The demo's Kick track in the Clip Gain view, its clips replaced by `clips` (built from its first clip),
    /// at 10 samples per point from the session start.
    fn lane(clips: impl FnOnce(&Clip) -> Vec<Clip>) -> (Session, TrackId) {
        let mut s = soundcraft_engine::demo::demo_engine().session().clone();
        let id = s.track_by_name("Kick").unwrap().id;
        let base = s.track(id).unwrap().clips()[0].clone();
        let t = s.track_mut(id).unwrap();
        t.view = "clip_gain".into();
        t.playlist_mut().unwrap().clips = clips(&base);
        s.edit.set_flag("view.clip.gain_line", true);
        s.edit.zoom.scroll = 0;
        s.edit.zoom.samples_per_px = 10.0;
        (s, id)
    }

    fn clip(base: &Clip, id: u64, start: i64, length: i64) -> Clip {
        let mut c = base.clone();
        (c.id, c.start, c.length, c.gain_db, c.gain_env) = (ClipId(id), start, length, 0.0, Vec::new());
        c.fade_in.len = 0;
        c.fade_out.len = 0;
        c
    }

    const TL: Rect = Rect { min: pos2(0.0, 0.0), max: pos2(2000.0, 400.0) };
    const LANE: Rect = Rect { min: pos2(0.0, 100.0), max: pos2(2000.0, 200.0) };

    fn press(s: &Session, track: TrackId, p: egui::Pos2) -> Option<GainHit> {
        hit(&GainLane { s, track: s.track(track).unwrap(), tl: TL, lane: LANE }, p)
    }

    #[test]
    fn a_point_hidden_under_a_later_clip_loses_to_that_clips_line() {
        // A runs 0..10 000 with a point at 5 000; B, later in the playlist, covers 2 000..8 000 and hides it.
        let (s, t) = lane(|base| {
            let mut a = clip(base, 901, 0, 10_000);
            a.gain_env = vec![(5_000, 0.0)];
            vec![a, clip(base, 902, 2_000, 6_000)]
        });
        let p = pos2(500.0, LANE.center().y);
        assert_eq!(press(&s, t, p), Some(GainHit::Line { clip: ClipId(902) }), "the press edits the clip that is drawn there");
    }

    #[test]
    fn a_point_at_a_later_clips_start_is_under_that_clip() {
        // A runs 0..10 000 with a point at 4 000; B, later in the playlist, starts exactly there. A press just
        // inside B is B's, as `clip_at` says, not A's point.
        let (s, t) = lane(|base| {
            let mut a = clip(base, 901, 0, 10_000);
            a.gain_env = vec![(4_000, 0.0)];
            vec![a, clip(base, 902, 4_000, 4_000)]
        });
        let p = pos2(400.5, gain_y(super::clip_rect(&s, TL, LANE, &s.track(t).unwrap().clips()[1]), 0.0));
        assert_eq!(press(&s, t, p), Some(GainHit::Line { clip: ClipId(902) }), "the boundary point belongs to the clip drawn over it");
    }

    #[test]
    fn a_point_a_trim_left_past_the_clips_end_cannot_be_grabbed() {
        // A runs 0..10 000; its point at 10 040 lies 4 points past the end, where nothing is drawn.
        let (s, t) = lane(|base| {
            let mut a = clip(base, 901, 0, 10_000);
            a.gain_env = vec![(10_040, 0.0)];
            vec![a]
        });
        let body = super::clip_rect(&s, TL, LANE, &s.track(t).unwrap().clips()[0]);
        let p = pos2(1004.0, gain_y(body, 0.0));
        assert!(!matches!(press(&s, t, p), Some(GainHit::Point { .. })), "the hidden point is not grabbed");
    }

    #[test]
    fn the_line_is_grabbed_where_it_is_drawn_past_the_shown_range() {
        // From far below the shown range at the start up to 0 dB at the end: on screen the line bends at the
        // range's floor, so its middle is drawn well above where the true level would sit.
        let (s, t) = lane(|base| {
            let mut a = clip(base, 901, 0, 10_000);
            a.gain_env = vec![(0, -100.0), (10_000, 0.0)];
            vec![a]
        });
        let c = s.track(t).unwrap().clips()[0].clone();
        let body = super::clip_rect(&s, TL, LANE, &c);
        let pts = line_points(&s, TL, &c, body);
        let mid = pos2(500.0, (pts[1].y + pts[2].y) / 2.0);
        assert!(mid.y < gain_y(body, -50.0), "the drawn middle is above the true level's height");
        assert_eq!(press(&s, t, mid), Some(GainHit::Line { clip: ClipId(901) }));
    }

    #[test]
    fn the_line_starts_at_the_level_the_clip_starts_with() {
        // The point a start trim left before the clip shapes the line, but isn't the level at its left edge.
        let (s, _) = lane(|base| {
            let mut a = clip(base, 901, 5_000, 10_000);
            a.gain_env = vec![(-4_000, 0.0), (4_000, -12.0)];
            vec![a]
        });
        let c = s.tracks.iter().flat_map(|t| t.clips()).find(|c| c.id == ClipId(901)).unwrap();
        let body = super::clip_rect(&s, TL, LANE, c);
        let y = drawn_y(&line_points(&s, TL, c, body), body.min.x).unwrap();
        assert!((y - gain_y(body, -6.0)).abs() < 0.5, "{y}");

        // A hidden level below the shown range doesn't lift the line just inside the edges.
        let (s, _) = lane(|base| {
            let mut a = clip(base, 901, 5_000, 10_000);
            a.gain_env = vec![(-5_000, -100.0), (5_000, 0.0), (15_000, -100.0)];
            vec![a]
        });
        let c = s.tracks.iter().flat_map(|t| t.clips()).find(|c| c.id == ClipId(901)).unwrap();
        let pts = line_points(&s, TL, c, body);
        assert_eq!(pts.len(), 3, "both edges and the point in sight");
        for x in [body.min.x + 0.5, body.max.x - 0.5] {
            assert!((drawn_y(&pts, x).unwrap() - gain_y(body, -50.0)).abs() < 2.0, "{pts:?}");
        }
    }
}
