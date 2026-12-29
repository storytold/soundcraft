//! The audio callback's load: how long each device callback takes to render, against how long its
//! buffer lasts. `record` runs on the audio thread; `take` (UI) reads and clears the published atomics.
//! Both are lock-free and allocation-free. The values are separate atomics, not one snapshot: a
//! reader can see them from different callbacks, and a callback already running when a reset
//! lands can still publish its own load and count itself (but not the counts from before).
//!
//! A callback that takes longer than its buffer lasts is *late*: the device ran out of audio
//! before the callback returned, which is heard as a dropout. The callback's timing also feeds
//! `Fault::note_callback` (`audio.health`), which counts the same late callbacks over the whole
//! stream and adds the underruns the device reports; this meter adds the half-second average and
//! peak the System Usage window shows, and its own count of those underruns, with a reset of its
//! own (so resetting the window does not reset `audio.health`).

use std::sync::atomic::{
    AtomicBool, AtomicU32, AtomicU64,
    Ordering::{Acquire, Relaxed, Release},
};

/// Audio the average and peak are taken over before they are published, in seconds.
const WINDOW_S: f64 = 0.5;

/// The callback load, for the UI and agents. Loads are render time over buffer duration: 1.0 is
/// all of it.
#[derive(Debug, Clone, Copy, PartialEq, Default, serde::Serialize)]
pub struct AudioLoad {
    /// False until a device callback has been timed (no device, the silent clock or the web).
    pub measured: bool,
    /// Averaged over the last half second of audio.
    pub average: f32,
    /// The heaviest callback of the last half second.
    pub peak: f32,
    /// The heaviest callback since the stream opened, or since the last reset.
    pub worst: f32,
    /// Callbacks that took longer than their buffer lasts, or left out part of a track that another
    /// core had not finished (dropouts), since the stream opened or the last reset.
    pub late: u64,
    /// Callbacks timed since the stream opened, or since the last reset.
    pub callbacks: u64,
    /// Dropouts the output device itself reported (xruns), since the stream opened or the last
    /// reset. None when the audio system doesn't report them for playback, which says nothing
    /// about whether there were any. The device can drop audio for its own reasons, but one
    /// dropout can also count here and as a late callback, so the two don't add up.
    pub xruns: Option<u64>,
    /// How long the last callback's buffer lasts, in milliseconds.
    pub buffer_ms: f32,
}

/// The published load (f32 values as bits).
#[derive(Default)]
pub(crate) struct LoadMeter {
    measured: AtomicBool,
    average: AtomicU32,
    peak: AtomicU32,
    worst: AtomicU32,
    late: AtomicU64,
    callbacks: AtomicU64,
    xruns: AtomicU64,
    /// The audio system reports playback dropouts, so a count of 0 means there were none.
    reports_xruns: bool,
    buffer_ms: AtomicU32,
    /// Asked by the UI; published values are cleared at once, and the audio thread drops the
    /// in-progress window at its next callback. A callback already past that check finishes
    /// publishing its own values.
    reset: AtomicBool,
}

/// The audio thread's own running window.
#[derive(Debug, Default)]
pub(crate) struct LoadWindow {
    busy: f64,
    audio: f64,
    peak: f64,
}

/// Whether cpal reports playback dropouts on audio system `host`. Its WASAPI host reports them
/// only for recording, and its PulseAudio and web hosts not at all.
fn reports_output_xruns(host: &str) -> bool {
    matches!(host, "CoreAudio" | "ALSA" | "ASIO" | "JACK" | "PipeWire" | "AAudio")
}

impl LoadMeter {
    /// A meter for an output stream on audio system `host` (cpal's name for it).
    pub(crate) fn new(host: Option<&str>) -> Self {
        Self { reports_xruns: host.is_some_and(reports_output_xruns), ..Self::default() }
    }

