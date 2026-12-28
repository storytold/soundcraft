//! What a playing Daft Mug and its window tell each other, without a lock: where the pads are and
//! how loud it is one way, and what to listen to without setting it the other way.

use super::params::{BANDS, PADS, PadParams};
use super::tools::MutateValues;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};

/// Samples of the pad on show kept for its spectrum.
pub const SPECTRUM: usize = 4096;

/// A region or a variant of a pad to hear without setting it.
#[derive(Default)]
struct Preview {
    region: AtomicBool,
    span: [AtomicU32; 2],
    variant: AtomicBool,
    values: [AtomicU32; 5 + BANDS],
}

/// One playing instance as its window sees it.
pub struct Live {
    /// The track it plays on, by its id. `u64::MAX` before it is known.
    track: AtomicU64,
    voices: [AtomicU32; PADS],
    playheads: [AtomicU32; PADS],
    peaks: [AtomicU32; 2],
    rms: [AtomicU32; 2],
    reduction: AtomicU32,
    notes: AtomicU32,
    shown: AtomicI32,
    ring: Box<[AtomicU32]>,
    written: AtomicU32,
    solo: [AtomicI32; PADS],
    previews: [Preview; PADS],
    learn: AtomicI32,
    learned: AtomicI32,
}

fn get(a: &AtomicU32) -> f32 {
    f32::from_bits(a.load(Ordering::Relaxed))
}

fn put(a: &AtomicU32, v: f32) {
    a.store(v.to_bits(), Ordering::Relaxed);
}

/// The instances that play in real time.
static PLAYING: Mutex<Vec<Weak<Live>>> = Mutex::new(Vec::new());

/// The Daft Mug playing on a track, if one is.
pub fn live(track: u64) -> Option<Arc<Live>> {
    let all = PLAYING.lock().unwrap_or_else(PoisonError::into_inner);
    all.iter().rev().filter_map(Weak::upgrade).find(|l| l.track.load(Ordering::Relaxed) == track)
}

impl Live {
    pub(super) fn new() -> Arc<Self> {
        Arc::new(Self {
            track: AtomicU64::new(u64::MAX),
            voices: Default::default(),
            playheads: std::array::from_fn(|_| AtomicU32::new((-1f32).to_bits())),
            peaks: Default::default(),
            rms: Default::default(),
            reduction: AtomicU32::new(0),
            notes: AtomicU32::new(0),
            shown: AtomicI32::new(-1),
            ring: (0..SPECTRUM).map(|_| AtomicU32::new(0)).collect(),
            written: AtomicU32::new(0),
            solo: std::array::from_fn(|_| AtomicI32::new(-1)),
            previews: Default::default(),
            learn: AtomicI32::new(-1),
            learned: AtomicI32::new(-1),
        })
    }

    /// Lets [`live`] find it. Not for the audio thread.
    pub(super) fn register(self: &Arc<Self>) {
        let mut all = PLAYING.lock().unwrap_or_else(PoisonError::into_inner);
        all.retain(|l| l.strong_count() > 0);
        if !all.iter().any(|l| std::ptr::eq(l.as_ptr(), Arc::as_ptr(self))) {
            all.push(Arc::downgrade(self));
        }
    }

    pub(super) fn set_track(&self, track: u64) {
        self.track.store(track, Ordering::Relaxed);
    }

    // For the window.

    /// Voices sounding on a pad, and where in the sample the latest is, from 0 to 1.
    pub fn pad(&self, pad: usize) -> (u32, Option<f32>) {
        let at = self.playheads.get(pad).map_or(-1.0, get);
        (self.voices.get(pad).map_or(0, |v| v.load(Ordering::Relaxed)), (at >= 0.0).then_some(at))
    }

    /// The loudest samples since the last time, left and right.
    pub fn take_peaks(&self) -> [f32; 2] {
        [0, 1].map(|c| f32::from_bits(self.peaks[c].swap(0, Ordering::Relaxed)))
    }

    /// The level over the last 300 ms, left and right.
    pub fn rms(&self) -> [f32; 2] {
        [0, 1].map(|c| get(&self.rms[c]).max(0.0).sqrt())
    }

    /// The lowest gain the limiter took in the last block, as a factor (1 = none).
    pub fn limiter_gain(&self) -> f32 {
        1.0 - get(&self.reduction)
    }

    /// Counts the notes that come in.
    pub fn notes(&self) -> u32 {
        self.notes.load(Ordering::Relaxed)
    }

    /// Which pad the spectrum is of.
    pub fn show_spectrum_of(&self, pad: Option<usize>) {
        self.shown.store(pad.map_or(-1, |p| p as i32), Ordering::Relaxed);
    }

    /// The last [`SPECTRUM`] samples of the pad on show, after its equalizer, and how many were ever written.
    pub fn recent(&self) -> (Vec<f32>, u32) {
        let end = self.written.load(Ordering::Acquire);
        let at = |i: usize| (end as usize).wrapping_add(i) % SPECTRUM;
        ((0..SPECTRUM).map(|i| self.ring.get(at(i)).map_or(0.0, get)).collect(), end)
    }

