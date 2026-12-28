//! The Pedalboard window: a track's inserts as boxes in rows, in the order the sound goes through them, each with its
//! name, a switch and its main knobs. Add puts a capture after the last one with the effect that plays it.
//! A box is dragged to another place, or moved with the buttons below it. The window is
//! another view of Inserts A to J: all of it goes through the insert commands, so a session needs no pedalboard.

use super::captures;
use super::plugins::{ParamAt, edit_param};
use crate::SoundApp;
use crate::knob::Knob;
use crate::localization::text;
use crate::theme::{Tokens, bold, mono, regular};
use crate::widgets::{focus_ring_colors, rounded_vgradient, shade};
use egui::{Align2, Color32, CornerRadius, Rect, Sense, Shape, Stroke, StrokeKind, Ui, pos2, vec2};
use serde_json::json;
use soundcraft_dsp::{ParamInfo, PluginInfo, Taper, Unit};
use soundcraft_model::{Insert, TrackId};
use std::collections::BTreeMap;

const BOX_WIDTH: f32 = 168.0;
/// An amp is wide: its knobs stand in one line, and its grille or speakers have the room below them.
const AMP_WIDTH: f32 = 270.0;
const BOX_HEIGHT: f32 = 278.0;
/// Between two boxes, with the arrow from one to the next.
const GAP: f32 = 25.0;
const KNOB: egui::Vec2 = vec2(46.0, 72.0);
/// Knobs on a box: two rows. The plugin's own window has the rest.
const MOST_KNOBS: usize = 6;

/// What the list below the board does with a capture that is chosen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Choose {
    /// Puts it after the last effect.
    Add,
    /// Puts it in the place of the effect in this slot.
    Replace(usize),
}

/// Drag-and-drop payload: a box of the board, as it was when it was picked up.
struct BoxDrag {
    document: u64,
    track: TrackId,
    slot: usize,
    plugin: String,
    preset: String,
}

/// What the window remembers while the app runs.
#[derive(Default)]
pub(crate) struct Pedalboard {
    /// The track chosen in the window, else the selected one.
    track: Option<TrackId>,
    choosing: Option<Choose>,
    /// What the list was opened for.
    chosen_for: Option<ChosenFor>,
}

/// The document and track whose board the list of captures was opened on, and the effect to replace.
#[derive(Clone, Debug, PartialEq)]
struct ChosenFor {
    document: u64,
    track: TrackId,
    effect: Option<Effect>,
    /// The knobs of that effect and of those that are alike, by slot: only they tell which is which.
    alike: Alike,
}

/// An effect as its slot holds it, whatever its knobs say.
type Effect = (String, String, Option<soundcraft_model::SourceId>);

fn effect_of(ins: &Insert) -> Effect {
    (ins.plugin.clone(), ins.preset.clone(), ins.sample)
}

type Alike = BTreeMap<usize, BTreeMap<String, f32>>;

fn alike(effect: Option<&Effect>, inserts: &[(usize, Insert)]) -> Alike {
    let same = inserts.iter().filter(|(_, ins)| effect == Some(&effect_of(ins)));
    same.map(|(slot, ins)| (*slot, ins.params.clone())).collect()
}

impl Pedalboard {
    /// Follows the effect that is to be replaced to another slot, and gives up when it is gone, or when the board shows
    /// another track or document: the slot holds somebody else's effect then.
    fn follow(&mut self, document: u64, track: TrackId, inserts: &[(usize, Insert)]) {
        let Some(choose) = self.choosing else {
            self.chosen_for = None;
            return;
        };
        let in_slot = |at: usize| inserts.iter().find(|(slot, _)| *slot == at).map(|(_, ins)| effect_of(ins));
        let mut now = ChosenFor { document, track, effect: None, alike: Alike::new() };
        if let Choose::Replace(at) = choose {
            now.effect = in_slot(at);
            if let Some(was) = self.chosen_for.as_ref().and_then(|was| was.effect.clone())
                && now.effect.as_ref() != Some(&was)
            {
                let mut same = inserts.iter().filter(|(_, ins)| effect_of(ins) == was);
                if let Some((moved, ins)) = same.next() {
                    // (of two that are alike, nothing tells which one moved)
                    self.choosing = same.next().is_none().then_some(Choose::Replace(*moved));
                    now.effect = Some(effect_of(ins));
                } else if now.effect.as_ref().is_none_or(|(plugin, ..)| *plugin != was.0) {
                    // (another preset or capture in the same plugin, as after Undo, is still that effect)
                    self.choosing = None;
                }
            }
            now.alike = alike(now.effect.as_ref(), inserts);
            // Two that are alike may have changed places: each has the knobs that the other one had.
            if self.choosing == Some(Choose::Replace(at))
                && let Some(was) = &self.chosen_for
                && let (Some(old), Some(new)) = (was.alike.get(&at), now.alike.get(&at))
                && old != new
                && let Some((moved, _)) = was.alike.iter().find(|(slot, knobs)| *knobs == new && now.alike.get(slot) == Some(old))
            {
                self.choosing = Some(Choose::Replace(*moved));
            }
            if now.effect.is_none() {
                self.choosing = None;
            }
        }
        let elsewhere = |was: &ChosenFor| was.document != document || was.track != track && matches!(choose, Choose::Replace(_));
        if self.chosen_for.as_ref().is_some_and(elsewhere) {
            self.choosing = None;
        }
        self.chosen_for = self.choosing.map(|_| now);
    }
}

