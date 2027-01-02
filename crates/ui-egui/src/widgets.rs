//! Small custom widgets in the studio style.

use crate::icons;
use crate::theme::{Tokens, bold, regular};
use egui::{Align2, Color32, CornerRadius, Mesh, Painter, Rect, Response, Sense, Stroke, StrokeKind, Ui, Vec2, pos2, vec2};

/// `c` moved towards white (`k > 0`) or black (`k < 0`).
pub fn shade(c: Color32, k: f32) -> Color32 {
    if k >= 0.0 { c.lerp_to_gamma(Color32::WHITE, k) } else { c.lerp_to_gamma(Color32::BLACK, -k) }
}

fn quad(mesh: &mut Mesh, r: Rect, [tl, tr, bl, br]: [Color32; 4]) {
    let i = mesh.vertices.len() as u32;
    for (p, c) in [(r.left_top(), tl), (r.right_top(), tr), (r.left_bottom(), bl), (r.right_bottom(), br)] {
        mesh.colored_vertex(p, c);
    }
    mesh.add_triangle(i, i + 1, i + 2);
    mesh.add_triangle(i + 1, i + 2, i + 3);
}

/// Fills `r` with a vertical gradient from `top` to `bottom`.
pub fn vgradient(p: &Painter, r: Rect, top: Color32, bottom: Color32) {
    let mut mesh = Mesh::default();
    quad(&mut mesh, r, [top, top, bottom, bottom]);
    p.add(mesh);
}

/// A rounded rectangle shaded from `top` to `bottom`, with egui's anti-aliased edges.
pub fn rounded_vgradient(p: &Painter, r: Rect, radius: impl Into<egui::CornerRadius>, top: Color32, bottom: Color32) {
    let options = p.ctx().tessellation_options(|o| *o);
    let mut tessellator = egui::epaint::Tessellator::new(p.pixels_per_point(), options, [1, 1], Vec::new());
    let mut mesh = Mesh::default();
    tessellator.tessellate_rect(&egui::epaint::RectShape::filled(r, radius, Color32::WHITE), &mut mesh);
    for v in &mut mesh.vertices {
        let k = ((v.pos.y - r.min.y) / r.height()).clamp(0.0, 1.0);
        v.color = top.lerp_to_gamma(bottom, k).gamma_multiply(v.color.a() as f32 / 255.0);
    }
    p.add(mesh);
}

/// A raised key as Pro Tools draws them: a dark rim, a face shaded from `faces[0]` to `faces[1]`
/// and a lit top edge. Returns the face's top colour.
pub fn raised_key(p: &Painter, r: Rect, faces: [Color32; 2], hovered: bool) -> Color32 {
    let [top, bottom] = if hovered { faces.map(|c| shade(c, 0.06)) } else { faces };
    p.rect_filled(r, 3.0, shade(Tokens::current().slot_well, -0.3));
    rounded_vgradient(p, r.shrink(1.0), 2.0, top, bottom);
    p.hline(r.min.x + 2.0..=r.max.x - 2.0, r.min.y + 1.5, Stroke::new(1.0, shade(top, 0.17)));
    top
}

/// The dark rim behind a button made of several segments that fill `r`, drawn before them.
pub fn segments_rim(p: &Painter, r: Rect) {
    p.rect_filled(r.expand(1.0), 3.0, shade(Tokens::current().slot_well, -0.3));
}

/// One segment of a button drawn like a [`raised_key`], flush with its neighbours: rounded only at the button's
/// `first` and `last` ends, with a lit line at its left edge where it meets the segment before.
pub fn key_segment(p: &Painter, r: Rect, faces: [Color32; 2], hovered: bool, [first, last]: [bool; 2]) {
    let [top, bottom] = if hovered { faces.map(|c| shade(c, 0.06)) } else { faces };
    let end = |round: bool| if round { 2 } else { 0 };
    rounded_vgradient(p, r, egui::CornerRadius { nw: end(first), sw: end(first), ne: end(last), se: end(last) }, top, bottom);
    p.hline(r.x_range(), r.min.y + 0.5, Stroke::new(1.0, shade(top, 0.17)));
    if !first {
        p.vline(r.min.x + 0.5, r.y_range(), Stroke::new(1.0, shade(top, 0.25)));
    }
}

/// A groove across a raised key whose face starts at `top`: a dark line, then a light one.
pub fn groove(p: &Painter, x: f32, ys: impl Into<egui::Rangef>, top: Color32) {
    let ys = ys.into();
    p.vline(x, ys, Stroke::new(1.0, shade(top, -0.42)));
    p.vline(x + 1.0, ys, Stroke::new(1.0, shade(top, 0.12)));
}

pub fn inset(p: &Painter, r: Rect, fill: Color32) {
    let t = Tokens::current();
    p.rect(r, 2.0, fill, Stroke::new(1.0, t.border), StrokeKind::Inside);
    p.hline(r.min.x + 1.0..=r.max.x - 1.0, r.min.y + 1.5, Stroke::new(1.0, Color32::from_black_alpha(60)));
    p.hline(r.min.x + 2.0..=r.max.x - 2.0, r.max.y + 0.5, Stroke::new(1.0, t.edge_light));
}

pub fn key_fill(resp: &Response) -> Color32 {
    let t = Tokens::current();
    if resp.hovered() { t.button_hi } else { t.button }
}

/// The [`shade`] of a pressed key's face, top and bottom of its gradient.
pub const PRESSED_SHADE: [f32; 2] = [-0.14, 0.02];

/// A key in `fill`, softly lit from above; it sinks while pressed and shows the keyboard focus.
pub fn key(p: &Painter, r: Rect, resp: &Response, fill: Color32) {
    key_unfocused(p, r, resp, fill);
    show_focus(p, r, resp);
}

/// [`key`] for a caller that shows the focus itself.
pub(crate) fn key_unfocused(p: &Painter, r: Rect, resp: &Response, fill: Color32) {
    let face = r.shrink(1.0);
    if resp.is_pointer_button_down_on() {
        let [top, bottom] = PRESSED_SHADE;
        vgradient(p, face, shade(fill, top), shade(fill, bottom));
    } else {
        p.rect_filled(face, 0.0, fill);
        key_light(p, face);
    }
    p.rect_stroke(r, 3.0, Stroke::new(1.0, Tokens::current().button_border), StrokeKind::Inside);
}

/// Light from above over a key face already filled with its colour.
fn key_light(p: &Painter, face: Rect) {
    vgradient(p, face, Color32::from_white_alpha(26), Color32::from_black_alpha(31));
    p.hline(face.min.x + 1.0..=face.max.x - 1.0, face.min.y + 0.5, Stroke::new(1.0, Color32::from_white_alpha(30)));
}

/// The background, border and icon colour of an icon button in one interaction state.
#[derive(Clone, Copy, Debug, PartialEq)]
struct ButtonVisuals {
    fill: Color32,
    stroke: Stroke,
    icon: Color32,
}

/// The look of an icon button in each state. Selection takes precedence over press and hover.
#[derive(Clone, Copy, Debug)]
struct IconButtonStyle {
    normal: ButtonVisuals,
    hovered: ButtonVisuals,
    /// `None` keeps the hover or normal look while pressed.
    pressed: Option<ButtonVisuals>,
    selected: ButtonVisuals,
    corner_radius: CornerRadius,
}

impl IconButtonStyle {
    fn visuals(&self, selected: bool, hovered: bool, pressed: bool) -> ButtonVisuals {
        if selected {
            self.selected
        } else if let Some(visuals) = self.pressed.filter(|_| pressed) {
            visuals
        } else if hovered {
            self.hovered
        } else {
            self.normal
        }
    }
}

/// An icon-only button painted in SoundCraft's own colours. The label is its accessible name; the caller paints the
/// icon, attaches a tooltip and dispatches from the response. Selection is the caller's.
struct IconButton<'a> {
    label: &'a str,
    size: Vec2,
    selected: bool,
    style: &'a IconButtonStyle,
    single_shape_frame: bool,
}

impl<'a> IconButton<'a> {
    fn new(label: &'a str, size: Vec2, style: &'a IconButtonStyle) -> Self {
        Self { label, size, selected: false, style, single_shape_frame: false }
    }

    fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    /// Paints fill and border as one rectangle, keeping the edge tessellation of a `Painter::rect`.
    fn single_shape_frame(mut self) -> Self {
        self.single_shape_frame = true;
        self
    }

    /// Paints the button and returns its response. `paint_icon` gets the button's rect and the icon tint. A
    /// non-finite, non-positive or oversized (over 4096 points) size gives an inert zero-size response.
    fn show(self, ui: &mut Ui, paint_icon: impl FnOnce(&Ui, Rect, Color32)) -> Response {
        let valid = self.size.is_finite() && self.size.x > 0.0 && self.size.y > 0.0 && self.size.x <= 4096.0 && self.size.y <= 4096.0;
        let (rect, response) =
            ui.allocate_exact_size(if valid { self.size } else { Vec2::ZERO }, if valid { Sense::click() } else { Sense::hover() });
        response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, valid && ui.is_enabled(), self.selected, self.label));
        if !valid {
            return response;
        }
        let visuals = self.style.visuals(self.selected, response.hovered(), response.is_pointer_button_down_on());
        let stroke = bounded_stroke(visuals.stroke, rect);
        if self.single_shape_frame {
            ui.painter().rect(rect, self.style.corner_radius, visuals.fill, stroke, StrokeKind::Inside);
        } else {
            if visuals.fill != Color32::TRANSPARENT {
                ui.painter().rect_filled(rect, self.style.corner_radius, visuals.fill);
            }
            if !stroke.is_empty() {
                ui.painter().rect_stroke(rect, self.style.corner_radius, stroke, StrokeKind::Inside);
            }
        }
        paint_icon(ui, rect, visuals.icon);
        // Not in the accent: a lit button is filled with it.
        if rect.width() > 4.0 && rect.height() > 4.0 {
            show_focus(ui.painter(), rect, &response);
        }
        response
    }
}

/// `stroke` no wider than half of `rect`'s smaller side; none when its width is not positive.
fn bounded_stroke(stroke: Stroke, rect: Rect) -> Stroke {
    if stroke.width.is_finite() && stroke.width > 0.0 {
        Stroke::new(stroke.width.min(rect.width().min(rect.height()) * 0.5), stroke.color)
    } else {
        Stroke::NONE
    }
}

/// Local colors for shared icon-button interaction; transport-specific states stay in the toolbar.
fn button_style(selected_fill: Color32, normal_icon: Color32, radius: u8) -> IconButtonStyle {
    let t = Tokens::current();
    let visuals = |fill, icon| ButtonVisuals { fill, stroke: Stroke::new(1.0, t.button_border), icon };
    IconButtonStyle {
        normal: visuals(t.button, normal_icon),
        hovered: visuals(t.button_hi, normal_icon),
        pressed: Some(visuals(shade(t.button, -0.1), normal_icon)),
        selected: visuals(selected_fill, Color32::WHITE),
        corner_radius: CornerRadius::same(radius),
    }
}

/// Ends the undo step `key` of the value field `resp` once its drag or its typing is over. In a field that is typed
/// in, a drag selects text and ends nothing. The step of something else, such as an automation pass, goes on.
pub(crate) fn end_value_edit(engine: &mut soundcraft_engine::Engine, resp: &Response, key: &str) {
    let ended = resp.lost_focus() || (resp.drag_stopped() && !resp.has_focus());
    if ended && engine.merge_key() == Some(key) {
        engine.end_merge();
    }
}

/// Give a bare text field an accessible name without changing its visible layout.
///
/// `TextEdit` alone has a text-input node but no label; kittest 0.37 panics on a visible unnamed
/// input after a settled step. A hint or a real adjacent label is preferred where the design has
/// one; this covers fields whose name lives in the dialog title or a painted heading.
pub(crate) fn named_text_field(resp: egui::Response, name: &str) -> egui::Response {
    let _ = resp.ctx.accesskit_node_builder(resp.id, |node| node.set_label(name));
    resp
}

/// Give the slider `resp` the value the window shows for it ("On", "-6 dB"): without it a screen reader reads the bare
/// number.
pub(crate) fn say_value(resp: &Response, shown: impl FnOnce() -> String) {
    let _ = resp.ctx.accesskit_node_builder(resp.id, |node| {
        // While its number box has the focus, `resp` is that box, which says what is typed in it.
        if node.role() == egui::accesskit::Role::Slider {
            node.set_value(shown());
        }
    });
}

/// A toolbar button with an icon; `on` draws the blue selected state.
pub fn icon_button(ui: &mut Ui, size: egui::Vec2, icon: &str, on: bool, tip: &str) -> Response {
    let t = Tokens::current();
    let tip = crate::localization::text(tip);
    let style = button_style(t.accent, t.text, 3);
    let resp = IconButton::new(tip, size, &style).selected(on).single_shape_frame().show(ui, |ui, r, tint| {
        key_light(ui.painter(), r.shrink(1.0));
        let s = r.height().min(r.width()) * 0.78;
        icons::draw(ui.painter(), Rect::from_center_size(r.center(), vec2(s, s)), icon, tint);
    });
    resp.on_hover_text(tip)
}

/// Whether a transport key acts this frame: once, when a press that started on it is let go over
/// it, however long it was held, or when the keyboard or a screen reader presses it.
///
/// egui counts a press held longer than its click window as no click at all, so `clicked()` alone
/// would let a held key do nothing. Sensing drags too turns such a press into a drag, which ends
/// on the release; letting go off the key cancels it, as with a click. Only the primary button
/// acts, as with a click.
pub fn acts_on_release(resp: &Response) -> bool {
    let resp = resp.interact(Sense::click_and_drag());
    resp.clicked()
        || (resp.drag_stopped_by(egui::PointerButton::Primary) && resp.interact_pointer_pos().is_some_and(|p| resp.interact_rect.contains(p)))
}

/// A compact close/delete button: craft-ui's icon button with the shared close icon.
///
/// The cross is a drawn icon, not a typeset U+2715, which egui's bundled face lacks. `label` is the accessible name;
/// craft-ui shows it as the tooltip of a button that paints no text. The translated label stays borrowed, so a long
/// list of these allocates nothing per frame.
pub fn close_button(ui: &mut Ui, label: &'static str) -> Response {
    use craft_ui::contract::{Props as _, Show as _};
    craft_ui::buttons::IconButton::new(craft_behavior::IconId::new("close")).label(crate::localization::text(label)).show(ui).response
}

/// The rendered size of [`close_button`] in `ui`, for aligning fixed-height list rows and columns.
pub(crate) fn close_button_size(ui: &Ui) -> egui::Vec2 {
    use craft_ui::contract::Show as _;
    craft_ui::buttons::IconButton::new(craft_behavior::IconId::new("close")).measure_in(ui, craft_behavior::Proposal::Ideal)
}

