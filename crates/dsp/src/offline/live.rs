//! The conversion of [`resample`](super::resample) for audio that is played as it is rendered.
//! Unlike the rest of `offline`, this is for the audio thread.

use std::sync::OnceLock;

use super::{SINC_ZC, SincTable};

/// As in `resample`: the share of the source's Nyquist that is kept when converting up, and of the
/// output's Nyquist when converting down.
const CUTOFF_UP: f64 = 0.97;
const CUTOFF_DOWN: f64 = 0.94;

/// The largest step (source frames per output frame) at which nothing above the output's Nyquist
/// gets through: 4x speed onto a device at half the rate. The filter grows with the step and stays
/// this long past it, which bounds what a frame costs.
const MAX_STEP: f64 = 8.0;

/// The filter of [`resample`](super::resample), read one output frame at a time, at any position
/// between the source's frames and at a step that may change from frame to frame, as the transport
/// speed does. Only [`LiveKernel::shared`] allocates, the first time.
#[derive(Clone, Copy)]
pub struct LiveKernel(&'static SincTable);

impl LiveKernel {
    /// The largest [`LiveKernel::reach`] of any step.
    pub const MAX_REACH: usize = (SINC_ZC * MAX_STEP / CUTOFF_DOWN).ceil() as usize;

    /// The filter. The first call computes it: make that one off the audio thread.
    pub fn shared() -> LiveKernel {
        static TABLE: OnceLock<SincTable> = OnceLock::new();
        LiveKernel(TABLE.get_or_init(|| SincTable::new(CUTOFF_UP)))
    }

    fn cutoff(step: f64) -> f64 {
        if step > 1.0 { CUTOFF_DOWN / step.min(MAX_STEP) } else { CUTOFF_UP }
    }

    /// How many source frames up to a position, and as many after it, an output frame is made of.
    pub fn reach(step: f64) -> usize {
        (SINC_ZC / LiveKernel::cutoff(step)).ceil() as usize
    }

    /// Fills `weights`, twice [`LiveKernel::reach`] long, with what each source frame counts for at
    /// the position `frac` (0 to 1) past a source frame. That frame is the last of the first half.
    pub fn weights(self, step: f64, frac: f64, weights: &mut [f32]) {
        // A lower cutoff is the same curve, wider and flatter by this much.
        let scale = LiveKernel::cutoff(step) / CUTOFF_UP;
        let from_first = (weights.len() / 2).saturating_sub(1) as f64 + frac;
        for (k, w) in weights.iter_mut().enumerate() {
            *w = scale as f32 * self.0.at((from_first - k as f64) * scale);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_read_live_is_the_one_a_whole_file_conversion_makes() {
        let mut noise = 1u32;
        let x: Vec<f32> = (0..4000)
            .map(|_| {
                noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                noise as f32 / u32::MAX as f32 - 0.5
            })
            .collect();
        for (from, to) in [(48_000, 44_100), (44_100, 48_000), (96_000, 48_000)] {
            let whole = super::super::resample(std::slice::from_ref(&x), from, to).remove(0);
            let step = f64::from(from) / f64::from(to);
            let reach = LiveKernel::reach(step);
            let mut weights = vec![0.0; 2 * reach];
            for (n, expected) in whole.iter().enumerate().take(1500).skip(500) {
                let at = n as f64 * step;
                let i = at as usize;
                LiveKernel::shared().weights(step, at - i as f64, &mut weights);
                let live: f32 = x[i + 1 - reach..].iter().zip(&weights).map(|(x, w)| x * w).sum();
                assert!((live - expected).abs() < 1e-4, "{from} to {to}, frame {n}: {live}, not {expected}");
            }
        }
    }
}