pub(super) fn show(app: &mut SoundApp, ctx: &egui::Context) {
    let mut open = app.ui.show_pedalboard;
    super::windows::win(ctx, &mut open, "Pedalboard", vec2(980.0, 420.0), |ui| {
        let Some(tid) = track_row(app, ui) else {
            ui.label(text("Select a track to see its effects"));
            return;
        };
        let inserts: Vec<(usize, Insert)> = app
            .engine
            .session()
            .track(tid)
            .map(|t| t.mixer.inserts.iter().enumerate().filter_map(|(slot, i)| Some((slot, i.clone()?))).collect())
            .unwrap_or_default();
        app.captures.follow(ctx);
        app.pedalboard.follow(app.doc_epoch, tid, &inserts);
        ui.horizontal(|ui| add_buttons(app, ui, tid, &inserts));
        // A full row goes on in the next one. More rows than the screen has room for scroll, above the list if it is there.
        let below = if app.pedalboard.choosing.is_some() { 480.0 } else { 160.0 };
        let height = (ctx.content_rect().height() - below).max(BOX_HEIGHT + 60.0);
        egui::ScrollArea::vertical().id_salt("board").max_height(height).min_scrolled_height(height).auto_shrink([false, true]).show(ui, |ui| {
            let drawn: Vec<_> = inserts.iter().map(|(slot, ins)| drawn_as(app, ctx, tid, *slot, ins)).collect();
            let room = ui.available_width();
            let mut boxes = Vec::with_capacity(inserts.len());
            let mut all = inserts.iter().zip(drawn).enumerate().peekable();
            while all.peek().is_some() {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    let mut used = 0.0;
                    while let Some((n, ((slot, ins), drawn))) = all.next_if(|(_, (_, d))| used == 0.0 || used + GAP + d.look.width() <= room) {
                        if used > 0.0 {
                            let (r, _) = ui.allocate_exact_size(vec2(GAP, 28.0), Sense::hover());
                            ui.painter().text(r.center(), Align2::CENTER_CENTER, "›", bold(20.0), Tokens::current().text_dim);
                            used += GAP;
                        }
                        used += drawn.look.width();
                        let near = [n.checked_sub(1).and_then(|n| inserts.get(n)), inserts.get(n + 1)].map(|i| i.map(|(slot, _)| *slot));
                        boxes.push(ui.push_id(("effect", tid.0, *slot), |ui| effect(app, ui, (tid, *slot), ins, near, &drawn)).inner);
                    }
                });
            }
            drop_box(app, ui, tid, &inserts, &boxes);
        });
        chooser(app, ui, tid, &inserts);
    });
    app.ui.show_pedalboard = open;
}

/// The track the window shows, and the box that chooses it.
fn track_row(app: &mut SoundApp, ui: &mut Ui) -> Option<TrackId> {
    let session = app.engine.session();
    let chosen = app.pedalboard.track.filter(|t| session.track(*t).is_some());
    let shown = chosen.or_else(|| session.edit.selected_tracks.first().copied());
    let tracks: Vec<(TrackId, String)> = session.tracks.iter().map(|t| (t.id, t.name.clone())).collect();
    let name = |t: TrackId| tracks.iter().find(|(id, _)| *id == t).map_or("", |(_, name)| name.as_str());
    let mut choice = chosen;
    ui.horizontal(|ui| {
        let label = ui.label(text("Track"));
        let combo = egui::ComboBox::from_id_salt("pedalboard_track").selected_text(shown.map_or("", name)).show_ui(ui, |ui| {
            ui.selectable_value(&mut choice, None, text("Selected Track"));
            for (id, name) in &tracks {
                ui.selectable_value(&mut choice, Some(*id), name);
            }
        });
        combo.response.labelled_by(label.id);
    });
    if choice != chosen {
        // What was being replaced is another track's.
        app.pedalboard.choosing = None;
    }
    app.pedalboard.track = choice;
    choice.or(shown)
}