/// A long list in `area` that builds only the rows in sight, each `height` high. `add` draws a row and says whether the
/// keyboard focus or a drag is in it. That row and its neighbors are built out of sight too: Tab goes on through the
/// whole list, and scrolling doesn't take a field away while something is typed there or its value is dragged.
pub(crate) fn long_list(ui: &mut Ui, area: egui::ScrollArea, height: f32, count: usize, mut add: impl FnMut(&mut Ui, usize) -> bool) {
    let gap = ui.spacing().item_spacing.y;
    area.show_viewport(ui, |ui, view| {
        ui.set_height(((height + gap) * count as f32 - gap).max(0.0));
        let key = ui.scope_id().with("focused_rows");
        let first = (view.min.y / (height + gap)).floor().max(0.0) as usize;
        let last = ((view.max.y / (height + gap)).ceil().max(0.0) as usize + 1).min(count);
        let mut rows: Vec<usize> = (first.min(last)..last).collect();
        // Two while the focus moves: the row that loses it is built once more, to take over what was typed.
        for row in ui.data(|d| d.get_temp::<Vec<usize>>(key)).unwrap_or_default() {
            rows.extend(row.saturating_sub(1)..(row + 2).min(count));
        }
        rows.sort_unstable();
        rows.dedup();
        let list = ui.max_rect();
        let mut focused = Vec::new();
        for row in rows {
            let place = Rect::from_min_size(pos2(list.left(), list.top() + row as f32 * (height + gap)), vec2(list.width(), height));
            // An id of its own: which rows are built must not change those of the others.
            let builder = egui::UiBuilder::new().scope_id(ui.scope_id().with(row)).max_rect(place);
            if ui.scope_builder(builder, |ui| add(ui, row)).inner {
                focused.push(row);
            }
        }
        ui.data_mut(|d| if focused.is_empty() { d.remove::<Vec<usize>>(key) } else { _ = d.insert_temp(key, focused) });
    });
}

/// A control the keyboard moves to is scrolled into view, sideways too. Says whether it has the focus, also while
/// another app is in front: a field in a [`long_list`] keeps what was typed until the focus moves on.
pub(crate) fn follow_focus(resp: &Response) -> bool {
    if resp.gained_focus() {
        resp.scroll_to_me(None);
    }
    resp.ctx.memory(|m| m.has_focus(resp.id))
}

/// The button that carries out a dialog (OK, Recover): the accent, with text that reads on it.
pub(crate) fn primary_button(label: &str) -> crate::controls::Action {
    let t = Tokens::current();
    crate::controls::Action::new(egui::RichText::new(label).strong().color(t.on_selection)).fill(t.accent)
}

/// Lay out a track name with an italic face when its signal path is inactive.
pub(crate) fn track_name_galley(painter: &egui::Painter, name: &str, size: f32, color: Color32, inactive: bool) -> std::sync::Arc<egui::Galley> {
    let format = egui::TextFormat { font_id: bold(size), color, italics: inactive, ..Default::default() };
    painter.layout_job(egui::text::LayoutJob::single_section(name.to_owned(), format))
}

/// Gives a hand-painted click area the push-button role and `name`, so screen readers hear a named
/// button instead of an unnamed object of unknown type. `name` is already translated.
pub fn expose_button(resp: &Response, name: &str) {
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, resp.enabled(), name));
}

/// Gives a hand-painted on/off control the toggle-button role, `name` and its pressed state.
pub fn expose_toggle(resp: &Response, name: &str, on: bool) {
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, resp.enabled(), on, name));
}

/// Gives a hand-painted control that opens a menu the button role, `name` and a menu popup.
pub fn expose_menu_button(resp: &Response, name: &str) {
    expose_button(resp, name);
    resp.ctx.accesskit_node_builder(resp.id, |b| b.set_has_popup(egui::accesskit::HasPopup::Menu));
}

/// Reports a button that runs an action (and stays up) as a push button. The shared icon and text
/// buttons always report a pressed state, which screen readers announce as a toggle button.
pub fn as_push_button(resp: Response) -> Response {
    resp.ctx.accesskit_node_builder(resp.id, |b| b.clear_toggled());
    resp
}

/// An icon button that runs an action and has no on/off state, such as Zoom In or Rewind.
pub fn icon_action(ui: &mut Ui, size: egui::Vec2, icon: &str, tip: &str) -> Response {
    as_push_button(icon_button(ui, size, icon, false, tip))
}

/// Square text toggle used for S / M / I / record etc.
pub fn text_toggle(ui: &mut Ui, size: egui::Vec2, text: &str, on: bool, on_color: Color32, tip: &str) -> Response {
    let t = Tokens::current();
    let (r, resp) = ui.allocate_exact_size(size, Sense::click());
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), on, tip));
    // A see-through accent is blended with the panel colour here: the key also sits on other colours, such as the
    // toolbar's, and its letters must read there too.
    let lit = crate::theme::composite(on_color, t.panel_bg);
    key(ui.painter(), r, &resp, if on { lit } else { key_fill(&resp) });
    let col = if on { t.text_on(lit) } else { t.text };
    ui.painter().text(r.center(), Align2::CENTER_CENTER, text, bold((size.y * 0.62).clamp(8.0, 13.0)), col);
    resp.on_hover_text(tip)
}

/// Record-enable button (red dot); the caller owns track arming and command dispatch.
pub fn rec_toggle(ui: &mut Ui, size: egui::Vec2, on: bool, tip: &str) -> Response {
    let t = Tokens::current();
    let style = button_style(t.rec, t.rec_light, 2);
    let resp = IconButton::new(tip, size, &style).selected(on).single_shape_frame().show(ui, |ui, r, tint| {
        key_light(ui.painter(), r.shrink(1.0));
        let rad = size.y * 0.24;
        if on {
            ui.painter().circle_filled(r.center(), rad, tint);
        } else {
            rounded_vgradient(ui.painter(), Rect::from_center_size(r.center(), Vec2::splat(2.0 * rad)), 2.0 * rad, tint, t.rec_deep);
        }
        ui.painter().circle_stroke(r.center(), rad, Stroke::new(1.0, Color32::from_black_alpha(90)));
    });
    resp.on_hover_text(tip)
}

/// [`rec_toggle`] of a track in Record Safe: greyed out, and said to assistive technology.
pub(crate) fn record_safe_button(ui: &mut Ui, size: egui::Vec2, tip: &str) -> Response {
    let t = Tokens::current();
    let style = button_style(t.rec, t.text_dim, 2);
    let resp = IconButton::new(tip, size, &style).selected(false).single_shape_frame().show(ui, |ui, r, _| {
        key_light(ui.painter(), r.shrink(1.0));
        crate::solo_mute::paint_record_safe(ui.painter(), r.center(), size.y * 0.27);
    });
    crate::solo_mute::describe_record_safe(&resp);
    resp.on_hover_text(tip)
}

/// A dropdown-looking selector box. Returns the response (caller opens a menu on click).
pub fn selector_box(ui: &mut Ui, width: f32, height: f32, text: &str, color: Color32) -> Response {
    selector_box_with_tooltip(ui, width, height, text, color, text)
}

/// A selector with a compact visible label and the complete meaning on hover.
pub(crate) fn selector_box_with_tooltip(ui: &mut Ui, width: f32, height: f32, text: &str, color: Color32, tooltip: &str) -> Response {
    selector_box_named(ui, width, height, text, color, SelectorLabels { name: tooltip, value: text, tooltip })
}

/// The accessibility strings for a custom selector: its unique name, current value and hover text.
#[derive(Clone, Copy)]
pub(crate) struct SelectorLabels<'a> {
    pub name: &'a str,
    pub value: &'a str,
    pub tooltip: &'a str,
}

/// `text` laid out on one line at most `width` wide, ending in "…" where it does not fit.
pub(crate) fn one_line(painter: &egui::Painter, text: &str, font: egui::FontId, color: Color32, width: f32) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple(text.to_owned(), font, color, width.max(1.0));
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    job.wrap.overflow_character = Some('…');
    painter.layout_job(job)
}

/// A selector whose accessible name is unique (for example per track), with its current value
/// published separately in the accessibility tree.
pub(crate) fn selector_box_named(ui: &mut Ui, width: f32, height: f32, text: &str, color: Color32, labels: SelectorLabels<'_>) -> Response {
    selector_box_hovering(ui, width, height, text, [color; 2], labels)
}

/// [`selector_box_named`] whose text is `colors[0]`, or `colors[1]` while the pointer is on it.
pub(crate) fn selector_box_hovering(ui: &mut Ui, width: f32, height: f32, text: &str, colors: [Color32; 2], labels: SelectorLabels<'_>) -> Response {
    let t = Tokens::current();
    // `text` and `value` can be user-defined route or group names (a bus called "Read"), so they
    // are shown unchanged. Callers pass every label already translated.
    let SelectorLabels { name, value, tooltip } = labels;
    let (r, resp) = ui.allocate_exact_size(vec2(width, height), Sense::click());
    // The compact visible text can be an abbreviation ("t/l"); the full meaning on hover is the
    // accessible name, not the tooltip. `current_text_value` tells a screen reader the selection.
    resp.widget_info(|| {
        let mut info = egui::WidgetInfo::labeled(egui::Role::ComboBox, ui.is_enabled(), name);
        info.current_text_value = Some(value.to_string());
        info
    });
    key(ui.painter(), r, &resp, key_fill(&resp));
    let color = colors[usize::from(resp.hovered())];
    let tr = Rect::from_min_max(pos2(r.max.x - height * 0.8, r.min.y), r.max);
    icons::draw(ui.painter(), tr.shrink(height * 0.15), "triangle_down", t.text_dim);
    let text_rect = Rect::from_min_max(r.min + vec2(3.0, 1.0), pos2(tr.left() - 2.0, r.bottom() - 1.0));
    let galley = one_line(ui.painter(), text, regular((height * 0.62).clamp(8.0, 12.0)), color, text_rect.width());
    let pos = text_rect.center() - galley.size() * 0.5;
    ui.painter().with_clip_rect(r.shrink(1.0)).galley(pos, galley, color);
    resp.on_hover_text(tooltip)
}

/// Rotary knob for pan / send pan (-1..1). Drag vertically; double-click resets. While Ctrl
/// (Command on a Mac) is held, a drag turns it a tenth as far, as on a [`fader`]. The arrow keys and assistive
/// technology turn it as a slider in percent, like those of a [`surround_panner`].
pub fn pan_knob(ui: &mut Ui, size: f32, value: &mut f32, tip: &str) -> (Response, SliderPass) {
    let t = Tokens::current();
    let (r, resp) = ui.allocate_exact_size(vec2(size, size), Sense::click_and_drag());
    let scale = Scale::Percent { min: -1.0 };
    slider_info(ui, &resp, tip, *value, scale);
    let pointer = if resp.double_clicked() {
        Some(0.0)
    } else if resp.dragged() {
        let d = resp.drag_delta();
        let fine = ui.input(|i| i.modifiers.command || i.modifiers.ctrl);
        Some((*value + (d.x - d.y) * if fine { 0.001 } else { 0.01 }).clamp(-1.0, 1.0))
    } else {
        None
    };
    let (to, pass) = slider_pass(ui, &resp, *value, scale, pointer);
    if let Some(to) = to {
        *value = to;
    }
    let p = ui.painter();
    let c = r.center();
    let rad = size * 0.42;
    let n = 24;
    let start = std::f32::consts::PI * 0.75;
    let sweep = std::f32::consts::PI * 1.5;
    let arc = |a0: f32, a1: f32| -> Vec<egui::Pos2> {
        (0..=n)
            .map(|i| {
                let a = a0 + (a1 - a0) * i as f32 / n as f32;
                c + vec2(a.cos(), a.sin()) * (rad + 2.5)
            })
            .collect()
    };
    let mid = start + sweep * 0.5;
    let at = start + sweep * (*value * 0.5 + 0.5);
    let (a0, a1) = if at < mid { (at, mid) } else { (mid, at) };
    p.add(egui::Shape::line(arc(start, start + sweep), Stroke::new(2.0, t.meter_bg)));
    p.add(egui::Shape::line(arc(a0, a1), Stroke::new(2.0, t.counter_text)));
    p.circle_filled(c + vec2(0.0, 1.0), rad, Color32::from_black_alpha(90));
    rounded_vgradient(p, Rect::from_center_size(c, Vec2::splat(2.0 * rad)), 2.0 * rad, shade(t.knob_bg, 0.14), shade(t.knob_bg, -0.2));
    p.circle_stroke(c, rad - 0.75, Stroke::new(1.5, t.knob_ring));
    let d = vec2(at.cos(), at.sin());
    p.line_segment([c + d * rad * 0.15, c + d * (rad - 2.5)], Stroke::new(2.0, t.knob_pointer));
    show_focus(p, r, &resp);
    (resp.on_hover_text(tip), pass)
}

/// Format a pan value like a console: "<45", "0", "45>".
pub fn pan_text(v: f32) -> String {
    let n = (v * 100.0).round() as i32;
    match n {
        0 => "0".into(),
        n if n < 0 => format!("<{}", -n),
        n => format!("{n}>"),
    }
}

/// The dB marks of a meter's scale, also ruled across its bar.
const METER_MARKS: [f32; 8] = [0.0, -5.0, -10.0, -15.0, -20.0, -30.0, -40.0, -60.0];

/// The bar of a [`meter`] drawn in `r`, below its clip light.
fn meter_bar(r: Rect) -> Rect {
    Rect::from_min_max(pos2(r.min.x + 1.0, r.min.y + 5.0), pos2(r.max.x - 1.0, r.max.y - 1.0))
}

/// The marks that fit on `bar`, at least 9 pt apart from the top down, with their heights.
fn meter_marks(bar: Rect) -> impl Iterator<Item = (f32, f32)> {
    let mut last = f32::NEG_INFINITY;
    METER_MARKS.into_iter().filter_map(move |db| {
        let y = bar.max.y - bar.height() * meter_pos(db);
        (y - last >= 9.0).then(|| {
            last = y;
            (db, y)
        })
    })
}

