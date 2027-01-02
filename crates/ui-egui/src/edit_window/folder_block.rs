//! Blocks on a closed folder's lane: dragging one moves every clip in it (Alt copies them), and dragging its edge trims the clips there.
use super::automation::{breakpoint_at, shown_automation};
use super::drag::{drag_snap_excluding, refuse_drop, spot_or_run};
use super::input::place_insertion;
use super::layout::{sample_at, x_of};
use super::tracks::FolderPreview;
use super::{Gesture, Pos2, Rect, Samples, Session, SoundApp, Spot, Stroke, StrokeKind, Tokens, Tool, Track, TrackId, Ui, json, pos2, rgb};
use soundcraft_engine::cmd::folder_block as engine;
use soundcraft_engine::edit::{Moving, TimeCtx, landing, limited_move};
use soundcraft_model::{ClipContent, ClipId};
use soundcraft_time::Range;

/// How near a block's edge a press takes the edge, as on a clip.
const EDGE: f32 = 6.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    Body,
    Start,
    End,
}

/// A held block, or one of its edges.
#[derive(Clone, Debug)]
pub struct BlockDrag {
    folder: TrackId,
    block: engine::Block,
    /// Its clips as the press found them.
    clips: Vec<(TrackId, ClipId, Range)>,
    part: Part,
    grab_at: Samples,
    /// How far the body goes, or how far the edge does.
    by: Samples,
    /// Alt/Option is held: the body is copied.
    copy: bool,
}

impl BlockDrag {
    fn steer(&mut self, s: &Session, at: Samples, mods: egui::Modifiers) {
        let flip = mods.command;
        self.copy = mods.alt && self.part == Part::Body;
        let raw = at.saturating_sub(self.grab_at);
        let grid = s.edit.edit_mode.is_grid() != flip;
        self.by = match self.part {
            _ if raw == 0 => 0,
            Part::Body => {
                let by = if grid { engine::grid_delta(s, &self.block, raw, self.copy) } else { raw };
                by.max(self.block.range.start.saturating_neg())
            }
            Part::Start | Part::End => {
                let edge = self.edge();
                drag_snap_excluding(s, edge.saturating_add(raw), flip, &self.block.clips).max(0).saturating_sub(edge)
            }
        };
    }

    fn edge(&self) -> Samples {
        if self.part == Part::Start { self.block.range.start } else { self.block.range.end }
    }

    /// The block's clips where the release leaves them: each one's track and range.
    fn landing(&self, s: &Session) -> Vec<(TrackId, Range)> {
        let clips = engine::clips_in(s, &self.block);
        if self.part == Part::Body {
            let (origin, by) = limited_move(s, &self.block.clips, self.by, &[], None);
            let time = TimeCtx::of(s);
            return clips
                .into_iter()
                .map(|(track, clip)| {
                    let moving = Moving {
                        range: clip.range(),
                        midi: matches!(clip.content, ClipContent::Midi { .. }),
                        on_bars: s.track(track).is_some_and(|t| t.ticks_timebase),
                    };
                    (track, landing(time, moving, origin, by))
                })
                .collect();
        }
        let trimmed = engine::trimmed(s, &self.block, self.part == Part::Start, self.edge().saturating_add(self.by)).unwrap_or_default();
        clips.into_iter().map(|(track, c)| (track, trimmed.iter().find(|t| t.id == c.id).unwrap_or(c).range())).collect()
    }
}

fn places(s: &Session, block: &engine::Block) -> Vec<(TrackId, ClipId, Range)> {
    engine::clips_in(s, block).into_iter().map(|(track, c)| (track, c.id, c.range())).collect()
}

fn block_rect(s: &Session, tl: Rect, lane: Rect, range: Range) -> Rect {
    Rect::from_min_max(pos2(x_of(s, tl, range.start), lane.min.y + 1.0), pos2(x_of(s, tl, range.end), lane.max.y - 1.0))
}