    /// One callback: `busy` seconds rendering `audio` seconds of output. Audio thread only.
    pub(crate) fn record(&self, w: &mut LoadWindow, busy: f64, audio: f64) {
        if !(audio > 0.0 && audio.is_finite() && busy.is_finite() && busy >= 0.0) {
            return;
        }
        let load = busy / audio;
        let load_f = load as f32;
        let buffer_ms_f = (audio * 1000.0) as f32;
        if !(load.is_finite() && load_f.is_finite() && buffer_ms_f.is_finite()) {
            return;
        }
        if self.reset.swap(false, Acquire) {
            *w = LoadWindow::default();
            // A callback that was running during the reset can have published these after it. The
            // counts stay: whatever is in them came after the reset's reading.
            self.average.store(0, Relaxed);
            self.peak.store(0, Relaxed);
        }
        // Read-modify-write in one atomic step, so a reset in between is not undone by writing
        // back a count or worst load read before it.
        // A u64 counting callbacks would take far longer than any session to wrap.
        self.callbacks.fetch_add(1, Relaxed);
        if load > 1.0 {
            self.late.fetch_add(1, Relaxed);
        }
        // `load_f` is finite and not negative, where f32 bit patterns order as the values do.
        self.worst.fetch_max(load_f.to_bits(), Relaxed);
        self.buffer_ms.store(buffer_ms_f.to_bits(), Relaxed);
        self.measured.store(true, Relaxed);
        w.busy += busy;
        w.audio += audio;
        w.peak = w.peak.max(load);
        if w.audio >= WINDOW_S {
            let average = (w.busy / w.audio) as f32;
            let peak = w.peak as f32;
            if average.is_finite() && peak.is_finite() && !self.reset.load(Relaxed) {
                self.average.store(average.to_bits(), Relaxed);
                self.peak.store(peak.to_bits(), Relaxed);
            }
            *w = LoadWindow::default();
        }
    }

    pub(crate) fn snapshot(&self) -> AudioLoad {
        let f = |a: &AtomicU32| f32::from_bits(a.load(Relaxed));
        AudioLoad {
            measured: self.measured.load(Relaxed),
            average: f(&self.average),
            peak: f(&self.peak),
            worst: f(&self.worst),
            late: self.late.load(Relaxed),
            callbacks: self.callbacks.load(Relaxed),
            xruns: self.shown_xruns(self.xruns.load(Relaxed)),
            buffer_ms: f(&self.buffer_ms),
        }
    }

    /// The load so far, then cleared. The in-progress window is dropped on the next callback. Each
    /// count is swapped for zero, so a dropout reported meanwhile lands in this reading or the
    /// next, never in neither. Lock-free.
    pub(crate) fn take(&self) -> AudioLoad {
        let f = |a: &AtomicU32| f32::from_bits(a.swap(0, Relaxed));
        let taken = AudioLoad {
            measured: self.measured.load(Relaxed),
            average: f(&self.average),
            peak: f(&self.peak),
            worst: f(&self.worst),
            late: self.late.swap(0, Relaxed),
            callbacks: self.callbacks.swap(0, Relaxed),
            xruns: self.shown_xruns(self.xruns.swap(0, Relaxed)),
            buffer_ms: f(&self.buffer_ms),
        };
        // Last: the callback that sees it clears the average and peak, which must not happen before
        // they are read here.
        self.reset.store(true, Release);
        taken
    }

    fn shown_xruns(&self, count: u64) -> Option<u64> {
        (self.reports_xruns || count > 0).then_some(count)
    }

