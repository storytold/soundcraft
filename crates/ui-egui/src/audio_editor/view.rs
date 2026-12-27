//! Which part of the clip the window shows, and how high the waveform is.

use egui::Rect;
use soundcraft_model::Clip;
use soundcraft_time::Samples;

/// Points a sample takes at the closest.
const CLOSEST: f64 = 40.0;
const HEIGHTS: std::ops::RangeInclusive<f32> = 0.25..=64.0;

#[derive(Debug, Clone, Copy)]
pub(super) struct View {
    /// The session position at the left edge.
    from: f64,
    /// Samples in a point; 0 while the whole clip is shown.
    per_point: f64,
    /// The waveform's height over its own.
    high: f32,
    width: f32,
    /// What to show at the next frame, whatever its width.
    wanted: Option<(f64, f64)>,
    followed: bool,
}

impl Default for View {
    fn default() -> Self {
        View { from: 0.0, per_point: 0.0, high: 1.0, width: 1000.0, wanted: None, followed: false }
    }
}

impl View {
    pub(super) fn show_all(&mut self) {
        (self.per_point, self.wanted) = (0.0, None);
    }

    pub(super) fn show(&mut self, from: f64, to: f64) {
        self.wanted = Some((from, to));
    }

    pub(super) fn height(&self) -> f32 {
        self.high
    }

    pub(super) fn set_height(&mut self, high: f32) {
        self.high = if high.is_finite() { high.clamp(*HEIGHTS.start(), *HEIGHTS.end()) } else { 1.0 };
    }

    /// Fits the view to the width of the window and the clip as they are now.
    pub(super) fn place(&mut self, width: f32, clip: &Clip) {
        self.width = width.max(1.0);
        if let Some((from, to)) = self.wanted.take() {
            (self.from, self.per_point) = (from, (to - from) / f64::from(self.width));
        }
        let whole = clip.length.max(1) as f64 / f64::from(self.width);
        // A little more than the clip, so that its end can be got hold of.
        let most = whole * 1.02;
        if self.per_point <= 0.0 || self.per_point >= most {
            (self.per_point, self.from) = (0.0, clip.start as f64 - whole * 0.01 * f64::from(self.width));
            return;
        }
        self.per_point = self.per_point.max(1.0 / CLOSEST).min(most);
        let (room, seen) = (whole * 0.01 * f64::from(self.width), self.per_point * f64::from(self.width));
        let first = clip.start as f64 - room.min(seen * 0.05);
        self.from = self.from.clamp(first, (clip.end() as f64 + room.min(seen * 0.05) - seen).max(first));
    }

    pub(super) fn samples_per_point(&self, clip: &Clip) -> f64 {
        if self.per_point > 0.0 { self.per_point } else { clip.length.max(1) as f64 * 1.02 / f64::from(self.width) }
    }

    pub(super) fn left(&self) -> f64 {
        self.from
    }

    /// The first and last position in view.
    pub(super) fn shown(&self, clip: &Clip) -> (Samples, Samples) {
        (self.from as Samples, (self.from + self.samples_per_point(clip) * f64::from(self.width)) as Samples)
    }

    pub(super) fn x(&self, clip: &Clip, r: Rect, at: Samples) -> f32 {
        r.min.x + ((at as f64 - self.from) / self.samples_per_point(clip)) as f32
    }

    pub(super) fn at(&self, clip: &Clip, r: Rect, x: f32) -> Samples {
        (self.from + f64::from(x - r.min.x) * self.samples_per_point(clip)).round() as Samples
    }

    /// Shows `by` times as much; what is `x` points from the left stays there.
    pub(super) fn zoom(&mut self, clip: &Clip, by: f64, x: f32) {
        let now = self.samples_per_point(clip);
        let at = self.from + f64::from(x) * now;
        self.per_point = (now * by).max(1.0 / CLOSEST);
        self.from = at - f64::from(x) * self.per_point;
        self.place(self.width, clip);
    }

    pub(super) fn pan(&mut self, clip: &Clip, points: f64) {
        if self.per_point > 0.0 {
            self.from += points * self.per_point;
            self.place(self.width, clip);
        }
    }

    /// Scrolls so that `at` is in view, a third from the left, unless it is.
    pub(super) fn reveal(&mut self, at: f64) {
        let seen = self.per_point * f64::from(self.width);
        if self.per_point > 0.0 && !(self.from..self.from + seen).contains(&at) {
            self.from = at - seen / 3.0;
        }
    }

    /// Turns the page when the playhead leaves the view at the right, unless it was scrolled away from.
    pub(super) fn follow(&mut self, playhead: Option<f64>) {
        let Some(at) = playhead.filter(|_| self.per_point > 0.0) else {
            self.followed = false;
            return;
        };
        let end = self.from + self.per_point * f64::from(self.width);
        if self.followed && at >= end {
            self.from = at;
        }
        self.followed = (self.from..end).contains(&at) || self.followed && at >= end;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{pos2, vec2};
    use soundcraft_model::{ClipId, SourceId};

    #[test]
    fn the_view_keeps_to_the_clip_and_what_is_pointed_at() {
        let clip = Clip::audio(ClipId(1), "a", SourceId(1), 0, 48_000, 480_000);
        let r = Rect::from_min_size(pos2(50.0, 0.0), vec2(1000.0, 100.0));
        let mut v = View::default();
        v.place(1000.0, &clip);
        assert!(v.x(&clip, r, 48_000) > 50.0 && v.x(&clip, r, 528_000) < 1050.0);
        let at = v.at(&clip, r, 350.0);
        v.zoom(&clip, 0.1, 300.0);
        assert!((v.at(&clip, r, 350.0) - at).abs() <= 1);
        for _ in 0..40 {
            v.zoom(&clip, 0.5, 300.0);
        }
        assert!((v.samples_per_point(&clip) - 1.0 / CLOSEST).abs() < 1e-9 && (v.at(&clip, r, 350.0) - at).abs() <= 2);
        v.pan(&clip, 1e12);
        assert!((v.shown(&clip).1 - 528_000).abs() < 5, "{:?}", v.shown(&clip));
        v.zoom(&clip, 1e9, 0.0);
        assert!(v.shown(&clip).0 < 48_000 && v.shown(&clip).1 > 528_000);
        v.show(100_000.0, 110_000.0);
        v.place(1000.0, &clip);
        assert_eq!(v.shown(&clip), (100_000, 110_000));
        v.follow(Some(105_000.0));
        v.follow(Some(111_000.0));
        assert_eq!(v.shown(&clip).0, 111_000);
    }
}
