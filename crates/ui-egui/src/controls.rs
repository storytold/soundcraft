//! Craft controls for SoundCraft's dense inspector rows, menus and floating panels.
//! SoundCraft supplies the bounds, theme and session actions. Craft renders each
//! control. Host popups keep their keyboard navigation and scrolling.
use craft_ui::buttons::{ActiveLook, Button, ToggleButton};

use craft_ui::contract::{Bind, Props, Show};
use craft_ui::display::Divider;
use craft_ui::fonts::FontRef;
use craft_ui::menu::MenuItem;
use craft_ui::primitives::DocRun;
use egui::{Color32, Response, TextStyle, TextWrapMode, Ui, Vec2, Widget, WidgetText};

/// Minimum width for a progress bar when the available row is narrower.
const PROGRESS_MIN_WIDTH: f32 = 96.0;
/// Keep a set of mutually exclusive choices in a single keyboard group.
pub fn options<'a, T: craft_behavior::Value>(ui: &mut Ui, name: &'static str, current: &mut T, choices: impl IntoIterator<Item = (T, &'a str)>) {
    use craft_ui::choice::{Radio, RadioGroup};
    use craft_ui::contract::ShowContainer;
    use craft_ui::layout_components::{Row, Stack};

    let choices: Vec<_> = choices.into_iter().collect();
    let horizontal = ui.layout().is_horizontal();
    let items = |ui: &mut Ui| {
        for (value, label) in &choices {
            Radio::new(value.clone()).label((*label).to_owned()).size(craft_theme::ControlSize::Sm).show(ui);
        }
    };
    RadioGroup::new(name, Bind::bound(current)).show(ui, |ui, _| {
        if horizontal {
            Row::new().show(ui, |ui, _| items(ui));
        } else {
            Stack::new().show(ui, |ui, _| items(ui));
        }
    });
}

pub trait EditorUi {
    fn busy(&mut self) -> Response;
    fn progress(&mut self, fraction: f32) -> Response;

    fn caption(&mut self, text: impl Into<WidgetText>) -> Response;
    fn action(&mut self, text: impl Into<WidgetText>) -> Response;
    fn compact_action(&mut self, text: impl Into<WidgetText>) -> Response;
    fn choice(&mut self, selected: bool, text: impl Into<WidgetText>) -> Response;
    fn choose<V: PartialEq>(&mut self, current: &mut V, value: V, text: impl Into<WidgetText>) -> Response;
    fn add_enabled_control(&mut self, enabled: bool, control: impl Widget) -> Response;
    fn rule(&mut self) -> Response;
    fn web_link(&mut self, text: impl Into<String>, url: impl Into<String>) -> Response;
}
impl EditorUi for Ui {
    fn busy(&mut self) -> Response {
        craft_ui::display::Spinner::new().show(self)
    }
    fn progress(&mut self, fraction: f32) -> Response {
        // Use the full row in Bounce, Open and Task Manager so long jobs have room to show progress.
        let size = egui::vec2(self.available_size_before_wrap().x.max(PROGRESS_MIN_WIDTH), self.spacing().interact_size.y);
        let (id, rect) = self.allocate_space(size);
        craft_ui::display::Progress::new(fraction).id(id).show_at(self, rect)
    }

    fn caption(&mut self, text: impl Into<WidgetText>) -> Response {
        caption(self, text.into(), self.wrap_mode())
    }

    fn action(&mut self, text: impl Into<WidgetText>) -> Response {
        self.add(Action::new(text))
    }

    fn compact_action(&mut self, text: impl Into<WidgetText>) -> Response {
        self.add(Action::new(text).small())
    }

    fn choice(&mut self, selected: bool, text: impl Into<WidgetText>) -> Response {
        self.add(Action::choice(selected, text))
    }

    fn choose<V: PartialEq>(&mut self, current: &mut V, value: V, text: impl Into<WidgetText>) -> Response {
        let mut response = self.choice(*current == value, text);
        if response.clicked() && *current != value {
            *current = value;
            response.mark_changed();
        }
        response
    }

    fn web_link(&mut self, text: impl Into<String>, url: impl Into<String>) -> Response {
        let label = text.into();
        let url = url.into();
        if let Some(response) = web_link_wrapped(self, &label, &url) {
            return response;
        }
        let truncate = self.wrap_mode() == TextWrapMode::Truncate;
        let mut link = craft_ui::buttons::Link::new(label.clone());
        if truncate {
            link = link.wrap(craft_ui::primitives::Wrap::Elide);
        }
        let mut size = link.measure_in(self, craft_behavior::Proposal::Ideal);
        if truncate {
            size.x = size.x.min(self.available_width().max(0.0));
        }
        let (id, rect) = self.allocate_space(size);
        if craft_ui::runtime::measure::active(self.ctx()) || (!self.is_rect_visible(rect) && !self.memory(|m| m.has_focus(id))) {
            let response = self.interact(rect, id, egui::Sense::click());
            response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Link, self.is_enabled(), &label));
            self.ctx().accesskit_node_builder(id, |node| node.set_url(url.clone()));
            if !craft_ui::runtime::measure::active(self.ctx()) && (response.clicked() || response.middle_clicked()) {
                craft_ui::runtime::open::request_open(self.ctx(), craft_ui::runtime::open::OpenRequest::url(url, true));
            }
            return response;
        }
        let shown = link.id(id).show_at(self, rect);
        self.ctx().accesskit_node_builder(id, |node| node.set_url(url.clone()));
        let middle = self.ctx().read_response(id).is_some_and(|r| r.middle_clicked());
        if shown.clicked() || middle {
            craft_ui::runtime::open::request_open(self.ctx(), craft_ui::runtime::open::OpenRequest::url(url, true));
        }
        shown.response
    }
    fn add_enabled_control(&mut self, enabled: bool, control: impl Widget) -> Response {
        // egui's add_enabled dims the painter around the control and puts it back after it; the control itself is
        // added to this Ui, so its id and place are the ones a plain add_enabled gives it.
        let opacity = self.opacity();
        self.add_enabled(enabled, |ui: &mut Ui| {
            ui.set_opacity(opacity);
            ui.add(control)
        })
    }
    fn rule(&mut self) -> Response {
        let horizontal = self.layout().is_horizontal();
        let room = if self.is_sizing_pass() { Vec2::ZERO } else { self.available_size_before_wrap() };
        let thickness = craft_ui::runtime::env::Env::of(self).tokens.space.gap.stack;
        let (divider, size) =
            if horizontal { (Divider::vertical(), egui::vec2(thickness, room.y)) } else { (Divider::horizontal(), egui::vec2(room.x, thickness)) };
        let (id, rect) = self.allocate_space(size);
        divider.id(id).show_at(self, rect)
    }
}

/// A user can drag across several report lines, including a path, and copy
/// them as one selection. Craft's SelectableText selects one run at a time
/// and takes press focus away from the session or dialog.
pub struct ReportText(egui::Label);

impl ReportText {
    pub fn truncate(self) -> Self {
        Self(self.0.truncate())
    }
    pub fn wrap(self) -> Self {
        Self(self.0.wrap())
    }
    pub fn show_tooltip_when_elided(self, show: bool) -> Self {
        Self(self.0.show_tooltip_when_elided(show))
    }
}

impl Widget for ReportText {
    fn ui(self, ui: &mut Ui) -> Response {
        // Like `caption`, keep the host's single fade inside `enabled_ui(_, false, _)`
        // where egui's own disabled opacity was restored for Craft controls.
        if !ui.is_enabled() && ui.stack().iter().any(|entry| entry.info.tags.contains(DISABLED_CONTROLS)) {
            let opacity = ui.opacity();
            ui.multiply_opacity(ui.visuals().disabled_alpha());
            let response = self.0.ui(ui);
            ui.set_opacity(opacity);
            response
        } else {
            self.0.ui(ui)
        }
    }
}

pub fn report_text(text: impl Into<WidgetText>) -> ReportText {
    ReportText(egui::Label::new(text).selectable(true))
}

