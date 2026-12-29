//! The rendered mix on its way to the device, and reading it at the device's rate.
use super::BLOCK;
use soundcraft_dsp::offline::LiveKernel;

const REACH: usize = LiveKernel::MAX_REACH;

/// The rendered frames that wait to be played, between the last [`REACH`] frames played and as
/// many frames of silence, which is what a filter reads on either side of them. The audio callback
/// owns it and reads one frame at a time ([`Line::aim`], then [`Line::sample`] for each channel).
/// Nothing allocates after it is made.
pub(crate) struct Line {
    channels: Vec<Vec<f32>>,
    kernel: LiveKernel,
    weights: Vec<f32>,
    /// The frames the current one is read from: `taps` of them from `first` on, or `first` alone
    /// as it was rendered when `taps` is 0.
    first: usize,
    taps: usize,
}

impl Line {
    pub(crate) fn new(channels: usize) -> Line {
        // A block is rendered once fewer than `REACH` frames wait.
        let frames = REACH + (REACH + BLOCK) + REACH;
        Line { channels: vec![vec![0.0; frames]; channels], kernel: LiveKernel::shared(), weights: vec![0.0; 2 * REACH], first: REACH, taps: 0 }
    }

    pub(crate) fn width(&self) -> usize {
        self.channels.len()
    }

    /// Adds the first `n` frames of `block` after the `waiting` ones, and lets go of the first
    /// `played` of those. With none waiting the block starts something new (Play, a move of the
    /// playhead): what was played before is not in front of it.
    pub(crate) fn push<'a>(&mut self, block: impl IntoIterator<Item = &'a Vec<f32>>, n: usize, waiting: usize, played: usize) {
        let end = REACH + waiting;
        let at = end.saturating_sub(played);
        for (line, block) in self.channels.iter_mut().zip(block) {
            if waiting == 0 {
                line.fill(0.0);
            } else if end <= line.len() && played <= end {
                line.copy_within(played..end, 0);
            }
            if let (Some(to), Some(from)) = (line.get_mut(at..at + n), block.get(..n)) {
                to.copy_from_slice(from);
            }
            if let Some(after) = line.get_mut(at + n..) {
                after.fill(0.0);
            }
        }
    }

    /// Makes the frame at `read` (in waiting frames) the current one, with frames `step` apart. The
    /// filter reads `ahead` ([`LiveKernel::reach`]) frames past it; with 0 the frame is taken as it
    /// was rendered.
    pub(crate) fn aim(&mut self, read: f64, step: f64, ahead: usize) {
        let whole = read as usize;
        self.taps = 2 * ahead;
        // The last frame of the first half is the one `read` is at, or just past.
        self.first = REACH + whole + usize::from(ahead > 0) - ahead;
        if let Some(weights) = self.weights.get_mut(..self.taps) {
            self.kernel.weights(step, read - whole as f64, weights);
        }
    }

    /// Channel `c` of the current frame.
    pub(crate) fn sample(&self, c: usize) -> f32 {
        let Some(line) = self.channels.get(c) else { return 0.0 };
        if self.taps == 0 {
            return line.get(self.first).copied().unwrap_or(0.0);
        }
        match (line.get(self.first..self.first + self.taps), self.weights.get(..self.taps)) {
            (Some(frames), Some(weights)) => dot(frames, weights),
            _ => 0.0,
        }
    }
}

/// The sum of `a[i] * b[i]`, eight at a time so that the compiler can use vector instructions.
fn dot(a: &[f32], b: &[f32]) -> f32 {
    let ((a, a_rest), (b, b_rest)) = (a.as_chunks::<8>(), b.as_chunks::<8>());
    let rest: f32 = a_rest.iter().zip(b_rest).map(|(x, y)| x * y).sum();
    let mut sums = [0.0f32; 8];
    for (a, b) in a.iter().zip(b) {
        for (sum, (x, y)) in sums.iter_mut().zip(a.iter().zip(b)) {
            *sum += x * y;
        }
    }
    sums.iter().sum::<f32>() + rest
}
