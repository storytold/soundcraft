use super::{Arc, FRAMES, Feed, Ordering};
use soundcraft_dsp::offline::LiveKernel;

/// Frames over which the sound fades in where it starts, and out where it runs dry.
pub(super) const FADE: usize = 128;
/// How much faster or slower the reader goes while it corrects its reserve: under a hundredth of a
/// semitone, and more than the clocks of two interfaces differ by.
const NUDGE: f64 = 0.0005;
/// Reads between two looks at the reserve, in frames.
const WINDOW: usize = 1 << 15;

/// The other end of a [`Feed`], in the further device's callback.
pub(crate) struct Reader {
    feed: Arc<Feed>,
    kernel: LiveKernel,
    weights: Vec<f32>,
    reach: usize,
    started: bool,
    running: bool,
    /// The frame to play next, and how far past it the position is.
    pub(super) at: u64,
    frac: f64,
    /// Added to every step of one frame: 0, or [`NUDGE`] either way.
    nudge: f64,
    /// The reserve is right again: go back to whole frames at the next one.
    settling: bool,
    /// What the reserve may not fall below.
    margin: usize,
    /// The smallest reserve after a read in this window, and the frames read in it.
    low: i64,
    seen: usize,
    gain: f32,
    /// The last frame played, which fades out when there is nothing to follow it.
    last: Vec<f32>,
}

impl Reader {
    pub(crate) fn new(feed: Arc<Feed>) -> Reader {
        let reach = LiveKernel::reach(1.0);
        let last = vec![0.0; feed.channels];
        Reader {
            feed,
            kernel: LiveKernel::shared(),
            weights: vec![0.0; 2 * reach],
            reach,
            started: false,
            running: false,
            at: 0,
            frac: 0.0,
            nudge: 0.0,
            settling: false,
            margin: 0,
            low: i64::MAX,
            seen: 0,
            gain: 0.0,
            last,
        }
        .emptied()
    }

    fn emptied(mut self) -> Reader {
        self.empty();
        self
    }

    /// Lets go of everything written so far and waits for a new reserve.
    fn empty(&mut self) {
        let written = self.feed.written.load(Ordering::Acquire);
        self.running = false;
        self.at = written + self.reach as u64;
        self.feed.kept.store(written, Ordering::Release);
        (self.frac, self.nudge, self.settling) = (0.0, 0.0, false);
        (self.low, self.seen) = (i64::MAX, 0);
    }

    /// Frames that can be played before the filter reaches past what is written.
    fn ready(&self) -> i64 {
        self.feed.written.load(Ordering::Acquire) as i64 - self.at as i64 - self.reach as i64
    }

    /// Fills `out`, interleaved frames of `width` channels, with what comes next. Channels past the
    /// feed's are silent. On the further device's audio thread.
    pub(crate) fn fill(&mut self, out: &mut [f32], width: usize) {
        let width = width.max(1);
        let frames = out.len() / width;
        let block = self.feed.block.load(Ordering::Relaxed) as usize;
        if !self.started {
            // The first call may ask for much more than the ones to come. What was written while
            // the device started is old.
            self.started = true;
            self.empty();
            out.fill(0.0);
            return;
        }
        self.margin = self.margin.max(block.max(frames) / 2);
        if !self.running {
            // The reserve is measured after a read. It moves by up to one write with the moment the
            // two callbacks fall on, so it starts that much above the least it may be.
            let surplus = self.ready() - (frames + self.margin + block) as i64;
            if surplus >= 0 && block > 0 {
                self.at += surplus as u64;
                self.running = true;
                self.gain = 0.0;
            }
        } else if self.ready() < (frames + frames / 1000 + 1) as i64 {
            // Out of audio. Wait for more than last time.
            self.feed.gaps.fetch_add(1, Ordering::Relaxed);
            self.margin = (self.margin + block.max(frames) / 2).min(FRAMES / 8);
            self.empty();
        } else if self.ready() > (frames + self.margin + 2 * block + 2048) as i64 {
            // This device paused. What it missed is old by now.
            self.empty();
        }
        for frame in out.chunks_exact_mut(width) {
            self.next(frame);
        }
        if self.running {
            self.feed.kept.store(self.at.saturating_sub(self.reach as u64), Ordering::Release);
            self.watch(frames, block);
        }
    }

    fn next(&mut self, frame: &mut [f32]) {
        if !self.running {
            self.gain = (self.gain - 1.0 / FADE as f32).max(0.0);
            for (c, out) in frame.iter_mut().enumerate() {
                *out = self.last.get(c).copied().unwrap_or(0.0) * self.gain;
            }
            return;
        }
        if self.frac != 0.0 {
            self.kernel.weights(1.0, self.frac, &mut self.weights);
        }
        for (c, last) in self.last.iter_mut().enumerate() {
            *last = if self.frac == 0.0 {
                sample(&self.feed, self.at, c)
            } else {
                let first = (self.at + 1).saturating_sub(self.reach as u64);
                (first..).zip(&self.weights).map(|(at, w)| sample(&self.feed, at, c) * w).sum()
            };
        }
        self.gain = (self.gain + 1.0 / FADE as f32).min(1.0);
        for (c, out) in frame.iter_mut().enumerate() {
            *out = self.last.get(c).copied().unwrap_or(0.0) * self.gain;
        }
        self.step();
    }

    /// Moves on by one frame, a little more or a little less while the reserve is corrected.
    fn step(&mut self) {
        self.at += 1;
        self.frac += self.nudge;
        let crossed = if self.frac >= 1.0 {
            self.at += 1;
            self.frac -= 1.0;
            true
        } else if self.frac < 0.0 {
            // A whole frame behind: that one again, unless the correction ends on it.
            if !self.settling {
                self.at -= 1;
                self.frac += 1.0;
            }
            true
        } else {
            false
        };
        if crossed && self.settling {
            (self.frac, self.nudge, self.settling) = (0.0, 0.0, false);
        }
    }

    /// Once per window, decide whether the reserve needs correcting.
    fn watch(&mut self, frames: usize, block: usize) {
        self.low = self.low.min(self.ready());
        self.seen += frames;
        if self.seen < WINDOW {
            return;
        }
        // When one callback overtakes the other, the reserve moves by the shorter of the two at once.
        let (low, least, slip) = (self.low, self.margin as i64, block.min(frames) as i64);
        let most = least + block as i64;
        (self.low, self.seen) = (i64::MAX, 0);
        if self.nudge == 0.0 {
            if low < least + slip / 2 {
                self.nudge = -NUDGE;
            } else if low > most + slip / 2 {
                self.nudge = NUDGE;
            }
        } else if (self.nudge < 0.0 && low >= least + slip) || (self.nudge > 0.0 && low <= most) {
            self.settling = true;
        }
    }
}

pub(super) fn sample(feed: &Feed, at: u64, c: usize) -> f32 {
    feed.frame(at).and_then(|f| f.get(c)).map_or(0.0, |s| f32::from_bits(s.load(Ordering::Relaxed)))
}