/// Vertical peak meter as Pro Tools draws it: a clip light above a bar that lights green, yellow
/// and red over dark tints of those zones, ruled at the scale's marks. Values are linear peaks.
pub fn meter(ui: &Ui, r: Rect, level: f32, hold: f32, clip: bool) {
    let t = Tokens::current();
    let p = ui.painter();
    p.rect_filled(Rect::from_min_max(r.min, pos2(r.max.x, r.min.y + 3.0)), 1.0, if clip { t.meter_red } else { t.meter_clip_off });
    p.rect_filled(Rect::from_min_max(pos2(r.min.x, r.min.y + 4.0), r.max), 0.0, t.meter_bg);
    let bar = meter_bar(r);
    let y = |pos: f32| bar.max.y - bar.height() * pos;
    let (amber, red) = (meter_pos(-12.0), meter_pos(-3.0));
    let zones = [(0.0, amber, t.meter_green), (amber, red, t.meter_yellow), (red, 1.0, t.meter_red)];
    let lit = level_pos(level);
    let unlit = if t.meter_bg.intensity() > 0.5 { 0.08 } else { 0.18 };
    let mut mesh = Mesh::default();
    for (lo, hi, color) in zones {
        let top = lit.clamp(lo, hi);
        quad(&mut mesh, Rect::from_x_y_ranges(bar.x_range(), y(top)..=y(lo)), [color; 4]);
        quad(&mut mesh, Rect::from_x_y_ranges(bar.x_range(), y(hi)..=y(top)), [color.gamma_multiply(unlit); 4]);
    }
    p.add(mesh);
    for (_, at) in meter_marks(bar).skip(1) {
        p.hline(bar.x_range(), p.round_to_pixel_center(at), Stroke::new(1.0, Color32::from_black_alpha(90)));
    }
    let held = level_pos(hold);
    if held > 0.01 {
        let color = zones.iter().find(|z| held <= z.1).map_or(t.meter_red, |z| z.2);
        p.rect_filled(Rect::from_x_y_ranges(bar.x_range(), y(held) - 1.0..=y(held) + 1.0), 0.0, color);
    }
}

/// The clip light along the top of the meter (or row of meters) drawn in `r`, as a control: while it is lit, a click or
/// the keyboard clears it. Returns true when a lit light was pressed. `name` names the meter for screen readers, which
/// also hear whether the light is lit. An unlit light takes no clicks and no keyboard focus, except that a light which
/// holds the focus keeps it: pressing it by keyboard turns it dark on the focused control rather than dropping the focus.
pub fn clip_light(ui: &mut Ui, r: Rect, id: egui::Id, clip: bool, name: &str) -> bool {
    // Taller than the 3-point light itself, so it is easy to hit.
    let band = Rect::from_min_max(r.min, pos2(r.max.x, r.min.y + 6.0));
    let live = clip || ui.memory(|m| m.has_focus(id));
    let resp = ui.interact(band, id, if live { Sense::click() } else { Sense::hover() });
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, live, clip, crate::localized_format!("{name} clip light", name = name)));
    if resp.has_focus() {
        focus_ring(ui.painter(), band);
    }
    let pressed = clip && resp.clicked();
    if clip {
        resp.on_hover_text(crate::localization::text("Clipped: click to clear the clip lights"));
    }
    pressed
}

/// The two tones of [`focus_ring`], outer then inner: one of them stands out from whatever the ring sits on (a panel,
/// a dark meter body, a lit or dark clip light), and they stand out from each other, in both themes.
pub(crate) fn focus_ring_colors(t: &Tokens) -> [Color32; 2] {
    [t.text, t.window_bg]
}

/// A two-tone keyboard-focus outline drawn just outside `r`, for small controls whose surroundings change between
/// light and dark (a clip light sits between a panel and a meter body).
pub(crate) fn focus_ring(p: &Painter, r: Rect) {
    let [outer, inner] = focus_ring_colors(&Tokens::current());
    p.rect_stroke(r.expand(1.0), 0.0, Stroke::new(1.0, inner), StrokeKind::Outside);
    p.rect_stroke(r.expand(2.0), 0.0, Stroke::new(1.0, outer), StrokeKind::Outside);
}

/// The tones of [`focus_ring`] along the inside of `r` while `resp` has the keyboard focus. Every control that paints
/// itself calls this: inside its own edge no neighbour paints over it, and no clip rectangle cuts it off.
pub(crate) fn show_focus(p: &Painter, r: Rect, resp: &Response) {
    show_focus_round(p, r, egui::CornerRadius::ZERO, resp);
}

/// [`show_focus`] for a control with round `corners`.
pub(crate) fn show_focus_round(p: &Painter, r: Rect, corners: egui::CornerRadius, resp: &Response) {
    if !resp.has_focus() {
        return;
    }
    let [outer, inner] = focus_ring_colors(&Tokens::current());
    p.rect_stroke(r, corners, Stroke::new(1.0, outer), StrokeKind::Inside);
    p.rect_stroke(r.shrink(1.0), inside(corners), Stroke::new(1.0, inner), StrokeKind::Inside);
}

/// The corners of a rectangle one point inside one with these `corners`.
pub(crate) fn inside(corners: egui::CornerRadius) -> egui::CornerRadius {
    let egui::CornerRadius { nw, ne, sw, se } = corners;
    egui::CornerRadius { nw: nw.saturating_sub(1), ne: ne.saturating_sub(1), sw: sw.saturating_sub(1), se: se.saturating_sub(1) }
}

/// The dB scale of a [`meter`] drawn in `r`, its numbers ending at `x`.
pub fn meter_scale(p: &Painter, r: Rect, x: f32) {
    let t = Tokens::current();
    for (db, y) in meter_marks(meter_bar(r)) {
        p.text(pos2(x - 3.0, y), Align2::RIGHT_CENTER, format!("{}", db.abs()), regular(8.0), t.text_dim);
        p.hline(x - 2.0..=x, y, Stroke::new(1.0, t.text_dim.gamma_multiply(0.7)));
    }
}

/// A linear peak → 0..1 meter position.
pub fn level_pos(v: f32) -> f32 {
    meter_pos(if v <= 1e-6 { -80.0 } else { 20.0 * v.log10() })
}

/// dB → 0..1 meter position (logarithmic-ish scale like hardware meters).
pub fn meter_pos(db: f32) -> f32 {
    if !db.is_finite() || db <= -80.0 {
        return 0.0;
    }
    if db >= 0.0 {
        return 1.0;
    }
    // -80..-40: bottom 10 %, -40..-20: 20 %, -20..0: 70 %.
    if db < -40.0 {
        (db + 80.0) / 40.0 * 0.1
    } else if db < -20.0 {
        0.1 + (db + 40.0) / 20.0 * 0.2
    } else {
        0.3 + (db + 20.0) / 20.0 * 0.7
    }
}

/// Clip gain fader taper: the top three quarters span -36..+36 dB evenly, the rest compresses to -144.
pub fn clip_gain_from_pos(pos: f32) -> f32 {
    let p = if pos.is_finite() { pos.clamp(0.0, 1.0) } else { 0.0 };
    if p >= 0.25 { -36.0 + (p - 0.25) / 0.75 * 72.0 } else { -36.0 - (1.0 - p / 0.25).powf(1.5) * 108.0 }
}

pub fn clip_gain_to_pos(db: f32) -> f32 {
    let db = if db.is_finite() { db.clamp(-144.0, 36.0) } else { -144.0 };
    if db >= -36.0 { 0.25 + (db + 36.0) / 72.0 * 0.75 } else { (1.0 - ((-36.0 - db) / 108.0).powf(1.0 / 1.5)) * 0.25 }
}

const FADER_CAP_H: f32 = 40.0;

/// The travel of a [`fader`] drawn in `r`: its cap's centre runs from the bottom (-inf) to the
/// top (+12 dB).
pub fn fader_slot(r: Rect) -> Rect {
    Rect::from_center_size(r.center(), vec2(4.0, r.height() - FADER_CAP_H))
}

/// A fader: returns the new dB value when it is dragged, stepped with the arrow keys or set by assistive technology,
/// also when a step finds it at the end of its range. `db` in -144..12. `name` is its accessible
/// name; it must be unique enough that a label query picks one strip's control.
pub fn fader(ui: &mut Ui, r: Rect, db: f32, id: egui::Id, name: &str) -> (Option<f32>, SliderPass) {
    track_fader(ui, r, db, id, name, false)
}

/// A track's volume [`fader`]; `record` draws its cap red, as a record-enabled audio track's
/// fader is while it shows and sets the record level, marks it with an
/// "R", and gives it the accessible description "Record level". A press holds to the level it
/// began on: while `record` differs from what it was then, the drag or click returns nothing.
pub fn track_fader(ui: &mut Ui, r: Rect, db: f32, id: egui::Id, name: &str, record: bool) -> (Option<f32>, SliderPass) {
    let (_, moved, pass) = track_fader_response(ui, r, db, id, name, record);
    (moved, pass)
}

/// [`fader`], with the fader's response too.
pub(crate) fn fader_response(ui: &mut Ui, r: Rect, db: f32, id: egui::Id, name: &str) -> (Response, Option<f32>, SliderPass) {
    track_fader_response(ui, r, db, id, name, false)
}

/// [`track_fader`], with the fader's response too.
pub(crate) fn track_fader_response(ui: &mut Ui, r: Rect, db: f32, id: egui::Id, name: &str, record: bool) -> (Response, Option<f32>, SliderPass) {
    let t = Tokens::current();
    let resp = ui.interact(r, id, Sense::click_and_drag());
    // Read before it is forgotten: a click is reported on the pass the button is already up.
    let press_key = id.with("pressed_level");
    let pressed_on = ui.data(|d| d.get_temp::<bool>(press_key));
    if !resp.is_pointer_button_down_on() {
        ui.data_mut(|d| d.remove::<bool>(press_key));
    } else if pressed_on.is_none() {
        ui.data_mut(|d| d.insert_temp(press_key, record));
    }
    slider_info(ui, &resp, name, db, Scale::Level);
    say_value(&resp, || format!("{} dB", db_text(db)));
    // Without one VoiceOver calls it a circular slider, which only a knob is.
    ui.ctx().accesskit_node_builder(resp.id, |node| node.set_orientation(egui::accesskit::Orientation::Vertical));
    if record {
        // The red cap is not the only sign: assistive technology reads which level the fader sets,
        // also when the record and play levels are equal.
        let _ = ui.ctx().accesskit_node_builder(id, |node| node.set_description(crate::localization::text("Record level")));
    }
    let p = ui.painter();
    let slot = fader_slot(r);
    let cap_w = (r.width() * 0.4).clamp(16.0, 18.0);
    p.rect_filled(slot, 2.0, t.fader_track);
    p.vline(slot.min.x + 0.5, slot.min.y + 1.0..=slot.max.y - 1.0, Stroke::new(1.0, Color32::from_black_alpha(120)));
    p.vline(slot.max.x + 0.5, slot.min.y + 2.0..=slot.max.y - 2.0, Stroke::new(1.0, Color32::from_white_alpha(18)));
    let numbers_x = slot.center().x - cap_w * 0.5 - 1.0;
    let mut last = f32::NEG_INFINITY;
    for mark in [12.0f32, 6.0, 0.0, -5.0, -10.0, -15.0, -20.0, -30.0, -40.0, -60.0] {
        let y = slot.max.y - slot.height() * soundcraft_model::fader_db_to_pos(mark);
        p.hline(slot.min.x - 6.0..=slot.min.x - 2.0, y, Stroke::new(1.0, t.text_dim.gamma_multiply(0.7)));
        if numbers_x - r.min.x >= 10.0 && y - last >= 9.0 {
            p.text(pos2(numbers_x, y), Align2::RIGHT_CENTER, format!("{}", mark.abs()), regular(8.0), t.text_dim);
            last = y;
        }
    }
    let pos = soundcraft_model::fader_db_to_pos(db);
    let y = slot.max.y - slot.height() * pos;
    let cap = Rect::from_center_size(pos2(slot.center().x, y), vec2(cap_w, FADER_CAP_H));
    p.rect_filled(cap.translate(vec2(0.0, 2.0)).expand(1.0), 4.0, Color32::from_black_alpha(80));
    let g = Color32::from_gray;
    p.rect_filled(cap, 3.0, g(34));
    let face = cap.shrink(1.0);
    let lower = Rect::from_x_y_ranges(face.x_range(), y + 1.0..=face.max.y - 2.0);
    if record {
        rounded_vgradient(p, face, 2.0, t.rec.lerp_to_gamma(Color32::WHITE, 0.35), t.rec.lerp_to_gamma(Color32::BLACK, 0.3));
        p.rect_filled(lower, 0.0, t.rec);
        // An "R" on the cap, so the mode shows without the colour.
        p.text(pos2(face.center().x, face.min.y + 9.0), Align2::CENTER_CENTER, "R", bold(10.0), Color32::BLACK);
    } else {
        rounded_vgradient(p, face, 2.0, g(236), g(104));
        vgradient(p, lower, g(214), g(150));
    }
    p.hline(face.min.x + 2.0..=face.max.x - 2.0, face.min.y + 1.5, Stroke::new(1.0, Color32::from_white_alpha(110)));
    p.hline(face.x_range(), y, Stroke::new(2.0, g(30)));
    for (x, dx) in [(cap.min.x, 2.5), (cap.max.x, -2.5)] {
        p.add(egui::Shape::convex_polygon(vec![pos2(x, y - 3.0), pos2(x + dx, y), pos2(x, y + 3.0)], g(34), Stroke::NONE));
    }
    if resp.has_focus() {
        focus_ring(p, cap);
    }
    // Arming, disarming or Link changed the level under a held button: it moves neither.
    let pointer = if pressed_on.is_some_and(|level| level != record) {
        None
    } else if resp.double_clicked() || (resp.clicked() && ui.input(|i| i.modifiers.alt)) {
        Some(0.0)
    } else if resp.dragged() {
        // `drag_delta` accumulates from the drag start. Apply only this frame's movement because
        // `db` is already the value committed by the preceding frame; otherwise a held fader
        // keeps reapplying the old movement and fights Touch/Latch automation.
        let (dy, fine) = ui.input(|i| (i.pointer.delta().y, i.modifiers.command || i.modifiers.ctrl));
        let dy = dy / slot.height() * if fine { 0.1 } else { 1.0 };
        let np = (pos - dy).clamp(0.0, 1.0);
        Some(soundcraft_model::fader_pos_to_db(np).clamp(-144.0, 12.0))
    } else {
        None
    };
    let (to, pass) = slider_pass(ui, &resp, db, Scale::Level, pointer);
    (resp, to.or(pass.stepped.then_some(db)), pass)
}

pub fn db_text(db: f32) -> String {
    if db <= -143.9 { "-inf".into() } else { format!("{db:.1}") }
}

/// Where a [`fine_slider`] drag is anchored: the pointer's x and the value there, whether the key
/// was held at the anchor, whether the drag moves the value from the anchor and not to the
/// pointer, and the pass that last drew the slider during the drag.
#[derive(Clone, Copy)]
struct FineDrag {
    x: f32,
    value: f64,
    fine: bool,
    relative: bool,
    pass: u64,
}