/// Resolve existing typography roles, including font overrides and coloured
/// document runs, without flattening data and prose to the same face.
pub struct Caption {
    text: WidgetText,
    wrap: Option<TextWrapMode>,
}
impl Caption {
    pub fn new(text: impl Into<WidgetText>) -> Self {
        Self { text: text.into(), wrap: None }
    }
    pub fn truncate(mut self) -> Self {
        self.wrap = Some(TextWrapMode::Truncate);
        self
    }
    pub fn wrap(mut self) -> Self {
        self.wrap = Some(TextWrapMode::Wrap);
        self
    }
}
impl Widget for Caption {
    fn ui(self, ui: &mut Ui) -> Response {
        caption(ui, self.text, self.wrap.unwrap_or_else(|| ui.wrap_mode()))
    }
}

fn caption(ui: &mut Ui, text: WidgetText, mode: TextWrapMode) -> Response {
    let galley = text.into_galley(ui, Some(mode), ui.available_width(), TextStyle::Body);
    let (id, rect) = ui.allocate_space(galley.size());
    let rect = ui.layout().align_size_within_rect(galley.size(), rect);
    let mut response = ui.interact(rect, id, egui::Sense::hover());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, ui.is_enabled(), galley.text()));
    if craft_ui::runtime::measure::active(ui.ctx()) || !ui.is_rect_visible(rect) {
        return response;
    }
    if galley.elided {
        let job = egui::text::LayoutJob {
            sections: galley.job.sections.clone(),
            text: galley.job.text.clone(),
            language: galley.job.language.clone(),
            ..Default::default()
        };
        response = response.on_hover_text(job);
    }
    let pos = match galley.job.halign {
        egui::Align::LEFT => rect.left_top(),
        egui::Align::Center => rect.center_top(),
        egui::Align::RIGHT => rect.right_top(),
    };
    // A caption has no disabled palette of its own. Keep the host's
    // single fade when its neighboring controls supply their own colors.
    let ink = ui.visuals().text_color();
    if !ui.is_enabled() && ui.stack().iter().any(|entry| entry.info.tags.contains(DISABLED_CONTROLS)) {
        let mut painter = ui.painter().clone();
        painter.multiply_opacity(ui.visuals().disabled_alpha());
        painter.galley(pos, galley, ink);
    } else {
        ui.painter().galley(pos, galley, ink);
    }
    response
}

/// Lay out a multi-word link row by row when inside a wrapping horizontal layout so lines fill evenly.
fn web_link_wrapped(ui: &mut Ui, label: &str, url: &str) -> Option<Response> {
    let available = ui.available_width();
    if ui.wrap_mode() != TextWrapMode::Wrap
        || ui.layout().main_dir() != egui::Direction::LeftToRight
        || !ui.layout().main_wrap()
        || !available.is_finite()
    {
        return None;
    }
    let env = craft_ui::runtime::env::Env::of(ui);
    let body = env.tokens.typography.body;
    let family = match body.font {
        craft_theme::FontSlot::Mono => egui::FontFamily::Monospace,
        _ => egui::FontFamily::Proportional,
    };
    let font = egui::FontId::new(body.size, family);
    let indent = (available - ui.available_size_before_wrap().x).max(0.0);
    let format = egui::TextFormat { font_id: font, valign: ui.layout().vertical_align(), color: Color32::PLACEHOLDER, ..Default::default() };
    let mut job = egui::text::LayoutJob::single_section(label.to_owned(), format);
    job.language = ui.language();
    job.wrap.max_width = available;
    job.first_row_min_height = ui.cursor().height();
    job.halign = egui::Align::Min;
    job.halign_min_is_start = false;
    job.justify = false;
    if let Some(first) = job.sections.first_mut() {
        first.leading_space = indent;
    }
    let galley = ui.fonts_mut(|fonts| fonts.layout_job(job));
    let first_non_empty = galley.rows.first().is_some_and(|row| row.rect_without_leading_space().width() > 0.0);
    if galley.rows.len() <= 1 || (!first_non_empty && galley.rows.len() == 2) {
        return None;
    }
    let pos = egui::pos2(ui.max_rect().left(), ui.cursor().top());
    let mut response: Option<Response> = None;
    let mut rects = Vec::with_capacity(galley.rows.len());
    for (index, row) in galley.rows.iter().enumerate() {
        let rect = if index == 0 { row.rect_without_leading_space() } else { row.rect() }.translate(pos.to_vec2());
        if index == 0 && !first_non_empty {
            ui.advance_cursor_after_rect(rect);
            continue;
        }
        rects.push(rect);
        let sense = if response.is_none() { egui::Sense::click() } else { egui::Sense::CLICK };
        let part = ui.allocate_rect(rect, sense);
        response = Some(match response {
            Some(combined) => combined | part,
            None => part,
        });
    }
    let mut response = response?;
    response.set_intrinsic_size(galley.intrinsic_size());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Link, ui.is_enabled(), label));
    ui.ctx().accesskit_node_builder(response.id, |node| {
        node.set_role(egui::accesskit::Role::Link);
        node.set_label(label.to_owned());
        node.set_url(url.to_owned());
    });
    if !craft_ui::runtime::measure::active(ui.ctx()) && (response.clicked() || response.middle_clicked()) {
        craft_ui::runtime::open::request_open(ui.ctx(), craft_ui::runtime::open::OpenRequest::url(url, true));
    }
    if !craft_ui::runtime::measure::active(ui.ctx()) && ui.is_rect_visible(response.rect) {
        let rgba = if ui.is_enabled() { env.tokens.color.accent.text } else { env.tokens.color.text.disabled };
        let [r, g, b, a] = rgba.0;
        let color = Color32::from_rgba_unmultiplied(r, g, b, a);
        let always = env.get::<craft_ui::buttons::LinkLook>() == craft_ui::buttons::LinkLook::Underlined;
        let underline = if always || response.hovered() || response.has_focus() { egui::Stroke::new(1.0, color) } else { egui::Stroke::NONE };
        ui.painter().add(egui::epaint::TextShape::new(pos, galley, color).with_underline(underline));
        if response.has_focus() {
            for rect in &rects {
                crate::widgets::show_focus(ui.painter(), *rect, &response);
            }
        }
        if response.hovered() && ui.is_enabled() {
            ui.set_cursor_icon(egui::CursorIcon::PointingHand);
        }
    }
    Some(response)
}

fn font_ref(family: &egui::FontFamily) -> FontRef {
    match family {
        egui::FontFamily::Monospace => FontRef::monospace(),
        egui::FontFamily::Proportional => FontRef::proportional(),
        egui::FontFamily::Name(name) => FontRef::named(name),
    }
}

pub struct Action {
    label: WidgetText,
    selected: Option<bool>,
    fill: Option<Color32>,
    minimum: Vec2,
    key: Option<WidgetText>,
    small: bool,
    frame: bool,
}

impl Action {
    pub fn new(label: impl Into<WidgetText>) -> Self {
        Self { label: label.into(), selected: None, fill: None, minimum: Vec2::ZERO, key: None, small: false, frame: true }
    }
    pub fn choice(selected: bool, label: impl Into<WidgetText>) -> Self {
        Self { selected: Some(selected), ..Self::new(label) }
    }
    pub fn frame(mut self, frame: bool) -> Self {
        self.frame = frame;
        self
    }
    pub fn min_size(mut self, size: Vec2) -> Self {
        self.minimum = size;
        self
    }
    pub fn small(mut self) -> Self {
        self.small = true;
        self
    }
    pub fn fill(mut self, ink: Color32) -> Self {
        self.fill = Some(ink);
        self
    }
    pub fn shortcut_text(mut self, key: impl Into<WidgetText>) -> Self {
        self.key = Some(key.into());
        self
    }
}

fn restore_bounds(ui: &Ui, response: &mut Response, rect: egui::Rect) {
    response.rect = rect;
    ui.ctx().accesskit_node_builder(response.id, |node| {
        node.set_bounds(egui::accesskit::Rect::new(rect.min.x.into(), rect.min.y.into(), rect.max.x.into(), rect.max.y.into()));
    });
}

