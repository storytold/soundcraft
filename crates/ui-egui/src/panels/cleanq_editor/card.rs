//! The selected band's card, floating beside its node: the head, Freq, Gain (or the slope) and Q,
//! the type and place rows, On, Solo, Sweep, Dyn and remove, and the dynamics when the band is
//! dynamic. The value fields take a drag, the arrow keys or a typed value.

use crate::controls::EditorUi as _;
use egui::{DragValue, Role, UiBuilder, WidgetInfo};

use super::graph::type_name;
use super::{
    Align2, BandV, Btn, CleanQColours, CornerRadius, Cx, Editor, Rect, Sense, SoundApp, Stroke, StrokeKind, Ui, al, band_name, bold, bp, button,
    choice, cq, end_gesture, format_freq, format_gain, format_q, glyphs, note_name, params, params_merged, pos2, pv, q, regular, remove_band, select,
    toggle_dyn, toggle_solo, toggle_sweep, tr, vec2, widgets,
};

const CARD_W: f32 = 250.0;
const PAD: f32 = 10.0;
const HEAD_H: f32 = 18.0;
const VALUE_H: f32 = 34.0;
const ROW_H: f32 = 24.0;
const SUB_H: f32 = 12.0;
/// How far the card sits from its node.
const GAP: f32 = 22.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Field {
    Freq,
    Gain,
    Q,
    Thr,
    Range,
    Att,
    Rel,
}

impl Field {
    fn label(self) -> &'static str {
        tr(match self {
            Field::Freq => "Freq",
            Field::Gain => "Gain",
            Field::Q => "Q",
            Field::Thr => "Thresh",
            Field::Range => "Range",
            Field::Att => "Attack",
            Field::Rel => "Release",
        })
    }
    /// The parameter the field sets, for `slot`.
    fn param(self, slot: usize) -> &'static str {
        match self {
            Field::Freq => bp(slot, cq::F_FREQ),
            Field::Gain => bp(slot, cq::F_GAIN),
            Field::Q => bp(slot, cq::F_Q),
            Field::Thr => bp(slot, cq::F_THRESHOLD),
            Field::Range => bp(slot, cq::F_RANGE),
            Field::Att => "dyn_attack",
            Field::Rel => "dyn_release",
        }
    }
    /// Frequency, Q and the times move on a log scale: the field edits their log.
    fn log(self) -> bool {
        matches!(self, Field::Freq | Field::Q | Field::Att | Field::Rel)
    }
    fn format(self, v: f64) -> String {
        match self {
            Field::Freq => format_freq(v),
            Field::Gain | Field::Range => format_gain(v),
            Field::Q => format_q(v),
            Field::Thr => format!("{v:.1} dB"),
            Field::Att => {
                if v < 10.0 {
                    format!("{v:.1} ms")
                } else {
                    format!("{} ms", v.round() as i64)
                }
            }
            Field::Rel => {
                if v >= 1000.0 {
                    format!("{:.2} s", v / 1000.0)
                } else {
                    format!("{} ms", v.round() as i64)
                }
            }
        }
    }
    /// A typed value: a number, with "k" for thousands and "s" for seconds where they mean something.
    fn parse(self, s: &str) -> Option<f64> {
        let t = s.trim().to_ascii_lowercase().replace(' ', "");
        let t = t.trim_end_matches("db").trim_end_matches("hz");
        let (num, mul) = if let Some(n) = t.strip_suffix("ms") {
            (n, 1.0)
        } else if let Some(n) = t.strip_suffix('s').filter(|_| self == Field::Rel || self == Field::Att) {
            (n, 1000.0)
        } else if let Some(n) = t.strip_suffix('k') {
            (n, 1000.0)
        } else {
            (t, 1.0)
        };
        num.parse::<f64>().ok().filter(|v| v.is_finite()).map(|v| v * mul)
    }
}

