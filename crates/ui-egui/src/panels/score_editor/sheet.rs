//! The pages: what is under the pointer, and what it does there.

use super::{Drawn, Place, ScoreEditor, Shown, Tool, on_selected, run, ticks};
use crate::SoundApp;
use crate::theme::Tokens;
use egui::{Color32, Pos2, Rect, Sense, Shape, Stroke, Ui, pos2, vec2};
use serde_json::json;
use soundcraft_engine::score::{Clefs, Key, NoteRef, QUARTER, pitch_at};
use soundcraft_engrave::{Page, Staff};
use soundcraft_model::TrackId;

/// The width of a page at 100 %.
const ACROSS: f32 = 860.0;
const GAP: f32 = 18.0;
const INK: Color32 = Color32::from_rgb(40, 110, 235);
const PLAY: Color32 = Color32::from_rgb(230, 90, 40);

/// Notes being dragged from where one of them is.
#[derive(Clone, Copy)]
pub(super) struct Drag {
    from: Pos2,
    note: NoteRef,
    pitch: u8,
    start: i64,
    to: Option<Spot>,
    /// A press on nothing: a box that chooses notes.
    band: bool,
}

/// A place notes can go.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Spot {
    pub track: TrackId,
    pub staff: usize,
    /// In score units.
    pub start: i64,
    pub pitch: u8,
    /// Where its head would be, on the screen, and the staff's lowest line and half the distance between two.
    pub at: Pos2,
    line: f32,
    half: f32,
    up: i32,
}

/// Places in time across each measure of a page.
pub(super) fn bars(page: &Page, shown: &Shown) -> Vec<(usize, Vec<(i64, f32)>)> {
    let mut all: Vec<(usize, Vec<(i64, f32)>)> = Vec::new();
    for s in page.staves.iter().filter(|s| s.index == 0) {
        let Some(bar) = shown.score.bars.get(s.measure) else { continue };
        let middle = (s.bottom - s.top) * 0.15;
        let mut at: Vec<(i64, f32)> = page
            .signs
            .iter()
            .filter_map(|g| Some((shown.places.get(&g.id)?, g.x)))
            .filter(|(p, _)| p.bar == s.measure && (p.head.is_some() || p.length < bar.length))
            .map(|(p, x)| (p.start, x + middle))
            .collect();
        at.push((bar.start, s.left + (s.bottom - s.top) * 0.5));
        at.push((bar.start + bar.length, s.right));
        at.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.total_cmp(&a.1)));
        at.dedup_by_key(|a| a.0);
        // What starts later is further on, whatever stands beside a chord.
        for k in 1..at.len() {
            let before = at.get(k - 1).map_or(0.0, |a| a.1);
            if let Some(a) = at.get_mut(k) {
                a.1 = a.1.max(before + 0.1);
            }
        }
        all.push((s.measure, at));
    }
    all
}

/// Where a time is across the page.
fn across(at: &[(i64, f32)], time: i64) -> f32 {
    let k = at.partition_point(|a| a.0 <= time).clamp(1, at.len().max(2) - 1);
    match (at.get(k - 1), at.get(k)) {
        (Some(a), Some(b)) if b.0 > a.0 => a.1 + (b.1 - a.1) * (time - a.0) as f32 / (b.0 - a.0) as f32,
        (Some(a), _) => a.1,
        _ => 0.0,
    }
}

impl Shown {
    fn staff(&self, index: usize) -> Option<(usize, usize)> {
        let mut left = index;
        for (n, p) in self.score.parts.iter().enumerate() {
            if left < p.clefs.staves() {
                return Some((n, left));
            }
            left -= p.clefs.staves();
        }
        None
    }

    fn clef(&self, part: usize, staff: usize) -> Clefs {
        self.score.parts.get(part).map_or(Clefs::Treble, |p| p.clefs.staff(staff))
    }

    fn key(&self, bar: usize) -> Key {
        self.score.bars.get(bar).map_or_else(Key::default, |b| b.key)
    }
}

/// One page on the screen.
#[derive(Clone, Copy)]
struct Frame {
    r: Rect,
    scale: f32,
}

impl Frame {
    fn of(r: Rect, page: &Page) -> Self {
        Self { r, scale: r.width() / page.width.max(1.0) }
    }
    fn at(self, x: f32, y: f32) -> Pos2 {
        self.r.min + vec2(x, y) * self.scale
    }
    fn back(self, p: Pos2) -> Pos2 {
        ((p - self.r.min) / self.scale).to_pos2()
    }
}

