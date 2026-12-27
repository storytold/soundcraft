//! The picture of the spectrum: computed off the UI thread for what is in view, and stretched to fit until the next one is
//! there.

use super::Sound;
use egui::{Color32, ColorImage, Painter, Rect, TextureHandle, TextureOptions, pos2};
use soundcraft_dsp::spectral::{View, picture};
use std::sync::{Arc, mpsc};

/// A view of one state of the sound.
pub(super) type Key = (View, u64);

#[derive(Default)]
pub(super) struct Picture {
    drawing: Option<(Key, mpsc::Receiver<Vec<f32>>)>,
    shown: Option<(Key, Vec<f32>)>,
    texture: Option<TextureHandle>,
    /// The levels the texture was colored for.
    colored: Option<[f64; 2]>,
}

/// From what isn't heard to the loudest: black, violet, red, orange, white.
const COLORS: [[f32; 3]; 6] =
    [[4.0, 4.0, 10.0], [44.0, 16.0, 92.0], [136.0, 32.0, 108.0], [222.0, 78.0, 58.0], [250.0, 170.0, 40.0], [255.0, 250.0, 214.0]];

fn color(level: f32, [dark, bright]: [f64; 2]) -> Color32 {
    let part = ((level - dark as f32) / (bright - dark).max(1.0) as f32).clamp(0.0, 1.0) * (COLORS.len() - 1) as f32;
    let i = (part as usize).min(COLORS.len() - 2);
    let mix = |c: usize| (COLORS[i][c] + (COLORS[i + 1][c] - COLORS[i][c]) * (part - i as f32)) as u8;
    Color32::from_rgb(mix(0), mix(1), mix(2))
}

impl Picture {
    /// Has `key` drawn unless it is, and takes in what is ready. True while something is being drawn.
    pub(super) fn follow(&mut self, ctx: &egui::Context, key: Key, sound: &Sound, rate: u32, levels: [f64; 2]) -> bool {
        if let Some((drawn, answer)) = &self.drawing {
            match answer.try_recv() {
                Ok(found) => {
                    self.shown = Some((*drawn, found));
                    (self.drawing, self.colored) = (None, None);
                }
                Err(mpsc::TryRecvError::Disconnected) => self.drawing = None,
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        let wanted = self.shown.as_ref().is_none_or(|(k, _)| *k != key);
        if wanted && self.drawing.is_none() {
            let (tx, rx) = mpsc::channel();
            let (sound, again) = (Arc::clone(sound), ctx.clone());
            let draw = move || {
                let _ = tx.send(picture(&sound, rate, &key.0));
                again.request_repaint();
            };
            if std::thread::Builder::new().name("spectrum".into()).spawn(draw).is_ok() {
                self.drawing = Some((key, rx));
            }
        }
        if self.colored != Some(levels)
            && let Some(((view, ..), found)) = &self.shown
        {
            let image = ColorImage::new([view.columns, view.rows], found.iter().map(|level| color(*level, levels)).collect());
            match &mut self.texture {
                Some(t) => t.set(image, TextureOptions::LINEAR),
                None => self.texture = Some(ctx.load_texture("spectrum", image, TextureOptions::LINEAR)),
            }
            self.colored = Some(levels);
        }
        self.drawing.is_some()
    }

    pub(super) fn draw(&self, painter: &Painter, r: Rect, frame: &super::view::Frame) {
        painter.rect_filled(r, 0.0, color(-1000.0, [-1.0, 0.0]));
        if let (Some(t), Some(((view, ..), _))) = (&self.texture, &self.shown) {
            let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
            painter.image(t.id(), frame.place(r, view), uv, Color32::WHITE);
        }
    }

    /// The level shown at a time and frequency, in dB.
    pub(super) fn level(&self, at: f64, hz: f64) -> Option<f32> {
        let ((view, ..), found) = self.shown.as_ref()?;
        let across = (at - view.time.0) / (view.time.1 - view.time.0);
        let down = 1.0 - (hz / view.hz.0).log2() / (view.hz.1 / view.hz.0).log2();
        if !(0.0..1.0).contains(&across) || !(0.0..1.0).contains(&down) {
            return None;
        }
        found.get((down * view.rows as f64) as usize * view.columns + (across * view.columns as f64) as usize).copied()
    }

    /// The loudest level in view.
    pub(super) fn loudest(&self) -> Option<f32> {
        self.shown.as_ref().map(|(_, found)| found.iter().copied().fold(-144.0, f32::max))
    }
}
