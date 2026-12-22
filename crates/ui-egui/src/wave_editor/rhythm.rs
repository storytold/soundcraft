use super::{Editor, Ui, text};
use soundcraft_dsp::spectral_edit::beats::Grid;
#[derive(Default)]
pub(super) struct Rhythm {
    pub grid: Option<Grid>,
    bar: usize,
    pub(super) bar_message: Option<String>,
    beat: usize,
}
impl Editor {
    pub(super) fn rhythm_panel(&mut self, ui: &mut Ui, rate: u32) {
        if ui.button(text("Detect rhythm")).clicked() {
            let channels: Vec<_> = self.audio.iter().map(|x| &x[self.selection.clone()]).collect();
            self.attempts = self.attempts.wrapping_add(1);
            self.rhythm.grid = soundcraft_dsp::spectral_edit::beats::detect(&channels, rate);
            self.rhythm.bar = 1;
            self.rhythm.beat = 1;
            if let Some(g) = &mut self.rhythm.grid {
                for b in &mut g.beats {
                    *b += self.selection.start;
                }

                self.message = crate::localized_format!("{} beats · {} BPM", g.beats.len() - usize::from(g.inferred_end), g.bpm.round() as usize);
            } else {
                self.message = text("No stable pulse. Select several bars.").to_string();
            }
        }
        let Some(g) = &self.rhythm.grid else { return };
        if g.tempo.is_empty() {
            ui.label(crate::localized_format!("{} BPM, pulse score {}%", format!("{:.2}", g.bpm), (g.confidence * 100.).round() as usize));
        } else {
            let lo = g.tempo.iter().copied().fold(f64::INFINITY, f64::min);
            let hi = g.tempo.iter().copied().fold(0., f64::max);
            ui.label(crate::localized_format!("Smoothed tempo {} to {} BPM", lo.round() as usize, hi.round() as usize));
        }
        let count = g.beats.len().saturating_sub(1);
        if count > 0 {
            let r = ui.label(text("Beat number"));
            ui.add(egui::DragValue::new(&mut self.rhythm.beat).range(1..=count)).labelled_by(r.id);
            let i = self.rhythm.beat.clamp(1, count) - 1;
            ui.label(crate::localized_format!(
                "Beat interval {} BPM at sample {}",
                format!("{:.1}", 60. * rate as f64 / (g.beats[i + 1] - g.beats[i]).max(1) as f64),
                g.beats[i]
            ));
            if ui.button(text("Select beat")).clicked() {
                self.selection = g.beats[i]..g.beats[i + 1];
                self.tools.points.clear();
                self.tools.more.clear();
                self.tools.mode = super::Mode::Rectangle;
                self.band = None;
                self.message.clear();
                if self.view != (0..self.audio[0].len()) {
                    self.view = 0..self.audio[0].len();
                    self.column = 0;
                    self.peaks.clear();
                    self.spectrum = None;
                }
            }
        }
        if let Some((first, m)) = g.meter {
            ui.label(crate::localized_format!("Estimated meter {}/4", m));
            let count = g.beats.len().saturating_sub(first + 1) / m;
            if count > 0 {
                let label = ui.label(text("Bar number"));
                ui.add(egui::DragValue::new(&mut self.rhythm.bar).range(1..=count)).labelled_by(label.id);
                if ui.button(text("Select bar")).clicked() {
                    let i = first + (self.rhythm.bar.clamp(1, count) - 1) * m;
                    self.selection = g.beats[i]..g.beats[i + m];
                    self.tools.points.clear();
                    self.tools.more.clear();
                    self.tools.mode = super::Mode::Rectangle;
                    self.band = None;
                    self.message = crate::localized_format!("Bar {}, samples {} to {}", self.rhythm.bar, self.selection.start, self.selection.end);
                    self.rhythm.bar_message = Some(self.message.clone());
                    if self.view != (0..self.audio[0].len()) {
                        self.view = 0..self.audio[0].len();
                        self.column = 0;
                        self.peaks.clear();
                        self.spectrum = None;
                    }
                }
            }
        } else {
            ui.label(text("Meter uncertain"));
        }
        if ui.button(text("Clear beat grid")).clicked() {
            self.rhythm.grid = None;
            self.message = text("Beat grid cleared").to_owned();
            self.attempts = self.attempts.wrapping_add(1);
            if self.rhythm.bar_message.take().as_ref() == Some(&self.message) {
                self.message.clear();
            }
        }
    }
}