/// A horizontal slider that moves a tenth as far for the same drag while Ctrl (Command on a Mac)
/// is held, as a [`fader`] does, on the rail and on the value box. A press on the rail with the
/// key held, and pressing or releasing the key during a drag on the rail or the value box, leave
/// the value where it is, and the drag goes on from there. The value box shows the decimal places
/// that a tenth of a point's step needs, and a drag on the rail that the key has touched rounds
/// the value to them.
pub fn fine_slider(ui: &mut Ui, value: &mut f64, range: std::ops::RangeInclusive<f64>, text: &str) -> Response {
    FineSlider::new(value, range).text(text).show(ui)
}

/// A [`fine_slider`] with the options of `egui::Slider` that plug-in parameters use.
pub struct FineSlider<'a> {
    value: &'a mut f64,
    range: std::ops::RangeInclusive<f64>,
    text: &'a str,
    id_salt: Option<&'a str>,
    show_value: bool,
    logarithmic: bool,
    integer: bool,
    default: Option<f64>,
    suffix: &'a str,
    curve: Option<&'a soundcraft_dsp::ParamInfo>,
}

impl<'a> FineSlider<'a> {
    pub fn new(value: &'a mut f64, range: std::ops::RangeInclusive<f64>) -> Self {
        Self { value, range, text: "", id_salt: None, show_value: true, logarithmic: false, integer: false, default: None, suffix: "", curve: None }
    }

    /// Text after the number in the value box, as `egui::Slider::suffix`.
    pub fn suffix(mut self, suffix: &'a str) -> Self {
        self.suffix = suffix;
        self
    }

    /// The value that an Alt-click (Option-click on a Mac) on the slider or its value box sets,
    /// as a [`fader`] returns to 0 dB. While Alt is held, a drag leaves the value where it is, and
    /// an Alt-click on the value box does not open it for typing.
    pub fn default_value(mut self, default: f64) -> Self {
        self.default = Some(default);
        self
    }

    /// The label after the slider. It also tells sliders in the same `Ui` apart unless
    /// [`Self::id_salt`] is set.
    pub fn text(mut self, text: &'a str) -> Self {
        self.text = text;
        self
    }

    /// Tells sliders in the same `Ui` apart when they have no label.
    pub fn id_salt(mut self, salt: &'a str) -> Self {
        self.id_salt = Some(salt);
        self
    }

    /// Whether the value box is shown. Without it, a drag that the key has touched rounds the
    /// value only on a whole-number slider.
    pub fn show_value(mut self, show: bool) -> Self {
        self.show_value = show;
        self
    }

    /// A logarithmic rail, as `egui::Slider::logarithmic`, for a range above zero. A range that
    /// reaches zero or below stays linear.
    pub fn logarithmic(mut self, logarithmic: bool) -> Self {
        self.logarithmic = logarithmic;
        self
    }

    /// The rail follows the parameter's own travel ([`soundcraft_dsp::Taper::Curve`]) instead of a
    /// linear or logarithmic one, whatever [`Self::logarithmic`] says. The slider's range must be the parameter's. It never
    /// shows a value box.
    pub fn curve(mut self, param: &'a soundcraft_dsp::ParamInfo) -> Self {
        self.curve = Some(param);
        self
    }

    /// Whole numbers only, as `egui::Slider::integer`. Does nothing with [`Self::curve`]: egui would round the travel,
    /// which is 0 to 1, and only the two ends could be reached.
    pub fn integer(mut self) -> Self {
        self.integer = true;
        self
    }

    pub fn show(self, ui: &mut Ui) -> Response {
        let Self { value, range, text, id_salt, show_value, logarithmic, integer, default, suffix, curve } = self;
        // The rail is the curve's travel then, 0 to 1: egui must not round it, bend it or show it as the value.
        let straight = curve.is_none();
        let (integer, logarithmic, show_value) = (integer && straight, logarithmic && straight, show_value && straight);
        let id = ui.scope_id().with(("fine_slider", id_salt.unwrap_or(text)));
        let before = *value;
        let (fine, x) = ui.input(|i| (i.modifiers.command || i.modifiers.ctrl, i.pointer.interact_pos().map(|p| p.x)));
        let reset = default.is_some() && ui.input(|i| i.modifiers.alt);
        // A drag lasts through the pass that releases the button, where egui still sets the value
        // from the pointer. An anchor that the previous pass did not store was left by an earlier
        // drag, and is ignored.
        let pass = ui.ctx().cumulative_pass_nr();
        let mut drag = ui.data(|d| d.get_temp::<FineDrag>(id)).filter(|d| d.pass + 1 == pass);
        let (lo, hi) = (*range.start(), *range.end());
        let log = logarithmic && lo > 0.0 && hi > lo;
        // The handle's travel along the rail, as `egui::Slider` lays it out.
        let thickness = ui.text_style_height(&egui::TextStyle::Body).max(ui.spacing().interact_size.y);
        let travel = f64::from((ui.spacing().slider_width - 2.0 * thickness / 2.5).max(1.0));
        // Where a value sits along the rail (0 to 1), and back, as `egui::Slider` maps them.
        let span = if log { (hi / lo).ln() } else { hi - lo };
        let along = |v: f64| match curve {
            Some(p) => f64::from(p.to_normalized(v as f32)),
            None if span > 0.0 => {
                if log {
                    (v / lo).ln() / span
                } else {
                    (v - lo) / span
                }
            }
            None => 0.0,
        };
        let at = |n: f64| {
            let n = n.clamp(0.0, 1.0);
            match curve {
                Some(p) => f64::from(p.from_normalized(n as f32)),
                None if log => lo * (n * span).exp(),
                None => lo + n * span,
            }
        };
        // How far the value moves for one point of the rail at `v`.
        let per_point = |v: f64| if log { v * span / travel } else { span / travel };
        let scale = if fine { 0.1 } else { 1.0 };
        let decimals = if integer { 0 } else { (-(per_point(lo) * 0.1).log10()).ceil().clamp(0.0, 6.0) as usize };
        if let (Some(d), Some(x)) = (&mut drag, x) {
            if d.fine != fine || reset {
                *d = FineDrag { x, value: *value, fine, relative: true, pass };
            } else if d.relative && x == d.x {
                // Until the pointer moves, the value stays at the anchor as it was, unrounded.
                *value = d.value;
            } else if d.relative {
                let moved = at(along(d.value) + f64::from(x - d.x) / travel * scale);
                let moved = if show_value || integer { egui::emath::round_to_decimals(moved, decimals) } else { moved };
                *value = moved.clamp(lo, hi);
            }
        }
        // A screen reader sets the value of a curve's slider, not the travel, so its request is taken before the rail
        // reads it as travel. The rail's own id is known from the pass before, which put the slider in the tree.
        let rail_id = id.with("rail");
        if curve.is_some()
            && let Some(rail) = ui.data(|d| d.get_temp::<egui::Id>(rail_id))
        {
            use egui::accesskit::{Action, ActionData};
            ui.input_mut(|i| {
                i.events.retain(|e| match e {
                    egui::Event::AccessKitActionRequest(r) if r.action == Action::SetValue && r.target_node == rail.accesskit_id() => {
                        if let Some(ActionData::NumericValue(v)) = r.data
                            && v.is_finite()
                        {
                            *value = v.clamp(lo, hi);
                        }
                        false
                    }
                    _ => true,
                });
            });
        }
        let start = *value;
        let hold = reset || drag.is_some_and(|d| d.relative);
        let speed = per_point(*value) * scale;
        // egui draws only linear and logarithmic rails, so a curve's slider runs over the travel.
        let rail_range = if curve.is_some() { 0.0..=1.0 } else { range };
        let mut slider = egui::Slider::from_get_set(rail_range, |v| {
            if let Some(v) = v
                && !hold
            {
                // egui writes back what it read on every pass; the travel would round the value.
                if curve.is_none() {
                    *value = v;
                } else if v != along(*value) {
                    *value = at(v);
                }
            }
            if curve.is_some() { along(*value) } else { *value }
        })
        .show_value(show_value)
        .logarithmic(log)
        .min_decimals(decimals)
        .suffix(suffix)
        .text(text);
        if integer {
            slider = slider.integer();
        }
        if fine {
            slider = slider.drag_value_speed(speed);
        }
        let mut resp = add_slider(ui, slider);
        if curve.is_some() {
            ui.data_mut(|d| d.insert_temp(rail_id, resp.id));
            let shown = *value;
            ui.ctx().accesskit_node_builder(resp.id, |n| {
                n.set_min_numeric_value(lo);
                n.set_max_numeric_value(hi);
                n.set_numeric_value(shown);
                n.clear_numeric_value_step();
            });
        }
        // A drag from the anchor set the value before the slider read it.
        if *value != before {
            resp.mark_changed();
        }
        // The rail senses drags only, so a click on it ends as a drag that the pointer did not
        // move far enough to count as one.
        let clicked = resp.clicked() || (resp.drag_stopped() && ui.input(|i| i.pointer.could_any_button_be_click()));
        if let Some(d) = default
            && reset
            && clicked
        {
            let d = if integer { d.round() } else { d };
            *value = d.clamp(lo, hi);
            resp.surrender_focus();
            resp.mark_changed();
        }
        let rail = Rect::from_min_size(resp.rect.min, vec2(ui.spacing().slider_width, resp.rect.height()));
        let on_rail = resp.dragged() && ui.input(|i| i.pointer.press_origin()).is_some_and(|p| rail.contains(p));
        // On the pass that starts a drag, egui has already set the value under the pointer. A drag
        // that starts with the key held keeps the value from before the press instead.
        if on_rail && drag.is_none() && fine {
            *value = start;
        }
        let next = match (on_rail, drag, x) {
            (true, Some(d), _) => Some(FineDrag { pass, ..d }),
            (true, None, Some(x)) => Some(FineDrag { x, value: *value, fine, relative: fine, pass }),
            _ => None,
        };
        ui.data_mut(|m| match next {
            Some(d) => {
                m.insert_temp(id, d);
            }
            None => m.remove::<FineDrag>(id),
        });
        resp
    }
}

/// Adds `slider` with a slim rail that stands out from the panel. egui paints the rail in the fill of a button,
/// which is close to the panel's own colour. Every slider goes through here.
pub fn add_slider(ui: &mut Ui, slider: egui::Slider<'_>) -> Response {
    let own = ui.style().clone();
    let edge = crate::theme::control_edge(ui.visuals());
    ui.spacing_mut().slider_rail_height = 4.0;
    let w = &mut ui.visuals_mut().widgets;
    for state in [&mut w.inactive, &mut w.hovered, &mut w.active] {
        state.bg_fill = edge;
    }
    // The outline of the number box beside the rail.
    w.inactive.bg_stroke = Stroke::new(1.0, edge);
    let resp = ui.add(slider);
    ui.set_style(own);
    resp
}

/// Gives a number box or a drop-down list the outline of a text field. egui paints both as buttons, so they are told
/// apart here. The tempo in the toolbar and the trim in the Mix window are painted by their own surroundings.
pub fn value_box<W: egui::class::HasClasses>(widget: W) -> W {
    widget.with_class(crate::theme::VALUE_BOX)
}

/// egui's radio button with the outline of a tick box. Every radio button goes through here.
pub fn radio(ui: &mut Ui, on: bool, text: impl Into<egui::WidgetText>) -> Response {
    let own = ui.style().clone();
    let v = ui.visuals_mut();
    v.widgets.inactive.bg_stroke = Stroke::new(1.0, crate::theme::control_edge(v));
    v.widgets.inactive.bg_fill = v.extreme_bg_color;
    let resp = ui.radio(on, text.into());
    ui.set_style(own);
    resp
}

/// [`radio`] for one `choice` of `value`, as [`Ui::radio_value`].
pub fn radio_value<T: PartialEq>(ui: &mut Ui, value: &mut T, choice: T, text: impl Into<egui::WidgetText>) -> Response {
    let mut resp = radio(ui, *value == choice, text);
    if resp.clicked() && *value != choice {
        *value = choice;
        resp.mark_changed();
    }
    resp
}

/// A speaker dot on the surround panner: label, square position (-1..1, y up = front), height layer.
pub struct PannerSpeaker {
    pub label: &'static str,
    pub x: f32,
    pub y: f32,
    pub height: bool,
}

/// The values the user changed on a [`surround_panner`] in one pass. Assistive technology can set several at once.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct PannerEdit {
    /// Where the puck moved (x, y).
    pub position: Option<(f32, f32)>,
    /// Divergence (Alt-drag on the square, or the slider).
    pub divergence: Option<f32>,
    /// Elevation (height formats).
    pub height: Option<f32>,
}

/// What a pass of a [`surround_panner`] makes of the undo step.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct PannerGesture {
    /// A drag begins or ends, a control is clicked, or the focus comes to one: what came before is an undo step of its
    /// own, so it ends before the edit.
    pub boundary: bool,
    /// A control was clicked: its edit is an undo step of its own too, so it ends after the edit, and the keys that
    /// follow start another.
    pub clicked: bool,
}