    /// A callback that was on time left out part of a track, which is heard as a dropout too.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn note_gap(&self) {
        self.late.fetch_add(1, Relaxed);
    }

    /// The device reported an underrun. Lock-free; any thread.
    pub(crate) fn note_xrun(&self) {
        self.xruns.fetch_add(1, Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn averages_and_peaks_are_published_per_window_and_late_callbacks_counted() {
        let m = LoadMeter::default();
        let mut w = LoadWindow::default();
        assert!(!m.snapshot().measured);
        // 125 ms buffers: three at 20% and one late at 120% close a half-second window.
        for busy in [0.025, 0.025, 0.15, 0.025] {
            m.record(&mut w, busy, 0.125);
        }
        let s = m.snapshot();
        assert!(s.measured);
        assert!((s.average - 0.45).abs() < 1e-6, "{s:?}");
        assert!((s.peak - 1.2).abs() < 1e-6, "{s:?}");
        assert!((s.worst - 1.2).abs() < 1e-6, "{s:?}");
        assert_eq!((s.late, s.callbacks), (1, 4));
        assert!((s.buffer_ms - 125.0).abs() < 1e-3);

        // Until the next window closes, the last one stays; then it is replaced. The worst load
        // and the counts carry on.
        for _ in 0..3 {
            m.record(&mut w, 0.0125, 0.125);
        }
        assert!((m.snapshot().average - 0.45).abs() < 1e-6);
        m.record(&mut w, 0.0125, 0.125);
        let s = m.snapshot();
        assert!((s.average - 0.1).abs() < 1e-6 && (s.peak - 0.1).abs() < 1e-6, "{s:?}");
        assert!((s.worst - 1.2).abs() < 1e-6);
        assert_eq!((s.late, s.callbacks), (1, 8));

        m.take();
        m.record(&mut w, 0.0375, 0.125);
        let s = m.snapshot();
        assert_eq!((s.late, s.callbacks), (0, 1));
        assert!((s.worst - 0.3).abs() < 1e-6);
    }

    #[test]
    fn a_reset_returns_every_dropout_it_clears_and_keeps_later_ones() {
        let m = LoadMeter::new(Some("CoreAudio"));
        let mut w = LoadWindow::default();
        m.note_xrun();
        m.record(&mut w, 0.15, 0.125);
        let taken = m.take();
        assert_eq!((taken.late, taken.xruns), (1, Some(1)));
        assert_eq!((m.snapshot().late, m.snapshot().xruns), (0, Some(0)));
        // From a callback that was already running at the reset, before the one that drops the
        // window: they stay.
        m.note_xrun();
        m.late.fetch_add(1, Relaxed);
        m.record(&mut w, 0.01, 0.125);
        assert_eq!((m.snapshot().late, m.snapshot().xruns), (1, Some(1)));
    }

    /// On WASAPI cpal reports only recording dropouts, so a 0 would clear a device it knows
    /// nothing about.
    #[test]
    fn a_system_that_reports_no_playback_dropouts_shows_no_count() {
        assert_eq!(LoadMeter::new(Some("WASAPI")).snapshot().xruns, None);
        assert_eq!(LoadMeter::new(Some("ASIO")).snapshot().xruns, Some(0));
    }

    #[test]
    fn hostile_timings_are_ignored() {
        let m = LoadMeter::default();
        let mut w = LoadWindow::default();
        for (busy, audio) in [
            (0.01, 0.0),
            (0.01, -1.0),
            (f64::NAN, 0.1),
            (f64::INFINITY, 0.1),
            (-0.01, 0.1),
            (0.01, f64::NAN),
            (0.01, f64::INFINITY),
            (0.01, f64::NEG_INFINITY),
            (f64::MAX, f64::MIN_POSITIVE),
            (f64::MAX, 1.0),
            (1.0, 1e40),
        ] {
            m.record(&mut w, busy, audio);
        }
        assert_eq!(m.snapshot(), AudioLoad::default());
    }

    #[test]
    fn reset_clears_published_values_before_any_callback() {
        let m = LoadMeter::default();
        let mut w = LoadWindow::default();
        for busy in [0.025, 0.025, 0.15, 0.025] {
            m.record(&mut w, busy, 0.125);
        }
        let before = m.snapshot();
        assert!(before.measured && before.average > 0.0 && before.late == 1 && before.callbacks == 4);
        m.take();
        let s = m.snapshot();
        assert!(s.measured);
        assert_eq!((s.average, s.peak, s.worst, s.buffer_ms), (0.0, 0.0, 0.0, 0.0));
        assert_eq!((s.late, s.callbacks), (0, 0));
    }

    #[test]
    fn reset_then_snapshot_before_any_callback_is_clear() {
        let m = LoadMeter::default();
        m.take();
        assert_eq!(m.snapshot(), AudioLoad::default());
    }

    #[test]
    fn reset_discards_a_partial_window() {
        let m = LoadMeter::default();
        let mut w = LoadWindow::default();
        m.record(&mut w, 0.1, 0.125);
        assert_eq!(m.snapshot().average, 0.0);
        assert!((m.snapshot().worst - 0.8).abs() < 1e-6);
        m.take();
        assert_eq!(m.snapshot().worst, 0.0);
        for _ in 0..4 {
            m.record(&mut w, 0.0125, 0.125);
        }
        let s = m.snapshot();
        assert!((s.average - 0.1).abs() < 1e-6 && (s.peak - 0.1).abs() < 1e-6, "{s:?}");
        assert!((s.worst - 0.1).abs() < 1e-6);
        assert_eq!((s.late, s.callbacks), (0, 4));
    }
}
