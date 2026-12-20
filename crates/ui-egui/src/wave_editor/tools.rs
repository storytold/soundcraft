use super::{Editor, Ui, json, text};
use egui::{Color32, Rect, Stroke, pos2};
use soundcraft_dsp::spectral_edit::Shape;

#[derive(Clone, Copy, PartialEq, Default)]
pub(super) enum Mode {
    #[default]
    Rectangle,
    Lasso,
    Brush,
}

pub(super) struct Tools {
    pub mode: Mode,
    pub channel: &'static str,
    pub repair_preview: bool,
    pub more: Vec<Vec<(usize, f32)>>,
    pub points: Vec<(usize, f32)>,
    ms: f32,
    hz: f32,
    pub strength: f32,
    cursor: (usize, f32),
}

impl Default for Tools {
    fn default() -> Self {
        Self {
            channel: "both",
            repair_preview: false,
            more: Vec::new(),
            mode: Mode::Rectangle,
            points: Vec::new(),
            ms: 40.0,
            hz: 200.0,
            strength: 100.0,
            cursor: (0, 1000.0),
        }
    }
}

impl Tools {
    pub fn push(&mut self, point: (usize, f32)) {
        if self.points.last() == Some(&point) {
            return;
        }
        if self.points.len() == 1024 {
            // Decimate long strokes instead of dropping the end.
            self.points = self.points.iter().step_by(2).copied().collect();
        }
        self.points.push(point);
    }
    pub fn params(&self, p: &mut serde_json::Value) {
        p["channel"] = json!(self.channel);
        if !self.more.is_empty() {
            if self.points.is_empty() && self.mode == Mode::Lasso {
                p["points"] = json!(self.more[0]);
                p["additional"] = json!(self.more[1..]);
            } else {
                p["additional"] = json!(self.more);
            }
        }
        p["strength"] = json!(self.strength / 100.0);
        if !self.points.is_empty() {
            p["points"] = json!(self.points);
            if self.mode == Mode::Brush {
                p["brush_hz"] = json!(self.hz);
                p["brush_ms"] = json!(self.ms);
            }
        }
    }
    fn radius(&self, rate: f32) -> usize {
        if self.mode == Mode::Brush { (self.ms * rate / 1000.0).round() as usize } else { 0 }
    }
    pub fn paint(
        &self,
        paint: &egui::Painter,
        spec: Rect,
        rate: f32,
        sample: impl Fn(f32) -> usize,
        time: impl Fn(usize) -> f32,
        y: impl Fn(f32) -> f32,
    ) {
        let shape = if self.mode == Mode::Brush {
            Shape::Brush { points: self.points.clone(), samples: self.radius(rate), hz: self.hz }
        } else {
            Shape::Union(self.more.iter().chain(std::iter::once(&self.points)).filter(|v| !v.is_empty()).cloned().map(Shape::Lasso).collect())
        };
        let paint = paint.with_clip_rect(paint.clip_rect().intersect(spec));
        let color = Color32::from_rgb(255, 230, 149);
        for col in 0..spec.width().ceil() as usize {
            let x = spec.left() + col as f32;
            let left = sample(x);
            let right = sample(x + 1.);
            let bands = if self.mode == Mode::Brush { shape.column_spans(left, right.saturating_sub(1).max(left)) } else { shape.spans(left) };
            for (lo, hi) in bands {
                let (top, bottom) = (y(hi), y(lo));
                paint.vline(x, top..=bottom, Stroke::new(1.0, color.linear_multiply(0.26)));
                if self.mode == Mode::Brush {
                    for yy in [top, bottom] {
                        paint.circle_filled(pos2(x, yy), 0.9, color);
                    }
                }
            }
        }
        for kept in &self.more {
            let outline = kept.iter().map(|(i, f)| pos2(time(*i), y(*f))).collect();
            paint.add(egui::Shape::closed_line(outline, Stroke::new(1.0, color)));
        }
        let path: Vec<_> = self.points.iter().map(|(i, f)| pos2(time(*i), y(*f))).collect();
        if let Some(first) = path.first() {
            paint.circle_filled(*first, 3.0, color);
        }
        if path.len() > 1 {
            let stroke = Stroke::new(1.5, color);
            paint.add(if self.mode == Mode::Lasso { egui::Shape::closed_line(path, stroke) } else { egui::Shape::line(path, stroke) });
        }
    }
}

impl Editor {
    pub(super) fn toolbar(&mut self, ui: &mut Ui, rate: f32) {
        ui.horizontal_wrapped(|ui| {
            for (mode, label) in [(Mode::Rectangle, "Rectangle"), (Mode::Lasso, "Freehand selection"), (Mode::Brush, "Repair brush")] {
                if ui.selectable_label(self.tools.mode == mode, text(label)).clicked() && self.tools.mode != mode {
                    self.tools.mode = mode;
                    self.clear_path();
                }
            }
            if self.tools.mode == Mode::Brush {
                let r = ui.label(text("Time radius"));
                ui.add(egui::DragValue::new(&mut self.tools.ms).range(1.0..=500.0).suffix(" ms")).labelled_by(r.id);
                let r = ui.label(text("Frequency radius"));
                ui.add(egui::DragValue::new(&mut self.tools.hz).range(1.0..=rate * 0.5).suffix(" Hz")).labelled_by(r.id);
            }
        });
    }

    fn clear_path(&mut self) {
        self.tools.more.clear();
        self.tools.points.clear();
        self.band = None;
        self.selection = 0..self.audio[0].len();
        self.message.clear();
    }

    pub(super) fn path_fields(&mut self, ui: &mut Ui, rate: f32) {
        let n = self.audio[0].len();
        ui.horizontal_wrapped(|ui| {
            let label = ui.label(text("Sample"));
            ui.add(egui::DragValue::new(&mut self.tools.cursor.0).range(0..=n)).labelled_by(label.id);
            let label = ui.label(text("Frequency"));
            ui.add(egui::DragValue::new(&mut self.tools.cursor.1).range(0.0..=rate * 0.5).suffix(" Hz")).labelled_by(label.id);
            if ui.button(text("Add point")).clicked() {
                self.tools.push(self.tools.cursor);
            }
            if ui.button(text("Remove last point")).clicked() {
                self.tools.points.pop();
            }
            if self.tools.mode == Mode::Lasso
                && ui.add_enabled(self.tools.points.len() >= 3 && self.tools.more.len() < 8, egui::Button::new(text("Keep area"))).clicked()
            {
                self.tools.more.push(std::mem::take(&mut self.tools.points));
            }
            if ui.button(text("Clear selection")).clicked() {
                self.clear_path();
            }
            ui.label(crate::localized_format!("Points: {}", self.tools.points.len()));
        });
    }

    pub(super) fn path_bounds(&mut self, rate: f32) {
        let n = self.audio[0].len();
        let r = self.tools.radius(rate);
        let mut start = n;
        let mut end = 0;
        for &(i, _) in self.tools.more.iter().flatten().chain(&self.tools.points) {
            start = start.min(i.saturating_sub(r));
            end = end.max(i.saturating_add(r).saturating_add(usize::from(self.tools.mode == Mode::Brush)).min(n));
        }
        if start < end {
            self.selection = start..end;
        } else {
            self.selection = 0..n;
        }
    }
}