/// Pro Tools-style X/Y surround panner: a square room with speaker dots and a draggable puck.
/// Drag moves the puck; double-click returns it to front centre; Alt-drag (or the slider below)
/// sets divergence; height layouts get a second slider for elevation.
///
/// To the keyboard and to assistive technology it is one slider per value, named after `track`: left to right, back to
/// front, divergence and height, in percent. On the square the arrow keys move the puck both ways whichever of its two
/// sliders has the focus.
///
/// Returns what was changed, and what the pass makes of the undo step.
pub fn surround_panner(
    ui: &mut Ui,
    size: f32,
    speakers: &[PannerSpeaker],
    puck: (f32, f32),
    divergence: f32,
    z: Option<f32>,
    track: &str,
) -> (PannerEdit, PannerGesture) {
    const ACROSS: Scale = Scale::Percent { min: -1.0 };
    let t = Tokens::current();
    let mut edit = PannerEdit::default();
    let (r, resp) = ui.allocate_exact_size(vec2(size, size), Sense::click_and_drag());
    let depth = ui.interact(r, resp.id.with("depth"), Sense::focusable_noninteractive());
    let mut gesture = PannerGesture { boundary: gesture_boundary(&resp) || gesture_boundary(&depth), clicked: resp.clicked() || depth.clicked() };
    let across_name = crate::localized_format!("Surround pan left to right, {track}", track = track);
    let depth_name = crate::localized_format!("Surround pan back to front, {track}", track = track);
    slider_info(ui, &resp, &across_name, puck.0, ACROSS);
    slider_info(ui, &depth, &depth_name, puck.1, ACROSS);
    let square_focus = resp.has_focus() || depth.has_focus();
    let keys = if square_focus { Keys::Square } else { Keys::Off };
    let half = size * 0.5 - 6.0;
    let c = r.center();
    let alt = ui.input(|i| i.modifiers.alt);
    let mut pointer = None;
    if resp.double_clicked() {
        pointer = Some((0.0, 1.0));
    } else if resp.dragged() && alt {
        edit.divergence = Some((divergence - resp.drag_delta().y * 0.01).clamp(0.0, 1.0));
    } else if (resp.dragged() || resp.clicked())
        && !alt
        && let Some(p) = resp.interact_pointer_pos()
    {
        pointer = Some((((p.x - c.x) / half).clamp(-1.0, 1.0), ((c.y - p.y) / half).clamp(-1.0, 1.0)));
    }
    if let Some(to) = slider_events(ui, puck, [resp.id, depth.id], ACROSS, keys, pointer).to {
        edit.position = Some(to);
    }
    let to_screen = |x: f32, y: f32| pos2(c.x + x * half, c.y - y * half);
    let painter = ui.painter_at(r.expand(1.0));
    let colours = t.surround;
    painter.rect(r, CornerRadius::same(2), colours.panner, Stroke::new(1.0, colours.panner_edge), StrokeKind::Inside);
    let grid = Stroke::new(1.0, colours.panner_grid);
    painter.line_segment([to_screen(-1.0, 0.0), to_screen(1.0, 0.0)], grid);
    painter.line_segment([to_screen(0.0, -1.0), to_screen(0.0, 1.0)], grid);
    painter.rect_stroke(Rect::from_two_pos(to_screen(-1.0, -1.0), to_screen(1.0, 1.0)), 0.0, grid, StrokeKind::Middle);
    // "Front" marker.
    painter.line_segment([pos2(c.x - 5.0, r.min.y + 2.0), pos2(c.x + 5.0, r.min.y + 2.0)], Stroke::new(2.0, colours.front));
    for s in speakers {
        let (x, y) = if s.height { (s.x * 0.55, s.y * 0.55) } else { (s.x, s.y) };
        let p = to_screen(x, y);
        if s.height {
            painter.circle_stroke(p, 2.5, Stroke::new(1.0, colours.height_mark));
        } else {
            painter.circle_filled(p, 3.0, colours.speaker_mark);
        }
        if size >= 70.0 && !s.height {
            let inward = vec2(-(x.signum() * if x.abs() > 0.5 { 1.0 } else { 0.0 }), if y.abs() > 0.5 { y.signum() } else { 0.0 });
            let lp = p + vec2(inward.x * 9.0, inward.y * 7.0);
            painter.text(lp, Align2::CENTER_CENTER, s.label, regular(7.5), t.text_dim);
        }
    }
    let (px, py) = edit.position.unwrap_or(puck);
    let pp = to_screen(px, py);
    let div = edit.divergence.unwrap_or(divergence);
    if div > 0.01 {
        painter.circle(pp, 5.0 + div * half, colours.spread, Stroke::new(1.0, colours.spread_edge));
    }
    painter.circle(pp, 5.0, colours.puck, Stroke::new(1.0, Color32::BLACK));
    if resp.has_focus() || depth.has_focus() {
        focus_ring(ui.painter(), r);
    }
    let tip = crate::localization::text("Surround pan: drag the puck · double-click: front centre · Alt-drag: divergence");
    let _ = resp.on_hover_text(tip);
    // Sliders below: divergence, then elevation for height formats.
    let mut sliders: Vec<(&str, f32, u8, String)> = vec![("div", div, 0, crate::localized_format!("Divergence, {track}", track = track))];
    if let Some(z) = z {
        sliders.push(("z", z, 1, crate::localized_format!("Z (height), {track}", track = track)));
    }
    for (label, v, kind, name) in sliders {
        let (sr, sresp) = ui.allocate_exact_size(vec2(size, 11.0), Sense::click_and_drag());
        gesture.boundary |= gesture_boundary(&sresp);
        gesture.clicked |= sresp.clicked();
        slider_info(ui, &sresp, &name, v, Scale::Percent { min: 0.0 });
        let keys = if sresp.has_focus() { Keys::Slider } else { Keys::Off };
        if sresp.has_focus() {
            // Close round the rail, clear of the label of the slider above.
            focus_ring(ui.painter(), sr.shrink2(vec2(2.0, 2.0)));
        }
        let track = Rect::from_min_max(pos2(sr.min.x + 16.0, sr.center().y - 2.0), pos2(sr.max.x - 2.0, sr.center().y + 2.0));
        ui.painter().text(pos2(sr.min.x + 1.0, sr.center().y), Align2::LEFT_CENTER, label, regular(8.0), t.text_dim);
        ui.painter().rect_filled(track, 1.0, colours.rail);
        ui.painter().rect_filled(
            Rect::from_min_max(track.min, pos2(track.min.x + track.width() * v.clamp(0.0, 1.0), track.max.y)),
            1.0,
            colours.puck,
        );
        let mut pointer = None;
        if sresp.double_clicked() {
            pointer = Some((0.0, 0.0));
        } else if (sresp.dragged() || sresp.clicked())
            && let Some(p) = sresp.interact_pointer_pos()
        {
            pointer = Some((((p.x - track.min.x) / track.width().max(1.0)).clamp(0.0, 1.0), 0.0));
        }
        if let Some((to, _)) = slider_events(ui, (v, 0.0), [sresp.id, sresp.id], Scale::Percent { min: 0.0 }, keys, pointer).to {
            *if kind == 0 { &mut edit.divergence } else { &mut edit.height } = Some(to);
        }
        let _ =
            sresp.on_hover_text(crate::localization::text(if kind == 0 { "Divergence (0 = point source)" } else { "Elevation (height speakers)" }));
    }
    (edit, gesture)
}

/// Whether a drag begins or ends on `resp`, it is clicked, or the focus comes to it or leaves it.
fn gesture_boundary(resp: &Response) -> bool {
    resp.drag_started() || resp.drag_stopped() || resp.clicked() || resp.gained_focus() || resp.lost_focus()
}

/// `v` moved by `presses` steps, landing on whole steps so that the centre can be reached from anywhere.
fn nudged(v: f32, presses: f32, step: f32, min: f32) -> f32 {
    if presses == 0.0 {
        return v;
    }
    let at = v / step;
    let whole = if presses > 0.0 { (at + 0.01).floor() } else { (at - 0.01).ceil() };
    ((whole + presses) * step).clamp(min, 1.0)
}

/// Below this level a step of a [`fader`] goes to silence, and the first step up from there comes back to it, so that
/// one step undoes the other. A drag and a value set reach the levels between.
const FADER_STEP_FLOOR: f32 = -80.0;

/// What a painted slider holds, and how assistive technology and the arrow keys count it.
#[derive(Clone, Copy)]
enum Scale {
    /// A share from `min` to 1, in percent.
    Percent { min: f32 },
    /// A fader's level, in dB.
    Level,
}

impl Scale {
    fn range(self) -> (f32, f32) {
        match self {
            Self::Percent { min } => (min, 1.0),
            Self::Level => (-144.0, 12.0),
        }
    }

    /// `v` as assistive technology reads it.
    fn shown(self, v: f32) -> f64 {
        match self {
            Self::Percent { .. } => f64::from((v * 100.0).round()),
            Self::Level => f64::from(v),
        }
    }

    /// The value for what assistive technology asks for.
    fn asked(self, shown: f64) -> f32 {
        let (min, max) = self.range();
        let v = if matches!(self, Self::Percent { .. }) { shown / 100.0 } else { shown };
        v.clamp(f64::from(min), f64::from(max)) as f32
    }

    /// The usual step, as assistive technology reads it.
    fn step(self) -> f64 {
        if matches!(self, Self::Percent { .. }) { 5.0 } else { 1.0 }
    }

    /// `v` moved by `presses` steps. A share lands on whole steps; a level moves by the whole step from where it is, as
    /// shown, so that two presses are 2 dB.
    fn nudged(self, v: f32, presses: f32, fine: bool) -> f32 {
        match self {
            Self::Percent { min } => nudged(v, presses, if fine { 0.01 } else { 0.05 }, min),
            Self::Level if presses == 0.0 => v,
            Self::Level if v < FADER_STEP_FLOOR => {
                if presses > 0.0 {
                    FADER_STEP_FLOOR
                } else {
                    -144.0
                }
            }
            Self::Level => {
                let to = ((v * 10.0).round() + presses * if fine { 1.0 } else { 10.0 }) / 10.0;
                if to < FADER_STEP_FLOOR { -144.0 } else { to.min(12.0) }
            }
        }
    }
}

/// What a pass of a [`fader`] or a [`pan_knob`] means for the undo step and for a ride. The focus can stay on one for
/// long: the steps of the arrow keys during that visit are one undo step.
#[derive(Debug, Clone, Copy)]
pub struct SliderPass {
    pub id: egui::Id,
    pub focused: bool,
    /// The focus left: the visit's undo step is over.
    pub left: bool,
    /// It was clicked: that edit is an undo step of its own too, and the keys that follow start another.
    pub clicked: bool,
    /// An arrow key or assistive technology stepped it or set its value, also at the end of its range.
    pub stepped: bool,
    /// As `stepped`, by more than the repeats of a key held down.
    pub pressed: bool,
    /// An arrow key is held down on it.
    pub key_down: bool,
}

/// The keys, the requests and the pointer's edit (`pointer`) of this pass on a painted slider with one value `v`.
fn slider_pass(ui: &Ui, resp: &Response, v: f32, scale: Scale, pointer: Option<f32>) -> (Option<f32>, SliderPass) {
    let focused = resp.has_focus();
    let keys = if focused { Keys::Slider } else { Keys::Off };
    let moves = slider_events(ui, (v, 0.0), [resp.id, resp.id], scale, keys, pointer.map(|v| (v, 0.0)));
    let arrows = [egui::Key::ArrowUp, egui::Key::ArrowDown, egui::Key::ArrowLeft, egui::Key::ArrowRight];
    let pass = SliderPass {
        id: resp.id,
        focused,
        left: resp.lost_focus(),
        clicked: resp.clicked_by(egui::PointerButton::Primary),
        stepped: moves.stepped,
        pressed: moves.pressed,
        key_down: focused && ui.input(|i| i.focused && arrows.iter().any(|key| i.key_down(*key))),
    };
    (moves.to.map(|(v, _)| v), pass)
}

fn focused_slider_key() -> egui::Id {
    egui::Id::unique("painted_slider_focused")
}

/// Whether a [`fader`], a [`pan_knob`] or a control of a [`surround_panner`] has the keyboard. The shortcuts then still
/// run Undo, Redo and the Space chords, none of which it uses itself.
pub(crate) fn painted_slider_has_keyboard(ctx: &egui::Context) -> bool {
    let slider = ctx.data(|d| d.get_temp::<egui::Id>(focused_slider_key()));
    slider.is_some() && ctx.memory(|m| m.focused()) == slider
}

/// Whether assistive technology may set the value of a painted slider, besides stepping it. Not on a Mac: where a set
/// value was taken, VoiceOver's slider keys (macOS 13) set one 5% of the range away instead of making a step. A level
/// reaches macOS as text, which they counted as 0, so each press put a fader at +7.8 or -7.8 dB. macOS shows the value as
/// settable all the same (AccessKit/accesskit#900), so it is not enough to leave the action out: a set value is ignored.
fn takes_values(ctx: &egui::Context) -> bool {
    !ctx.os().is_mac()
}

/// Makes a painted control a slider to assistive technology, and keeps the arrow keys for it while it has the focus.
fn slider_info(ui: &Ui, resp: &Response, name: &str, v: f32, scale: Scale) {
    use egui::accesskit::Action;
    resp.widget_info(|| egui::WidgetInfo::slider(ui.is_enabled(), scale.shown(v), name));
    let takes_values = takes_values(ui.ctx());
    let _ = ui.ctx().accesskit_node_builder(resp.id, |node| {
        let (min, max) = scale.range();
        node.set_min_numeric_value(scale.shown(min));
        node.set_max_numeric_value(scale.shown(max));
        node.set_numeric_value_step(scale.step());
        // One that is off can't be moved.
        if !ui.is_enabled() {
            return;
        }
        for action in [Action::Increment, Action::Decrement] {
            node.add_action(action);
        }
        if takes_values {
            node.add_action(Action::SetValue);
        }
    });
    if resp.has_focus() {
        let arrows = egui::EventFilter { horizontal_arrows: true, vertical_arrows: true, tab: false, escape: false };
        // The filter set on a focused control applies from the pass after next; the one a request carries, from the next,
        // so an arrow key in the pass after the focus came is the control's too.
        let gained = resp.gained_focus();
        ui.memory_mut(|m| {
            if gained {
                m.request_focus_with_filter(resp.id, arrows);
            }
            m.set_focus_lock_filter(resp.id, arrows);
        });
        ui.data_mut(|d| d.insert_temp(focused_slider_key(), resp.id));
    }
}

/// What the arrow keys move while a painted slider has the focus.
#[derive(Clone, Copy, PartialEq)]
enum Keys {
    /// Nothing has the focus.
    Off,
    /// The square: left and right move the first value, up and down the second.
    Square,
    /// A slider: right and up raise its value, left and down lower it.
    Slider,
}

