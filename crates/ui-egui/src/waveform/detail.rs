//! Finer waveform detail for audio played from disk.
//!
//! A streamed source keeps one (min, max) per [`soundcraft_mix::OVERVIEW_FRAMES`] frames in memory,
//! too coarse once a point covers fewer frames than a few of those. Zoomed in further, the part of
//! the file on screen is read again on a background thread, as short runs or, closer still, as its
//! samples, and the overview is drawn until it is there. What was read stays in memory up to
//! [`LIMIT`], the parts shown longest ago going first.

use craft_audio::peaks::Peaks;
use soundcraft_mix::{OVERVIEW_FRAMES, StreamedAudio};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

/// Frames a part of the file on screen is looked up by: each is drawn from one [`Chunk`].
pub(super) const BLOCK: u64 = 1 << 15;
/// Frames summed up by one run of [`Level::Runs`].
const RUN: usize = 32;
/// Frames a chunk holds past its end, so the full window of a column starting in it uses one chunk.
const GUARD: u64 = 1024;
const WIDE_GUARD: u64 = (crate::waveform_appearance::MAX_PEAK_WINDOW_PIXELS * crate::waveform_appearance::peak_smoothing::WIDE_WINDOW_END) as u64 + 1;
/// Most bytes of detail kept in memory.
const LIMIT: usize = 128 << 20;
/// How long the reading thread waits before it looks again whether playback is still reading.
const PLAYBACK_WAIT: std::time::Duration = std::time::Duration::from_millis(4);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Level {
    /// (min, max) and power per [`RUN`] frames.
    Runs,
    Samples,
}

impl Level {
    /// The detail a waveform of `spp` frames per point needs, or `None` where the overview will
    /// do: each point covers at least two of the runs it is drawn from.
    pub(super) fn at(spp: f64) -> Option<Level> {
        if spp >= 2.0 * OVERVIEW_FRAMES as f64 {
            None
        } else if spp >= 2.0 * RUN as f64 {
            Some(Level::Runs)
        } else {
            Some(Level::Samples)
        }
    }

    /// [`BLOCK`]s one chunk covers.
    fn blocks(self) -> u64 {
        match self {
            Level::Runs => 4,
            Level::Samples => 1,
        }
    }

    fn other(self) -> Level {
        match self {
            Level::Runs => Level::Samples,
            Level::Samples => Level::Runs,
        }
    }

    /// Bytes a chunk of `frames` frames takes.
    fn bytes(self, frames: u64, channels: usize) -> usize {
        let frames = usize::try_from(frames).unwrap_or(usize::MAX);
        let one = match self {
            Level::Runs => frames.div_ceil(RUN).saturating_mul(size_of::<(f32, f32)>() + size_of::<f32>()),
            // The peaks take 16 bytes for each 32 samples, and a third of that for the coarser levels.
            Level::Samples => frames.saturating_mul(size_of::<f32>()).saturating_add(frames.saturating_mul(2) / 3),
        };
        one.saturating_mul(channels)
    }
}

/// One channel of a [`Chunk`].
pub(super) enum Lane {
    Runs { ranges: Vec<(f32, f32)>, power: Vec<f32> },
    Samples { samples: Vec<f32>, peaks: Peaks },
}

/// A part of a file, read in detail.
pub(super) struct Chunk {
    /// The file's frame the chunk starts at.
    pub(super) start: u64,
    frames: u64,
    lanes: Vec<Lane>,
}

impl Chunk {
    fn read(st: &StreamedAudio, level: Level, index: u64) -> Option<Chunk> {
        let (start, frames) = extent(st, level, index)?;
        let channels = st.decode_span(start, usize::try_from(frames).ok()?).ok()?;
        let lanes = channels
            .into_iter()
            .map(|samples| match level {
                Level::Runs => Lane::Runs {
                    ranges: samples
                        .chunks(RUN)
                        .map(|r| r.iter().fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), &v| (lo.min(v), hi.max(v))))
                        .collect(),
                    power: samples
                        .chunks(RUN)
                        .map(|r| (r.iter().map(|&v| f64::from(v) * f64::from(v)).sum::<f64>() / r.len() as f64) as f32)
                        .collect(),
                },
                Level::Samples => Lane::Samples { peaks: Peaks::build(&samples), samples },
            })
            .collect();
        Some(Chunk { start, frames, lanes })
    }

    /// The samples of channel `ch` from the chunk's start, when it holds samples.
    pub(super) fn samples(&self, ch: usize) -> Option<&[f32]> {
        match self.lanes.get(ch)? {
            Lane::Samples { samples, .. } => Some(samples),
            Lane::Runs { .. } => None,
        }
    }

    /// The (low, high) of channel `ch` in `cols` columns, the first from frame `start` of the file.
    pub(super) fn spans(&self, ch: usize, start: f64, cols: super::Columns, power: bool) -> Vec<Option<(f32, f32)>> {
        let start = start - self.start as f64;
        match self.lanes.get(ch) {
            None => vec![None; cols.count],
            Some(Lane::Runs { ranges, power: squares }) => {
                super::Runs { ranges, power: squares, len: RUN, frames: self.frames }.spans(start, cols, power)
            }
            Some(Lane::Samples { samples, peaks }) => super::sample_spans(samples, peaks, start, cols, power),
        }
    }
}

