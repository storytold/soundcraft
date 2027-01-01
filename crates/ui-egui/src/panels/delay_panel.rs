//! Mod Delay's window: from left to right the input, the left side's delay, modulation and mix, the same for the right
//! side, and the output.

use crate::controls::EditorUi as _;
use egui::{Align2, Color32, Painter, Pos2, Rect, Sense, Shape, Stroke, UiBuilder, Vec2, pos2, vec2};
use soundcraft_dsp::{ParamInfo, PluginInfo};
use soundcraft_model::{TrackId, TrackKind};

use super::plugin_controls::{INSET, Panel, Values, fixed_value};
use super::plugins::ParamAt;
use super::{SoundApp, Tokens, Ui, bold, regular};
use crate::localization::text;
use crate::skin::{self, Skin};
use crate::widgets::{focus_ring, shade};

/// The plugin whose window has these controls in place of the parameter list.
pub(super) const PLUGIN: &str = "mod_delay";
/// The room the panels need.
const SIZE: Vec2 = vec2(1116.0, 380.0);
/// The window that shows them all.
pub(super) const WINDOW: Vec2 = vec2(SIZE.x + 18.0, SIZE.y + 84.0);
const GAP: f32 = 6.0;
/// The widths of the input, a side's delay, and its modulation and mix; the output takes what is left.
const INPUT: f32 = 104.0;
const DELAY: f32 = 274.0;
const MODULATION: f32 = 138.0;
/// The height of the modulation, over the mix.
const MODULATION_HEIGHT: f32 = 246.0;

/// The colours, by equalizer band, of the delay, the modulation, what mixes and follows, and a flipped polarity.
const TIME: usize = 2;
const MOVEMENT: usize = 1;
const MIX: usize = 3;
const FLIPPED: usize = 4;

/// How much of its colour a part keeps that shows the song's values, and one that a mono track doesn't use.
const FOLLOWS: f32 = 0.7;
const UNUSED: f32 = 0.55;

/// The note values as a screen reader hears them, in the order of the Note choices after None.
const NOTES: [&str; 5] = ["Whole note", "Half note", "Quarter note", "Eighth note", "Sixteenth note"];

#[derive(Clone, Copy, PartialEq)]
enum Side {
    Left,
    Right,
}

impl Side {
    const BOTH: [Self; 2] = [Self::Left, Self::Right];