/// What an effect is drawn as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Look {
    /// A box with a foot switch.
    Pedal,
    /// A panel of knobs over a grille.
    Amp,
    /// An amp and its speakers in one: a panel of knobs over the speakers.
    Combo,
    /// Speakers alone.
    Cabinet,
    /// A plain box, for an effect that is no piece of a guitar rig.
    Plain,
}

impl Look {
    fn width(self) -> f32 {
        if matches!(self, Look::Amp | Look::Combo) { AMP_WIDTH } else { BOX_WIDTH }
    }
}

/// How one effect is drawn, and the capture it plays when that is known.
struct Drawn {
    look: Look,
    color: [u8; 3],
    capture: Option<soundcraft_engine::cmd::captures::Capture>,
}

fn drawn_as(app: &mut SoundApp, ctx: &egui::Context, tid: TrackId, slot: usize, ins: &Insert) -> Drawn {
    let captured = captures::plays_captures(&ins.plugin);
    let capture = if captured { captures::known(app, ctx, tid, slot, &ins.plugin) } else { None };
    let (look, color) = match &capture {
        Some(c) => {
            let (look, color) = look_of(&c.kind);
            (look, c.color.unwrap_or(color))
        }
        // One from outside the folder: what plays it is all that is known.
        None if captured => look_of(if ins.plugin == super::impulse_window::REVERB { "Reverb" } else { "Pedal" }),
        None => (Look::Plain, [0; 3]),
    };
    Drawn { look, color, capture }
}

/// The look of a capture of type `kind`, and the colour of that type.
fn look_of(kind: &str) -> (Look, [u8; 3]) {
    match kind {
        "Boost" => (Look::Pedal, [196, 92, 52]),
        "Overdrive" => (Look::Pedal, [62, 142, 78]),
        "Distortion" => (Look::Pedal, [214, 122, 40]),
        "Fuzz" => (Look::Pedal, [178, 48, 46]),
        "Compressor" => (Look::Pedal, [104, 168, 206]),
        "Modulation" => (Look::Pedal, [118, 80, 158]),
        "Delay" => (Look::Pedal, [226, 214, 184]),
        "Reverb" | "Reverb or Delay" => (Look::Pedal, [44, 92, 168]),
        "Preamp" | "Amp" => (Look::Amp, [176, 152, 104]),
        "Amp with Speaker" => (Look::Combo, [150, 100, 60]),
        "Speaker Cabinet" => (Look::Cabinet, [38, 38, 42]),
        _ => (Look::Pedal, [128, 132, 138]),
    }
}