// A clip or MIDI note popup owns its own navigation, so it supplies no active Craft menu row.
// Keep the Craft command, shortcut and hit target, and show the same feedback as adjacent items.
fn shortcut_row(ui: &mut Ui, item: MenuItem<'_>, rect: egui::Rect) -> craft_ui::menu::MenuItemOutput {
    // Match the host's text column without expanding the hit area into the popup margin.
    let inset = (craft_ui::runtime::env::Env::of(ui).tokens.space.pad.regular - ui.spacing().button_padding.x).max(0.);
    let frame = ui.painter().add(egui::Shape::Noop);
    let clip = ui.clip_rect();
    ui.set_clip_rect(clip.intersect(rect));
    let mut output = item.show_at(ui, rect.expand2(egui::vec2(inset, 0.)));
    ui.set_clip_rect(clip);
    let id = output.response.id;
    restore_bounds(ui, &mut output.response, rect);
    if ui.is_enabled()
        && !output.active
        && let Some(state) = ui.ctx().read_response(id)
        && (state.hovered() || state.highlighted() || state.has_focus() || state.is_pointer_button_down_on() || state.clicked())
    {
        let look = ui.style().interact(&state);
        let face = egui::epaint::RectShape::new(
            rect.expand(look.expansion),
            look.corner_radius,
            look.weak_bg_fill,
            look.bg_stroke,
            egui::StrokeKind::Inside,
        );
        ui.painter().set(frame, face);
    }
    output
}

/// Choices in one menu share the same Craft text environment.
pub struct MenuChoices {
    env: craft_ui::runtime::env::Env,
    face: FontRef,
    size: f32,
}

impl MenuChoices {
    pub fn new(ui: &Ui) -> Self {
        let font = egui::FontSelection::default().resolve_with_fallback(ui.style(), TextStyle::Button.into());
        Self { env: craft_ui::runtime::env::Env::of(ui), face: font_ref(&font.family), size: font.size }
    }

    pub fn choice(&self, ui: &mut Ui, selected: bool, label: &str) -> Response {
        Action::choice(selected, label).show_in(ui, Some(self))
    }

    fn layout(&self, ui: &Ui, label: &str) -> std::sync::Arc<egui::Galley> {
        use craft_ui::primitives::{ContentPainterCx, DocText};
        let ink = ui.visuals().override_text_color.unwrap_or(Color32::PLACEHOLDER);
        let runs = [DocRun::new(label, self.face.clone(), self.size, ink.into())];
        let mut text = DocText::new(&runs);
        if ui.wrap_mode() == TextWrapMode::Wrap {
            text.wrap = Some((ui.available_width() - 2. * ui.spacing().button_padding.x).max(0.));
        }
        ContentPainterCx::new(ui.painter().clone(), &self.env, Default::default()).layout(&text).galley
    }
}

/// The theme's disabled text colour, matching Craft's own disabled buttons and fields.
fn disabled_text_color(ui: &Ui) -> Color32 {
    if ui.visuals().dark_mode && crate::theme::is_light() {
        // A drop-down list, dark in the light theme too.
        return ui.visuals().text_color().gamma_multiply(0.5);
    }
    let [r, g, b, a] = craft_ui::runtime::env::Env::of(ui).tokens.color.text.disabled.0;
    Color32::from_rgba_unmultiplied(r, g, b, a)
}

/// The check mark before the current choice of a drop-down list, and the column every row leaves for it.
const CHECK_WIDTH: f32 = 8.0;
const CHECK_COLUMN: f32 = CHECK_WIDTH + 6.0;

fn picker_rows(ui: &Ui) -> Option<&PickerRows> {
    ui.stack().iter().find_map(|s| s.info.tags.get_downcast::<PickerRows>("picker_rows"))
}

/// Tells the drop-down list around `ui`, if any, where its current choice is.
fn note_current_choice(ui: &Ui, selected: Option<bool>, rect: egui::Rect) {
    if selected == Some(true)
        && let Some(rows) = picker_rows(ui)
    {
        rows.lock().unwrap_or_else(std::sync::PoisonError::into_inner).current.get_or_insert(rect);
    }
}

fn in_picker_list(ui: &Ui) -> bool {
    ui.stack().iter().any(|s| s.info.tags.contains("picker_rows"))
}

/// Whether `ui` is a menu or picker list whose rows draw without a button frame until pointed at or focused.
/// Plain popups keep their normal button visuals and draw framed Craft buttons even though egui's `is_in_menu`
/// returns `true` for every popup.
fn is_menu_list(ui: &Ui) -> bool {
    in_picker_list(ui)
        || (egui::containers::menu::is_in_menu(ui)
            && ui.visuals().widgets.inactive.weak_bg_fill == Color32::TRANSPARENT
            && ui.visuals().widgets.inactive.bg_stroke == egui::Stroke::NONE)
}

/// While a host egui popup is open, Craft leaves Tab and plain Enter to egui (`keys/input.rs`)
/// and clears egui's focus direction whenever focus sits on a Craft control (`focus::begin`).
/// Read a Tab / Shift+Tab focus move from the pass's key events so a focused Craft control can
/// restore it before registering with `interested_in_focus`.
fn popup_tab_direction(ui: &Ui) -> Option<egui::FocusDirection> {
    if !egui::Popup::is_any_open(ui.ctx()) || crate::framework::craft_popup_open(ui.ctx()) {
        return None;
    }
    let mut direction = None;
    let mut read = |event: &egui::Event| {
        let egui::Event::Key { key: egui::Key::Tab, pressed: true, modifiers, .. } = event else {
            return;
        };
        if modifiers.is_none() {
            direction = Some(egui::FocusDirection::Next);
        } else if modifiers.shift_only() {
            direction = Some(egui::FocusDirection::Previous);
        }
    };
    let events = craft_ui::runtime::keys::pass_events(ui.ctx());
    if events.is_empty() {
        ui.input(|input| {
            for event in &input.events {
                read(event);
            }
        });
    } else {
        for (_, event) in &events {
            read(event);
        }
    }
    direction
}

/// While a host egui popup is open, Craft leaves Tab and plain Enter to egui (`keys/input.rs`)
/// and clears egui's focus direction whenever focus sits on a Craft control (`focus::begin`).
/// Restore egui's focus move before the Craft control registers with `interested_in_focus`,
/// and return whether a fresh plain Enter should activate this enabled control.
fn popup_focus_keys(ui: &Ui, id: egui::Id, menu: bool) -> bool {
    if !egui::Popup::is_any_open(ui.ctx()) || crate::framework::craft_popup_open(ui.ctx()) || !ui.memory(|m| m.has_focus(id)) {
        return false;
    }
    let mut direction = None;
    let mut enter = false;
    let mut read = |event: &egui::Event, repeated: bool| {
        let egui::Event::Key { key, pressed: true, repeat, modifiers, .. } = event else {
            return;
        };
        if modifiers.is_none() {
            match key {
                egui::Key::Tab => direction = Some(egui::FocusDirection::Next),
                egui::Key::ArrowDown if menu => direction = Some(egui::FocusDirection::Down),
                egui::Key::ArrowUp if menu => direction = Some(egui::FocusDirection::Up),
                egui::Key::Enter if !repeat && !repeated => enter = true,
                _ => {}
            }
        } else if *key == egui::Key::Tab && modifiers.shift_only() {
            direction = Some(egui::FocusDirection::Previous);
        }
    };
    let events = craft_ui::runtime::keys::pass_events(ui.ctx());
    if events.is_empty() {
        ui.input(|input| {
            for event in &input.events {
                read(event, false);
            }
        });
    } else {
        for (place, event) in &events {
            let repeated = craft_ui::runtime::keys::key_repeat_at(ui.ctx(), *place) == Some(true);
            read(event, repeated);
        }
    }
    if let Some(direction) = direction {
        ui.memory_mut(|m| m.move_focus(direction));
        ui.ctx().request_repaint();
    }
    enter && ui.is_enabled()
}

fn mark_clicked_if(response: &mut Response, activated: bool) {
    if response.enabled() && activated && !response.clicked() {
        response.flags.insert(egui::response::Flags::FAKE_PRIMARY_CLICKED);
    }
}

impl Widget for Action {
    fn ui(self, ui: &mut Ui) -> Response {
        self.show_in(ui, None)
    }
}

