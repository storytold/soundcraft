//! A plugin parameter's rotary knob: a scalloped body with a pointer, and an arc round it that shows how far it is
//! turned.

use crate::skin::Skin;
use crate::theme::{Tokens, is_light};
use crate::widgets::{focus_ring_colors, rounded_vgradient, shade};
use egui::accesskit::{Action, ActionData};
use egui::epaint::Vertex;
use egui::{Color32, Mesh, Painter, Pos2, Rect, Response, Sense, Shape, Stroke, Ui, Vec2, pos2, vec2};
use soundcraft_dsp::ParamInfo;

/// Where the travel starts and how far it goes, in radians clockwise from the right: from lower left over the top to
/// lower right.
const START: f32 = std::f32::consts::PI * 0.75;
const SWEEP: f32 = std::f32::consts::PI * 1.5;
/// The share of the travel one point of a drag turns the knob.
const PER_POINT: f32 = 1.0 / 200.0;
/// The share of the travel an arrow key turns it: half a dB of a -24 to +24 dB gain.
const PER_KEY: f32 = 1.0 / 96.0;
/// How much of a turn is left while Ctrl (Command on a Mac) is held, as on the sliders and faders.
const FINE: f32 = 0.1;

/// The angle of a knob turned by `share` of its travel, in radians clockwise from the right.
pub(crate) fn angle(share: f32) -> f32 {
    START + SWEEP * share
}

/// A knob for the parameter `p`. A drag up or right turns it up, a tenth as far while Ctrl (Command on a Mac) is held;
/// the arrow keys turn it a step; an Alt-click or a double click returns it to its default, and Alt held holds it still.
#[must_use = "show the knob with `show`"]
pub(crate) struct Knob<'a> {
    p: &'a ParamInfo,
    name: &'a str,
    color: Color32,
    radius: f32,
    /// The value the arc starts at: 0 for one that goes both ways (a gain), else the lowest.
    origin: f32,
    cap: bool,
    ticks: bool,
    lit: bool,
    skin: Option<&'a Skin>,
}

impl<'a> Knob<'a> {
    /// A knob of `radius` points for `p`, named `name` for screen readers, its arc in `color`.
    pub fn new(p: &'a ParamInfo, name: &'a str, color: Color32, radius: f32) -> Self {
        Self { p, name, color, radius, origin: if p.min < 0.0 && p.max > 0.0 { 0.0 } else { p.min }, cap: false, ticks: false, lit: true, skin: None }
    }

    /// A cap in the knob's colour, for the control of a group that matters most.
    pub fn cap(mut self) -> Self {
        self.cap = true;
        self
    }

    /// The arc starts at the default, for a value that says how much of what there is stays.
    pub fn arc_from_default(mut self) -> Self {
        self.origin = self.p.default;
        self
    }

    /// Marks round the travel.
    pub fn ticks(mut self) -> Self {
        self.ticks = true;
        self
    }

    /// Whether what the knob sets is switched on. A knob that isn't lit still turns; its arc has no colour.
    pub fn lit(mut self, lit: bool) -> Self {
        self.lit = lit;
        self
    }

    /// Drawn with `skin`'s pictures instead.
    pub fn skin(mut self, skin: Option<&'a Skin>) -> Self {
        self.skin = skin;
        self
    }

    /// Shows the knob centred on `center`, turning `value`.
    pub fn show(self, ui: &mut Ui, center: Pos2, value: &mut f32) -> Response {
        let rect = Rect::from_center_size(center, Vec2::splat(2.0 * (self.radius + 4.0)));
        let id = ui.scope_id().with(("knob", self.p.id));
        let resp = control(ui, (self.p, self.name), id, rect, vec2(PER_POINT, -PER_POINT), value);
        if ui.is_rect_visible(rect) {
            match self.skin {
                Some(skin) => self.paint_skin(ui.painter(), center, *value, skin),
                None => self.paint(ui.painter(), center, *value, &resp),
            }
            if resp.has_focus() {
                let [outer, inner] = focus_ring_colors(&Tokens::current());
                ui.painter().circle_stroke(center, self.radius + 1.5, Stroke::new(1.5, inner));
                ui.painter().circle_stroke(center, self.radius + 3.0, Stroke::new(1.5, outer));
            }
        }
        resp.on_hover_text(self.name)
    }

