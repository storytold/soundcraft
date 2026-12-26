//! What still sounds when the transport stops: the tails of reverbs and delays and the releases of
//! instruments are rendered on, at the place the transport stopped, until they are not heard any more.

/// The loudest sample of a block that counts as silence (about -90 dBFS).
const SILENT: f32 = 3e-5;
/// How long it has to be silent before the tail is over: longer than the built-in delay's longest
/// time (2 s), so its repeats are not taken for the end.
const QUIET_SECS: f64 = 2.5;
/// A tail is quieter in each stretch of this length than in the one before, by [`FALLS_TO`] at
/// least. What is not (a delay that feeds itself back in full, a plugin that hums) never ends.
const STRETCH_SECS: f64 = 2.5;
const FALLS_TO: f32 = 0.98;
/// The longest a tail goes on.
const CAP_SECS: f64 = 30.0;
/// How long the sound takes to fade out where a tail does not end by itself.
const FADE_SECS: f64 = 0.5;

/// A tail ringing out.
pub(crate) struct RingOut {
    /// Where the transport stopped. Automation is read here however the playhead is moved meanwhile.
    pub(crate) at: i64,
    /// Playback came to its end by itself: the app's Stop for it is still to come.
    pub(crate) stop_to_come: bool,
    /// Nothing is heard any more.
    pub(crate) over: bool,
    /// Frames rendered since the transport stopped.
    frames: usize,
    /// Frames of silence so far.
    quiet: usize,
    /// Frames of this stretch so far, its loudest sample, and that of the stretch before.
    stretch: usize,
    loudest: f32,
    before: f32,
    /// Frames of the fade so far.
    faded: Option<usize>,
}

impl RingOut {
    pub(crate) fn new(at: i64, stop_to_come: bool) -> Self {
        Self { at, stop_to_come, over: false, frames: 0, quiet: 0, stretch: 0, loudest: 0.0, before: f32::INFINITY, faded: None }
    }

    /// Whether nothing was rendered since the transport stopped.
    pub(crate) fn is_new(&self) -> bool {
        self.frames == 0
    }

    /// Take in a block of `frames` whose loudest sample is `peak`; the gains to take it from and to
    /// when it is to fade. With `live` something else is heard too (a monitored input, a keyboard):
    /// that is not to fade, and hides how loud the tail is.
    pub(crate) fn rendered(&mut self, peak: f32, frames: usize, rate: f64, live: bool) -> Option<(f32, f32)> {
        let secs = |s: f64| (s * rate) as usize;
        self.frames += frames;
        if live {
            (self.quiet, self.stretch, self.loudest, self.before, self.faded) = (0, 0, 0.0, f32::INFINITY, None);
            self.over |= self.frames >= secs(CAP_SECS);
            return None;
        }
        if self.over {
            return Some((0.0, 0.0));
        }
        if let Some(faded) = &mut self.faded {
            let gain = |done: usize| 1.0 - (done as f64 / secs(FADE_SECS).max(1) as f64).min(1.0) as f32;
            let from = gain(*faded);
            *faded += frames;
            let to = gain(*faded);
            self.over = to <= 0.0;
            return Some((from, to));
        }
        self.quiet = if peak < SILENT { self.quiet + frames } else { 0 };
        self.over = self.quiet >= secs(QUIET_SECS);
        self.stretch += frames;
        self.loudest = self.loudest.max(peak);
        let mut endless = self.frames >= secs(CAP_SECS);
        if self.stretch >= secs(STRETCH_SECS) {
            endless |= self.loudest >= SILENT && self.loudest > self.before * FALLS_TO;
            (self.stretch, self.loudest, self.before) = (0, 0.0, self.loudest);
        }
        self.faded = endless.then_some(0);
        None
    }
}