impl Action {
    fn show_in_menu(
        ui: &mut Ui,
        id: egui::Id,
        rect: egui::Rect,
        pad: Vec2,
        label: &str,
        text: std::sync::Arc<egui::Galley>,
        selected: Option<bool>,
    ) -> Response {
        let mut response = ui.interact(rect, id, egui::Sense::click());
        let picker_rows = picker_rows(ui);
        // The list opens under the pointer: the second click of a double click on the field chooses nothing.
        if picker_rows.is_some() && (response.double_clicked() || response.triple_clicked()) {
            response.flags.remove(egui::response::Flags::CLICKED);
        }
        if response.enabled()
            && let Some(rows) = &picker_rows
        {
            rows.lock().unwrap_or_else(std::sync::PoisonError::into_inner).observe(&response, selected == Some(true));
        }
        if picker_rows.is_some() {
            response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ListBoxOption, ui.is_enabled(), label));
            ui.ctx().accesskit_node_builder(response.id, |node| node.set_selected(selected.unwrap_or(false)));
        } else {
            response.widget_info(|| match selected {
                Some(selected) => egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), selected, label),
                None => egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), label),
            });
        }
        if ui.is_rect_visible(rect) {
            // A drop-down list marks its current choice with a check mark, and fills only the row pointed at.
            let filled = selected == Some(true) && picker_rows.is_none();
            let quiet = picker_rows.as_ref().is_some_and(|rows| rows.lock().unwrap_or_else(std::sync::PoisonError::into_inner).by_pointer);
            let focused = response.has_focus() && !quiet;
            let style = ui.style().interact_selectable(&response, filled);
            let ink = style.fg_stroke.color;
            if response.hovered() || focused || filled {
                ui.painter().rect_filled(rect, style.corner_radius, style.weak_bg_fill);
            }
            let mut left = rect.left() + pad.x;
            if picker_rows.is_some() {
                if focused {
                    crate::widgets::show_focus(ui.painter(), rect, &response);
                }
                if selected == Some(true) {
                    let c = egui::pos2(left + 0.5 * CHECK_WIDTH, rect.center().y);
                    let mark = [c + egui::vec2(-3.5, 0.5), c + egui::vec2(-1.0, 3.0), c + egui::vec2(3.5, -3.5)];
                    ui.painter().line(mark.to_vec(), egui::Stroke::new(1.5, ink));
                }
                left += CHECK_COLUMN;
            }
            let start = egui::pos2(left, rect.center().y - text.size().y / 2.);
            // The row owns the accessible name and the focus stop. Reuse
            // its measured line breaks even when the hit box is wider.
            ui.painter().galley(start, text, ink);
        }
        response
    }

    fn show_in(self, ui: &mut Ui, choices: Option<&MenuChoices>) -> Response {
        let in_menu = choices.is_some() || is_menu_list(ui);
        let menu = self.key.is_some();
        let mut pad = ui.spacing().button_padding;
        if self.small {
            pad.y = 0.;
        }
        // Plain labels use the theme's normal face. A rich label already has
        // a layout, so let Craft handle the button and paint that layout once.
        let formatted = !matches!(&self.label, WidgetText::Text(_));
        let label = self.label.text().to_owned();
        let styled = if formatted && !ui.is_enabled() { self.label.color(disabled_text_color(ui)) } else { self.label };
        // A plain choice reuses its Craft layout for painting. The menu supplies
        // hover and selection colours after hit testing.
        let shortcut = self.key.as_ref().filter(|k| !k.text().is_empty()).map_or(0., |k| {
            let gap = craft_ui::runtime::env::Env::of(ui).tokens.space.gap.section;
            ui.painter().layout_no_wrap(k.text().to_owned(), TextStyle::Button.resolve(ui.style()), ui.visuals().weak_text_color()).size().x + gap
        });
        let text = if let Some(choices) = choices {
            choices.layout(ui, &label)
        } else if matches!(ui.wrap_mode(), TextWrapMode::Wrap | TextWrapMode::Truncate) {
            styled.into_galley(ui, Some(ui.wrap_mode()), (ui.available_width() - 2. * pad.x - shortcut).max(0.), TextStyle::Button)
        } else {
            styled.into_galley(ui, Some(TextWrapMode::Extend), f32::INFINITY, TextStyle::Button)
        };
        // Keep the measured line breaks and truncation on Craft's button and shortcut faces.
        let formatted = formatted || text.rows.len() > 1 || text.elided;
        let mut size = text.size() + 2. * pad;
        size.x += shortcut;
        if in_picker_list(ui) {
            size.x += CHECK_COLUMN;
        }
        if !self.small {
            size.y = size.y.max(ui.spacing().interact_size.y);
        }
        if ui.wrap_mode() == TextWrapMode::Truncate {
            size.x = size.x.min(ui.available_width().max(0.));
        }
        let (auto, rect) = ui.allocate_space(size.max(self.minimum));
        let id = auto.with("action");
        note_current_choice(ui, self.selected, rect);
        let text_start = |ui: &Ui, size: Vec2| {
            let pad_x = ((rect.width() - size.x) * 0.5).clamp(0., pad.x);
            let align = egui::Align2([ui.layout().horizontal_align(), egui::Align::Center]);
            align.align_size_within_rect(size, rect.shrink2(egui::vec2(pad_x, 0.))).min
        };
        if craft_ui::runtime::measure::active(ui.ctx()) || !ui.is_visible() {
            return ui.interact(rect, id, egui::Sense::hover());
        }
        // The host menu owns the Tab order, shortcut dispatch and overflow
        // scrolling. Keep one full-size focus stop even outside its clip.
        if in_menu && !menu {
            return Self::show_in_menu(ui, id, rect, pad, &label, text, self.selected);
        }
        if !ui.is_rect_visible(rect) && !ui.memory(|m| m.has_focus(id)) {
            let response = ui.interact(rect, id, egui::Sense::click());
            response.widget_info(|| match self.selected {
                Some(selected) => egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), selected, &label),
                None => egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), &label),
            });
            return response;
        }
        let popup_enter = popup_focus_keys(ui, id, menu);
        let mut response = if menu {
            let mut item = MenuItem::new(craft_keymap::mnemonic::literal(&label)).id(id).no_icon(true);
            if let Some(key) = self.key {
                item = item.shortcut(key.text().to_owned());
            }
            if let Some(selected) = self.selected {
                item = item.entry_checked(selected);
            }
            if formatted {
                let ink = if ui.is_enabled() { ui.visuals().text_color() } else { disabled_text_color(ui) };
                let face = craft_ui::primitives::FacePaint::new(id.value(), move |cx, area| {
                    let start = egui::pos2(area.left(), rect.center().y - text.size().y * 0.5);
                    cx.painter.with_clip_rect(rect).galley(start, text.clone(), ink);
                });
                item = item.sample(craft_ui::list::ThumbAspect::SQUARE, face).sample_only();
            }
            let output = shortcut_row(ui, item, rect);
            let mut response = output.response;
            mark_clicked_if(&mut response, output.ran);
            response
        } else if let Some(selected) = self.selected {
            // Preferences uses the application selection colours. Keep the toggle's
            // interaction and focus state, including any custom search-result ink.
            let plate = selected.then(|| ui.painter().add(egui::Shape::Noop));
            let mut button =
                ToggleButton::new(label, Bind::given(selected)).variant(craft_theme::Variant::GHOST).active_look(ActiveLook::Bare).id(id);
            if formatted || selected {
                button = button.painted("");
            }
            let response = button.show_at(ui, rect).edit.response;
            let style = ui.style().interact_selectable(&response, selected);
            if let Some(plate) = plate {
                ui.painter().set(
                    plate,
                    egui::epaint::RectShape::new(
                        rect.expand(style.expansion),
                        style.corner_radius,
                        style.weak_bg_fill,
                        style.bg_stroke,
                        egui::StrokeKind::Inside,
                    ),
                );
            }
            if formatted || selected {
                let start = if self.minimum.x > 0. { text_start(ui, text.size()) } else { rect.center() - text.size() * 0.5 };
                let ink = if ui.is_enabled() { style.fg_stroke.color } else { disabled_text_color(ui) };
                ui.painter().with_clip_rect(rect).galley(start, text, ink);
            }
            response
        } else {
            let variant = if self.frame { craft_ui::buttons::FILLED } else { craft_theme::Variant::GHOST };
            let mut button = Button::new(label).variant(variant).tight().id(id);
            if let Some(fill) = self.fill {
                button = button.tint(craft_theme::Rgba(fill.to_srgba_unmultiplied()));
            }
            if self.small {
                button = button.size(craft_theme::ControlSize::Sm);
            }
            // Craft's compact face uses a smaller label. Paint the label we measured once,
            // just as for an explicitly formatted action, and keep Craft's control and hit target.
            let paint_label = formatted || self.small || rect.width() > text.size().x + 2. * pad.x + 0.5;
            if paint_label {
                button = button.painted("");
            }
            let mut response = button.show_at(ui, rect).response;
            if paint_label {
                let start = text_start(ui, text.size());
                let ink = if ui.is_enabled() { ui.style().interact(&response).text_color() } else { disabled_text_color(ui) };
                ui.painter().with_clip_rect(rect).galley(start, text, ink);
            }
            if self.frame && response.has_focus() {
                // The default accent ring disappears on the primary button's accent fill.
                let active = ui.visuals().widgets.active;
                ui.painter().rect_stroke(rect.expand(active.expansion), active.corner_radius, active.bg_stroke, egui::StrokeKind::Inside);
            }
            response.rect = rect;
            response
        };
        mark_clicked_if(&mut response, popup_enter);
        response
    }
}
type PickerRows = std::sync::Arc<std::sync::Mutex<PickerFocus>>;

