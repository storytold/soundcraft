//! SoundCraft's compact numeric rows. A frame of layout must not quantize a
//! stored value, even when the displayed precision or range is narrower.
use super::EditorUi as _;
use craft_behavior::{DragModifier, DragModifiers, NumberCodec};
use craft_ui::{
    contract::{Bind, Props, Show, Sizing},
    runtime::env::{Env, WheelScope, with_env},
    text::{NumberField, NumberFit, NumberValue},
};
use egui::{Response, Ui, Widget, emath::Numeric};
use std::ops::RangeInclusive;

// A cleared live edit proposes its starting value while its text is empty.
// Keep it distinct from the same number entered deliberately.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Entry {
    Initial(f64),
    Number(f64),
    Blank,
}
impl NumberValue for Entry {
    fn number(&self) -> Option<f64> {
        match *self {
            Self::Number(n) | Self::Initial(n) => Some(n),
            Self::Blank => None,
        }
    }
    fn of_number(n: f64) -> Self {
        Self::Number(n)
    }
    fn blank() -> Option<Self> {
        Some(Self::Blank)
    }
    fn named(&self) -> Option<u32> {
        None
    }
    fn from_name(_: u32) -> Option<Self> {
        None
    }
}

pub struct Number<'a, T> {
    value: &'a mut T,
    bounds: RangeInclusive<f64>,
    unit: &'a str,
    label: &'a str,
}
impl<'a, T: Numeric> Number<'a, T> {
    pub fn new(value: &'a mut T) -> Self {
        Self { value, bounds: T::MIN.to_f64()..=T::MAX.to_f64(), unit: "", label: "" }
    }
    pub fn range<V: Numeric>(mut self, range: RangeInclusive<V>) -> Self {
        self.bounds = range.start().to_f64()..=range.end().to_f64();
        self
    }
    pub fn unit(mut self, unit: &'a str) -> Self {
        self.unit = unit.trim();
        self
    }
    pub fn label(mut self, label: &'a str) -> Self {
        self.label = label;
        self
    }
}
impl<T: Numeric> Widget for Number<'_, T> {
    fn ui(self, ui: &mut Ui) -> Response {
        with_env(ui, |env| env.wheel = Some(WheelScope::Scroll), |ui| self.show_scoped(ui))
    }
}
impl<T: Numeric> Number<'_, T> {
    fn show_scoped(self, ui: &mut Ui) -> Response {
        let old = *self.value;
        let shown = Entry::Initial(old.to_f64());
        let digits = if T::INTEGRAL { 0 } else { 2 };
        // Match a bounded fractional track's hundredth-of-range increment,
        // within the field's display precision and ordinary unit step.
        // Whole numbers step by 1 on arrows and scrub at 1 per 4 points like egui's DragValue.
        let step = if T::INTEGRAL { 1.0 } else { ((self.bounds.end() - self.bounds.start()).abs() / 100.0).clamp(0.01, 1.0) };
        let scrub_step = if T::INTEGRAL { 0.25 } else { step };
        let codec = NumberCodec::new(Env::of(ui).units().reader(None), digits)
            .empty_as(old.to_f64())
            .or_parse(|text| text.parse::<f64>().ok().filter(|x| x.is_finite()));
        let mut field = NumberField::named(self.label.to_owned(), Bind::given(shown))
            .range(self.bounds)
            .codec(codec)
            .leading_plus_absolute(true)
            .pointer_modifiers(DragModifiers::new(Some(DragModifier::Shift), None))
            .step(step)
            .scrub_step(scrub_step)
            .max_decimals(digits)
            .whole_only(T::INTEGRAL)
            .unit(self.unit.to_owned())
            .select_on_focus()
            .size(craft_theme::ControlSize::Sm)
            .sizing(Sizing::Content)
            .fit(NumberFit::Value);
        let width = field.measure_in(ui, craft_behavior::Proposal::Ideal).x.max(ui.spacing().interact_size.x);
        let size = egui::vec2(width, ui.spacing().interact_size.y);
        if !ui.is_visible() || craft_ui::runtime::measure::active(ui.ctx()) {
            return ui.allocate_response(size, egui::Sense::hover());
        }
        let (id, rect) = ui.allocate_space(size);
        let had_focus = craft_ui::runtime::focus::has(ui.ctx(), id);
        let menu_open = crate::framework::craft_popup_open(ui.ctx());
        let edit = field.id(id).show_at(ui, rect).edit;
        // The text part owns a child focus ID. Return Space to playback after
        // a scrub or Enter, without disturbing a new Tab target or an arrow edit.
        // An Escape not taken by the field's own menu also leaves focus so a
        // floating tool window closes on the next Escape instead of trapping it.
        let scrubbed = edit.events.ended().is_some() && ui.input(|i| i.pointer.primary_released());
        let escaped = had_focus
            && !menu_open
            && (edit.escaped
                || crate::widgets::fresh_press(ui.ctx(), |key, mods| key == egui::Key::Escape && mods.is_none())
                || crate::framework::escape_pressed(ui.ctx()));
        if escaped {
            record_number_escaped(ui.ctx(), id, ui.layer_id());
        }
        if (edit.submitted || scrubbed || escaped) && craft_ui::runtime::focus::has(ui.ctx(), id) {
            ui.memory_mut(egui::Memory::stop_text_input);
        }
        // Clearing a draft is reported as a provisional return to its initial
        // value. Ignore that update, but honor an explicit Escape or a valid
        // edit back to the same number, including a deletion at the start.
        let cleared = matches!(edit.events.last(), Some(craft_behavior::EditEvent::Update { value: Entry::Initial(_), .. }));
        let next = edit.events.landed().and_then(NumberValue::number);
        let mut response = edit.response;
        // Craft marks the whole gesture changed at commit. A live form must
        // only write to the engine in a pass that changed its own value.
        response.flags.remove(egui::response::Flags::CHANGED);
        if !cleared
            && let Some(n) = next
            && n.is_finite()
            && n != old.to_f64()
        {
            *self.value = T::from_f64(if T::INTEGRAL { n.round() } else { n });
            if *self.value != old {
                response.mark_changed();
            }
        }
        response
    }
}