/// One effect: drawn as what it is, with its switch, name and knobs, and below it the buttons that move, change and
/// remove it. Returns where the box is.
fn effect(app: &mut SoundApp, ui: &mut Ui, (tid, slot): (TrackId, usize), ins: &Insert, near: [Option<usize>; 2], drawn: &Drawn) -> Rect {
    let Drawn { look, color, capture } = drawn;
    let (look, width) = (*look, drawn.look.width());
    let t = Tokens::current();
    let name = crate::mix_window::insert_name(app.engine.session(), ins).to_string();
    let info = crate::mix_window::plugin_info(&ins.plugin);
    let runs = ins.active && !ins.bypass;
    let known = capture.as_ref().filter(|c| captures::has_speakers(&c.kind)).and_then(|c| c.speakers);
    let set = speaker_set(known);
    let face = if look == Look::Plain { t.panel_bg2 } else { Color32::from_rgb(color[0], color[1], color[2]) };
    let ink = if look == Look::Plain { t.text } else { readable_on(face) };
    ui.vertical(|ui| {
        ui.set_width(width);
        ui.spacing_mut().item_spacing.x = 8.0;
        // Below what is on the box, so a knob or the switch takes its own drags and clicks.
        let whole = Rect::from_min_size(ui.cursor().min, vec2(width, BOX_HEIGHT + 20.0));
        pick_up(app, &ui.interact(whole, ui.scope_id().with("box"), Sense::DRAG), (tid, slot), ins);
        ui.style_mut().interaction.selectable_labels = false;
        // Drawn once the box's height is known, below what is on it.
        let behind = ui.painter().add(Shape::Noop);
        let shown = egui::Frame::new().inner_margin(10.0).show(ui, |ui| {
            ui.set_width(width - 20.0);
            let top = ui.cursor().top();
            ui.visuals_mut().override_text_color = Some(ink);
            ui.horizontal(|ui| {
                lamp(ui, runs, ink);
                let of = capture.as_ref().map_or_else(|| info.map_or(ins.plugin.as_str(), |i| i.name), |c| text(&c.kind));
                let of = known.map_or_else(|| of.to_string(), |set| format!("{of} {set}"));
                ui.add(egui::Label::new(egui::RichText::new(of).font(regular(11.0))).truncate());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(char::from(b'A'.saturating_add(slot as u8)).to_string());
                });
            });
            if let Some(info) = info {
                knobs(app, ui, tid, slot, ins, info, (runs, ink));
            }
            ui.add(egui::Label::new(egui::RichText::new(&name).font(bold(12.5))).truncate()).on_hover_text(&name);
            // What no knob changes. The rest of it is in the tip and in the list.
            let facts = capture.as_ref().map(|c| captures::facts(app, ui, c)).unwrap_or_default();
            for fact in facts.iter().take(2) {
                let line = egui::Label::new(egui::RichText::new(fact).font(regular(11.0))).truncate();
                ui.add(line).on_hover_ui(|ui| {
                    ui.strong(text("Fixed in the capture"));
                    for fact in &facts {
                        ui.label(fact);
                    }
                });
            }
            // The switches stand in a line, whatever is above them; speakers and grilles fill what is free.
            let free = top + BOX_HEIGHT - 46.0 - ui.cursor().top();
            if free > 0.0 {
                let (gap, _) = ui.allocate_exact_size(vec2(ui.available_width(), free), Sense::hover());
                match look {
                    Look::Cabinet => ui.painter().extend(speakers(gap, set)),
                    Look::Amp | Look::Combo => ui.painter().extend(grille(look, gap.shrink2(vec2(2.0, 4.0)), face, set)),
                    Look::Pedal | Look::Plain => {}
                }
            }
            foot_switch(app, ui, (tid, slot), ins, &name, ink);
        });
        let rect = shown.response.rect;
        ui.painter().set(behind, Shape::Vec(body(look, rect, face, runs)));
        buttons(app, ui, tid, slot, &name, near);
        rect
    })
    .inner
}

fn pick_up(app: &SoundApp, resp: &egui::Response, (track, slot): (TrackId, usize), ins: &Insert) {
    if resp.drag_started_by(egui::PointerButton::Primary) {
        resp.dnd_set_drag_payload(BoxDrag { document: app.doc_epoch, track, slot, plugin: ins.plugin.clone(), preset: ins.preset.clone() });
    } else if resp.hovered() {
        resp.ctx.set_cursor_icon(egui::CursorIcon::Grab);
    }
}

