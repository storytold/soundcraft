use super::instances::PluginFailures;
use soundcraft_time::Samples;

/// Peak meter values for one strip (linear, per channel). [`MixEngine`] measures one block; a
/// realtime host folds blocks together with [`StripMeter::accumulate`] so a reader polling less
/// often than blocks arrive sees the highest peak since it last looked, not just the latest block.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StripMeter {
    /// First two channels (mono strips repeat channel 0), for stereo meters.
    pub peak: [f32; 2],
    /// Every channel of the strip (or of the main mix).
    pub peaks: Vec<f32>,
    /// The mean power of each of those channels, summed over [`Self::blocks`] blocks ([`Self::power`]).
    pub squares: Vec<f32>,
    pub blocks: u32,
    /// Gain reduction of the first dynamics insert, dB.
    pub gain_reduction_db: f32,
    pub plugin_failures: PluginFailures,
    pub late: Late,
    pub delay: Delay,
}

/// The delays of a strip in samples, for the Mix window's Delay Compensation view.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Delay {
    /// What its plugins report.
    pub plugins: usize,
    /// What it waits so that all tracks are in time.
    pub added: usize,
}

/// How far behind the playhead, in samples, the sound is that a strip's fader and sends act on: the plugins and buses
/// before them made it late. A move during playback belongs there on the timeline, where their automation is read.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Late {
    pub fader: Samples,
    pub pre_fader_sends: Samples,
    pub post_fader_sends: Samples,
}

impl StripMeter {
    /// An empty meter of `channels`, with room for any number of them: a track that gets wider needs no other.
    pub fn with_channels(channels: usize) -> Self {
        let mut peaks = Vec::with_capacity(crate::MAX_CHANNELS.max(channels));
        peaks.resize(channels, 0.0);
        let mut squares = Vec::with_capacity(peaks.capacity());
        squares.resize(channels, 0.0);
        StripMeter { peaks, squares, ..Default::default() }
    }

    /// Copy another meter without reallocating once the channel count is stable.
    pub fn copy_from(&mut self, o: &StripMeter) {
        self.peak = o.peak;
        self.peaks.clone_from(&o.peaks);
        self.squares.clone_from(&o.squares);
        self.blocks = o.blocks;
        self.gain_reduction_db = o.gain_reduction_db;
        self.plugin_failures = o.plugin_failures;
        self.late = o.late;
        self.delay = o.delay;
    }

    /// Fold another (later) measurement in: per-channel peaks and the gain reduction keep their
    /// maximum, plugin failures (the count only grows) and `late` take the later value. Allocation-free
    /// once the channel count is stable, so it can run on the audio thread every block.
    pub fn accumulate(&mut self, o: &StripMeter) {
        if self.peaks.len() != o.peaks.len() {
            // The strip's format changed (a document edit): earlier channels no longer line up.
            self.peaks.clone_from(&o.peaks);
            self.peak = o.peak;
            self.squares.clone_from(&o.squares);
            self.blocks = o.blocks;
        } else {
            for (p, q) in self.squares.iter_mut().zip(&o.squares) {
                *p += q;
            }
            self.blocks = self.blocks.saturating_add(o.blocks);
            for (p, q) in self.peaks.iter_mut().zip(&o.peaks) {
                *p = max_level(*p, *q);
            }
            for (p, q) in self.peak.iter_mut().zip(o.peak) {
                *p = max_level(*p, q);
            }
        }
        self.gain_reduction_db = max_level(self.gain_reduction_db, o.gain_reduction_db);
        self.plugin_failures = o.plugin_failures;
        self.late = o.late;
        self.delay = o.delay;
    }

    /// Zero the levels (peaks and gain reduction) after a reader took them, keeping the channel
    /// count and the plugin failure record. Never allocates.
    pub fn reset_levels(&mut self) {
        self.peak = [0.0; 2];
        self.peaks.iter_mut().for_each(|p| *p = 0.0);
        self.squares.iter_mut().for_each(|p| *p = 0.0);
        self.blocks = 0;
        self.gain_reduction_db = 0.0;
    }