pub(super) fn show(app: &mut SoundApp, ui: &mut Ui) {
    let width = ACROSS * app.score.zoom;
    let ratio = app.score.shown.pages.iter().flatten().next().map_or(std::f32::consts::SQRT_2, |p| p.page.height / p.page.width);
    let size = vec2(width, width * ratio);
    let count = app.score.shown.pages.len().max(1);
    let area = egui::ScrollArea::both().id_salt("score_pages").auto_shrink(false);
    area.show_viewport(ui, |ui, view| {
        let all = vec2(view.width().max(width + 2.0 * GAP), (size.y + GAP) * count as f32 + GAP);
        let (r, resp) = ui.allocate_exact_size(all, Sense::click_and_drag());
        let page_at = |n: usize| Rect::from_min_size(pos2(r.center().x - width * 0.5, r.top() + GAP + (size.y + GAP) * n as f32), size);
        let first = ((view.top() - GAP) / (size.y + GAP)).floor().max(0.0) as usize;
        let last = (view.bottom() / (size.y + GAP)).floor().max(0.0) as usize + 1;
        app.score.in_sight = first..last;
        ask(&mut app.score, width * ui.pixels_per_point());
        for n in (first..last).filter(|n| *n < count) {
            paper(ui, &app.score, n, page_at(n));
        }
        let frames: Vec<(usize, Frame)> =
            app.score.shown.pages.iter().enumerate().filter_map(|(n, p)| Some((n, Frame::of(page_at(n), &p.as_ref()?.page)))).collect();
        marks(app, ui, &frames);
        play_line(app, ui, &frames);
        app.score.origin = frames.first().map(|(_, f)| (f.r.min, f.scale));
        pointer(app, ui, &resp, &frames);
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Canvas, true, crate::localization::text("Score")));
    });
}

/// Asks for the pictures of the pages in sight, of the score on show and of the next one.
fn ask(ed: &mut ScoreEditor, width: f32) {
    let width = width.round().clamp(200.0, 6000.0) as u32;
    let Some(w) = &ed.worker else { return };
    for shown in [Some(&mut ed.shown), ed.next.as_mut()].into_iter().flatten() {
        let number = shown.number;
        for (n, p) in shown.pages.iter_mut().enumerate() {
            if let Some(p) = p
                && ed.in_sight.contains(&n)
                && p.asked != width
            {
                p.asked = width;
                w.draw(number, n, p.page.clone(), width);
            }
        }
    }
}

fn paper(ui: &Ui, ed: &ScoreEditor, n: usize, r: Rect) {
    let p = ui.painter();
    p.rect_filled(r.translate(vec2(2.0, 3.0)), 2.0, Color32::from_black_alpha(70));
    p.rect_filled(r, 2.0, Color32::from_rgb(253, 252, 248));
    if let Some(Some(Drawn { picture: Some(t), .. })) = ed.shown.pages.get(n) {
        p.image(t.id(), r, Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)), Color32::WHITE);
    }
}

/// A note head laid over one, or shown where one would go.
fn head(ui: &Ui, at: Pos2, half: f32, c: Color32) {
    let round = (0..20).map(|k| {
        let a = k as f32 / 20.0 * std::f32::consts::TAU;
        let (x, y) = (a.cos() * half * 1.28, a.sin() * half * 0.92);
        at + vec2(x * 0.94 + y * 0.34, y * 0.94 - x * 0.34)
    });
    ui.painter().add(Shape::convex_polygon(round.collect(), c, Stroke::NONE));
}

fn marks(app: &SoundApp, ui: &Ui, frames: &[(usize, Frame)]) {
    let ed = &app.score;
    for (n, f) in frames.iter().filter(|(n, _)| ed.in_sight.contains(n)) {
        let Some(Some(d)) = ed.shown.pages.get(*n) else { continue };
        let half = half_line(&d.page) * f.scale;
        for s in &d.page.signs {
            let note = ed.shown.places.get(&s.id).and_then(|p| p.head.as_ref()).map(|h| h.note);
            if note.is_some_and(|n| ed.selected.contains(&n)) {
                head(ui, f.at(s.x, s.y) + vec2(half * 1.15, 0.0), half, INK.gamma_multiply(0.85));
            }
        }
        if let Some((track, staff, at)) = ed.caret.filter(|_| ed.tool == Tool::Write)
            && let Some((x, s)) = place_of(&ed.shown, d, at, Some((track, staff)))
        {
            let (top, bottom) = (f.at(x, s.top), f.at(x, s.bottom));
            ui.painter().line_segment([top - vec2(0.0, half * 3.0), bottom + vec2(0.0, half * 3.0)], Stroke::new(2.0, INK.gamma_multiply(0.6)));
        }
    }
}

