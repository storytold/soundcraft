//! The MIDI Editor: a piano roll with a velocity lane, docked under the Edit window.

use crate::SoundApp;
use crate::theme::{Tokens, bold, regular};
use egui::{Align2, Color32, Rect, Sense, Stroke, StrokeKind, Ui, Vec2, pos2, vec2};
use serde_json::{Value, json};
use soundcraft_model::{ClipContent, ClipId, Tool};
use soundcraft_time::TICKS_PER_QUARTER;

const KEY_W: f32 = 48.0;
/// The key row height a new editor starts with; the vertical zoom runs from [`MIN_ROW_H`] to [`MAX_ROW_H`].
const ROW_H: f32 = 9.0;
const MIN_ROW_H: f32 = 4.0;
const MAX_ROW_H: f32 = 40.0;
/// The closest horizontal zoom: a quarter note this many points wide (a 64th note is 128 pt).
const MAX_PX_PER_QUARTER: f32 = 2048.0;
const VEL_H: f32 = 64.0;
/// The footer under the velocity lane: the time scroll bar and the horizontal zoom slider.
const FOOT_H: f32 = 20.0;
/// The strip right of the roll that holds the vertical zoom slider.
const ZOOM_W: f32 = 18.0;
/// Row-height step of the vertical zoom keys.
const ROW_STEP: f32 = 1.25;

#[derive(Debug, Clone, Default)]
pub struct MidiEditorState {
    pub selected: Vec<usize>,
    pub drag: Option<NoteDrag>,
    /// What the piano roll shows: zoom and scroll on both axes.
    pub view: MidiView,
    pub clip: Option<ClipId>,
    /// Rubber-band selection start (screen position).
    pub band: Option<egui::Pos2>,
}

impl MidiEditorState {
    /// Start editing `id`. Note indices only mean something inside one clip, so the selection and
    /// any gesture in progress are dropped when the clip changes, and the new clip is shown whole.
    fn switch_clip(&mut self, id: ClipId) {
        if self.clip != Some(id) {
            self.selected.clear();
            self.drag = None;
            self.band = None;
            self.view.x_zoom = 1.0;
            self.view.left_tick = 0.0;
        }
        self.clip = Some(id);
    }
}

/// What the piano roll shows: its zoom on both axes and where it is scrolled to.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MidiView {
    /// Horizontal zoom: 1 fits the whole clip in the roll, 2 shows half of it.
    pub x_zoom: f32,
    /// The first tick on screen, counted from the clip's start.
    pub left_tick: f64,
    /// Key row height in points: the vertical zoom.
    pub row_h: f32,
    /// Points scrolled down from the top row (pitch 127).
    pub scroll: f32,
    /// The roll's size when last drawn, so a command between frames converts points the way the roll does.
    pub roll: Vec2,
    /// The clip's length in ticks when last drawn.
    pub len_ticks: i64,
    /// Pitches `lo..=hi` to centre the rows on once the roll has a height: a clip opened before the
    /// editor was ever drawn is centred on its first draw.
    pub centre_on: Option<(i32, i32)>,
}

impl Default for MidiView {
    fn default() -> Self {
        Self { x_zoom: 1.0, left_tick: 0.0, row_h: ROW_H, scroll: 0.0, roll: Vec2::ZERO, len_ticks: 1, centre_on: None }
    }
}

impl MidiView {
    fn len(&self) -> f64 {
        self.len_ticks.max(1) as f64
    }

    /// The closest horizontal zoom, where a quarter note is [`MAX_PX_PER_QUARTER`] wide; never below fitting the clip.
    pub fn max_x_zoom(&self) -> f32 {
        let fit_px_per_tick = f64::from(self.roll.x.max(1.0)) / self.len();
        let max = f64::from(MAX_PX_PER_QUARTER) / TICKS_PER_QUARTER as f64 / fit_px_per_tick;
        (max as f32).clamp(1.0, f32::MAX)
    }

    /// Points per tick on screen.
    pub fn px_per_tick(&self) -> f32 {
        (f64::from(self.roll.x) * f64::from(self.x_zoom) / self.len()) as f32
    }

    /// Ticks on screen.
    fn visible_ticks(&self) -> f64 {
        self.len() / f64::from(self.x_zoom.max(1.0))
    }

    /// The pitch whose row is at the top of the roll.
    pub fn top_pitch(&self) -> i32 {
        127 - (self.scroll / self.row_h).floor() as i32
    }

    /// Bring every value into range: the zoom between fitting the clip and the closest zoom, and the
    /// view inside the clip and the 128 rows. A value that isn't finite goes back to its default.
    pub fn clamp(&mut self) {
        self.x_zoom = if self.x_zoom.is_finite() { self.x_zoom.clamp(1.0, self.max_x_zoom()) } else { 1.0 };
        let max_left = (self.len() - self.visible_ticks()).max(0.0);
        self.left_tick = if self.left_tick.is_finite() { self.left_tick.clamp(0.0, max_left) } else { 0.0 };
        self.row_h = if self.row_h.is_finite() { self.row_h.clamp(MIN_ROW_H, MAX_ROW_H) } else { ROW_H };
        let max_scroll = (128.0 * self.row_h - self.roll.y).max(0.0);
        self.scroll = if self.scroll.is_finite() { self.scroll.clamp(0.0, max_scroll) } else { 0.0 };
    }

    /// Zoom time by `factor` (above 1 zooms in), keeping the tick `anchor_px` points into the roll in place.
    /// A factor that isn't positive and finite changes nothing.
    pub fn zoom_x(&mut self, factor: f32, anchor_px: f32) {
        if !(factor.is_finite() && factor > 0.0 && anchor_px.is_finite()) {
            return;
        }
        let frac = if self.roll.x > 0.0 { f64::from((anchor_px / self.roll.x).clamp(0.0, 1.0)) } else { 0.5 };
        let at = self.left_tick + frac * self.visible_ticks();
        self.x_zoom = (self.x_zoom * factor).clamp(1.0, self.max_x_zoom());
        self.left_tick = at - frac * self.visible_ticks();
        self.clamp();
    }

    /// Zoom pitch by `factor` (above 1 makes the rows taller), keeping the row `anchor_y` points below the
    /// roll's top in place. A factor that isn't positive and finite changes nothing.
    pub fn zoom_y(&mut self, factor: f32, anchor_y: f32) {
        if !(factor.is_finite() && factor > 0.0 && anchor_y.is_finite()) {
            return;
        }
        let anchor_y = anchor_y.clamp(0.0, self.roll.y.max(0.0));
        let rows = (self.scroll + anchor_y) / self.row_h;
        self.row_h = (self.row_h * factor).clamp(MIN_ROW_H, MAX_ROW_H);
        self.scroll = rows * self.row_h - anchor_y;
        self.clamp();
    }