/// `start`, the two values of a control, after the requests from assistive technology for the nodes `ids` (the first
/// and the second value; the same node for a slider with one), the arrow keys (`keys`) and the edit of the pointer
/// (`pointer`) of this pass. They apply in the order they came, so a value set after a step replaces it, and a step
/// after a value set moves from it. The pointer counts at its last event of the pass, or first when it had none (a
/// drag held still).
fn slider_events(ui: &Ui, start: (f32, f32), ids: [egui::Id; 2], scale: Scale, keys: Keys, pointer: Option<(f32, f32)>) -> SliderMoves {
    use egui::accesskit::{Action, ActionData, TreeId};
    if !ui.is_enabled() {
        return SliderMoves::default();
    }
    let takes_values = takes_values(ui.ctx());
    ui.input(|i| {
        let (mut stepped, mut pressed) = (false, false);
        let at =
            i.events.iter().rposition(|e| matches!(e, egui::Event::PointerButton { .. } | egui::Event::PointerMoved(_) | egui::Event::Touch { .. }));
        let mut now = if at.is_none() { pointer.unwrap_or(start) } else { start };
        for (index, e) in i.events.iter().enumerate() {
            let (x, y) = now;
            now = match e {
                egui::Event::AccessKitActionRequest(r) if r.target_tree == TreeId::ROOT => {
                    match ids.iter().position(|id| r.target_node == id.accesskit_id()) {
                        Some(axis) => {
                            let v = if axis == 0 { x } else { y };
                            let to = match (r.action, &r.data) {
                                (Action::SetValue, Some(ActionData::NumericValue(p))) if takes_values && p.is_finite() => Some(scale.asked(*p)),
                                (Action::Increment, _) => Some(scale.nudged(v, 1.0, false)),
                                (Action::Decrement, _) => Some(scale.nudged(v, -1.0, false)),
                                _ => None,
                            };
                            stepped |= to.is_some();
                            pressed |= to.is_some();
                            let v = to.unwrap_or(v);
                            if axis == 0 { (v, y) } else { (x, v) }
                        }
                        None => (x, y),
                    }
                }
                // Each press has its own modifiers, as Ctrl may be let go in the same pass: Ctrl (Command on a Mac)
                // makes the step smaller.
                egui::Event::Key { key, pressed: true, repeat, modifiers, .. } if keys != Keys::Off => {
                    let arrow = match key {
                        egui::Key::ArrowRight => Some((1.0, 0.0)),
                        egui::Key::ArrowLeft => Some((-1.0, 0.0)),
                        egui::Key::ArrowUp => Some((0.0, 1.0)),
                        egui::Key::ArrowDown => Some((0.0, -1.0)),
                        _ => None,
                    };
                    stepped |= arrow.is_some();
                    pressed |= arrow.is_some() && !repeat;
                    let fine = modifiers.command || modifiers.ctrl;
                    match (arrow, keys) {
                        (Some((right, up)), Keys::Slider) => (scale.nudged(x, right + up, fine), y),
                        (Some((right, up)), _) => (scale.nudged(x, right, fine), scale.nudged(y, up, fine)),
                        (None, _) => (x, y),
                    }
                }
                _ => (x, y),
            };
            if at == Some(index) {
                now = pointer.unwrap_or(now);
            }
        }
        SliderMoves { to: (now != start || pointer.is_some()).then_some(now), stepped, pressed }
    })
}

/// What [`slider_events`] made of a pass.
#[derive(Default)]
struct SliderMoves {
    /// The values, when they changed or the pointer edited them.
    to: Option<(f32, f32)>,
    /// See [`SliderPass::stepped`].
    stepped: bool,
    /// See [`SliderPass::pressed`].
    pressed: bool,
}

/// A bank of thin vertical peak meters, one per channel with its peak hold (`holds`, matched by
/// index), labelled underneath (rotated text).
pub fn multi_meter(ui: &Ui, r: Rect, levels: &[f32], holds: &[f32], labels: &[String], clip: bool) {
    let n = levels.len().max(1);
    let label_h = 16.0;
    let mr = Rect::from_min_max(r.min, pos2(r.max.x, r.max.y - label_h));
    let gap = 1.0;
    let w = ((mr.width() - gap * (n as f32 - 1.0)) / n as f32).max(1.0);
    for (i, lv) in levels.iter().enumerate() {
        let x = mr.min.x + i as f32 * (w + gap);
        let br = Rect::from_min_size(pos2(x, mr.min.y), vec2(w, mr.height()));
        meter(ui, br, *lv, holds.get(i).copied().unwrap_or(*lv), clip);
        if let Some(l) = labels.get(i) {
            let galley = ui.painter().layout_no_wrap(l.clone(), regular(7.0), Tokens::current().text_dim);
            let gw = galley.size().x;
            let gh = galley.size().y;
            // Rotated 90° anticlockwise, reading bottom-to-top, centred under the bar.
            let pos = pos2(br.center().x - gh * 0.5, mr.max.y + 2.0 + gw.min(label_h - 2.0));
            ui.painter().add(egui::epaint::TextShape::new(pos, galley, Tokens::current().text_dim).with_angle(-std::f32::consts::FRAC_PI_2));
        }
    }
}

/// A check box with its label after it, drawn by craft-ui's `Checkbox`. `label` is already translated: it is shown
/// as given and is the box's accessible name.
///
/// Drag-to-set (#399) is craft-ui's toggle sweep: press one box and drag over its neighbours in the same layout, and
/// each box the pointer passes takes the state the first one switched to. A click, Space or Enter toggles one box.
/// The response is changed in the pass the box's value changed, by any of these.
///
/// The sweep reaches the boxes drawn in `Ui`s with the same scope id. A child `Ui` made without an id of its own
/// (`add_enabled_ui`, `horizontal`) shares its siblings' scope id but not its parent's, so boxes in two sibling
/// `horizontal` rows sweep together, while a box wrapped in such a child is out of reach of a drag from boxes drawn
/// directly in the parent. Disable a box with [`checkbox_enabled`] rather than a scope of its own.
pub fn checkbox(ui: &mut Ui, on: &mut bool, label: &str) -> Response {
    checkbox_enabled(ui, true, on, label)
}

/// A [`checkbox`] whose caption is painted in `color` when `Some`, using a scoped Craft theme so the box, hit target,
/// keyboard focus and accessibility stay Craft's own (used for Preferences search highlights).
pub fn checkbox_colored(ui: &mut Ui, on: &mut bool, label: &str, color: Option<Color32>) -> Response {
    let Some(color) = color else {
        return checkbox(ui, on, label);
    };
    use craft_ui::contract::{Bind, Gap, Props as _, Show as _, ShowContainer as _, ThemeScope};
    let scope = ThemeScope::new().theme(crate::theme::theme_with_text_color(color));
    let mut response = None;
    let shown = craft_ui::layout_components::Row::new().gap(Gap::None).theme(scope).show(ui, |ui, _| {
        response = Some(craft_ui::choice::Checkbox::new(Bind::bound(on)).label(label.to_owned()).show(ui).response);
    });
    response.unwrap_or(shown.output)
}

/// A [`checkbox`] that is disabled unless `enabled`, in the caller's own `Ui`, so a drag from its neighbours still
/// reaches it (and passes over it without changing it while disabled).
pub fn checkbox_enabled(ui: &mut Ui, enabled: bool, on: &mut bool, label: &str) -> Response {
    use craft_ui::contract::{Bind, Props as _, Show as _};
    let check = craft_ui::choice::Checkbox::new(Bind::bound(on)).label(label.to_owned()).enabled(enabled);
    // A menu column justifies its children. Give each checkbox a natural-width row
    // so Craft lays out both the box and its label, including in scrolling menus.
    if egui::containers::menu::is_in_menu(ui) && !ui.layout().main_dir().is_horizontal() {
        ui.horizontal(|ui| check.show(ui).response).inner
    } else {
        check.show(ui).response
    }
}

#[cfg(test)]
mod tests {
    use super::{clip_gain_from_pos, clip_gain_to_pos};
    use egui::accesskit::Role;
    use egui::{Event, Modifiers, PointerButton, Pos2, Rect, vec2};
    use egui_kittest::{
        Harness,
        kittest::{NodeT, Queryable},
    };

    /// A selector's text that does not fit ends in an ellipsis within the key, not cut off at both edges.
    #[test]
    fn one_line_text_ends_in_an_ellipsis_within_its_width() {
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let painter = ui.painter();
            let long = "IAC Driver Bus 1 with a very long name ch 2 (unavailable)";
            let galley = super::one_line(painter, long, crate::theme::bold(10.0), egui::Color32::WHITE, 80.0);
            assert!(galley.size().x <= 80.0, "{} wide", galley.size().x);
            assert_eq!(galley.rows.len(), 1);
            assert!(galley.elided && galley.rows[0].glyphs.last().is_some_and(|g| g.chr == '…'), "no ellipsis");
            let short = super::one_line(painter, "UM-ONE ch 1", crate::theme::bold(10.0), egui::Color32::WHITE, 80.0);
            assert!(!short.elided);
        });
        output.textures_delta.clear();
    }

    fn press<S>(h: &mut Harness<'_, S>, pos: Pos2, pressed: bool) {
        h.event(Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
        h.run_steps(2);
    }

    fn boxes() -> (Harness<'static, [bool; 4]>, Vec<Pos2>) {
        let mut h = runtime(
            |ui, s: &mut [bool; 4]| {
                ui.vertical(|ui| {
                    for b in s.iter_mut() {
                        super::checkbox(ui, b, "Box");
                    }
                });
            },
            [false, true, false, false],
        );
        h.run();
        let at = h.get_all_by_label("Box").map(|n| n.rect().center()).collect();
        (h, at)
    }

    /// A harness with the craft-ui runtime installed, as the app has it.
    fn runtime<'a, S>(app: impl FnMut(&mut egui::Ui, &mut S) + 'a, state: S) -> Harness<'a, S> {
        Harness::builder().with_context_setup(crate::framework::install_headless).build_ui_state(app, state)
    }

    /// Close/delete controls are drawn crosses named by their action, not a glyph that depends on a font family
    /// covering U+2715; a click runs the action once.
    #[test]
    fn a_close_button_is_a_named_clickable_icon() {
        let mut h = runtime(
            |ui, clicks: &mut u32| {
                if super::close_button(ui, "Delete marker").clicked() {
                    *clicks += 1;
                }
            },
            0,
        );
        h.run();
        assert!(h.query_by_label("close").is_none(), "the icon's own name is not what a screen reader hears");
        h.get_by_role_and_label(egui::accesskit::Role::Button, "Delete marker").click();
        h.run();
        assert_eq!(*h.state(), 1, "one click runs the action once");
    }

    /// Tab reaches each close button in turn, moving egui's focus, and Space or Enter runs the focused one only.
    #[test]
    fn close_buttons_work_from_the_keyboard() {
        use egui_kittest::kittest::NodeT;
        let mut h = runtime(
            |ui, hit: &mut Vec<&'static str>| {
                for name in ["Delete marker", "Delete note"] {
                    if super::close_button(ui, name).clicked() {
                        hit.push(name);
                    }
                }
            },
            Vec::new(),
        );
        h.run();
        h.key_press(egui::Key::Tab);
        h.run();
        let marker = h.get_by_role_and_label(egui::accesskit::Role::Button, "Delete marker");
        assert!(marker.accesskit_node().is_focused());
        assert!(!marker.accesskit_node().is_disabled(), "a screen reader hears the button as enabled");
        h.key_press(egui::Key::Space);
        h.run();
        assert_eq!(*h.state(), ["Delete marker"], "Space runs the focused button only");
        h.key_press(egui::Key::Tab);
        h.run();
        assert!(h.get_by_role_and_label(egui::accesskit::Role::Button, "Delete note").accesskit_node().is_focused(), "Tab moves on");
        h.key_press(egui::Key::Enter);
        h.run();
        assert_eq!(*h.state(), ["Delete marker", "Delete note"]);
    }

    /// The compact visible label of a selector is an abbreviation; the full meaning it shows on
    /// hover is what a screen reader must hear.
    #[test]
    fn a_compact_selector_is_named_by_its_full_meaning() {
        let mut h = Harness::new_ui(|ui| {
            super::selector_box_with_tooltip(ui, 80.0, 16.0, "t/l", egui::Color32::WHITE, "auto touch latch");
        });
        h.run();
        let selector =
            h.query_by_role_and_label(egui::accesskit::Role::ComboBox, "auto touch latch").expect("the full automation mode names the selector");
        assert_eq!(selector.value().as_deref(), Some("t/l"), "the visible value stays available to a screen reader");
        assert!(h.query_by_role_and_label(egui::accesskit::Role::ComboBox, "t/l").is_none(), "the abbreviation is not the name");
    }

    /// A box inside a scope its caller disabled ignores clicks and says it is disabled.
    #[test]
    fn a_checkbox_in_a_disabled_scope_does_not_toggle() {
        let mut h = runtime(
            |ui, on: &mut bool| {
                ui.add_enabled_ui(false, |ui| super::checkbox(ui, on, "Dither (TPDF)"));
            },
            false,
        );
        h.run();
        let node = h.get_by_role_and_label(Role::CheckBox, "Dither (TPDF)");
        assert!(node.accesskit_node().is_disabled(), "the tree says the box is disabled");
        node.click();
        h.run();
        assert!(!*h.state(), "a disabled box keeps its value");
    }

    /// #399: pressing a box and dragging over its neighbours sets them all to the state the first
    /// one switched to; the box past the drag stays as it was.
    #[test]
    fn dragging_across_checkboxes_sets_them_all_like_the_first() {
        let (mut h, at) = boxes();
        assert_eq!(at.len(), 4);
        h.event(Event::PointerMoved(at[0]));
        h.run_steps(1);
        press(&mut h, at[0], true);
        for p in &at[1..3] {
            h.event(Event::PointerMoved(*p));
            h.run_steps(2);
        }
        press(&mut h, at[2], false);
        assert_eq!(*h.state(), [true, true, true, false]);
    }

    /// Dragging from a checked box unchecks; after release, moving over boxes changes nothing.
    #[test]
    fn dragging_from_a_checked_box_unchecks_and_release_ends_it() {
        let (mut h, at) = boxes();
        h.state_mut().copy_from_slice(&[true, true, true, true]);
        h.run();
        h.event(Event::PointerMoved(at[1]));
        h.run_steps(1);
        press(&mut h, at[1], true);
        h.event(Event::PointerMoved(at[2]));
        h.run_steps(2);
        press(&mut h, at[2], false);
        h.event(Event::PointerMoved(at[3]));
        h.run_steps(2);
        assert_eq!(*h.state(), [true, false, false, true]);
    }

    /// A row scrolled out of view isn't set when the drag passes over the place it would be: a drag from the first
    /// box to below the scroll area sets the first box and leaves every box the scroll area hides as it was.
    #[test]
    fn dragging_past_a_scroll_area_leaves_hidden_rows_alone() {
        let mut h = runtime(
            |ui, s: &mut [bool; 6]| {
                egui::ScrollArea::vertical().max_height(30.0).show(ui, |ui| {
                    for b in s.iter_mut() {
                        super::checkbox(ui, b, "Box");
                    }
                });
            },
            [false; 6],
        );
        h.run();
        // The tree clips each box to the scroll area: a hidden box has no height left.
        let rects: Vec<egui::Rect> = h.get_all_by_label("Box").map(|n| n.rect()).collect();
        assert_eq!(rects.len(), 6);
        let hidden: Vec<usize> = (0..rects.len()).filter(|&i| rects[i].height() <= 0.0).collect();
        assert!(!hidden.is_empty(), "the scroll area hides some boxes, or the test proves nothing");
        let below = rects[*hidden.last().unwrap_or(&5)].center() + egui::vec2(0.0, 40.0);
        h.event(Event::PointerMoved(rects[0].center()));
        h.run_steps(1);
        press(&mut h, rects[0].center(), true);
        h.event(Event::PointerMoved(below));
        h.run_steps(2);
        press(&mut h, below, false);
        assert!(h.state()[0], "the pressed box takes the new state");
        for i in hidden {
            assert!(!h.state()[i], "box {i}, scrolled out of view, keeps its value");
        }
    }

    /// A click still toggles just the one box, once.
    #[test]
    fn a_click_toggles_one_checkbox() {
        let (mut h, at) = boxes();
        h.event(Event::PointerMoved(at[1]));
        h.run_steps(1);
        press(&mut h, at[1], true);
        press(&mut h, at[1], false);
        assert_eq!(*h.state(), [false, false, false, false]);
    }

    #[test]
    fn clip_gain_taper_spans_minus_144_to_plus_36_and_round_trips() {
        assert_eq!(clip_gain_from_pos(0.0), -144.0);
        assert_eq!(clip_gain_from_pos(1.0), 36.0);
        assert_eq!(clip_gain_from_pos(f32::NAN), -144.0);
        assert_eq!(clip_gain_to_pos(f32::INFINITY), 0.0);
        for db in [-144.0, -90.0, -36.0, -12.5, 0.0, 6.0, 36.0] {
            assert!((clip_gain_from_pos(clip_gain_to_pos(db)) - db).abs() < 0.01, "{db}");
        }
    }

    /// A fader receives its updated value every frame. Its drag is therefore incremental: after
    /// a pointer move, holding still must not apply that same movement again.
    #[test]
    fn holding_a_fader_still_does_not_reapply_the_drag_delta() {
        let r = Rect::from_min_size(Pos2::new(20.0, 20.0), vec2(40.0, 240.0));
        let mut h = Harness::new_ui_state(
            move |ui, db: &mut f32| {
                if let Some(next) = super::fader(ui, r, *db, egui::Id::unique("held fader"), "Level").0 {
                    *db = next;
                }
            },
            0.0,
        );
        h.run();
        let at = h.get_by_role_and_label(egui::accesskit::Role::Slider, "Level").rect().center();
        h.event(Event::PointerMoved(at));
        h.run();
        h.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
        h.run_steps(2);
        h.event(Event::PointerMoved(at + vec2(0.0, -20.0)));
        h.run();
        let after_move = *h.state();
        assert!(after_move > 0.0, "the pointer movement changes the fader before it is held still");
        h.run_steps(3);
        assert_eq!(*h.state(), after_move, "a stationary held fader keeps its last value");
    }
}