fn half_line(page: &Page) -> f32 {
    page.staves.first().map_or(4.0, |s| (s.bottom - s.top) / 8.0)
}

/// Where a time is on a page: across it, and the staff it is asked for on, or the first one.
fn place_of<'a>(shown: &Shown, d: &'a Drawn, at: i64, on: Option<(TrackId, usize)>) -> Option<(f32, &'a Staff)> {
    let (bar, times) = d.bars.iter().find(|(n, _)| shown.score.bars.get(*n).is_some_and(|b| b.start <= at && at < b.start + b.length))?;
    let staff = d.page.staves.iter().filter(|s| s.measure == *bar).find(|s| match on {
        None => s.index == 0,
        Some((track, staff)) => shown.staff(s.index).is_some_and(|(p, n)| n == staff && shown.score.parts.get(p).is_some_and(|p| p.track == track)),
    })?;
    Some((across(times, at), staff))
}

fn play_line(app: &SoundApp, ui: &Ui, frames: &[(usize, Frame)]) {
    let s = app.engine.session();
    let at = s.tempo.samples_to_ticks(app.position(), s.sample_rate) / soundcraft_engine::score::UNIT;
    let ed = &app.score;
    for (n, f) in frames {
        let Some(Some(d)) = ed.shown.pages.get(*n) else { continue };
        let Some((x, first)) = place_of(&ed.shown, d, at, None) else { continue };
        let bottom = d.page.staves.iter().filter(|s| s.measure == first.measure).map(|s| s.bottom).fold(first.bottom, f32::max);
        let out = half_line(&d.page) * 4.0;
        let line = Rect::from_min_max(f.at(x - 0.4, first.top - out), f.at(x + 0.4, bottom + out));
        ui.painter().rect_filled(line.expand2(vec2(0.5, 0.0)), 0.0, PLAY.gamma_multiply(0.8));
        if app.is_playing() {
            if ed.follow && !ui.clip_rect().contains_rect(line.intersect(f.r)) {
                ui.scroll_to_rect(line.expand2(vec2(0.0, out * f.scale * 2.0)), Some(egui::Align::TOP));
            }
            ui.ctx().request_repaint();
        }
        return;
    }
}

/// The note head under the pointer.
fn note_at(ed: &ScoreEditor, frames: &[(usize, Frame)], pos: Pos2) -> Option<(NoteRef, Place)> {
    let (n, f) = frames.iter().find(|(_, f)| f.r.contains(pos))?;
    let d = ed.shown.pages.get(*n)?.as_ref()?;
    let half = half_line(&d.page);
    let p = f.back(pos);
    let far = |x: f32, y: f32| ((x + half * 1.15 - p.x) / 1.5).hypot(y - p.y);
    let near = d.page.signs.iter().filter_map(|s| {
        let place = ed.shown.places.get(&s.id)?;
        Some((far(s.x, s.y), place.head.as_ref()?.note, place))
    });
    let (away, note, place) = near.min_by(|a, b| a.0.total_cmp(&b.0))?;
    (away <= half * 1.4).then(|| (note, place.clone()))
}

/// The place a note would go to: on the line or space under the pointer, at the nearest time the chosen value can start.
fn spot_at(ed: &ScoreEditor, frames: &[(usize, Frame)], pos: Pos2, step: i64) -> Option<Spot> {
    let (n, f) = frames.iter().find(|(_, f)| f.r.contains(pos))?;
    let d = ed.shown.pages.get(*n)?.as_ref()?;
    let half = half_line(&d.page);
    let p = f.back(pos);
    let away = |s: &&Staff| (s.top - p.y).max(p.y - s.bottom).max(0.0);
    let staff = d.page.staves.iter().filter(|s| s.left <= p.x && p.x <= s.right).min_by(|a, b| away(a).total_cmp(&away(b)))?;
    if away(&staff) > half * 13.0 {
        return None;
    }
    let (part, on) = ed.shown.staff(staff.index)?;
    let bar = ed.shown.score.bars.get(staff.measure)?;
    let times = &d.bars.iter().find(|(n, _)| *n == staff.measure)?.1;
    let step = step.max(1);
    let grid = (0..bar.length / step + 1).map(|k| bar.start + k * step);
    let start = grid
        .chain(times.iter().map(|t| t.0))
        .filter(|t| *t < bar.start + bar.length)
        .min_by(|a, b| (across(times, *a) - p.x).abs().total_cmp(&(across(times, *b) - p.x).abs()))?;
    let up = ((staff.bottom - p.y) / half).round() as i32;
    let pitch = pitch_at(ed.shown.clef(part, on), ed.shown.key(staff.measure), up, ed.sign);
    Some(Spot {
        track: ed.shown.score.parts.get(part)?.track,
        staff: on,
        start,
        pitch,
        at: f.at(across(times, start), staff.bottom - up as f32 * half),
        line: f.at(0.0, staff.bottom).y,
        half: half * f.scale,
        up,
    })
}