    /// Centre the rows on the pitches `lo..=hi`. Before the roll has a height this is a first guess,
    /// and the rows are centred again when it gets one.
    fn centre_rows(&mut self, lo: i32, hi: i32) {
        self.centre_on = (self.roll.y <= 0.0).then_some((lo, hi));
        let rows = (self.roll.y / self.row_h).floor() as i32;
        self.scroll = (127 - (hi + lo) / 2 - rows / 2) as f32 * self.row_h;
        self.clamp();
    }

    /// The time scroll bar's thumb on a bar `bar_w` points wide: its width, its offset from the bar's
    /// left edge, and the ticks one point of thumb travel scrolls. The thumb is at least 24 pt wide, and
    /// its travel spans the scrollable ticks; when the whole clip fits it neither moves nor scrolls.
    fn scroll_thumb(&self, bar_w: f32) -> (f32, f32, f64) {
        let w = (bar_w / self.x_zoom.max(1.0)).max(24.0).min(bar_w);
        let travel = bar_w - w;
        let max_left = (self.len() - self.visible_ticks()).max(0.0);
        if travel <= 0.0 || max_left <= 0.0 {
            return (w, 0.0, 0.0);
        }
        let off = (self.left_tick / max_left).clamp(0.0, 1.0) as f32 * travel;
        (w, off, max_left / f64::from(travel))
    }

    /// Show the whole clip, with the rows centred on `lo..=hi`.
    fn fit(&mut self, lo: i32, hi: i32) {
        self.x_zoom = 1.0;
        self.left_tick = 0.0;
        self.centre_rows(lo, hi);
    }

    fn to_json(self) -> Value {
        json!({
            "x_zoom": self.x_zoom,
            "max_x_zoom": self.max_x_zoom(),
            "row_height": self.row_h,
            "left_tick": self.left_tick,
            "scroll": self.scroll,
            "top_pitch": self.top_pitch(),
        })
    }
}

/// The lowest and highest pitch in `sequence`, or a middle range when it has no notes.
fn pitch_span(sequence: &soundcraft_midi::Sequence) -> (i32, i32) {
    let hi = sequence.notes.iter().map(|n| i32::from(n.pitch)).max().unwrap_or(72);
    let lo = sequence.notes.iter().map(|n| i32::from(n.pitch)).min().unwrap_or(48);
    (lo, hi)
}

/// The clip's length in ticks on the session's tempo map, at least 1.
fn clip_len_ticks(app: &SoundApp, clip: &soundcraft_model::Clip) -> i64 {
    let s = app.engine.session();
    let base = s.tempo.samples_to_ticks(clip.start, s.sample_rate);
    (s.tempo.samples_to_ticks(clip.end(), s.sample_rate) - base).max(1)
}

/// Point the view at clip `cid`, `len_ticks` long, in a roll of `size`: a clip the editor wasn't on
/// starts whole, with the rows centred on its notes.
fn sync_view(app: &mut SoundApp, cid: ClipId, sequence: &soundcraft_midi::Sequence, len_ticks: i64, size: Option<Vec2>) {
    let v = &mut app.midi.view;
    v.len_ticks = len_ticks;
    if let Some(size) = size {
        v.roll = size;
    }
    if app.midi.clip != Some(cid) {
        app.midi.switch_clip(cid);
        let (lo, hi) = pitch_span(sequence);
        app.midi.view.centre_rows(lo, hi);
    } else if let Some((lo, hi)) = app.midi.view.centre_on {
        app.midi.view.centre_rows(lo, hi);
    }
    app.midi.view.clamp();
}

/// A view command's parameters, read and checked before the view changes.
enum ViewRequest {
    Set { x_zoom: Option<f32>, row_h: Option<f32>, left: Option<f64>, scroll: Option<f32>, top: Option<f32> },
    Zoom { x: Option<f32>, y: Option<f32>, anchor_px: Option<f32>, anchor_y_px: Option<f32> },
    Fit,
    ZoomX(f32),
    ZoomY(f32),
}

#[derive(Debug, Clone)]
pub struct NoteDrag {
    pub index: usize,
    pub resize: bool,
    pub start: egui::Pos2,
    pub dx_ticks: i64,
    pub dy_semi: i64,
}

/// The MIDI clip being edited: the first selected MIDI clip, else a MIDI clip under the insertion
/// point on a selected track.
pub fn target_clip(app: &SoundApp) -> Option<ClipId> {
    let s = app.engine.session();
    for id in &s.edit.selected_clips {
        if let Some((_, c)) = s.find_clip(*id)
            && matches!(c.content, ClipContent::Midi { .. })
        {
            return Some(*id);
        }
    }
    let at = s.edit.selection.start;
    s.tracks
        .iter()
        .filter(|t| s.edit.selected_tracks.contains(&t.id) && t.kind.is_midi())
        .flat_map(|t| t.clips().iter())
        .find(|c| c.range().contains(at) || c.range().overlaps(&s.edit.selection))
        .or_else(|| s.tracks.iter().filter(|t| s.edit.selected_tracks.contains(&t.id) && t.kind.is_midi()).flat_map(|t| t.clips().iter()).next())
        .map(|c| c.id)
}

fn is_black(p: i32) -> bool {
    matches!(p.rem_euclid(12), 1 | 3 | 6 | 8 | 10)
}

/// The MIDI Editor's view commands, `ui.midi_*`; `None` for any other id. Each acts on the clip the
/// editor shows ([`target_clip`]) and returns the view: `x_zoom` (1 shows the whole clip), `max_x_zoom`,
/// `row_height`, `left_tick`, `scroll` and `top_pitch`.
pub fn command(app: &mut SoundApp, id: &str, p: &Value) -> Option<Result<Value, String>> {
    if !matches!(
        id,
        "ui.midi_view"
            | "ui.midi_zoom"
            | "ui.midi_fit"
            | "ui.midi_zoom_in"
            | "ui.midi_zoom_out"
            | "ui.midi_zoom_in_vertical"
            | "ui.midi_zoom_out_vertical"
    ) {
        return None;
    }
    Some(view_command(app, id, p))
}