/// The card's height: more with the dynamics showing.
fn content_h(b: &BandV) -> f32 {
    let mut h = HEAD_H + 6.0 + VALUE_H + 8.0 + ROW_H + 6.0 + ROW_H + 6.0 + ROW_H;
    if b.has_gain() && b.dyn_ {
        h += 6.0 + SUB_H + 4.0 + VALUE_H + 6.0 + VALUE_H;
    }
    h
}

pub(super) fn band_card(app: &mut SoundApp, ui: &mut Ui, cx: &Cx, st: &mut Editor, b: BandV) {
    let c = cx.c;
    let g = cx.graph;
    let node = cx.geo.node(&b);
    let size = vec2(CARD_W, PAD * 2.0 + content_h(&b));
    // Beside the node, on the side with room, kept inside the graph.
    let right = node.x + GAP + size.x <= g.right() - 4.0;
    let x = if right { node.x + GAP } else { node.x - GAP - size.x };
    let y = (node.y - size.y * 0.5).clamp(g.top() + 4.0, (g.bottom() - size.y - 4.0).max(g.top() + 4.0));
    let card = Rect::from_min_size(pos2(x.max(g.left() + 4.0), y), size);
    let faded = st.drag.is_some_and(|d| d.slot == b.slot);
    let alpha = if faded { 0.55 } else { 1.0 };
    let p = ui.painter();
    // The pointer from the card to its node, then the card.
    let edge_x = if right { card.left() } else { card.right() };
    let mid = node.y.clamp(card.top() + 14.0, card.bottom() - 14.0);
    p.add(egui::Shape::convex_polygon(
        vec![pos2(edge_x, mid - 8.0), pos2(edge_x + if right { -10.0 } else { 10.0 }, node.y.clamp(mid - 12.0, mid + 12.0)), pos2(edge_x, mid + 8.0)],
        al(cx.band_colour(b.slot), 0.8 * alpha),
        Stroke::NONE,
    ));
    p.rect_filled(card, CornerRadius::same(8), al(c.card, 0.97 * alpha));
    p.rect_stroke(card, CornerRadius::same(8), Stroke::new(1.0, c.card_edge), StrokeKind::Inside);
    let inner = Rect::from_min_max(pos2(card.left() + PAD, card.top() + PAD), pos2(card.right() - PAD, card.bottom() - PAD));
    // The card owns its whole area, claimed before its controls so they sit on top: a click,
    // double click, drag or wheel on its padding and gaps stops here instead of reaching the graph
    // and the nodes under it. Not a focus stop: the controls inside are.
    let _ = ui.interact(card, ui.scope_id().with(("cleanq-card-area", b.slot)), Sense::CLICK | Sense::DRAG);
    let mut cui = ui.new_child(UiBuilder::new().max_rect(card).id_salt(("cleanq-card", b.slot)));
    style_fields(&mut cui, &c);
    body(app, &mut cui, cx, st, b, inner);
}

/// The value fields and the slope box in CleanQ's colours.
fn style_fields(ui: &mut Ui, c: &CleanQColours) {
    let v = ui.visuals_mut();
    for w in [&mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open] {
        w.bg_fill = c.field;
        w.weak_bg_fill = c.field;
        w.fg_stroke = Stroke::new(1.0, c.text_bright);
        w.bg_stroke = Stroke::new(1.0, c.border);
    }
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, c.border_hover);
    v.widgets.active.bg_stroke = Stroke::new(1.0, c.accent);
    v.selection.bg_fill = c.accent;
    v.selection.stroke = Stroke::new(1.0, c.on_accent);
    v.extreme_bg_color = c.field;
    v.override_text_color = Some(c.text_bright);
}