/// Shows where a box that is dragged would go, and puts it there when it is let go of. Escape, or letting go of it away
/// from the board, leaves it where it was. `boxes` holds where each of `inserts` stands.
fn drop_box(app: &mut SoundApp, ui: &mut Ui, tid: TrackId, inserts: &[(usize, Insert)], boxes: &[Rect]) {
    let ctx = ui.ctx().clone();
    let Some(drag) = egui::DragAndDrop::payload::<BoxDrag>(&ctx) else { return };
    let same = |(slot, ins): &(usize, Insert)| *slot == drag.slot && ins.plugin == drag.plugin && ins.preset == drag.preset;
    let from = inserts.iter().position(same).filter(|_| (drag.document, drag.track) == (app.doc_epoch, tid));
    let (Some(from), Some(first)) = (from, boxes.first()) else {
        // Another track, or an Undo under the drag: what was picked up is not there any more.
        egui::DragAndDrop::clear_payload(&ctx);
        return;
    };
    let Some(at) = ctx.pointer_latest_pos() else { return };
    let t = Tokens::current();
    let view = ui.clip_rect();
    // The row nearest the pointer, and in it the boxes to the left of the pointer, by their middles.
    let off = |r: &Rect| (r.top() - at.y).max(at.y - r.bottom()).max(0.0);
    let row = boxes.iter().min_by(|a, b| off(a).total_cmp(&off(b))).unwrap_or(first).top();
    let gap = boxes.iter().filter(|r| r.top() < row || (r.top() == row && r.center().x < at.x)).count();
    let to = if gap > from { gap - 1 } else { gap };
    let over = view.expand(24.0).contains(at) && boxes.iter().any(|r| off(r) < 40.0);
    if ctx.input(|i| i.pointer.primary_released()) {
        egui::DragAndDrop::clear_payload(&ctx);
        if let Some((slot, _)) = inserts.get(to).filter(|_| over && to != from) {
            let moved = app.run("mix.insert_move", json!({"track": tid.0, "from": drag.slot, "to": slot, "shift": true}));
            app.pedalboard.choosing = None;
            if let (Ok(_), Some((_, ins))) = (moved, inserts.get(from)) {
                let name = crate::mix_window::insert_name(app.engine.session(), ins).to_string();
                app.ui.say(crate::localized_format!("Moved {name} to {place}", name = name, place = app.slot_place((tid, *slot))));
            }
        }
        return;
    }
    ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
    if let Some(r) = boxes.get(from) {
        ui.painter().rect_filled(*r, 8.0, t.panel_bg.gamma_multiply(0.6));
    }
    if over && to != from {
        // Before the box that would follow it in this row, or after the row's last one.
        let after = boxes.get(gap).filter(|r| r.top() == row).map(|r| r.left() - GAP / 2.0);
        let x = after.or_else(|| Some(boxes.get(gap.checked_sub(1)?)?.right() + 6.0)).unwrap_or(first.left());
        ui.painter()
            .line_segment([pos2(x.max(view.left() + 2.0), row), pos2(x.max(view.left() + 2.0), row + first.height())], Stroke::new(4.0, t.accent));
    }
    // Held near the top or the bottom, the board goes on to the rows past it.
    const EDGE: f32 = 40.0;
    let past = (at.y - (view.bottom() - EDGE)).clamp(0.0, EDGE) - ((view.top() + EDGE) - at.y).clamp(0.0, EDGE);
    if over && past != 0.0 {
        ui.scroll_with_delta(vec2(0.0, -past * 12.0 * ctx.input(|i| i.stable_dt).min(0.1)));
        ctx.request_repaint();
    }
    if let Some((_, ins)) = inserts.get(from) {
        let p = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, ui.scope_id().with("dragged")));
        let name = p.layout_no_wrap(crate::mix_window::insert_name(app.engine.session(), ins).to_string(), bold(12.5), t.text);
        let tag = Rect::from_min_size(at + vec2(14.0, 10.0), name.size() + vec2(16.0, 10.0));
        p.rect(tag, 5.0, t.panel_bg2, Stroke::new(1.0, t.accent), StrokeKind::Inside);
        p.galley(tag.min + vec2(8.0, 5.0), name, t.text);
    }
}

/// Black or white, whichever reads better on `face`. Every colour there is gives one of them 4.5:1.
fn readable_on(face: Color32) -> Color32 {
    let linear = |v: u8| {
        let v = f32::from(v) / 255.0;
        if v <= 0.040_45 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    };
    let light = 0.2126 * linear(face.r()) + 0.7152 * linear(face.g()) + 0.0722 * linear(face.b());
    if (light + 0.05) / 0.05 >= 1.05 / (light + 0.05) { Color32::BLACK } else { Color32::WHITE }
}

/// The body of an effect: a plain face in one colour where words stand, so they can be read, and its make round it.
fn body(look: Look, r: Rect, face: Color32, runs: bool) -> Vec<Shape> {
    let t = Tokens::current();
    let round = CornerRadius::same(if look == Look::Pedal { 12 } else { 5 });
    let mut shapes = vec![
        Shape::rect_filled(r.translate(vec2(0.0, 3.0)), round, Color32::from_black_alpha(70)),
        Shape::rect_filled(r, round, face),
        Shape::rect_stroke(r, round, Stroke::new(2.0, shade(face, -0.35)), StrokeKind::Inside),
        Shape::rect_stroke(r.shrink(2.0), round, Stroke::new(1.0, shade(face, 0.18)), StrokeKind::Inside),
    ];
    let screw = |at: egui::Pos2| [Shape::circle_filled(at, 2.5, shade(face, -0.35)), Shape::circle_filled(at, 1.5, Color32::from_gray(170))];
    if look != Look::Plain {
        let inner = r.shrink(7.0);
        shapes.extend([inner.left_top(), inner.right_top(), inner.left_bottom(), inner.right_bottom()].into_iter().flat_map(screw));
    }
    if !runs {
        // Switched off, its edge fades; the lamp and the switch say so too.
        shapes.push(Shape::rect_stroke(r, round, Stroke::new(2.0, t.border), StrokeKind::Inside));
    }
    shapes
}