fn view_command(app: &mut SoundApp, id: &str, p: &Value) -> Result<Value, String> {
    let Some(cid) = target_clip(app) else {
        return Err(format!("{id}: the MIDI Editor has no clip; select a MIDI clip or a MIDI track"));
    };
    let Some(clip) = app.engine.session().find_clip(cid).map(|(_, c)| c.clone()) else {
        return Err(format!("{id}: the MIDI Editor's clip is gone"));
    };
    let ClipContent::Midi { sequence } = &clip.content else {
        return Err(format!("{id}: the MIDI Editor's clip is not a MIDI clip"));
    };
    // Points and factors are f32 on screen: a value that doesn't fit one is refused, not saturated.
    let wide = |key: &str| -> Result<Option<f64>, String> {
        match p.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(v) => v.as_f64().filter(|x| x.is_finite()).map(Some).ok_or_else(|| format!("{id}: {key} must be a finite number")),
        }
    };
    let number = |key: &str| -> Result<Option<f32>, String> {
        match wide(key)? {
            Some(x) if !(x as f32).is_finite() => Err(format!("{id}: {key} is out of range")),
            x => Ok(x.map(|x| x as f32)),
        }
    };
    let positive = |key: &str| -> Result<Option<f32>, String> {
        match number(key)? {
            Some(x) if x <= 0.0 => Err(format!("{id}: {key} must be a positive number")),
            x => Ok(x),
        }
    };
    // Every parameter is checked before the view syncs to the clip, so a refused request changes nothing.
    let request = match id {
        "ui.midi_view" => ViewRequest::Set {
            x_zoom: positive("x_zoom")?,
            row_h: positive("row_height")?,
            left: wide("left_tick")?,
            scroll: number("scroll")?,
            top: number("top_pitch")?,
        },
        "ui.midi_zoom" => {
            ViewRequest::Zoom { x: positive("x")?, y: positive("y")?, anchor_px: number("anchor_px")?, anchor_y_px: number("anchor_y_px")? }
        }
        "ui.midi_fit" => ViewRequest::Fit,
        "ui.midi_zoom_in" => ViewRequest::ZoomX(2.0),
        "ui.midi_zoom_out" => ViewRequest::ZoomX(0.5),
        "ui.midi_zoom_in_vertical" => ViewRequest::ZoomY(ROW_STEP),
        _ => ViewRequest::ZoomY(1.0 / ROW_STEP),
    };
    let len_ticks = clip_len_ticks(app, &clip);
    sync_view(app, cid, sequence, len_ticks, None);
    let v = &mut app.midi.view;
    let (centre_x, centre_y) = (v.roll.x / 2.0, v.roll.y / 2.0);
    match request {
        ViewRequest::Set { x_zoom, row_h, left, scroll, top } => {
            if let Some(z) = x_zoom {
                v.zoom_x(z / v.x_zoom, centre_x);
            }
            if let Some(h) = row_h {
                v.zoom_y(h / v.row_h, centre_y);
            }
            if let Some(left) = left {
                v.left_tick = left;
            }
            if let Some(scroll) = scroll {
                v.scroll = scroll;
            }
            if let Some(top) = top {
                // Clamped first: far past either end, the product would overflow to infinity. The low end is
                // -1, not 0: a roll shorter than one row (one not drawn yet) scrolls a row past pitch 0.
                v.scroll = (127.0 - top.round().clamp(-1.0, 127.0)) * v.row_h;
            }
            if scroll.is_some() || top.is_some() {
                // An explicit scroll wins over centring the rows on the first draw.
                v.centre_on = None;
            }
            v.clamp();
        }
        ViewRequest::Zoom { x, y, anchor_px, anchor_y_px } => {
            if let Some(x) = x {
                v.zoom_x(x, anchor_px.unwrap_or(centre_x));
            }
            if let Some(y) = y {
                v.zoom_y(y, anchor_y_px.unwrap_or(centre_y));
            }
        }
        ViewRequest::Fit => {
            let (lo, hi) = pitch_span(sequence);
            v.fit(lo, hi);
        }
        ViewRequest::ZoomX(factor) => v.zoom_x(factor, centre_x),
        ViewRequest::ZoomY(factor) => v.zoom_y(factor, centre_y),
    }
    Ok(app.midi.view.to_json())
}

/// Draw the MIDI editor for the target clip, with an empty-state prompt that adds a clip on the selected MIDI track.
/// The piano roll's geometry: where it is drawn and how ticks and pitches map onto it.
#[derive(Clone, Copy)]
struct Roll<'a> {
    sequence: &'a soundcraft_midi::Sequence,
    roll: Rect,
    keys: Rect,
    vel: Rect,
    px_per_tick: f32,
    /// The first tick on screen.
    left_tick: f64,
    len_ticks: i64,
    scroll: f32,
    row_h: f32,
    grid_ticks: i64,
    rows: i32,
}

impl Roll<'_> {
    fn x_of(&self, tick: i64) -> f32 {
        self.roll.min.x + ((tick as f64 - self.left_tick) * f64::from(self.px_per_tick)) as f32
    }

    /// The tick at screen `x`.
    fn tick_at(&self, x: f32) -> f64 {
        self.left_tick + f64::from(x - self.roll.min.x) / f64::from(self.px_per_tick.max(f32::MIN_POSITIVE))
    }

    fn y_of(&self, pitch: i32) -> f32 {
        self.roll.min.y + (127 - pitch) as f32 * self.row_h - self.scroll
    }

    fn pitch_at(&self, y: f32) -> i32 {
        127 - ((y - self.roll.min.y + self.scroll) / self.row_h).floor() as i32
    }

    /// The note under `pos` and whether `pos` is on its resize edge.
    fn hit(&self, pos: egui::Pos2) -> Option<(usize, bool)> {
        self.sequence.notes.iter().enumerate().rev().find_map(|(i, n)| {
            let r = Rect::from_min_max(
                pos2(self.x_of(n.start), self.y_of(i32::from(n.pitch))),
                pos2(self.x_of(n.start + n.length).max(self.x_of(n.start) + 3.0), self.y_of(i32::from(n.pitch)) + self.row_h),
            );
            r.contains(pos).then_some((i, pos.x > r.max.x - 5.0))
        })
    }

    /// `tk` ticks, rounded to the grid.
    fn snap(&self, tk: f32) -> i64 {
        ((tk / self.grid_ticks as f32).round() as i64) * self.grid_ticks
    }
}

