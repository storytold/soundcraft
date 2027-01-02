//! Stepped magnification for relative Edit timeline zoom inputs.
use crate::{SoundApp, localization::text};
use egui::Ui;
use serde_json::{Value, json};

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
enum Mode {
    #[default]
    Original,
    #[serde(alias = "Fine")]
    Coarse,
}

impl Mode {
    fn id(self) -> &'static str {
        match self {
            Self::Original => "smooth",
            Self::Coarse => "stepped",
        }
    }

    fn magnification(self) -> Option<f64> {
        match self {
            Self::Original => None,
            Self::Coarse => Some(1.2),
        }
    }
}

#[derive(Default, Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct ZoomGranularity {
    mode: Mode,
    // Older preferences used the same mode for zooming and scrolling.
    #[serde(default)]
    scroll_mode: Option<Mode>,
    #[serde(skip)]
    remainder: f64,
    #[serde(skip)]
    last_scale: Option<f64>,
    #[serde(skip)]
    pan_remainder: [f64; 2],
}

impl ZoomGranularity {
    fn scroll_mode(&self) -> Mode {
        self.scroll_mode.unwrap_or(self.mode)
    }

    pub(super) fn mode_ids(&self) -> (&'static str, &'static str) {
        (self.mode.id(), self.scroll_mode().id())
    }

    pub(super) fn adjust(&mut self, setting: &str, value: Option<&Value>) -> Result<Value, String> {
        let zoom = setting == "zoom_granularity";
        let current = if zoom { self.mode } else { self.scroll_mode() };
        let next = match value {
            None => current,
            Some(Value::Null) => Mode::Original,
            Some(value) => match value.as_str() {
                Some("smooth") => Mode::Original,
                Some("stepped") => Mode::Coarse,
                _ => return Err("value must be smooth, stepped, or null".into()),
            },
        };
        if next != current {
            if zoom {
                self.scroll_mode = Some(self.scroll_mode());
                self.mode = next;
            } else {
                self.scroll_mode = Some(next);
            }
            self.clear_motion();
        }
        Ok(json!({"value": next.id(), "custom": next != Mode::Original}))
    }

    pub(super) fn show(app: &mut SoundApp, ui: &mut Ui) {
        ui.label(text("Zoom and Scroll"));
        for (setting, label, tooltip) in
            [("zoom_granularity", "Zoom", "Zoom by 20% per step"), ("scroll_granularity", "Scrolling", "Scroll by 24 points per step")]
        {
            let zoom = &app.ui.waveform_appearance.zoom;
            let mut mode = if setting == "zoom_granularity" { zoom.mode } else { zoom.scroll_mode() };
            let previous = mode;
            ui.horizontal_wrapped(|ui| {
                ui.label(text(label));
                for (value, name) in [(Mode::Original, "Smooth"), (Mode::Coarse, "Stepped Coarse")] {
                    let response = ui.selectable_value(&mut mode, value, text(name)).on_hover_text(text(tooltip));
                    let accessible = crate::localized_format!("{state}, {setting}", state = text(name), setting = text(label));
                    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, ui.is_enabled(), mode == value, accessible.as_str()));
                }
            });
            if mode != previous {
                let _ = app.run("ui.theme.adjust", json!({"setting": setting, "value": mode.id()}));
            }
        }
    }

    pub(super) fn clear_motion(&mut self) {
        self.remainder = 0.0;
        self.last_scale = None;
        self.pan_remainder = [0.0; 2];
    }

    fn pan_delta(&mut self, vertical: bool, delta: f64) -> f64 {
        let step = match self.scroll_mode() {
            Mode::Original => return delta,
            Mode::Coarse => 24.0,
        };
        let carry = &mut self.pan_remainder[usize::from(vertical)];
        if delta * *carry < 0.0 {
            *carry = 0.0;
        }
        *carry += delta;
        let movement = (*carry / step).trunc() * step;
        *carry -= movement;
        movement
    }

    fn reset_pan(&mut self) {
        self.pan_remainder = [0.0; 2];
    }

    fn stepped_factor(&mut self, current: f64, input: f64, step: f64) -> Option<f64> {
        if self.last_scale != Some(current) {
            self.remainder = 0.0;
        }
        self.last_scale = Some(current);
        use soundcraft_engine::cmd::{MAX_SPP, MIN_SPP};
        if (current <= MIN_SPP && input > 1.0) || (current >= MAX_SPP && input < 1.0) {
            self.remainder = 0.0;
            return None;
        }
        // Multiplicative input and its inverse cancel. Retain the fractional part of a step.
        self.remainder += input.ln() / step.ln();
        let whole = self.remainder.trunc();
        self.remainder -= whole;
        (whole != 0.0).then(|| step.powf(whole))
    }
}

