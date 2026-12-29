//! Listening to an audio file that is not in the session ([`crate::Player::preview`]).
//!
//! A worker thread reads and decodes the file a block at a time, converts it to the device's rate
//! and folds it to stereo, and writes it to a ring the audio callback adds to its output. The ring
//! has a fixed size and is made with the player; the callback reads it without locking or
//! allocating. Stopping moves a mark ([`PreviewRing::cut`]) past everything written, and the
//! callback goes on from there, letting the last sample die away instead of clicking.
//!
//! The level is the callback's to follow, so a change is heard at once. A looped file starts over
//! in the same ring: the worker decides that only when the end is about to be heard.

use soundcraft_dsp::offline::StreamResampler;
use soundcraft_mix::itu_stereo_fold;
use soundcraft_model::ChannelFormat;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// Frames the ring holds: over a second at any usual rate, so a slow disk is bridged.
const FRAMES: usize = 1 << 17;

/// What is left of the last sample after each frame when a preview is cut off: silent within a
/// few milliseconds.
const FADE: f32 = 0.985;

/// How much of the way to a new level each frame goes: there within some ten milliseconds.
const GLIDE: f32 = 0.005;

/// The most workers at a time, all but one of them waiting for a drive that doesn't answer.
const WORKERS: usize = 8;

/// How a preview stands.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PreviewStatus {
    /// Where in the file it is, in seconds.
    pub position: f64,
    /// The file's length in seconds, when it says.
    pub length: Option<f64>,
}

/// What the threads that start, stop and feed previews agree on. The callback never takes it.
#[derive(Default)]
struct Control {
    /// Counts starts and stops: a worker whose number is no longer current ends.
    turn: u64,
    running: bool,
    /// The worker has written all there is.
    ended: bool,
    /// Where in the ring the file plays from which second on: where it began, and each time it
    /// starts over. The ones that were passed are dropped.
    starts: VecDeque<(usize, f64)>,
    rate: u32,
    length: Option<f64>,
    error: Option<String>,
}

pub(crate) struct PreviewRing {
    left: Box<[AtomicU32]>,
    right: Box<[AtomicU32]>,
    /// Places count up and wrap around; `write` is the workers', `read` the callback's.
    write: AtomicUsize,
    read: AtomicUsize,
    /// Nothing before this place is heard any more.
    cut: AtomicUsize,
    /// The level, as an `f32`.
    gain: AtomicU32,
    looped: AtomicBool,
    /// Workers that have not ended: one that waits for a drive can't be told to.
    workers: AtomicUsize,
    control: Mutex<Control>,
}

impl Default for PreviewRing {
    fn default() -> Self {
        Self::with_frames(FRAMES)
    }
}

impl PreviewRing {
    /// A ring of `frames` frames, a power of two so that places wrap around evenly.
    fn with_frames(frames: usize) -> Self {
        let side = || (0..frames.next_power_of_two()).map(|_| AtomicU32::new(0)).collect();
        PreviewRing {
            left: side(),
            right: side(),
            write: AtomicUsize::new(0),
            read: AtomicUsize::new(0),
            cut: AtomicUsize::new(0),
            gain: AtomicU32::new(1.0f32.to_bits()),
            looped: AtomicBool::new(false),
            workers: AtomicUsize::new(0),
            control: Mutex::default(),
        }
    }

    fn control(&self) -> MutexGuard<'_, Control> {
        self.control.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// How previews sound from here on, also the one under way.
    pub(crate) fn set(&self, gain: f32, looped: bool) {
        self.gain.store(gain.to_bits(), Ordering::Relaxed);
        self.looped.store(looped, Ordering::Relaxed);
    }

    /// Ends the preview under way, if any, and makes room for one at `rate` from second `at` of
    /// its file on. Returns its number.
    fn begin(&self, rate: u32, at: f64) -> u64 {
        let mut c = self.control();
        let start = self.write.load(Ordering::Relaxed);
        self.cut.store(start, Ordering::Release);
        *c = Control { turn: c.turn.wrapping_add(1), running: true, starts: VecDeque::from([(start, at)]), rate, ..Control::default() };
        c.turn
    }

    /// Ends the preview under way, if any: it is silent within a few milliseconds of the next callback.
    pub(crate) fn stop(&self) {
        let mut c = self.control();
        self.cut.store(self.write.load(Ordering::Relaxed), Ordering::Release);
        *c = Control { turn: c.turn.wrapping_add(1), ..Control::default() };
    }