pub fn show(app: &mut SoundApp, ui: &mut Ui) {
    // Painter-only contents do not advance the layout. Claim the resized
    // space, including the empty state, so the dock keeps its chosen height.
    ui.take_available_space();
    let t = Tokens::current();
    let full = ui.max_rect();
    ui.painter().rect_filled(full, 0.0, t.panel_bg);
    let header = Rect::from_min_size(full.min, vec2(full.width(), 22.0));
    ui.painter().rect_filled(header, 0.0, t.panel_bg2);
    ui.painter().text(
        pos2(header.min.x + 8.0, header.center().y),
        Align2::LEFT_CENTER,
        crate::localization::text("MIDI EDITOR"),
        bold(11.5),
        t.header_text,
    );
    let Some(cid) = target_clip(app) else {
        empty_state(app, ui, full, header);
        return;
    };
    let Some((track, clip)) = app.engine.session().find_clip(cid).map(|(t, c)| (t, c.clone())) else { return };
    let ClipContent::Midi { sequence } = &clip.content else { return };
    let track_color = app.engine.session().track(track).map_or([120, 120, 200], |t| t.color);
    let grid_ticks = grid_ticks_of(app);
    let toolbar_left = midi_toolbar(app, ui, header, cid, grid_ticks);
    // The hint fills the header between the title and the toolbar. Where the editor is too narrow for all
    // of it, it ends in "…" and shows in full on hover.
    let hint = Rect::from_min_max(pos2(header.min.x + 110.0, header.min.y), pos2(toolbar_left - 8.0, header.max.y));
    if hint.width() > 24.0 {
        let cmd_key = if ui.ctx().os() == egui::os::OperatingSystem::Mac { "Cmd" } else { "Ctrl" };
        let text = format!(
            "{} · {} notes · {} selected · Pencil: add · drag: move/select · arrows: move · Delete: remove · {}+wheel, {}+[ ]: zoom · Alt+wheel: row height",
            clip.name,
            sequence.notes.len(),
            app.midi.selected.len(),
            cmd_key,
            cmd_key
        );
        let mut c = ui.new_child(egui::UiBuilder::new().max_rect(hint).layout(egui::Layout::left_to_right(egui::Align::Center)));
        c.add(egui::Label::new(egui::RichText::new(text).font(regular(11.0)).color(t.text_dim)).truncate().selectable(false));
    }
    let s = app.engine.session_arc();
    let len_ticks = clip_len_ticks(app, &clip);
    let foot = Rect::from_min_max(pos2(full.min.x, full.max.y - FOOT_H), full.max);
    let roll = Rect::from_min_max(pos2(full.min.x + KEY_W, header.max.y), pos2(full.max.x - 4.0 - ZOOM_W, foot.min.y - VEL_H - 4.0));
    let keys = Rect::from_min_max(pos2(full.min.x, roll.min.y), pos2(roll.min.x, roll.max.y));
    let vel = Rect::from_min_max(pos2(roll.min.x, roll.max.y + 4.0), pos2(roll.max.x, foot.min.y - 2.0));
    let zoom_strip = Rect::from_min_max(pos2(roll.max.x + 2.0, roll.min.y), pos2(full.max.x - 2.0, roll.max.y));
    // A clip the editor wasn't on starts whole, with the rows centred on its notes.
    sync_view(app, cid, sequence, len_ticks, Some(roll.size()));
    let g = roll_geometry(app, sequence, [roll, keys, vel], grid_ticks);
    scroll_and_zoom(app, ui, &g);
    let g = roll_geometry(app, sequence, [roll, keys, vel], grid_ticks);
    let painter = ui.painter().with_clip_rect(roll.union(keys));
    draw_roll_background(&painter, &g);
    // Notes, inside the roll only: scrolled along the clip, a note can start left of the keys' edge.
    let base = egui::Color32::from_rgb(track_color[0], track_color[1], track_color[2]);
    draw_notes(app, &ui.painter().with_clip_rect(roll), &g, base);
    note_pointer(app, ui, &g, cid, s.edit.tool == Tool::Pencil);
    note_keys(app, ui, &g, cid);
    velocity_lane(app, ui, &g, cid, base, full.min.x + 6.0);
    row_height_slider(app, ui, zoom_strip);
    footer(app, ui, foot, roll, cid);
}

/// The roll's geometry from the view as it stands: `[roll, keys, vel]` are the piano roll, the keys left
/// of it and the velocity lane under it.
fn roll_geometry<'a>(app: &SoundApp, sequence: &'a soundcraft_midi::Sequence, [roll, keys, vel]: [Rect; 3], grid_ticks: i64) -> Roll<'a> {
    let v = app.midi.view;
    let rows = (roll.height() / v.row_h).floor() as i32;
    Roll {
        sequence,
        roll,
        keys,
        vel,
        px_per_tick: v.px_per_tick(),
        left_tick: v.left_tick,
        len_ticks: v.len_ticks,
        scroll: v.scroll,
        row_h: v.row_h,
        grid_ticks,
        rows,
    }
}

/// The wheel and trackpad over the roll, its keys and the velocity lane: Cmd/Ctrl+wheel and pinch zoom
/// time, Alt+wheel zooms pitch, both around the pointer; otherwise the wheel scrolls the rows and a
/// sideways swipe (or Shift+wheel) moves along the clip.
fn scroll_and_zoom(app: &mut SoundApp, ui: &Ui, g: &Roll<'_>) {
    let area = g.roll.union(g.keys).union(g.vel);
    let Some(p) = ui.ctx().pointer_hover_pos().filter(|_| ui.rect_contains_pointer(area)) else { return };
    let (delta, zoom, alt) = ui.input(|i| (i.smooth_scroll_delta, i.zoom_delta(), i.modifiers.alt));
    let (anchor_px, anchor_y_px) = (p.x - g.roll.min.x, p.y - g.roll.min.y);
    if zoom != 1.0 {
        let _ = app.run("ui.midi_zoom", json!({"x": zoom, "anchor_px": anchor_px}));
    }
    if alt {
        if delta.y != 0.0 {
            let _ = app.run("ui.midi_zoom", json!({"y": (delta.y / 200.0).exp(), "anchor_y_px": anchor_y_px}));
        }
        return;
    }
    if delta != Vec2::ZERO {
        let v = app.midi.view;
        let left = v.left_tick - f64::from(delta.x) / f64::from(v.px_per_tick().max(f32::MIN_POSITIVE));
        let _ = app.run("ui.midi_view", json!({"left_tick": left, "scroll": v.scroll - delta.y}));
    }
}

/// The vertical zoom slider right of the roll: taller rows at the top.
fn row_height_slider(app: &mut SoundApp, ui: &mut Ui, strip: Rect) {
    let name = crate::localization::text("Vertical zoom");
    let mut h = app.midi.view.row_h;
    let mut c = ui.new_child(egui::UiBuilder::new().max_rect(strip).layout(egui::Layout::top_down(egui::Align::Center)));
    c.spacing_mut().slider_width = (strip.height() - 8.0).max(16.0);
    let r = c.add(egui::Slider::new(&mut h, MIN_ROW_H..=MAX_ROW_H).vertical().show_value(false)).on_hover_text(name);
    r.widget_info(|| egui::WidgetInfo::slider(true, f64::from(h), name));
    if r.changed() {
        let _ = app.run("ui.midi_view", json!({"row_height": h}));
    }
}