impl SoundApp {
    pub(crate) fn stepped_zooming(&self) -> bool {
        self.ui.waveform_appearance.zoom.mode == Mode::Coarse
    }

    pub(crate) fn finish_stepped_zoom(&mut self) {
        self.ui.waveform_appearance.zoom.remainder = 0.0;
    }

    pub(crate) fn stepped_scrolling(&self) -> bool {
        self.ui.waveform_appearance.zoom.scroll_mode() == Mode::Coarse
    }

    pub(crate) fn finish_horizontal_scroll(&mut self) {
        self.ui.waveform_appearance.zoom.pan_remainder[0] = 0.0;
        self.edit_layout.scroll_carry = 0.0;
    }

    pub(crate) fn manual_scroll_delta(&mut self, vertical: bool, delta: f64) -> f64 {
        self.ui.waveform_appearance.zoom.pan_delta(vertical, delta)
    }

    pub(crate) fn execute_with_zoom_granularity(&mut self, id: &str, params: &Value) -> soundcraft_engine::Result<Value> {
        let step = self.ui.waveform_appearance.zoom.mode.magnification();
        let factor = match id {
            "view.zoom_in" => Some(2.0),
            "view.zoom_out" => Some(0.5),
            "view.zoom_by" => params.get("factor").and_then(Value::as_f64).filter(|f| f.is_finite() && *f > 0.0),
            _ => None,
        };
        let (Some(step), Some(factor)) = (step, factor) else { return self.engine.execute(id, params) };
        let view = self.engine.session().edit.zoom;
        let state = &mut self.ui.waveform_appearance.zoom;
        let Some(factor) = state.stepped_factor(view.samples_per_px, factor, step) else {
            return Ok(json!({"samples_per_px": view.samples_per_px, "scroll": view.scroll}));
        };

        // Use the registered relative zoom command for its cursor anchoring and zoom limits.
        let mut params = params.as_object().cloned().unwrap_or_default();
        if id != "view.zoom_by" {
            params.remove("x");
        }
        params.insert("factor".into(), json!(factor));
        let result = self.engine.execute("view.zoom_by", &Value::Object(params));
        state.reset_pan();
        let applied = self.engine.session().edit.zoom.samples_per_px;
        state.last_scale = Some(applied);
        if result.is_err() || applied != view.samples_per_px * (1.0 / factor) {
            // A limit absorbed input. Discard it so reversing direction starts immediately.
            state.remainder = 0.0;
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn outward_input_at_zoom_limits_does_not_consume_the_reverse_step() {
        use soundcraft_engine::cmd::{MAX_SPP, MIN_SPP};
        for (limit, direction) in [(MIN_SPP, 1.0), (MAX_SPP, -1.0)] {
            let mut zoom = ZoomGranularity::default();
            let step: f64 = 1.2;
            assert!(zoom.stepped_factor(limit, step.powf(direction * 0.5), step).is_none());
            assert!(zoom.stepped_factor(limit, step.powf(-direction * 1.1), step).is_some());
        }
    }

    #[test]
    fn navigation_steps_keep_axes_independent() {
        let mut z = ZoomGranularity::default();
        assert_eq!(z.pan_delta(false, 1.25), 1.25);
        z.mode = Mode::Coarse;
        assert_eq!(z.pan_delta(false, 20.0), 0.0);
        assert_eq!(z.pan_delta(true, 16.0), 0.0);
        assert_eq!(z.pan_delta(false, 5.0), 24.0);
        assert_eq!(z.pan_delta(true, -24.0), -24.0);
        z.clear_motion();
        assert_eq!(z.pan_delta(true, 49.0), 48.0);
        assert_eq!(z.pan_delta(false, -23.0), 0.0);
        assert_eq!(z.pan_delta(false, -1.0), -24.0);
    }
}
