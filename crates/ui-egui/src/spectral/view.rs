//! Which part of the sound the picture shows, and where a time and a frequency are in it.

use egui::{Pos2, Rect, pos2};
use soundcraft_dsp::spectral::{Span, Spot, View};

/// The shortest time shown, in seconds, and the least of an octave.
const SHORTEST: f64 = 0.01;
const LOWEST_SPAN: f64 = 0.5;

/// How finely time and frequencies are told apart; one costs the other.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Detail {
    Time,
    #[default]
    Balanced,
    Frequencies,
}

impl Detail {
    /// The samples in a window: fewer, the closer the picture is looked at.
    pub(super) fn size(self, frame: &Frame, rate: u32) -> usize {
        let long = frame.time.1 - frame.time.0;
        let balanced = match long {
            x if x < 0.3 => 0.012,
            x if x < 1.5 => 0.024,
            _ => 0.045,
        };
        let seconds = match self {
            Detail::Time => balanced / 4.0,
            Detail::Balanced => balanced,
            Detail::Frequencies => balanced * 4.0,
        };
        ((seconds * f64::from(rate)) as usize).max(256).next_power_of_two()
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Frame {
    /// Seconds from the left to the right edge, and Hz from the bottom to the top.
    pub time: Span,
    pub hz: Span,
    /// All there is of both.
    pub whole: (Span, Span),
}

impl Frame {
    pub(super) fn whole(seconds: f64, hz: Span) -> Frame {
        let time = (0.0, seconds.max(SHORTEST));
        Frame { time, hz, whole: (time, hz) }
    }

    pub(super) fn view(&self, columns: usize, rows: usize, size: usize) -> View {
        View { time: self.time, hz: self.hz, columns, rows, size }
    }

    pub(super) fn x(&self, r: Rect, at: f64) -> f32 {
        r.min.x + ((at - self.time.0) / (self.time.1 - self.time.0)) as f32 * r.width()
    }

    pub(super) fn y(&self, r: Rect, hz: f64) -> f32 {
        r.max.y - ((hz.max(1.0) / self.hz.0).log2() / self.octaves()) as f32 * r.height()
    }

    fn octaves(&self) -> f64 {
        (self.hz.1 / self.hz.0).log2()
    }

    pub(super) fn at(&self, r: Rect, x: f32) -> f64 {
        self.time.0 + (self.time.1 - self.time.0) * f64::from((x - r.min.x) / r.width().max(1.0))
    }

    /// What is under a point; at an edge or past it, the edge.
    pub(super) fn spot(&self, r: Rect, p: Pos2) -> Spot {
        let p = r.clamp(p);
        let up = f64::from((r.max.y - p.y) / r.height().max(1.0));
        Spot { at: self.at(r, p.x), hz: self.hz.0 * (up * self.octaves()).exp2() }
    }

    /// Seconds and octaves to a point.
    pub(super) fn per_point(&self, r: Rect) -> (f64, f64) {
        ((self.time.1 - self.time.0) / f64::from(r.width().max(1.0)), self.octaves() / f64::from(r.height().max(1.0)))
    }

    /// Where the picture of `other` goes in the picture of this one in `r`.
    pub(super) fn place(&self, r: Rect, other: &View) -> Rect {
        Rect::from_min_max(pos2(self.x(r, other.time.0), self.y(r, other.hz.1)), pos2(self.x(r, other.time.1), self.y(r, other.hz.0)))
    }

    /// Shows `by` times as much time; what is at `at` stays where it is.
    pub(super) fn zoom_time(&mut self, by: f64, at: f64) {
        let all = self.whole.0.1;
        let long = ((self.time.1 - self.time.0) * by).clamp(SHORTEST.min(all), all);
        let part = (at - self.time.0) / (self.time.1 - self.time.0);
        self.show_time(at - long * part, long);
    }

    pub(super) fn show_time(&mut self, from: f64, long: f64) {
        let all = self.whole.0.1;
        let from = from.clamp(0.0, (all - long).max(0.0));
        self.time = (from, (from + long).min(all));
    }

    pub(super) fn pan(&mut self, seconds: f64, octaves: f64) {
        self.show_time(self.time.0 + seconds, self.time.1 - self.time.0);
        self.show_octaves(self.hz.0.log2() + octaves, self.octaves());
    }

    pub(super) fn zoom_hz(&mut self, by: f64, at: f64) {
        let whole = (self.whole.1.1 / self.whole.1.0).log2();
        let high = (self.octaves() * by).clamp(LOWEST_SPAN, whole);
        let part = (at / self.hz.0).log2() / self.octaves();
        self.show_octaves(at.log2() - high * part, high);
    }

    fn show_octaves(&mut self, from: f64, high: f64) {
        let (low, top) = (self.whole.1.0.log2(), self.whole.1.1.log2());
        let from = from.clamp(low, (top - high).max(low));
        self.hz = (from.exp2(), (from + high).min(top).exp2());
    }

    pub(super) fn show_all(&mut self) {
        (self.time, self.hz) = self.whole;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_place_stays_under_the_pointer_and_the_view_in_the_sound() {
        let r = Rect::from_min_size(pos2(100.0, 50.0), egui::vec2(800.0, 400.0));
        let mut f = Frame::whole(10.0, (20.0, 20_480.0));
        let p = pos2(300.0, 200.0);
        let before = f.spot(r, p);
        f.zoom_time(0.1, before.at);
        f.zoom_hz(0.5, before.hz);
        let after = f.spot(r, p);
        assert!((after.at - before.at).abs() < 1e-6 && (after.hz / before.hz - 1.0).abs() < 1e-6, "{before:?} {after:?}");
        assert!((f.time.1 - f.time.0 - 1.0).abs() < 1e-9);
        assert!((f.x(r, after.at) - 300.0).abs() < 1e-2 && (f.y(r, after.hz) - 200.0).abs() < 1e-2);
        f.pan(1000.0, 1000.0);
        assert!((f.time.1 - 10.0).abs() < 1e-9 && (f.hz.1 - 20_480.0).abs() < 1e-6);
        f.zoom_time(1e9, 0.0);
        f.zoom_hz(1e9, 100.0);
        assert!((f.time.1 - 10.0).abs() < 1e-9 && (f.hz.0 - 20.0).abs() < 1e-6, "{f:?}");
    }
}