/// The block under `p` and the part of it the tool takes there.
fn hit(s: &Session, track: &Track, tl: Rect, lane: Rect, p: Pos2) -> Option<(engine::Block, Part)> {
    let tool = s.edit.tool;
    if !matches!(tool, Tool::Smart | Tool::Grabber | Tool::Trim) {
        return None;
    }
    if shown_automation(track).is_some_and(|param| breakpoint_at(s, tl, lane, track, &param, p).is_some()) {
        return None;
    }
    let at = sample_at(s, tl, p.x).max(0);
    let blocks = engine::blocks(s, track.id);
    // The block under the pointer goes before a neighbour whose edge is as near.
    let mut order: Vec<engine::Block> = blocks.iter().filter(|b| b.range.contains(at)).cloned().collect();
    order.extend(blocks.into_iter().filter(|b| !b.range.contains(at)));
    order.into_iter().find_map(|b| {
        let inside = b.range.contains(at);
        let (to_start, to_end) = ((p.x - x_of(s, tl, b.range.start)).abs(), (p.x - x_of(s, tl, b.range.end)).abs());
        let nearest = if to_start <= to_end { Part::Start } else { Part::End };
        let on_edge = to_start.min(to_end) < EDGE;
        let part = match tool {
            Tool::Smart | Tool::Trim if on_edge => nearest,
            Tool::Trim if inside => nearest,
            Tool::Grabber if inside => Part::Body,
            // The upper half selects, as on a clip.
            Tool::Smart if inside && p.y >= lane.center().y => Part::Body,
            _ => return None,
        };
        Some((b, part))
    })
}

/// Runs a closed folder's lane where the pointer is on a block. False leaves the press to the lane. When a drag starts,
/// `lane` and `s` are in the view of its press.
pub(super) fn interaction(app: &mut SoundApp, ui: &Ui, resp: &egui::Response, track: &Track, lane: Rect, tl: Rect, s: &Session) -> bool {
    if let Some(Gesture::Block(d)) = app.gesture.as_ref().filter(|g| matches!(g, Gesture::Block(d) if d.folder == track.id)) {
        ui.ctx().set_cursor_icon(match d.part {
            Part::Body if d.copy => egui::CursorIcon::Copy,
            Part::Body => egui::CursorIcon::Grabbing,
            Part::Start | Part::End => egui::CursorIcon::ResizeHorizontal,
        });
        return true;
    }
    let Some(p) = resp.interact_pointer_pos().or_else(|| resp.hover_pos()) else { return false };
    let mods = ui.input(|i| i.modifiers);
    // Ctrl/Cmd-click adds an automation point.
    if mods.command && resp.clicked() {
        return false;
    }
    let origin = if resp.drag_started() { ui.input(|i| i.pointer.press_origin()).unwrap_or(p) } else { p };
    let Some((block, part)) = hit(s, track, tl, lane, origin) else { return false };
    if resp.hovered() && app.gesture.is_none() {
        ui.ctx().set_cursor_icon(if part == Part::Body { egui::CursorIcon::Grab } else { egui::CursorIcon::ResizeHorizontal });
        let painter = ui.painter().with_clip_rect(lane.intersect(ui.clip_rect()));
        outline(&painter, block_rect(s, tl, lane, block.range));
    }
    if resp.drag_started() {
        let refusal = match part {
            Part::Body => engine::move_refusal(s, &block),
            Part::Start => engine::trimmed(s, &block, true, block.range.start).err(),
            Part::End => engine::trimmed(s, &block, false, block.range.end).err(),
        };
        if let Some(why) = refusal {
            refuse_drop(app, crate::localization::error_text(why));
        } else {
            let (clips, grab_at) = (places(s, &block), sample_at(s, tl, origin.x).max(0));
            app.gesture = Some(Gesture::Block(BlockDrag { folder: track.id, block, clips, part, grab_at, by: 0, copy: false }));
            ui.ctx().request_repaint();
        }
    } else if resp.clicked() && matches!(s.edit.tool, Tool::Smart | Tool::Trim) {
        place_insertion(app, ui, s, track.id, sample_at(s, tl, p.x).max(0), mods.shift);
    }
    true
}