    /// How the preview under way stands; `None` once it was stopped or has played to its end.
    pub(crate) fn status(&self) -> Option<PreviewStatus> {
        let c = self.control();
        let (read, write) = (self.read.load(Ordering::Acquire), self.write.load(Ordering::Relaxed));
        // Until the callback has gone past the cut, nothing of this preview was played.
        let (place, second) = c.starts.iter().rev().find(|(place, _)| !before(read, *place)).or(c.starts.front()).copied().unwrap_or_default();
        let played = if before(read, place) { 0 } else { read.wrapping_sub(place) };
        let over = c.ended && !before(read, write);
        (c.running && !over).then(|| PreviewStatus { position: second + played as f64 / f64::from(c.rate.max(1)), length: c.length })
    }

    /// Why the last preview could not be played, or not to its end; told once.
    pub(crate) fn take_error(&self) -> Option<String> {
        self.control().error.take()
    }

    /// Worker: writes what fits of `sides` from frame `from` on. Returns how many frames went in,
    /// or `None` when preview `turn` is over.
    fn push(&self, turn: u64, sides: &[Vec<f32>; 2], from: usize) -> Option<usize> {
        let c = self.control();
        if c.turn != turn {
            return None;
        }
        let [l, r] = sides;
        let size = self.left.len();
        let write = self.write.load(Ordering::Relaxed);
        let room = size.saturating_sub(write.wrapping_sub(self.read.load(Ordering::Acquire)));
        let mut n = 0;
        for (l, r) in l.iter().zip(r).skip(from).take(room) {
            let at = write.wrapping_add(n) % size;
            if let (Some(a), Some(b)) = (self.left.get(at), self.right.get(at)) {
                // As they are in the file: one that goes over full scale is whole again once it is turned down.
                a.store(l.to_bits(), Ordering::Relaxed);
                b.store(r.to_bits(), Ordering::Relaxed);
            }
            n += 1;
        }
        self.write.store(write.wrapping_add(n), Ordering::Release);
        Some(n)
    }

    /// Ends the preview under way because the output that plays it is gone, for reason `why`.
    pub(crate) fn fail(&self, why: &str) {
        if self.status().is_some() {
            self.stop();
            self.control().error = Some(why.to_owned());
        }
    }

    /// Worker: preview `turn` has a known length.
    fn set_length(&self, turn: u64, seconds: f64) {
        let mut c = self.control();
        if c.turn == turn {
            c.length = Some(seconds);
        }
    }

    /// Worker: preview `turn` is at second `at` of its file with the next frame it writes.
    fn starts_at(&self, turn: u64, at: f64) {
        let mut c = self.control();
        if c.turn != turn {
            return;
        }
        let (read, write) = (self.read.load(Ordering::Acquire), self.write.load(Ordering::Relaxed));
        while c.starts.get(1).is_some_and(|(next, _)| !before(read, *next)) {
            c.starts.pop_front();
        }
        // Nothing was written since the last one: this one takes its place.
        c.starts.retain(|(place, _)| *place != write);
        c.starts.push_back((write, at));
    }