/// Only the current focus, its neighbors and the initial targets are needed,
/// even when a marker list offers thousands of choices.
#[derive(Default)]
struct PickerFocus {
    first: Option<PickerTarget>,
    selected: Option<PickerTarget>,
    previous: Option<PickerTarget>,
    focused: Option<PickerTarget>,
    next: Option<PickerTarget>,
    gained: bool,
    clicked: bool,
    clicked_by_pointer: bool,
    /// The list was opened with the pointer and no key was pressed since: the row with the focus isn't marked.
    by_pointer: bool,
    /// Where the current choice is, also while the list is measured and its rows aren't drawn.
    current: Option<egui::Rect>,
}

/// How a list opens over its field, measured in its first, invisible pass.
#[derive(Clone, Copy)]
struct ListPlace {
    /// From the top of the list to the middle of its current choice, with the list scrolled by `scroll`.
    current: f32,
    scroll: f32,
    height: f32,
}

#[derive(Clone, Copy)]
struct PickerTarget {
    id: egui::Id,
    rect: egui::Rect,
}

impl PickerFocus {
    fn observe(&mut self, row: &Response, selected: bool) {
        let target = PickerTarget { id: row.id, rect: row.rect };
        self.clicked |= row.clicked();
        self.clicked_by_pointer |= row.clicked_by(egui::PointerButton::Primary);
        self.first.get_or_insert(target);
        if selected {
            self.selected.get_or_insert(target);
        }
        if self.focused.is_some() {
            self.next.get_or_insert(target);
        } else if row.has_focus() {
            self.focused = Some(target);
            self.gained = row.gained_focus();
        } else {
            self.previous = Some(target);
        }
    }

    fn target(&self, ui: &Ui, pending: egui::Id) -> Option<PickerTarget> {
        if self.first.is_some() && ui.data_mut(|d| d.remove_temp::<bool>(pending)).unwrap_or(false) {
            return self.selected.or(self.first);
        }
        let current = self.focused?;
        ui.input_mut(|input| {
            if input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown) {
                Some(self.next.unwrap_or(current))
            } else if input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp) {
                Some(self.previous.unwrap_or(current))
            } else {
                // Tab and assistive focus can enter a row without the arrow filter.
                self.gained.then_some(current)
            }
        })
    }
}

/// The colours of an open drop-down list: the dark theme's, in the light theme too. The field keeps the theme's own.
fn list_visuals(ui: &Ui) -> egui::Visuals {
    if ui.visuals().dark_mode { ui.visuals().clone() } else { crate::theme::builtin_visuals(craft_theme::Mode::Dark) }
}

/// The look of a drop-down list opened in `ui`: the window's ground with a thin edge, and text as large as the
/// field's. Plugin windows that draw a field of their own give it to egui's list, with [`list_rows`] inside.
pub(crate) fn list_style(ui: &Ui) -> egui::style::StyleModifier {
    let text_size = TextStyle::Button.resolve(ui.style()).size;
    let mut visuals = list_visuals(ui);
    visuals.window_fill = if ui.visuals().dark_mode { crate::theme::Tokens::current() } else { crate::theme::Tokens::DARK }.window_bg;
    (move |style: &mut egui::Style| {
        style.visuals = visuals.clone();
        let v = &mut style.visuals;
        v.window_stroke = egui::Stroke::new(1.0, v.window_fill.lerp_to_gamma(v.text_color(), 0.3));
        style.spacing.item_spacing.y = 0.;
        if let Some(font) = style.text_styles.get_mut(&TextStyle::Button) {
            font.size = text_size;
        }
    })
    .into()
}

/// Shows choices as the rows of a drop-down list, in a list that isn't a [`Picker`]'s.
pub(crate) fn list_rows<R>(ui: &mut Ui, contents: impl FnOnce(&mut Ui) -> R) -> R {
    let scope = egui::UiStackInfo::default().with_tag_value("picker_rows", PickerRows::default());
    ui.scope_builder(egui::UiBuilder::new().ui_stack_info(scope), contents).inner
}

/// The arrow of a closed drop-down list.
const ARROW: Vec2 = Vec2::new(7.0, 4.0);

/// Every drop-down list in the app. Craft handles the field, which is painted here. The host popup shares the dialog's input pass,
/// so the dialog can also handle the Escape that dismisses the list.
pub struct Picker {
    label: Option<WidgetText>,
    widget_key: egui::IdSalt,
    value: WidgetText,
    width: Option<f32>,
    truncate: bool,
}

impl Picker {
    pub fn new(widget_key: impl egui::AsIdSalt) -> Self {
        Self { label: None, widget_key: egui::IdSalt::new(widget_key), value: WidgetText::default(), width: None, truncate: false }
    }
    pub fn labelled(key: impl egui::AsIdSalt, label: impl Into<WidgetText>) -> Self {
        Self { label: Some(label.into()), ..Self::new(key) }
    }
    pub fn from_label(label: impl Into<WidgetText>) -> Self {
        let label = label.into();
        Self::labelled(label.text().to_owned(), label)
    }
    pub fn selected_text(mut self, value: impl Into<WidgetText>) -> Self {
        self.value = value.into();
        self
    }
    pub fn width(mut self, width: f32) -> Self {
        self.width = Some(width);
        self
    }
    pub fn truncate(mut self) -> Self {
        self.truncate = true;
        self
    }
    pub fn show_ui<R>(mut self, ui: &mut Ui, contents: impl FnOnce(&mut Ui) -> R) -> egui::InnerResponse<Option<R>> {
        if let Some(label) = self.label.take() {
            return ui
                .horizontal(|ui| {
                    // Keep the normal field width when its caption fits. On
                    // narrow rows a long caption can use half and wrap below.
                    let row = (ui.available_width() - ui.spacing().item_spacing.x).max(0.);
                    let width = self.width.unwrap_or(ui.spacing().combo_width);
                    let caption = if row < 2. * width {
                        let text = label.clone().into_galley(ui, Some(TextWrapMode::Extend), f32::INFINITY, TextStyle::Body);
                        text.size().x.min(0.5 * row)
                    } else {
                        width
                    };
                    let space = row - caption;
                    let result = self.width(width.min(space)).show_with_limit(ui, space, contents);
                    let name = ui.add(Caption::new(label).wrap());
                    egui::InnerResponse { response: result.response.labelled_by(name.id), inner: result.inner }
                })
                .inner;
        }
        self.show_with_limit(ui, f32::INFINITY, contents)
    }