/// The footer: a scroll bar along the clip under the roll and the horizontal zoom slider at the right.
fn footer(app: &mut SoundApp, ui: &mut Ui, foot: Rect, roll: Rect, cid: ClipId) {
    let t = Tokens::current();
    ui.painter().rect_filled(foot, 0.0, t.panel_bg2);
    let name = crate::localization::text("Horizontal zoom");
    // Like the vertical slider, it has no visible label: its tooltip and accessible name say which axis.
    let slider =
        Rect::from_min_max(pos2((foot.max.x - 4.0 - ZOOM_W - 140.0).max(roll.min.x), foot.min.y), pos2(foot.max.x - 4.0 - ZOOM_W, foot.max.y));
    let v = app.midi.view;
    let mut z = v.x_zoom;
    let mut c = ui.new_child(egui::UiBuilder::new().max_rect(slider).layout(egui::Layout::left_to_right(egui::Align::Center)));
    c.spacing_mut().slider_width = slider.width();
    let r = c.add(egui::Slider::new(&mut z, 1.0..=v.max_x_zoom()).logarithmic(true).show_value(false)).on_hover_text(name);
    r.widget_info(|| egui::WidgetInfo::slider(true, f64::from(z), name));
    if r.changed() {
        let _ = app.run("ui.midi_view", json!({"x_zoom": z}));
    }
    // The scroll bar: its thumb is the part of the clip on screen. Drag the thumb, click either side of it
    // to page, or focus it (Tab) and use the arrows to step and Home / End to go to the clip's ends.
    let bar = Rect::from_min_max(pos2(roll.min.x, foot.min.y + 4.0), pos2(slider.min.x - 8.0, foot.max.y - 4.0));
    if bar.width() < 24.0 {
        return;
    }
    ui.painter().rect_filled(bar, 3.0, t.panel_bg);
    let (w, off, ticks_per_pt) = v.scroll_thumb(bar.width());
    let thumb = Rect::from_min_size(pos2(bar.min.x + off, bar.min.y), vec2(w, bar.height()));
    ui.painter().rect_filled(thumb, 3.0, t.text_dim);
    let resp = ui.interact(bar, ui.scope_id().with(("midi-time-scroll", cid.0)), Sense::click_and_drag());
    let percent = if v.x_zoom > 1.0 { v.left_tick / (v.len() - v.visible_ticks()) * 100.0 } else { 0.0 };
    resp.widget_info(|| egui::WidgetInfo {
        value: Some(percent),
        ..egui::WidgetInfo::labeled(egui::Role::ScrollBar, true, crate::localization::text("Time scroll"))
    });
    let page = v.visible_ticks();
    let mut to = None;
    if resp.dragged() {
        to = Some(v.left_tick + f64::from(resp.drag_delta().x) * ticks_per_pt);
    } else if resp.clicked()
        && let Some(p) = resp.interact_pointer_pos()
    {
        if p.x < thumb.min.x {
            to = Some(v.left_tick - page);
        } else if p.x > thumb.max.x {
            to = Some(v.left_tick + page);
        }
    }
    if resp.has_focus() {
        ui.memory_mut(|m| m.set_focus_lock_filter(resp.id, egui::EventFilter { horizontal_arrows: true, ..Default::default() }));
        ui.painter().rect_stroke(bar.expand(1.0), 3.0, ui.visuals().selection.stroke, StrokeKind::Outside);
        let (left, right, home, end) = ui.input(|i| {
            (i.key_pressed(egui::Key::ArrowLeft), i.key_pressed(egui::Key::ArrowRight), i.key_pressed(egui::Key::Home), i.key_pressed(egui::Key::End))
        });
        if left || right {
            to = Some(v.left_tick + if left { -page / 8.0 } else { page / 8.0 });
        } else if home || end {
            to = Some(if home { 0.0 } else { v.len() });
        }
    }
    if let Some(left) = to {
        let _ = app.run("ui.midi_view", json!({"left_tick": left}));
    }
}

/// The empty state: a prompt that adds a clip on the selected MIDI track when clicked.
fn empty_state(app: &mut SoundApp, ui: &mut Ui, full: Rect, header: Rect) {
    let t = Tokens::current();
    let track = {
        let s = app.engine.session();
        s.tracks.iter().find(|t| t.kind.is_midi() && s.edit.selected_tracks.contains(&t.id)).map(|t| (t.id, t.name.clone()))
    };
    let msg = match &track {
        Some((_, name)) => crate::localized_format!("Click to add a MIDI clip to {name} at the insertion point.", name = name),
        None => crate::localization::text("Select a MIDI clip (or a MIDI track) to edit its notes.").into(),
    };
    ui.painter().text(full.center(), Align2::CENTER_CENTER, msg, regular(13.0), t.text_dim);
    let body = Rect::from_min_max(pos2(full.min.x, header.max.y), full.max);
    if let Some((id, _)) = track
        && ui.interact(body, ui.scope_id().with("new_clip"), Sense::click()).clicked()
    {
        let sel = app.engine.session().edit.selection;
        if let Ok(v) = app.run("midi.new_clip", json!({"track": id.0, "start": sel.start, "end": sel.end})) {
            let _ = app.run("edit.select", json!({"clips": [v["clip"]]}));
        }
    }
}

/// The grid step in ticks, from the Edit window's grid value.
fn grid_ticks_of(app: &SoundApp) -> i64 {
    match app.engine.session().edit.grid {
        soundcraft_time::GridValue::Note { value, dotted, triplet } => {
            let mut g = value.ticks();
            if dotted {
                g = g * 3 / 2;
            }
            if triplet {
                g = g * 2 / 3;
            }
            g.max(1)
        }
        _ => TICKS_PER_QUARTER / 4,
    }
}

/// The header toolbar: whole-clip MIDI operations. Returns its left edge.
fn midi_toolbar(app: &mut SoundApp, ui: &mut Ui, header: Rect, cid: ClipId, grid_ticks: i64) -> f32 {
    // Header toolbar: whole-clip MIDI operations.
    let bar = Rect::from_min_max(pos2(header.max.x - 370.0, header.min.y + 1.0), pos2(header.max.x - 6.0, header.max.y - 1.0));
    let mut tb = ui.new_child(egui::UiBuilder::new().max_rect(bar).layout(egui::Layout::right_to_left(egui::Align::Center)));
    tb.spacing_mut().item_spacing.x = 4.0;
    let mut op: Option<(&str, serde_json::Value)> = None;
    if tb.small_button(crate::localization::text("Legato")).clicked() {
        op = Some(("event.change_duration", json!({"legato": 0})));
    }
    if tb.small_button(crate::localization::text("Vel −10")).clicked() {
        op = Some(("event.change_velocity", json!({"add": -10})));
    }
    if tb.small_button(crate::localization::text("Vel +10")).clicked() {
        op = Some(("event.change_velocity", json!({"add": 10})));
    }
    if tb.small_button(crate::localization::text("Quantize")).on_hover_text(crate::localization::text("Quantize to the grid")).clicked() {
        op = Some(("event.quantize", json!({"grid": grid_ticks, "strength": 100})));
    }
    if tb.small_button(crate::localization::text("Fit")).on_hover_text(crate::localization::text("Show the whole clip")).clicked() {
        let _ = app.run("ui.midi_fit", json!({}));
    }
    if let Some((id, mut p)) = op {
        p["clips"] = json!([cid.0]);
        let _ = app.run(id, p);
    }
    tb.min_rect().left()
}