    /// Worker: all of the file is written. Waits until its end is about to be heard, then says
    /// whether it is to start over. Deciding late lets the switch count until then.
    fn starts_over(&self, turn: u64) -> bool {
        loop {
            let c = self.control();
            if c.turn != turn {
                return false;
            }
            let ahead = self.write.load(Ordering::Relaxed).wrapping_sub(self.read.load(Ordering::Acquire));
            // A fifth of a second is left to find the start of the file again.
            if ahead <= self.left.len() / 2 && ahead as u64 * 5 <= u64::from(c.rate) {
                return self.looped.load(Ordering::Relaxed);
            }
            drop(c);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    /// Worker: everything of preview `turn` is written, or `error` stopped it there.
    fn finish(&self, turn: u64, error: Option<String>) {
        let mut c = self.control();
        if c.turn == turn {
            c.ended = true;
            c.error = error;
        }
    }
}

/// A sample within the device's range. Huge samples in a float file can add up past what a number
/// holds, and what the callback keeps of one would never die away.
fn audible(x: f32) -> f32 {
    if x.is_nan() { 0.0 } else { x.clamp(-1.0, 1.0) }
}

/// Whether ring place `at` comes before `place`.
fn before(at: usize, place: usize) -> bool {
    crate::audition::before(at, place)
}

/// The callback's side of the ring.
pub(crate) struct PreviewOut {
    /// Monitor the preview in mono, including the tail of a stopped preview.
    pub(crate) mono_listen: bool,
    /// The last frame played.
    last: [f32; 2],
    /// What dies away of a preview that was cut off.
    tail: [f32; 2],
    /// The level reached: it glides to the one asked for.
    gain: f32,
}

impl Default for PreviewOut {
    fn default() -> Self {
        PreviewOut { mono_listen: false, last: [0.0; 2], tail: [0.0; 2], gain: 1.0 }
    }
}

impl PreviewOut {
    /// Audio thread: adds the preview to a rendered device buffer of `channels` per frame. Leaves
    /// it alone when there is none. It sounds on the first `main` channels of each frame, those of
    /// the main device: a one-channel main device gets the average of left and right, as the
    /// session's main mix is folded, and outputs that other devices add stay silent.
    pub(crate) fn mix(&mut self, ring: &PreviewRing, out: &mut [f32], channels: usize, main: usize) {
        let mut read = ring.read.load(Ordering::Relaxed);
        // The cut before the end: the end read after it is never behind it.
        let cut = ring.cut.load(Ordering::Acquire);
        let end = ring.write.load(Ordering::Acquire);
        // (also where all that was written had been played: the last frame still sounds then)
        if !before(cut, read) {
            read = cut;
            self.release();
        }
        let gain = f32::from_bits(ring.gain.load(Ordering::Relaxed));
        if read == end && self.last == [0.0; 2] && self.tail == [0.0; 2] {
            self.gain = gain;
            ring.read.store(read, Ordering::Release);
            return;
        }
        for frame in out.chunks_mut(channels.max(1)) {
            let mut sample = [0.0; 2];
            if read == end {
                self.release();
            } else {
                let at = read % ring.left.len();
                if let (Some(l), Some(r)) = (ring.left.get(at), ring.right.get(at)) {
                    sample = [f32::from_bits(l.load(Ordering::Relaxed)), f32::from_bits(r.load(Ordering::Relaxed))];
                }
                read = read.wrapping_add(1);
                self.gain += (gain - self.gain) * GLIDE;
                sample = sample.map(|x| audible(x * self.gain));
                self.last = sample;
            }
            for (s, tail) in sample.iter_mut().zip(&mut self.tail) {
                *tail = if tail.abs() < 1e-5 { 0.0 } else { *tail * FADE };
                *s += *tail;
            }
            let main = main.min(frame.len());
            if main == 1 || self.mono_listen {
                sample = [0.5 * (sample[0] + sample[1]); 2];
            }
            for (output, side) in frame[..main].iter_mut().zip(sample) {
                *output = (*output + side).clamp(-1.0, 1.0);
            }
        }
        ring.read.store(read, Ordering::Release);
    }

    /// The preview breaks off here: its last frame dies away.
    fn release(&mut self) {
        for (tail, last) in self.tail.iter_mut().zip(&mut self.last) {
            *tail += std::mem::take(last);
        }
    }
}

/// A decoded block as left and right, each speaker of `format` at the level a fold-down gives it. Ambisonics has no
/// speakers: its first channel, which hears all around, plays on both sides.
/// Samples that aren't numbers are silent.
fn fold(block: &[Vec<f32>], format: ChannelFormat) -> [Vec<f32>; 2] {
    let frames = block.iter().map(Vec::len).max().unwrap_or(0);
    let mut out = [vec![0.0; frames], vec![0.0; frames]];
    let speakers = format.speakers();
    let around = std::f32::consts::FRAC_1_SQRT_2;
    let gains = speakers.iter().map(|speaker| itu_stereo_fold(*speaker)).chain(speakers.is_empty().then_some((around, around)));
    for (channel, (l, r)) in block.iter().zip(gains) {
        for (side, gain) in out.iter_mut().zip([l, r]) {
            if gain != 0.0 {
                for (o, x) in side.iter_mut().zip(channel) {
                    *o += if x.is_finite() { x * gain } else { 0.0 };
                }
            }
        }
    }
    out
}

/// The most a file's audio may grow on its way to the device's rate, as for an import: past this
/// the file is lying about its rate, and one block of it would take gigabytes.
const MAX_RATE_EXPANSION: u32 = 128;

/// Says whether the preview it was made for is still wanted.
pub type Wanted = Box<dyn Fn() -> bool + Send + Sync>;

/// A file's audio and the speakers its channels are for.
pub type PreviewFile = (craft_audio::Decoder<'static>, ChannelFormat);

/// Starts a preview at `rate`, from second `at` of the file on: `open` opens the file, on the worker thread. That can take long, so
/// it is told when to give up.
pub(crate) fn start<F>(ring: &Arc<PreviewRing>, rate: u32, at: f64, open: F) -> Result<(), String>
where
    F: FnOnce(Wanted) -> Result<PreviewFile, String> + Send + 'static,
{
    if ring.workers.load(Ordering::Relaxed) >= WORKERS {
        ring.stop();
        return Err("the drive isn't answering".into());
    }
    let turn = ring.begin(rate, at);
    let feed = Arc::clone(ring);
    ring.workers.fetch_add(1, Ordering::Relaxed);
    let work = move || {
        // A decoder that panics on a damaged file ends the preview too.
        let played = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| play(&feed, turn, rate, at, open)));
        feed.finish(turn, played.unwrap_or_else(|_| Err("the file can't be read".into())).err());
        feed.workers.fetch_sub(1, Ordering::Relaxed);
    };
    if let Err(e) = std::thread::Builder::new().name("soundcraft-preview".into()).spawn(work) {
        ring.workers.fetch_sub(1, Ordering::Relaxed);
        ring.stop();
        return Err(e.to_string());
    }
    Ok(())
}

/// The worker: feeds the ring until the file or the preview ends.
fn play(ring: &Arc<PreviewRing>, turn: u64, rate: u32, at: f64, open: impl FnOnce(Wanted) -> Result<PreviewFile, String>) -> Result<(), String> {
    let asked = Arc::clone(ring);
    let (mut dec, format) = open(Box::new(move || asked.control().turn == turn))?;
    let from = dec.info().sample_rate;
    if from == 0 {
        return Err("no audio".into());
    }
    if u64::from(rate) > u64::from(from) * u64::from(MAX_RATE_EXPANSION) {
        return Err(format!("its {from} Hz sample rate is too low to play"));
    }
    if dec.length_known() {
        ring.set_length(turn, dec.info().frames as f64 / f64::from(from));
    }
    // Past the end there is nothing to hear: from the start then.
    let known = dec.length_known();
    let mut further_in = at > 0.0 && !(known && at * f64::from(from) >= dec.info().frames as f64);
    if further_in {
        match dec.seek((at * f64::from(from)) as u64) {
            Ok(frame) => ring.starts_at(turn, frame as f64 / f64::from(from)),
            // The file doesn't say how long it is, so this may be past its end too.
            Err(_) if !known => {
                further_in = false;
                dec.seek(0).map_err(|e| e.to_string())?;
                ring.starts_at(turn, 0.0);
            }
            Err(e) => return Err(e.to_string()),
        }
    } else {
        ring.starts_at(turn, 0.0);
    }
    loop {
        let mut resampler = StreamResampler::new(2, from, rate);
        let mut heard = false;
        while let Some(block) = dec.next_block().map_err(|e| e.to_string())? {
            let sides = resampler.push(&fold(&block.channels, format));
            heard |= sides.first().is_some_and(|s| !s.is_empty());
            if !feed(ring, turn, sides) {
                return Ok(());
            }
        }
        let rest = resampler.finish();
        heard |= rest.first().is_some_and(|s| !s.is_empty());
        if !feed(ring, turn, rest) {
            return Ok(());
        }
        // Nothing there: past the end of a file that didn't say how long it is.
        let past = std::mem::take(&mut further_in) && !heard;
        // A file without audio, or with too little to make a sample of, would start over forever.
        if !past && (!heard || !ring.starts_over(turn)) {
            return Ok(());
        }
        dec.seek(0).map_err(|e| e.to_string())?;
        ring.starts_at(turn, 0.0);
    }
}

/// Writes `sides` to the ring, waiting while it is full. False when the preview is over.
fn feed(ring: &PreviewRing, turn: u64, sides: Vec<Vec<f32>>) -> bool {
    let mut sides = sides.into_iter();
    let sides = [sides.next().unwrap_or_default(), sides.next().unwrap_or_default()];
    let mut done = 0;
    loop {
        let Some(n) = ring.push(turn, &sides, done) else { return false };
        done += n;
        if done >= sides[0].len() {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn level(n: usize, v: f32) -> [Vec<f32>; 2] {
        [vec![v; n], vec![v; n]]
    }

    #[test]
    fn a_new_preview_replaces_the_last_and_its_worker_is_told() {
        let (ring, mut out) = (PreviewRing::with_frames(1024), PreviewOut::default());
        let first = ring.begin(48_000, 0.0);
        assert_eq!(ring.push(first, &level(800, 0.5), 0), Some(800));
        let mut buf = vec![0.0; 200];
        out.mix(&ring, &mut buf, 2, 2);
        assert!(buf.iter().all(|x| *x == 0.5));
        let second = ring.begin(48_000, 0.0);
        assert_eq!(ring.push(first, &level(8, 0.5), 0), None, "the first preview's worker ends");
        ring.push(second, &level(300, -0.25), 0);
        assert_eq!(ring.status().map(|s| s.position), Some(0.0), "nothing of the second was heard yet");
        let mut buf = vec![0.0; 600];
        out.mix(&ring, &mut buf, 2, 2);
        // The first dies away without a jump, and nothing else of it is heard.
        assert!((buf[0] - 0.25).abs() < 0.05, "{}", buf[0]);
        assert!((buf[599] + 0.25).abs() < 0.01, "{}", buf[599]);
        assert!(ring.status().is_some());
        ring.finish(second, None);
        assert_eq!(ring.status(), None, "all of it was heard");
    }

    #[test]
    fn the_preview_sounds_only_on_the_main_device_of_a_wider_frame() {
        let ring = PreviewRing::with_frames(64);
        let turn = ring.begin(48_000, 0.0);
        ring.push(turn, &[vec![0.8; 8], vec![0.2; 8]], 0);
        // A mono main device with outputs added: the preview is the average of its sides there
        // and stays off the other outputs.
        let mut buf = vec![0.0f32; 16];
        PreviewOut::default().mix(&ring, &mut buf, 4, 1);
        for frame in buf.chunks(4) {
            assert!((frame[0] - 0.5).abs() < 1e-6, "{frame:?}");
            assert_eq!(frame[1..], [0.0; 3], "{frame:?}");
        }
        // A stereo main device in a four-channel frame: left and right, nothing beyond.
        let ring = PreviewRing::with_frames(64);
        let turn = ring.begin(48_000, 0.0);
        ring.push(turn, &[vec![0.8; 8], vec![0.2; 8]], 0);
        let mut buf = vec![0.0f32; 16];
        PreviewOut::default().mix(&ring, &mut buf, 4, 2);
        for frame in buf.chunks(4) {
            assert_eq!(frame[2..], [0.0; 2], "{frame:?}");
            assert!(frame[0] > frame[1] && frame[1] > 0.0, "{frame:?}");
        }
    }

    #[test]
    fn mono_listen_folds_a_playing_file_preview_and_restores_stereo() {
        use crate::{AudioState, Cmd, Shared, channel};

        let shared = Shared::new();
        let (tx, rx) = channel();
        let mut state = AudioState::new(rx, Arc::clone(&shared), Arc::default(), 48_000.0, channel().0);
        let turn = shared.preview.begin(48_000, 0.0);
        shared.preview.push(turn, &[vec![0.8; 4096], vec![0.2; 4096]], 0);
        let mut listen = || {
            let mut out = [0.0; 4 * 1024];
            state.fill(&mut out, 4);
            *out.last_chunk::<4>().unwrap()
        };

        let stereo = listen();
        assert!(stereo[0] > stereo[1] && stereo[1] > 0.0, "{stereo:?}");

        tx.send(Cmd::MonoListen(true)).unwrap();
        let mono = listen();
        let average = (stereo[0] + stereo[1]) * 0.5;
        assert!(mono[..2].iter().all(|s| (s - average).abs() < 1e-6), "{mono:?}");
        assert_eq!(mono[2..], [0.0; 2]);

        tx.send(Cmd::MonoListen(false)).unwrap();
        assert_eq!(listen(), stereo);
    }

    #[test]
    fn a_stopped_preview_fades_and_then_leaves_the_output_alone() {
        let (ring, mut out) = (PreviewRing::with_frames(4096), PreviewOut::default());
        let turn = ring.begin(48_000, 0.0);
        ring.push(turn, &level(4096, 0.8), 0);
        out.mix(&ring, &mut vec![0.0; 256], 2, 2);
        ring.stop();
        assert_eq!(ring.status(), None);
        let mut buf = vec![0.0f32; 4096];
        out.mix(&ring, &mut buf, 2, 2);
        assert!(buf[0] > 0.5 && buf.windows(3).all(|w| (w[2] - w[0]).abs() < 0.05), "no click");
        assert_eq!(buf[4095], 0.0);
        let mut session = vec![1.5f32; 64];
        out.mix(&ring, &mut session, 2, 2);
        assert!(session.iter().all(|x| *x == 1.5), "untouched without a preview");
    }

    #[test]
    fn a_preview_cut_off_where_all_of_it_was_played_fades_too() {
        let (ring, mut out) = (PreviewRing::with_frames(1024), PreviewOut::default());
        let turn = ring.begin(48_000, 0.0);
        ring.push(turn, &level(100, 0.8), 0);
        out.mix(&ring, &mut [0.0; 200], 2, 2);
        let next = ring.begin(48_000, 0.0);
        ring.push(next, &level(500, 0.0), 0);
        let mut buf = [0.0f32; 1000];
        out.mix(&ring, &mut buf, 2, 2);
        assert!(buf[0] > 0.5 && buf.windows(3).all(|w| (w[2] - w[0]).abs() < 0.05), "a click: {}", buf[0]);
    }

    #[test]
    fn past_the_end_of_a_file_that_does_not_say_how_long_it_is_it_starts_over() {
        let audio = craft_audio::AudioBuffer { sample_rate: 8_000, channels: vec![vec![0.5; 8_000]] };
        let mut flac = craft_audio::encode(&audio, &craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Flac)).unwrap();
        // The number of samples: the last 36 bits before the checksum. 0 is "not known".
        flac[21] &= 0xf0;
        flac[22..26].fill(0);
        let (ring, mut out) = (Arc::new(PreviewRing::default()), PreviewOut::default());
        out.mix(&ring, &mut [0.0; 2], 2, 2);
        start(&ring, 8_000, 30.0, move |_| {
            let dec = craft_audio::Decoder::open(flac, None, &Default::default()).map_err(|e| e.to_string())?;
            assert!(!dec.length_known());
            Ok((dec, ChannelFormat::for_channels(1)))
        })
        .unwrap();
        assert!(hear(&ring, &mut out, 4_000).iter().all(|x| *x > 0.1));
        assert_eq!(ring.status().map(|s| s.position), Some(0.5));
    }

    #[test]
    fn a_full_ring_takes_no_more_until_the_callback_reads() {
        let (ring, mut out) = (PreviewRing::with_frames(64), PreviewOut::default());
        let turn = ring.begin(48_000, 0.0);
        assert_eq!(ring.push(turn, &level(100, 0.1), 0), Some(64));
        assert_eq!(ring.push(turn, &level(100, 0.1), 64), Some(0));
        out.mix(&ring, &mut [0.0; 32], 1, 1);
        assert_eq!(ring.push(turn, &level(100, 0.1), 64), Some(32));
    }

    #[test]
    fn a_file_is_heard_at_the_device_rate_with_every_speaker_folded_in() {
        // Half a second at 24 kHz of surround: only the centre sounds.
        let mut channels = vec![vec![0.0f32; 12_000]; 6];
        channels[2] = vec![0.5; 12_000];
        channels[0][6_000] = f32::NAN;
        let wav = craft_audio::encode(
            &craft_audio::AudioBuffer { sample_rate: 24_000, channels },
            &craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(craft_audio::BitDepth::Float32),
        )
        .unwrap();
        let ring = Arc::new(PreviewRing::default());
        start(&ring, 48_000, 0.0, move |_| {
            let dec = craft_audio::Decoder::open(wav, None, &Default::default()).map_err(|e| e.to_string())?;
            Ok((dec, ChannelFormat::for_channels(6)))
        })
        .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while ring.write.load(Ordering::Relaxed) < 24_000 {
            assert!(std::time::Instant::now() < deadline);
            std::thread::yield_now();
        }
        assert_eq!(ring.status().and_then(|s| s.length), Some(0.5));
        let (mut out, mut buf) = (PreviewOut::default(), vec![0.0f32; 24_000]);
        out.mix(&ring, &mut buf, 2, 2);
        assert!((buf[20_000] - 0.354).abs() < 0.01 && buf[20_000] == buf[20_001], "{}", buf[20_000]);
        assert!(buf.iter().all(|x| x.is_finite()));
        out.mix(&ring, &mut vec![0.0; 24_000], 2, 2);
        while ring.status().is_some() {
            assert!(std::time::Instant::now() < deadline);
            std::thread::yield_now();
        }
        assert_eq!(ring.write.load(Ordering::Relaxed), 24_000, "half a second of the device's frames");
        assert_eq!(ring.take_error(), None);
    }

    /// One second of a ramp from 0 to 1 at 8 kHz.
    fn ramp(_: Wanted) -> Result<PreviewFile, String> {
        let wav = craft_audio::encode(
            &craft_audio::AudioBuffer { sample_rate: 8_000, channels: vec![(0..8_000u16).map(|i| f32::from(i) / 8_000.0).collect()] },
            &craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(craft_audio::BitDepth::Float32),
        )
        .unwrap();
        let dec = craft_audio::Decoder::open(wav, None, &Default::default()).map_err(|e| e.to_string())?;
        Ok((dec, ChannelFormat::for_channels(1)))
    }

    /// Plays `frames` frames as the callback does, waiting for the worker where it is behind, and
    /// returns the left side.
    fn hear(ring: &PreviewRing, out: &mut PreviewOut, frames: usize) -> Vec<f32> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        let mut heard = Vec::new();
        while heard.len() < frames {
            let ready = ring.write.load(Ordering::Acquire).wrapping_sub(ring.read.load(Ordering::Relaxed)).min(256).min(frames - heard.len());
            let mut buf = vec![0.0; ready * 2];
            out.mix(ring, &mut buf, 2, 2);
            heard.extend(buf.chunks(2).map(|f| f[0]));
            assert!(std::time::Instant::now() < deadline, "only {} frames came", heard.len());
        }
        heard
    }

    #[test]
    fn a_preview_plays_from_where_it_is_asked_to() {
        let (ring, mut out) = (Arc::new(PreviewRing::default()), PreviewOut::default());
        out.mix(&ring, &mut [0.0; 2], 2, 2);
        start(&ring, 8_000, 0.5, ramp).unwrap();
        assert_eq!(ring.status().map(|s| s.position), Some(0.5));
        let heard = hear(&ring, &mut out, 2_000);
        // (one channel is in the middle, so both sides have it at the same level)
        let level = heard[1_999] / heard[0];
        assert!((level - 0.75 / 0.5).abs() < 0.01, "{level}");
        assert_eq!(ring.status().map(|s| s.position), Some(0.75));
    }

    #[test]
    fn a_looped_file_starts_over_without_a_gap_until_it_is_switched_off() {
        let (ring, mut out) = (Arc::new(PreviewRing::default()), PreviewOut::default());
        out.mix(&ring, &mut [0.0; 2], 2, 2);
        start(&ring, 8_000, 0.75, ramp).unwrap();
        // Switched on while it plays.
        hear(&ring, &mut out, 100);
        ring.set(1.0, true);
        let heard = hear(&ring, &mut out, 8_000 + 1_900 + 4_000);
        let (end, over) = (heard[1_899], heard[1_900]);
        assert!(end > 0.6 && over.abs() < 1e-3, "{end} {over}: the start follows the end");
        assert!(heard[1_900..9_900].windows(2).all(|w| w[1] >= w[0]), "all of it again");
        assert_eq!(ring.status().map(|s| s.position), Some(0.5), "the position starts over too");
        ring.set(1.0, false);
        let rest = hear(&ring, &mut out, 4_000);
        assert!(rest[3_999] > 0.6);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while ring.status().is_some() {
            assert!(std::time::Instant::now() < deadline, "it went on");
            std::thread::yield_now();
        }
    }

    #[test]
    fn a_new_level_is_reached_without_a_jump() {
        let (ring, mut out) = (PreviewRing::with_frames(8192), PreviewOut::default());
        out.mix(&ring, &mut [0.0; 2], 2, 2);
        let turn = ring.begin(48_000, 0.0);
        ring.push(turn, &level(8192, 0.5), 0);
        out.mix(&ring, &mut [0.0; 128], 2, 2);
        ring.set(0.0, false);
        let mut buf = vec![0.0f32; 8192];
        out.mix(&ring, &mut buf, 2, 2);
        assert!(buf[0] > 0.45 && buf.chunks(2).map(|f| f[0]).collect::<Vec<_>>().windows(2).all(|w| w[0] - w[1] < 0.01), "no jump");
        assert!(buf[8191] < 1e-3, "{}", buf[8191]);
    }

    #[test]
    fn an_ambisonics_file_plays_its_first_channel_on_both_sides() {
        let block: Vec<Vec<f32>> = (0..25).map(|c| vec![if c == 0 { 0.5 } else { -1.0 }; 4]).collect();
        let format = ChannelFormat::Ambisonics(4);
        let sides = fold(&block, format);
        assert!(sides.iter().flatten().all(|x| *x > 0.0), "{sides:?}");
        assert_eq!(sides.to_vec(), soundcraft_mix::fold_down_stereo(format, &block), "as loud as a bounce folded down to stereo");
    }

    #[test]
    fn samples_past_what_a_number_holds_die_away_like_any_other() {
        let (ring, mut out) = (PreviewRing::with_frames(256), PreviewOut::default());
        let turn = ring.begin(48_000, 0.0);
        // The left and centre of a surround file add up to infinity.
        let block = vec![vec![f32::MAX; 8]; 6];
        let sides = fold(&block, ChannelFormat::for_channels(6));
        assert!(sides[0][0].is_infinite());
        ring.push(turn, &sides, 0);
        ring.push(turn, &level(1, f32::NAN), 0);
        ring.push(turn, &[vec![f32::INFINITY], vec![f32::NEG_INFINITY]], 0);
        ring.stop();
        let mut buf = vec![0.0f32; 4096];
        out.mix(&ring, &mut buf, 2, 2);
        assert!(buf.iter().all(|x| x.is_finite()) && buf[4095] == 0.0);
        let turn = ring.begin(48_000, 0.0);
        ring.push(turn, &sides, 0);
        let mut buf = vec![0.0f32; 4096];
        out.mix(&ring, &mut buf, 2, 2);
        assert!(buf[0] == 1.0 && buf[4095] == 0.0, "{} {}", buf[0], buf[4095]);
    }

    #[test]
    fn a_file_that_does_not_open_says_why_once() {
        let ring = Arc::new(PreviewRing::default());
        start(&ring, 48_000, 0.0, |_| Err("damaged".into())).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while ring.status().is_some() {
            assert!(std::time::Instant::now() < deadline);
            std::thread::yield_now();
        }
        assert_eq!(ring.take_error().as_deref(), Some("damaged"));
        assert_eq!(ring.take_error(), None);
    }

    /// A few kilobytes that claim 1 Hz would be converted to gigabytes, a block at a time.
    #[test]
    fn a_tiny_sample_rate_is_refused_before_it_is_converted() {
        let wav = craft_audio::encode(
            &craft_audio::AudioBuffer { sample_rate: 1, channels: vec![vec![0.1; 64]] },
            &craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav),
        )
        .unwrap();
        let ring = Arc::new(PreviewRing::default());
        let turn = ring.begin(48_000, 0.0);
        let open = |_: Wanted| Ok((craft_audio::Decoder::open(wav, None, &Default::default()).unwrap(), ChannelFormat::for_channels(1)));
        assert!(play(&ring, turn, 48_000, 0.0, open).unwrap_err().contains("too low"));
    }