    fn show_with_limit<R>(self, ui: &mut Ui, limit: f32, contents: impl FnOnce(&mut Ui) -> R) -> egui::InnerResponse<Option<R>> {
        let id = ui.make_persistent_id(self.widget_key);
        let list = id.with("popup");
        let value = self.value.text().to_owned();
        let mut width = self.width.unwrap_or(ui.spacing().combo_width);
        let face = self.value.clone();
        if !self.truncate {
            let text = self.value.into_galley(ui, Some(TextWrapMode::Extend), f32::INFINITY, TextStyle::Button);
            width = width.max(text.size().x + ui.spacing().icon_width + ui.spacing().icon_spacing + 2. * ui.spacing().button_padding.x);
        }
        let size = egui::vec2(width.min(limit), ui.spacing().interact_size.y);
        if craft_ui::runtime::measure::active(ui.ctx()) || !ui.is_visible() {
            // Under its own id, so that focus asked for while the window is measured reaches the field.
            let (_, rect) = ui.allocate_space(size);
            return egui::InnerResponse { inner: None, response: ui.interact(rect, id, egui::Sense::hover()) };
        }
        let (_, rect) = ui.allocate_space(size);
        let open = egui::Popup::is_id_open(ui.ctx(), list);
        // The first popup pass can be invisible while it measures the list.
        // Defer the focus handoff until an enabled row has registered.
        let focus_pending = list.with("focus_pending");
        let (response, activated) = if !open && !ui.is_rect_visible(rect) && !ui.memory(|m| m.has_focus(id)) {
            let response = ui.interact(rect, id, egui::Sense::click());
            response.widget_info(|| {
                let mut info = egui::WidgetInfo::new(egui::Role::ComboBox);
                info.enabled = ui.is_enabled();
                info.current_text_value = Some(value.clone());
                info
            });
            ui.ctx().accesskit_node_builder(id, |node| {
                node.set_role(egui::accesskit::Role::ComboBox);
                node.set_value(value.clone());
                node.set_expanded(false);
            });
            if !response.clicked() {
                ui.data_mut(|d| d.remove_temp::<bool>(focus_pending));
                return egui::InnerResponse { response, inner: None };
            }
            // A screen reader can activate a control under a scroller.
            response.scroll_to_me(None);
            (response, true)
        } else {
            Self::button(ui, id, rect, &value, face, open)
        };
        // The list opens with its current choice over the field, and stays there while it is open.
        let place_id = list.with("place");
        if activated && !egui::Popup::is_id_open(ui.ctx(), list) {
            ui.data_mut(|d| {
                d.insert_temp(focus_pending, true);
                d.remove_temp::<Option<ListPlace>>(place_id);
            });
        }
        let measured = ui.data(|d| d.get_temp::<Option<ListPlace>>(place_id));
        let mut place = None;
        // Marking the focused row is for the keyboard: it starts with the first key in a list opened with the pointer.
        let opened_by_pointer = list.with("by_pointer");
        if activated {
            let by_pointer = response.clicked_by(egui::PointerButton::Primary) && ui.input(|i| i.pointer.any_released());
            ui.data_mut(|d| d.insert_temp(opened_by_pointer, by_pointer));
        } else if ui.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Key { pressed: true, .. }))) {
            ui.data_mut(|d| d.remove_temp::<bool>(opened_by_pointer));
        }
        let by_pointer = ui.data(|d| d.get_temp::<bool>(opened_by_pointer)).unwrap_or(false);
        let height = ui.spacing().combo_height;
        let mut popup = egui::Popup::menu(&response);
        if let Some(Some(at)) = measured {
            let screen = ui.ctx().content_rect();
            let top = (rect.center().y - at.current).min(screen.bottom() - at.height).max(screen.top());
            popup = popup.anchor(egui::Rect::from_min_size(egui::pos2(rect.left(), top), egui::vec2(rect.width(), 0.))).align_alternatives(&[]);
        }
        let shown = popup
            .open_memory(activated.then_some(egui::SetOpenCommand::Toggle))
            .id(list)
            .width(rect.width())
            .max_height_from_constrain(true)
            .style(list_style(ui))
            .show(|ui| {
                ui.set_min_width(ui.available_width());
                let mut area = egui::ScrollArea::vertical().max_height(height);
                // Until the focus is on a row, the scroll is the one the list was placed with.
                if let Some(Some(at)) = measured
                    && ui.data(|d| d.get_temp::<bool>(focus_pending)).unwrap_or(false)
                {
                    area = area.vertical_scroll_offset(at.scroll);
                }
                let mut current = None;
                let area = area.show(ui, |ui| {
                    let top = ui.min_rect().top();
                    ui.style_mut().wrap_mode = Some(TextWrapMode::Extend);
                    let rows: PickerRows = std::sync::Arc::new(std::sync::Mutex::new(PickerFocus { by_pointer, ..Default::default() }));
                    let scope = egui::UiStackInfo::default().with_tag_value("picker_rows", rows.clone());
                    let result = ui.scope_builder(egui::UiBuilder::new().ui_stack_info(scope), contents).inner;
                    let rows = rows.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    current = rows.current.map(|row| row.center().y - top);
                    let escape = ui.input(|input| input.key_pressed(egui::Key::Escape));
                    // The popup handles outside clicks. Return focus to the picker after
                    // Enter, Space or Escape; leave focus alone after a pointer click so
                    // Space stays free for playback and Enter stays free for the dialog.
                    if rows.clicked || escape {
                        ui.close();
                        if escape || !rows.clicked_by_pointer {
                            response.request_focus();
                        } else if let Some(focused) = rows.focused {
                            ui.memory_mut(|m| m.surrender_focus(focused.id));
                        }
                        return result;
                    }
                    if let Some(row) = rows.target(ui, focus_pending) {
                        ui.memory_mut(|m| m.request_focus_with_filter(row.id, egui::EventFilter { vertical_arrows: true, ..Default::default() }));
                        ui.scroll_to_rect(row.rect, None);
                    }
                    result
                });
                place = current.map(|y| {
                    let room = area.inner_rect.height();
                    let scroll = (y - 0.5 * room).clamp(0., (area.content_size.y - room).max(0.));
                    ListPlace { current: area.inner_rect.top() + y - scroll, scroll, height: 0. }
                });
                area.inner
            });
        if let Some(shown) = &shown
            && measured.is_none()
        {
            let list = shown.response.rect;
            let place = place.map(|at| ListPlace { current: at.current - list.top(), height: list.height(), ..at });
            ui.data_mut(|d| d.insert_temp(place_id, place));
        }
        let inner = shown.map(|shown| shown.inner);
        if inner.is_some() {
            ui.ctx().accesskit_node_builder(list, |node| node.set_role(egui::accesskit::Role::ListBox));
        }
        ui.ctx().accesskit_node_builder(id, |node| {
            node.set_role(egui::accesskit::Role::ComboBox);
            node.set_value(value);
            node.set_expanded(inner.is_some());
        });
        if !egui::Popup::is_id_open(ui.ctx(), list) {
            ui.data_mut(|d| d.remove_temp::<bool>(focus_pending));
        }
        egui::InnerResponse { response, inner }
    }

    fn button(ui: &mut Ui, id: egui::Id, rect: egui::Rect, value: &str, face: WidgetText, open: bool) -> (Response, bool) {
        let button = Button::new(value.to_owned())
            .id(id)
            .frame(craft_ui::buttons::ButtonFrame::Dropdown)
            .tight()
            .painted("")
            .popup(craft_ui::contract::PopupKind::Listbox)
            .expanded(open)
            .show_at(ui, rect);
        Self::paint_field(ui, rect, face, &button.response);
        let keyed = button.response.enabled()
            && button.response.has_focus()
            && ui.input_mut(|input| {
                let activation = input.events.iter().find_map(|event| match event {
                    egui::Event::Key { key: key @ (egui::Key::Enter | egui::Key::Space), pressed: true, repeat: false, modifiers, .. }
                        if modifiers.is_none() =>
                    {
                        Some(*key)
                    }
                    _ => None,
                });
                activation.is_some_and(|key| input.consume_key(egui::Modifiers::NONE, key))
            });
        let activated = button.clicked() || button.response.clicked() || keyed;
        (button.response, activated)
    }

    /// Paints the closed field over Craft's button: a flat well like a text field's, the value, and a small arrow in
    /// the upper right.
    fn paint_field(ui: &Ui, rect: egui::Rect, value: WidgetText, response: &Response) {
        let v = ui.visuals();
        let enabled = ui.is_enabled();
        let fade = |c: Color32| if enabled { c } else { c.gamma_multiply(0.5) };
        let lit = enabled && response.hovered();
        let well = if lit { v.extreme_bg_color.lerp_to_gamma(v.text_color(), 0.08) } else { v.extreme_bg_color };
        let edge = if crate::theme::well_stands_out(v) { egui::Stroke::NONE } else { egui::Stroke::new(1.0, fade(crate::theme::control_edge(v))) };
        ui.painter().rect(rect, 2.0, well, edge, egui::StrokeKind::Inside);
        let pad = ui.spacing().button_padding.x;
        let arrow = egui::pos2(rect.right() - pad - 0.5 * ARROW.x, rect.top() + 0.4 * rect.height());
        let ink = if enabled { v.text_color() } else { disabled_text_color(ui) };
        let half = 0.5 * ARROW;
        let corners = vec![arrow - half, arrow + egui::vec2(half.x, -half.y), arrow + egui::vec2(0., half.y)];
        let arrow_ink = if enabled { v.weak_text_color() } else { ink };
        ui.painter().add(egui::Shape::convex_polygon(corners, arrow_ink, egui::Stroke::NONE));
        let room = (arrow.x - half.x - 4. - rect.left() - pad).max(0.);
        let text = value.into_galley(ui, Some(TextWrapMode::Truncate), room, TextStyle::Button);
        ui.painter().galley(egui::pos2(rect.left() + pad, rect.center().y - 0.5 * text.size().y), text, ink);
        crate::widgets::show_focus(ui.painter(), rect, response);
    }
}

