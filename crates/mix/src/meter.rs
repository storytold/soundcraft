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
    /// Gain reduction of the first dynamics insert, dB.
    pub gain_reduction_db: f32,
    pub plugin_failures: PluginFailures,
    pub late: Late,
    /// What the track's source and inserts take to render.
    pub cost: Cost,
}

/// The time a track's clips, instrument and inserts took to render, beside the audio rendered in it. On several cores
/// that is time on whichever core did it, so the shares of all tracks can add up to more than one.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Cost {
    /// Seconds spent rendering, and seconds of audio rendered, since the reader last took them.
    pub spent: f32,
    pub audio: f32,
    /// The heaviest block: its share of the time it lasts.
    pub peak: f32,
    /// Another thread rendered the last block, ahead of the audio thread.
    pub helper: bool,
}

impl Cost {
    pub(crate) fn note(&mut self, spent: f32, helper: bool, frames: usize, rate: f32) {
        let audio = frames as f32 / rate.max(1.0);
        *self = Cost { spent, audio, peak: if audio > 0.0 { spent / audio } else { 0.0 }, helper };
    }

    fn add(&mut self, o: &Cost) {
        *self = Cost {
            spent: self.spent + o.spent,
            audio: self.audio + o.audio,
            peak: self.peak.max(o.peak),
            helper: if o.audio > 0.0 { o.helper } else { self.helper },
        };
    }
}

/// Times a track's rendering. The web has no clock on its audio thread: always 0 there.
pub(crate) struct Stopwatch {
    #[cfg(not(target_arch = "wasm32"))]
    began: std::time::Instant,
}

impl Stopwatch {
    pub(crate) fn start() -> Self {
        Stopwatch {
            #[cfg(not(target_arch = "wasm32"))]
            began: std::time::Instant::now(),
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn seconds(&self) -> f32 {
        self.began.elapsed().as_secs_f32()
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn seconds(&self) -> f32 {
        0.0
    }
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
        StripMeter { peaks, ..Default::default() }
    }

    /// Copy another meter without reallocating once the channel count is stable.
    pub fn copy_from(&mut self, o: &StripMeter) {
        self.peak = o.peak;
        self.peaks.clone_from(&o.peaks);
        self.gain_reduction_db = o.gain_reduction_db;
        self.plugin_failures = o.plugin_failures;
        self.late = o.late;
        self.cost = o.cost;
    }

    /// Fold another (later) measurement in: per-channel peaks and the gain reduction keep their
    /// maximum, plugin failures (the count only grows) and `late` take the later value. Allocation-free
    /// once the channel count is stable, so it can run on the audio thread every block.
    pub fn accumulate(&mut self, o: &StripMeter) {
        if self.peaks.len() != o.peaks.len() {
            // The strip's format changed (a document edit): earlier channels no longer line up.
            self.peaks.clone_from(&o.peaks);
            self.peak = o.peak;
        } else {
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
        self.cost.add(&o.cost);
    }

    /// Zero the levels (peaks and gain reduction) after a reader took them, keeping the channel
    /// count and the plugin failure record. Never allocates.
    pub fn reset_levels(&mut self) {
        self.peak = [0.0; 2];
        self.peaks.iter_mut().for_each(|p| *p = 0.0);
        self.gain_reduction_db = 0.0;
        self.cost = Cost::default();
    }

    pub(crate) fn measure(&mut self, bufs: &[Vec<f32>], frames: usize, gr: f32) {
        if self.peaks.len() != bufs.len() {
            self.peaks.resize(bufs.len(), 0.0);
        }
        for (p, b) in self.peaks.iter_mut().zip(bufs.iter()) {
            *p = peak(b.get(..frames).unwrap_or(&[]));
        }
        self.show_first_two();
        self.gain_reduction_db = gr;
    }

    /// Show at least these levels, one a channel.
    pub(crate) fn raise(&mut self, levels: &[f32]) {
        for (p, l) in self.peaks.iter_mut().zip(levels) {
            *p = max_level(*p, *l);
        }
        self.show_first_two();
    }

    /// Set `peak` from `peaks`.
    fn show_first_two(&mut self) {
        let last = self.peaks.len().saturating_sub(1);
        self.peak = [self.peaks.first().copied().unwrap_or(0.0), self.peaks.get(1.min(last)).copied().unwrap_or(0.0)];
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

pub(crate) fn peak(x: &[f32]) -> f32 {
    soundcraft_dsp::offline::channel_peak(x)
}