/// Background rows, piano keys and the grid.
fn draw_roll_background(painter: &egui::Painter, g: &Roll<'_>) {
    let Roll { roll, keys, px_per_tick, len_ticks, grid_ticks, rows, row_h, left_tick, .. } = *g;
    // Background rows and keys.
    let top = g.pitch_at(roll.min.y);
    for r in 0..=rows + 1 {
        let pitch = top - r;
        let y = g.y_of(pitch);
        let row = Rect::from_min_size(pos2(roll.min.x, y), vec2(roll.width(), row_h));
        painter.rect_filled(row, 0.0, if is_black(pitch) { Color32::from_rgb(30, 30, 32) } else { Color32::from_rgb(40, 40, 42) });
        let key = Rect::from_min_size(pos2(keys.min.x, y), vec2(KEY_W - 2.0, row_h - 1.0));
        painter.rect_filled(key, 1.0, if is_black(pitch) { Color32::from_rgb(20, 20, 20) } else { Color32::from_rgb(225, 225, 225) });
        if pitch.rem_euclid(12) == 0 && (0..=127).contains(&pitch) {
            // Rows too short for the label still show the octave line.
            if row_h >= 7.0 {
                painter.text(
                    pos2(key.max.x - 3.0, key.center().y),
                    Align2::RIGHT_CENTER,
                    soundcraft_midi::note_name(pitch as u8),
                    regular((row_h - 1.0).min(11.0)),
                    Color32::from_rgb(40, 40, 40),
                );
            }
            painter.line_segment([pos2(roll.min.x, y + row_h), pos2(roll.max.x, y + row_h)], Stroke::new(1.0, Color32::from_rgb(64, 64, 68)));
        }
    }
    // Grid: the lines on screen only, clipped to the roll. Scrolled along the clip, the first line is the
    // grid step at or before `left_tick`, left of the roll's edge, and must not cross the keys.
    let painter = painter.with_clip_rect(roll);
    let step = grid_stride(grid_ticks, px_per_tick);
    let last = (left_tick + f64::from(roll.width()) / f64::from(px_per_tick.max(f32::MIN_POSITIVE))).ceil().min(len_ticks as f64) as i64;
    let mut tick = (left_tick.max(0.0) as i64 / step) * step;
    while tick <= last {
        let bar = tick % (TICKS_PER_QUARTER * 4) == 0;
        let x = g.x_of(tick);
        painter.line_segment(
            [pos2(x, roll.min.y), pos2(x, roll.max.y)],
            Stroke::new(1.0, if bar { Color32::from_rgb(80, 80, 86) } else { Color32::from_rgb(50, 50, 54) }),
        );
        tick = tick.saturating_add(step);
    }
}

/// Closest lines the grid draws, in points.
const MIN_GRID_PX: f32 = 4.0;

/// Ticks between grid lines: the grid when its lines are more than [`MIN_GRID_PX`] apart, else
/// as few common multiples of the grid and a bar as keep that spacing (so every line is a snap
/// position and falls on a bar). The lines drawn are then bounded by the roll's width, however long
/// the clip, instead of by its length.
fn grid_stride(grid_ticks: i64, px_per_tick: f32) -> i64 {
    let bar_ticks = TICKS_PER_QUARTER * 4;
    if grid_ticks as f32 * px_per_tick > MIN_GRID_PX {
        return grid_ticks.max(1);
    }
    let grid = grid_ticks.max(1);
    let (mut a, mut b) = (grid, bar_ticks);
    while b != 0 {
        (a, b) = (b, a % b);
    }
    let common = (grid / a).saturating_mul(bar_ticks);
    // `as` saturates a huge or NaN quotient; a zero `px_per_tick` gives one common multiple.
    let n = (MIN_GRID_PX / (common as f32 * px_per_tick)).ceil().max(1.0) as i64;
    common.saturating_mul(n)
}

/// The notes, with a drag in progress applied.
fn draw_notes(app: &SoundApp, painter: &egui::Painter, g: &Roll<'_>, base: Color32) {
    let Roll { sequence, grid_ticks, .. } = *g;
    // Notes.
    let drag = app.midi.drag.clone();
    // Short rows give the whole row to the note, so its colour still shows inside the outline.
    let inset = if g.row_h >= 7.0 { 1.0 } else { 0.0 };
    for (i, n) in sequence.notes.iter().enumerate() {
        let (mut st, mut ln, mut p) = (n.start, n.length, i32::from(n.pitch));
        if let Some(d) = &drag
            && (d.index == i || (!d.resize && app.midi.selected.contains(&i) && app.midi.selected.contains(&d.index)))
        {
            if d.resize {
                if d.index == i {
                    ln = (ln + d.dx_ticks).max(grid_ticks.min(ln).max(1));
                }
            } else {
                st = (st + d.dx_ticks).max(0);
                p = (p + d.dy_semi as i32).clamp(0, 127);
            }
        }
        let r = Rect::from_min_max(pos2(g.x_of(st), g.y_of(p) + inset), pos2(g.x_of(st + ln).max(g.x_of(st) + 3.0), g.y_of(p) + g.row_h - inset));
        let sel = app.midi.selected.contains(&i);
        let k = 0.45 + 0.55 * f32::from(n.velocity) / 127.0;
        let fill = if sel {
            Color32::WHITE
        } else {
            Color32::from_rgb((f32::from(base.r()) * k) as u8, (f32::from(base.g()) * k) as u8, (f32::from(base.b()) * k) as u8)
        };
        painter.rect(r, 2.0, fill, Stroke::new(1.0, Color32::BLACK), StrokeKind::Inside);
    }
}