fn body(app: &mut SoundApp, ui: &mut Ui, cx: &Cx, st: &mut Editor, b: BandV, inner: Rect) {
    let c = cx.c;
    let slot = b.slot;
    let col = cx.band_colour(slot);
    let mut y = inner.top();

    // The head: the band's dot, name and the note it sits on, and Close.
    let head = Rect::from_min_size(pos2(inner.left(), y), vec2(inner.width(), HEAD_H));
    let close = Rect::from_center_size(pos2(head.right() - 9.0, head.center().y), vec2(18.0, 16.0));
    let cresp = button(ui, close, &c, Btn::new("").name(tr("Close the band card")));
    glyphs::cross(ui.painter(), close.center(), 3.5, widgets::ink(&c, &cresp, false));
    if cresp.clicked() {
        // The focus goes to the graph, not the node: a node taking the focus selects its band,
        // which would open the card again.
        select(st, None);
        st.focus_graph = true;
    }
    let p = ui.painter().clone();
    let dot = pos2(head.left() + 6.0, head.center().y);
    p.circle_filled(dot, 8.0, al(col, 0.45));
    p.circle_filled(dot, 5.0, col);
    let name = band_name(slot);
    let nw = p.layout_no_wrap(name.clone(), bold(12.0), c.text_bright).size().x + 6.0;
    p.text(pos2(head.left() + 18.0, head.center().y), Align2::LEFT_CENTER, name, bold(12.0), c.text_bright);
    p.text(pos2(head.left() + 18.0 + nw, head.center().y), Align2::LEFT_CENTER, note_name(b.freq), regular(11.0), c.text_faint);
    y += HEAD_H + 6.0;

    let thirds = |y: f32| -> [Rect; 3] {
        let w = (inner.width() / 3.0).floor();
        [0.0, 1.0, 2.0].map(|i| {
            let width = if i == 2.0 { inner.width() - 2.0 * w } else { w };
            Rect::from_min_size(pos2(inner.left() + w * i, y), vec2(width, VALUE_H)).shrink2(vec2(2.0, 0.0))
        })
    };
    let row = thirds(y);
    field(app, ui, cx, slot, row[0], Field::Freq, b.freq);
    if b.has_gain() {
        field(app, ui, cx, slot, row[1], Field::Gain, b.gain);
    } else if b.kind <= q::TYPE_HIGH_CUT {
        // Notch and band pass are one filter whatever the slope: they have none to set.
        slope_box(app, ui, cx, slot, b.slope, row[1]);
    }
    field(app, ui, cx, slot, row[2], Field::Q, b.q);
    y += VALUE_H + 8.0;

    // The type row and the place row.
    let tw = inner.width() / 7.0;
    for k in 0..q::NUM_TYPES {
        let r = Rect::from_min_size(pos2(inner.left() + tw * k as f32, y), vec2(tw, ROW_H)).shrink2(vec2(1.0, 0.0));
        if glyph_button(ui, r, &c, false, k, b.kind == k).clicked() {
            let mut list = vec![(bp(slot, cq::F_TYPE), k as f32)];
            if k > q::TYPE_HIGH_SHELF {
                list.push((bp(slot, cq::F_DYN), 0.0));
            }
            params(app, cx, &list);
        }
    }
    y += ROW_H + 6.0;
    let pw = inner.width() / 5.0;
    for k in 0..q::NUM_PLACES {
        let r = Rect::from_min_size(pos2(inner.left() + pw * k as f32, y), vec2(pw, ROW_H)).shrink2(vec2(1.0, 0.0));
        if glyph_button(ui, r, &c, true, k, b.place == k).clicked() {
            params(app, cx, &[(bp(slot, cq::F_PLACE), k as f32)]);
        }
    }
    y += ROW_H + 6.0;

    // On, Solo, Sweep, Dyn and remove: Sweep and Dyn only for a band with a gain.
    let soloed = choice(pv(cx.ins, "solo")) == slot as i32 + 1;
    let sweeping = st.sweeps.get(slot).is_some_and(|s| s.active);
    let mut items: Vec<u8> = vec![0, 1];
    if b.has_gain() {
        items.extend([2, 3]);
    }
    items.push(4);
    let bw = inner.width() / items.len() as f32;
    for (i, it) in items.iter().enumerate() {
        let r = Rect::from_min_size(pos2(inner.left() + bw * i as f32, y), vec2(bw, ROW_H)).shrink2(vec2(2.0, 0.0));
        match it {
            0 => {
                let label = if b.active() { tr("On") } else { tr("Off") };
                if button(ui, r, &c, Btn::new(label).on(b.active()).name(&format!("{label}, {}", tr("band on"))).key("band-on")).clicked() {
                    params(app, cx, &[(bp(slot, cq::F_ON), if b.active() { q::ON_BYPASSED as f32 } else { q::ON_ACTIVE as f32 })]);
                }
            }
            1 => {
                if button(ui, r, &c, Btn::new(tr("Solo")).on(soloed)).clicked() {
                    toggle_solo(app, cx, slot);
                }
            }
            2 => {
                let label = if sweeping { tr("Cut it") } else { tr("Sweep") };
                if button(ui, r, &c, Btn::new(label).on(sweeping).key("sweep")).clicked() {
                    toggle_sweep(app, cx, st, slot);
                }
            }
            3 => {
                if button(ui, r, &c, Btn::new(tr("Dyn")).on(b.dyn_).name(tr("Dyn, dynamic"))).clicked() {
                    toggle_dyn(app, cx, slot);
                }
            }
            _ => {
                let resp = button(ui, r, &c, Btn::new("").name(tr("Remove the band")));
                glyphs::cross(ui.painter(), r.center(), 3.5, if resp.hovered() || resp.has_focus() { c.danger } else { c.text_dim });
                if resp.clicked() {
                    remove_band(app, cx, st, slot);
                }
            }
        }
    }
    y += ROW_H;

    if b.has_gain() && b.dyn_ {
        y += 6.0;
        p.text(pos2(inner.left(), y + SUB_H * 0.5), Align2::LEFT_CENTER, tr("DYNAMICS"), regular(9.0), c.text_faint);
        y += SUB_H + 4.0;
        let row = thirds(y);
        let v = |id: &str| f64::from(pv(cx.ins, id));
        field(app, ui, cx, slot, row[0], Field::Thr, v(Field::Thr.param(slot)));
        field(app, ui, cx, slot, row[1], Field::Range, v(Field::Range.param(slot)));
        field(app, ui, cx, slot, row[2], Field::Att, v("dyn_attack"));
        y += VALUE_H + 6.0;
        let row2 = thirds(y);
        field(app, ui, cx, slot, row2[0], Field::Rel, v("dyn_release"));
    }
}