/// Steers a held block to the pointer, also in the pass that releases it. True when Escape let go of it.
pub(super) fn drive(app: &mut SoundApp, ctx: &egui::Context, s: &Session, tl: Rect, p: Option<Pos2>) -> bool {
    let Some(Gesture::Block(drag)) = &mut app.gesture else { return false };
    if crate::framework::escape_pressed(ctx) {
        app.gesture = None;
        return true;
    }
    if let Some(p) = p {
        drag.steer(s, sample_at(s, tl, p.x).max(0), ctx.input(|i| i.modifiers));
    }
    false
}

fn outline(painter: &egui::Painter, r: Rect) {
    painter.rect_stroke(r, 2.0, Stroke::new(2.0, super::drop_mark(&Tokens::current())), StrokeKind::Inside);
}

/// While a block of `track` is held, draws it where the release leaves it.
pub(super) fn draw_drag(app: &SoundApp, painter: &egui::Painter, s: &Session, track: &Track, preview: &FolderPreview<'_>, tl: Rect, lane: Rect) {
    let Some(Gesture::Block(drag)) = app.gesture.as_ref().filter(|g| matches!(g, Gesture::Block(d) if d.folder == track.id)) else { return };
    let landing = drag.landing(s);
    let (Some(start), Some(end)) = (landing.iter().map(|(_, r)| r.start).min(), landing.iter().map(|(_, r)| r.end).max()) else { return };
    let t = Tokens::current();
    // What the drag takes away from where it is now stays as a faint trace.
    if !drag.copy {
        painter.rect_filled(block_rect(s, tl, lane, drag.block.range), 0.0, t.counter_bg.gamma_multiply(0.7));
    }
    for row in &preview.rows {
        for (_, r) in landing.iter().filter(|(id, _)| *id == row.member.id) {
            let bar = Rect::from_min_max(pos2(x_of(s, tl, r.start), row.band.min.y), pos2(x_of(s, tl, r.end), row.band.max.y));
            painter.rect_filled(bar, 1.0, rgb(row.member.color));
        }
    }
    outline(painter, block_rect(s, tl, lane, Range::new(start, end)));
}