/// The first frame and the length of chunk `index`, with its guard; `None` past the end.
fn extent(st: &StreamedAudio, level: Level, index: u64) -> Option<(u64, u64)> {
    let len = level.blocks() * BLOCK;
    let start = index.checked_mul(len).filter(|&s| s < st.frames())?;
    let guard = match level {
        Level::Runs => WIDE_GUARD,
        Level::Samples => GUARD,
    };
    Some((start, (len + guard).min(st.frames() - start)))
}

/// The stream by its address, which [`Entry::stream`] keeps from being used again.
type Key = (usize, Level, u64);

enum Slot {
    Queued,
    Loading,
    Ready(Arc<Chunk>),
    /// The file could not be read: tried again once it has been off the screen.
    Failed,
}

struct Entry {
    stream: Weak<StreamedAudio>,
    slot: Slot,
    bytes: usize,
    /// The latest egui pass that drew it, or would have, or that wanted it for scrolling.
    seen: u64,
    /// The latest pass it was on the screen in, if any was.
    shown: Option<u64>,
    order: u64,
}

impl Entry {
    /// Just off the screen, for scrolling: read after everything on it, and first to make way. Wanted
    /// on the screen by one clip, it may be just off it for another, asked in either order.
    fn spare(&self, pass: u64) -> bool {
        self.shown.is_none_or(|shown| shown + 1 < pass)
    }
}

struct State {
    entries: HashMap<Key, Entry>,
    bytes: usize,
    limit: usize,
    pass: u64,
    order: u64,
    /// The reading thread runs; it ends when nothing is queued.
    running: bool,
}

impl Default for State {
    fn default() -> Self {
        State { entries: HashMap::new(), bytes: 0, limit: LIMIT, pass: 0, order: 0, running: false }
    }
}

impl State {
    fn remove(&mut self, key: &Key) {
        if let Some(e) = self.entries.remove(key) {
            self.bytes = self.bytes.saturating_sub(e.bytes);
        }
    }

    /// Lets go of the detail of files no session uses.
    fn sweep(&mut self) {
        let bytes = &mut self.bytes;
        self.entries.retain(|_, e| {
            let live = e.stream.strong_count() > 0;
            if !live {
                *bytes = bytes.saturating_sub(e.bytes);
            }
            live
        });
    }

    /// Makes room for `need` bytes, never dropping what the current pass or the one before it
    /// drew: detail that doesn't fit on the screen at once is not read over and over. What is just
    /// off the screen only makes way for what is on it, so not when `spare`.
    fn make_room(&mut self, need: usize, spare: bool) -> bool {
        while self.bytes.saturating_add(need) > self.limit {
            let old = |e: &Entry| e.seen + 1 < self.pass;
            let goes = |e: &Entry| !matches!(e.slot, Slot::Loading) && (old(e) || (!spare && e.spare(self.pass)));
            let Some(key) = self.entries.iter().filter(|(_, e)| goes(e)).min_by_key(|(_, e)| (!old(e), e.seen)).map(|(k, _)| *k) else {
                return false;
            };
            self.remove(&key);
        }
        true
    }

    /// Whether `need` bytes more for what is just off the screen leave half the room, or more, to what
    /// is on it. Counts what this pass or the one before it wanted: anything older makes way.
    fn room_to_spare(&self, need: usize) -> bool {
        let wanted: usize = self.entries.values().filter(|e| e.seen + 1 >= self.pass).map(|e| e.bytes).sum();
        wanted.saturating_add(need) <= self.limit / 2
    }