/// The head a click would write, with the short lines that hold it.
fn ghost(ui: &Ui, s: &Spot, c: Color32) {
    let short = |up: i32| {
        let y = s.line - up as f32 * s.half;
        ui.painter().line_segment([pos2(s.at.x - s.half * 2.0, y), pos2(s.at.x + s.half * 2.0, y)], Stroke::new(1.2, c));
    };
    (10..=s.up).step_by(2).for_each(short);
    (s.up..=-2).filter(|u| u % 2 == 0).for_each(short);
    head(ui, s.at, s.half, c);
}

/// How far apart the places notes are written at are.
fn step(ed: &ScoreEditor) -> i64 {
    let plain = 4 * QUARTER / i64::from(ed.part.max(1));
    if ed.triplet { plain * 2 / 3 } else { plain.min(QUARTER) }
}

fn pointer(app: &mut SoundApp, ui: &Ui, resp: &egui::Response, frames: &[(usize, Frame)]) {
    let Some(pos) = resp.interact_pointer_pos().or_else(|| resp.hover_pos()) else { return };
    if resp.is_pointer_button_down_on() && ui.input(|i| i.pointer.primary_pressed()) {
        // The keys are the page's again.
        ui.ctx().memory_mut(|m| m.focused().into_iter().for_each(|id| m.surrender_focus(id)));
    }
    match app.score.tool {
        Tool::Write => write(app, ui, resp, frames, pos),
        Tool::Erase => {
            let on = note_at(&app.score, frames, pos);
            ui.ctx().set_cursor_icon(if on.is_some() { egui::CursorIcon::PointingHand } else { egui::CursorIcon::Default });
            if let Some((n, _)) = on.filter(|_| resp.clicked() && app.score.settled()) {
                app.score.selected.clear();
                run(app, "midi.note_delete", &json!({"clip": n.clip.0, "indices": [n.index]}), None);
            }
        }
        Tool::Select => select(app, ui, resp, frames, pos),
    }
}

fn write(app: &mut SoundApp, ui: &Ui, resp: &egui::Response, frames: &[(usize, Frame)], pos: Pos2) {
    if !resp.hovered() {
        return;
    }
    // One that is there already is chosen, not written twice.
    if let Some((note, place)) = note_at(&app.score, frames, pos) {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        if resp.clicked() && app.score.settled() {
            choose(app, note, &place, false);
        }
        return;
    }
    let Some(spot) = spot_at(&app.score, frames, pos, step(&app.score)) else { return };
    ghost(ui, &spot, INK.gamma_multiply(0.6));
    ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
    if resp.clicked() && app.score.settled() {
        put(app, spot.track, spot.staff, spot.start, spot.pitch);
    }
}

/// Writes a note of the chosen value; the next one typed goes after it.
pub(super) fn put(app: &mut SoundApp, track: TrackId, staff: usize, start: i64, pitch: u8) {
    let length = app.score.length();
    let p = json!({"track": track.0, "pitch": pitch, "at_ticks": ticks(start), "length_ticks": ticks(length)});
    let Some(done) = run(app, "score.note_add", &p, None) else { return };
    if let (Some(clip), Some(index)) = (done["clip"].as_u64(), done["index"].as_u64()) {
        app.score.selected = vec![NoteRef { clip: soundcraft_model::ClipId(clip), index: index as usize }];
    }
    app.score.caret = Some((track, staff, start + length));
    app.score.last_pitch = pitch;
    crate::midi_editor::audition::tap(app, track, pitch, 90);
}

fn choose(app: &mut SoundApp, note: NoteRef, place: &Place, more: bool) {
    let on = &mut app.score.selected;
    if more {
        if on.contains(&note) {
            on.retain(|n| *n != note);
            return;
        }
        on.push(note);
    } else if !on.contains(&note) {
        *on = vec![note];
    }
    let Some(track) = app.score.shown.score.parts.get(place.part).map(|p| p.track) else { return };
    app.score.caret = Some((track, place.staff, place.start));
    if let Some(h) = &place.head {
        app.score.last_pitch = h.pitch;
        crate::midi_editor::audition::tap(app, track, h.pitch, 90);
    }
}