/// The front of an amp in `r`: its cloth, and a combo's speakers.
fn grille(look: Look, r: Rect, face: Color32, set: (usize, f32)) -> Vec<Shape> {
    let mut shapes = vec![Shape::rect_filled(r, 3.0, shade(face, -0.45))];
    if look == Look::Combo {
        shapes.extend(speakers(r.shrink(2.0), set));
    } else {
        let lines = (1..(r.width() / 5.0) as usize).map(|i| r.left() + i as f32 * 5.0);
        shapes.extend(lines.map(|x| Shape::line_segment([pos2(x, r.top()), pos2(x, r.bottom())], Stroke::new(1.0, shade(face, -0.2)))));
    }
    shapes.push(Shape::rect_stroke(r, 3.0, Stroke::new(1.5, shade(face, 0.25)), StrokeKind::Inside));
    shapes
}

/// How many speakers `set` ("4x12") has, and their size next to a 12 inch one. Two when that isn't known.
fn speaker_set(set: Option<&str>) -> (usize, f32) {
    let known = set.and_then(|s| s.split_once('x')).and_then(|(n, inches)| Some((n.parse().ok()?, inches.parse::<f32>().ok()?)));
    known.map_or((2, 1.0), |(n, inches)| (n, (inches / 12.0).min(1.0)))
}

/// `count` speakers in one or two rows, as large as `r` lets them be.
fn speakers(r: Rect, (count, size): (usize, f32)) -> Vec<Shape> {
    let rows = if count >= 4 { 2 } else { 1 };
    let across = count.div_ceil(rows).max(1);
    let pitch = (r.width() / across as f32).min(r.height() / rows as f32);
    if pitch < 12.0 {
        return Vec::new();
    }
    let place = |i: usize, of: usize| (i as f32 - (of as f32 - 1.0) / 2.0) * pitch;
    let all = (0..rows).flat_map(|y| (0..across).map(move |x| (x, y)));
    all.flat_map(|(x, y)| speaker(r.center() + vec2(place(x, across), place(y, rows)), (pitch / 2.0 - 2.0) * size)).collect()
}

fn speaker(at: egui::Pos2, radius: f32) -> impl Iterator<Item = Shape> {
    let rings = [(1.0, 88), (0.9, 26), (0.62, 40), (0.3, 104), (0.22, 72)];
    rings.into_iter().map(move |(share, gray)| Shape::circle_filled(at, radius * share, Color32::from_gray(gray)))
}

/// The lamp that is lit while the effect works. The switch says the same in words.
fn lamp(ui: &mut Ui, lit: bool, ink: Color32) {
    let (r, _) = ui.allocate_exact_size(vec2(14.0, 14.0), Sense::hover());
    let p = ui.painter();
    if lit {
        p.circle_filled(r.center(), 6.5, Color32::from_rgba_unmultiplied(255, 60, 50, 90));
        p.circle_filled(r.center(), 4.0, Color32::from_rgb(255, 70, 58));
    }
    p.circle_stroke(r.center(), 4.0, Stroke::new(1.0, ink));
}

/// The switch at the foot of the box: on or off, by click or by key.
fn foot_switch(app: &mut SoundApp, ui: &mut Ui, (tid, slot): (TrackId, usize), ins: &Insert, name: &str, ink: Color32) {
    let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), 46.0), Sense::hover());
    let r = Rect::from_center_size(row.center_top() + vec2(0.0, 16.0), vec2(34.0, 34.0));
    let resp = ui.interact(r, ui.scope_id().with("foot_switch"), Sense::click());
    let on = !ins.bypass;
    let word = text(if !ins.active {
        "Inactive"
    } else if on {
        "On"
    } else {
        "Off"
    });
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, ui.is_enabled(), on, format!("{word}: {name}")));
    let p = ui.painter();
    let metal = Color32::from_gray(if resp.hovered() { 205 } else { 185 });
    p.circle_filled(r.center(), 15.0, Color32::from_gray(60));
    rounded_vgradient(p, Rect::from_center_size(r.center(), vec2(26.0, 26.0)), 13.0, metal, shade(metal, -0.4));
    p.circle_stroke(r.center(), 8.0, Stroke::new(1.0, Color32::from_gray(90)));
    if resp.has_focus() {
        let [outer, inner] = focus_ring_colors(&Tokens::current());
        p.circle_stroke(r.center(), 16.0, Stroke::new(1.5, inner));
        p.circle_stroke(r.center(), 17.5, Stroke::new(1.5, outer));
    }
    p.text(row.center_bottom() - vec2(0.0, 6.0), Align2::CENTER_CENTER, word, regular(10.5), ink);
    if resp.on_hover_text(text("Switch the effect on or off")).clicked() {
        let _ = app.run("mix.insert_bypass", json!({"track": tid.0, "slot": slot, "value": on}));
    }
}

