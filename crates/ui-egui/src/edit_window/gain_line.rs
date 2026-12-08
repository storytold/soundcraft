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
pub(super) fn gain_y(body: Rect, db: f32) -> f32 {
    body.max.y - 3.0 - ((db.clamp(-SHOWN_DB, SHOWN_DB) + SHOWN_DB) / (2.0 * SHOWN_DB)) * (body.height() - 6.0)
}

/// The level at height `y` in a clip body: the inverse of [`gain_y`].
fn db_at_y(body: Rect, y: f32) -> f32 {
    let k = ((body.max.y - 3.0 - y) / (body.height() - 6.0).max(1.0)).clamp(0.0, 1.0);
    k * 2.0 * SHOWN_DB - SHOWN_DB
}

/// The gain line's level `rel` samples into the clip: the clip gain plus its envelope.
fn line_db(clip: &Clip, rel: Samples) -> f32 {
    clip.gain_db + clip.env_db_at(rel)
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
    let mut best: Option<(f32, GainHit)> = None;
    for c in gl.track.clips() {
        let Some(b) = gl.body(c).filter(|b| b.expand(POINT_GRAB).contains(p)) else { continue };
        for &(at, db) in &c.gain_env {
            let d = pos2(x_of(gl.s, gl.tl, c.start.saturating_add(at)), gain_y(b, c.gain_db + db)).distance(p);
            if d <= POINT_GRAB && best.is_none_or(|(bd, _)| d < bd) {
                best = Some((d, GainHit::Point { clip: c.id, at }));
            }
        }
    }
    if let Some((_, h)) = best {
        return Some(h);
    }
    let (c, b) = gl.clip_under(p)?;
    let rel = sample_at(gl.s, gl.tl, p.x).saturating_sub(c.start);
    ((gain_y(b, line_db(c, rel)) - p.y).abs() <= LINE_GRAB).then_some(GainHit::Line { clip: c.id })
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
        GainHit::Point { clip, at } => Some(Gesture::GainPoint { clip, track, at }),
        GainHit::Line { clip } => {
            // `clip.gain` refuses to run with nothing selected.
            if gl.s.edit.selected_tracks.is_empty() && gl.s.edit.selected_clips.is_empty() {
                let _ = app.engine.execute("edit.select", &json!({"clips": [clip.0]}));
            }
            gl.s.find_clip(clip).map(|(_, c)| Gesture::GainLine { clip, track, start_db: c.gain_db, anchor_y: origin.y })
        }
    };
}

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
        Some((c, clip_rect(s, tl, lane_rect(t, rect(row), tl), c)))
    })();
    let Some((c, body)) = body else { return true };
    match &mut app.gesture {
        Some(Gesture::GainPoint { at: from, .. }) => {
            let env = &c.gain_env;
            let Some(i) = env.iter().position(|pt| pt.0 == *from) else { return true };
            let lo = i.checked_sub(1).and_then(|j| env.get(j)).map_or(0, |pt| pt.0.saturating_add(1));
            let hi = env.get(i + 1).map_or(c.length, |pt| pt.0.saturating_sub(1));
            let to = snap(s, at).saturating_sub(c.start).clamp(lo, hi.max(lo));
            let db = db_at_y(body, p.y);
            if to != *from || (line_db(c, *from) - db).abs() > 1e-3 {
                let params = json!({"clip": clip.0, "from": c.start.saturating_add(*from), "at": c.start.saturating_add(to), "db": db});
                if app.engine.execute_merged("clip.gain_point", &params, &format!("gain_point:{}", clip.0)).is_ok() {
                    *from = to;
                }
            }
        }
        Some(Gesture::GainLine { start_db, anchor_y, .. }) => {
            let db = *start_db + (*anchor_y - p.y) * 2.0 * SHOWN_DB / (body.height() - 6.0).max(1.0);
            if (c.gain_db - db.clamp(-144.0, 36.0)).abs() > 1e-3 {
                let _ = app.engine.execute_merged("clip.gain", &json!({"clips": [clip.0], "db": db}), &format!("gain_line:{}", clip.0));
            }
        }
        _ => {}
    }
    true
}