    /// The chunk when it has been read, marked as drawn in this pass.
    fn ready(&mut self, key: &Key) -> Option<Arc<Chunk>> {
        let e = self.entries.get_mut(key)?;
        let Slot::Ready(chunk) = &e.slot else { return None };
        (e.seen, e.shown) = (self.pass, Some(self.pass));
        Some(Arc::clone(chunk))
    }

    fn want(&mut self, st: &Arc<StreamedAudio>, level: Level, index: u64, spare: bool) {
        let Some((_, frames)) = extent(st, level, index) else { return };
        let key = (Arc::as_ptr(st) as usize, level, index);
        self.order += 1;
        if let Some(e) = self.entries.get_mut(&key) {
            if matches!(e.slot, Slot::Failed) && e.seen + 1 < self.pass {
                self.remove(&key);
            } else {
                e.seen = self.pass;
                if !spare {
                    e.shown = Some(self.pass);
                }
                return;
            }
        }
        let bytes = level.bytes(frames, st.channels());
        if (spare && !self.room_to_spare(bytes)) || !self.make_room(bytes, spare) {
            return;
        }
        self.bytes += bytes;
        let shown = (!spare).then_some(self.pass);
        self.entries.insert(key, Entry { stream: Arc::downgrade(st), slot: Slot::Queued, bytes, seen: self.pass, shown, order: self.order });
    }

    /// The next chunk to read. Those scrolled or zoomed away from since they were asked for are
    /// dropped unread.
    fn next(&mut self) -> Option<(Key, Arc<StreamedAudio>)> {
        let stale: Vec<Key> =
            self.entries.iter().filter(|(_, e)| matches!(e.slot, Slot::Queued) && e.seen + 1 < self.pass).map(|(k, _)| *k).collect();
        stale.iter().for_each(|k| self.remove(k));
        loop {
            let key = self
                .entries
                .iter()
                .filter(|(_, e)| matches!(e.slot, Slot::Queued))
                .min_by_key(|(_, e)| (e.spare(self.pass), e.order))
                .map(|(k, _)| *k)?;
            let e = self.entries.get_mut(&key)?;
            if let Some(st) = e.stream.upgrade() {
                e.slot = Slot::Loading;
                return Some((key, st));
            }
            self.remove(&key);
        }
    }

    fn finish(&mut self, key: &Key, chunk: Option<Chunk>) {
        let Some(e) = self.entries.get_mut(key) else { return };
        if let Some(chunk) = chunk {
            e.slot = Slot::Ready(Arc::new(chunk));
        } else {
            e.slot = Slot::Failed;
            self.bytes = self.bytes.saturating_sub(std::mem::take(&mut e.bytes));
        }
    }
}

/// The detail read so far, one per egui context.
#[derive(Clone, Default)]
struct Store(Arc<Mutex<State>>);

impl Store {
    fn of(ctx: &egui::Context) -> Store {
        ctx.data_mut(|d| d.get_temp_mut_or_default::<Store>(egui::Id::unique("waveform detail")).clone())
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Starts the reading thread when something is queued and it is not running.
    fn read(&self, ctx: &egui::Context) {
        {
            let mut state = self.state();
            if state.running || !state.entries.values().any(|e| matches!(e.slot, Slot::Queued)) {
                return;
            }
            state.running = true;
        }
        let (store, ctx, viewport) = (self.clone(), ctx.clone(), ctx.viewport_id());
        let work = move || {
            loop {
                // Playback comes first: a slow disk is left to it.
                while soundcraft_mix::playback_reading() {
                    std::thread::sleep(PLAYBACK_WAIT);
                }
                let next = {
                    let mut state = store.state();
                    let next = state.next();
                    state.running = next.is_some();
                    next
                };
                let Some((key, st)) = next else { return };
                let chunk = Chunk::read(&st, key.1, key.2);
                store.state().finish(&key, chunk);
                ctx.request_repaint_of(viewport);
            }
        };
        if let Err(e) = std::thread::Builder::new().name("waveform-detail".into()).spawn(work) {
            log::warn!("waveform detail: {e}");
            self.state().running = false;
        }
    }
}

/// Lets go of the detail of files no longer in use, such as a closed session's. Counts the pass too,
/// so what was asked for before isn't read once no take played from disk is on the screen.
pub(crate) fn sweep(ctx: &egui::Context) {
    let store = Store::of(ctx);
    let mut state = store.state();
    state.pass = ctx.cumulative_pass_nr();
    state.sweep();
}

/// The detail there is for a stretch of a file, by [`BLOCK`].
pub(super) struct Detail {
    first: u64,
    blocks: Vec<Option<Arc<Chunk>>>,
}

impl Detail {
    /// The detail read so far of frames `from..to` of `st` for a zoom of `spp` frames per point.
    /// What is missing is asked for, and a repaint follows once it has been read.
    pub(super) fn gather(ctx: &egui::Context, st: &Arc<StreamedAudio>, spp: f64, from: f64, to: f64) -> Detail {
        let none = Detail { first: 0, blocks: Vec::new() };
        let frames = st.frames();
        let store = Store::of(ctx);
        // Also when the overview is enough: what was asked for before zooming out isn't read any more.
        store.state().pass = ctx.cumulative_pass_nr();
        let Some(level) = Level::at(spp).filter(|_| to >= 0.0 && from < frames as f64) else { return none };
        let (first, last) = (from.max(0.0) as u64 / BLOCK, (to as u64).min(frames.saturating_sub(1)) / BLOCK);
        let id = Arc::as_ptr(st) as usize;
        let blocks = {
            let mut state = store.state();
            let (a, b) = (first / level.blocks(), last / level.blocks());
            (a..=b).for_each(|i| state.want(st, level, i, false));
            // Scrolling finds the next part read already.
            for i in [Some(b + 1), a.checked_sub(1)].into_iter().flatten() {
                state.want(st, level, i, true);
            }
            (first..=last)
                .map(|block| {
                    // Until it is there, the other level's detail is still finer than the overview.
                    [level, level.other()].into_iter().find_map(|l| state.ready(&(id, l, block / l.blocks())))
                })
                .collect()
        };
        store.read(ctx);
        Detail { first, blocks }
    }