    /// The mean level of channel `c` since the last reader took the levels, on which a sine reads as high as its peaks.
    pub fn power(&self, c: usize) -> f32 {
        let mean = self.squares.get(c).copied().unwrap_or(0.0) / self.blocks.max(1) as f32;
        if mean.is_finite() { (2.0 * mean).sqrt() } else { 0.0 }
    }

    pub(crate) fn measure(&mut self, bufs: &[Vec<f32>], frames: usize, gr: f32) {
        if self.peaks.len() != bufs.len() {
            self.peaks.resize(bufs.len(), 0.0);
        }
        self.squares.resize(bufs.len(), 0.0);
        for (p, b) in self.squares.iter_mut().zip(bufs) {
            let b = b.get(..frames).unwrap_or(&[]);
            *p = b.iter().map(|x| x * x).sum::<f32>() / b.len().max(1) as f32;
        }
        self.blocks = 1;
        for (p, b) in self.peaks.iter_mut().zip(bufs.iter()) {
            *p = peak(b.get(..frames).unwrap_or(&[]));
        }
        let last = self.peaks.len().saturating_sub(1);
        self.peak = [self.peaks.first().copied().unwrap_or(0.0), self.peaks.get(1.min(last)).copied().unwrap_or(0.0)];
        self.gain_reduction_db = gr;
    }
}

/// Programme loudness of the main mix (ITU-R BS.1770 / EBU R 128), as a realtime host measures it
/// with [`MixEngine::measure_loudness`](crate::MixEngine::measure_loudness). Every level reads
/// -144 until there is something to report.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Loudness {
    /// Momentary loudness (400 ms), LUFS.
    pub momentary_lufs: f32,
    /// Short-term loudness (3 s), LUFS.
    pub short_term_lufs: f32,
    /// Gated integrated loudness since the last reset, LUFS.
    pub integrated_lufs: f32,
    /// Highest momentary loudness since the last reset, LUFS.
    pub max_momentary_lufs: f32,
    /// Highest short-term loudness since the last reset, LUFS.
    pub max_short_term_lufs: f32,
    /// Loudness range since the last reset (EBU Tech 3342), LU: 0 until there is something to report.
    pub range_lu: f32,
    /// Highest true peak since the last reset, dBTP.
    pub true_peak_db: f32,
    /// How much programme the readings cover: the seconds measured since the last reset.
    pub measured_secs: f64,
}

impl Default for Loudness {
    fn default() -> Self {
        let silent = soundcraft_dsp::MIN_DB;
        Loudness {
            momentary_lufs: silent,
            short_term_lufs: silent,
            integrated_lufs: silent,
            max_momentary_lufs: silent,
            max_short_term_lufs: silent,
            range_lu: 0.0,
            true_peak_db: silent,
            measured_secs: 0.0,
        }
    }
}

impl Loudness {
    pub(crate) fn read(m: &soundcraft_dsp::meter::LoudnessMeter) -> Self {
        Loudness {
            momentary_lufs: m.momentary_lufs(),
            short_term_lufs: m.short_term_lufs(),
            integrated_lufs: m.integrated_lufs(),
            max_momentary_lufs: m.max_momentary_lufs(),
            max_short_term_lufs: m.max_short_term_lufs(),
            range_lu: m.loudness_range_lu(),
            true_peak_db: m.true_peak_db(),
            measured_secs: m.measured_secs(),
        }
    }

    /// The reading to show while nothing plays. Momentary and short-term loudness say how loud the programme is
    /// now, and now there is none; what was measured over the programme played so far stays.
    pub fn while_stopped(self) -> Self {
        let silent = soundcraft_dsp::MIN_DB;
        Loudness { momentary_lufs: silent, short_term_lufs: silent, ..self }
    }
}

/// The larger of two meter levels; a NaN (from a misbehaving plugin) never wins or sticks.
fn max_level(a: f32, b: f32) -> f32 {
    match (a.is_finite(), b.is_finite()) {
        (true, true) => a.max(b),
        (true, false) => a,
        (false, true) => b,
        (false, false) => 0.0,
    }
}

fn peak(x: &[f32]) -> f32 {
    soundcraft_dsp::offline::channel_peak(x)
}