    /// This side's parameter that the left side calls `id`.
    fn param(self, info: &'static PluginInfo, id: &str) -> Option<&'static ParamInfo> {
        match self {
            Self::Left => info.param(id),
            Self::Right => info.param(&format!("right_{id}")),
        }
    }

    /// A control's visible `label` with the side it belongs to, for screen readers.
    fn name(self, label: &str) -> String {
        match self {
            Self::Left => crate::localized_format!("{control}, left", control = label),
            Self::Right => crate::localized_format!("{control}, right", control = label),
        }
    }

    fn of<T>(self, [left, right]: [T; 2]) -> T {
        if self == Self::Left { left } else { right }
    }
}

/// Whether the window of the plugin at `at` shows these controls.
pub(super) fn shows(at: &ParamAt<'_>) -> bool {
    !at.instrument && at.plugin == PLUGIN
}

/// The song's tempo and time signature where it plays, or would start to.
fn song(app: &SoundApp) -> (f64, u32, u32) {
    let s = app.engine.session();
    let tick = s.tempo.samples_to_ticks(app.position(), s.sample_rate);
    let meter = s.tempo.meter_at_tick(tick);
    (s.tempo.tempo_at_tick(tick), meter.numerator, meter.denominator)
}

/// Whether the inserts of `track` have one channel, which Mod Delay takes as its left side.
fn is_mono(app: &SoundApp, track: TrackId) -> bool {
    app.engine.session().track(track).is_some_and(|t| t.kind != TrackKind::Instrument && t.channels() < 2)
}

/// The values the controls show for the settings `held`: while the sides are linked the right one's are the left one's,
/// and a side with a note shows the time that note lasts.
fn shown(info: &PluginInfo, held: &Values, (tempo, _, denominator): (f64, u32, u32)) -> Values {
    let mut shown: Values = info.params.iter().map(|p| (p.id.to_owned(), held.get(p.id).copied().unwrap_or(p.default))).collect();
    if shown.get("link").is_some_and(|v| *v >= 0.5) {
        let rights: Vec<_> = shown.keys().filter(|id| id.starts_with("right_")).cloned().collect();
        for right in rights {
            if let Some(left) = right.strip_prefix("right_").and_then(|id| shown.get(id)).copied() {
                shown.insert(right, left);
            }
        }
    }
    let settings: Vec<(&str, f32)> = shown.iter().map(|(id, v)| (id.as_str(), *v)).collect();
    let [left, right] = soundcraft_dsp::mod_delay_times(&settings, tempo, denominator);
    shown.insert("time".to_owned(), left);
    shown.insert("right_time".to_owned(), right);
    shown
}

/// The controls of the plugin at `at`, in place of the parameter list.
pub(super) fn delay_panel(app: &mut SoundApp, ui: &mut Ui, at: &ParamAt<'_>, info: &'static PluginInfo, held: &Values, skin: Option<&Skin>) {
    let song = song(app);
    let mono = is_mono(app, at.tid);
    let params = &shown(info, held, song);
    egui::ScrollArea::both().show(ui, |ui| {
        let (all, _) = ui.allocate_exact_size(vec2(ui.available_width().max(SIZE.x), SIZE.y), Sense::hover());
        let mut left = all.left();
        let mut next = |width: f32| {
            let rect = Rect::from_min_size(pos2(left, all.top()), vec2(width, all.height()));
            left += width + GAP;
            rect
        };
        let input = next(INPUT);
        let sides = Side::BOTH.map(|_| {
            let (delay, column) = (next(DELAY), next(MODULATION));
            let split = column.top() + MODULATION_HEIGHT;
            [delay, column.with_max_y(split), column.with_min_y(split + GAP)]
        });
        let output = next(0.0).with_max_x(all.right());
        if let Some(skin) = skin {
            let p = ui.painter();
            for rect in sides.iter().flatten().chain([&input, &output]) {
                skin.face(p, *rect, None);
            }
            let middle = GAP / 2.0;
            for rect in sides.iter().flat_map(|[delay, column, _]| [delay, column]).chain([&output]) {
                skin.groove(p, pos2(rect.left() - middle, all.top() + 8.0), pos2(rect.left() - middle, all.bottom() - 8.0));
            }
            for [.., mix] in &sides {
                skin.groove(p, pos2(mix.left() + 8.0, mix.top() - middle), pos2(mix.right() - 8.0, mix.top() - middle));
            }
            skin.wear(p, skin::Window::ModDelay, all);
            skin.screws(p, all);
        }
        let color = Tokens::current().text;
        let mut panel = Panel { app, at, info, params, rect: input, color, lit: true, skin, left: true, instead: None };
        panel.both_in(ui, mono);
        for side in Side::BOTH {
            let ui = &mut if mono && side == Side::Right { faded(ui, all, UNUSED) } else { part(ui, all) };
            let [delay, modulation, mix] = side.of(sides);
            panel.rect = delay;
            panel.delay(ui, side, song);
            panel.rect = modulation;
            panel.modulation(ui, side);
            panel.rect = mix;
            panel.mix(ui, side);
        }
        panel.rect = output;
        panel.both_out(ui, mono);
    });
}

/// A `Ui` over `rect` that takes no room of its own.
fn part(ui: &mut Ui, rect: Rect) -> Ui {
    ui.new_child(UiBuilder::new().max_rect(rect))
}

/// [`part`] out of use, in the share `keeps` of its colour.
fn faded(ui: &mut Ui, rect: Rect, keeps: f32) -> Ui {
    let mut part = part(ui, rect);
    part.visuals_mut().disabled_alpha = keeps;
    part.disable();
    part
}

impl Panel<'_> {
    fn paint_in(&mut self, band: usize) {
        self.color = Tokens::current().eq_bands[band];
    }

    fn label(&self, ui: &Ui, at: Pos2, align: Align2, words: &str) {
        self.words(ui, (at, align), words, regular(11.5), Tokens::current().text, 90.0);
    }

