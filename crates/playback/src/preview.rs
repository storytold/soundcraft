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
//!
//! The callback puts the two sides where the session's Audition Path is ([`PreviewTarget`]). A
//! preview stays where it began: a new path is taken by the next one, so nothing jumps between
//! speakers while it plays. One heard nowhere (No Output) has nowhere to jump from: it fades in on
//! a path chosen while it plays.

use soundcraft_dsp::offline::StreamResampler;
use soundcraft_mix::{PreviewTarget, itu_stereo_fold};
use soundcraft_model::ChannelFormat;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// Frames the ring holds: over a second at any usual rate, so a slow disk is bridged.
const FRAMES: usize = 1 << 17;

/// What is left of the last sample after each frame when a preview is cut off: silent within a
/// few milliseconds.
const FADE: f32 = 0.985;

/// How much of the way to a new level each frame goes: there within some ten milliseconds.
const GLIDE: f32 = 0.005;

/// How many cut-off previews can die away at once, each where it played. A tail is silent within
/// some sixteen milliseconds, so more would take that many path changes and new previews in that
/// time; past it, the quietest one is taken over.
const TAILS: usize = 4;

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
    /// Twice the previews begun, odd while one is moving the cut: the callback reads the cut, the
    /// end of what was written and the count as one ([`PreviewRing::cut_end_and_count`]), so it
    /// never pairs one preview's cut or audio with another's count.
    begun: AtomicU64,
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
            begun: AtomicU64::new(0),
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
        // The cut moves between two counts: odd while it moves, so the callback takes the cut and
        // the count of the same preview, and puts nothing of one where the other is to play.
        self.begun.fetch_add(1, Ordering::SeqCst);
        self.cut.store(start, Ordering::SeqCst);
        self.begun.fetch_add(1, Ordering::SeqCst);
        *c = Control { turn: c.turn.wrapping_add(1), running: true, starts: VecDeque::from([(start, at)]), rate, ..Control::default() };
        c.turn
    }

    /// Audio thread: the cut, the end of what was written and how many previews were begun, read
    /// together; `None` while a preview is being begun, for the few instructions that takes, after
    /// a few tries. A worker writes a new preview only after it was begun, so an end that holds
    /// any of it comes with its count.
    fn cut_end_and_count(&self) -> Option<(usize, usize, u64)> {
        for _ in 0..8 {
            let count = self.begun.load(Ordering::SeqCst);
            if count.is_multiple_of(2) {
                let cut = self.cut.load(Ordering::SeqCst);
                let end = self.write.load(Ordering::SeqCst);
                if self.begun.load(Ordering::SeqCst) == count {
                    return Some((cut, end, count / 2));
                }
            }
            std::hint::spin_loop();
        }
        None
    }

    /// The first half of [`Self::begin`]: a preview is being begun and its cut hasn't moved yet.
    #[cfg(test)]
    fn begin_halfway(&self) {
        self.begun.fetch_add(1, Ordering::SeqCst);
    }

    /// The rest of [`Self::begin`] after [`Self::begin_halfway`]. Returns the new preview's number.
    #[cfg(test)]
    fn begin_rest(&self) -> u64 {
        let mut c = self.control();
        let start = self.write.load(Ordering::Relaxed);
        self.cut.store(start, Ordering::SeqCst);
        self.begun.fetch_add(1, Ordering::SeqCst);
        *c = Control { turn: c.turn.wrapping_add(1), running: true, starts: VecDeque::from([(start, 0.0)]), rate: 48_000, ..Control::default() };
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

    /// Begins a preview of `sides` as they are, as a worker would write them.
    #[cfg(test)]
    pub(crate) fn hold(&self, sides: &[Vec<f32>; 2]) {
        let turn = self.begin(48_000, 0.0);
        self.push(turn, sides, 0);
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

/// Where the callback would put a preview that begins now, and the level the master faders give
/// the main path, both from the session it plays.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Aim {
    pub(crate) target: PreviewTarget,
    pub(crate) main_gain: f32,
}

impl Aim {
    /// Device channels 1 and 2 at the level the preview asks for.
    #[cfg(test)]
    pub(crate) const FRONT: Aim = Aim { target: PreviewTarget::FRONT, main_gain: 1.0 };
}

/// What dies away of a preview that was cut off, and where.
#[derive(Clone, Copy)]
struct Tail {
    level: [f32; 2],
    target: PreviewTarget,
    /// `target` is where the preview under way plays: it is heard together with it.
    here: bool,
}

impl Tail {
    const SILENT: Tail = Tail { level: [0.0; 2], target: PreviewTarget::FRONT, here: false };

    fn silent(&self) -> bool {
        self.level == [0.0; 2]
    }
}

/// The callback's side of the ring.
pub(crate) struct PreviewOut {
    /// The last frame played.
    last: [f32; 2],
    /// What dies away of previews that were cut off, each where it played. Fixed in number, so
    /// nothing is allocated on the audio thread.
    tails: [Tail; TAILS],
    /// The level reached: it glides to the one asked for.
    gain: f32,
    /// Where the preview under way plays, taken when it began (or, heard nowhere, when a path was
    /// chosen).
    target: PreviewTarget,
    /// The preview count ([`PreviewRing::begun`]) `target` was taken for.
    seen: u64,
    /// One heard nowhere took a path and fades in from silence: until its level has glided there,
    /// it is not set straight to where it goes, also across a gap in its audio.
    rising: bool,
}

impl Default for PreviewOut {
    fn default() -> Self {
        PreviewOut { last: [0.0; 2], tails: [Tail::SILENT; TAILS], gain: 1.0, target: PreviewTarget::FRONT, seen: 0, rising: false }
    }
}

impl PreviewOut {
    /// Audio thread: adds the preview to a rendered device buffer, where `aim` says when it begins
    /// in this buffer, else where it began. Leaves the buffer alone when there is none.
    pub(crate) fn mix(&mut self, ring: &PreviewRing, out: &mut [f32], channels: usize, aim: Aim) {
        let mut read = ring.read.load(Ordering::Relaxed);
        // The cut, the end and the count of the same preview. While one is being begun, nothing of
        // the ring is played this buffer: the one under way is being ended, so it breaks off and
        // dies away where it played, and the next buffer takes the new one at its cut.
        let (snapshot, end) = match ring.cut_end_and_count() {
            Some((cut, end, begun)) => (Some((cut, begun)), end),
            None => (None, read),
        };
        let mut fresh = false;
        // (also where all that was written had been played: the last frame still sounds then)
        if let Some((cut, begun)) = snapshot
            && !before(cut, read)
        {
            read = cut;
            self.release();
            // A new preview is taken where its cut is passed, never before: what is left of the
            // last one before the cut plays where that one began.
            if begun != self.seen {
                fresh = true;
                self.seen = begun;
                self.target = aim.target;
                for tail in &mut self.tails {
                    tail.here = tail.target == self.target;
                }
            }
        }
        // A preview heard nowhere (No Output) has nowhere to jump from: it takes a path as soon as
        // one is chosen, and fades in there, as it is in the middle of its file.
        let mut fade_in = false;
        if !fresh && self.target.width == 0 && aim.target.width > 0 {
            fade_in = true;
            self.rising = true;
            // Nothing of it was heard, so nothing of it dies away.
            self.last = [0.0; 2];
            self.target = aim.target;
            for tail in &mut self.tails {
                tail.here = tail.target == self.target;
            }
        }
        let gain = f32::from_bits(ring.gain.load(Ordering::Relaxed)) * if self.target.main { aim.main_gain } else { 1.0 };
        if fresh {
            // A new preview starts at its own level, wherever the last one was.
            self.gain = gain;
            self.rising = false;
        } else if fade_in {
            self.gain = 0.0;
        }
        if read == end && self.last == [0.0; 2] && self.tails.iter().all(Tail::silent) {
            if !self.rising {
                self.gain = gain;
            }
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
                // Risen once the glide is there: a gap before then comes back still rising.
                if (gain - self.gain).abs() <= 1e-3 * gain.abs().max(1.0) {
                    self.rising = false;
                }
                sample = sample.map(|x| audible(x * self.gain));
                self.last = sample;
            }
            // What dies away where the preview plays goes with it; the rest each on its own. All
            // are summed before a channel is held in range, as paths can share channels.
            let mut elsewhere = [false; TAILS];
            for (tail, put_there) in self.tails.iter_mut().zip(&mut elsewhere) {
                if tail.silent() {
                    continue;
                }
                tail.level = tail.level.map(|x| if x.abs() < 1e-5 { 0.0 } else { x * FADE });
                if tail.here {
                    sample = [sample[0] + tail.level[0], sample[1] + tail.level[1]];
                } else {
                    put(frame, &tail.target, tail.level);
                    *put_there = true;
                }
            }
            put(frame, &self.target, sample);
            for (tail, _) in self.tails.iter().zip(elsewhere).filter(|(_, put_there)| *put_there) {
                in_range(frame, &tail.target);
            }
            in_range(frame, &self.target);
        }
        ring.read.store(read, Ordering::Release);
    }

    /// The preview breaks off here: its last frame dies away where it played. Nothing new breaks
    /// off when nothing played since: what dies away stays where it is.
    fn release(&mut self) {
        // Nothing died away of one heard nowhere: it takes no slot from one heard somewhere.
        if self.last == [0.0; 2] || self.target.width == 0 {
            self.last = [0.0; 2];
            return;
        }
        let last = std::mem::take(&mut self.last);
        // With the one dying away where this one played, else in a silent slot. With all four
        // dying away elsewhere, the quietest is cut short for it (a step of what is left of it,
        // on its own channels) rather than moved here.
        let merge = self.tails.iter().position(|tail| !tail.silent() && tail.here).or_else(|| self.tails.iter().position(Tail::silent));
        let slot = merge.or_else(|| {
            let loudness = |tail: &Tail| tail.level[0].abs().max(tail.level[1].abs());
            (0..TAILS).min_by(|a, b| loudness(&self.tails[*a]).total_cmp(&loudness(&self.tails[*b])))
        });
        if let Some(tail) = slot.and_then(|slot| self.tails.get_mut(slot)) {
            let kept = if merge.is_some() { tail.level } else { [0.0; 2] };
            *tail = Tail { level: [kept[0] + last[0], kept[1] + last[1]], target: self.target, here: true };
        }
    }
}