fn select(app: &mut SoundApp, ui: &Ui, resp: &egui::Response, frames: &[(usize, Frame)], pos: Pos2) {
    let more = ui.input(|i| i.modifiers.shift || i.modifiers.command);
    let on = note_at(&app.score, frames, pos);
    if on.is_some() && app.score.drag.is_none() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let pressed = resp.is_pointer_button_down_on() && ui.input(|i| i.pointer.primary_pressed());
    if pressed && app.score.settled() {
        app.score.drag = Some(match &on {
            Some((note, place)) => {
                choose(app, *note, place, more);
                Drag { from: pos, note: *note, pitch: place.head.as_ref().map_or(60, |h| h.pitch), start: place.start, to: None, band: false }
            }
            None => {
                if !more {
                    app.score.selected.clear();
                }
                Drag { from: pos, note: NoteRef { clip: soundcraft_model::ClipId(0), index: 0 }, pitch: 0, start: 0, to: None, band: true }
            }
        });
    }
    let Some(mut drag) = app.score.drag else { return };
    let down = ui.input(|i| i.pointer.primary_down());
    let far = (pos - drag.from).length() > 4.0;
    if drag.band {
        band(app, ui, frames, Rect::from_two_pos(drag.from, pos), far);
        app.score.drag = down.then_some(drag);
        return;
    }
    if down {
        if far {
            drag.to = spot_at(&app.score, frames, pos, step(&app.score).min(QUARTER / 2));
            // A note moved up or down keeps its time.
            if let Some(to) = drag.to.as_mut().filter(|_| (pos.x - drag.from.x).abs() < 14.0) {
                to.start = drag.start;
                to.at.x = drag.from.x;
            }
        }
        if let Some(to) = &drag.to {
            ghost(ui, to, INK.gamma_multiply(0.6));
        }
        app.score.drag = Some(drag);
        return;
    }
    app.score.drag = None;
    if let Some(to) = drag.to.filter(|_| app.score.settled()) {
        dropped(app, drag, to);
    }
}

fn dropped(app: &mut SoundApp, drag: Drag, to: Spot) {
    let semitones = i64::from(to.pitch) - i64::from(drag.pitch);
    let by = ticks(to.start - drag.start);
    if !app.score.selected.contains(&drag.note) || (semitones == 0 && by == 0) {
        return;
    }
    on_selected(app, "midi.notes_move", &json!({"semitones": semitones, "ticks": by}));
    crate::midi_editor::audition::tap(app, to.track, to.pitch, 90);
}

fn band(app: &mut SoundApp, ui: &Ui, frames: &[(usize, Frame)], r: Rect, far: bool) {
    if !far {
        return;
    }
    let c = Tokens::current().accent;
    ui.painter().rect(r, 0.0, c.gamma_multiply(0.12), Stroke::new(1.0, c), egui::StrokeKind::Inside);
    let ed = &mut app.score;
    let mut inside = Vec::new();
    for (n, f) in frames {
        let Some(Some(d)) = ed.shown.pages.get(*n) else { continue };
        let half = half_line(&d.page);
        let notes = d.page.signs.iter().filter(|s| r.contains(f.at(s.x + half, s.y)));
        inside.extend(notes.filter_map(|s| Some(ed.shown.places.get(&s.id)?.head.as_ref()?.note)));
    }
    if ui.input(|i| i.modifiers.shift || i.modifiers.command) {
        inside.append(&mut ed.selected);
    }
    inside.sort_unstable();
    inside.dedup();
    ed.selected = inside;
}

/// Where the heads that start a note on the first page are on the screen, in time, and how far apart two lines are.
pub(super) fn places(ed: &ScoreEditor) -> Option<(Vec<Pos2>, f32)> {
    let (min, scale) = ed.origin.filter(|_| ed.settled())?;
    let page = &ed.shown.pages.first()?.as_ref()?.page;
    let half = half_line(page);
    let mut heads: Vec<(i64, Pos2)> = Vec::new();
    for s in &page.signs {
        let Some(p) = ed.shown.places.get(&s.id) else { continue };
        if p.head.as_ref().is_some_and(|h| !h.tie_stop) {
            heads.push((p.start, min + vec2(s.x + half * 1.15, s.y) * scale));
        }
    }
    heads.sort_by_key(|h| h.0);
    Some((heads.into_iter().map(|h| h.1).collect(), half * 2.0 * scale))
}