/// Pointer interaction on the roll: note and band selection, drags and clicks.
fn note_pointer(app: &mut SoundApp, ui: &mut Ui, g: &Roll<'_>, cid: ClipId, pencil: bool) {
    let Roll { sequence, roll, px_per_tick, grid_ticks, .. } = *g;
    // Interaction.
    let resp = ui.interact(roll, ui.scope_id().with(("roll", cid.0)), Sense::click_and_drag());
    if resp.drag_started()
        && let Some(p) = resp.interact_pointer_pos()
    {
        if let Some((i, edge)) = g.hit(p) {
            if !app.midi.selected.contains(&i) {
                app.midi.selected = vec![i];
            }
            app.midi.drag = Some(NoteDrag { index: i, resize: edge, start: p, dx_ticks: 0, dy_semi: 0 });
        } else {
            app.midi.band = Some(p);
        }
    }
    // Rubber-band selection on empty space.
    if let (Some(a), Some(b)) = (app.midi.band, ui.ctx().pointer_latest_pos()) {
        let band = Rect::from_two_pos(a, b);
        ui.painter().rect(
            band,
            0.0,
            Color32::from_rgba_unmultiplied(120, 170, 255, 40),
            Stroke::new(1.0, Color32::from_rgb(120, 170, 255)),
            StrokeKind::Inside,
        );
        if resp.drag_stopped() {
            app.midi.selected = sequence
                .notes
                .iter()
                .enumerate()
                .filter(|(_, n)| {
                    let r = Rect::from_min_max(
                        pos2(g.x_of(n.start), g.y_of(i32::from(n.pitch))),
                        pos2(g.x_of(n.start + n.length), g.y_of(i32::from(n.pitch)) + g.row_h),
                    );
                    r.intersects(band)
                })
                .map(|(i, _)| i)
                .collect();
            app.midi.band = None;
        }
    }
    if resp.dragged()
        && let (Some(d), Some(p)) = (&mut app.midi.drag, resp.interact_pointer_pos())
    {
        d.dx_ticks = g.snap((p.x - d.start.x) / px_per_tick);
        d.dy_semi = -((p.y - d.start.y) / g.row_h).round() as i64;
    }
    if resp.drag_stopped()
        && let Some(d) = app.midi.drag.take()
    {
        if d.resize {
            if let Some(n) = sequence.notes.get(d.index) {
                let _ = app.run("midi.note_edit", json!({"clip": cid.0, "index": d.index, "length_ticks": (n.length + d.dx_ticks).max(1)}));
            }
        } else if d.dx_ticks != 0 || d.dy_semi != 0 {
            let _ = app.run("midi.notes_move", json!({"clip": cid.0, "indices": app.midi.selected, "ticks": d.dx_ticks, "semitones": d.dy_semi}));
            app.midi.selected.clear();
        }
    }
    if resp.clicked()
        && let Some(p) = resp.interact_pointer_pos()
    {
        match g.hit(p) {
            Some((i, _)) => {
                if ui.input(|x| x.modifiers.shift) {
                    if !app.midi.selected.contains(&i) {
                        app.midi.selected.push(i);
                    }
                } else {
                    app.midi.selected = vec![i];
                }
                // Audition on the instrument would go here (needs a live MIDI input path).
            }
            None if pencil => {
                let pitch = g.pitch_at(p.y).clamp(0, 127);
                let start = (g.tick_at(p.x).max(0.0) as i64 / grid_ticks) * grid_ticks;
                let _ = app.run(
                    "midi.note_add",
                    json!({"clip": cid.0, "pitch": pitch, "start_ticks": start.max(0), "length_ticks": grid_ticks, "velocity": 100}),
                );
                app.midi.selected.clear();
            }
            None => app.midi.selected.clear(),
        }
    }
}

/// Keyboard: select all, move and delete notes.
fn note_keys(app: &mut SoundApp, ui: &mut Ui, g: &Roll<'_>, cid: ClipId) {
    let Roll { sequence, roll, grid_ticks, .. } = *g;
    // Keyboard: Cmd+A select all; arrows transpose (Shift = octave) and move by the grid.
    if ui.rect_contains_pointer(roll) && !crate::framework::widget_has_keyboard(ui.ctx()) {
        let (all, up, down, left, right, shift) = ui.input(|i| {
            let arrows = !i.modifiers.alt && !i.modifiers.command && !i.modifiers.ctrl;
            (
                i.modifiers.command && i.key_pressed(egui::Key::A),
                arrows && i.key_pressed(egui::Key::ArrowUp),
                arrows && i.key_pressed(egui::Key::ArrowDown),
                arrows && !i.modifiers.shift && i.key_pressed(egui::Key::ArrowLeft),
                arrows && !i.modifiers.shift && i.key_pressed(egui::Key::ArrowRight),
                i.modifiers.shift,
            )
        });
        if all {
            app.midi.selected = (0..sequence.notes.len()).collect();
        }
        let semi = if up {
            1
        } else if down {
            -1
        } else {
            0
        } * if shift { 12 } else { 1 };
        let ticks = if right {
            grid_ticks
        } else if left {
            -grid_ticks
        } else {
            0
        };
        if (semi != 0 || ticks != 0) && !app.midi.selected.is_empty() {
            let moved = app.run("midi.notes_move", json!({"clip": cid.0, "indices": app.midi.selected, "ticks": ticks, "semitones": semi}));
            // The engine re-sorts the notes: follow the moved ones to their new indices, so the
            // selection never points at other notes and the arrows can keep nudging it.
            app.midi.selected = moved.ok().and_then(|v| serde_json::from_value(v["indices"].clone()).ok()).unwrap_or_default();
        }
    }
    if !app.midi.selected.is_empty()
        && !crate::framework::widget_has_keyboard(ui.ctx())
        && ui.input(|i| i.key_pressed(egui::Key::Delete) || i.key_pressed(egui::Key::Backspace))
    {
        let _ = app.run("midi.note_delete", json!({"clip": cid.0, "indices": app.midi.selected}));
        app.midi.selected.clear();
    }
}

