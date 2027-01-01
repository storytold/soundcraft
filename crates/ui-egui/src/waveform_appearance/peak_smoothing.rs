#[cfg(test)]
use craft_audio::peaks::Peaks;

pub(crate) type Span = Option<(f32, f32)>;

fn smoothstep(low: f64, high: f64, value: f64) -> f32 {
    let t = ((value - low) / (high - low)).clamp(0.0, 1.0) as f32;
    t * t * (3.0 - 2.0 * t)
}

/// A three-column filter with no second buffer. Stop at missing data and reduce its weight
/// on either side of the middle zoom range.
pub(crate) fn smooth_columns(spans: &mut [Span], samples_per_pixel: f64) {
    let strength = 0.2 * middle_zoom(samples_per_pixel);
    if strength == 0.0 {
        return;
    }
    let mut left = None;
    for i in 0..spans.len() {
        let center = spans[i];
        if let (Some(left), Some(center), Some(right)) = (left, center, spans.get(i + 1).copied().flatten()) {
            spans[i] = Some(mix(center, mix(left, right, 0.5), 2.0 * strength));
        }
        left = center;
    }
}

/// The highest sample density at which a custom peak window can be wider than the original.
pub(crate) const WIDE_WINDOW_END: u32 = 512;

fn middle_zoom(step: f64) -> f32 {
    smoothstep(1.0, 3.0, step) * (1.0 - smoothstep(128.0, f64::from(WIDE_WINDOW_END), step))
}

/// Widen the source interval, keeping the peak values and the one-column output resolution.
/// This suppresses false amplitude beats from cycles that barely fit in a few screen pixels.
pub(crate) fn peak_window(step: f64, ordinary: f64, pixels: f32) -> f64 {
    ordinary + (f64::from(pixels.clamp(1.0, super::MAX_PEAK_WINDOW_PIXELS as f32)) * step - ordinary).max(0.0) * f64::from(middle_zoom(step))
}

fn mix((lo, hi): (f32, f32), (other_lo, other_hi): (f32, f32), fraction: f32) -> (f32, f32) {
    (egui::lerp(lo..=other_lo, fraction), egui::lerp(hi..=other_hi, fraction))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wider_peak_window_holds_unresolved_cycles_and_reveals_resolved_cycles() {
        let samples: Vec<_> = (0..4096).map(|i| (i as f32 * std::f32::consts::TAU / 64.0).sin()).collect();
        let peaks = Peaks::build(&samples);
        let bounds = |step, width| {
            let window = peak_window(step, step * 2.0, width);
            peaks.spans(&samples, 350.25 - window * 0.5, step, window - step, 120)
        };
        let variation = |spans: Vec<Span>| {
            let (lo, hi) =
                spans.into_iter().flatten().map(|(_, hi)| hi).fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), top| (lo.min(top), hi.max(top)));
            hi - lo
        };
        assert!(variation(bounds(16.4, 4.0)) < variation(bounds(16.4, 2.0)) * 0.1);
        assert!(variation(bounds(6.0, 4.0)) > 0.5);
    }

    #[test]
    fn the_three_column_filter_softens_a_single_peak_and_keeps_gaps() {
        let before = [Some((-1.0, 1.0)), Some((-4.0, 4.0)), Some((-1.0, 1.0)), None, Some((-3.0, 3.0))];
        let mut spans = before;
        smooth_columns(&mut spans, 8.0);
        let (lo, hi) = spans[1].unwrap();
        assert!(lo > -4.0 && lo < -1.0 && hi < 4.0 && hi > 1.0);
        assert_eq!(spans[2..], before[2..]);

        let mut overview = before;
        smooth_columns(&mut overview, 4096.0);
        assert_eq!(overview, before);
    }
}