/// A value field in `r`: its label over the value. A drag is one undo step; a typed value or an
/// arrow key is one each.
fn field(app: &mut SoundApp, ui: &mut Ui, cx: &Cx, slot: usize, r: Rect, f: Field, value: f64) {
    let c = cx.c;
    ui.painter().text(pos2(r.left() + 2.0, r.top() + 5.0), Align2::LEFT_CENTER, f.label(), regular(9.0), c.text_faint);
    let Some(info) = cq::CLEANQ_INFO.param(f.param(slot)) else { return };
    let (lo, hi) = (f64::from(info.min), f64::from(info.max));
    let to = |v: f64| if f.log() { v.max(1e-6).log2() } else { v };
    let from = |v: f64| if f.log() { 2f64.powf(v) } else { v };
    let mut v = to(value);
    let speed = if f.log() { 0.01 } else { (hi - lo) / 300.0 };
    let dv = DragValue::new(&mut v)
        .range(to(lo)..=to(hi))
        .speed(speed)
        .custom_formatter(move |v, _| f.format(from(v)))
        .custom_parser(move |s| f.parse(s).map(to));
    let vr = Rect::from_min_max(pos2(r.left(), r.top() + 12.0), r.max);
    let resp = ui.put(vr, dv);
    let shown = f.format(value);
    resp.widget_info(|| {
        let mut i = WidgetInfo::labeled(Role::SpinButton, true, f.label());
        i.value = Some(value);
        i.current_text_value = Some(shown.clone());
        i
    });
    if resp.drag_started() {
        end_gesture(app);
    }
    if resp.changed() {
        let new = from(v).clamp(lo, hi) as f32;
        if resp.dragged() {
            params_merged(app, cx, &[(f.param(slot), new)], &format!("field-{f:?}-{slot}"));
        } else {
            params(app, cx, &[(f.param(slot), new)]);
        }
    }
    if resp.drag_stopped() {
        end_gesture(app);
    }
}