/// The velocity lane under the roll.
fn velocity_lane(app: &mut SoundApp, ui: &mut Ui, g: &Roll<'_>, cid: ClipId, base: Color32, label_x: f32) {
    let Roll { sequence, vel, .. } = *g;
    let t = Tokens::current();
    // Velocity lane.
    ui.painter().rect_filled(vel, 0.0, Color32::from_rgb(28, 28, 30));
    ui.painter().text(pos2(label_x, vel.center().y), Align2::LEFT_CENTER, crate::localization::text("Velocity"), regular(10.0), t.text_dim);
    let vresp = ui.interact(vel, ui.scope_id().with(("vel", cid.0)), Sense::click_and_drag());
    let painter = ui.painter().with_clip_rect(vel);
    for (i, n) in sequence.notes.iter().enumerate() {
        let x = g.x_of(n.start);
        if x < vel.min.x - 4.0 || x > vel.max.x + 4.0 {
            continue;
        }
        let h = (vel.height() - 4.0) * f32::from(n.velocity) / 127.0;
        let col = if app.midi.selected.contains(&i) { Color32::WHITE } else { base };
        painter.line_segment([pos2(x + 1.0, vel.max.y - 2.0), pos2(x + 1.0, vel.max.y - 2.0 - h)], Stroke::new(3.0, col));
        painter.circle_filled(pos2(x + 1.0, vel.max.y - 2.0 - h), 2.5, col);
    }
    if (vresp.clicked() || vresp.dragged())
        && let Some(p) = vresp.interact_pointer_pos()
        && let Some((i, n)) = sequence.notes.iter().enumerate().min_by_key(|(_, n)| ((g.x_of(n.start) - p.x).abs() * 10.0) as i64)
        && (g.x_of(n.start) - p.x).abs() < 8.0
    {
        let v = (((vel.max.y - 2.0 - p.y) / (vel.height() - 4.0)) * 127.0).round().clamp(1.0, 127.0) as i64;
        let _ = app.engine.execute_merged("midi.note_edit", &json!({"clip": cid.0, "index": i, "velocity": v}), &format!("vel:{}", cid.0));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grid_lines_are_bounded_by_the_roll_width_not_the_clip_length() {
        let sixteenth = TICKS_PER_QUARTER / 4;
        // A 1000 pt roll showing a 4-bar clip: every sixteenth is 16 pt apart and drawn.
        assert_eq!(grid_stride(sixteenth, 1000.0 / (16.0 * TICKS_PER_QUARTER as f32)), sixteenth);
        // The same roll over a clip a billion ticks long: at most a line every 4 pt.
        let (len, px_per_tick) = (1_000_000_000i64, 1000.0 / 1_000_000_000.0f32);
        let step = grid_stride(sixteenth, px_per_tick);
        assert_eq!(step % (TICKS_PER_QUARTER * 4), 0, "lines fall on bars");
        assert!((len / step) <= 251, "{} lines", len / step);
        // a dotted quarter grid (1440 ticks): every line is also a grid position
        let dotted = TICKS_PER_QUARTER * 3 / 2;
        let step = grid_stride(dotted, px_per_tick);
        assert_eq!((step % dotted, step % (TICKS_PER_QUARTER * 4)), (0, 0), "lines are snap positions on bars: {step}");
        assert!((len / step) <= 251, "{} lines", len / step);
        assert!(grid_stride(0, 0.0) >= TICKS_PER_QUARTER * 4, "a zero grid or width still advances");
    }

    /// A 16-quarter clip in a 1000 x 300 pt roll.
    fn view() -> MidiView {
        MidiView { roll: vec2(1000.0, 300.0), len_ticks: 16 * TICKS_PER_QUARTER, ..Default::default() }
    }

    #[test]
    fn time_zoom_keeps_the_tick_under_the_anchor() {
        let mut v = view();
        for (factor, anchor) in [(4.0, 500.0), (2.0, 250.0), (0.5, 750.0), (3.0, 0.0), (0.25, 1000.0)] {
            let at = |v: &MidiView| v.left_tick + f64::from(anchor) / f64::from(v.px_per_tick());
            let before = at(&v);
            let zoom = v.x_zoom;
            v.zoom_x(factor, anchor);
            assert!(v.x_zoom != zoom, "zoomed by {factor}");
            assert!((at(&v) - before).abs() < 1.0, "zoom {factor} at {anchor} moved the tick under it from {before} to {}", at(&v));
        }
    }

    #[test]
    fn time_zoom_stays_between_the_whole_clip_and_the_closest_zoom() {
        let mut v = view();
        v.zoom_x(8.0, 600.0);
        for _ in 0..40 {
            v.zoom_x(0.5, 600.0);
        }
        assert!(v.left_tick == 0.0 && v.visible_ticks() >= v.len(), "zoomed out past the whole clip: {v:?}");
        for _ in 0..80 {
            v.zoom_x(2.0, 600.0);
        }
        let quarter_px = v.px_per_tick() * TICKS_PER_QUARTER as f32;
        assert!(quarter_px <= MAX_PX_PER_QUARTER * 1.001, "a quarter note is {quarter_px} pt wide");
        assert!(v.left_tick + v.visible_ticks() <= v.len() + 1e-6, "the view runs past the clip's end: {v:?}");
    }

    #[test]
    fn pitch_zoom_keeps_the_row_under_the_anchor_and_stays_in_range() {
        let mut v = view();
        v.centre_rows(60, 72);
        for (factor, anchor) in [(2.0, 150.0), (1.5, 40.0), (0.5, 280.0)] {
            let at = |v: &MidiView| (v.scroll + anchor) / v.row_h;
            let before = at(&v);
            v.zoom_y(factor, anchor);
            assert!((at(&v) - before).abs() < 0.01, "zoom {factor} at {anchor} moved the row under it");
        }
        for factor in [100.0, 0.01] {
            v.zoom_y(factor, 150.0);
            assert!((MIN_ROW_H..=MAX_ROW_H).contains(&v.row_h), "row height {}", v.row_h);
            assert!(v.scroll >= 0.0 && v.scroll <= 128.0 * v.row_h - v.roll.y, "scrolled past the rows: {v:?}");
        }
    }

    #[test]
    fn the_scroll_thumb_reaches_the_bar_end_only_at_the_clip_end() {
        // Zoomed in far enough that the thumb is wider than its share of the bar.
        let bar_w = 240.0;
        let mut v = MidiView { x_zoom: 20.0, ..view() };
        let (w, _, ticks_per_pt) = v.scroll_thumb(bar_w);
        assert!(w > bar_w / v.x_zoom, "the thumb is held at its minimum width");
        let max_left = v.len() - v.visible_ticks();
        v.left_tick = max_left * 0.95;
        let (_, off, _) = v.scroll_thumb(bar_w);
        assert!(off + w < bar_w, "the thumb is at the bar's end before the view is at the clip's end");
        v.left_tick = max_left;
        let (_, off, _) = v.scroll_thumb(bar_w);
        assert!((off + w - bar_w).abs() < 0.01, "at the clip's end the thumb is at the bar's end");
        assert!((f64::from(bar_w - w) * ticks_per_pt - max_left).abs() < 1.0, "dragging the thumb across its travel scrolls the whole clip");
        let whole = MidiView { x_zoom: 1.0, ..view() };
        assert_eq!(whole.scroll_thumb(bar_w), (bar_w, 0.0, 0.0), "a fitted clip fills the bar and does not scroll");
    }

    #[test]
    fn bad_zoom_factors_leave_the_view_alone() {
        let mut v = view();
        v.zoom_x(4.0, 300.0);
        let before = v;
        for bad in [f32::NAN, f32::INFINITY, 0.0, -2.0] {
            v.zoom_x(bad, 300.0);
            v.zoom_y(bad, 100.0);
            v.zoom_x(2.0, f32::NAN);
            assert_eq!(v, before, "{bad}");
        }
    }

    #[test]
    fn switching_clip_drops_selection_and_gestures() {
        let mut st = MidiEditorState { selected: vec![0, 2], clip: Some(ClipId(1)), band: Some(pos2(1.0, 2.0)), view: view(), ..Default::default() };
        st.view.zoom_x(4.0, 500.0);
        st.switch_clip(ClipId(1));
        assert_eq!(st.selected, vec![0, 2]);
        assert!(st.view.x_zoom > 1.0, "the same clip keeps its zoom");
        st.switch_clip(ClipId(2));
        assert!(st.selected.is_empty());
        assert!(st.view.x_zoom == 1.0 && st.view.left_tick == 0.0, "another clip starts whole");
        assert!(st.drag.is_none() && st.band.is_none());
        assert_eq!(st.clip, Some(ClipId(2)));
    }
}