    /// Some files are read from end to end when they are opened. Stopping and choosing another
    /// don't wait for that, and the reading is given up.
    #[test]
    fn a_file_still_being_opened_holds_nothing_up() {
        let ring = Arc::new(PreviewRing::default());
        let (gave_up, given_up) = std::sync::mpsc::channel();
        start(&ring, 48_000, 0.0, move |wanted| {
            while wanted() {
                std::thread::yield_now();
            }
            let _ = gave_up.send(());
            Err("given up".into())
        })
        .unwrap();
        assert_eq!(ring.status(), Some(PreviewStatus { position: 0.0, length: None }), "it counts as playing meanwhile");
        ring.stop();
        assert_eq!(ring.status(), None);
        given_up.recv_timeout(std::time::Duration::from_secs(60)).unwrap();
        assert_eq!(ring.take_error(), None, "giving up is no failure");
    }

    #[test]
    fn a_float_file_over_full_scale_is_whole_when_it_is_turned_down() {
        let (ring, mut out) = (PreviewRing::with_frames(8192), PreviewOut::default());
        ring.set(0.25, false);
        out.mix(&ring, &mut [0.0; 2], 2, 2);
        let turn = ring.begin(48_000, 0.0);
        let sine: Vec<f32> = (0..8192).map(|i| 2.0 * (i as f32 * 0.05).sin()).collect();
        ring.push(turn, &[sine.clone(), sine.clone()], 0);
        let mut buf = vec![0.0f32; 16_384];
        out.mix(&ring, &mut buf, 2, 2);
        let worst = buf.chunks(2).zip(&sine).map(|(f, x)| (f[0] - 0.25 * x).abs()).fold(0.0, f32::max);
        assert!(worst < 0.001, "off by up to {worst}");
    }
}