    fn paint(&self, painter: &Painter, c: Pos2, value: f32, resp: &Response) {
        let t = Tokens::current();
        let r = self.radius;
        let at = self.p.to_normalized(value);
        let spot = |share: f32, radius: f32| c + radius * Vec2::angled(angle(share));
        let arc = |from: f32, to: f32, radius: f32| -> Vec<Pos2> { (0..=40).map(|i| spot(egui::lerp(from..=to, i as f32 / 40.0), radius)).collect() };
        let big = r > 18.0;
        let ring = r + if big { 5.0 } else { 4.0 };
        if self.ticks {
            for i in 0..=10u8 {
                let share = f32::from(i) / 10.0;
                let ends = [spot(share, ring + 3.5), spot(share, ring + if i % 5 == 0 { 7.5 } else { 5.5 })];
                painter.line_segment(ends, Stroke::new(1.0, t.text_dim));
            }
        }
        let light = is_light();
        let width = if big { 3.5 } else { 3.0 };
        // A light track needs an edge to stand out from the panel.
        if light {
            painter.add(Shape::line(arc(0.0, 1.0, ring), Stroke::new(width + 1.6, t.button_border)));
        }
        let track = if light { t.panel_bg } else { t.fader_track };
        painter.add(Shape::line(arc(0.0, 1.0, ring), Stroke::new(width, track)));
        let from = self.p.to_normalized(self.origin);
        if (at - from).abs() > 0.004 {
            let color = if self.lit { self.color } else { t.text_dim };
            painter.add(Shape::line(arc(from, at, ring), Stroke::new(width, color)));
        }
        // The shadow below, then the body.
        painter.circle_filled(c + vec2(0.0, r * 0.16), r + 1.0, Color32::from_black_alpha(if light { 56 } else { 115 }));
        let lift = if resp.hovered() || resp.dragged() { 0.08 } else { 0.0 };
        let [top, bottom] = if light { t.slot_face } else { [t.slot_face[0], t.knob_bg] };
        let rim = if light { shade(t.knob_ring, 0.2) } else { t.border };
        scalloped(painter, c, r, if big { 20 } else { 14 }, [top, bottom].map(|face| shade(face, lift)), rim);
        let pointer = if self.cap && self.lit {
            let cap = r * 0.7;
            let body = Rect::from_center_size(c, Vec2::splat(2.0 * cap));
            painter.circle_filled(c, cap, self.color);
            rounded_vgradient(painter, body, cap, Color32::from_white_alpha(40), Color32::from_black_alpha(80));
            painter.circle_stroke(c, cap, Stroke::new(1.0, Color32::from_black_alpha(102)));
            t.text_on(self.color)
        } else {
            t.knob_pointer
        };
        let near = if self.cap { 0.2 } else { 0.32 };
        painter.line_segment([spot(at, r * near), spot(at, r * 0.86)], Stroke::new(if big { 3.0 } else { 2.2 }, pointer));
    }

    fn paint_skin(&self, painter: &Painter, c: Pos2, value: f32, skin: &Skin) {
        let t = Tokens::current();
        let from = self.p.to_normalized(self.origin);
        let color = if self.lit { self.color } else { t.text_dim };
        if skin.flat {
            skin.disc(painter, (c, self.radius), [from, self.p.to_normalized(value)], self.lit.then_some(self.color));
            return;
        }
        let cap = (self.cap && self.lit).then_some(self.color);
        skin.knob(painter, (c, self.radius), [from, self.p.to_normalized(value)], [color, t.text], cap);
    }
}

/// Makes `rect` a slider of the parameter `p`, called `name`, that moves `value`. A point of a drag moves it the share
/// `drag` of its travel, across and down.
pub(crate) fn control(ui: &Ui, (p, name): (&ParamInfo, &str), id: egui::Id, rect: Rect, drag: Vec2, value: &mut f32) -> Response {
    let mut resp = ui.interact(rect, id, Sense::click_and_drag());
    let before = *value;
    turn(ui, p, &resp, drag, value);
    if *value != before {
        resp.mark_changed();
    }
    if resp.gained_focus() {
        resp.scroll_to_me(None);
    }
    let shown = *value;
    resp.widget_info(|| egui::WidgetInfo::slider(ui.is_enabled(), f64::from(shown), name));
    // The field beside it writes the region's decimal mark, so it says that too.
    let decimal = craft_ui::runtime::env::Env::of(ui).units().reader(None).decimal_separator();
    ui.ctx().accesskit_node_builder(resp.id, |node| {
        node.set_min_numeric_value(f64::from(p.min));
        node.set_max_numeric_value(f64::from(p.max));
        node.set_value(p.format(shown).replace('.', decimal.encode_utf8(&mut [0; 4])));
        for action in [Action::SetValue, Action::Increment, Action::Decrement] {
            node.add_action(action);
        }
    });
    resp
}