fn buttons(app: &mut SoundApp, ui: &mut Ui, tid: TrackId, slot: usize, name: &str, near: [Option<usize>; 2]) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        for (label, words, to) in [("<", "Move Left", near[0]), (">", "Move Right", near[1])] {
            let button = ui.add_enabled(to.is_some(), egui::Button::new(label));
            named(ui, &button, &format!("{label} {}: {name}", text(words)));
            if button.on_hover_text(text(words)).clicked()
                && let Some(to) = to
            {
                let _ = app.run("mix.insert_move", json!({"track": tid.0, "from": slot, "to": to}));
                app.pedalboard.choosing = None;
            }
        }
        let change = ui.button(text("Change"));
        named(ui, &change, &format!("{}: {name}", text("Change")));
        if change.clicked() {
            open_list(app, tid, Choose::Replace(slot));
        }
        let open = ui.button(text("Open"));
        named(ui, &open, &format!("{}: {name}", text("Open")));
        if open.clicked() {
            crate::plugin_windows::slot_click(app, (tid, slot), true, open.id);
        }
        let remove = ui.button("×");
        named(ui, &remove, &format!("× {}: {name}", text("Remove")));
        if remove.on_hover_text(text("Remove")).clicked() {
            let _ = app.run("mix.insert_remove", json!({"track": tid.0, "slot": slot}));
            app.pedalboard.choosing = None;
        }
    });
}

/// Says which effect a button or switch is of: every box has the same ones.
fn named(ui: &Ui, resp: &egui::Response, name: &str) {
    ui.ctx().accesskit_node_builder(resp.id, |node| node.set_label(name));
}

/// The parameters that go on the box: those that matter most on the effects made for captures, else the first ones that turn.
fn main_params(info: &'static PluginInfo) -> Vec<&'static ParamInfo> {
    let named: &[&str] = match info.id {
        "captured_amp" => &["input", "bass", "mid", "treble", "output"],
        super::impulse_window::REVERB => &["mix", "length", "pre_delay"],
        _ => &[],
    };
    if named.is_empty() {
        let turns = |p: &&ParamInfo| p.choices.is_empty() && p.unit != Unit::Toggle && !matches!(p.taper, Taper::Curve(_));
        return info.params.iter().filter(turns).take(MOST_KNOBS).collect();
    }
    named.iter().filter_map(|id| info.param(id)).collect()
}

fn knobs(app: &mut SoundApp, ui: &mut Ui, tid: TrackId, slot: usize, ins: &Insert, info: &'static PluginInfo, (lit, ink): (bool, Color32)) {
    // A plugin made by others names and shows its values itself, in its own window.
    if soundcraft_mix::is_third_party(&ins.plugin) {
        return;
    }
    let at = ParamAt { tid, slot, instrument: false, plugin: &ins.plugin };
    let across = (((ui.available_width() + 4.0) / (KNOB.x + 4.0)) as usize).max(1);
    for row in main_params(info).chunks(across) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            for p in row {
                let (rect, _) = ui.allocate_exact_size(KNOB, Sense::hover());
                let v = p.clamp(ins.params.get(p.id).copied().unwrap_or(p.default));
                let mut x = v;
                let name = text(p.name);
                Knob::new(p, name, ink, 13.0).lit(lit).show(ui, rect.center_top() + vec2(0.0, 22.0), &mut x);
                let x = edit_param(app, ui, &at, p, name, [v, x], None);
                let painter = ui.painter_at(rect);
                painter.text(rect.center_top() + vec2(0.0, 50.0), Align2::CENTER_CENTER, name, regular(10.5), ink);
                painter.text(rect.center_top() + vec2(0.0, 64.0), Align2::CENTER_CENTER, p.format(x), mono(9.5), ink);
            }
        });
    }
}