fn number_escaped_layer_id() -> egui::Id {
    egui::Id::unique("soundcraft.number_escaped_layer")
}

fn record_number_escaped(ctx: &egui::Context, id: egui::Id, layer: egui::LayerId) {
    let pass = ctx.cumulative_pass_nr();
    ctx.data_mut(|d| {
        d.insert_temp(id.with("number_escaped"), pass);
        d.insert_temp(number_escaped_layer_id(), (layer, pass));
    });
}

/// Whether the [`Number`] field behind `response` left focus on Escape in this pass.
pub(crate) fn number_escaped(response: &Response) -> bool {
    let pass = response.ctx.cumulative_pass_nr();
    response.ctx.data(|d| d.get_temp::<u64>(response.id.with("number_escaped"))) == Some(pass)
}

/// Whether any [`Number`] field drawn on `layer` left focus on Escape in this pass.
pub(crate) fn number_escaped_on_layer(ctx: &egui::Context, layer: egui::LayerId) -> bool {
    let pass = ctx.cumulative_pass_nr();
    ctx.data(|d| d.get_temp::<(egui::LayerId, u64)>(number_escaped_layer_id())) == Some((layer, pass))
}

/// The event operations panels pair a drag track with a typed input.
pub fn slider<T: Numeric>(ui: &mut Ui, value: &mut T, range: RangeInclusive<T>, label: &str) -> Response {
    slider_row(ui, value, range, label, None)
}

/// [`slider`] with its drag track and its typed input as two responses, for a caller that must know which has the keyboard.
pub fn slider_parts<T: Numeric>(ui: &mut Ui, value: &mut T, range: RangeInclusive<T>, label: &str) -> (Response, Response) {
    slider_row_parts(ui, value, range, label, None)
}

/// Change Duration and Real-Time Properties both nudge a note's length by five percentage points.
pub fn duration_slider(ui: &mut Ui, value: &mut f64, range: RangeInclusive<f64>, label: &str) -> Response {
    slider_row(ui, value, range, label, Some(5.0))
}

fn slider_row<T: Numeric>(ui: &mut Ui, value: &mut T, range: RangeInclusive<T>, label: &str, nudge: Option<f64>) -> Response {
    let (track, field) = slider_row_parts(ui, value, range, label, nudge);
    track.union(field)
}

