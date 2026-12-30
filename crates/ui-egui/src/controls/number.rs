//! SoundCraft's compact numeric rows. A frame of layout must not quantize a
//! stored value, even when the displayed precision or range is narrower.
use super::EditorUi as _;
use craft_ui::{
    contract::{Bind, Props, Show, Sizing},
    text::{NumberField, NumberFit},
};
use egui::{Response, Ui, Widget, emath::Numeric};
use std::ops::RangeInclusive;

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
        let old = *self.value;
        let mut shown = Some(old.to_f64());
        let digits = if T::INTEGRAL { 0 } else { 2 };
        // Match a bounded fractional track's hundredth-of-range increment,
        // within the field's display precision and ordinary unit step.
        // Whole numbers step by 1 on arrows and scrub at 1 per 4 points like egui's DragValue.
        let step = if T::INTEGRAL { 1.0 } else { ((self.bounds.end() - self.bounds.start()).abs() / 100.0).clamp(0.01, 1.0) };
        let scrub_step = if T::INTEGRAL { 0.25 } else { step };
        let mut field = NumberField::new(self.label.to_owned(), Bind::bound(&mut shown))
            .range(self.bounds)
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
        let edit = field.id(id).show_at(ui, rect).edit;
        // The text part owns a child focus ID. Return Space to playback after
        // a scrub or Enter, without disturbing a new Tab target or an arrow edit.
        let scrubbed = edit.events.ended().is_some() && ui.input(|i| i.pointer.primary_released());
        if (edit.submitted || scrubbed) && craft_ui::runtime::focus::has(ui.ctx(), id) {
            ui.memory_mut(egui::Memory::stop_text_input);
        }
        let mut response = edit.response;
        if let Some(n) = shown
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

/// The event operations panels pair a drag track with a typed input.
pub fn slider<T: Numeric>(ui: &mut Ui, value: &mut T, range: RangeInclusive<T>, label: &str) -> Response {
    slider_row(ui, value, range, label, None)
}

/// Change Duration and Real-Time Properties both nudge a note's length by five percentage points.
pub fn duration_slider(ui: &mut Ui, value: &mut f64, range: RangeInclusive<f64>, label: &str) -> Response {
    slider_row(ui, value, range, label, Some(5.0))
}

fn slider_row<T: Numeric>(ui: &mut Ui, value: &mut T, range: RangeInclusive<T>, label: &str, nudge: Option<f64>) -> Response {
    let bounds = range.start().to_f64()..=range.end().to_f64();
    let mut thumb = value.to_f64();
    let size = egui::vec2(ui.spacing().slider_width, ui.spacing().interact_size.y);
    ui.horizontal(|ui| {
        let (id, rect) = ui.allocate_space(size);
        let slider = craft_ui::value_drag::Slider::new(Bind::bound(&mut thumb), bounds);
        let slider = if let Some(step) = nudge {
            // A fixed grid would snap 100% to 101% on the 1–400% track and quantize pointer edits.
            slider.stepper(move |from, direction, count| from + f64::from(direction) * count * step)
        } else if T::INTEGRAL {
            slider.step(1.0)
        } else {
            slider
        };
        let mut track = slider.track_press(craft_ui::value_drag::TrackPress::OnPress).label(label.to_owned()).id(id).show_at(ui, rect);
        // A keyboard step keeps focus for the next arrow. A pointer edit does not.
        let released = track.response.drag_stopped() || track.response.clicked() || track.events.ended().is_some();
        if released && ui.input(|i| i.pointer.primary_released()) {
            track.response.surrender_focus();
        }
        if track.events.landed().is_some() {
            let next = T::from_f64(if T::INTEGRAL { thumb.round() } else { thumb });
            if *value != next {
                *value = next;
                track.response.mark_changed();
            }
        }
        let field = ui.add(Number::new(value).range(range).label(label));
        ui.caption(label);
        track.response.union(field)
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