#[cfg(test)]
mod selector_visual_regressions {
    use super::*;

    fn scaled_input(size: egui::Vec2, scale: f32) -> egui::RawInput {
        let mut input = egui::RawInput { screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, size)), ..Default::default() };
        input.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point = Some(scale);
        input
    }

    #[test]
    fn capture_selector_visual_fixtures() {
        let _palette = crate::theme::lock_test_palette();
        let Some(directory) = std::env::var_os("CRAFT_UI_VISUAL_FIXTURES").map(std::path::PathBuf::from) else { return };
        std::fs::create_dir_all(&directory).unwrap();
        for scale in [1.0, 1.5, 2.0] {
            let mut ready = false;
            let mut harness = egui_kittest::Harness::builder().with_size(vec2(320.0, 120.0)).with_pixels_per_point(scale).wgpu().build_ui_state(
                move |ui, regions: &mut serde_json::Map<String, serde_json::Value>| {
                    if !ready {
                        crate::fonts::install(ui.ctx(), true);
                        crate::theme::apply(ui.ctx(), false);
                        ready = true;
                        return;
                    }
                    regions.clear();
                    for (index, label) in ["auto read", "no group", "A very long mixer group name"].into_iter().enumerate() {
                        ui.horizontal(|ui| {
                            for width in [46.0, 74.0, 110.0] {
                                let r = selector_box(ui, width, 16.0, label, Tokens::current().text).rect;
                                regions.insert(format!("selector-{index}-{width}"), serde_json::json!([r.left(), r.top(), r.width(), r.height()]));
                            }
                        });
                    }
                },
                serde_json::Map::new(),
            );
            harness.input_mut().max_texture_side = Some(8192);
            harness.run_steps(4);
            let stem = format!("soundcraft-selectors-dark-{scale}x");
            harness.render().unwrap().save(directory.join(format!("{stem}.png"))).unwrap();
            std::fs::write(
                directory.join(format!("{stem}.json")),
                serde_json::to_vec_pretty(&serde_json::json!({
                    "screen": [320.0, 120.0], "scale": scale, "regions": harness.state()
                }))
                .unwrap(),
            )
            .unwrap();
        }
    }

    fn mixer_app(narrow: bool, mode: soundcraft_model::AutomationMode) -> crate::SoundApp {
        let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, Default::default());
        app.run("track.new", serde_json::json!({"name": "Voice"})).unwrap();
        app.run("track.new", serde_json::json!({"name": "Music"})).unwrap();
        let ids: Vec<_> = app.engine.session().tracks.iter().map(|track| track.id).collect();
        for id in ids {
            app.run("mix.automation_mode", serde_json::json!({"track": id.0, "mode": mode.label()})).unwrap();
        }
        app.ui.narrow_mix = narrow;
        app.ui.show_tracks_list = false;
        app.ui.mix_views = vec!["io".into()];
        app
    }

    #[test]
    fn actual_mixer_keeps_every_active_automation_mode_legible() {
        let _palette = crate::theme::lock_test_palette();
        for narrow in [false, true] {
            for mode in soundcraft_model::AutomationMode::ALL {
                for scale in [1.0, 1.5, 2.0] {
                    let ctx = egui::Context::default();
                    crate::fonts::install(&ctx, true);
                    crate::theme::apply(&ctx, false);
                    let mut app = mixer_app(narrow, mode);
                    let mut output = ctx.run_ui(scaled_input(vec2(320.0, 640.0), scale), |ui| crate::mix_window::show(&mut app, ui));
                    output.textures_delta.clear();
                    assert_eq!(ctx.content_rect().size(), vec2(320.0, 640.0));
                    assert_eq!(ctx.pixels_per_point(), scale);
                    let long = format!("auto {}", mode.label());
                    let short = if mode == soundcraft_model::AutomationMode::TouchLatch { "t/l" } else { mode.label() };
                    let texts: Vec<_> = output
                        .shapes
                        .iter()
                        .filter_map(|shape| match &shape.shape {
                            egui::Shape::Text(text)
                                if text.galley.job.text == long || text.galley.job.text == mode.label() || text.galley.job.text == short =>
                            {
                                Some(text)
                            }
                            _ => None,
                        })
                        .collect();
                    assert_eq!(texts.len(), 2, "both tracks paint their automation mode: {mode:?}");
                    for text in texts {
                        assert_eq!(text.galley.rows.len(), 1, "{mode:?} narrow={narrow} at {scale}x: automation text wraps");
                        assert!(
                            !text.galley.elided,
                            "{mode:?} narrow={narrow} at {scale}x: the active mode must remain distinguishable without hovering"
                        );
                    }
                }
            }
        }
    }

    /// Write real rendered mixer fixtures when `CRAFT_UI_VISUAL_FIXTURES` is set, covering automation modes, narrow
    /// widths and display scales.
    #[test]
    fn capture_actual_mixer_visual_fixtures() {
        let _palette = crate::theme::lock_test_palette();
        let Some(directory) = std::env::var_os("CRAFT_UI_VISUAL_FIXTURES").map(std::path::PathBuf::from) else { return };
        std::fs::create_dir_all(&directory).unwrap();
        for mode in soundcraft_model::AutomationMode::ALL {
            for narrow in [false, true] {
                for scale in [1.0, 1.5, 2.0] {
                    let mut ready = false;
                    let mut harness =
                        egui_kittest::Harness::builder().with_size(vec2(320.0, 640.0)).with_pixels_per_point(scale).wgpu().build_ui_state(
                            move |ui, app: &mut crate::SoundApp| {
                                if !ready {
                                    crate::fonts::install(ui.ctx(), true);
                                    crate::theme::apply(ui.ctx(), false);
                                    ready = true;
                                    return;
                                }
                                crate::mix_window::show(app, ui);
                            },
                            mixer_app(narrow, mode),
                        );
                    harness.input_mut().max_texture_side = Some(8192);
                    harness.run_steps(4);
                    let stem = format!("soundcraft-mixer-narrow-{narrow}-{}-{scale}x", mode.label().replace('/', "-"));
                    harness.render().unwrap().save(directory.join(format!("{stem}.png"))).unwrap();
                    let strips = harness
                        .output()
                        .shapes
                        .iter()
                        // The strip background is a gradient mesh, not a RectShape.
                        .filter_map(|shape| match &shape.shape {
                            egui::Shape::Mesh(mesh) => Some(mesh.calc_bounds()),
                            _ => None,
                        })
                        .filter(|rect| (rect.width() - crate::mix_window::strip_width(narrow)).abs() < 0.1 && rect.height() >= 560.0)
                        .fold(Rect::NOTHING, Rect::union);
                    assert!(strips.is_finite());
                    std::fs::write(
                        directory.join(format!("{stem}.json")),
                        serde_json::to_vec_pretty(&serde_json::json!({
                            "screen": [320.0, 640.0], "scale": scale, "mode": mode.label(), "narrow": narrow,
                            "regions": {"mixer-selectors": [strips.left(), strips.top(), strips.width(), 120.0]}
                        }))
                        .unwrap(),
                    )
                    .unwrap();
                }
            }
        }
    }

    #[test]
    fn compact_mixer_selectors_keep_labels_on_one_visible_line() {
        let _palette = crate::theme::lock_test_palette();
        for width in [46.0, 74.0, 110.0] {
            for label in ["auto read", "no group", "A very long mixer group name"] {
                for scale in [1.0, 1.5, 2.0] {
                    let ctx = egui::Context::default();
                    crate::fonts::install(&ctx, true);
                    crate::theme::apply(&ctx, false);
                    let mut rect = Rect::NOTHING;
                    let mut output = ctx.run_ui(scaled_input(vec2(320.0, 120.0), scale), |ui| {
                        rect = selector_box(ui, width, 16.0, label, Tokens::current().text).rect;
                    });
                    output.textures_delta.clear();
                    assert_eq!(ctx.content_rect().size(), vec2(320.0, 120.0));
                    assert_eq!(ctx.pixels_per_point(), scale);
                    let text = output
                        .shapes
                        .iter()
                        .find_map(|shape| match &shape.shape {
                            egui::Shape::Text(text) if text.galley.job.text == label => Some(text),
                            _ => None,
                        })
                        .expect("selector label is painted");
                    assert_eq!(text.galley.rows.len(), 1, "{label:?} at {width} must not wrap into clipped rows");
                    let bounds = text.visual_bounding_rect();
                    assert!(bounds.top() >= rect.top() && bounds.bottom() <= rect.bottom(), "{label:?}: {bounds:?} outside {rect:?}");
                    assert!(
                        bounds.left() >= rect.left() && bounds.right() <= rect.right() - 16.0 * 0.8,
                        "text must leave room for the dropdown arrow"
                    );
                }
            }
        }
    }

    /// A focused clip light shows a focus outline, lit or dark, so Tab and Enter leave a visible mark; an unfocused
    /// one shows none. Each tone of the outline is 3:1 or better against the other, and at least one is 3:1 or better
    /// against every surface around a clip light, in both themes.
    #[test]
    fn a_focused_clip_light_draws_a_focus_outline_that_stands_out() {
        // The rendering below reads the process-wide palette, which the appearance tests switch.
        let _palette = crate::theme::lock_test_palette();
        fn lum(c: Color32) -> f64 {
            let lin = |v: u8| {
                let v = f64::from(v) / 255.0;
                if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
            };
            0.2126 * lin(c.r()) + 0.7152 * lin(c.g()) + 0.0722 * lin(c.b())
        }
        let contrast = |a: Color32, b: Color32| (lum(a).max(lum(b)) + 0.05) / (lum(a).min(lum(b)) + 0.05);
        for (name, t) in [("dark", Tokens::DARK), ("light", Tokens::LIGHT)] {
            let [outer, inner] = focus_ring_colors(&t);
            assert!(contrast(outer, inner) >= 3.0, "{name}: the outline's tones are too close");
            for (what, surface) in [
                ("panel", t.panel_bg),
                ("window", t.window_bg),
                ("strip", t.strip_bg),
                ("toolbar", t.toolbar_bg),
                ("meter", t.meter_bg),
                ("lit light", t.meter_red),
                ("dark light", t.meter_clip_off),
            ] {
                let best = contrast(outer, surface).max(contrast(inner, surface));
                assert!(best >= 3.0, "{name}: the outline is {best:.2}:1 against the {what}");
            }
        }
        let id = egui::Id::unique("clip-light-under-test");
        for clip in [true, false] {
            for focused in [true, false] {
                let mut h = egui_kittest::Harness::builder().build_ui_state(
                    |ui, ring: &mut Option<Color32>| {
                        *ring = Some(focus_ring_colors(&Tokens::current())[0]);
                        let r = Rect::from_min_size(pos2(20.0, 20.0), vec2(12.0, 60.0));
                        clip_light(ui, r, id, clip, "Kick");
                    },
                    None,
                );
                if focused {
                    h.ctx.memory_mut(|m| m.request_focus(id));
                }
                h.run_steps(2);
                let outer = h.state().unwrap();
                let drawn =
                    h.output().shapes.iter().any(|c| matches!(&c.shape, egui::Shape::Rect(r) if r.stroke.color == outer && r.stroke.width > 0.0));
                assert_eq!(drawn, focused, "lit: {clip}, focused: {focused}");
            }
        }
    }
}

/// `text` on one line, cut with an ellipsis where it is wider than `width`.
pub(crate) fn elided(painter: &egui::Painter, text: &str, font: egui::FontId, color: Color32, width: f32) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(width.max(0.0));
    painter.layout_job(job)
}

/// True while the keyboard is opening `resp`'s context menu: Shift+F10 pressed on it this frame, or a menu
/// it opened that has not yet handed the focus to its first item. A click on `resp` then is an Enter or
/// Space typed right behind the menu key, meant for the menu, so the control should not act on it.
pub fn context_menu_by_key(resp: &Response) -> bool {
    let ctx = &resp.ctx;
    let pending = egui::Popup::default_response_id(resp).with("focus_first");
    let menu_key = |e: &egui::Event| matches!(e, egui::Event::Key { key: egui::Key::F10, pressed: true, modifiers, .. } if modifiers.matches_logically(egui::Modifiers::SHIFT));
    (resp.has_focus() && ctx.input(|i| i.events.iter().any(menu_key))) || ctx.data(|d| d.get_temp::<bool>(pending)).unwrap_or(false)
}

