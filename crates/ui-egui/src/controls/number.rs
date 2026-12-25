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
        let mut field = NumberField::new(self.label.to_owned(), Bind::bound(&mut shown))
            .range(self.bounds)
            .step(1.0)
            .scrub_step(1.0)
            .max_decimals(digits)
            .whole_only(T::INTEGRAL)
            .unit(self.unit.to_owned())
            .select_on_focus()
            .sizing(Sizing::Content)
            .fit(NumberFit::Value);
        let size = field.measure_in(ui, craft_behavior::Proposal::Ideal).max(ui.spacing().interact_size);
        if !ui.is_visible() || craft_ui::runtime::measure::active(ui.ctx()) {
            return ui.allocate_response(size, egui::Sense::hover());
        }
        let (id, rect) = ui.allocate_space(size);
        let mut response = field.id(id).show_at(ui, rect).edit.response;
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
    let bounds = range.start().to_f64()..=range.end().to_f64();
    let mut thumb = value.to_f64();
    let size = egui::vec2(ui.spacing().slider_width, ui.spacing().interact_size.y);
    ui.horizontal(|ui| {
        let (id, rect) = ui.allocate_space(size);
        let mut track = craft_ui::value_drag::Slider::new(Bind::bound(&mut thumb), bounds)
            .track_press(craft_ui::value_drag::TrackPress::OnPress)
            .label(label.to_owned())
            .id(id)
            .show_at(ui, rect);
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