/// Opens the list of captures for `what` on the board of `track`, as it is now: a command may change either before the
/// board is drawn again.
fn open_list(app: &mut SoundApp, track: TrackId, what: Choose) {
    let slots = app.engine.session().track(track).map(|t| t.mixer.inserts.as_slice()).unwrap_or_default();
    let inserts: Vec<_> = slots.iter().enumerate().filter_map(|(slot, ins)| Some((slot, ins.clone()?))).collect();
    let effect = match what {
        Choose::Add => None,
        Choose::Replace(at) => inserts.iter().find(|(slot, _)| *slot == at).map(|(_, ins)| effect_of(ins)),
    };
    let alike = alike(effect.as_ref(), &inserts);
    app.pedalboard.choosing = Some(what);
    app.pedalboard.chosen_for = Some(ChosenFor { document: app.doc_epoch, track, effect, alike });
}

fn add_buttons(app: &mut SoundApp, ui: &mut Ui, tid: TrackId, inserts: &[(usize, Insert)]) {
    // After the last one: a free slot between two effects would put it in the middle of the sound.
    let next = inserts.last().map_or(0, |(slot, _)| slot + 1);
    let room = next < soundcraft_model::INSERT_SLOTS;
    let full = text("No free insert after the last effect");
    if ui.add_enabled(room, egui::Button::new(text("+ Add Capture"))).on_disabled_hover_text(full).clicked() {
        open_list(app, tid, Choose::Add);
    }
    if ui.add_enabled(room, egui::Button::new(text("+ Other Effect…"))).on_disabled_hover_text(full).clicked() {
        crate::plugin_slot::SlotPanel::open_for_here(app, ui.ctx(), tid, next);
    }
}

/// The list of captures below the board, while one is being chosen.
fn chooser(app: &mut SoundApp, ui: &mut Ui, tid: TrackId, inserts: &[(usize, Insert)]) {
    let Some(choose) = app.pedalboard.choosing else { return };
    let replaced = match choose {
        Choose::Add => None,
        Choose::Replace(at) => {
            let Some((_, ins)) = inserts.iter().find(|(slot, _)| *slot == at) else {
                app.pedalboard.choosing = None;
                return;
            };
            Some((at, crate::mix_window::insert_name(app.engine.session(), ins).to_string()))
        }
    };
    ui.separator();
    ui.horizontal(|ui| {
        ui.strong(match &replaced {
            None => text("Add a capture after the last effect").to_string(),
            Some((_, name)) => crate::localized_format!("Replace {name} with a capture", name = name),
        });
        if ui.button(text("Close")).clicked() {
            app.pedalboard.choosing = None;
        }
    });
    let replaced_slot = replaced.as_ref().map(|(slot, _)| *slot);
    let ahead = captures::choose(app, ui, tid, replaced_slot);
    let mut skipped = Vec::new();
    for capture in &ahead {
        // One response after another in the same reverb is only tried, as in the reverb's own window.
        let same = replaced_slot.filter(|at| inserts.iter().any(|(slot, ins)| slot == at && ins.plugin == capture.plugin));
        let done = match same {
            Some(slot) => captures::swap(app, (tid, slot), capture),
            None => put_in(app, tid, replaced_slot, capture),
        };
        match done {
            Ok(()) => {
                // What was put in is the one to replace next.
                open_list(app, tid, choose);
                app.ui.say(crate::localized_format!("Added {name}", name = capture.name));
                super::impulse_window::say_skipped(app, &skipped);
                // Adding goes on for a whole chain; a replacement can be tried against the next one.
                break;
            }
            Err(why) => skipped.push(why),
        }
    }
}

/// Puts in the plugin that plays `capture`, after the last effect or in place of the one in `slot`, or says why not.
fn put_in(app: &mut SoundApp, tid: TrackId, slot: Option<usize>, capture: &soundcraft_engine::cmd::captures::Capture) -> Result<(), String> {
    let mut params = json!({"track": tid.0, "path": capture.path.to_string_lossy(), "type": capture.kind});
    if let Some(slot) = slot {
        params["slot"] = json!(slot);
    }
    let done = app.run("mix.capture_insert", params)?;
    if let Some(at) = done["slot"].as_u64() {
        captures::note_loaded(app, (tid, at as usize), &capture.path.to_string_lossy());
    }
    Ok(())
}
