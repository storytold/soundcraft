use super::instances::PluginFailures;
use soundcraft_model::INSERT_SLOTS;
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
    /// Gain reduction of each insert, dB, by slot: 0 for one that doesn't play or reports none.
    pub insert_gain_reduction_db: [f32; INSERT_SLOTS],
    /// The least each insert took off since the reader last looked, dB, by slot; `None` before the first block. A gate
    /// takes off the most at rest, so its highest value would hide that it opened for a short sound.
    pub insert_least_reduction_db: Option<[f32; INSERT_SLOTS]>,
    /// What went into and came out of each insert, by slot. Measured only for the inserts named with
    /// [`MixEngine::watch_inserts`](crate::MixEngine::watch_inserts); silent for the others, and for one that
    /// doesn't play. A bypassed one shows the sound that goes past it, the same before and after.
    pub insert_levels: [InsertLevels; INSERT_SLOTS],
    pub plugin_failures: PluginFailures,
    pub late: Late,
}

/// The peaks around one insert (linear): the first channel's and the loudest of the others' (mono repeats channel 0),
/// because the dynamics plugins go by the loudest of all. So the second is not channel 2 on a track wider than stereo.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct InsertLevels {
    pub before: [f32; 2],
    pub after: [f32; 2],
}

impl InsertLevels {
    fn accumulate(&mut self, later: &InsertLevels) {
        for (own, later) in [(&mut self.before, later.before), (&mut self.after, later.after)] {
            for (p, q) in own.iter_mut().zip(later) {
                *p = max_level(*p, q);
            }
        }
    }
}

/// What a strip's inserts read in one block. Fixed in size: the audio thread fills it.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct InsertReadings {
    /// The gain reduction of the first insert that reports any, dB.
    pub(crate) first_reduction: f32,
    pub(crate) reductions: [f32; INSERT_SLOTS],
    /// The least each took off within the block, dB.
    pub(crate) least_reductions: [f32; INSERT_SLOTS],
    pub(crate) levels: [InsertLevels; INSERT_SLOTS],
}

impl InsertReadings {
    /// The sound went past the bypassed insert `slot`, with these peaks.
    pub(crate) fn note_passed(&mut self, slot: usize, peaks: [f32; 2]) {
        if let Some(own) = self.levels.get_mut(slot) {
            *own = InsertLevels { before: peaks, after: peaks };
        }
    }

    /// Insert `slot` just played and reports `db` of gain reduction, `least` at the least. Slots come in the order they play.
    pub(crate) fn note_reduction(&mut self, slot: usize, db: f32, least: f32) {
        if self.first_reduction == 0.0 {
            self.first_reduction = db;
        }
        if let Some(own) = self.reductions.get_mut(slot) {
            *own = db;
        }
        if let Some(own) = self.least_reductions.get_mut(slot) {
            *own = least;
        }
    }
}

/// How far behind the playhead, in samples, the sound is that a strip's inserts, fader and sends act on: the plugins and buses
/// before them made it late. A move during playback belongs there on the timeline, where their automation is read.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Late {
    pub fader: Samples,
    pub pre_fader_sends: Samples,
    pub post_fader_sends: Samples,
    /// By insert slot: what the plugins before it made late, not its own delay.
    pub inserts: [Samples; INSERT_SLOTS],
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
        self.insert_gain_reduction_db = o.insert_gain_reduction_db;
        self.insert_least_reduction_db = o.insert_least_reduction_db;
        self.insert_levels = o.insert_levels;
        self.plugin_failures = o.plugin_failures;
        self.late = o.late;
    }

    /// Fold another (later) measurement in: per-channel peaks and the gain reduction keep their
    /// maximum (each insert's least reduction its minimum), plugin failures (the count only grows) and `late` take the later value. Allocation-free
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
        for (own, later) in self.insert_gain_reduction_db.iter_mut().zip(o.insert_gain_reduction_db) {
            *own = max_level(*own, later);
        }
        match (&mut self.insert_least_reduction_db, o.insert_least_reduction_db) {
            (Some(least), Some(later)) => least.iter_mut().zip(later).for_each(|(own, later)| *own = own.min(later)),
            (least, later) => *least = least.or(later),
        }
        for (own, later) in self.insert_levels.iter_mut().zip(&o.insert_levels) {
            own.accumulate(later);
        }
        self.plugin_failures = o.plugin_failures;
        self.late = o.late;
    }

    /// Zero the levels (peaks and gain reduction) after a reader took them, keeping the channel
    /// count and the plugin failure record. Never allocates.
    pub fn reset_levels(&mut self) {
        self.peak = [0.0; 2];
        self.peaks.iter_mut().for_each(|p| *p = 0.0);
        self.gain_reduction_db = 0.0;
        self.insert_gain_reduction_db = [0.0; INSERT_SLOTS];
        self.insert_least_reduction_db = None;
        self.insert_levels = [InsertLevels::default(); INSERT_SLOTS];
    }

    pub(crate) fn measure(&mut self, bufs: &[Vec<f32>], frames: usize, inserts: &InsertReadings) {
        if self.peaks.len() != bufs.len() {
            self.peaks.resize(bufs.len(), 0.0);
        }
        for (p, b) in self.peaks.iter_mut().zip(bufs.iter()) {
            *p = peak(b.get(..frames).unwrap_or(&[]));
        }
        self.show_first_two();
        self.gain_reduction_db = inserts.first_reduction;
        self.insert_gain_reduction_db = inserts.reductions;
        self.insert_least_reduction_db = Some(inserts.least_reductions);
        self.insert_levels = inserts.levels;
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

/// The peak of the first channel of `bufs` and the loudest of the others'; mono repeats channel 0.
pub(crate) fn insert_peaks(bufs: &[Vec<f32>], frames: usize) -> [f32; 2] {
    let mut peaks = bufs.iter().map(|b| peak(b.get(..frames).unwrap_or(&[])));
    let first = peaks.next().unwrap_or(0.0);
    [first, peaks.reduce(max_level).unwrap_or(first)]
}

pub(crate) fn peak(x: &[f32]) -> f32 {
    soundcraft_dsp::offline::channel_peak(x)
}