#[test]
fn progress_spans_the_dialog_and_follows_the_task_window_width() {
    let ctx = egui::Context::default();
    crate::framework::install_headless(&ctx);
    for width in [320., 480.] {
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            ui.set_width(width);
            let row = egui::vec2(width, ui.spacing().interact_size.y);
            assert_eq!(ui.progress(0.5).rect.size(), row);
        });
        output.textures_delta.clear();
    }
}

#[test]
fn picker_moves_focus_and_activates_the_focused_choice() {
    let ctx = egui::Context::default();
    let mut current = 1;
    let mut rows = Vec::new();
    let mut trigger = egui::Id::NULL;
    let mut frame = |key: Option<egui::Key>, focus: bool| {
        let events = key
            .into_iter()
            .map(|key| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE })
            .collect();
        let mut out = ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| {
            rows.clear();
            let result = Picker::new("pick").selected_text("test").show_ui(ui, |ui| {
                for (i, name) in ["one", "two", "three"].into_iter().enumerate() {
                    rows.push(ui.choose(&mut current, i, name).id);
                }
            });
            trigger = result.response.id;
            if focus {
                result.response.request_focus();
            }
        });
        out.textures_delta.clear();
        let focused = ctx.memory(|m| m.focused());
        (rows.iter().position(|id| Some(*id) == focused), current, focused == Some(trigger), !rows.is_empty())
    };
    frame(None, true);
    frame(Some(egui::Key::Enter), false);
    let opened = frame(None, false);
    assert_eq!(opened.0, Some(1), "{opened:?}");
    let down = frame(Some(egui::Key::ArrowDown), false);
    assert_eq!(down.0, Some(2), "{down:?}");
    let up = frame(Some(egui::Key::ArrowUp), false);
    assert_eq!(up.0, Some(1), "{up:?}");
    let tab = frame(Some(egui::Key::Tab), false);
    assert_eq!(tab.0, Some(2), "{tab:?}");
    let up = frame(Some(egui::Key::ArrowUp), false);
    assert_eq!(up.0, Some(1), "after Tab: {up:?}");
    frame(Some(egui::Key::ArrowUp), false);
    let activated = frame(Some(egui::Key::Enter), false);
    assert_eq!(activated.1, 0, "{activated:?}");
    let picked = frame(None, false);
    assert!(!picked.3, "Enter dismisses the list: {picked:?}");
    assert!(picked.2, "Enter returns focus to the picker: {picked:?}");
    frame(Some(egui::Key::Space), false);
    let reopened = frame(None, false);
    assert_eq!(reopened.0, Some(0), "Space opens on the current row: {reopened:?}");
    frame(Some(egui::Key::Escape), false);
    let cancelled = frame(None, false);
    assert!(!cancelled.3 && cancelled.2, "Escape closes the list and returns focus: {cancelled:?}");
    assert_eq!(cancelled.1, 0, "Escape keeps the current choice");
}

mod number;
pub use number::{Number, duration_slider, slider};
pub(crate) use number::{number_escaped, number_escaped_on_layer};

const DISABLED_CONTROLS: &str = "disabled_craft_controls";

/// `add_enabled_ui` for content drawn by Craft's controls. Craft paints a disabled control from the theme's disabled
/// colours; egui's `disable()` also multiplies the painter's opacity, which would dim that look a second time.
/// Keep any fade inherited from the parent.
pub fn enabled_ui<R>(ui: &mut Ui, enabled: bool, add: impl FnOnce(&mut Ui) -> R) -> egui::InnerResponse<R> {
    if enabled || !ui.is_enabled() {
        return ui.scope(add);
    }
    let info = egui::UiStackInfo::default().with_tag(DISABLED_CONTROLS);
    ui.scope_builder(egui::UiBuilder::new().ui_stack_info(info), |ui| {
        let opacity = ui.opacity();
        ui.disable();
        ui.set_opacity(opacity);
        add(ui)
    })
}