/// Adds `sides` to device frame `frame` on `target`'s channels, each with its gains from the left
/// and the right. A channel the frame lacks gets nothing. [`in_range`] holds the sum in range once
/// all that goes there is added.
fn put(frame: &mut [f32], target: &PreviewTarget, [l, r]: [f32; 2]) {
    for (channel, [gl, gr]) in target.channels() {
        if let Some(o) = frame.get_mut(channel) {
            *o += gl * l + gr * r;
        }
    }
}

/// Holds device frame `frame` within full scale on `target`'s channels.
fn in_range(frame: &mut [f32], target: &PreviewTarget) {
    for (channel, _) in target.channels() {
        if let Some(o) = frame.get_mut(channel) {
            *o = o.clamp(-1.0, 1.0);
        }
    }
}

/// A decoded block as left and right, each speaker of `format` at the level a fold-down gives it.
/// Samples that aren't numbers are silent.
fn fold(block: &[Vec<f32>], format: ChannelFormat) -> [Vec<f32>; 2] {
    let frames = block.iter().map(Vec::len).max().unwrap_or(0);
    let mut out = [vec![0.0; frames], vec![0.0; frames]];
    for (channel, speaker) in block.iter().zip(format.speakers()) {
        let (l, r) = itu_stereo_fold(*speaker);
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
        out.mix(&ring, &mut buf, 2, Aim::FRONT);
        assert!(buf.iter().all(|x| *x == 0.5));
        let second = ring.begin(48_000, 0.0);
        assert_eq!(ring.push(first, &level(8, 0.5), 0), None, "the first preview's worker ends");
        ring.push(second, &level(300, -0.25), 0);
        assert_eq!(ring.status().map(|s| s.position), Some(0.0), "nothing of the second was heard yet");
        let mut buf = vec![0.0; 600];
        out.mix(&ring, &mut buf, 2, Aim::FRONT);
        // The first dies away without a jump, and nothing else of it is heard.
        assert!((buf[0] - 0.25).abs() < 0.05, "{}", buf[0]);
        assert!((buf[599] + 0.25).abs() < 0.01, "{}", buf[599]);
        assert!(ring.status().is_some());
        ring.finish(second, None);
        assert_eq!(ring.status(), None, "all of it was heard");
    }

    #[test]
    fn a_stopped_preview_fades_and_then_leaves_the_output_alone() {
        let (ring, mut out) = (PreviewRing::with_frames(4096), PreviewOut::default());
        let turn = ring.begin(48_000, 0.0);
        ring.push(turn, &level(4096, 0.8), 0);
        out.mix(&ring, &mut vec![0.0; 256], 2, Aim::FRONT);
        ring.stop();
        assert_eq!(ring.status(), None);
        let mut buf = vec![0.0f32; 4096];
        out.mix(&ring, &mut buf, 2, Aim::FRONT);
        assert!(buf[0] > 0.5 && buf.windows(3).all(|w| (w[2] - w[0]).abs() < 0.05), "no click");
        assert_eq!(buf[4095], 0.0);
        let mut session = vec![1.5f32; 64];
        out.mix(&ring, &mut session, 2, Aim::FRONT);
        assert!(session.iter().all(|x| *x == 1.5), "untouched without a preview");
    }

    /// The next preview's file is opened on a thread of its own, so the callback usually passes
    /// its cut before any of it is written.
    #[test]
    fn a_replaced_preview_dies_away_where_it_played_while_the_next_one_is_still_opening() {
        let phones = Aim { target: PreviewTarget::pair(2, 0, 1, false), main_gain: 1.0 };
        let (ring, mut out) = (PreviewRing::with_frames(4096), PreviewOut::default());
        let turn = ring.begin(48_000, 0.0);
        ring.push(turn, &level(4096, 0.8), 0);
        out.mix(&ring, &mut vec![0.0; 4 * 256], 4, Aim::FRONT);
        let next = ring.begin(48_000, 0.0);
        let mut buf = vec![0.0f32; 4 * 256];
        out.mix(&ring, &mut buf, 4, phones);
        let frames = buf.as_chunks::<4>().0;
        assert!(frames[0][0] > 0.7 && frames[0][2] == 0.0, "{:?}: the tail stays on 1-2", frames[0]);
        assert!(frames.windows(2).all(|w| (w[0][0] - w[1][0]).abs() < 0.05), "no click");
        ring.push(next, &level(512, 0.5), 0);
        let mut buf = vec![0.0f32; 4 * 512];
        out.mix(&ring, &mut buf, 4, Aim::FRONT);
        let last = buf.as_chunks::<4>().0[511];
        assert_eq!(last, [0.0, 0.0, 0.5, 0.5], "the next one plays where it began, on 3-4");
    }

    /// Three previews in a row, each on another path and each cut within a few milliseconds: every
    /// one dies away where it played, none moves onto the next one's channels.
    #[test]
    fn previews_cut_one_after_another_each_die_away_where_they_played() {
        let aims = [0, 2, 4].map(|first| Aim { target: PreviewTarget::pair(first, 0, 1, false), main_gain: 1.0 });
        let (ring, mut out) = (PreviewRing::with_frames(8192), PreviewOut::default());
        let mut frames = Vec::new();
        for aim in aims {
            let turn = ring.begin(48_000, 0.0);
            ring.push(turn, &level(64, 0.8), 0);
            let mut buf = vec![0.0f32; 8 * 32];
            out.mix(&ring, &mut buf, 8, aim);
            frames.extend(buf.as_chunks::<8>().0.iter().copied());
        }
        ring.stop();
        let mut buf = vec![0.0f32; 8 * 64];
        out.mix(&ring, &mut buf, 8, Aim::FRONT);
        frames.extend(buf.as_chunks::<8>().0.iter().copied());
        for pair in [0, 2, 4] {
            let side: Vec<f32> = frames.iter().map(|f| f[pair]).collect();
            // A preview starts at once; it may only end by dying away.
            assert!(side.windows(2).all(|w| w[0] - w[1] < 0.05), "a click on channel {pair}: {side:?}");
        }
        assert!(frames[95][0] > 0.2 && frames[95][2] > 0.2 && frames[95][4] > 0.7, "{:?}: all three still sound", frames[95]);
        assert!(frames.iter().all(|f| f[6] == 0.0 && f[7] == 0.0), "nothing anywhere else");
    }

    /// Six previews on six paths, each cut while the others still die away: the fifth to be cut
    /// finds all four slots busy, so the oldest, the quietest, is cut short for it, and nothing of
    /// it is moved onto the fifth's channels.
    #[test]
    fn with_every_tail_slot_busy_the_quietest_is_cut_short_not_moved() {
        let (ring, mut out) = (PreviewRing::with_frames(8192), PreviewOut::default());
        let mut buf = vec![0.0f32; 12 * 32];
        for first in [0, 2, 4, 6, 8, 10] {
            let turn = ring.begin(48_000, 0.0);
            ring.push(turn, &level(64, 0.8), 0);
            buf.fill(0.0);
            out.mix(&ring, &mut buf, 12, Aim { target: PreviewTarget::pair(first, 0, 1, false), main_gain: 1.0 });
        }
        // The sixth preview's first frame: where the fifth was cut and had no slot of its own.
        let frame = &buf[..12];
        assert_eq!(frame[0], 0.0, "{frame:?}: the oldest is cut short");
        assert!(frame[2] > 0.0 && frame[4] > 0.0 && frame[6] > 0.0, "{frame:?}: the others still die away");
        assert!((frame[8] - 0.8 * FADE).abs() < 1e-6, "{frame:?}: the fifth's tail is its own, with nothing of the oldest");
    }

    /// Paths can share device channels: two previews dying away on one channel and the next one
    /// there in opposite polarity are summed before the channel is held in range, so the tails
    /// are not clipped first.
    #[test]
    fn previews_on_shared_channels_are_summed_before_they_are_held_in_range() {
        let main = Aim { target: PreviewTarget::pair(0, 0, 1, false), main_gain: 1.0 };
        let over = Aim { target: PreviewTarget::pair(1, 0, 1, false), main_gain: 1.0 };
        let mono = Aim { target: PreviewTarget::pair(1, 0, 0, false), main_gain: 1.0 };
        let (ring, mut out) = (PreviewRing::with_frames(8192), PreviewOut::default());
        for (aim, v) in [(main, 0.8), (over, 0.8)] {
            let turn = ring.begin(48_000, 0.0);
            ring.push(turn, &level(64, v), 0);
            out.mix(&ring, &mut [0.0f32; 4], 4, aim);
        }
        let turn = ring.begin(48_000, 0.0);
        ring.push(turn, &level(64, -0.8), 0);
        let mut frame = [0.0f32; 4];
        out.mix(&ring, &mut frame, 4, mono);
        // Both tails on channel 2 (each just under 0.8), less the new preview's 0.8 there.
        assert!(frame[1] > 0.7 && frame[1] <= 1.0, "{frame:?}: the tails were clipped before the sum");
    }

    /// A thousand previews started and stopped as fast as they can be asked for, each with the
    /// path changed, the callback playing in between, now and then long enough to hear one: no
    /// panic, every sample a number in range, nothing left playing after the last Stop, and a
    /// preview after that plays whole where it is aimed.
    #[test]
    fn a_thousand_fast_starts_and_stops_leave_nothing_behind() {
        let (ring, mut out) = (Arc::new(PreviewRing::default()), PreviewOut::default());
        let aims = [
            Aim::FRONT,
            Aim { target: PreviewTarget::pair(2, 0, 1, false), main_gain: 0.5 },
            Aim { target: PreviewTarget::pair(5, 0, 0, false), main_gain: 1.0 },
        ];
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        let (mut started, mut refused, mut heard_some) = (0, 0, 0);
        let mut buf = vec![0.0f32; 8 * 256];
        for i in 0..1000 {
            // Near the end of the ramp, close to full scale.
            match start(&ring, 8_000, 0.9, ramp) {
                Ok(()) => started += 1,
                // Too many workers still giving up: the busy drive's answer, not a failure.
                Err(_) => refused += 1,
            }
            if i % 20 == 0 {
                // Now and then until some of it was written, so it is heard, dies away and moves.
                while ring.write.load(Ordering::Acquire) == ring.cut.load(Ordering::Acquire) && ring.status().is_some() {
                    assert!(std::time::Instant::now() < deadline, "nothing was ever written");
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
            }
            buf.fill(0.0);
            out.mix(&ring, &mut buf, 8, aims[i % 3]);
            assert!(buf.iter().all(|x| x.is_finite() && x.abs() <= 1.0), "{i}");
            heard_some += usize::from(buf.iter().any(|x| x.abs() > 0.5));
            if i % 2 == 0 {
                ring.stop();
            }
        }
        assert_eq!(started + refused, 1000);
        assert!(started > 0 && heard_some > 0, "{started} started, {heard_some} heard");
        ring.stop();
        while ring.workers.load(Ordering::Relaxed) > 0 {
            assert!(std::time::Instant::now() < deadline, "workers left running");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        // What died away is gone, then the output is left alone.
        out.mix(&ring, &mut vec![0.0; 8 * 4096], 8, Aim::FRONT);
        let mut quiet = vec![0.25f32; 8 * 64];
        out.mix(&ring, &mut quiet, 8, Aim::FRONT);
        assert!(quiet.iter().all(|x| *x == 0.25), "nothing left playing");
        assert_eq!(ring.status(), None);
        let _ = ring.take_error();
        start(&ring, 8_000, 0.0, ramp).unwrap();
        let phones = Aim { target: PreviewTarget::pair(2, 0, 1, false), main_gain: 1.0 };
        let mut heard = Vec::new();
        while heard.len() < 4_000 {
            assert!(std::time::Instant::now() < deadline, "the last preview never came");
            let ready = ring.write.load(Ordering::Acquire).wrapping_sub(ring.read.load(Ordering::Relaxed)).min(256);
            if ready == 0 {
                std::thread::sleep(std::time::Duration::from_millis(1));
                continue;
            }
            let mut buf = vec![0.0f32; 8 * ready];
            out.mix(&ring, &mut buf, 8, phones);
            assert!(buf.chunks(8).all(|f| f[0] == 0.0 && f[1] == 0.0 && f[3] == f[2]), "only where it is aimed, the same on both sides");
            heard.extend(buf.chunks(8).map(|f| f[2]));
        }
        assert_eq!(heard[0], 0.0, "from its start");
        assert!(heard.windows(2).all(|w| w[1] > w[0]), "the ramp whole");
    }

    /// A preview heard nowhere that is cut while four others still die away on four paths takes no
    /// tail slot from them: none of them is cut short.
    #[test]
    fn a_preview_heard_nowhere_takes_no_tail_slot() {
        let (ring, mut out) = (PreviewRing::with_frames(8192), PreviewOut::default());
        let silent = Aim { target: PreviewTarget::SILENT, main_gain: 1.0 };
        let mut frames = Vec::new();
        for aim in [0, 2, 4, 6]
            .map(|first| Aim { target: PreviewTarget::pair(first, 0, 1, false), main_gain: 1.0 })
            .into_iter()
            .chain([silent, Aim { target: PreviewTarget::pair(8, 0, 1, false), main_gain: 1.0 }])
        {
            let turn = ring.begin(48_000, 0.0);
            ring.push(turn, &level(64, 0.8), 0);
            let mut buf = vec![0.0f32; 10 * 32];
            out.mix(&ring, &mut buf, 10, aim);
            frames.extend(buf.as_chunks::<10>().0.iter().copied());
        }
        for pair in [0, 2, 4, 6] {
            let side: Vec<f32> = frames.iter().map(|f| f[pair]).collect();
            assert!(side.windows(2).all(|w| w[0] - w[1] < 0.05), "channel {pair} cut short: {side:?}");
        }
    }

    /// A preview heard nowhere is never heard by surprise when a path is chosen: not as a burst of
    /// its last frame when its audio ran out at the end of a buffer, and not at full level when
    /// it was waiting for more audio meanwhile.
    #[test]
    fn a_path_chosen_for_a_preview_heard_nowhere_never_starts_with_a_step() {
        let silent = Aim { target: PreviewTarget::SILENT, main_gain: 1.0 };
        let phones = Aim { target: PreviewTarget::pair(2, 0, 1, false), main_gain: 1.0 };
        // Its audio ends on the buffer's last frame.
        let (ring, mut out) = (PreviewRing::with_frames(8192), PreviewOut::default());
        let turn = ring.begin(48_000, 0.0);
        ring.push(turn, &level(32, 0.8), 0);
        out.mix(&ring, &mut vec![0.0; 4 * 32], 4, silent);
        let mut buf = vec![0.0f32; 4 * 64];
        out.mix(&ring, &mut buf, 4, phones);
        assert!(buf.iter().all(|x| *x == 0.0), "{:?}: a burst of what was never heard", &buf[..8]);
        // It runs dry, a path is chosen while it waits, then its audio comes.
        let (ring, mut out) = (PreviewRing::with_frames(8192), PreviewOut::default());
        let turn = ring.begin(48_000, 0.0);
        ring.push(turn, &level(32, 0.8), 0);
        out.mix(&ring, &mut vec![0.0; 4 * 64], 4, silent);
        out.mix(&ring, &mut vec![0.0; 4 * 64], 4, phones);
        out.mix(&ring, &mut vec![0.0; 4 * 64], 4, phones);
        ring.push(turn, &level(4096, 0.8), 0);
        let mut buf = vec![0.0f32; 4 * 2048];
        out.mix(&ring, &mut buf, 4, phones);
        let side: Vec<f32> = buf.chunks(4).map(|f| f[2]).collect();
        assert!(side[0] < 0.05 && side.windows(2).all(|w| (w[1] - w[0]).abs() < 0.05), "{:?}: it fades in", &side[..4]);
        assert!((side[2047] - 0.8).abs() < 1e-3);
        assert!(buf.chunks(4).all(|f| f[0] == 0.0 && f[1] == 0.0 && f[3] == f[2]), "on its path only");
        // It runs dry in the middle of fading in, long enough for what died away to go, then comes.
        let (ring, mut out) = (PreviewRing::with_frames(8192), PreviewOut::default());
        let turn = ring.begin(48_000, 0.0);
        ring.push(turn, &level(64, 0.8), 0);
        out.mix(&ring, &mut vec![0.0; 4 * 32], 4, silent);
        let mut heard = vec![0.0f32; 4 * 64];
        out.mix(&ring, &mut heard, 4, phones);
        for _ in 0..30 {
            out.mix(&ring, &mut vec![0.0; 4 * 64], 4, phones);
        }
        ring.push(turn, &level(4096, 0.8), 0);
        // Its 32 frames left before the gap, rising; then what dies away of them.
        let before: Vec<f32> = heard.chunks(4).take(32).map(|f| f[2]).collect();
        assert!(before.windows(2).all(|w| w[1] > w[0]) && before[0] < 0.05, "{before:?}: it was fading in");
        let mut buf = vec![0.0f32; 4 * 2048];
        out.mix(&ring, &mut buf, 4, phones);
        let after: Vec<f32> = buf.chunks(4).map(|f| f[2]).collect();
        // It goes on from about where it was, not at full level and not from nothing again.
        let reached = *before.last().unwrap();
        assert!((after[0] - reached).abs() < 0.05, "{:?} after {reached}: back at full level, or from nothing", &after[..4]);
        assert!(after.windows(2).all(|w| w[1] >= w[0] && w[1] - w[0] < 0.05), "it goes on rising without a step");
        assert!((after[2047] - 0.8).abs() < 1e-3, "{}: it gets there", after[2047]);
    }

    /// A preview begun while the callback reads: until its cut has moved, nothing of the ring is
    /// played, on either path. The one under way, being ended, dies away where it played; a stopped
    /// one doesn't come back; and the next buffer takes the new one on its own path.
    #[test]
    fn a_preview_being_begun_plays_nothing_of_the_ring_on_either_path() {
        let phones = Aim { target: PreviewTarget::pair(2, 0, 1, false), main_gain: 1.0 };
        // An old preview not heard yet: the callback stands at its cut.
        let (ring, mut out) = (PreviewRing::with_frames(8192), PreviewOut::default());
        let turn = ring.begin(48_000, 0.0);
        ring.push(turn, &level(4096, 0.8), 0);
        ring.begin_halfway();
        let mut buf = vec![0.0f32; 4 * 64];
        out.mix(&ring, &mut buf, 4, phones);
        assert!(buf.iter().all(|x| *x == 0.0), "{:?}: the old preview heard while being ended", &buf[..8]);
        assert_eq!(ring.read.load(Ordering::Relaxed), 0, "nothing of the ring read");
        // One heard, then stopped, then another begun: what was heard dies away where it played.
        let (ring, mut out) = (PreviewRing::with_frames(8192), PreviewOut::default());
        let turn = ring.begin(48_000, 0.0);
        ring.push(turn, &level(4096, 0.8), 0);
        out.mix(&ring, &mut vec![0.0; 4 * 64], 4, Aim::FRONT);
        ring.stop();
        ring.begin_halfway();
        let mut buf = vec![0.0f32; 4 * 64];
        out.mix(&ring, &mut buf, 4, phones);
        let side: Vec<f32> = buf.chunks(4).map(|f| f[0]).collect();
        assert!((side[0] - 0.8 * FADE).abs() < 1e-3 && side.windows(2).all(|w| w[1] <= w[0]), "{side:?}: it doesn't die away");
        assert!(buf.chunks(4).all(|f| f[2] == 0.0 && f[3] == 0.0), "nothing on the new path");
        assert_eq!(ring.read.load(Ordering::Relaxed), 64, "nothing more of the ring read");
        // The begin done, the next buffer takes the new preview on its own path, fresh.
        let next = ring.begin_rest();
        ring.push(next, &level(256, 0.5), 0);
        let mut buf = vec![0.0f32; 4 * 64];
        out.mix(&ring, &mut buf, 4, phones);
        assert!(buf.chunks(4).all(|f| f[2] == 0.5 && f[3] == 0.5), "{:?}: the new one on its path at its level", &buf[..8]);
        assert!(buf.chunks(4).map(|f| f[0]).collect::<Vec<_>>().windows(2).all(|w| w[1] <= w[0]), "only the tail on the old path");
    }

    #[test]
    fn a_preview_cut_off_where_all_of_it_was_played_fades_too() {
        let (ring, mut out) = (PreviewRing::with_frames(1024), PreviewOut::default());
        let turn = ring.begin(48_000, 0.0);
        ring.push(turn, &level(100, 0.8), 0);
        out.mix(&ring, &mut [0.0; 200], 2, Aim::FRONT);
        let next = ring.begin(48_000, 0.0);
        ring.push(next, &level(500, 0.0), 0);
        let mut buf = [0.0f32; 1000];
        out.mix(&ring, &mut buf, 2, Aim::FRONT);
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
        out.mix(&ring, &mut [0.0; 2], 2, Aim::FRONT);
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
        out.mix(&ring, &mut [0.0; 32], 1, Aim::FRONT);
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
        out.mix(&ring, &mut buf, 2, Aim::FRONT);
        assert!((buf[20_000] - 0.354).abs() < 0.01 && buf[20_000] == buf[20_001], "{}", buf[20_000]);
        assert!(buf.iter().all(|x| x.is_finite()));
        out.mix(&ring, &mut vec![0.0; 24_000], 2, Aim::FRONT);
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
            out.mix(ring, &mut buf, 2, Aim::FRONT);
            heard.extend(buf.chunks(2).map(|f| f[0]));
            assert!(std::time::Instant::now() < deadline, "only {} frames came", heard.len());
        }
        heard
    }

    #[test]
    fn a_preview_plays_from_where_it_is_asked_to() {
        let (ring, mut out) = (Arc::new(PreviewRing::default()), PreviewOut::default());
        out.mix(&ring, &mut [0.0; 2], 2, Aim::FRONT);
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
        out.mix(&ring, &mut [0.0; 2], 2, Aim::FRONT);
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
        out.mix(&ring, &mut [0.0; 2], 2, Aim::FRONT);
        let turn = ring.begin(48_000, 0.0);
        ring.push(turn, &level(8192, 0.5), 0);
        out.mix(&ring, &mut [0.0; 128], 2, Aim::FRONT);
        ring.set(0.0, false);
        let mut buf = vec![0.0f32; 8192];
        out.mix(&ring, &mut buf, 2, Aim::FRONT);
        assert!(buf[0] > 0.45 && buf.chunks(2).map(|f| f[0]).collect::<Vec<_>>().windows(2).all(|w| w[0] - w[1] < 0.01), "no jump");
        assert!(buf[8191] < 1e-3, "{}", buf[8191]);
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
        out.mix(&ring, &mut buf, 2, Aim::FRONT);
        assert!(buf.iter().all(|x| x.is_finite()) && buf[4095] == 0.0);
        let turn = ring.begin(48_000, 0.0);
        ring.push(turn, &sides, 0);
        let mut buf = vec![0.0f32; 4096];
        out.mix(&ring, &mut buf, 2, Aim::FRONT);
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
        out.mix(&ring, &mut [0.0; 2], 2, Aim::FRONT);
        let turn = ring.begin(48_000, 0.0);
        let sine: Vec<f32> = (0..8192).map(|i| 2.0 * (i as f32 * 0.05).sin()).collect();
        ring.push(turn, &[sine.clone(), sine.clone()], 0);
        let mut buf = vec![0.0f32; 16_384];
        out.mix(&ring, &mut buf, 2, Aim::FRONT);
        let worst = buf.chunks(2).zip(&sine).map(|(f, x)| (f[0] - 0.25 * x).abs()).fold(0.0, f32::max);
        assert!(worst < 0.001, "off by up to {worst}");
    }
}