fn slider_row_parts<T: Numeric>(ui: &mut Ui, value: &mut T, range: RangeInclusive<T>, label: &str, nudge: Option<f64>) -> (Response, Response) {
    let bounds = range.start().to_f64()..=range.end().to_f64();
    let mut thumb = value.to_f64();
    let size = egui::vec2(ui.spacing().slider_width, ui.spacing().interact_size.y);
    ui.horizontal(|ui| {
        with_env(
            ui,
            |env| env.wheel = Some(WheelScope::Scroll),
            |ui| {
                let slider = craft_ui::value_drag::Slider::new(Bind::bound(&mut thumb), bounds);
                let slider = if let Some(step) = nudge {
                    // A fixed grid would snap 100% to 101% on the 1–400% track and quantize pointer edits.
                    slider.stepper(move |from, direction, count| from + f64::from(direction) * count * step)
                } else if T::INTEGRAL {
                    slider.step(1.0)
                } else {
                    slider
                };
                let (id, rect) = ui.allocate_space(size);
                let mut track = slider
                    .pointer_modifiers(DragModifiers::new(None, None))
                    .track_press(craft_ui::value_drag::TrackPress::OnPress)
                    .label(label.to_owned())
                    .id(id)
                    .show_at(ui, rect);
                // A press on the thumb takes focus even if the pointer never moves.
                // Remember the press so releasing it returns Space to playback.
                // Keyboard nudges still keep focus for the next arrow.
                let press = track.response.id.with("slider_press");
                if track.response.is_pointer_button_down_on() && ui.input(|i| i.pointer.primary_pressed()) {
                    ui.data_mut(|d| d.insert_temp(press, true));
                }
                if ui.input(|i| i.pointer.primary_released())
                    && (ui.data_mut(|d| d.remove_temp::<bool>(press)).is_some() || track.response.clicked() || track.response.drag_stopped())
                {
                    track.response.surrender_focus();
                }
                track.response.flags.remove(egui::response::Flags::CHANGED);
                if track.events.landed().is_some() {
                    let next = T::from_f64(if T::INTEGRAL { thumb.round() } else { thumb });
                    if *value != next {
                        *value = next;
                        track.response.mark_changed();
                    }
                }
                let field = Number::new(value).range(range).label(label).show_scoped(ui);
                ui.caption(label);
                (track.response, field)
            },
        )
    })
    .inner
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::controls::{Input, Picker};
    use egui::{Context, Event, Key, Modifiers, PointerButton, RawInput, Rect, Shape, pos2};

    #[test]
    fn whole_number_drag_accumulates_quarter_point_steps_while_arrows_step_by_one() {
        let ctx = Context::default();
        crate::framework::install_headless(&ctx);
        let mut value: u32 = 10;
        let frame = |value: &mut u32, events: Vec<Event>, focus: bool| -> Rect {
            let mut rect = Rect::NOTHING;
            let mut out = ctx.run_ui(RawInput { events, ..Default::default() }, |ui| {
                let resp = ui.add(Number::new(value).range(0..=100).label("Loops"));
                rect = resp.rect;
                if focus {
                    craft_ui::runtime::focus::request(ui.ctx(), craft_ui::runtime::focus::FocusTarget::Id(resp.id));
                }
            });
            out.textures_delta.clear();
            rect
        };
        frame(&mut value, vec![], true);
        let rect = frame(&mut value, vec![], false);
        frame(
            &mut value,
            vec![Event::Key { key: Key::ArrowUp, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE }],
            false,
        );
        frame(
            &mut value,
            vec![Event::Key { key: Key::ArrowUp, physical_key: None, pressed: false, repeat: false, modifiers: Modifiers::NONE }],
            false,
        );
        assert_eq!(value, 11, "arrow key steps whole numbers by 1");

        // Release focus so dragging the field body scrubs instead of selecting text.
        ctx.memory_mut(egui::Memory::stop_text_input);
        frame(&mut value, vec![], false);
        let origin = rect.center();
        frame(&mut value, vec![Event::PointerMoved(origin)], false);
        frame(
            &mut value,
            vec![Event::PointerButton { pos: origin, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE }],
            false,
        );
        // Move 1 point per frame across 4 points (past 3pt slop): must accumulate 4 * 0.25 = +1.
        for dx in 1..=4 {
            frame(&mut value, vec![Event::PointerMoved(pos2(origin.x + dx as f32, origin.y))], false);
        }
        assert_eq!(value, 12, "dragging 4 points changes a whole number by 1");
        // Continue moving 1 point per frame up to 20 points total: 11 + 20 * 0.25 = 16.
        for dx in 5..=20 {
            frame(&mut value, vec![Event::PointerMoved(pos2(origin.x + dx as f32, origin.y))], false);
        }
        frame(
            &mut value,
            vec![Event::PointerButton {
                pos: pos2(origin.x + 20.0, origin.y),
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            }],
            false,
        );
        assert_eq!(value, 16, "dragging 20 points at 1 pt/frame changes a whole number by 5");
    }

    #[test]
    fn number_row_matches_interact_height_without_clipping_text() {
        let _palette = crate::theme::lock_test_palette();
        let ctx = Context::default();
        crate::framework::install_headless(&ctx);
        crate::theme::apply(&ctx, false);
        let mut value: f64 = 120.0;
        let mut text = String::from("00:01");
        let (mut number_rect, mut picker_rect, mut input_rect) = (Rect::NOTHING, Rect::NOTHING, Rect::NOTHING);
        let mut shapes = Vec::new();
        for _ in 0..3 {
            let mut out = ctx.run_ui(RawInput::default(), |ui| {
                picker_rect = Picker::new("row-picker").selected_text("linear").show_ui(ui, |_| {}).response.rect;
                number_rect = ui.add(Number::new(&mut value).range(5.0..=999.0).label("Start BPM")).rect;
                input_rect = ui.add(Input::new(&mut text)).rect;
            });
            out.textures_delta.clear();
            shapes = out.shapes;
        }
        assert_eq!(number_rect.height(), picker_rect.height(), "Number height matches Picker height");
        assert_eq!(number_rect.height(), input_rect.height(), "Number height matches Input height");
        let (glyph_bounds, clip) = shapes
            .iter()
            .find_map(|s| match &s.shape {
                Shape::Text(t) if t.galley.text() == "120" => Some((t.galley.mesh_bounds.translate(t.pos.to_vec2()), s.clip_rect)),
                _ => None,
            })
            .expect("number value was painted");
        assert!(
            glyph_bounds.top() >= number_rect.top() && glyph_bounds.bottom() <= number_rect.bottom(),
            "text {glyph_bounds:?} fits inside number field {number_rect:?}"
        );
        assert!(
            glyph_bounds.top() >= clip.top() && glyph_bounds.bottom() <= clip.bottom(),
            "text {glyph_bounds:?} is not clipped vertically by {clip:?}"
        );
    }
}