/// `Ui::menu_button` for a menu with a text field in it: a click inside leaves the menu open, so the field can be typed
/// in. Its items close it themselves (`Ui::close`). While a Craft popup opened from that field (its right-click edit
/// menu) is up, clicks outside this popup's rect are ignored so rows extending past its edge run without closing it.
pub fn menu_with_a_field<R>(ui: &mut egui::Ui, label: &str, items: impl FnOnce(&mut egui::Ui) -> R) -> egui::InnerResponse<Option<R>> {
    let close = if crate::framework::craft_popup_open(ui.ctx()) {
        egui::PopupCloseBehavior::IgnoreClicks
    } else {
        egui::PopupCloseBehavior::CloseOnClickOutside
    };
    let stays = egui::containers::menu::MenuConfig::new().close_behavior(close);
    let (response, menu) = egui::containers::menu::MenuButton::new(label).config(stays).ui(ui, items);
    egui::InnerResponse::new(menu.map(|menu| menu.inner), response)
}

/// The name field of a menu takes the keyboard when the menu opens, also from its button with a key, and whenever nothing
/// else has it (a click went beside its items), so a key such as Delete never reaches the clips selected behind the menu.
pub(crate) fn menu_field_has_keys(field: &egui::Response) {
    let ctx = &field.ctx;
    let pass = menu_pass(ctx);
    let drawn = ctx.data_mut(|d| d.get_temp_mut_or_default::<Option<(egui::ViewportId, u64)>>(field.id.with("drawn")).replace(pass));
    let opens = !drawn.is_some_and(|drawn| drawn_last_pass(ctx, drawn));
    if opens {
        // An Enter still down from opening the menu is not the user's Enter in the field: [`entered`] waits for its release.
        let down = enter_is_down(ctx);
        ctx.data_mut(|d| d.insert_temp(field.id.with("enter_held_since_open"), down));
    }
    // Escape closes the menu and Tab / Shift+Tab move on to its other items (`controls::Input`): neither takes the keys
    // back to the field.
    let leaving = ctx.input(|i| i.key_pressed(egui::Key::Escape) || i.key_pressed(egui::Key::Tab))
        || craft_ui::runtime::keys::pass_events(ctx).iter().any(|(_, e)| matches!(e, egui::Event::Key { key: egui::Key::Tab, pressed: true, .. }));
    if (opens || ctx.memory(|m| m.focused()).is_none()) && !leaving {
        crate::controls::take_input_focus(field);
    }
}

/// Whether Enter ended the typing in `field` this pass: it does what the button beside the field does. An Enter still
/// held down from opening the menu doesn't.
pub(crate) fn entered(field: &egui::Response) -> bool {
    let enter = |e: &egui::Event| matches!(e, egui::Event::Key { key: egui::Key::Enter, pressed: true, repeat: false, .. });
    let held = enter_is_down(&field.ctx);
    let still = held && field.ctx.data(|d| d.get_temp::<bool>(field.id.with("enter_held_since_open"))).unwrap_or(false);
    if !held {
        field.ctx.data_mut(|d| d.remove_temp::<bool>(field.id.with("enter_held_since_open")));
    }
    !still
        && ((field.lost_focus() && field.ctx.input(|i| i.events.iter().any(enter)))
            || (crate::controls::input_submitted(field) && fresh_press(&field.ctx, |key, _| key == egui::Key::Enter)))
}

/// Whether this pass has a press of a key `wanted` says yes to that is not a repeat: neither flagged so, nor of a key
/// Craft's key stage saw pressed again with no release since the last press, which is how a held key arrives when the
/// platform does not flag it. Reads the stage's record because a press it routes to a focused control is gone from the
/// raw input.
pub(crate) fn fresh_press(ctx: &egui::Context, wanted: impl Fn(egui::Key, egui::Modifiers) -> bool) -> bool {
    craft_ui::runtime::keys::pass_events(ctx).iter().any(|(place, e)| {
        matches!(e, egui::Event::Key { key, pressed: true, repeat: false, modifiers, .. } if wanted(*key, *modifiers))
            && craft_ui::runtime::keys::key_repeat_at(ctx, *place) != Some(true)
    })
}

fn enter_is_down(ctx: &egui::Context) -> bool {
    ctx.input(|i| i.key_down(egui::Key::Enter)) || craft_ui::runtime::keys::key_down(ctx, craft_keymap::Key::Enter)
}

/// The pass that draws a menu with a name field in it, for [`drawn_last_pass`]. Each viewport counts its own passes.
pub(crate) fn menu_pass(ctx: &egui::Context) -> (egui::ViewportId, u64) {
    (ctx.viewport_id(), ctx.cumulative_pass_nr())
}

/// Whether the menu drawn in pass `drawn` is still open now: closed in between, what was typed in it is given up.
pub(crate) fn drawn_last_pass(ctx: &egui::Context, drawn: (egui::ViewportId, u64)) -> bool {
    let (viewport, now) = menu_pass(ctx);
    drawn.0 == viewport && drawn.1 + 1 >= now
}

/// Whether `id` is a widget of the menu on `layer`, or of a submenu that menu (or one of its submenus) opened.
fn in_menu(ctx: &egui::Context, layer: egui::LayerId, id: egui::Id) -> bool {
    ctx.viewport(|v| {
        let widgets = &v.this_pass.widgets;
        let mut layers = vec![layer];
        let mut i = 0;
        while let Some(&l) = layers.get(i) {
            if widgets.get_layer(l).any(|w| w.id == id) {
                return true;
            }
            let subs: Vec<egui::Id> = widgets.get_layer(l).map(|w| egui::containers::menu::SubMenu::id_from_widget_id(w.id)).collect();
            let opened: Vec<egui::LayerId> = widgets.layer_ids().filter(|s| subs.contains(&s.id) && !layers.contains(s)).collect();
            layers.extend(opened);
            i += 1;
        }
        false
    })
}

/// Gives the first enabled item of the menu drawn as `menu` the focus, once, when a key that opened it set `pending`.
/// The control behind registered for the focus before the menu existed, so moving the focus "next" finds nothing after
/// it, and a menu's first frame takes no input: `pending` stays until a frame has an enabled item.
pub fn focus_first_item(menu: &Response, pending: egui::Id) {
    let ctx = &menu.ctx;
    if !ctx.data(|d| d.get_temp::<bool>(pending)).unwrap_or(false) {
        return;
    }
    let first =
        ctx.viewport(|v| v.this_pass.widgets.get_layer(menu.layer_id).find(|w| w.id != menu.id && w.enabled && w.sense.is_focusable()).map(|w| w.id));
    if let Some(first) = first {
        ctx.memory_mut(|m| m.request_focus(first));
        ctx.data_mut(|d| d.remove::<bool>(pending));
    }
}

/// A right-click menu on `resp` that the keyboard opens too: Shift+F10 while `resp` has the focus.
/// Opened that way it sits below the control and its first item takes the focus, so Enter or Space
/// chooses it and Tab walks on through the rest. When a menu that had the focus closes, by Escape or by
/// choosing an item with the keyboard, the focus goes back to `resp` unless something else has taken it, the pointer
/// was used in the menu, or `give_back` is false: pass false while a dialog the menu opened is up, so the control behind it takes no keys; the
/// dialog gives the focus back when it closes.
pub fn context_menu(resp: &Response, give_back: bool, add_contents: impl FnOnce(&mut Ui)) {
    let ctx = &resp.ctx;
    let popup_id = egui::Popup::default_response_id(resp);
    let keyed = context_menu_by_key(resp);
    let by_key = resp.has_focus() && ctx.input_mut(|i| i.consume_key(egui::Modifiers::SHIFT, egui::Key::F10));
    if by_key {
        egui::Popup::open_id(ctx, popup_id);
    }
    let mut popup = egui::Popup::context_menu(resp);
    if keyed {
        // An Enter or Space that reached `resp` before the menu took the focus does not close the menu.
        popup = popup.open_memory(None);
    }
    // A menu the pointer opened stays where it was clicked; one the keyboard opened has no such point.
    if egui::Popup::is_id_open(ctx, popup_id) && egui::Popup::position_of_id(ctx, popup_id).is_none() {
        popup = popup.anchor(resp.rect);
    }
    show_menu(resp, popup, popup_id, by_key, give_back, add_contents);
}

/// The menu a press of the button `resp` opens, by the pointer or by Enter or Space, with the
/// keyboard and focus rules of [`context_menu`]. Opened by the pointer it leaves the focus alone until an
/// arrow key is pressed, so Space still plays after a choice made with the pointer. `close` says whether a choice
/// closes the menu.
pub fn button_menu(resp: &Response, give_back: bool, close: egui::PopupCloseBehavior, add_contents: impl FnOnce(&mut Ui)) {
    let by_key = resp.clicked() && !resp.clicked_by(egui::PointerButton::Primary);
    let popup_id = egui::Popup::default_response_id(resp);
    show_menu(resp, egui::Popup::menu(resp).close_behavior(close), popup_id, by_key, give_back, add_contents);
    let ctx = &resp.ctx;
    let arrow = ctx.input(|i| i.key_pressed(egui::Key::ArrowDown) || i.key_pressed(egui::Key::ArrowUp));
    if arrow && egui::Popup::is_id_open(ctx, popup_id) && !crate::framework::widget_has_keyboard(ctx) {
        // For the next pass: in this one egui would go on from the first item to the second.
        ctx.data_mut(|d| d.insert_temp(popup_id.with("focus_first"), true));
        ctx.request_repaint();
    }
}

fn show_menu(resp: &Response, popup: egui::Popup<'_>, popup_id: egui::Id, by_key: bool, give_back: bool, add_contents: impl FnOnce(&mut Ui)) {
    let ctx = &resp.ctx;
    let pending = popup_id.with("focus_first");
    let focus_inside = popup_id.with("focus_inside");
    if by_key {
        ctx.data_mut(|d| d.insert_temp(pending, true));
    }
    // Used, or closed, by the pointer: then the focus does not go back to `resp`, so Space still plays.
    let pointer = ctx.input(|i| i.pointer.any_pressed() || i.pointer.any_click());
    let Some(shown) = popup.show(add_contents) else {
        ctx.data_mut(|d| d.remove::<bool>(pending));
        // Escape clears the focus as it closes the menu, and a chosen item's focus dies with the menu:
        // give it back to the control the menu belongs to.
        if let Some((item, by_keys)) = ctx.data(|d| d.get_temp::<(egui::Id, bool)>(focus_inside)) {
            ctx.data_mut(|d| d.remove::<(egui::Id, bool)>(focus_inside));
            if give_back && by_keys && !pointer && ctx.memory(|m| m.focused()).is_none_or(|f| f == item) {
                ctx.memory_mut(|m| m.request_focus(resp.id));
            }
        }
        return;
    };
    let menu = shown.response.layer_id;
    focus_first_item(&shown.response, pending);
    if let Some(f) = ctx.memory(|m| m.focused())
        && in_menu(ctx, menu, f)
    {
        // Whether the keyboard or a click, on a number field say, brought the focus there.
        let before = ctx.data(|d| d.get_temp::<(egui::Id, bool)>(focus_inside));
        let by_keys = !pointer && before.is_none_or(|(was, by_keys)| was != f || by_keys);
        ctx.data_mut(|d| d.insert_temp(focus_inside, (f, by_keys)));
    } else if pointer || ctx.memory(|m| m.focused()).is_some_and(|f| f != resp.id) {
        ctx.data_mut(|d| d.remove::<(egui::Id, bool)>(focus_inside));
    }
}

#[cfg(test)]
mod release_tests {
    use egui::{Event, Modifiers, PointerButton, Pos2, vec2};
    use egui_kittest::{Harness, kittest::Queryable};

    /// A Rewind key as the toolbar and the Transport window draw it, counting how often it acts.
    fn key() -> Harness<'static, usize> {
        let mut h = Harness::new_ui_state(
            |ui, acted: &mut usize| {
                let resp = super::icon_button(ui, vec2(38.0, 22.0), "rewind", false, "Rewind");
                if super::acts_on_release(&resp) {
                    *acted += 1;
                }
            },
            0,
        );
        h.input_mut().time = Some(0.0);
        h.run();
        h
    }

    /// One frame `secs` after the last, with `event` in it.
    fn after(h: &mut Harness<'static, usize>, secs: f64, event: Event) {
        let t = h.input().time.unwrap_or(0.0) + secs;
        h.input_mut().time = Some(t);
        h.event(event);
        h.step();
    }

    /// Press on `from`, wait `secs` in steps of a tenth, let go on `to`; returns how often it acted.
    fn press(from: Pos2, to: impl FnOnce(Pos2) -> Pos2, secs: f64) -> usize {
        press_with(PointerButton::Primary, from, to, secs)
    }

    /// [`press`] with `button`.
    fn press_with(button: PointerButton, from: Pos2, to: impl FnOnce(Pos2) -> Pos2, secs: f64) -> usize {
        let mut h = key();
        let at = h.get_by_label("Rewind").rect().center();
        let from = if from == Pos2::ZERO { at } else { from };
        after(&mut h, 0.1, Event::PointerMoved(from));
        after(&mut h, 0.1, Event::PointerButton { pos: from, button, pressed: true, modifiers: Modifiers::NONE });
        for _ in 0..(secs / 0.1).round() as usize {
            after(&mut h, 0.1, Event::PointerMoved(from));
        }
        let to = to(at);
        after(&mut h, 0.1, Event::PointerMoved(to));
        after(&mut h, 0.1, Event::PointerButton { pos: to, button, pressed: false, modifiers: Modifiers::NONE });
        for _ in 0..3 {
            after(&mut h, 0.1, Event::PointerMoved(to));
        }
        *h.state()
    }

    /// A transport key acts once when let go over it, however long it was held; a press let go off
    /// the key does nothing, and one that started elsewhere does nothing either.
    #[test]
    fn a_transport_key_acts_once_on_release_however_long_it_was_held() {
        for secs in [0.0, 0.5, 0.9, 2.0, 5.0] {
            assert_eq!(press(Pos2::ZERO, |at| at, secs), 1, "held {secs} s");
            assert_eq!(press(Pos2::ZERO, |at| at + vec2(0.0, 200.0), secs), 0, "held {secs} s, let go off the key");
        }
        assert_eq!(press(Pos2::new(300.0, 300.0), |at| at, 2.0), 0, "a press that started off the key");
    }

    /// Only the primary button acts: a secondary or middle press let go over the key does nothing,
    /// however long it was held, as with a click.
    #[test]
    fn a_transport_key_ignores_other_buttons() {
        for button in [PointerButton::Secondary, PointerButton::Middle] {
            for secs in [0.0, 2.0] {
                assert_eq!(press_with(button, Pos2::ZERO, |at| at, secs), 0, "{button:?}, held {secs} s");
            }
        }
    }

    /// Enter on the focused key acts once, as a click does.
    #[test]
    fn a_focused_transport_key_acts_on_enter() {
        let mut h = key();
        h.get_by_label("Rewind").focus();
        h.run();
        h.key_press(egui::Key::Enter);
        h.run();
        assert_eq!(*h.state(), 1);
    }
}