/// What the pointer, the keyboard and assistive technology did to a [`control`] this pass.
fn turn(ui: &Ui, p: &ParamInfo, resp: &Response, drag: Vec2, value: &mut f32) {
    if !ui.is_enabled() {
        return;
    }
    let (fine, alt) = ui.input(|i| (i.modifiers.command || i.modifiers.ctrl, i.modifiers.alt));
    if resp.double_clicked() || (alt && resp.clicked()) {
        *value = p.default;
        return;
    }
    let mut by = 0.0;
    if resp.dragged() && !alt {
        by += resp.drag_delta().dot(drag);
    }
    if resp.has_focus() {
        ui.memory_mut(|m| {
            let filter = egui::EventFilter { horizontal_arrows: true, vertical_arrows: true, ..Default::default() };
            m.set_focus_lock_filter(resp.id, filter);
        });
        ui.input(|i| {
            let presses = |keys: [egui::Key; 2]| keys.map(|k| i.num_presses(k)).into_iter().sum::<usize>() as f32;
            by += PER_KEY * (presses([egui::Key::ArrowUp, egui::Key::ArrowRight]) - presses([egui::Key::ArrowDown, egui::Key::ArrowLeft]));
        });
    }
    if fine {
        by *= FINE;
    }
    ui.input(|i| {
        let asked = |action| i.num_accesskit_action_requests(resp.id, action) as f32;
        by += PER_KEY * (asked(Action::Increment) - asked(Action::Decrement));
        for request in i.accesskit_action_requests(resp.id, Action::SetValue) {
            if let Some(ActionData::NumericValue(v)) = request.data
                && v.is_finite()
            {
                *value = p.clamp(v as f32);
            }
        }
    });
    if by != 0.0 {
        *value = p.from_normalized(p.to_normalized(*value) + by);
    }
}

/// A round body of radius `r` with `lobes` shallow scallops, shaded from top to bottom, with a rim.
fn scalloped(painter: &Painter, c: Pos2, r: f32, lobes: u16, [top, bottom]: [Color32; 2], rim: Color32) {
    let steps = u32::from(lobes) * 6;
    let edge: Vec<Pos2> = (0..steps)
        .map(|i| {
            let a = i as f32 / steps as f32 * std::f32::consts::TAU;
            c + r * (0.972 - 0.028 * (a * f32::from(lobes)).cos()) * Vec2::angled(a)
        })
        .collect();
    let color = |y: f32| top.lerp_to_gamma(bottom, ((y - c.y) / (2.0 * r) + 0.5).clamp(0.0, 1.0));
    let mut mesh = Mesh::default();
    let vertex = |pos: Pos2| Vertex { pos, uv: egui::epaint::WHITE_UV, color: color(pos.y) };
    mesh.vertices.push(vertex(pos2(c.x, c.y)));
    mesh.vertices.extend(edge.iter().map(|p| vertex(*p)));
    for i in 0..steps {
        mesh.add_triangle(0, 1 + i, 1 + (i + 1) % steps);
    }
    painter.add(mesh);
    painter.add(Shape::closed_line(edge, Stroke::new(1.0, rim)));
}

#[cfg(test)]
mod tests {
    use crate::{Services, SoundApp};
    use egui_kittest::Harness;
    use egui_kittest::kittest::{NodeT, Queryable};
    use serde_json::json;
    use std::sync::Arc;

    /// Where numbers have a decimal comma, a plugin's knob says one, as the field beside it shows one.
    #[test]
    fn a_plugin_knob_says_the_regions_decimal_mark() {
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
        // The region is the app's own here, not the computer's.
        let (words, _) = craft_i18n::I18n::from_owned(std::iter::empty(), &["en"]);
        words.set_region(&craft_i18n::Region::from_tag("de-DE"), craft_i18n::Digits::Locale);
        let info = craft_host::AppInfo { id: "soundcraft", name: "SoundCraft", version: "0" };
        app.framework_host = Arc::new(craft_host::Host::builder(info).i18n(Arc::new(words)).build());
        let track = app.engine.session().tracks.iter().find(|t| t.clips().iter().any(soundcraft_model::Clip::is_audio)).unwrap();
        let (track, slot) = (track.id.0, track.mixer.inserts.iter().position(Option::is_none).expect("a free insert slot"));
        app.run("mix.insert", json!({"track": track, "slot": slot, "plugin": "compressor"})).unwrap();
        app.run("window.plugin", json!({"track": track, "slot": slot})).unwrap();
        let mut h = Harness::builder().with_context_setup(crate::framework::install_headless).with_size(egui::vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
        let ctx = h.ctx.clone();
        h.state_mut().before_input(&ctx, &egui::RawInput::default());
        h.run_steps(6);
        let threshold = soundcraft_dsp::plugin_info("compressor").unwrap().params.iter().find(|p| p.unit == soundcraft_dsp::Unit::Db).unwrap();
        let said = h.get_by_role_and_label(egui::accesskit::Role::Slider, threshold.name).accesskit_node().value().unwrap();
        assert!(said.contains(',') && !said.contains('.'), "{said}");
    }
}