/// A single line with the width reserved by its inspector or dialog row.
pub struct Input<'a> {
    field: craft_ui::text::TextField<'a>,
    value: &'a mut String,
    width: Option<f32>,
    id: Option<egui::Id>,
}
impl<'a> Input<'a> {
    pub fn new(value: &'a mut String) -> Self {
        Self {
            field: craft_ui::text::TextField::new("", Bind::given(value.clone())).limit(None).keeps_on_escape().submits(),
            value,
            width: None,
            id: None,
        }
    }
    /// A search field: a magnifier before the text and, while there is text, an X at the far end that clears it.
    /// Escape keeps the text and goes on to the window, as in a plain field.
    pub fn search(value: &'a mut String) -> Self {
        let field = craft_ui::text::TextField::search("", Bind::given(value.clone())).limit(None).keeps_on_escape().submits();
        Self { field, ..Self::new(value) }
    }
    pub fn desired_width(mut self, width: f32) -> Self {
        self.width = Some(width);
        self
    }
    pub fn id(mut self, id: egui::Id) -> Self {
        self.id = Some(id);
        self
    }
    pub fn hint_text(mut self, hint: impl Into<WidgetText>) -> Self {
        let text = hint.into().text().to_owned();
        self.field = self.field.label(text.clone()).placeholder(text);
        self
    }
}
impl Widget for Input<'_> {
    fn ui(self, ui: &mut Ui) -> Response {
        let width = self.width.unwrap_or(ui.spacing().text_edit_width).min(ui.available_width()).max(ui.spacing().interact_size.x);
        let (auto, rect) = ui.allocate_space(egui::vec2(width, ui.spacing().interact_size.y));
        let id = self.id.unwrap_or(auto);
        // A focus asked for from outside ([`take_input_focus`]) goes through Craft's own stop: egui's focus on the field's id
        // alone is not the text part, which would not take the typing or the Enter.
        // A sizing pass of the menu around it (drawn invisibly) is not the pass that takes it.
        let drawn = ui.is_visible() && !craft_ui::runtime::measure::active(ui.ctx());
        let asked = drawn && ui.ctx().data_mut(|d| d.remove_temp::<bool>(id.with("take_focus"))).unwrap_or(false);
        // While a host egui popup is open, Craft clears egui's focus move on its own fields (`focus::begin`).
        // Restore Tab before the field registers; for Shift+Tab, move directly to the previous focusable control on
        // this popup layer because TextField senses its outer id before its text part, which would otherwise capture
        // egui's `FocusDirection::Previous`.
        let in_popup = egui::Popup::is_id_open(ui.ctx(), ui.layer_id().id) || egui::containers::menu::is_in_menu(ui);
        let leaving = if drawn && in_popup && craft_ui::runtime::focus::has(ui.ctx(), id) { popup_tab_direction(ui) } else { None };
        if let Some(direction) = leaving {
            match direction {
                egui::FocusDirection::Previous => {
                    let layer = ui.layer_id();
                    let focused = ui.memory(|m| m.focused());
                    let prev = ui.ctx().viewport(|v| {
                        let keep = |w: &egui::WidgetRect| w.enabled && w.sense.is_focusable() && w.id != id && Some(w.id) != focused;
                        v.this_pass
                            .widgets
                            .get_layer(layer)
                            .filter(|w| keep(w))
                            .last()
                            .or_else(|| v.prev_pass.widgets.get_layer(layer).filter(|w| keep(w)).last())
                            .map(|w| w.id)
                    });
                    if let Some(prev) = prev {
                        ui.memory_mut(|m| m.request_focus(prev));
                        ui.ctx().request_repaint();
                    }
                }
                _ => {
                    ui.memory_mut(|m| m.move_focus(direction));
                    ui.ctx().request_repaint();
                }
            }
        }
        // egui's Tab navigation inside a popup and a native child window can give focus directly to the outer field id.
        // Forward that request to the text part so the field accepts typing, routes clipboard shortcuts and reports
        // TextInput focus. Elsewhere the outer id keeps the focus it was given.
        let forwards = drawn && leaving.is_none() && (in_popup || (self.id.is_some() && ui.ctx().viewport_id() != egui::ViewportId::ROOT));
        let outer_focus = forwards && ui.memory(|m| m.has_focus(id));
        let field = if asked || outer_focus { self.field.request_focus(craft_ui::runtime::focus::FocusRequest::Take) } else { self.field };
        let edit = field.id(id).show_at(ui, rect);
        // If egui's Tab / Shift+Tab landed focus on the outer `id` during `show_at`, forward it to the text part in
        // this pass so `focus::end` enters the text stop instead of dropping the unrecognized outer id.
        if forwards && in_popup && ui.memory(|m| m.has_focus(id)) {
            craft_ui::runtime::focus::request(ui.ctx(), craft_ui::runtime::focus::FocusTarget::Id(id));
        }
        let mut response = edit.response;
        // Ending a live edit can report the same text again. Treating a
        // commit as a change would discard fresh analysis results.
        response.flags.remove(egui::response::Flags::CHANGED);
        if let Some(next) = edit.events.landed()
            && next != self.value
        {
            self.value.clone_from(next);
            response.mark_changed();
        }
        if edit.submitted {
            let pass = response.ctx.cumulative_pass_nr();
            response.ctx.data_mut(|d| d.insert_temp(response.id.with("input_submitted"), pass));
        }
        response
    }
}

/// Whether Craft's text field behind `input` took a submitting Enter in this pass. Craft takes that press out of the raw
/// input and the field keeps the keyboard, so neither `lost_focus` nor the events tell it.
pub(crate) fn input_submitted(input: &Response) -> bool {
    let pass = input.ctx.cumulative_pass_nr();
    input.ctx.data(|d| d.get_temp::<u64>(input.id.with("input_submitted"))) == Some(pass)
}

/// Gives the keyboard to `input`'s text part in the next pass: what `request_focus` on its response should mean.
pub(crate) fn take_input_focus(input: &Response) {
    input.ctx.data_mut(|d| d.insert_temp(input.id.with("take_focus"), true));
    input.ctx.request_repaint();
}

#[test]
fn rich_actions_and_the_new_badge_keep_their_ink_and_type() {
    use crate::theme::{Tokens, bold, lock_test_palette};
    let _palette = lock_test_palette();
    let ctx = egui::Context::default();
    crate::framework::install_headless(&ctx);
    crate::fonts::install(&ctx, false);
    let t = Tokens::current();
    let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
        ui.choice(false, egui::RichText::new("Matched").color(t.meter_yellow));
        ui.action(egui::RichText::new("Column").font(bold(10.5)).color(t.text_dim));
        ui.caption(egui::RichText::new("NEW").font(bold(9.5)).color(t.text_dark).background_color(t.meter_green));
    });
    let style = |name: &str| {
        let mut drawn = output.shapes.iter().filter_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == name => Some(&t.galley.job.sections[0].format),
            _ => None,
        });
        let face = drawn.next().unwrap_or_else(|| panic!("missing {name}"));
        assert!(drawn.next().is_none(), "{name} was drawn twice");
        face
    };
    assert_eq!(style("Matched").color, t.meter_yellow);
    assert_eq!(style("Column").font_id, bold(10.5));
    assert_eq!(style("Column").color, t.text_dim);
    assert_eq!(style("NEW").font_id, bold(9.5));
    assert_eq!(style("NEW").color, t.text_dark);
    assert_eq!(style("NEW").background, t.meter_green);
    output.textures_delta.clear();
}

#[cfg(test)]
mod action_tests;
#[cfg(test)]
mod menu_tests;
#[cfg(test)]
mod picker_and_link_tests;

#[cfg(test)]
mod enabled_ui_tests {
    use super::enabled_ui;

    #[test]
    fn a_caption_beside_disabled_controls_keeps_the_hosts_single_fade() {
        use super::EditorUi as _;
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(Default::default(), |ui| {
            ui.set_opacity(0.8);
            ui.caption("Active");
            ui.add_enabled_ui(false, |ui| {
                ui.caption("Host");
            });
            enabled_ui(ui, false, |ui| {
                ui.caption("Craft");
            });
        });
        let opacity = |name: &str| {
            out.shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(text) if text.galley.text() == name => Some(text.fallback_color.a()),
                    _ => None,
                })
                .unwrap()
        };
        assert!(opacity("Host") < opacity("Active"));
        assert_eq!(opacity("Craft"), opacity("Host"));
        out.textures_delta.clear();
    }

    #[test]
    fn report_text_beside_disabled_controls_keeps_the_hosts_single_fade() {
        use super::report_text;
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(Default::default(), |ui| {
            ui.set_opacity(0.8);
            ui.add(report_text("Active"));
            ui.add_enabled_ui(false, |ui| {
                ui.add(report_text("Host"));
            });
            enabled_ui(ui, false, |ui| {
                ui.add(report_text("Craft"));
            });
        });
        let opacity = |name: &str| {
            out.shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(text) if text.galley.text() == name => Some(text.fallback_color.a()),
                    _ => None,
                })
                .unwrap()
        };
        assert!(opacity("Host") < opacity("Active"));
        assert_eq!(opacity("Craft"), opacity("Host"));
        out.textures_delta.clear();
    }

    fn inside(enabled: bool, parent_opacity: f32) -> (bool, f32, bool, f32) {
        let mut seen = (true, 0.0, true, 0.0);
        let mut h = egui_kittest::Harness::new_ui(|ui| {
            ui.set_opacity(parent_opacity);
            enabled_ui(ui, enabled, |inner| seen = (inner.is_enabled(), inner.opacity(), true, 0.0));
            seen.3 = ui.opacity();
            seen.2 = ui.is_enabled();
        });
        h.run();
        drop(h);
        seen
    }

    #[test]
    fn a_disabled_scope_keeps_the_opacity_its_parent_had_so_craft_is_not_dimmed_twice() {
        let (enabled, opacity, parent_enabled, parent_opacity) = inside(false, 1.0);
        assert!(!enabled, "the scope refuses input");
        assert_eq!(opacity, 1.0, "egui's disabled alpha would dim Craft's own disabled look a second time");
        assert!(parent_enabled, "the parent stays enabled");
        assert_eq!(parent_opacity, 1.0);
        assert_eq!(inside(false, 0.6).1, 0.6, "a fading parent still fades its disabled child");
    }

    #[test]
    fn an_enabled_scope_changes_nothing() {
        let (enabled, opacity, ..) = inside(true, 1.0);
        assert!(enabled);
        assert_eq!(opacity, 1.0);
    }
}