#[cfg(test)]
mod numeric_input_tests {
    use super::*;
    use egui::{Event, Key, Modifiers, PointerButton, Pos2, accesskit::Role, vec2};
    use egui_kittest::{Harness, kittest::Queryable as _};

    fn field(initial: f64) -> Harness<'static, f64> {
        Harness::builder().with_context_setup(crate::framework::install_headless).build_ui_state(
            |ui, value: &mut f64| {
                ui.add(Number::new(value).range(0.0..=400.0).label("Value"));
            },
            initial,
        )
    }
    fn track() -> Harness<'static, f64> {
        Harness::builder().with_context_setup(crate::framework::install_headless).build_ui_state(
            |ui, value: &mut f64| {
                slider(ui, value, 0.0..=100.0, "Value");
            },
            50.,
        )
    }
    fn type_number(h: &mut Harness<'_, f64>, text: &str) {
        h.get_by_role(Role::SpinButton).focus();
        h.run_steps(3);
        h.event(Event::Text(text.into()));
        h.run_steps(2);
    }
    #[test]
    fn signed_number_is_absolute() {
        let mut h = field(90.);
        type_number(&mut h, "+20");
        h.key_press(Key::Enter);
        h.run_steps(3);
        assert_eq!(*h.state(), 20.);
    }
    #[test]
    fn exponent_sets_tempo() {
        let mut h = field(90.);
        type_number(&mut h, "1.2e2");
        h.key_press(Key::Enter);
        h.run_steps(3);
        assert_eq!(*h.state(), 120.);
    }
    #[test]
    fn clearing_an_edit_keeps_the_last_valid_value() {
        let mut h = field(4.);
        type_number(&mut h, "8");
        assert_eq!(*h.state(), 8.);
        h.key_press(Key::Backspace);
        h.run_steps(2);
        assert_eq!(*h.state(), 8.);
        h.key_press(Key::Enter);
        h.run_steps(3);
        assert_eq!(*h.state(), 8.);
    }
    fn wheel(h: &mut Harness<'_, f64>, role: Role) {
        let control = h.get_by_role(role);
        let center = control.rect().center();
        control.focus();
        h.run_steps(3);
        h.event(Event::PointerMoved(center));
        h.run_steps(1);
        h.event(Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: vec2(0., 3.),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: Modifiers::NONE,
        });
        h.run_steps(3);
        assert_eq!(*h.state(), 50.);
    }
    #[test]
    fn wheel_does_not_edit_a_focused_number() {
        wheel(&mut field(50.), Role::SpinButton);
    }
    #[test]
    fn wheel_does_not_edit_a_focused_slider() {
        wheel(&mut track(), Role::Slider);
    }
    fn press(h: &mut Harness<'_, f64>, at: Pos2, pressed: bool, modifiers: Modifiers) {
        h.event(Event::PointerMoved(at));
        h.run_steps(1);
        h.event(Event::ModifiersChanged(modifiers));
        h.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers });
        h.run_steps(1);
    }
    #[test]
    fn a_click_on_the_thumb_returns_space_to_playback() {
        let mut h = track();
        let p = h.get_by_role(Role::Slider).rect().center();
        press(&mut h, p, true, Modifiers::NONE);
        assert!(h.ctx.memory(|m| m.focused().is_some()));
        press(&mut h, p, false, Modifiers::NONE);
        h.run_steps(2);
        assert!(h.ctx.memory(|m| m.focused().is_none()));
        assert_eq!(*h.state(), 50.);
    }
    #[test]
    fn shift_on_the_number_scrubs_one_tenth_as_far() {
        let mut h = field(50.);
        let at = h.get_by_role(Role::SpinButton).rect().center();
        press(&mut h, at, true, Modifiers::SHIFT);
        h.event(Event::PointerMoved(at + vec2(20., 0.)));
        h.run_steps(1);
        assert_eq!(*h.state(), 52.);
    }
    #[test]
    fn clearing_then_typing_replaces_the_number() {
        let mut h = field(4.);
        type_number(&mut h, "8");
        h.key_press(Key::Backspace);
        h.run_steps(2);
        h.event(Event::Text("9".into()));
        h.run_steps(2);
        h.key_press(Key::Enter);
        h.run_steps(2);
        assert_eq!(*h.state(), 9.);
    }
    #[test]
    fn dropping_a_leading_digit_updates_the_number() {
        let mut h = field(4.);
        type_number(&mut h, "18");
        h.key_press(Key::Home);
        h.run_steps(2);
        h.key_press(Key::Delete);
        h.run_steps(2);
        assert_eq!(*h.state(), 8.);
    }
    #[test]
    fn arrows_after_clearing_step_from_the_last_valid_value() {
        for (key, expected) in [(Key::ArrowUp, 9u32), (Key::ArrowDown, 7u32)] {
            let mut h = Harness::builder().with_context_setup(crate::framework::install_headless).build_ui_state(
                |ui, value: &mut u32| {
                    ui.add(Number::new(value).range(1..=100).label("Loops"));
                },
                4u32,
            );
            h.get_by_role(Role::SpinButton).focus();
            h.run_steps(3);
            h.event(Event::Text("8".into()));
            h.run_steps(2);
            assert_eq!(*h.state(), 8);
            h.key_press(Key::Backspace);
            h.run_steps(2);
            assert_eq!(*h.state(), 8);
            h.key_press(key);
            h.run_steps(2);
            assert_eq!(*h.state(), expected, "{key:?} on a cleared field should step from 8");
        }
    }
}