    /// Whether what [`Live::recent`] gave is too quiet to show.
    pub fn pad_silent(&self, samples: &[f32]) -> bool {
        samples.iter().all(|x| x.abs() < 1.0e-5)
    }

    /// Listens to one band of a pad's equalizer alone, or to all.
    pub fn solo_band(&self, pad: usize, band: Option<usize>) {
        if let Some(s) = self.solo.get(pad) {
            s.store(band.map_or(-1, |b| b as i32), Ordering::Relaxed);
        }
    }

    pub fn soloed_band(&self, pad: usize) -> Option<usize> {
        usize::try_from(self.solo.get(pad)?.load(Ordering::Relaxed)).ok()
    }

    /// Hits of the pad play this part of its sample (0 to 1) until told otherwise.
    pub fn preview_region(&self, pad: usize, span: Option<(f32, f32)>) {
        let Some(p) = self.previews.get(pad) else { return };
        if let Some((a, b)) = span {
            put(&p.span[0], a);
            put(&p.span[1], b);
        }
        p.region.store(span.is_some(), Ordering::Release);
    }

    /// The pad sounds with these values until told otherwise.
    pub fn preview_variant(&self, pad: usize, v: Option<&MutateValues>) {
        let Some(p) = self.previews.get(pad) else { return };
        if let Some(v) = v {
            let all = [v.pitch, v.pan, v.gain_db, v.attack_ms, v.reverb].into_iter().chain(v.eq_db);
            p.values.iter().zip(all).for_each(|(a, v)| put(a, v));
        }
        p.variant.store(v.is_some(), Ordering::Release);
    }

    /// The next note that comes in is told instead of played: see [`Live::take_learned`].
    pub fn learn(&self, pad: Option<usize>) {
        self.learn.store(pad.map_or(-1, |p| p as i32), Ordering::Relaxed);
    }

    pub fn learning(&self) -> Option<usize> {
        usize::try_from(self.learn.load(Ordering::Relaxed)).ok()
    }

    /// The pad and the note that was learned for it.
    pub fn take_learned(&self) -> Option<(usize, u8)> {
        let v = usize::try_from(self.learned.swap(-1, Ordering::Relaxed)).ok()?;
        Some((v / 128, (v % 128) as u8))
    }

    // For the audio thread.

    /// Whether the note goes to a pad that learns it.
    pub(super) fn learns(&self, note: u8) -> bool {
        self.notes.fetch_add(1, Ordering::Relaxed);
        let pad = self.learn.swap(-1, Ordering::Relaxed);
        if pad >= 0 {
            self.learned.store(pad * 128 + i32::from(note.min(127)), Ordering::Relaxed);
        }
        pad >= 0
    }

    /// A pad's settings with what is being listened to in their place.
    pub(super) fn heard(&self, pad: usize, mut p: PadParams) -> PadParams {
        p.eq.solo = self.soloed_band(pad);
        let Some(v) = self.previews.get(pad) else { return p };
        if v.region.load(Ordering::Acquire) {
            p.start = get(&v.span[0]);
            p.end = get(&v.span[1]);
        }
        if v.variant.load(Ordering::Acquire) {
            p.pitch = get(&v.values[0]);
            p.pan = get(&v.values[1]);
            p.gain_db = get(&v.values[2]);
            p.attack = get(&v.values[3]) * 0.001;
            if p.reverb_wet > 0.0 {
                p.reverb_wet = get(&v.values[4]);
            }
            p.eq.bands.iter_mut().zip(&v.values[5..]).for_each(|(b, g)| b.gain_db = get(g));
        }
        p
    }

    pub(super) fn analyse(&self, pad: usize, l: &[f32], r: &[f32]) {
        if self.shown.load(Ordering::Relaxed) != pad as i32 {
            return;
        }
        let from = self.written.load(Ordering::Relaxed) as usize;
        for (i, (l, r)) in l.iter().zip(r).enumerate() {
            if let Some(a) = self.ring.get(from.wrapping_add(i) % SPECTRUM) {
                put(a, 0.5 * (l + r));
            }
        }
        self.written.store(from.wrapping_add(l.len()) as u32, Ordering::Release);
    }

    pub(super) fn show_pad(&self, pad: usize, voices: u32, at: f32) {
        if let (Some(v), Some(p)) = (self.voices.get(pad), self.playheads.get(pad)) {
            v.store(voices, Ordering::Relaxed);
            put(p, at);
        }
    }

    pub(super) fn show_output(&self, out: [&[f32]; 2], sr: f64, limiter_gain: f32) {
        put(&self.reduction, 1.0 - limiter_gain);
        for (c, x) in out.into_iter().enumerate() {
            if x.is_empty() {
                continue;
            }
            let peak = x.iter().fold(0f32, |m, x| m.max(x.abs()));
            self.peaks[c].fetch_max(peak.to_bits(), Ordering::Relaxed);
            let mean = x.iter().map(|x| f64::from(*x) * f64::from(*x)).sum::<f64>() / x.len() as f64;
            let a = 1.0 - (-(x.len() as f64) / (0.3 * sr)).exp();
            let was = f64::from(get(&self.rms[c]));
            put(&self.rms[c], (was + a * (mean - was)) as f32);
        }
    }
}