    /// The parameter `p` as a fader whose value stands in the middle of its box `field`.
    fn fader(
        &mut self,
        ui: &mut Ui,
        named: (&ParamInfo, &str),
        travel: (Pos2, f32),
        look: impl FnOnce(crate::fader::Fader<'_>) -> crate::fader::Fader<'_>,
        field: Rect,
    ) {
        self.left = false;
        self.fader_of(ui, named, travel, look, field);
        self.left = true;
    }

    fn both_in(&mut self, ui: &mut Ui, mono: bool) {
        self.titled(ui, "Input");
        self.paint_in(FLIPPED);
        for side in Side::BOTH {
            let ui = &mut if mono && side == Side::Right { faded(ui, self.rect, UNUSED) } else { part(ui, self.rect) };
            if let Some(p) = self.info.param(side.of(["polarity_left", "polarity_right"])) {
                let at = self.inside(side.of([26.0, self.rect.width() - 26.0]), 48.0);
                self.lit_toggle(ui, p, Rect::from_center_size(at, vec2(30.0, 24.0)), &side.name(text("Flip polarity")), |ui, ink| {
                    let stroke = Stroke::new(1.7, ink);
                    ui.painter().circle_stroke(at, 5.0, stroke);
                    ui.painter().line_segment([at + vec2(-6.0, 6.0), at + vec2(6.0, -6.0)], stroke);
                });
            }
        }
        self.level_pair(ui, "Input level", self.side_levels(0), ([22.0, self.rect.width() - 22.0], 82.0));
        self.color = Tokens::current().text;
    }

    /// The knob `id` of `side`, called `label`, round `knob` from the left, its words and value at `row` from the panel's
    /// left and top, the value `field` wide.
    fn side_knob(&mut self, ui: &mut Ui, side: Side, (id, label): (&str, &str), row: Pos2, field: f32, (knob, radius): (Pos2, f32)) {
        let Some(p) = side.param(self.info, id) else { return };
        // A note can last longer than Time can be set to; the knob is all the way up then, and says how long it is.
        let now = self.value(p.id);
        let longer = (now > p.max).then(|| ParamInfo { max: now, ..p.clone() });
        let p = longer.as_ref().unwrap_or(p);
        let label = text(label);
        let capped = radius > 20.0;
        let font = if capped { bold(11.5) } else { regular(11.5) };
        self.words(ui, (self.inside(row.x, row.y - 14.0), Align2::LEFT_CENTER), label, font, Tokens::current().text, 90.0);
        let value = Rect::from_min_size(self.inside(row.x, row.y - 1.0), vec2(field, 20.0));
        self.knob_of(ui, (p, &side.name(label)), self.inside(knob.x, knob.y), radius, |k| if capped { k.cap().ticks() } else { k.ticks() }, value);
    }

    fn delay(&mut self, ui: &mut Ui, side: Side, song: (f64, u32, u32)) {
        self.titled(ui, side.of(["Left delay", "Right delay"]));
        let t = Tokens::current();
        let width = self.rect.width();
        self.paint_in(TIME);
        if let Some(p) = self.info.param("link") {
            let rect = Rect::from_center_size(self.inside(width - 36.0, 48.0), vec2(48.0, 22.0));
            self.toggle_key(ui, p, rect, [text("Link"), text("Link both sides")]);
        }
        // A time set by hand takes the place of a note.
        let at = self.at;
        let note = side.of(["note", "right_note"]);
        let by_hand = [(note, 0.0)];
        let also: &[_] = if self.value(note) >= 0.5 { &by_hand } else { &[] };
        let with_time = ParamAt { tid: at.tid, slot: at.slot, instrument: at.instrument, plugin: at.plugin, also };
        let mut time = Panel { app: &mut *self.app, at: &with_time, instead: None, ..*self };
        time.side_knob(ui, side, ("time", "Time"), pos2(14.0, 88.0), 84.0, (pos2(width / 2.0 + 24.0, 82.0), 31.0));
        self.color = t.text;
        self.side_knob(ui, side, ("feedback", "Feedback"), pos2(14.0, 184.0), 66.0, (pos2(112.0, 183.0), 17.0));
        self.side_knob(ui, side, ("lpf", "Low-pass"), pos2(142.0, 184.0), 66.0, (pos2(240.0, 183.0), 17.0));
        let y = ui.painter().round_to_pixel_center(self.rect.top() + 224.0);
        let line = self.rect.shrink(INSET).x_range();
        match self.skin {
            Some(skin) if skin.hardware => skin.groove(ui.painter(), pos2(line.min, y), pos2(line.max, y)),
            Some(skin) if skin.flat => _ = ui.painter().hline(line, y, Stroke::new(1.0, t.grid_line)),
            _ => _ = ui.painter().hline(line, y, Stroke::new(1.0, shade(t.border, -0.1))),
        }
        if side == Side::Left {
            self.follow(ui, song);
        } else {
            let synced = self.value("sync") >= 0.5;
            let says = text(if synced { "Uses the meter and tempo of the song" } else { "Uses the meter and tempo set on the left" });
            let says = ui.painter().layout(says.to_owned(), self.font(regular(11.0)), t.text, 142.0);
            let corner = self.inside(14.0, 256.0 - says.size().y / 2.0);
            ui.painter().galley(corner, says, t.text);
        }
        self.notes(ui, side);
        if let Some(p) = side.param(self.info, "groove") {
            self.paint_in(TIME);
            let label = text("Groove");
            self.label(ui, self.inside(14.0, 350.0), Align2::LEFT_CENTER, label);
            let field = Rect::from_center_size(self.inside(width - 40.0, 350.0), vec2(52.0, 20.0));
            self.fader(ui, (p, &side.name(label)), (self.inside(76.0, 350.0), 104.0), |f| f.level(), field);
        }
        self.color = t.text;
    }

    /// Sync, and the meter and tempo that note values count in: the song's while Sync is on.
    fn follow(&mut self, ui: &mut Ui, (tempo, numerator, denominator): (f64, u32, u32)) {
        if let Some(p) = self.info.param("sync") {
            self.paint_in(MIX);
            let rect = Rect::from_center_size(self.inside(41.0, 256.0), vec2(54.0, 24.0));
            self.toggle_key(ui, p, rect, [text("Sync"), text("Sync to the song")]);
        }
        self.color = Tokens::current().text;
        let synced = self.value("sync") >= 0.5;
        for (x, label) in [(84.0, "Meter"), (142.0, "Tempo")] {
            self.label(ui, self.inside(x, 243.0), Align2::LEFT_CENTER, text(label));
        }
        let meter = Rect::from_min_size(self.inside(84.0, 255.0), vec2(46.0, 20.0));
        let field = Rect::from_min_size(self.inside(142.0, 255.0), vec2(68.0, 20.0));
        let (Some(meters), Some(p)) = (self.info.param("meter"), self.info.param("tempo")) else { return };
        let knob = self.inside(self.rect.width() - 36.0, 255.0);
        if synced {
            let ui = &mut faded(ui, self.rect, FOLLOWS);
            let value = format!("{numerator} / {denominator}");
            let says = crate::localized_format!("Meter, {value}, from the song", value = format!("{numerator}/{denominator}"));
            fixed_value(ui, meter, [&says, &value], self.skin, true);
            let value = bpm(tempo);
            let says = crate::localized_format!("Tempo, {value}, from the song", value = value);
            fixed_value(ui, field, [&says, &value], self.skin, true);
            let mut at = p.clamp(tempo as f32);
            crate::knob::Knob::new(p, text("Tempo"), self.color, 14.0).skin(self.skin).show(ui, knob, &mut at);
            return;
        }
        self.meter(ui, meters, meter);
        self.instead = Some(bpm(f64::from(self.value(p.id))));
        self.knob_of(ui, (p, text("Tempo")), knob, 14.0, |k| k, field);
    }

    /// The list of meters `p`, opened from its value in `rect`.
    fn meter(&mut self, ui: &mut Ui, p: &ParamInfo, rect: Rect) {
        let now = self.value(p.id).round().max(0.0) as usize;
        let mut picked = now;
        let mut list = part(ui, rect);
        list.spacing_mut().interact_size.y = rect.height();
        list.spacing_mut().button_padding = Vec2::ZERO;
        list.spacing_mut().icon_width = 0.0;
        let shown = p.choices.get(now).copied().unwrap_or("?");
        // The window draws the value as it does the ones beside it.
        list.set_opacity(0.0);
        let list = egui::ComboBox::from_id_salt(("delay meter", self.at.tid.0, self.at.slot))
            .width(rect.width())
            .popup_style(crate::controls::list_style(ui))
            .selected_text(shown)
            .show_ui(&mut list, |ui| {
                crate::controls::list_rows(ui, |ui| {
                    for (i, choice) in p.choices.iter().enumerate() {
                        ui.choose(&mut picked, i, *choice);
                    }
                });
            });
        self.show_value(ui, rect, &shown.replace('/', " / "));
        ui.ctx().accesskit_node_builder(list.response.id, |node| node.set_label(text(p.name)));
        if list.response.has_focus() || list.response.hovered() {
            focus_ring(ui.painter(), rect);
        }
        // An Alt-click returns it to its default, as on the knobs, instead of opening the list.
        if list.response.clicked() && ui.input(|i| i.modifiers.alt) {
            picked = p.default as usize;
            egui::Popup::close_all(ui.ctx());
        }
        if picked != now {
            self.set(ui, p, picked as f32);
        }
    }

    /// The note values, triplet and dotted. Pressing the lit one puts it out.
    fn notes(&mut self, ui: &mut Ui, side: Side) {
        let (Some(note), Some(kind)) = (side.param(self.info, "note"), side.param(self.info, "note_type")) else { return };
        self.paint_in(TIME);
        let cell = |n: usize| Rect::from_center_size(self.inside(30.5 + 35.5 * n as f32, 308.0), vec2(33.0, 28.0));
        let cells: [Rect; 7] = std::array::from_fn(cell);
        let [notes, kinds] = [note, kind].map(|p| self.value(p.id).round().max(0.0) as usize);
        let mut picked = None;
        for (n, name) in NOTES.iter().enumerate() {
            let on = notes == n + 1;
            let center = cells[n].center() - vec2(0.0, 1.0);
            if self.lit_button(ui, (note.id, n), cells[n], &side.name(text(name)), on, |ui, ink| note_sign(ui.painter(), center, n, ink)) {
                picked = Some((note, if on { 0 } else { n + 1 }));
            }
        }
        for (n, name) in [(1, "Triplet"), (2, "Dotted")] {
            let on = kinds == n;
            let rect = cells[4 + n];
            let sign = |ui: &Ui, ink: Color32| {
                if n == 1 {
                    self.words(ui, (rect.center() - vec2(0.0, 1.0), Align2::CENTER_CENTER), "3", bold(13.0), ink, 20.0);
                } else {
                    ui.painter().circle_filled(rect.center(), 2.6, ink);
                }
            };
            if self.lit_button(ui, (kind.id, n), rect, &side.name(text(name)), on, sign) {
                picked = Some((kind, if on { 0 } else { n }));
            }
        }
        if let Some((p, x)) = picked {
            self.set(ui, p, x as f32);
        }
    }

    fn modulation(&mut self, ui: &mut Ui, side: Side) {
        self.titled(ui, side.of(["Left modulation", "Right modulation"]));
        self.paint_in(MOVEMENT);
        for (x, id, label) in [(36.0, "mod_rate", "Rate"), (self.rect.width() - 36.0, "mod_depth", "Depth")] {
            let Some(p) = side.param(self.info, id) else { continue };
            let label = text(label);
            self.label(ui, self.inside(x, 42.0), Align2::CENTER_CENTER, label);
            let field = Rect::from_center_size(self.inside(x, 222.0), vec2(58.0, 20.0));
            self.fader(ui, (p, &side.name(label)), (self.inside(x, 62.0), 132.0), |f| f.ticks(10, [true; 2]), field);
        }
        self.color = Tokens::current().text;
    }

    fn mix(&mut self, ui: &mut Ui, side: Side) {
        self.titled(ui, "Mix");
        let Some(p) = side.param(self.info, "mix") else { return };
        self.paint_in(MIX);
        let t = Tokens::current();
        let (from, to, y) = (self.rect.left() + 20.0, self.rect.right() - 20.0, self.rect.top() + 62.0);
        // More of the delayed sound to the right.
        let wedge = |share: f32| {
            let x = egui::lerp(from..=to, share);
            vec![pos2(from, y - 24.0), pos2(x, y - 24.0 - 9.0 * share), pos2(x, y - 22.0), pos2(from, y - 22.0)]
        };
        let [ground, part] = self.skin.map_or([t.fader_track, self.color], |skin| skin.wedge(self.color));
        ui.painter().add(Shape::convex_polygon(wedge(1.0), ground, Stroke::NONE));
        ui.painter().add(Shape::convex_polygon(wedge(p.to_normalized(self.value(p.id))), part, Stroke::NONE));
        let field = Rect::from_center_size(self.inside(self.rect.width() - 36.0, 18.0), vec2(52.0, 20.0));
        self.fader(ui, (p, &side.name(text("Mix"))), (pos2(from, y), to - from), |f| f.level(), field);
        self.label(ui, pos2(from - 6.0, y + 28.0), Align2::LEFT_CENTER, text("Dry"));
        self.label(ui, pos2(to + 6.0, y + 28.0), Align2::RIGHT_CENTER, text("Wet"));
        self.color = t.text;
    }

    fn both_out(&mut self, ui: &mut Ui, mono: bool) {
        self.titled(ui, "Output");
        let t = Tokens::current();
        let (label, bottom) = (text("Gain"), self.rect.height());
        self.label(ui, self.inside(40.0, 42.0), Align2::CENTER_CENTER, label);
        self.words(ui, (self.inside(40.0, 58.0), Align2::CENTER_CENTER), "dB", regular(10.0), t.text, 30.0);
        for side in Side::BOTH {
            let Some(p) = self.info.param(side.of(["gain_left", "gain_right"])) else { continue };
            let ui = &mut if mono && side == Side::Right { faded(ui, self.rect, UNUSED) } else { part(ui, self.rect) };
            let x = side.of([24.0, 56.0]);
            let field = Rect::from_center_size(self.inside(side.of([22.0, 58.0]), bottom - 38.0), vec2(35.0, 20.0));
            let ticks = [side == Side::Left, side == Side::Right];
            self.fader(ui, (p, &side.name(label)), (self.inside(x, 88.0), 224.0), |f| f.ticks(6, ticks), field);
            let foot = (self.inside(x, bottom - 16.0), Align2::CENTER_CENTER);
            self.words(ui, foot, text(side.of(["L", "R"])), bold(11.5), t.text, 20.0);
        }
        self.level_pair(ui, "Output level", self.side_levels(1), ([86.0, self.rect.width() - 14.0], 46.0));
    }
}

/// A tempo as its box shows it.
fn bpm(tempo: f64) -> String {
    format!("{} bpm", (tempo * 100.0).round() / 100.0)
}

/// The sign of note value `n` (0 is a whole note, each next one lasts half as long) round `at`.
fn note_sign(painter: &Painter, at: Pos2, n: usize, ink: Color32) {
    let oval = |center: Pos2, radius: Vec2, tilt: f32| -> Vec<Pos2> {
        let turn = egui::emath::Rot2::from_angle(tilt);
        (0..24).map(|i| center + turn * (radius * Vec2::angled(i as f32 / 24.0 * std::f32::consts::TAU))).collect()
    };
    if n == 0 {
        painter.add(Shape::closed_line(oval(at - vec2(0.0, 1.0), vec2(5.5, 3.6), 0.0), Stroke::new(2.0, ink)));
        return;
    }
    let flags = n.saturating_sub(2);
    let head = at + vec2(if flags > 0 { -3.0 } else { -1.0 }, 4.0);
    if n == 1 {
        painter.add(Shape::closed_line(oval(head, vec2(3.8, 2.6), -0.4), Stroke::new(1.5, ink)));
    } else {
        painter.add(Shape::convex_polygon(oval(head, vec2(4.4, 3.2), -0.4), ink, Stroke::NONE));
    }
    let stem = head + vec2(3.7, -1.0);
    let top = pos2(stem.x, at.y - 10.0);
    painter.line_segment([stem, top], Stroke::new(1.5, ink));
    for flag in 0..flags {
        let from = top + vec2(0.0, 4.6 * flag as f32);
        let points = [from, from + vec2(0.6, 3.0), from + vec2(5.4, 3.0), from + vec2(4.0, 8.0)];
        painter.add(egui::epaint::CubicBezierShape::from_points_stroke(points, false, Color32::TRANSPARENT, Stroke::new(1.7, ink)));
    }
}