    pub(super) fn block(&self, block: u64) -> Option<&Chunk> {
        self.blocks.get(usize::try_from(block.checked_sub(self.first)?).ok()?)?.as_deref()
    }
}

#[cfg(test)]
mod tests {
    use super::{BLOCK, Detail, Level, Slot, State, Store, extent};
    use soundcraft_mix::StreamedAudio;
    use std::sync::Arc;

    fn stream(blocks: u64) -> (Arc<soundcraft_model::SourceAudio>, Arc<StreamedAudio>) {
        let audio = soundcraft_mix::open_streamed_mono("t".as_ref(), 48_000, blocks * BLOCK, |_, n| Ok(vec![0.0; n]), None).unwrap();
        let st = soundcraft_mix::streamed(&audio).unwrap();
        (audio, st)
    }

    #[test]
    fn an_expanded_peak_window_fits_across_a_chunk_boundary() {
        let count = Level::Runs.blocks();
        let (_audio, st) = stream(count + 1);
        let (start, len) = extent(&st, Level::Runs, 0).unwrap();
        let boundary = count * BLOCK;
        for step in [128.0, 192.0, 256.0, 320.0, 384.0] {
            let window =
                crate::waveform_appearance::peak_smoothing::peak_window(step, step, crate::waveform_appearance::MAX_PEAK_WINDOW_PIXELS as f32);
            assert!(start + len >= boundary + window.ceil() as u64);
        }
        let (start, len) = extent(&st, Level::Runs, 1).unwrap();
        assert_eq!(start + len, st.frames());
    }

    /// Asks for `wanted` in a new pass, then reads all that is queued.
    fn pass(state: &mut State, st: &Arc<StreamedAudio>, wanted: std::ops::Range<u64>) -> Vec<u64> {
        state.pass += 1;
        wanted.for_each(|i| state.want(st, Level::Samples, i, false));
        let mut read = Vec::new();
        while let Some((key, st)) = state.next() {
            state.finish(&key, super::Chunk::read(&st, key.1, key.2));
            read.push(key.2);
        }
        read
    }

    #[test]
    fn detail_stays_within_its_limit_and_never_reads_the_screen_over_and_over() {
        let (_audio, st) = stream(40);
        let one = Level::Samples.bytes(extent(&st, Level::Samples, 0).unwrap().1, 1);
        let mut state = State { limit: one * 8, ..State::default() };
        assert_eq!(pass(&mut state, &st, 0..6).len(), 6);
        assert!(pass(&mut state, &st, 0..6).is_empty(), "what is there is not read again");
        // More on screen than fits: some of it is read, once.
        for _ in 0..3 {
            pass(&mut state, &st, 10..30);
            assert!(state.bytes <= state.limit);
        }
        assert_eq!(state.entries.len(), 8);
        assert!(pass(&mut state, &st, 10..30).is_empty(), "the parts on screen push each other out");
        // Scrolled on, the new part takes the room of the old one.
        pass(&mut state, &st, 34..34);
        assert_eq!(pass(&mut state, &st, 34..38), [34, 35, 36, 37]);
        assert!(state.bytes <= state.limit);
    }