/// The slope a cut shows in place of the gain.
fn slope_box(app: &mut SoundApp, ui: &mut Ui, cx: &Cx, slot: usize, slope: i32, r: Rect) {
    let c = cx.c;
    let label = tr("Slope");
    ui.painter().text(pos2(r.left() + 2.0, r.top() + 5.0), Align2::LEFT_CENTER, label, regular(9.0), c.text_faint);
    let Some(info) = cq::CLEANQ_INFO.param(bp(slot, cq::F_SLOPE)) else { return };
    let text = |i: i32| info.choices.get(i.max(0) as usize).map_or("", |s| tr(s));
    let vr = Rect::from_min_max(pos2(r.left(), r.top() + 12.0), r.max);
    let mut chosen = None;
    let resp = ui
        .scope_builder(UiBuilder::new().max_rect(vr), |ui| {
            // Leave Space for playback while this plugin control has focus.
            // Keep the value and its arrow on one line inside the narrow band card.
            ui.spacing_mut().button_padding.x = 2.0;
            ui.spacing_mut().item_spacing.x = 3.0;
            ui.spacing_mut().icon_width = 14.0;
            ui.spacing_mut().interact_size.y = vr.height();
            egui::ComboBox::from_id_salt(("cleanq-slope", slot))
                .width(vr.width())
                .popup_style(crate::controls::list_style(ui))
                .selected_text(egui::RichText::new(text(slope)).font(regular(10.5)))
                .truncate()
                .show_ui(ui, |ui| {
                    crate::controls::list_rows(ui, |ui| {
                        for i in 0..q::NUM_SLOPES {
                            if ui.choice(i == slope, text(i)).clicked() {
                                chosen = Some(i);
                            }
                        }
                    });
                })
        })
        .inner
        .response;
    let shown = text(slope).to_string();
    resp.widget_info(|| {
        let mut i = WidgetInfo::labeled(Role::ComboBox, true, label);
        i.current_text_value = Some(shown.clone());
        i
    });
    if let Some(i) = chosen {
        params(app, cx, &[(bp(slot, cq::F_SLOPE), i as f32)]);
    }
}

/// A type or place button: its glyph, lit when chosen. The row is a radio group.
fn glyph_button(ui: &mut Ui, r: Rect, c: &CleanQColours, place: bool, index: i32, selected: bool) -> egui::Response {
    let name = if place {
        cq::CLEANQ_INFO.param(bp(0, cq::F_PLACE)).and_then(|p| p.choices.get(index.max(0) as usize)).map_or("", |s| tr(s))
    } else {
        type_name(index)
    };
    let resp = ui.interact(r, ui.scope_id().with(("cleanq-glyph", place, index)), Sense::click());
    resp.widget_info(|| WidgetInfo::selected(Role::RadioButton, true, selected, name));
    let p = ui.painter();
    let hovering = resp.hovered() || resp.has_focus();
    p.rect_filled(r, CornerRadius::same(5), if selected { c.accent } else { c.field });
    let edge = if selected {
        c.accent
    } else if hovering {
        c.border_hover
    } else {
        c.border
    };
    p.rect_stroke(r, CornerRadius::same(5), Stroke::new(1.0, edge), StrokeKind::Inside);
    let ink = if selected {
        c.on_accent
    } else if hovering {
        c.text_bright
    } else {
        c.text_dim
    };
    let area = r.shrink2(vec2(r.width() * 0.17, r.height() * 0.22));
    if place {
        glyphs::draw_place(p, index, area, ink);
    } else {
        glyphs::draw_type(p, index, area, ink);
    }
    widgets::focus_ring(ui, r, c, &resp);
    resp
}