pub(super) fn release(app: &mut SoundApp, drag: &BlockDrag) {
    if drag.by == 0 {
        return;
    }
    let s = app.engine.session();
    // Something else changed the clips during the drag: what would land isn't what was drawn.
    if !engine::blocks(s, drag.folder).contains(&drag.block) || places(s, &drag.block) != drag.clips {
        refuse_drop(app, crate::localization::text("The drop was cancelled: the clips changed while you dragged them.").to_owned());
        return;
    }
    let (track, at) = (drag.folder.0, drag.block.range.start);
    if drag.part != Part::Body {
        let spot = Spot::trim_block(drag.folder, drag.block.clone(), drag.part == Part::Start, drag.edge().saturating_add(drag.by), s);
        spot_or_run(app, Some(spot));
    } else if s.edit.edit_mode == soundcraft_model::EditMode::Spot {
        if let Some(why) = engine::move_refusal(s, &drag.block) {
            refuse_drop(app, crate::localization::error_text(why));
            return;
        }
        let spot = Spot::move_block(drag.folder, drag.block.clone(), drag.by, drag.copy, s);
        spot_or_run(app, Some(spot));
    } else {
        let _ = app.run("edit.move_block", json!({"track": track, "at": at, "by": drag.by, "copy": drag.copy}));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, Modifiers, PointerButton, accesskit::Role};
    use egui_kittest::{Harness, kittest::Queryable};

    #[test]
    fn a_folder_block_preview_matches_move_and_copy_across_a_tempo_change() {
        let mut e = soundcraft_engine::demo::demo_engine();
        let take = e.session().track_by_name("Kick").unwrap().clips()[0].clone();
        let mut s = Session::new("Folder block", e.session().sample_rate);
        s.sources = e.session().sources.clone();
        let audio = s.add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Mono, Some("Take"));
        let mut take = take;
        let sec = s.sample_rate.as_f64() as Samples;
        (take.id, take.start, take.length) = (s.new_clip_id(), 0, 2 * sec);
        s.track_mut(audio).unwrap().playlist_mut().unwrap().clips.push(take);
        s.edit.edit_mode = soundcraft_model::EditMode::Slip;
        e = soundcraft_engine::Engine::new(s);
        for (name, ticks) in [("Keys", true), ("Bass", false)] {
            e.execute("track.new", &json!({"kind": "instrument", "name": name})).unwrap();
            e.execute("track.timebase", &json!({"tracks": [name], "ticks": ticks})).unwrap();
            e.execute("midi.new_clip", &json!({"track": name, "start": sec, "length": sec})).unwrap();
        }
        let by = 8 * sec;
        e.execute("event.tempo", &json!({"bpm": 60, "at": by})).unwrap();
        e.execute("track.move_to_new_folder", &json!({"tracks": ["Take", "Keys", "Bass"], "name": "Band"})).unwrap();
        e.execute("track.folder_toggle", &json!({"track": "Band", "open": false})).unwrap();
        let s = e.session();
        let folder = s.track_by_name("Band").unwrap().id;
        let blocks = engine::blocks(s, folder);
        let [block] = blocks.as_slice() else { panic!("all three clips overlap") };
        let originals = places(s, block);
        let before = s.clone();
        for copy in [false, true] {
            let mut app = SoundApp::new(soundcraft_engine::Engine::new(before.clone()), None, crate::Services::default());
            let drag = BlockDrag { folder, block: block.clone(), clips: originals.clone(), part: Part::Body, grab_at: sec, by, copy };
            let shown = drag.landing(app.engine.session());
            release(&mut app, &drag);
            let s = app.engine.session();
            let landed: Vec<_> = s.tracks.iter().flat_map(|t| t.clips().iter().filter(|c| c.start >= by).map(|c| (t.id, c.range()))).collect();
            assert_eq!(shown, landed, "copy={copy}: the preview shows where all clips land");
            let at = |track| landed.iter().find(|(t, _)| *t == track).unwrap().1;
            let keys = s.track_by_name("Keys").unwrap().id;
            let bass = s.track_by_name("Bass").unwrap().id;
            assert!(at(keys).start > at(bass).start, "only the bars-and-beats clip grows its offset");
            assert!(at(bass).len() > sec, "MIDI grows at the slower tempo even on a samples track");
            assert_eq!(at(audio), Range::new(by, by + 2 * sec), "audio keeps its sample range");
        }
    }

    /// Held past the edge, the timeline scrolls: the block is drawn under the pointer as it is after that, where
    /// letting go drops it.
    #[test]
    fn a_block_held_past_the_edge_is_drawn_where_it_would_land() {
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, crate::Services::default());
        app.run("track.move_to_new_folder", json!({"tracks": ["Kick", "Snare", "Hats"], "name": "Drums"})).unwrap();
        app.run("track.folder_toggle", json!({"track": "Drums", "open": false})).unwrap();
        app.run("window.edit", json!({})).unwrap();
        app.run("edit.mode", json!({"mode": "slip"})).unwrap();
        app.run("edit.tool", json!({"tool": "grabber"})).unwrap();
        let mut h = Harness::builder().with_context_setup(crate::framework::install_headless).with_size(egui::vec2(1300.0, 900.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(ui.ctx());
                app.ui(ui);
            },
            app,
        );
        h.run_steps(5);
        let lane = h.get_by_role_and_label(Role::Image, "Drums clip preview").rect();
        let (from, to) = (pos2(lane.min.x + 60.0, lane.max.y - 6.0), pos2(lane.max.x + 60.0, lane.max.y - 6.0));
        h.event(Event::PointerMoved(from));
        h.run_steps(2);
        h.event(Event::PointerButton { pos: from, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
        h.run_steps(1);
        for at in [from + egui::vec2(30.0, 0.0), to] {
            h.event(Event::PointerMoved(at));
            h.run_steps(2);
        }
        let app = h.state();
        let s = app.engine.session();
        let Some(Gesture::Block(drag)) = &app.gesture else { panic!("no block is held") };
        assert!(s.edit.zoom.scroll > 0, "it scrolled");
        let tl = crate::edit_window::rect(app.edit_layout.timeline);
        assert_eq!(drag.by, sample_at(s, tl, to.x) - drag.grab_at);
    }
}