    /// However much was looked at before.
    #[test]
    fn the_part_scrolled_to_next_is_read_ahead_once_the_memory_is_full() {
        let (_audio, st) = stream(60);
        let one = Level::Samples.bytes(extent(&st, Level::Samples, 0).unwrap().1, 1);
        let mut state = State { limit: one * 8, ..State::default() };
        for at in 0..20 {
            pass(&mut state, &st, at..at + 1);
        }
        for at in 30..50 {
            pass(&mut state, &st, at..at + 1);
            state.want(&st, Level::Samples, at + 1, true);
            assert_eq!(state.next().map(|(key, _)| key.2), Some(at + 1), "not read ahead");
            state.finish(&(Arc::as_ptr(&st) as usize, Level::Samples, at + 1), None);
            state.remove(&(Arc::as_ptr(&st) as usize, Level::Samples, at + 1));
            assert!(state.bytes <= state.limit);
        }
    }

    /// Clips ask one after another, so an earlier one's part off the screen may be there first. It
    /// may also be on the screen for a later clip.
    #[test]
    fn what_is_just_off_the_screen_makes_way_for_what_is_on_it() {
        let (_audio, st) = stream(40);
        let one = Level::Samples.bytes(extent(&st, Level::Samples, 0).unwrap().1, 1);
        let mut state = State { limit: one * 8, ..State::default() };
        let mut frame = |on: std::ops::Range<u64>| {
            state.pass += 1;
            for i in [20, 21, 22, 3] {
                state.want(&st, Level::Samples, i, true);
            }
            on.for_each(|i| state.want(&st, Level::Samples, i, false));
            let mut read = Vec::new();
            while let Some((key, st)) = state.next() {
                state.finish(&key, super::Chunk::read(&st, key.1, key.2));
                read.push(key.2);
            }
            read.sort_unstable();
            read
        };
        assert_eq!(frame(0..8), (0..8).collect::<Vec<_>>(), "all that is on the screen, and nothing else");
        for _ in 0..3 {
            assert!(frame(0..8).is_empty(), "read over and over");
        }
        // More on the screen than fits.
        frame(0..12);
        for _ in 0..3 {
            assert!(frame(0..12).is_empty(), "read over and over");
        }
    }

    #[test]
    fn detail_scrolled_away_from_is_dropped_unread_and_a_closed_file_lets_go_of_its_own() {
        let (audio, st) = stream(40);
        let mut state = State { pass: 1, ..State::default() };
        state.want(&st, Level::Samples, 0, false);
        state.pass = 5;
        assert_eq!(pass(&mut state, &st, 20..22), [20, 21]);
        // Gone from the registry once the worker has seen that its audio was dropped.
        drop((audio, st));
        let start = std::time::Instant::now();
        while !state.entries.is_empty() && start.elapsed().as_secs() < 20 {
            std::thread::sleep(std::time::Duration::from_millis(5));
            state.sweep();
        }
        assert!(state.entries.is_empty() && state.bytes == 0);
    }

    #[test]
    fn detail_zoomed_out_from_is_dropped_unread() {
        let (_audio, st) = stream(4);
        let ctx = egui::Context::default();
        let store = Store::of(&ctx);
        {
            let mut state = store.state();
            state.pass = ctx.cumulative_pass_nr();
            state.want(&st, Level::Samples, 0, false);
        }
        let frames = st.frames() as f64;
        for _ in 0..3 {
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                Detail::gather(ui.ctx(), &st, 10_000.0, 0.0, frames);
            });
            out.textures_delta.clear();
        }
        assert!(store.state().next().is_none(), "the overview is shown, so nothing is read");
    }

    #[test]
    fn a_part_that_could_not_be_read_is_tried_again_once_it_has_been_off_the_screen() {
        let (_audio, st) = stream(4);
        let mut state = State { pass: 1, ..State::default() };
        state.want(&st, Level::Samples, 0, false);
        let (key, _) = state.next().unwrap();
        state.finish(&key, None);
        assert_eq!(state.bytes, 0);
        assert!(pass(&mut state, &st, 0..1).is_empty(), "read again on every pass");
        pass(&mut state, &st, 2..3);
        assert_eq!(pass(&mut state, &st, 0..1), [0]);
        assert!(matches!(state.entries[&key].slot, Slot::Ready(_)));
    }
}
