use crate::overview::{self, Keep, Kept, Overview, OverviewStore};
use craft_audio::peak_file::PeakLevels;
use craft_audio::{AudioBuffer, CodecId, Container, DecodeOptions, Decoder};
use soundcraft_model::SourceAudio;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering, fence};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError, RwLock, RwLockReadGuard, TryLockError, Weak};

/// Frames per block a streamed source is read and cached in.
pub const STREAM_BLOCK: usize = 1 << 15;
/// Most blocks one streamed source keeps in memory.
pub const STREAM_CACHE_BLOCKS: usize = 32;
/// Frames summed up by one (min, max) pair of a streamed source's [`StreamedAudio::overview`].
pub const OVERVIEW_FRAMES: usize = 256;
/// Wider PCM recordings must be decoded in memory.
pub const MAX_STREAM_CHANNELS: u16 = 64;
/// The smallest and largest [`stream_cache_limit`], in bytes.
pub const STREAM_CACHE_MIN: u64 = 128 << 20;
pub const STREAM_CACHE_MAX: u64 = 64 << 30;
/// [`stream_cache_default`] on a computer that doesn't say how much memory it has.
const STREAM_CACHE_DEFAULT: u64 = 1 << 30;
/// A wanted block ranked no further than this plays now or next, or will once playback starts or
/// loops: it is read whatever the limit says ([`StreamedAudio::wanted_ranked`]).
const ESSENTIAL: u64 = 3;
/// How much worse a cached block of read-ahead must rank than a missing one to make room for it.
/// Streams that take turns at nearly the same rank don't push each other's blocks out.
const DISPLACE: u64 = 4;
/// How long a block an offline read used is kept from read-ahead: a bounce comes back to its
/// block for every mixer block. The blocks its clips are in stay for that long whatever else needs
/// room ([`Used::rendered`]).
const OFFLINE_HOLD: std::time::Duration = std::time::Duration::from_millis(250);
/// The longest the worker leaves a block alone after it could not be read. Room is made before a
/// read, so trying at every pass would keep pushing out what other streams read. The first try
/// again comes at the next pass and each later one after twice as long, so a drive that only
/// stumbled plays on at once.
const RETRY_AFTER: std::time::Duration = std::time::Duration::from_millis(250);
/// Worker passes between two looks at whether the caches are over the limit.
const TRIM_PASSES: u32 = 64;
/// Mixer blocks after which a stream that no clip asked for any more has stopped playing.
const STALE_ROUNDS: u64 = 1024;
const AHEAD: u64 = 6;
const CUED: u64 = 2;
/// Blocks the worker reads from one file before it goes to the next, when that many are missing.
/// On a hard disk going to another file takes longer than reading a block.
const RUN: u64 = 4;
/// Playback positions read ahead of in one render round: one per clip of the source that plays
/// (or starts) in the block being rendered. A source played by more clips at once than this
/// reads ahead for the first ones only.
const HINTS: usize = 8;
/// Times [`StreamedAudio::playing`] looks again when the audio thread went on meanwhile.
const HINT_TRIES: usize = 4;
/// Cue positions kept cached at once: two clips on one source can cue different places at a loop
/// start.
const CUES: usize = 2;
/// Blocks shared by the playback hints of one round: each hint reads its block, the one behind
/// and up to [`AHEAD`] ahead, fewer when more clips play the source at once.
const HINT_BUDGET: usize = STREAM_CACHE_BLOCKS - CUES * (CUED as usize + 1);
const _: () = assert!(HINTS * 3 <= HINT_BUDGET);
const IDLE: u64 = u64::MAX;
const WORKER_PERIOD: std::time::Duration = std::time::Duration::from_millis(4);
/// How long [`cue_streams`] reads cued blocks on the calling thread before it leaves the rest to
/// the worker: every stream's first cued block is read whatever it takes.
const CUE_READ_BUDGET: std::time::Duration = std::time::Duration::from_millis(20);
/// Times the audio thread tries the two views of a stream's cache before it plays silence. It never
/// waits: a try is one look at a lock and a fence, and all of them failing takes about 0.2 µs. The
/// first one nearly always works.
const VIEW_TRIES: usize = 32;

type Block = Arc<Vec<Vec<f32>>>;

fn block_bytes(block: &Block) -> u64 {
    block.iter().map(|c| (c.len() * size_of::<f32>()) as u64).sum()
}

/// The memory every streamed source's cache shares, in bytes. Only the threads that read files
/// ask it for room; the audio thread stores [`round`](Self::round) and nothing else.
struct Budget {
    limit: AtomicU64,
    used: AtomicU64,
    /// Orders the blocks of every cache by when they were last wanted.
    clock: AtomicU64,
    /// The mixer block the audio thread last asked for read-ahead in.
    round: AtomicU64,
}

static BUDGET: LazyLock<Arc<Budget>> = LazyLock::new(|| Arc::new(Budget::new(stream_cache_default())));

/// Memory taken from a [`Budget`] for a block before it is read, so that threads reading at the
/// same time don't all take the same room. Given back unless the block is cached.
struct Room<'a> {
    budget: &'a Budget,
    bytes: u64,
}

impl Room<'_> {
    /// The block was cached and holds `bytes`: they stay taken until it is evicted.
    fn keep(mut self, bytes: u64) {
        self.budget.used.fetch_add(bytes.wrapping_sub(self.bytes), Ordering::Relaxed);
        self.bytes = 0;
    }
}

impl Drop for Room<'_> {
    fn drop(&mut self) {
        self.budget.used.fetch_sub(self.bytes, Ordering::Relaxed);
    }
}

impl Budget {
    fn new(limit: u64) -> Self {
        Self { limit: AtomicU64::new(limit), used: AtomicU64::new(0), clock: AtomicU64::new(0), round: AtomicU64::new(0) }
    }

    fn tick(&self) -> u64 {
        self.clock.fetch_add(1, Ordering::Relaxed)
    }

    /// Takes `bytes` for a block wanted with `rank` ([`StreamedAudio::wanted_ranked`]), evicting
    /// what may make room for it. `None` when that is not enough, unless the block is
    /// [`ESSENTIAL`].
    fn take(self: &Arc<Self>, bytes: u64, rank: u64) -> Option<Room<'_>> {
        let limit = self.limit.load(Ordering::Relaxed);
        let fits = |used: u64| used.checked_add(bytes).filter(|&n| n <= limit);
        // Another thread may take the room just made.
        for _ in 0..3 {
            if self.used.try_update(Ordering::Relaxed, Ordering::Relaxed, fits).is_ok() {
                return Some(Room { budget: self, bytes });
            }
            if !self.evict_for(bytes, rank) {
                break;
            }
        }
        if self.used.try_update(Ordering::Relaxed, Ordering::Relaxed, fits).is_err() {
            return (rank <= ESSENTIAL).then(|| self.take_anyway(bytes));
        }
        Some(Room { budget: self, bytes })
    }

    /// Takes `bytes` whether they fit or not.
    fn take_anyway(&self, bytes: u64) -> Room<'_> {
        self.used.fetch_add(bytes, Ordering::Relaxed);
        Room { budget: self, bytes }
    }

    /// Evicts blocks until `bytes` more fit: first the ones nothing wants, unused for longest
    /// first, then read-ahead that is less urgent than `rank`, the least urgent first, and
    /// for an [`ESSENTIAL`] block also what offline reads used within [`OFFLINE_HOLD`]. What plays
    /// now or next stays, and so do the blocks offline reads are in: the last one read of each
    /// stream, and one for every clip of the latest two mixer blocks. Read-ahead evicts nothing
    /// unless that makes the room it needs, or it would push blocks out only for them to be read again.
    /// False when nothing was evicted.
    fn evict_for(self: &Arc<Self>, bytes: u64, rank: u64) -> bool {
        let limit = self.limit.load(Ordering::Relaxed);
        let over = |freed: u64, target: u64| self.used.load(Ordering::Relaxed).saturating_add(bytes).saturating_sub(freed) > target;
        let streams: Vec<Arc<StreamedAudio>> = STREAMS
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|(_, st)| Arc::ptr_eq(&st.budget, self))
            .map(|(_, st)| Arc::clone(st))
            .collect();
        let now = std::time::Instant::now();
        // (0 unwanted, 1 read-ahead or 2 offline; order within that; stream; block; bytes)
        let mut held: Vec<(u8, u64, usize, u64, u64)> = Vec::new();
        for (n, st) in streams.iter().enumerate() {
            if lock(&st.cache).blocks.is_empty() {
                continue;
            }
            let want = st.wanted_ranked();
            let cache = lock(&st.cache);
            let offline = |by: Option<Used>| by.is_some_and(|by| now.saturating_duration_since(by.at) < OFFLINE_HOLD);
            let reading = cache.blocks.iter().filter(|b| offline(b.3)).max_by_key(|b| b.3.map(|by| by.at)).map(|b| b.0);
            let rounds: Vec<Round> = cache.blocks.iter().filter_map(|b| b.3?.rendered).collect();
            // Another thread's bounce counts its own rounds.
            let rendering = |by: Option<Used>| {
                by.and_then(|by| by.rendered).is_some_and(|(who, n)| !rounds.iter().any(|r| r.0 == who && r.1 > n.saturating_add(1)))
            };
            for (idx, block, used, by) in &cache.blocks {
                let (class, order) = match want.iter().find(|w| w.1 == *idx).map(|w| w.0) {
                    _ if reading == Some(*idx) || offline(*by) && rendering(*by) => continue,
                    Some(w) if w <= ESSENTIAL => continue,
                    _ if offline(*by) => (2, *used),
                    Some(w) => (1, u64::MAX - w),
                    None => (0, *used),
                };
                if rank > ESSENTIAL && (class == 2 || class == 1 && u64::MAX - order < rank + DISPLACE) {
                    continue;
                }
                held.push((class, order, n, *idx, block_bytes(block)));
            }
        }
        if rank > ESSENTIAL && over(held.iter().map(|h| h.4).sum(), limit) {
            return false;
        }
        held.sort_unstable();
        // Some room is made in advance, so a full cache isn't searched again for every block.
        let spare = limit - limit / 16;
        let mut freed = 0;
        let mut out: Vec<Vec<u64>> = vec![Vec::new(); streams.len()];
        for (class, _, n, idx, size) in held {
            if !over(freed, if class == 0 { spare } else { limit }) {
                break;
            }
            freed += size;
            if let Some(out) = out.get_mut(n) {
                out.push(idx);
            }
        }
        let mut evicted = false;
        for (st, idxs) in streams.iter().zip(out).filter(|(_, idxs)| !idxs.is_empty()) {
            evicted |= st.evict(&idxs, now);
        }
        evicted
    }

    /// Evicts what is over the limit: it was lowered, or blocks that had to be read passed it.
    fn trim(self: &Arc<Self>) {
        if self.used.load(Ordering::Relaxed) > self.limit.load(Ordering::Relaxed) {
            self.evict_for(0, 0);
        }
    }
}

/// The [`stream_cache_limit`] nobody chose: it goes by how much memory this computer has, and
/// stays the same while the app runs. Not for the audio thread.
pub fn stream_cache_default() -> u64 {
    static DEFAULT: LazyLock<u64> = LazyLock::new(|| installed_memory().map_or(STREAM_CACHE_DEFAULT, default_for));
    *DEFAULT
}

/// The memory this computer has, in bytes, or what a Linux cgroup (a container, a systemd scope)
/// lets the app use of it.
fn installed_memory() -> Option<u64> {
    use sysinfo::{MemoryRefreshKind, ProcessRefreshKind, ProcessesToUpdate, RefreshKind, System};
    let mut system = System::new_with_specifics(RefreshKind::nothing().with_memory(MemoryRefreshKind::nothing().with_ram())).ok()?;
    let total = system.total_memory();
    // The limits on the app's own cgroup and those above it, else the one at the root it sees,
    // which is a container's when its own path can't be followed.
    let own = sysinfo::get_current_pid().ok().and_then(|pid| {
        system.refresh_processes_specifics(ProcessesToUpdate::Some(&[pid]), false, ProcessRefreshKind::nothing());
        system.process(pid)?.cgroup_limits()
    });
    let total = own.or_else(|| system.cgroup_limits()).map(|c| c.total_memory).filter(|&c| c > 0).map_or(total, |c| c.min(total));
    (total > 0).then_some(total)
}

/// An eighth of `memory`, as the nearest size *Setup › Playback Engine* offers: systems report a
/// bit less than what is built in. That leaves the rest to plugins, instruments and other apps.
fn default_for(memory: u64) -> u64 {
    let part = memory / 8;
    (28..=35).map(|n| 1u64 << n).min_by_key(|size| size.abs_diff(part)).unwrap_or(STREAM_CACHE_DEFAULT)
}

/// The memory files played from disk may keep decoded, all together, in bytes.
pub fn stream_cache_limit() -> u64 {
    BUDGET.limit.load(Ordering::Relaxed)
}

/// The memory they keep now, in bytes. It passes the limit only while the blocks that play or
/// are bounced at this moment need more.
pub fn stream_cache_used() -> u64 {
    BUDGET.used.load(Ordering::Relaxed)
}

/// Sets [`stream_cache_limit`], within [`STREAM_CACHE_MIN`] and [`STREAM_CACHE_MAX`], and drops
/// what no longer fits. Not for the audio thread.
pub fn set_stream_cache_limit(bytes: u64) {
    BUDGET.limit.store(bytes.clamp(STREAM_CACHE_MIN, STREAM_CACHE_MAX), Ordering::Relaxed);
    BUDGET.trim();
}

/// A mixer block: the thread that renders it, and its count there ([`next_render_round`]).
type Round = (u64, u64);

/// When an offline read last used a block.
#[derive(Clone, Copy)]
struct Used {
    at: std::time::Instant,
    /// The mixer block in which a clip was left in this block: the next one goes on there.
    rendered: Option<Round>,
}

#[derive(Default)]
struct Cache {
    /// Block number, block, when it was last wanted ([`Budget::tick`]) and by which offline read it
    /// was last used.
    blocks: Vec<(u64, Block, u64, Option<Used>)>,
}

impl Cache {
    fn find(&self, idx: u64) -> Option<usize> {
        self.blocks.iter().position(|b| b.0 == idx)
    }

    fn touch(&mut self, at: usize, tick: u64) {
        if let Some(b) = self.blocks.get_mut(at) {
            b.2 = tick;
        }
    }

    /// Takes out the least recently wanted block that is not `kept`.
    fn evict(&mut self, kept: impl Fn(u64) -> bool) -> Option<Block> {
        let oldest = self.blocks.iter().enumerate().filter(|(_, b)| !kept(b.0)).min_by_key(|(_, b)| b.2).map(|(i, _)| i)?;
        Some(self.blocks.swap_remove(oldest).1)
    }
}

type View = RwLock<Vec<(u64, Block)>>;

type MonoRead = Box<dyn Fn(u64, usize) -> Result<Vec<f32>, String> + Send + Sync>;

enum Backing {
    Audio { file: Arc<dyn craft_audio::ByteSource + Send + Sync>, ext: Option<String> },
    Mono(MonoRead),
}

/// A PCM file played from disk: blocks are read on demand into a bounded cache, and a worker
/// thread reads ahead of what the audio thread plays, so the audio thread never waits on a file.
pub struct StreamedAudio {
    path: PathBuf,
    /// The file as opened when the take was registered. Every read (playback blocks, whole-file
    /// and span decodes) goes through this handle with positional reads, so a file replaced at the
    /// same path later does not mix its audio with what plays.
    backing: Backing,
    rate: u32,
    channels: usize,
    frames: u64,
    reader: Mutex<Option<Decoder<'static>>>,
    budget: Arc<Budget>,
    /// The blocks read, with their recency. Only the worker and offline reads use it; the audio
    /// thread reads [`view`](Self::view) instead.
    cache: Mutex<Cache>,
    /// Two copies of the cached blocks for the audio thread. Whoever changes `cache` (never the
    /// audio thread) publishes the change into one copy, turns the front to it, then updates the
    /// other: one copy is always readable, so a busy cache never plays as silence.
    view: [View; 2],
    front: AtomicUsize,
    /// Frames the clips of the latest two render rounds play from, each with the round it was
    /// written in ([`StreamedAudio::hint`]): odd rounds write one half and even rounds the other,
    /// so the last whole round stays readable while the next is written.
    hints: [[(AtomicU64, AtomicU64); HINTS]; 2],
    /// Count of render rounds seen, and the mixer block ([`next_render_round`]) of the latest one.
    round: AtomicU64,
    round_block: AtomicU64,
    /// Slots taken this round by clips that play, from the first slot up, and by clips about to
    /// start, from the last slot down.
    next_hint: AtomicUsize,
    next_upcoming: AtomicUsize,
    cues: [AtomicU64; CUES],
    next_cue: AtomicUsize,
    /// Held by a test to keep the worker off this stream; the worker holds it while it prefetches.
    #[cfg(test)]
    gate: Mutex<()>,
    misses: AtomicU64,
    failed: AtomicU64,
    background_failed: AtomicU64,
    /// Blocks whose background read failed and that no read has stored since, so the worker's retry
    /// of one bad block is counted once. Held only briefly, never across a read.
    background_failing: Mutex<std::collections::BTreeSet<u64>>,
    /// [`prime_streams`] couldn't read it since playback started, and leaves it to the worker.
    prime_failed: AtomicBool,
    whole_reads: AtomicU64,
    playback_error: AtomicBool,
    /// The blocks the worker could not read, when it last tried each, and how long it waits before
    /// it tries that one again ([`RETRY_AFTER`]); the others are read meanwhile. The audio thread never
    /// looks at it.
    read_failed: Mutex<Vec<(u64, std::time::Instant, std::time::Duration)>>,
    overview: Overview,
    overview_loaded: bool,
}

impl Drop for StreamedAudio {
    fn drop(&mut self) {
        let held = lock(&self.cache).blocks.iter().map(|b| block_bytes(&b.1)).sum();
        self.budget.used.fetch_sub(held, Ordering::Relaxed);
    }
}

impl std::fmt::Debug for StreamedAudio {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StreamedAudio")
            .field("path", &self.path)
            .field("channels", &self.channels)
            .field("frames", &self.frames)
            .finish_non_exhaustive()
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl StreamedAudio {
    /// Frames per channel.
    pub fn frames(&self) -> u64 {
        self.frames
    }

    pub fn channels(&self) -> usize {
        self.channels
    }

    /// The file the audio is read from.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Per channel, the (min, max) of each run of [`OVERVIEW_FRAMES`] frames.
    pub fn overview(&self) -> &[Vec<(f32, f32)>] {
        &self.overview.peaks
    }

    /// Whether the overview was loaded from a file ([`OverviewStore`]) or summed up while the take
    /// was recorded ([`RecordedOverview`](crate::RecordedOverview)), instead of built by reading
    /// the whole take.
    pub fn overview_loaded(&self) -> bool {
        self.overview_loaded
    }

    /// Per channel, the mean square of each run of the [`overview`](Self::overview), for a
    /// power (RMS) waveform.
    pub fn power(&self) -> &[Vec<f32>] {
        &self.overview.power
    }

    /// Bytes of decoded samples the cache and its views hold now.
    pub fn cached_bytes(&self) -> usize {
        let size = |b: &Block| b.iter().map(|c| c.len() * size_of::<f32>()).sum::<usize>();
        let cache = lock(&self.cache);
        let mut held: Vec<(*const Vec<Vec<f32>>, usize)> = cache.blocks.iter().map(|(_, b, ..)| (Arc::as_ptr(b), size(b))).collect();
        for view in &self.view {
            for (_, b) in view.read().unwrap_or_else(PoisonError::into_inner).iter() {
                if !held.iter().any(|h| h.0 == Arc::as_ptr(b)) {
                    held.push((Arc::as_ptr(b), size(b)));
                }
            }
        }
        held.iter().map(|h| h.1).sum()
    }

    /// Bytes the overview holds.
    pub fn overview_bytes(&self) -> usize {
        self.overview.peaks.iter().map(|c| c.len() * size_of::<(f32, f32)>()).sum::<usize>()
            + self.overview.power.iter().map(|c| c.len() * size_of::<f32>()).sum::<usize>()
    }

    /// Samples the audio thread wanted before they were read: each played as silence.
    pub fn misses(&self) -> u64 {
        self.misses.load(Ordering::Relaxed)
    }

    /// Counts a sample played as silence, on this stream and for [`disk_trouble`].
    fn miss(&self) {
        self.misses.fetch_add(1, Ordering::Relaxed);
        STREAM_MISSES.fetch_add(1, Ordering::Relaxed);
    }

    /// A background read failed since this stream opened. Cache misses alone do not set this.
    pub fn playback_error(&self) -> bool {
        self.playback_error.load(Ordering::Relaxed)
    }

    pub fn read_failures(&self) -> u64 {
        self.failed.load(Ordering::Relaxed)
    }

    /// Background (read-ahead) block reads that failed since this stream opened. A block that
    /// stays unreadable is counted once, not on each retry, until it reads successfully again.
    /// Not part of [`read_failures`](Self::read_failures), which exports charge.
    pub fn background_failures(&self) -> u64 {
        self.background_failed.load(Ordering::Relaxed)
    }

    /// Times the whole file was decoded into memory ([`decode_whole`](Self::decode_whole)).
    pub fn whole_reads(&self) -> u64 {
        self.whole_reads.load(Ordering::Relaxed)
    }

    fn open_decoder(&self) -> Result<Decoder<'static>, String> {
        let Backing::Audio { file, ext } = &self.backing else { return Err("not a decoder-backed stream".into()) };
        Decoder::open(Arc::clone(file), ext.as_deref(), &DecodeOptions::default()).map_err(|e| e.to_string())
    }

    /// Reads block `idx` from the file and caches it in `room`.
    fn read_block(&self, idx: u64, room: Room<'_>) -> Option<Block> {
        let start = idx.checked_mul(STREAM_BLOCK as u64).filter(|&s| s < self.frames)?;
        let len = usize::try_from((self.frames - start).min(STREAM_BLOCK as u64)).ok()?;
        if let Backing::Mono(read) = &self.backing {
            let b = Arc::new(vec![read(start, len).ok().filter(|b| b.len() == len)?]);
            self.store(idx, Arc::clone(&b), room);
            return Some(b);
        }
        let mut reader = lock(&self.reader);
        // Whoever held the decoder meanwhile may have read this very block, and cached it before letting go.
        if let Some(b) = self.cached(idx) {
            return Some(b);
        }
        if reader.is_none() {
            *reader = self.open_decoder().ok();
        }
        let dec = reader.as_mut()?;
        let read = read_frames(dec, start, len, self.channels);
        if read.is_none() {
            *reader = None;
        }
        let b = Arc::new(read?);
        self.store(idx, Arc::clone(&b), room);
        Some(b)
    }

    fn cached(&self, idx: u64) -> Option<Block> {
        let mut cache = lock(&self.cache);
        let at = cache.find(idx)?;
        cache.touch(at, self.budget.tick());
        cache.blocks.get(at).map(|b| Arc::clone(&b.1))
    }

    /// Caches `block`, evicting the least recently wanted blocks when full, and publishes the
    /// change to the audio thread. An evicted block is dropped here once neither view holds it, so
    /// the audio thread never frees one. [`ESSENTIAL`] blocks stay, also when there are more of them
    /// than the cache holds for the moment after a jump: evicting one would only have it read again.
    fn store(&self, idx: u64, block: Block, room: Room<'_>) {
        // A block that is read now is no longer failing, whoever read it (the worker, a cue or an
        // offline read): a later failure of it is a new one.
        lock(&self.background_failing).remove(&idx);
        // Whoever read it, the block can be read again: a wait from an earlier failure is over.
        lock(&self.read_failed).retain(|f| f.0 != idx);
        let mut cache = lock(&self.cache);
        if let Some(at) = cache.find(idx) {
            cache.touch(at, self.budget.tick());
            return;
        }
        if cache.blocks.len() >= STREAM_CACHE_BLOCKS {
            let essential: Vec<u64> = self.wanted_ranked().into_iter().filter(|w| w.0 <= ESSENTIAL).map(|w| w.1).collect();
            let mut evicted = Vec::new();
            while cache.blocks.len() >= STREAM_CACHE_BLOCKS
                && let Some(block) = cache.evict(|idx| essential.contains(&idx))
            {
                evicted.push(block);
            }
            self.budget.used.fetch_sub(evicted.iter().map(block_bytes).sum(), Ordering::Relaxed);
            self.publish(&cache);
            drop(evicted);
        }
        room.keep(block_bytes(&block));
        cache.blocks.push((idx, block, self.budget.tick(), None));
        self.publish(&cache);
    }

    /// Drops the blocks `idxs` from the cache, as [`store`](Self::store) drops the one it evicts,
    /// except those that became [`ESSENTIAL`] or that an offline read used since they were `chosen`:
    /// a cue that found its block cached doesn't read it, and a bounce would read it again at once.
    /// False when none was left to drop.
    fn evict(&self, idxs: &[u64], chosen: std::time::Instant) -> bool {
        let mut cache = lock(&self.cache);
        let want = self.wanted_ranked();
        let essential = |idx: u64| want.iter().any(|w| w.1 == idx && w.0 <= ESSENTIAL);
        let out = |b: &(u64, Block, u64, Option<Used>)| idxs.contains(&b.0) && b.3.is_none_or(|by| by.at < chosen) && !essential(b.0);
        let (out, keep): (Vec<_>, Vec<_>) = std::mem::take(&mut cache.blocks).into_iter().partition(out);
        cache.blocks = keep;
        if out.is_empty() {
            return false;
        }
        self.budget.used.fetch_sub(out.iter().map(|b| block_bytes(&b.1)).sum(), Ordering::Relaxed);
        self.publish(&cache);
        true
    }

    /// Other streams play and no clip has asked for this one for [`STALE_ROUNDS`].
    fn stopped(&self) -> bool {
        self.round_block.load(Ordering::Relaxed).abs_diff(self.budget.round.load(Ordering::Relaxed)) > STALE_ROUNDS
    }

    /// The bytes block `idx` takes.
    fn size_of_block(&self, idx: u64) -> u64 {
        let frames = self.frames.saturating_sub(idx.saturating_mul(STREAM_BLOCK as u64)).min(STREAM_BLOCK as u64);
        frames * self.channels as u64 * size_of::<f32>() as u64
    }

    /// Copies `cache` into the back view, turns the front to it, then copies it into the other.
    /// Callers hold the `cache` lock, so one publisher runs at a time, and it writes only the view
    /// that is not at the front, after letting go of the one it turned to.
    fn publish(&self, cache: &Cache) {
        let front = self.front.load(Ordering::Acquire) & 1;
        for (n, slot) in [1 - front, front].into_iter().enumerate() {
            let Some(view) = self.view.get(slot) else { continue };
            // Pairs with the fence in `reader`: a reader that finds this view busy sees the other one free.
            fence(Ordering::SeqCst);
            {
                let mut v = view.write().unwrap_or_else(PoisonError::into_inner);
                v.clear();
                v.extend(cache.blocks.iter().map(|(i, b, ..)| (*i, Arc::clone(b))));
            }
            if n == 0 {
                self.front.store(slot, Ordering::Release);
            }
        }
    }

    fn try_view(&self, slot: usize) -> Option<RwLockReadGuard<'_, Vec<(u64, Block)>>> {
        match self.view.get(slot)?.try_read() {
            Ok(v) => Some(v),
            Err(TryLockError::Poisoned(p)) => Some(p.into_inner()),
            Err(TryLockError::WouldBlock) => None,
        }
    }

    /// Block `idx` for an offline read, which waits for it.
    fn load(&self, idx: u64) -> Option<Block> {
        let block = self.load_with(idx, |bytes| self.budget.take(bytes, 0))?;
        if let Some(b) = lock(&self.cache).blocks.iter_mut().find(|b| b.0 == idx) {
            b.3 = Some(Used { at: std::time::Instant::now(), rendered: b.3.and_then(|by| by.rendered) });
        }
        Some(block)
    }

    /// An offline read of a clip ends in block `idx` in the mixer block being rendered.
    fn left_in(&self, idx: u64) {
        if let Some(by) = lock(&self.cache).blocks.iter_mut().find(|b| b.0 == idx).and_then(|b| b.3.as_mut()) {
            by.rendered = Some(RENDER_ROUND.get());
        }
    }

    /// Block `idx`, read if it isn't cached and `room` finds room for its bytes.
    fn load_with<'a>(&'a self, idx: u64, room: impl FnOnce(u64) -> Option<Room<'a>>) -> Option<Block> {
        if let Some(b) = self.cached(idx) {
            return Some(b);
        }
        let room = room(self.size_of_block(idx))?;
        self.read_block(idx, room)
    }

    /// Asks the worker to read ahead from `frame` for a clip of the mixer block being rendered
    /// ([`next_render_round`]). The first hint of a new block starts a new round, so every clip of
    /// one block keeps its own slot (up to [`HINTS`]) instead of overwriting the others. A clip
    /// that plays (`playing`) takes a slot from the first one up, before any clip about to start,
    /// which only takes a slot from the last one down while one is free: a playing clip is never
    /// left without read-ahead by clips that have not started. Only the audio thread writes, and
    /// [`hand_over`] before the audio thread has the stream.
    fn hint(&self, frame: u64, playing: bool) {
        let block = render_round();
        self.budget.round.store(block, Ordering::Relaxed);
        let mut round = self.round.load(Ordering::Relaxed);
        if self.round_block.swap(block, Ordering::Relaxed) != block || round == 0 {
            round += 1;
            self.next_hint.store(0, Ordering::Relaxed);
            self.next_upcoming.store(0, Ordering::Relaxed);
            self.round.store(round, Ordering::Release);
        }
        let slot = if playing {
            self.next_hint.fetch_add(1, Ordering::Relaxed)
        } else {
            let from_end = self.next_upcoming.fetch_add(1, Ordering::Relaxed);
            match HINTS.checked_sub(from_end + 1) {
                Some(slot) if slot >= self.next_hint.load(Ordering::Relaxed) => slot,
                _ => return,
            }
        };
        if let Some((h, r)) = self.hints.get((round & 1) as usize).and_then(|half| half.get(slot)) {
            h.store(frame, Ordering::Release);
            r.store(round, Ordering::Release);
        }
    }

    /// The playback hints of the latest round, which may still be being written, and of the whole
    /// round before it: a frame that plays is never missing, or its block could be evicted.
    fn playing(&self) -> Vec<u64> {
        let mut frames = Vec::with_capacity(4 * HINTS);
        for _ in 0..HINT_TRIES {
            let round = self.round.load(Ordering::Acquire);
            // The older half first: if the next round is already overwriting it, `round` was whole
            // before that, and its half is read after.
            let halves = if round & 1 == 0 { [1, 0] } else { [0, 1] };
            for (h, r) in halves.iter().filter_map(|&n: &usize| self.hints.get(n)).flatten() {
                let r = r.load(Ordering::Acquire);
                let frame = h.load(Ordering::Acquire);
                if r > 0 && r + 1 >= round && frame != IDLE {
                    frames.push(frame);
                }
            }
            // One more round may have begun. After two, the half of `round` may have been
            // overwritten too.
            if self.round.load(Ordering::Acquire) <= round + 1 {
                break;
            }
        }
        frames
    }

    /// The blocks to keep cached, the most urgent first: each playing clip's block and the ones
    /// after it, nearest first across clips (a playing block before a cued one as near), then the
    /// block behind each playing clip. Each with its rank: up to [`ESSENTIAL`] for a playing or
    /// cued block and the next one. A stream that stopped playing wants only its cued blocks.
    fn wanted_ranked(&self) -> Vec<(u64, u64)> {
        let blocks = self.frames.div_ceil(STREAM_BLOCK as u64);
        // Both rounds name a clip, mostly in the same block.
        let mut playing: Vec<u64> = self.playing().into_iter().map(|f| f / STREAM_BLOCK as u64).collect();
        playing.sort_unstable();
        playing.dedup();
        let per_hint = (AHEAD as usize).min((HINT_BUDGET / playing.len().max(1)).saturating_sub(2)).max(1) as u64;
        let stopped = self.stopped();
        let mut ranked: Vec<(u64, u64)> = Vec::with_capacity(STREAM_CACHE_BLOCKS * 2);
        for &at in playing.iter().filter(|_| !stopped) {
            ranked.extend((0..=per_hint).map(|k| (2 * k, at.saturating_add(k))));
            ranked.extend(at.checked_sub(1).map(|b| (2 * (AHEAD + 1), b)));
        }
        for frame in self.cues.iter().map(|h| h.load(Ordering::Relaxed)).filter(|&f| f != IDLE) {
            let at = frame / STREAM_BLOCK as u64;
            ranked.extend((0..=CUED).map(|k| (2 * k + 1, at.saturating_add(k))));
        }
        ranked.sort_by_key(|r| r.0);
        let mut want = Vec::with_capacity(STREAM_CACHE_BLOCKS);
        for (rank, idx) in ranked {
            // After a jump the clips' old places and their new ones are essential for one round.
            let room = rank <= ESSENTIAL || want.len() < STREAM_CACHE_BLOCKS;
            if idx < blocks && room && !want.iter().any(|w: &(u64, u64)| w.1 == idx) {
                want.push((rank, idx));
            }
        }
        want
    }

    #[cfg(test)]
    fn wanted(&self) -> Vec<u64> {
        self.wanted_ranked().into_iter().map(|w| w.1).collect()
    }

    /// The blocks that could not be read a moment ago and are not to be tried again yet.
    fn waiting_blocks(&self) -> Vec<u64> {
        let mut failed = lock(&self.read_failed);
        // One not tried for a while isn't wanted any more: it starts over when it is.
        failed.retain(|(_, at, _)| at.elapsed() < 4 * RETRY_AFTER);
        failed.iter().filter(|(_, at, wait)| at.elapsed() < *wait).map(|f| f.0).collect()
    }

    fn note_failed(&self, idx: u64) {
        let mut failed = lock(&self.read_failed);
        let now = std::time::Instant::now();
        match failed.iter_mut().find(|f| f.0 == idx) {
            Some(f) => *f = (idx, now, (f.2 * 2).min(RETRY_AFTER)),
            None => failed.push((idx, now, WORKER_PERIOD)),
        }
    }

    /// The most urgent wanted block that is not cached and not in `tried`, with its rank. After a
    /// block of rank and size `no_room` found no room, only a more urgent or a smaller one.
    /// Marks the wanted blocks that are cached as just used, so the cache evicts the others first.
    fn next_missing(&self, tried: &[u64], no_room: Option<(u64, u64)>) -> Option<(u64, u64)> {
        let want = self.wanted_ranked();
        let may_fit = |rank, idx| no_room.is_none_or(|(r, size)| rank < r || self.size_of_block(idx) < size);
        let mut cache = lock(&self.cache);
        let mut missing = None;
        for &(rank, idx) in want.iter().rev() {
            match cache.find(idx) {
                Some(at) => cache.touch(at, self.budget.tick()),
                None if may_fit(rank, idx) && !tried.contains(&idx) => missing = Some((rank, idx)),
                None => {}
            }
        }
        missing
    }

    /// The rank of block `idx`, when it is wanted and not cached.
    fn missing_rank(&self, idx: u64) -> Option<u64> {
        let (rank, _) = self.wanted_ranked().into_iter().find(|w| w.1 == idx)?;
        lock(&self.cache).find(idx).is_none().then_some(rank)
    }

    /// Keeps the blocks from `frame` cached while the stream plays elsewhere: where playback
    /// starts, or a loop starts again. Takes the next free of [`CUES`] slots unless the block is
    /// cued already; false when it is, or every slot is taken. [`cue_streams`] clears the slots
    /// before a new round, and reads the cued blocks. [`prime_streams`] takes one for a stream that
    /// has none in this round.
    fn cue(&self, frame: u64) -> bool {
        let at = frame / STREAM_BLOCK as u64;
        let cued = |h: &AtomicU64| {
            let f = h.load(Ordering::Relaxed);
            f != IDLE && f / STREAM_BLOCK as u64 == at
        };
        if self.cues.iter().any(cued) {
            return false;
        }
        let slot = self.next_cue.fetch_add(1, Ordering::Relaxed);
        self.cues.get(slot).is_some_and(|h| {
            h.store(frame, Ordering::Relaxed);
            true
        })
    }

    fn reader(&self, live: bool) -> Reader<'_> {
        if live {
            // A publisher writes one view at a time, and the other is at the front by then: a
            // view busy being written means the other one is readable.
            let front = self.front.load(Ordering::Acquire);
            for n in 0..VIEW_TRIES {
                if n > 0 {
                    // Without this a processor may look at the views in any order, and all the tries at
                    // one moment (as on ARM). With it, each try sees at least what the publisher did
                    // before the last one failed.
                    fence(Ordering::SeqCst);
                }
                let slot = (front + n) & 1;
                if let Some(view) = self.try_view(slot) {
                    return Reader::Live { st: self, view, slot, last: usize::MAX };
                }
            }
            Reader::Busy(self)
        } else {
            Reader::Blocking { st: self, cur: None }
        }
    }

    /// The whole file decoded into memory.
    pub fn decode_whole(&self) -> Result<AudioBuffer, String> {
        self.whole_reads.fetch_add(1, Ordering::Relaxed);
        let len = usize::try_from(self.frames).map_err(|e| e.to_string())?;
        Ok(AudioBuffer { sample_rate: self.rate, channels: self.decode_span(0, len)? })
    }

    /// The whole file from the start, a block at a time: `f` gets each block (every channel) in
    /// turn, so no more than a block is held at once. Stops at the first error `f` gives.
    pub fn for_each_block(&self, f: &mut dyn FnMut(&[Vec<f32>]) -> Result<(), String>) -> Result<(), String> {
        if let Backing::Mono(read) = &self.backing {
            let mut at = 0u64;
            while at < self.frames {
                let n = (self.frames - at).min(STREAM_BLOCK as u64) as usize;
                let samples = read(at, n)?;
                if samples.len() != n {
                    return Err("incomplete mono recording".into());
                }
                f(&[samples])?;
                at += n as u64;
            }
            return Ok(());
        }
        let mut dec = self.open_decoder().map_err(|e| format!("{}: could not be read: {e}", self.path.display()))?;
        let mut left = self.frames;
        while left > 0 {
            let Some(b) = dec.next_block().map_err(|e| format!("{}: could not be read: {e}", self.path.display()))? else { break };
            if b.channels.len() != self.channels {
                return Err(format!("{}: could not be read", self.path.display()));
            }
            let take = usize::try_from(left).unwrap_or(usize::MAX).min(b.frames());
            if take == b.frames() {
                f(&b.channels)?;
            } else {
                let part: Vec<Vec<f32>> = b.channels.iter().map(|c| c[..take.min(c.len())].to_vec()).collect();
                f(&part)?;
            }
            left -= take as u64;
        }
        if left > 0 {
            return Err(format!("{}: could not be read", self.path.display()));
        }
        Ok(())
    }

    /// `len` frames from `start`, read from the file.
    pub fn decode_span(&self, start: u64, len: usize) -> Result<Vec<Vec<f32>>, String> {
        let start = start.min(self.frames);
        let len = len.min(usize::try_from(self.frames - start).unwrap_or(usize::MAX));
        if let Backing::Mono(read) = &self.backing {
            let samples = read(start, len)?;
            if samples.len() != len {
                return Err("incomplete mono recording".into());
            }
            return Ok(vec![samples]);
        }
        let mut dec = self.open_decoder()?;
        read_frames(&mut dec, start, len, self.channels).ok_or_else(|| format!("{}: could not be read", self.path.display()))
    }
}

fn read_frames(dec: &mut Decoder<'static>, start: u64, len: usize, channels: usize) -> Option<Vec<Vec<f32>>> {
    if dec.seek(start).ok()? != start {
        return None;
    }
    let mut out: Vec<Vec<f32>> = (0..channels).map(|_| Vec::with_capacity(len)).collect();
    let mut have = 0;
    while have < len {
        let Some(b) = dec.next_block().ok()? else { break };
        let take = b.frames().min(len - have);
        for (o, c) in out.iter_mut().zip(b.channels.iter()) {
            o.extend_from_slice(c.get(..take).unwrap_or(c));
        }
        have += take;
    }
    (have == len && out.iter().all(|c| c.len() == len)).then_some(out)
}

enum Reader<'a> {
    Live { st: &'a StreamedAudio, view: RwLockReadGuard<'a, Vec<(u64, Block)>>, slot: usize, last: usize },
    Busy(&'a StreamedAudio),
    Blocking { st: &'a StreamedAudio, cur: Option<(u64, Option<Block>)> },
}

impl Reader<'_> {
    fn at(&mut self, ch: usize, x: i64) -> f32 {
        let Ok(x) = u64::try_from(x) else { return 0.0 };
        let idx = x / STREAM_BLOCK as u64;
        let off = (x % STREAM_BLOCK as u64) as usize;
        let sample = |b: &Block| b.get(ch).and_then(|c| c.get(off)).copied().unwrap_or(0.0);
        match self {
            Reader::Live { st, view, slot, last } => {
                if x >= st.frames {
                    return 0.0;
                }
                if view.get(*last).is_none_or(|b| b.0 != idx) {
                    let mut found = view.iter().position(|b| b.0 == idx);
                    // Reading the view behind the front: the block may have been published since.
                    let front = st.front.load(Ordering::Acquire);
                    if found.is_none()
                        && front != *slot
                        && let Some(newer) = st.try_view(front)
                    {
                        *view = newer;
                        *slot = front;
                        found = view.iter().position(|b| b.0 == idx);
                    }
                    match found {
                        Some(at) => *last = at,
                        None => {
                            st.miss();
                            return 0.0;
                        }
                    }
                }
                view.get(*last).map_or(0.0, |b| sample(&b.1))
            }
            Reader::Busy(st) => {
                if x < st.frames {
                    st.miss();
                }
                0.0
            }
            Reader::Blocking { st, cur } => {
                if x >= st.frames {
                    return 0.0;
                }
                if cur.as_ref().is_none_or(|c| c.0 != idx) {
                    let b = st.load(idx);
                    if b.is_none() {
                        st.failed.fetch_add(1, Ordering::Relaxed);
                        crate::track_bounce::failed_read();
                        STREAM_FAILURES.fetch_add(1, Ordering::Relaxed);
                    }
                    *cur = Some((idx, b));
                }
                cur.as_ref().and_then(|c| c.1.as_ref()).map_or(0.0, sample)
            }
        }
    }
}

type Streams = Vec<(Weak<SourceAudio>, Arc<StreamedAudio>)>;

static STREAMS: RwLock<Streams> = RwLock::new(Vec::new());
static WORKER: Mutex<bool> = Mutex::new(false);

#[cfg(test)]
thread_local! {
    static TEST_NO_WORKER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static TEST_BUDGET: std::cell::RefCell<Option<Arc<Budget>>> = const { std::cell::RefCell::new(None) };
}

/// The budget of the streams opened and read ahead of on this thread: [`BUDGET`], unless a test
/// gave them another.
fn this_budget() -> Arc<Budget> {
    #[cfg(test)]
    if let Some(own) = TEST_BUDGET.with_borrow(Clone::clone) {
        return own;
    }
    Arc::clone(&BUDGET)
}

fn ensure_worker() -> bool {
    #[cfg(test)]
    if TEST_NO_WORKER.with(std::cell::Cell::get) {
        return false;
    }
    let mut started = lock(&WORKER);
    if !*started {
        *started = std::thread::Builder::new().name("soundcraft-stream".into()).spawn(worker).is_ok();
    }
    *started
}

fn reap(registry: &RwLock<Streams>) {
    // The audio thread's `try_read` fails while a writer holds or waits for the lock, so the
    // write lock is taken only when a source was dropped.
    let dead = |streams: &Streams| streams.iter().any(|(w, _)| w.strong_count() == 0);
    if !dead(&registry.read().unwrap_or_else(PoisonError::into_inner)) {
        return;
    }
    let gone = {
        let mut streams = registry.write().unwrap_or_else(PoisonError::into_inner);
        let (live, gone): (Streams, Streams) = std::mem::take(&mut *streams).into_iter().partition(|(w, _)| w.strong_count() > 0);
        *streams = live;
        gone
    };
    drop(gone);
}

/// Blocks that offline reads of the streamed sources in `s` could not get from their files.
pub fn read_failures(s: &soundcraft_model::Session) -> u64 {
    read_failures_in(s, None)
}

/// [`read_failures`] of the sources of the clips that play in `range` only (all clips for
/// `None`), so a failed read of another clip (an export running at the same time) is not
/// counted against a render of `range`.
pub fn read_failures_in(s: &soundcraft_model::Session, range: Option<soundcraft_time::Range>) -> u64 {
    sources_in(s, range).into_iter().filter_map(|id| s.pool.get(id)).filter_map(|a| streamed(a)).map(|st| st.read_failures()).sum()
}

/// Errors on the sources read by a single track's offline render.
pub fn track_read_failures(s: &soundcraft_model::Session, track: soundcraft_model::TrackId, range: soundcraft_time::Range) -> u64 {
    let Some(track) = s.track(track) else { return 0 };
    let sources: std::collections::BTreeSet<_> =
        track.clips().iter().filter(|clip| !clip.muted && clip.range().overlaps(&range)).filter_map(soundcraft_model::Clip::source).collect();
    sources.into_iter().filter_map(|id| s.pool.get(id)).filter_map(|a| streamed(a)).map(|st| st.read_failures()).sum()
}

/// The read failures of each streamed source in `s` so far, for [`read_failures_since`].
pub fn read_failures_by_source(s: &soundcraft_model::Session) -> Vec<(soundcraft_model::SourceId, u64)> {
    sources_in(s, None).into_iter().filter_map(|id| Some((id, streamed(s.pool.get(id)?)?.read_failures()))).collect()
}

/// The read failures since `before` ([`read_failures_by_source`]) of the sources of the clips
/// that play in `range`. Unlike comparing two [`read_failures_in`] counts, the span may grow
/// between the two calls: a source it takes in later is compared with its own earlier count.
pub fn read_failures_since(s: &soundcraft_model::Session, range: soundcraft_time::Range, before: &[(soundcraft_model::SourceId, u64)]) -> u64 {
    sources_in(s, Some(range))
        .into_iter()
        .filter_map(|id| {
            let now = streamed(s.pool.get(id)?)?.read_failures();
            let then = before.iter().find(|(b, _)| *b == id).map_or(0, |(_, n)| *n);
            Some(now.saturating_sub(then))
        })
        .sum()
}

fn sources_in(s: &soundcraft_model::Session, range: Option<soundcraft_time::Range>) -> std::collections::BTreeSet<soundcraft_model::SourceId> {
    s.tracks
        .iter()
        .flat_map(|t| {
            let clips = t.clips().iter().filter(|c| range.is_none_or(|r| c.range().overlaps(&r)));
            clips.filter_map(soundcraft_model::Clip::source).chain(crate::frozen_source(s, t))
        })
        .collect()
}

fn is_stub(audio: &SourceAudio) -> bool {
    !audio.buffer.channels.is_empty() && audio.buffer.channels.iter().all(Vec::is_empty)
}

fn find(streams: &Streams, audio: &SourceAudio) -> Option<Arc<StreamedAudio>> {
    streams.iter().find(|(w, _)| std::ptr::eq(w.as_ptr(), audio) && w.strong_count() > 0).map(|(_, s)| Arc::clone(s))
}

/// The disk stream behind `audio`, when it is played from its file rather than from memory.
pub fn streamed(audio: &SourceAudio) -> Option<Arc<StreamedAudio>> {
    if !is_stub(audio) {
        return None;
    }
    find(&STREAMS.read().unwrap_or_else(PoisonError::into_inner), audio)
}

/// Frames per channel of `audio`, streamed or in memory.
pub fn source_frames(audio: &SourceAudio) -> usize {
    match streamed(audio) {
        Some(st) => usize::try_from(st.frames()).unwrap_or(usize::MAX),
        None => audio.frames(),
    }
}

/// `audio` with all of its samples in memory: the same audio when it is, else its file decoded
/// whole. For edits and exports that need every sample at once.
pub fn whole(audio: &Arc<SourceAudio>) -> Result<Arc<SourceAudio>, String> {
    match streamed(audio) {
        Some(st) => st.decode_whole().map(|b| Arc::new(SourceAudio::new(b))),
        None => Ok(Arc::clone(audio)),
    }
}

/// `len` frames of every channel of `audio` from frame `start`, shorter at the end of the audio.
pub fn source_span(audio: &SourceAudio, start: usize, len: usize) -> Result<Vec<Vec<f32>>, String> {
    match streamed(audio) {
        Some(st) => st.decode_span(start as u64, len),
        None => Ok(audio.buffer.channels.iter().map(|c| c.iter().skip(start).take(len).copied().collect()).collect()),
    }
}

/// Gives `to`, a copy of `from` in another file, the blocks playback wants of `from` that are read
/// already, and the places cued and played. Playback that moves from one to the other goes on without
/// waiting for the disk. Does nothing unless both play from disk and have the same length. Call it
/// before the audio thread has `to`.
pub fn hand_over(from: &SourceAudio, to: &SourceAudio) {
    let (Some(old), Some(new)) = (streamed(from), streamed(to)) else { return };
    if (old.frames, old.channels, old.rate) != (new.frames, new.channels, new.rate) || Arc::ptr_eq(&old, &new) {
        return;
    }
    for (was, now) in old.cues.iter().zip(&new.cues) {
        now.store(was.load(Ordering::Relaxed), Ordering::Relaxed);
    }
    new.next_cue.store(old.next_cue.load(Ordering::Relaxed), Ordering::Relaxed);
    // The playback hints too: until the audio thread asks for `new` itself, what plays stays cached
    // in it as in `old`, also when the cache is full.
    let round = old.round.load(Ordering::Acquire);
    for ((frame, at), (to_frame, to_at)) in old.hints.iter().flatten().zip(new.hints.iter().flatten()) {
        let at = at.load(Ordering::Acquire);
        to_frame.store(frame.load(Ordering::Acquire), Ordering::Release);
        to_at.store(at, Ordering::Release);
    }
    new.round.store(round, Ordering::Release);
    new.round_block.store(old.round_block.load(Ordering::Relaxed), Ordering::Relaxed);
    // Least urgent first, so the most urgent blocks get the newest ticks in `new`.
    for (_, idx) in old.wanted_ranked().into_iter().rev() {
        // The samples are shared, not copied: the cache of `from` goes when nothing plays it.
        // Each cache counts its own entries so evicting or dropping either stream stays exact.
        if let Some(block) = old.cached(idx) {
            let room = new.budget.take_anyway(block_bytes(&block));
            new.store(idx, block, room);
        }
    }
}

/// Cues the stream of every audio clip that plays within a few seconds of each of `positions`
/// ([`StreamedAudio::cue`]), the first position first: called before playback starts, with
/// where it starts and where a loop starts again. Then reads the cued blocks on this thread,
/// every stream's first block before any stream's next one, for up to [`CUE_READ_BUDGET`]; the
/// worker reads the rest, the most urgent first.
pub fn cue_streams(s: &soundcraft_model::Session, positions: &[soundcraft_time::Samples]) {
    // The registry is let go of before any file is read: a registry writer waiting meanwhile
    // would keep the audio thread from every stream.
    let cued: Vec<(Arc<StreamedAudio>, u64)> = {
        let Ok(streams) = STREAMS.read() else { return };
        if streams.is_empty() {
            return;
        }
        // A new round replaces the cues of the last one.
        for (_, st) in streams.iter() {
            st.cues.iter().for_each(|h| h.store(IDLE, Ordering::Relaxed));
            st.next_cue.store(0, Ordering::Relaxed);
            st.prime_failed.store(false, Ordering::Relaxed);
        }
        // (place, about to start, stream, frame) for every clip near each place.
        let mut near: Vec<(usize, bool, Arc<StreamedAudio>, u64)> = Vec::new();
        for (n, &pos) in positions.iter().enumerate() {
            for t in &s.tracks {
                // A frozen track plays its render from the start of the timeline, and none of its clips.
                if let Some(st) = crate::frozen_source(s, t).and_then(|id| s.pool.get(id)).filter(|a| is_stub(a)).and_then(|a| find(&streams, a)) {
                    near.push((n, false, st, pos.max(0) as u64));
                    if !t.mixer.record_arm && !t.mixer.input_monitor {
                        continue;
                    }
                }
                for c in t.clips() {
                    let soundcraft_model::ClipContent::Audio { source, offset } = c.content else { continue };
                    if pos >= c.end() || c.start > pos.saturating_add((AHEAD * STREAM_BLOCK as u64) as i64) {
                        continue;
                    }
                    let Some(st) = s.pool.get(source).filter(|a| is_stub(a)).and_then(|a| find(&streams, a)) else { continue };
                    near.push((n, c.start > pos, st, clip_frame(c, offset, pos)));
                }
            }
        }
        // A stream has only [`CUES`] slots. Each place takes one per stream before any place
        // takes a second, and a clip playing there comes before one about to start, so two clips
        // of one source at the destination leave the loop start its slot.
        near.sort_by_key(|c| (c.0, c.1));
        let mut ranked: Vec<(bool, usize, bool, Arc<StreamedAudio>, u64)> = Vec::with_capacity(near.len());
        for (n, upcoming, st, frame) in near {
            let again = ranked.iter().any(|r| r.1 == n && Arc::ptr_eq(&r.3, &st));
            ranked.push((again, n, upcoming, st, frame));
        }
        ranked.sort_by_key(|r| (r.0, r.1, r.2));
        ranked.into_iter().filter(|r| r.3.cue(r.4)).map(|r| (r.3, r.4 / STREAM_BLOCK as u64)).collect()
    };
    // Room for all that must be read is made at once: looking for it takes longer the more files
    // there are.
    if let Some((st, _)) = cued.first() {
        let missing = |(st, at): &(Arc<StreamedAudio>, u64)| -> u64 {
            (*at..=at.saturating_add(1)).filter(|&b| st.cached(b).is_none()).map(|b| st.size_of_block(b)).sum()
        };
        let bytes = cued.iter().map(missing).sum::<u64>();
        if st.budget.used.load(Ordering::Relaxed).saturating_add(bytes) > st.budget.limit.load(Ordering::Relaxed) {
            st.budget.evict_for(bytes, 0);
        }
    }
    let start = std::time::Instant::now();
    for k in 0..=CUED {
        for (st, at) in &cued {
            if k > 0 && start.elapsed() >= CUE_READ_BUDGET {
                return;
            }
            let _ = st.load_with(
                at.saturating_add(k),
                |bytes| {
                    if k < CUED { Some(st.budget.take_anyway(bytes)) } else { st.budget.take(bytes, 2 * k + 1) }
                },
            );
        }
    }
}

/// Reads what a playhead at `at` needs now or within a block, on this thread and for up to
/// [`CUE_READ_BUDGET`] (the worker reads the rest). Called before a session changed during
/// playback goes to the audio thread, so audio just rendered to disk under the playhead plays on
/// without a gap. `loop_start` is where a loop starts again: a stream with nothing cued yet keeps
/// that place cached too. Muted clips and inactive tracks are not read, as nothing plays them,
/// and a stream that can't be read is tried once, not at every edit. What is cached already costs a look-up.
pub fn prime_streams(s: &soundcraft_model::Session, at: soundcraft_time::Samples, loop_start: Option<soundcraft_time::Samples>) {
    // As in [`cue_streams`], the registry is let go of before any file is read.
    let mut wanted: Vec<(Arc<StreamedAudio>, u64)> = Vec::new();
    // The streams this call cues: each clip of one takes a slot of its own, while there is one.
    let mut cueing: Vec<Arc<StreamedAudio>> = Vec::new();
    {
        let Ok(streams) = STREAMS.read() else { return };
        if streams.is_empty() {
            return;
        }
        for (pos, looped) in std::iter::once((at, false)).chain(loop_start.map(|l| (l, true))) {
            let clips = s.tracks.iter().filter(|t| !t.inactive).flat_map(|t| t.clips()).filter(|c| !c.muted);
            for c in clips.filter(|c| c.start < pos.saturating_add(STREAM_BLOCK as i64) && pos < c.end()) {
                let soundcraft_model::ClipContent::Audio { source, offset } = c.content else { continue };
                let Some(st) = s.pool.get(source).filter(|a| is_stub(a)).and_then(|a| find(&streams, a)) else { continue };
                let frame = clip_frame(c, offset, pos);
                if looped {
                    if !cueing.iter().any(|c| Arc::ptr_eq(c, &st)) {
                        if st.next_cue.load(Ordering::Relaxed) > 0 {
                            continue;
                        }
                        cueing.push(Arc::clone(&st));
                    }
                    if !st.cue(frame) {
                        continue;
                    }
                }
                wanted.push((st, frame / STREAM_BLOCK as u64));
            }
        }
    }
    let start = std::time::Instant::now();
    for k in 0..=1 {
        for (st, block) in &wanted {
            // Every read counts here, unlike before playback starts: an edit must not wait on a slow disk.
            if start.elapsed() >= CUE_READ_BUDGET {
                return;
            }
            let block = block.saturating_add(k);
            if block.saturating_mul(STREAM_BLOCK as u64) < st.frames
                && !st.prime_failed.load(Ordering::Relaxed)
                && st.load_with(block, |bytes| st.budget.take(bytes, 0)).is_none()
            {
                st.prime_failed.store(true, Ordering::Relaxed);
            }
        }
    }
}

/// The frame of its source that `c`, which starts at `offset` in it, plays at `pos` (its first
/// one before the clip starts).
fn clip_frame(c: &soundcraft_model::Clip, offset: soundcraft_time::Samples, pos: soundcraft_time::Samples) -> u64 {
    let stretch = if c.stretch.is_finite() && c.stretch > 0.0 { c.stretch } else { 1.0 };
    let rel = pos.saturating_sub(c.start).max(0) as f64 / stretch;
    (offset as f64 + rel).max(0.0) as u64
}

/// The worker is reading blocks that playback needs soon.
static READING: AtomicBool = AtomicBool::new(false);

/// Playback is waiting for the disk: reads that can wait, such as for drawing, leave it alone.
pub fn playback_reading() -> bool {
    READING.load(Ordering::Relaxed)
}

fn worker_step() {
    reap(&STREAMS);
    // One pass serves one budget: a block that finds no room in it says nothing about another's.
    let budget = this_budget();
    let live: Vec<Arc<StreamedAudio>> = STREAMS
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .filter(|(w, s)| w.strong_count() > 0 && Arc::ptr_eq(&s.budget, &budget))
        .map(|(_, s)| Arc::clone(s))
        .collect();
    // Tier by tier: every stream's most urgent missing block is read, with up to [`RUN`] in a
    // row, before any stream is served again, so many streams starting at once each get their
    // next block in time. Each tier asks again what is wanted, so a stream that starts or moves
    // meanwhile is served in the next.
    // A pass reads at most a cache's worth of tiers, then looks at the registry again, so a disk
    // slower than playback never keeps new streams waiting or dropped ones alive.
    let mut tried: Vec<Vec<u64>> = live.iter().map(|st| st.waiting_blocks()).collect();
    // Once there is no room for a block, this pass looks only for more urgent or smaller ones.
    let mut no_room = None;
    for _ in 0..STREAM_CACHE_BLOCKS {
        let mut read_any = false;
        for (st, tried) in live.iter().zip(tried.iter_mut()) {
            #[cfg(test)]
            let Ok(_gate) = st.gate.try_lock() else { continue };
            let Some((mut rank, first)) = st.next_missing(tried, no_room) else { continue };
            read_any = true;
            for idx in first..first.saturating_add(RUN) {
                let size = st.size_of_block(idx);
                if idx > first {
                    let may_fit = |rank| no_room.is_none_or(|(r, s)| rank < r || size < s);
                    match st.missing_rank(idx) {
                        Some(next) if may_fit(next) && !tried.contains(&idx) => rank = next,
                        _ => break,
                    }
                }
                tried.push(idx);
                let Some(room) = st.budget.take(size, rank) else {
                    no_room = Some((rank, size));
                    break;
                };
                READING.store(true, Ordering::Relaxed);
                if st.read_block(idx, room).is_none() {
                    st.playback_error.store(true, Ordering::Relaxed);
                    st.note_failed(idx);
                    // A block that stays unreadable is tried again on every pass: count it once.
                    if lock(&st.background_failing).insert(idx) {
                        st.background_failed.fetch_add(1, Ordering::Relaxed);
                        STREAM_FAILURES.fetch_add(1, Ordering::Relaxed);
                    }
                    break;
                }
            }
        }
        if !read_any {
            break;
        }
    }
    READING.store(false, Ordering::Relaxed);
    drop(live);
}

fn worker() {
    let mut pass = 0_u32;
    loop {
        if pass.is_multiple_of(TRIM_PASSES) {
            BUDGET.trim();
        }
        pass = pass.wrapping_add(1);
        worker_step();
        std::thread::sleep(WORKER_PERIOD);
    }
}

/// Whether the file `dec` reads can be played from disk in a session at `rate`: PCM WAV or AIFF at
/// that rate, of a known length and at least `min_samples` samples (frames × channels).
pub fn can_stream(dec: &Decoder<'_>, rate: u32, min_samples: u64) -> bool {
    let info = dec.info();
    let pcm = matches!(info.container, Container::Wav | Container::Aiff) && info.codec == CodecId::Pcm;
    let big = info.frames.saturating_mul(u64::from(info.channels)) >= min_samples;
    pcm && big && dec.length_known() && info.sample_rate == rate && (1..=MAX_STREAM_CHANNELS).contains(&info.channels)
}

/// Opens the PCM WAV or AIFF file at `path` to be played from disk, when it holds at least
/// `min_samples` samples (frames × channels) at `rate`. `Ok(None)` for any other file: decode
/// it whole instead. The returned audio holds no samples; its waveform overview is built here,
/// in one pass over the file.
pub fn open_streamed(path: &Path, rate: u32, min_samples: u64) -> Result<Option<Arc<SourceAudio>>, String> {
    open_streamed_until(path, rate, min_samples, &|| false)
}

/// [`open_streamed`], giving up (with an error) as soon as `stop` says to, between blocks of the
/// pass that builds the overview: a long file takes a while to scan.
pub fn open_streamed_until(path: &Path, rate: u32, min_samples: u64, stop: &dyn Fn() -> bool) -> Result<Option<Arc<SourceAudio>>, String> {
    open_streamed_file(path, rate, min_samples, stop, None)
}

/// [`open_streamed`], with the overview kept in `store` between opens: when the one saved there
/// matches the file, only the file's headers and its two ends are read.
pub fn open_streamed_kept(path: &Path, rate: u32, min_samples: u64, store: &dyn OverviewStore) -> Result<Option<Arc<SourceAudio>>, String> {
    open_streamed_file(path, rate, min_samples, &|| false, Some(store))
}

fn open_streamed_file(
    path: &Path,
    rate: u32,
    min_samples: u64,
    stop: &dyn Fn() -> bool,
    store: Option<&dyn OverviewStore>,
) -> Result<Option<Arc<SourceAudio>>, String> {
    let ext = path.extension().and_then(OsStr::to_str).map(str::to_ascii_lowercase);
    if !std::fs::metadata(path).map_err(|e| e.to_string())?.is_file() {
        return Ok(None);
    }
    let file = Arc::new(std::fs::File::open(path).map_err(|e| e.to_string())?);
    let dec = Decoder::open(Arc::clone(&file), ext.as_deref(), &DecodeOptions::default()).map_err(|e| e.to_string())?;
    let source: Arc<dyn craft_audio::ByteSource + Send + Sync> = Arc::clone(&file) as _;
    let keep = store.map(|store| Keep { audio: &file, store });
    open_streamed_audio(path, rate, min_samples, source, ext, dec, Scan { stop, keep, recorded: Some(&file) })
}

/// How a take's overview is made.
#[derive(Clone, Copy)]
pub struct Scan<'a> {
    /// Asked between blocks whether to give up, as [`open_streamed_until`] does.
    pub stop: &'a dyn Fn() -> bool,
    /// Where the overview is kept, as [`open_streamed_kept`] does.
    pub keep: Option<Keep<'a>>,
    /// The take's file, when it may be one just recorded: its overview summed up while recording
    /// is then used if there is no `keep`.
    pub recorded: Option<&'a std::fs::File>,
}

/// Continue from the decoder used to check a recording's metadata, retaining the same bytes for later reads.
pub fn open_streamed_audio(
    path: &Path,
    rate: u32,
    min_samples: u64,
    file: Arc<dyn craft_audio::ByteSource + Send + Sync>,
    ext: Option<String>,
    dec: Decoder<'static>,
    scan: Scan<'_>,
) -> Result<Option<Arc<SourceAudio>>, String> {
    let info = dec.info().clone();
    if !can_stream(&dec, rate, min_samples) {
        return Ok(None);
    }
    register(path, rate, usize::from(info.channels), Backing::Audio { file, ext }, Some(dec), info.frames, scan)
}

/// Play a mono PCM recording through the same waveform, cue and cache paths as WAV and AIFF.
/// With `keep`, its overview is kept as [`open_streamed_kept`] does.
pub fn open_streamed_mono(
    path: &Path,
    rate: u32,
    frames: u64,
    read: impl Fn(u64, usize) -> Result<Vec<f32>, String> + Send + Sync + 'static,
    keep: Option<Keep<'_>>,
) -> Result<Arc<SourceAudio>, String> {
    open_streamed_mono_until(path, rate, frames, read, keep, &|| false)
}

/// [`open_streamed_mono`], giving up as [`open_streamed_until`] does.
pub fn open_streamed_mono_until(
    path: &Path,
    rate: u32,
    frames: u64,
    read: impl Fn(u64, usize) -> Result<Vec<f32>, String> + Send + Sync + 'static,
    keep: Option<Keep<'_>>,
    stop: &dyn Fn() -> bool,
) -> Result<Arc<SourceAudio>, String> {
    register(path, rate, 1, Backing::Mono(Box::new(read)), None, frames, Scan { stop, keep, recorded: None })?
        .ok_or_else(|| "could not start playback from disk".to_string())
}

/// Sums a take of `length` frames up in one pass over its samples; `None` when it can't be played
/// from disk.
fn scan_take(
    backing: &Backing,
    mut decoder: Option<&mut Decoder<'static>>,
    channels: usize,
    length: u64,
    stop: &dyn Fn() -> bool,
) -> Result<Option<PeakLevels>, String> {
    let mut runs = overview::builder(channels).map_err(|e| e.to_string())?;
    loop {
        if stop() {
            return Err("stopped".into());
        }
        let block = match backing {
            Backing::Mono(read) => {
                let frames = runs.frames();
                if frames >= length {
                    break;
                }
                let n = (length - frames).min(STREAM_BLOCK as u64) as usize;
                let samples = read(frames, n)?;
                if samples.len() != n {
                    return Err("incomplete mono recording".into());
                }
                vec![samples]
            }
            Backing::Audio { .. } => {
                let dec = decoder.as_deref_mut().ok_or("missing audio decoder")?;
                let Some(b) = dec.next_block().map_err(|e| e.to_string())? else { break };
                b.channels
            }
        };
        if block.len() != channels {
            return Ok(None);
        }
        let planes: Vec<&[f32]> = block.iter().map(Vec::as_slice).collect();
        runs.push_planar(&planes).map_err(|e| e.to_string())?;
    }
    let levels = runs.finish().map_err(|e| e.to_string())?;
    Ok((levels.frames() > 0).then_some(levels))
}

fn register(
    path: &Path,
    rate: u32,
    channels: usize,
    backing: Backing,
    mut decoder: Option<Decoder<'static>>,
    length: u64,
    scan: Scan<'_>,
) -> Result<Option<Arc<SourceAudio>>, String> {
    if length == 0 {
        return Ok(None);
    }
    let kept = scan.keep.and_then(|keep| Kept::new(keep, rate, channels, length));
    // With a store, a miss builds the overview and hands it over, as before: the one summed up
    // while recording isn't in a form the store takes, so it is left for a take opened without one.
    let recorded = || if scan.keep.is_some() { None } else { overview::take_recorded(path, scan.recorded?, rate, channels, length) };
    let loaded = kept.as_ref().and_then(Kept::load).or_else(recorded);
    let overview_loaded = loaded.is_some();
    let (overview, frames) = match loaded {
        Some(overview) => (overview, length),
        None => {
            let Some(levels) = scan_take(&backing, decoder.as_mut(), channels, length, scan.stop)? else { return Ok(None) };
            let built = (Overview::of(&levels), levels.frames());
            if let Some(kept) = kept {
                kept.save(levels);
            }
            built
        }
    };
    let stub = Arc::new(SourceAudio { buffer: AudioBuffer { sample_rate: rate, channels: vec![Vec::new(); channels] }, peaks: Vec::new() });
    let st = Arc::new(StreamedAudio {
        path: path.to_path_buf(),
        backing,
        rate,
        channels,
        frames,
        reader: Mutex::new(decoder),
        budget: this_budget(),
        cache: Mutex::default(),
        view: std::array::from_fn(|_| RwLock::new(Vec::with_capacity(STREAM_CACHE_BLOCKS + 1))),
        front: AtomicUsize::new(0),
        hints: std::array::from_fn(|_| std::array::from_fn(|_| (AtomicU64::new(IDLE), AtomicU64::new(0)))),
        round: AtomicU64::new(0),
        round_block: AtomicU64::new(IDLE),
        next_hint: AtomicUsize::new(0),
        next_upcoming: AtomicUsize::new(0),
        cues: std::array::from_fn(|_| AtomicU64::new(IDLE)),
        next_cue: AtomicUsize::new(0),
        #[cfg(test)]
        gate: Mutex::new(()),
        misses: AtomicU64::new(0),
        failed: AtomicU64::new(0),
        background_failed: AtomicU64::new(0),
        background_failing: Mutex::new(std::collections::BTreeSet::new()),
        prime_failed: AtomicBool::new(false),
        whole_reads: AtomicU64::new(0),
        playback_error: AtomicBool::new(false),
        read_failed: Mutex::default(),
        overview,
        overview_loaded,
    });
    if !ensure_worker() {
        return Ok(None);
    }
    reap(&STREAMS);
    STREAMS.write().unwrap_or_else(PoisonError::into_inner).push((Arc::downgrade(&stub), st));
    Ok(Some(stub))
}

/// Samples the audio thread played as silence because the stream registry was being changed (a
/// file registered or released) when it looked a streamed source up. The stream itself cannot be
/// reached then, so these misses are counted here instead of on it.
static REGISTRY_MISSES: AtomicU64 = AtomicU64::new(0);

/// Samples played as silence while the stream registry was busy; see [`StreamedAudio::misses`]
/// for the samples each stream missed.
pub fn registry_misses() -> u64 {
    REGISTRY_MISSES.load(Ordering::Relaxed)
}

/// Every stream's misses and failed reads in the whole run, kept here as well because a stream's
/// own counts are out of reach once its file leaves the session.
static STREAM_MISSES: AtomicU64 = AtomicU64::new(0);
static STREAM_FAILURES: AtomicU64 = AtomicU64::new(0);

/// The late samples and failed reads of files played from disk in the whole run so far.
pub fn disk_trouble() -> crate::DiskTrouble {
    crate::DiskTrouble {
        late_samples: STREAM_MISSES.load(Ordering::Relaxed).saturating_add(registry_misses()),
        failed_reads: STREAM_FAILURES.load(Ordering::Relaxed),
    }
}

#[cfg(test)]
thread_local! {
    /// [`REGISTRY_MISSES`] counted on this thread only: another test's registry changes don't
    /// move it.
    static REGISTRY_MISSES_HERE: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

thread_local! {
    /// Mixer blocks rendered on this thread: a block that renders the same position again (a
    /// short loop) still starts a new hint round.
    static RENDER_ROUND: std::cell::Cell<Round> = {
        static THREADS: AtomicU64 = AtomicU64::new(0);
        std::cell::Cell::new((THREADS.fetch_add(1, Ordering::Relaxed), 0))
    };
}

/// Starts the hint round of a new mixer block ([`StreamedAudio::hint`]).
pub(crate) fn next_render_round() {
    let (who, n) = RENDER_ROUND.get();
    RENDER_ROUND.set((who, n.wrapping_add(1)));
}

fn render_round() -> u64 {
    RENDER_ROUND.get().1
}

/// The mixer block this thread renders, for a worker that renders a part of it.
pub(crate) fn current_round() -> Round {
    RENDER_ROUND.get()
}

/// Goes on in `round`, and returns the one this thread was in.
pub(crate) fn join_round(round: Round) -> Round {
    RENDER_ROUND.replace(round)
}

/// Lets the worker read the first blocks of `clip` before it starts playing: called on the
/// audio thread for a clip that starts within a block after the one being rendered.
pub(crate) fn hint_upcoming(s: &soundcraft_model::Session, clip: &soundcraft_model::Clip) {
    let soundcraft_model::ClipContent::Audio { source, offset } = clip.content else { return };
    if let Some(audio) = s.pool.get(source) {
        hint_audio(audio, offset);
    }
}

/// Lets the worker read `audio` from `frame` on, which may play soon. Does nothing off the audio thread.
pub(crate) fn hint_audio(audio: &std::sync::Arc<SourceAudio>, frame: i64) {
    if !is_stub(audio) || !crate::on_audio_thread() {
        return;
    }
    let Ok(streams) = STREAMS.try_read() else { return };
    if let Some((_, st)) = streams.iter().find(|(w, _)| std::ptr::eq(w.as_ptr(), &**audio) && w.strong_count() > 0) {
        st.hint(u64::try_from(frame).unwrap_or(0), false);
    }
}

/// Plays `audio` from its stream when it has one, and asks for read-ahead from `first`, if given, in the
/// hint round of the mixer block being rendered ([`StreamedAudio::hint`]).
pub(crate) fn render_streamed(audio: &SourceAudio, each: impl FnOnce(&mut dyn FnMut(usize, i64) -> f32), first: Option<i64>) -> bool {
    if !is_stub(audio) {
        return false;
    }
    if !crate::on_audio_thread() {
        // Keep only the stream alive while disk I/O runs. A waiting registry writer can otherwise
        // prevent the audio callback from looking up even unrelated streams.
        let Some(st) = streamed(audio) else { return false };
        let mut reader = st.reader(false);
        each(&mut |ch, x| reader.at(ch, x));
        if let Reader::Blocking { cur: Some((idx, _)), .. } = reader {
            st.left_in(idx);
        }
        return true;
    }
    let Ok(streams) = STREAMS.try_read() else {
        // The audio thread never waits for the lock: the span plays as silence, counted.
        each(&mut |_, _| {
            REGISTRY_MISSES.fetch_add(1, Ordering::Relaxed);
            #[cfg(test)]
            REGISTRY_MISSES_HERE.with(|m| m.set(m.get() + 1));
            0.0
        });
        return true;
    };
    let Some(st) = streams.iter().find(|(w, _)| std::ptr::eq(w.as_ptr(), audio) && w.strong_count() > 0).map(|(_, s)| s) else {
        return false;
    };
    if let Some(first) = first {
        st.hint(u64::try_from(first).unwrap_or(0), true);
    }
    let mut r = st.reader(true);
    each(&mut |ch, x| r.at(ch, x));
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{render_clips, render_range};
    use craft_audio::{BitDepth, EncodeFormat, EncodeOptions};
    use soundcraft_model::{ChannelFormat, Clip, Session, SourceId, TrackId, TrackKind};
    use soundcraft_time::Range;

    const FRAMES: usize = 3 * STREAM_BLOCK + 777;

    struct Scratch(PathBuf);

    impl Scratch {
        fn new(tag: &str) -> Scratch {
            let dir = std::env::temp_dir().join(format!("soundcraft-mix-stream-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Scratch(dir)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn noise(seed: u32, n: usize) -> Vec<f32> {
        let mut x = seed.wrapping_mul(2_654_435_761).max(1);
        (0..n)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                (x as f32 / u32::MAX as f32) * 1.8 - 0.9
            })
            .collect()
    }

    /// A silent mono file of `blocks` stream blocks.
    fn write_long(dir: &Path, blocks: usize) -> PathBuf {
        let buf = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; blocks * STREAM_BLOCK]] };
        let bytes = craft_audio::encode(&buf, &EncodeOptions::new(EncodeFormat::Wav).with_bit_depth(BitDepth::Int16)).unwrap();
        let path = dir.join("long.wav");
        std::fs::write(&path, &bytes).unwrap();
        path
    }

    /// How long a test waits for the others to leave the stream registry alone.
    const BUSY_LIMIT: std::time::Duration = std::time::Duration::from_secs(30);

    /// Runs `f` as the audio thread until a run sees no stream registry miss: another test that
    /// drops a source makes the worker change the registry, and the audio thread then plays
    /// silence on purpose ([`a_busy_registry_plays_silence_that_is_counted`]).
    fn on_audio_thread<T: Send + 'static>(f: impl Fn() -> T + Send + Sync + 'static) -> T {
        let f = Arc::new(f);
        let started = std::time::Instant::now();
        while started.elapsed() < BUSY_LIMIT {
            let before = registry_misses();
            let g = Arc::clone(&f);
            let out = std::thread::spawn(move || {
                crate::mark_audio_thread();
                g()
            })
            .join()
            .unwrap();
            if registry_misses() == before {
                return out;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        panic!("the stream registry stayed busy");
    }

    fn write_wav(dir: &Path, depth: BitDepth, ext: &str, format: EncodeFormat) -> (PathBuf, Arc<SourceAudio>) {
        let buf = AudioBuffer { sample_rate: 48_000, channels: vec![noise(1, FRAMES), noise(2, FRAMES)] };
        let bytes = craft_audio::encode(&buf, &EncodeOptions::new(format).with_bit_depth(depth)).unwrap();
        let path = dir.join(format!("take.{ext}"));
        std::fs::write(&path, &bytes).unwrap();
        let (_, decoded) = craft_audio::decode(&bytes, Some(ext)).unwrap();
        (path, Arc::new(SourceAudio::new(decoded)))
    }

    fn session(audio: Arc<SourceAudio>) -> (Session, TrackId) {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        s.pool.insert(SourceId(7), audio);
        let mut clips = vec![
            Clip::audio(s.new_clip_id(), "a", SourceId(7), 1_000, 0, (2 * STREAM_BLOCK) as i64),
            Clip::audio(s.new_clip_id(), "b", SourceId(7), 2 * STREAM_BLOCK as i64 - 50, 3 * STREAM_BLOCK as i64, FRAMES as i64),
            Clip::audio(s.new_clip_id(), "c", SourceId(7), 500, 6 * STREAM_BLOCK as i64, 40_000),
        ];
        clips[0].fade_in.len = 4_000;
        clips[0].fade_out.len = 9_000;
        clips[0].gain_db = -3.0;
        clips[2].stretch = 0.73;
        if let Some(pl) = s.track_mut(t).and_then(|t| t.playlist_mut()) {
            pl.clips = clips;
        }
        (s, t)
    }

    #[test]
    fn track_bounce_refuses_failed_source_reads_instead_of_delivering_silence() {
        use crate::track_bounce::{Options, plan, render};

        let dir = Scratch::new("track-bounce-read-fail");
        let (path, _) = write_wav(&dir.0, BitDepth::Int24, "wav", EncodeFormat::Wav);
        let stub = open_streamed(&path, 48_000, 0).unwrap().unwrap();
        let (mut s, track) = session(Arc::clone(&stub));
        // The generic stream fixture also makes intentionally beyond-EOF clips.
        // Keep a valid source so export can reach the simulated disk-read failure.
        s.track_mut(track).unwrap().playlist_mut().unwrap().clips.truncate(1);
        let start = STREAM_BLOCK as i64;
        let end = start + 4096;
        let p = plan(&s, track, Range::new(start, end), end, Options { volume: false, pan: false }).unwrap();

        // A second reader can lose the same source during our render. Restore
        // the synthetic file before this render needs it and compare every sample.
        let expected = render(&s, &p).unwrap();
        let st = streamed(&stub).unwrap();
        let calls = std::cell::Cell::new(0);
        let actual = crate::track_bounce::render_with_cancel(&s, &p, || {
            calls.set(calls.get() + 1);
            if calls.get() == 2 {
                clear_cache(&st);
                *lock(&st.reader) = None;
                // The stream owns an open handle, so moving the path does not
                // simulate a short read. Truncate and restore this fixture in place.
                let bytes = std::fs::read(&path).unwrap();
                std::fs::OpenOptions::new().write(true).open(&path).unwrap().set_len(4096).unwrap();
                let before = st.read_failures();
                std::thread::scope(|scope| {
                    scope.spawn(|| st.reader(false).at(0, start)).join().unwrap();
                });
                std::fs::write(&path, bytes).unwrap();
                assert!(st.read_failures() > before);
            }
            false
        })
        .unwrap();
        assert!(calls.get() >= 2);
        assert_eq!(actual, expected);

        let file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        file.set_len(4096).unwrap();
        let st = streamed(&stub).unwrap();
        clear_cache(&st);
        *lock(&st.reader) = None;
        assert!(render(&s, &p).unwrap_err().contains("could not read a source file"));
    }

    /// Empties a stream's cache and the views the audio thread reads.
    fn clear_cache(st: &StreamedAudio) {
        let mut cache = lock(&st.cache);
        let held = cache.blocks.drain(..).map(|b| block_bytes(&b.1)).sum();
        st.budget.used.fetch_sub(held, Ordering::Relaxed);
        st.publish(&cache);
    }

    /// Held by every test that cues streams: [`cue_streams`] starts a new round for every stream
    /// in the process, so a test cueing at the same time would clear this test's cues.
    fn cue_round() -> MutexGuard<'static, ()> {
        static CUE_ROUND: Mutex<()> = Mutex::new(());
        lock(&CUE_ROUND)
    }

    fn bound(st: &StreamedAudio) -> usize {
        STREAM_CACHE_BLOCKS * STREAM_BLOCK * st.channels() * size_of::<f32>()
    }

    #[test]
    fn a_streamed_file_renders_sample_for_sample_what_its_decoded_audio_does() {
        let dir = Scratch::new("exact");
        for (depth, ext, format) in
            [(BitDepth::Int24, "wav", EncodeFormat::Wav), (BitDepth::Int16, "aif", EncodeFormat::Aiff), (BitDepth::Float32, "wav", EncodeFormat::Wav)]
        {
            let (path, decoded) = write_wav(&dir.0, depth, ext, format);
            let stub = open_streamed(&path, 48_000, 0).unwrap().expect("a PCM file at the session rate streams");
            assert!(stub.buffer.channels.iter().all(Vec::is_empty), "a streamed source holds no samples");
            let st = streamed(&stub).unwrap();
            assert_eq!((st.frames(), st.channels()), (FRAMES as u64, 2));
            assert_eq!(source_frames(&stub), FRAMES);
            let (full, t) = session(decoded.clone());
            let (disk, _) = session(Arc::clone(&stub));
            let range = Range::new(0, 10 * STREAM_BLOCK as i64);
            let want = render_clips(&full, t, range);
            assert!(want[0].iter().any(|v| v.abs() > 0.1));
            assert_eq!(render_clips(&disk, t, range), want, "{ext} {depth:?}: render_clips");
            assert_eq!(render_range(&disk, range, 512), render_range(&full, range, 512), "{ext} {depth:?}: bounce");
            assert!(st.cached_bytes() <= bound(&st), "{} cached, more than {}", st.cached_bytes(), bound(&st));
            assert_eq!(whole(&stub).unwrap().buffer.channels, decoded.buffer.channels);
            assert_eq!(source_span(&stub, 5, 70_000).unwrap(), source_span(&decoded, 5, 70_000).unwrap());
            let over = &st.overview()[1];
            assert_eq!(over.len(), FRAMES.div_ceil(OVERVIEW_FRAMES));
            let last = decoded.buffer.channels[1].chunks(OVERVIEW_FRAMES).last().unwrap();
            let lo = last.iter().copied().fold(f32::INFINITY, f32::min);
            assert_eq!(over.last().copied(), Some((lo, last.iter().copied().fold(f32::NEG_INFINITY, f32::max))));
            let mean_square = last.iter().map(|v| f64::from(*v) * f64::from(*v)).sum::<f64>() / last.len() as f64;
            assert!((f64::from(*st.power()[1].last().unwrap()) - mean_square).abs() < 1e-6, "the overview keeps each run's power");
        }
    }

    /// Two layouts `craft_audio::encode` does not write: WAVE_FORMAT_EXTENSIBLE with the PCM
    /// subtype, and AIFF-C with little-endian `sowt` samples. Both stream and play what the
    /// whole-file decoder reads from them.
    #[test]
    fn extensible_wav_and_little_endian_aiff_c_stream_what_they_hold() {
        let dir = Scratch::new("formats");
        let frames = 2 * STREAM_BLOCK + 77;
        let le: Vec<u8> = noise(3, frames * 2).iter().flat_map(|v| ((v * 30_000.0) as i16).to_le_bytes()).collect();
        let len = u32::try_from(le.len()).unwrap();
        let mut wav = b"RIFF".to_vec();
        wav.extend((4 + 8 + 40 + 8 + len).to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(40u32.to_le_bytes());
        for v in [0xFFFE_u16, 2] {
            wav.extend(v.to_le_bytes());
        }
        wav.extend(48_000u32.to_le_bytes());
        wav.extend(192_000u32.to_le_bytes());
        for v in [4_u16, 16, 22, 16] {
            wav.extend(v.to_le_bytes());
        }
        wav.extend(3u32.to_le_bytes());
        wav.extend([1, 0, 0, 0, 0, 0, 0x10, 0, 0x80, 0, 0, 0xAA, 0, 0x38, 0x9B, 0x71]);
        wav.extend(b"data");
        wav.extend(len.to_le_bytes());
        wav.extend(&le);
        // 48 kHz as an 80-bit extended float, then `sowt` with an empty (padded) name.
        let rate = [0x40, 0x0E, 0xBB, 0x80, 0, 0, 0, 0, 0, 0];
        let comm = [&2u16.to_be_bytes()[..], &u32::try_from(frames).unwrap().to_be_bytes(), &16u16.to_be_bytes(), &rate, b"sowt", &[0, 0]].concat();
        let mut aifc = b"FORM".to_vec();
        aifc.extend((4 + 12 + 8 + 24 + 16 + len).to_be_bytes());
        aifc.extend(b"AIFCFVER");
        aifc.extend(4u32.to_be_bytes());
        aifc.extend(0xA280_5140_u32.to_be_bytes());
        aifc.extend(b"COMM");
        aifc.extend(u32::try_from(comm.len()).unwrap().to_be_bytes());
        aifc.extend(&comm);
        aifc.extend(b"SSND");
        aifc.extend((8 + len).to_be_bytes());
        aifc.extend([0; 8]);
        aifc.extend(&le);
        for (ext, bytes) in [("wav", wav), ("aif", aifc)] {
            let path = dir.0.join(format!("hand.{ext}"));
            std::fs::write(&path, &bytes).unwrap();
            let (_, decoded) = craft_audio::decode(&bytes, Some(ext)).unwrap();
            let decoded = Arc::new(SourceAudio::new(decoded));
            assert!(decoded.buffer.channels[1].iter().any(|v| v.abs() > 0.1), "{ext}: the decoder reads samples");
            let stub = open_streamed(&path, 48_000, 0).unwrap().unwrap_or_else(|| panic!("{ext} streams"));
            assert_eq!(source_frames(&stub), frames, "{ext}");
            let (full, t) = session(decoded.clone());
            let (disk, _) = session(Arc::clone(&stub));
            let range = Range::new(0, 4 * STREAM_BLOCK as i64);
            assert_eq!(render_clips(&disk, t, range), render_clips(&full, t, range), "{ext}: render");
            assert_eq!(whole(&stub).unwrap().buffer.channels, decoded.buffer.channels, "{ext}: whole");
        }
    }

    /// A file replaced at the same path after it was opened (as an editor saving over it does) does
    /// not change what whole-file and span decodes return: they read the take that plays.
    #[test]
    fn decodes_read_the_opened_take_after_the_file_is_replaced() {
        let dir = Scratch::new("replaced");
        let (path, decoded) = write_wav(&dir.0, BitDepth::Float32, "wav", EncodeFormat::Wav);
        let stub = open_streamed(&path, 48_000, 0).unwrap().unwrap();
        let st = streamed(&stub).unwrap();
        let other = AudioBuffer { sample_rate: 48_000, channels: vec![noise(8, FRAMES), noise(9, FRAMES)] };
        let bytes = craft_audio::encode(&other, &EncodeOptions::new(EncodeFormat::Wav).with_bit_depth(BitDepth::Float32)).unwrap();
        let next = dir.0.join("next.wav");
        std::fs::write(&next, bytes).unwrap();
        std::fs::rename(&next, &path).unwrap();
        assert_eq!(st.decode_whole().unwrap().channels, decoded.buffer.channels, "the whole decode is the opened take");
        let span = st.decode_span(STREAM_BLOCK as u64, 100).unwrap();
        assert_eq!(span[1], decoded.buffer.channels[1][STREAM_BLOCK..STREAM_BLOCK + 100], "a span is read from the opened take");
    }

    #[test]
    fn short_compressed_or_resampled_files_are_not_streamed() {
        let dir = Scratch::new("refused");
        let (wav, _) = write_wav(&dir.0, BitDepth::Int24, "wav", EncodeFormat::Wav);
        assert!(open_streamed(&wav, 44_100, 0).unwrap().is_none(), "another rate is converted in memory");
        assert!(open_streamed(&wav, 48_000, 2 * FRAMES as u64 + 1).unwrap().is_none(), "below the threshold");
        let (flac, _) = write_wav(&dir.0, BitDepth::Int24, "flac", EncodeFormat::Flac);
        assert!(open_streamed(&flac, 48_000, 0).unwrap().is_none(), "compressed files decode whole");
        let mem = Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.5; 10]] }));
        assert!(streamed(&mem).is_none());
        assert!(Arc::ptr_eq(&whole(&mem).unwrap(), &mem));
    }

    #[test]
    fn an_offline_read_that_fails_is_counted_once_per_block_and_not_hidden() {
        let dir = Scratch::new("offline-fail");
        let (path, _) = write_wav(&dir.0, BitDepth::Int24, "wav", EncodeFormat::Wav);
        let stub = open_streamed(&path, 48_000, 0).unwrap().unwrap();
        let (s, t) = session(Arc::clone(&stub));
        assert_eq!(read_failures(&s), 0);
        let before = disk_trouble().failed_reads;
        let file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        file.set_len(4_096).unwrap();
        let st = streamed(&stub).unwrap();
        clear_cache(&st);
        *lock(&st.reader) = None;
        let out = render_clips(&s, t, Range::new(STREAM_BLOCK as i64, STREAM_BLOCK as i64 + 4_096));
        assert!(out.iter().flatten().all(|&v| v == 0.0));
        let n = read_failures(&s);
        assert!((1..=2).contains(&n), "a failure per block, not per sample: {n}");
        drop((s, st, stub));
        assert!(disk_trouble().failed_reads >= before + n, "kept for the run when the stream is gone");
    }

    #[test]
    fn a_failed_background_block_is_visible_without_charging_an_export() {
        let broken = Arc::new(AtomicBool::new(false));
        let fail = broken.clone();
        let audio = open_streamed_mono(
            Path::new("take.mxf"),
            48_000,
            STREAM_BLOCK as u64,
            move |_, n| {
                if fail.load(Ordering::Relaxed) { Err("verification failed".into()) } else { Ok(vec![0.5; n]) }
            },
            None,
        )
        .unwrap();
        let stream = streamed(&audio).unwrap();
        assert!(!stream.playback_error());
        let before = disk_trouble().failed_reads;
        {
            // The reader thread, which runs beside every test, sees the hint the next time it takes this stream.
            let _paused = lock(&stream.gate);
            broken.store(true, Ordering::Relaxed);
            stream.hint(0, true);
        }
        worker_step();
        // That pass leaves the stream to the reader thread if it has it: then wait until it is done.
        drop(lock(&stream.gate));
        assert!(stream.playback_error());
        let counted = stream.background_failures();
        assert!(counted >= 1, "counted for System Usage");
        assert!(disk_trouble().failed_reads >= before + counted, "and in the run's count");
        assert_eq!(stream.read_failures(), 0);
        worker_step();
        assert_eq!(stream.background_failures(), counted, "the same bad block, tried again, is not counted again");
        // Once the file reads again and a block is cached (here by a cue or an offline read, not the
        // worker), a failure of that block later is a new one.
        broken.store(false, Ordering::Relaxed);
        let failing: Vec<u64> = lock(&stream.background_failing).iter().copied().collect();
        assert!(!failing.is_empty());
        for idx in failing {
            assert!(stream.load(idx).is_some());
        }
        assert!(lock(&stream.background_failing).is_empty(), "a block read since is not failing any more");
    }

    #[test]
    fn closed_sessions_streams_are_released_by_the_worker_without_another_open() {
        let dir = Scratch::new("reap");
        let (path, _) = write_wav(&dir.0, BitDepth::Int24, "wav", EncodeFormat::Wav);
        let stub = open_streamed(&path, 48_000, 0).unwrap().unwrap();
        let st = streamed(&stub).unwrap();
        // A weak reference keeps the stream's memory from being reused by a stream another test
        // opens meanwhile, so its address names this stream only.
        let weak = Arc::downgrade(&st);
        drop(st);
        let held = || STREAMS.read().unwrap().iter().any(|(_, s)| std::ptr::eq(Arc::as_ptr(s), weak.as_ptr()));
        assert!(held());
        drop(stub);
        worker_step();
        assert!(!held(), "released with no further open");
    }

    #[test]
    fn a_stopped_open_gives_up_part_way_through_the_scan() {
        let dir = Scratch::new("stopped-open");
        let path = write_long(&dir.0, 4);
        let blocks = std::cell::Cell::new(0);
        let stop = || {
            blocks.set(blocks.get() + 1);
            blocks.get() > 1
        };
        assert!(open_streamed_until(&path, 48_000, 0, &stop).is_err());
        assert_eq!(blocks.get(), 2, "stopped at the first block after it was asked to");
        assert!(open_streamed_until(&path, 48_000, 0, &|| false).unwrap().is_some());
    }

    #[test]
    fn a_worker_that_cannot_start_leaves_the_file_to_be_decoded() {
        let dir = Scratch::new("no-worker");
        let (path, _) = write_wav(&dir.0, BitDepth::Int24, "wav", EncodeFormat::Wav);
        TEST_NO_WORKER.with(|c| c.set(true));
        let none = open_streamed(&path, 48_000, 0);
        TEST_NO_WORKER.with(|c| c.set(false));
        assert!(none.unwrap().is_none(), "no stub is published without a worker");
        assert!(open_streamed(&path, 48_000, 0).unwrap().is_some(), "a later open streams again");
    }

    #[test]
    fn the_default_limit_goes_by_the_computers_memory() {
        const GB: u64 = 1 << 30;
        const MB: u64 = 1 << 20;
        for (memory, limit) in [
            (GB, 256 * MB),
            (4 * GB, 512 * MB),
            (8 * GB, GB),
            (12 * GB, GB),
            (16 * GB, 2 * GB),
            // Less than what is built in: the graphics chip has some of it.
            (15_300 * MB, 2 * GB),
            (13_900 * MB, 2 * GB),
            (32 * GB, 4 * GB),
            (64 * GB, 8 * GB),
            (1024 * GB, 32 * GB),
        ] {
            assert_eq!(default_for(memory), limit, "{} MB", memory / MB);
        }
        let here = installed_memory().expect("this computer says how much memory it has");
        assert_eq!(stream_cache_default(), default_for(here), "{here}");
    }

    /// [`own_budget`], until it is dropped: the next test may run on the same thread.
    struct OwnBudget(Arc<Budget>);

    impl std::ops::Deref for OwnBudget {
        type Target = Arc<Budget>;
        fn deref(&self) -> &Arc<Budget> {
            &self.0
        }
    }

    impl Drop for OwnBudget {
        fn drop(&mut self) {
            TEST_BUDGET.set(None);
        }
    }

    /// Gives the streams this test opens a budget of `limit` bytes of their own. Only this
    /// thread's [`worker_step`] reads ahead of them, not the worker or another test's, and what
    /// another test plays doesn't make them look stopped ([`StreamedAudio::stopped`]).
    #[must_use]
    fn own_budget(limit: u64) -> OwnBudget {
        let own = Arc::new(Budget::new(limit));
        TEST_BUDGET.set(Some(Arc::clone(&own)));
        OwnBudget(own)
    }

    fn mono_streams(n: usize, blocks: usize) -> Vec<(Arc<SourceAudio>, Arc<StreamedAudio>)> {
        counted_streams(n, blocks, &Arc::default())
    }

    /// Mono streams that add the frames they read from their file to `read`.
    fn counted_streams(n: usize, blocks: usize, read: &Arc<AtomicUsize>) -> Vec<(Arc<SourceAudio>, Arc<StreamedAudio>)> {
        (0..n)
            .map(|_| {
                let read = Arc::clone(read);
                let samples = move |_, n| {
                    read.fetch_add(n, Ordering::Relaxed);
                    Ok(vec![0.5; n])
                };
                let audio = open_streamed_mono(Path::new("take.mxf"), 48_000, (blocks * STREAM_BLOCK) as u64, samples, None).unwrap();
                let st = streamed(&audio).unwrap();
                (audio, st)
            })
            .collect()
    }

    fn held(streams: &[(Arc<SourceAudio>, Arc<StreamedAudio>)]) -> u64 {
        streams.iter().map(|(_, st)| st.cached_bytes() as u64).sum()
    }

    const MONO_BLOCK: u64 = (STREAM_BLOCK * size_of::<f32>()) as u64;

    /// The memory limit evicts what no clip wants, so what plays is wanted at every moment: also
    /// while the audio thread writes the next round of hints, and when clips on tracks before it
    /// start or are about to.
    #[test]
    fn what_plays_is_wanted_while_hints_are_renewed() {
        let _own = own_budget(STREAM_CACHE_DEFAULT);
        let (_audio, st) = mono_streams(1, 40).remove(0);
        let _paused = lock(&st.gate);
        let block = |n: u64| n * STREAM_BLOCK as u64;
        let wanted = || st.wanted_ranked().contains(&(0, 3));
        next_render_round();
        st.hint(block(3), true);
        next_render_round();
        st.hint(block(20), true);
        assert!(wanted(), "a clip that starts was mixed first");
        st.hint(block(3), true);
        next_render_round();
        for n in 0..HINTS as u64 {
            st.hint(block(10 + n), false);
        }
        assert!(wanted(), "clips about to start were seen first");

        let (stop, begun) = (AtomicBool::new(false), AtomicBool::new(false));
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let mut n = 0;
                while !stop.load(Ordering::Relaxed) {
                    next_render_round();
                    // Its place among the clips changes from round to round.
                    (0..n % 3).for_each(|k| st.hint(block(20 + k), true));
                    st.hint(block(3), true);
                    begun.store(true, Ordering::Release);
                    n += 1;
                    // (a mixer block takes far longer)
                    (0..200).for_each(|_| std::hint::spin_loop());
                }
            });
            while !begun.load(Ordering::Acquire) {
                std::thread::yield_now();
            }
            let lost = (0..100_000).filter(|_| !st.playing().contains(&block(3))).count();
            stop.store(true, Ordering::Relaxed);
            assert_eq!(lost, 0);
        });
    }

    /// Play was pressed while another thread was choosing what to evict.
    #[test]
    fn a_block_cued_after_it_was_chosen_stays() {
        let _cues = cue_round();
        let _own = own_budget(STREAM_CACHE_DEFAULT);
        let (_audio, st) = mono_streams(1, 40).remove(0);
        let _paused = lock(&st.gate);
        assert!(st.load(5).is_some() && st.load(9).is_some());
        // The clock goes in steps: an eviction chosen in the step of the load would spare block 9 too.
        std::thread::sleep(WORKER_PERIOD);
        assert!(st.cue(5 * STREAM_BLOCK as u64));
        assert!(st.evict(&[5, 9], std::time::Instant::now()));
        assert!(st.cached(5).is_some() && st.cached(9).is_none());
        assert!(!st.evict(&[5], std::time::Instant::now()));
    }

    /// A bounce found its block cached while another thread was choosing what to evict.
    #[test]
    fn a_block_a_bounce_used_after_it_was_chosen_stays() {
        let _own = own_budget(STREAM_CACHE_DEFAULT);
        let (_audio, st) = mono_streams(1, 40).remove(0);
        let _paused = lock(&st.gate);
        assert!(st.load(5).is_some() && st.load(9).is_some());
        std::thread::sleep(WORKER_PERIOD);
        let chosen = std::time::Instant::now();
        assert!(st.load(9).is_some());
        assert!(st.evict(&[5, 9], chosen));
        assert!(st.cached(5).is_none() && st.cached(9).is_some());
    }

    /// Many files read one after the other used to keep a full cache each.
    #[test]
    fn files_read_one_after_another_share_one_limit() {
        let own = own_budget(20 * MONO_BLOCK);
        let streams = mono_streams(8, 10);
        for (_, st) in &streams {
            (0..10).for_each(|b| assert!(st.load(b).is_some()));
        }
        assert!(held(&streams) <= 20 * MONO_BLOCK, "{} blocks", held(&streams) / MONO_BLOCK);
        assert!(streams[7].1.cached(9).is_some() && streams[0].1.cached(0).is_none(), "the oldest went first");
        assert_eq!(own.used.load(Ordering::Relaxed), held(&streams), "the count follows what is held");
        drop(streams);
        worker_step();
        let give_up = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while own.used.load(Ordering::Relaxed) > 0 {
            assert!(std::time::Instant::now() < give_up, "closed files give their memory back");
            std::thread::sleep(WORKER_PERIOD);
        }
    }

    /// With less memory than the playing files' read-ahead takes, each still has what it plays now
    /// and next, and nothing else goes over the limit.
    #[test]
    fn a_small_limit_shortens_read_ahead_before_it_touches_what_plays() {
        let own = own_budget(10 * MONO_BLOCK);
        let streams = mono_streams(4, 40);
        // Left over from an earlier read.
        (30..38).for_each(|b| assert!(streams[0].1.load(b).is_some()));
        streams.iter().for_each(|(_, st)| st.hint(5 * STREAM_BLOCK as u64, true));
        let ready = || streams.iter().all(|(_, st)| st.cached(5).is_some() && st.cached(6).is_some());
        let give_up = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while !ready() {
            assert!(std::time::Instant::now() < give_up);
            worker_step();
        }
        (0..5).for_each(|_| worker_step());
        assert!(ready() && held(&streams) <= 10 * MONO_BLOCK, "{} blocks", held(&streams) / MONO_BLOCK);
        // Too small even for that: playing goes on.
        own.limit.store(2 * MONO_BLOCK, Ordering::Relaxed);
        while held(&streams) != 8 * MONO_BLOCK {
            assert!(std::time::Instant::now() < give_up, "only what plays now and next: {} blocks", held(&streams) / MONO_BLOCK);
            own.trim();
            worker_step();
        }
        assert!(ready());
    }

    /// A file whose clip ended keeps nothing the playing ones could use.
    #[test]
    fn a_file_that_stopped_playing_gives_its_read_ahead_up() {
        let own = own_budget(9 * MONO_BLOCK);
        let streams = mono_streams(2, 40);
        let (first, second) = (&streams[0].1, &streams[1].1);
        first.hint(0, true);
        let give_up = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while !(0..=AHEAD).all(|b| first.cached(b).is_some()) {
            assert!(std::time::Instant::now() < give_up);
            worker_step();
        }
        (0..=STALE_ROUNDS).for_each(|_| next_render_round());
        second.hint(0, true);
        while !(0..=AHEAD).all(|b| second.cached(b).is_some()) {
            assert!(std::time::Instant::now() < give_up, "the stopped file made no room");
            worker_step();
        }
        assert!(held(&streams) <= own.limit.load(Ordering::Relaxed));
    }

    /// At the limit, the blocks of files that ended were dropped for the playing file's read-ahead
    /// and read again right away, over and over.
    #[test]
    fn a_full_cache_does_not_read_files_that_ended_again() {
        let _own = own_budget(40 * MONO_BLOCK);
        let read = Arc::new(AtomicUsize::new(0));
        let streams = counted_streams(7, 40, &read);
        let settle = || (0..10).for_each(|_| worker_step());
        streams.iter().take(6).for_each(|(_, st)| st.hint(0, true));
        settle();
        (0..=STALE_ROUNDS).for_each(|_| next_render_round());
        read.store(0, Ordering::Relaxed);
        for at in 0..30 {
            next_render_round();
            streams[6].1.hint(at * STREAM_BLOCK as u64, true);
            settle();
        }
        let blocks = read.load(Ordering::Relaxed) / STREAM_BLOCK;
        assert!(blocks <= 40, "{blocks} blocks read of a file of 40");
    }

    /// A bounce asks for its block once for every mixer block in it. The read-ahead of files that
    /// play, short of memory, took it away each time.
    #[test]
    fn read_ahead_leaves_a_bounce_the_block_it_is_in() {
        let _own = own_budget(40 * MONO_BLOCK);
        let read = Arc::new(AtomicUsize::new(0));
        let playing = mono_streams(6, 40);
        let bounced = counted_streams(1, 40, &read);
        read.store(0, Ordering::Relaxed);
        playing.iter().for_each(|(_, st)| st.hint(10 * STREAM_BLOCK as u64, true));
        (0..10).for_each(|_| worker_step());
        for at in 0..5 {
            for _ in 0..20 {
                assert!(bounced[0].1.load(at).is_some());
                worker_step();
            }
        }
        let blocks = read.load(Ordering::Relaxed) / STREAM_BLOCK;
        // A slow computer may take longer over a block than it is held for.
        assert!(blocks < 20, "{blocks} blocks read for 5");
    }

    /// While stopped playback's own blocks fill the memory, a bounce still keeps the block it is in.
    #[test]
    fn a_bounce_keeps_its_block_when_what_plays_fills_the_memory() {
        let _own = own_budget(8 * MONO_BLOCK);
        let playing = mono_streams(4, 40);
        playing.iter().for_each(|(_, st)| st.hint(10 * STREAM_BLOCK as u64, true));
        (0..5).for_each(|_| worker_step());
        let read = Arc::new(AtomicUsize::new(0));
        let bounced = counted_streams(3, 40, &read);
        read.store(0, Ordering::Relaxed);
        for _ in 0..20 {
            bounced.iter().for_each(|(_, st)| assert!(st.load(0).is_some()));
        }
        let blocks = read.load(Ordering::Relaxed) / STREAM_BLOCK;
        // A slow computer may take longer over a block than it is held for.
        assert!(blocks < 10, "{blocks} blocks read for 3");
    }

    /// Clips that overlap play one file from several places: in every mixer block each of them pushed
    /// out the block the next one was in, and read it again.
    #[test]
    fn a_bounce_keeps_the_block_of_every_clip_that_overlaps() {
        let _own = own_budget(8 * MONO_BLOCK);
        let playing = mono_streams(4, 40);
        playing.iter().for_each(|(_, st)| st.hint(10 * STREAM_BLOCK as u64, true));
        (0..5).for_each(|_| worker_step());
        let read = Arc::new(AtomicUsize::new(0));
        let bounced = counted_streams(3, 40, &read);
        read.store(0, Ordering::Relaxed);
        let (clips, blocks) = ([0, 10, 20, 30], 5);
        for frame in (0..blocks * STREAM_BLOCK as i64).step_by(512) {
            next_render_round();
            for (audio, _) in &bounced {
                for clip in clips {
                    let at = clip * STREAM_BLOCK as i64 + frame;
                    assert!(render_streamed(audio, |sample| assert_eq!(sample(0, at), 0.5), None));
                }
            }
        }
        let read = read.load(Ordering::Relaxed) / STREAM_BLOCK;
        let once = bounced.len() * clips.len() * blocks as usize;
        // A slow computer may take longer over a block than it is held for.
        assert!(read < 2 * once, "{read} blocks read for {once}");
        // What the clips have played doesn't stay: each keeps the block it is in, and the one it was in.
        let kept = held(&bounced) / MONO_BLOCK;
        assert!(kept <= 2 * (bounced.len() * clips.len()) as u64, "{kept} blocks kept");
    }

    /// Read-ahead that finds too little to push out pushes nothing out: a smaller block would be
    /// read again at once, and pushed out again.
    #[test]
    fn read_ahead_that_does_not_fit_leaves_the_others_their_blocks() {
        let own = own_budget(3 * MONO_BLOCK);
        let streams = mono_streams(2, 40);
        streams[0].1.hint(10 * STREAM_BLOCK as u64, true);
        (0..5).for_each(|_| worker_step());
        assert!(streams[1].1.load(0).is_some());
        std::thread::sleep(OFFLINE_HOLD);
        let before = held(&streams);
        assert!(own.take(2 * MONO_BLOCK, ESSENTIAL + 1).is_none());
        assert_eq!(held(&streams), before);
        assert!(own.take(2 * MONO_BLOCK, ESSENTIAL).is_some(), "what plays next is read all the same");
    }

    /// The room left is too small for one file's next block, but not for another's short last one.
    #[test]
    fn a_block_that_does_not_fit_does_not_hold_up_a_smaller_one() {
        let _own = own_budget(4 * MONO_BLOCK + MONO_BLOCK / 2);
        let open = |frames: usize| open_streamed_mono(Path::new("take.mxf"), 48_000, frames as u64, |_, n| Ok(vec![0.5; n]), None).unwrap();
        let audio = [open(40 * STREAM_BLOCK), open(2 * STREAM_BLOCK + STREAM_BLOCK / 2)];
        let [long, short] = [0, 1].map(|n| streamed(&audio[n]).unwrap());
        long.hint(0, true);
        short.hint(0, true);
        (0..5).for_each(|_| worker_step());
        assert!(long.cached(1).is_some() && long.cached(2).is_none());
        assert!(short.cached(2).is_some());
    }

    /// A file that can't be read any more (its drive went away) doesn't keep pushing out what the
    /// others read.
    #[test]
    fn a_file_that_fails_does_not_make_the_others_read_again() {
        let _own = own_budget(40 * MONO_BLOCK);
        let read = Arc::new(AtomicUsize::new(0));
        let streams = counted_streams(8, 40, &read);
        streams.iter().for_each(|(_, st)| st.hint(10 * STREAM_BLOCK as u64, true));
        let gone = Arc::new(AtomicBool::new(false));
        let away = Arc::clone(&gone);
        let samples = move |_, n| if away.load(Ordering::Relaxed) { Err("gone".to_string()) } else { Ok(vec![0.5; n]) };
        let audio = open_streamed_mono(Path::new("gone.mxf"), 48_000, 40 * STREAM_BLOCK as u64, samples, None).unwrap();
        gone.store(true, Ordering::Relaxed);
        (0..10).for_each(|_| worker_step());
        assert_eq!(held(&streams), 40 * MONO_BLOCK, "the others fill the memory first");
        streamed(&audio).unwrap().hint(10 * STREAM_BLOCK as u64, true);
        read.store(0, Ordering::Relaxed);
        let start = std::time::Instant::now();
        (0..100).for_each(|_| worker_step());
        // The first tries come sooner, each after twice as long.
        let sooner = u128::from((RETRY_AFTER.as_millis() / WORKER_PERIOD.as_millis()).ilog2() + 1);
        let tries = start.elapsed().as_millis() / RETRY_AFTER.as_millis() + 1 + sooner;
        let blocks = read.load(Ordering::Relaxed) / STREAM_BLOCK;
        assert!(blocks as u128 <= 4 * (tries + 1), "{blocks} blocks read again for {tries} tries");
    }

    /// One block of a file can't be read: the ones after it, and what another clip plays, still are.
    #[test]
    fn a_damaged_block_does_not_hold_up_the_rest_of_its_file() {
        let _own = own_budget(STREAM_CACHE_DEFAULT);
        let damaged = Arc::new(AtomicBool::new(false));
        let now = Arc::clone(&damaged);
        let samples = move |at: u64, n: usize| {
            if at == 7 * STREAM_BLOCK as u64 && now.load(Ordering::Relaxed) { Err("damaged".to_string()) } else { Ok(vec![0.5; n]) }
        };
        let audio = open_streamed_mono(Path::new("damaged.mxf"), 48_000, 40 * STREAM_BLOCK as u64, samples, None).unwrap();
        damaged.store(true, Ordering::Relaxed);
        let st = streamed(&audio).unwrap();
        // One clip gets to the damaged block 7 while another one plays blocks 20 and 21.
        for k in 0..2 {
            next_render_round();
            st.hint((6 + k) * STREAM_BLOCK as u64, true);
            st.hint((20 + k) * STREAM_BLOCK as u64, true);
            let start = std::time::Instant::now();
            while start.elapsed() < 2 * RETRY_AFTER {
                worker_step();
                std::thread::sleep(WORKER_PERIOD);
            }
        }
        assert_eq!([6, 7, 8, 20, 21].map(|b| st.cached(b).is_some()), [true, false, true, true, true]);
    }

    /// A drive that stumbles once is tried again at once: what plays isn't silent for longer than
    /// the stumble.
    #[test]
    fn a_read_that_fails_once_is_tried_again_soon() {
        let _own = own_budget(40 * MONO_BLOCK);
        let fails = Arc::new(AtomicUsize::new(0));
        let left = Arc::clone(&fails);
        let samples = move |_, n| {
            let busy = left.try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_sub(1)).is_ok();
            if busy { Err("busy".to_string()) } else { Ok(vec![0.5; n]) }
        };
        let audio = open_streamed_mono(Path::new("busy.mxf"), 48_000, 40 * STREAM_BLOCK as u64, samples, None).unwrap();
        let st = streamed(&audio).unwrap();
        fails.store(2, Ordering::Relaxed);
        st.hint(10 * STREAM_BLOCK as u64, true);
        let give_up = std::time::Instant::now() + std::time::Duration::from_secs(20);
        let mut waits = Vec::new();
        while st.cached(10).is_none() {
            assert!(std::time::Instant::now() < give_up);
            worker_step();
            waits.extend(lock(&st.read_failed).iter().map(|f| f.2));
        }
        assert!(!waits.is_empty() && waits.iter().all(|&w| w < RETRY_AFTER / 4), "{waits:?}");
        assert!(!lock(&st.read_failed).iter().any(|f| f.0 == 10), "a read that works starts over");
        // An offline read that works ends the wait too, not only the worker's.
        st.note_failed(20);
        assert!(st.load(20).is_some());
        assert!(!lock(&st.read_failed).iter().any(|f| f.0 == 20), "so does one made for an export");
    }

    /// After a jump with many clips on one source, the blocks that play now can be more than the
    /// cache holds for a moment: none of them is pushed out by another, which would read it again.
    #[test]
    fn what_plays_now_stays_when_it_is_more_than_the_cache_holds() {
        let _cues = cue_round();
        let _own = own_budget(STREAM_CACHE_DEFAULT);
        let streams = mono_streams(1, 400);
        let st = &streams[0].1;
        // Where eight clips played, where they play after the jump, and where the loop starts.
        for round in 0..2_u64 {
            next_render_round();
            (0..HINTS as u64).for_each(|k| st.hint((200 * round + 20 * (k + 1)) * STREAM_BLOCK as u64, true));
        }
        assert!(st.cue(0));
        let essential: Vec<u64> = st.wanted_ranked().into_iter().filter(|w| w.0 <= ESSENTIAL).map(|w| w.1).collect();
        assert!(essential.len() > STREAM_CACHE_BLOCKS, "{}", essential.len());
        essential.iter().for_each(|&idx| assert!(st.load(idx).is_some()));
        assert!(essential.iter().all(|&idx| st.cached(idx).is_some()));
        // Nor when playback is about to move to a copy of the file.
        let copy = mono_streams(1, 400);
        hand_over(&streams[0].0, &copy[0].0);
        assert!(essential.iter().all(|&idx| copy[0].1.cached(idx).is_some()));
    }

    /// The copy isn't rendered yet when the cache is trimmed: what plays stays in it all the same.
    #[test]
    fn what_was_handed_to_a_copy_stays_when_there_is_no_room() {
        let _cues = cue_round();
        let own = own_budget(1);
        let streams = mono_streams(2, 40);
        let (was, now) = (&streams[0].1, &streams[1].1);
        next_render_round();
        was.hint(10 * STREAM_BLOCK as u64, true);
        assert!(was.load(10).is_some() && was.load(11).is_some());
        hand_over(&streams[0].0, &streams[1].0);
        own.trim();
        assert!(now.cached(10).is_some() && now.cached(11).is_some());
    }

    /// Going to another file is what takes long on a hard disk.
    #[test]
    fn missing_blocks_of_a_file_are_read_in_a_row() {
        let _own = own_budget(STREAM_CACHE_DEFAULT);
        let order = Arc::new(Mutex::new(Vec::new()));
        let streams: Vec<_> = (0..4)
            .map(|n| {
                let order = Arc::clone(&order);
                let samples = move |_, len| {
                    lock(&order).push(n);
                    Ok(vec![0.5; len])
                };
                open_streamed_mono(Path::new("take.mxf"), 48_000, 40 * STREAM_BLOCK as u64, samples, None).unwrap()
            })
            .collect();
        lock(&order).clear();
        streams.iter().for_each(|a| streamed(a).unwrap().hint(10 * STREAM_BLOCK as u64, true));
        worker_step();
        let order = lock(&order);
        assert!(streams.iter().all(|a| streamed(a).unwrap().cached(10).is_some()));
        let moves = order.windows(2).filter(|w| w[0] != w[1]).count();
        assert!(moves * 2 < order.len(), "{moves} moves for {} blocks", order.len());
    }

    /// A loop that starts just before a block's end needs the next block at once, so other files'
    /// read-ahead makes room for both.
    #[test]
    fn a_full_cache_makes_room_for_the_block_after_a_loop_start() {
        let _cues = cue_round();
        let _own = own_budget(12 * MONO_BLOCK);
        let streams = mono_streams(4, 40);
        streams.iter().for_each(|(_, st)| st.hint(20 * STREAM_BLOCK as u64, true));
        (0..5).for_each(|_| worker_step());
        let cued = &streams[0].1;
        assert!(cued.cue(STREAM_BLOCK as u64 * 6 - 1));
        let give_up = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while cued.cached(5).is_none() || cued.cached(6).is_none() {
            assert!(std::time::Instant::now() < give_up);
            worker_step();
        }
    }

    #[test]
    fn a_bounce_is_the_same_with_almost_no_cache() {
        let dir = Scratch::new("tiny-budget");
        let (path, decoded) = write_wav(&dir.0, BitDepth::Int24, "wav", EncodeFormat::Wav);
        let _own = own_budget(1);
        let stub = open_streamed(&path, 48_000, 0).unwrap().unwrap();
        let range = Range::new(0, 10 * STREAM_BLOCK as i64);
        assert_eq!(render_range(&session(stub).0, range, 512), render_range(&session(decoded).0, range, 512));
    }

    /// While the stream registry is being changed, the audio thread does not wait for it: a
    /// streamed clip plays silence for that span, and every sample of it is counted as a miss.
    #[test]
    fn a_busy_registry_plays_silence_that_is_counted() {
        let dir = Scratch::new("busy");
        let (path, _) = write_wav(&dir.0, BitDepth::Int16, "wav", EncodeFormat::Wav);
        let stub = open_streamed(&path, 48_000, 0).unwrap().unwrap();
        let (disk, t) = session(Arc::clone(&stub));
        let range = Range::new(100, 100 + 512);
        let before = registry_misses();
        let out = {
            let _busy = STREAMS.write().unwrap_or_else(PoisonError::into_inner);
            std::thread::spawn(move || {
                crate::mark_audio_thread();
                render_clips(&disk, t, range)
            })
            .join()
            .unwrap()
        };
        assert!(out.iter().flatten().all(|&v| v == 0.0));
        assert!(registry_misses() >= before + 512, "each silent sample of the clip is counted");
    }

    /// Two clips that start a loop from different places of one source both keep their cued
    /// blocks wanted, so neither can be evicted before the loop comes round; a new round of cues
    /// replaces the old one.
    #[test]
    fn each_clip_cueing_a_shared_source_keeps_its_cue_until_the_next_round() {
        let _cues = cue_round();
        let dir = Scratch::new("cues");
        let (path, _) = write_wav(&dir.0, BitDepth::Int16, "wav", EncodeFormat::Wav);
        let stub = open_streamed(&path, 48_000, 0).unwrap().unwrap();
        let st = streamed(&stub).unwrap();
        let mut s = Session::default();
        s.pool.insert(SourceId(7), Arc::clone(&stub));
        for offset in [0, 3 * STREAM_BLOCK as i64] {
            let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
            let clip = Clip::audio(s.new_clip_id(), "cue", SourceId(7), offset, 0, 500);
            if let Some(pl) = s.track_mut(t).and_then(|t| t.playlist_mut()) {
                pl.clips = vec![clip];
            }
        }
        cue_streams(&s, &[0]);
        let want = st.wanted();
        assert!(want.contains(&0) && want.contains(&3), "both cued blocks are kept: {want:?}");
        let mut later = s.clone();
        later.tracks.truncate(1);
        cue_streams(&later, &[0]);
        assert!(!st.wanted().contains(&3), "a new round drops the old cue");
    }

    /// A save moves playback to the copy it wrote: what was read of the old file plays on at once.
    #[test]
    fn playback_moves_to_a_copy_of_the_file_without_a_gap() {
        let _cues = cue_round();
        let own = own_budget(STREAM_CACHE_DEFAULT);
        let dir = Scratch::new("handed");
        let (path, _) = write_wav(&dir.0, BitDepth::Int24, "wav", EncodeFormat::Wav);
        let copy = dir.0.join("copy.wav");
        std::fs::copy(&path, &copy).unwrap();
        let (old, new) = (open_streamed(&path, 48_000, 0).unwrap().unwrap(), open_streamed(&copy, 48_000, 0).unwrap().unwrap());
        let (was, now) = (streamed(&old).unwrap(), streamed(&new).unwrap());
        let _paused_was = lock(&was.gate);
        let _paused_now = lock(&now.gate);
        let (before, t) = session(Arc::clone(&old));
        let (after, _) = session(Arc::clone(&new));
        let at = STREAM_BLOCK as i64 + 100;
        let range = Range::new(at, at + 1024);
        let live = |s: Session| on_audio_thread(move || render_clips(&s, t, range));
        clear_cache(&now);
        cue_streams(&before, &[at]);
        let want = live(before);
        assert!(want[0].iter().any(|v| v.abs() > 0.1));
        let was_bytes = was.cached_bytes() as u64;
        assert!(was_bytes > 0);
        assert_eq!(own.used.load(Ordering::Relaxed), was_bytes);
        hand_over(&old, &new);
        let now_bytes = now.cached_bytes() as u64;
        assert!(now_bytes > 0);
        assert_eq!(own.used.load(Ordering::Relaxed), was_bytes + now_bytes, "handed-over blocks are accounted in the budget");
        assert_eq!(live(after), want);
        assert_eq!(now.misses(), 0);
        // Handing over again keeps existing entries without double-charging.
        hand_over(&old, &new);
        assert_eq!(own.used.load(Ordering::Relaxed), was_bytes + now_bytes);
        // Dropping `old` and then `new` returns every counted byte without leak or underflow.
        drop(_paused_was);
        drop((was, old));
        reap(&STREAMS);
        assert_eq!(own.used.load(Ordering::Relaxed), now_bytes, "dropping the old stream returns only its bytes");
        drop(_paused_now);
        drop((now, new));
        reap(&STREAMS);
        assert_eq!(own.used.load(Ordering::Relaxed), 0, "dropping both streams returns all bytes");
    }

    #[test]
    fn the_audio_thread_plays_only_cached_blocks_and_never_reads_the_file() {
        let _cues = cue_round();
        let dir = Scratch::new("live");
        let (path, decoded) = write_wav(&dir.0, BitDepth::Int24, "wav", EncodeFormat::Wav);
        let stub = open_streamed(&path, 48_000, 0).unwrap().unwrap();
        let st = streamed(&stub).unwrap();
        let (disk, t) = session(Arc::clone(&stub));
        let (full, _) = session(decoded);
        let at = STREAM_BLOCK as i64 + 100;
        let block = (at as u64 + 1_000) / STREAM_BLOCK as u64;
        let range = Range::new(at, at + 1024);
        let want = render_clips(&full, t, range);
        assert!(want[0].iter().any(|v| v.abs() > 0.1));
        let live = |s: Session| on_audio_thread(move || render_clips(&s, t, range));
        clear_cache(&st);
        let worker_period = WORKER_PERIOD;
        {
            let _hold = lock(&st.reader);
            let cold = live(disk.clone());
            assert!(cold.iter().flatten().all(|&v| v == 0.0), "nothing cached: silence, not a read on the audio thread");
            assert!(st.misses() > 0);
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while lock(&st.cache).find(block).is_none() && std::time::Instant::now() < deadline {
            std::thread::sleep(worker_period);
        }
        // From here the worker stays off this stream, so it cannot hold the cache while the audio
        // thread reads it, nor refill what the test clears.
        let _paused = lock(&st.gate);
        assert_eq!(live(disk.clone()), want, "the reader thread fetched what the audio thread asked for");
        clear_cache(&st);
        cue_streams(&disk, &[at]);
        assert!(lock(&st.cache).find(block).is_some(), "the cue read the block before it returned");
        assert_eq!(live(disk), want, "a cue fetches blocks before playback asks");
        assert!(st.cached_bytes() <= bound(&st));
    }

    /// A session changed during playback can bring a stream that has read nothing yet under the
    /// playhead: primed, it plays there at once, and a loop's start is kept for it too.
    #[test]
    fn a_new_stream_under_the_playhead_plays_at_once_when_primed() {
        let _cues = cue_round();
        let dir = Scratch::new("primed");
        let (path, decoded) = write_wav(&dir.0, BitDepth::Int24, "wav", EncodeFormat::Wav);
        let stub = open_streamed(&path, 48_000, 0).unwrap().unwrap();
        let st = streamed(&stub).unwrap();
        let _paused = lock(&st.gate);
        let (disk, t) = session(Arc::clone(&stub));
        let (full, _) = session(decoded);
        let at = STREAM_BLOCK as i64 + 100;
        let range = Range::new(at, at + 1024);
        let live = |s: Session| on_audio_thread(move || render_clips(&s, t, range));
        assert!(live(disk.clone()).iter().flatten().all(|&v| v == 0.0), "a new stream has nothing to play");
        let mut silent = disk.clone();
        silent.track_mut(t).unwrap().playlist_mut().unwrap().clips.iter_mut().for_each(|c| c.muted = true);
        prime_streams(&silent, at, None);
        assert_eq!(st.cached_bytes(), 0, "a muted clip needs nothing");
        prime_streams(&disk, at, Some(4 * STREAM_BLOCK as i64));
        assert_eq!(live(disk.clone()), render_clips(&full, t, range));
        let looped = clip_frame(&disk.track(t).unwrap().clips()[1], 2 * STREAM_BLOCK as i64 - 50, 4 * STREAM_BLOCK as i64);
        assert!(st.cues.iter().any(|c| c.load(Ordering::Relaxed) == looped), "the loop start stays cached");

        // Two clips of the new stream at the loop start each keep their own place in it.
        st.cues.iter().for_each(|c| c.store(IDLE, Ordering::Relaxed));
        st.next_cue.store(0, Ordering::Relaxed);
        let mut pair = disk.clone();
        let clips = &mut pair.track_mut(t).unwrap().playlist_mut().unwrap().clips;
        let mut other = clips[1].clone();
        let soundcraft_model::ClipContent::Audio { offset, .. } = &mut other.content else { panic!("not audio") };
        *offset = 0;
        clips.push(other);
        clear_cache(&st);
        // With the playhead after the last clip, only the loop start is read.
        prime_streams(&pair, pair.content_end(), Some(4 * STREAM_BLOCK as i64));
        let cued = st.cues.iter().filter(|c| c.load(Ordering::Relaxed) != IDLE).count();
        assert_eq!(cued, 2, "one clip left the other without its loop start");
        let start = 4 * STREAM_BLOCK as i64;
        for c in pair.track(t).unwrap().clips().iter().filter(|c| c.start <= start && start < c.end()) {
            let soundcraft_model::ClipContent::Audio { offset, .. } = c.content else { panic!("not audio") };
            let block = clip_frame(c, offset, start) / STREAM_BLOCK as u64;
            assert!(lock(&st.cache).find(block).is_some(), "the loop start in block {block} was not read");
        }

        // So does a clip the playhead is about to reach.
        clear_cache(&st);
        let soon = Range::new(3 * STREAM_BLOCK as i64 - 100, 3 * STREAM_BLOCK as i64 + 924);
        prime_streams(&disk, soon.start, None);
        let want = render_clips(&full, t, soon);
        assert!(want[0].iter().any(|v| v.abs() > 0.1));
        assert_eq!(on_audio_thread(move || render_clips(&disk, t, soon)), want);
    }

    /// The audio thread reads a stream's views while a publisher writes them back to back: a
    /// cached block is found whichever view is being written. The reads start once the publisher
    /// runs and go on until it has published many times beside them, so a busy machine cannot run
    /// them without a race. Miri (`cargo miri test`, with `-Zmiri-disable-isolation` and
    /// `-Zmiri-many-seeds`) runs it with the reordering of an ARM processor, and fewer reads.
    #[test]
    fn a_reader_racing_publications_always_finds_a_cached_block() {
        let stub = open_streamed_mono(Path::new("race.wav"), 48_000, 16, |_, n| Ok(vec![0.5; n]), None).unwrap();
        let st = streamed(&stub).unwrap();
        let _paused = lock(&st.gate);
        assert!(st.load(0).is_some());
        let stop = Arc::new(AtomicBool::new(false));
        let published = Arc::new(AtomicU64::new(0));
        let publisher = {
            let (st, stop, published) = (Arc::clone(&st), Arc::clone(&stop), Arc::clone(&published));
            std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    let cache = lock(&st.cache);
                    st.publish(&cache);
                    published.fetch_add(1, Ordering::Relaxed);
                }
            })
        };
        // A publisher that panicked is finished: both loops end, and `join` reports it.
        while published.load(Ordering::Relaxed) == 0 && !publisher.is_finished() {
            std::thread::yield_now();
        }
        let (least_reads, step, least_raced) = if cfg!(miri) { (300, 10, 20) } else { (200_000, 1_000, 1_000) };
        let first = published.load(Ordering::Relaxed);
        let before = st.misses();
        let (mut reads, mut wrong, mut raced) = (0, 0, 0);
        while (reads < least_reads || raced < least_raced) && !publisher.is_finished() {
            wrong += (0..step).filter(|_| st.reader(true).at(0, 5) != 0.5).count();
            reads += step;
            raced = published.load(Ordering::Relaxed) - first;
        }
        stop.store(true, Ordering::Relaxed);
        publisher.join().unwrap();
        assert!(reads >= least_reads && raced >= least_raced, "{reads} reads raced {raced} publications");
        assert_eq!((wrong, st.misses() - before), (0, 0), "every read found the block");
    }

    /// Two clips of one source playing where playback starts leave a cue slot for where the loop
    /// starts again.
    #[test]
    fn the_loop_start_keeps_a_cue_when_two_clips_of_a_source_play_at_the_start() {
        let _cues = cue_round();
        let dir = Scratch::new("loop-cue");
        let (mut s, st) = shared_source(&dir, 40);
        one_clip_tracks(&mut s, &[(0, block_offset(10)), (0, block_offset(20))]);
        let loop_start = 500_000;
        one_clip_tracks(&mut s, &[(loop_start, block_offset(30))]);
        let _paused = lock(&st.gate);
        cue_streams(&s, &[0, loop_start]);
        let want = st.wanted();
        assert!(want.contains(&30), "the loop start is cued: {want:?}");
        assert!(want.contains(&10) || want.contains(&20), "so is where playback starts: {want:?}");
    }

    /// While the worker holds a stream's cache (reading ahead, or storing a block), the audio
    /// thread still plays the blocks already read: a busy cache is not a buffer of silence.
    #[test]
    fn a_busy_cache_still_plays_the_blocks_already_read() {
        let _cues = cue_round();
        let dir = Scratch::new("busy-cache");
        let (path, decoded) = write_wav(&dir.0, BitDepth::Int24, "wav", EncodeFormat::Wav);
        let stub = open_streamed(&path, 48_000, 0).unwrap().unwrap();
        let st = streamed(&stub).unwrap();
        let (disk, t) = session(Arc::clone(&stub));
        let (full, _) = session(decoded);
        let at = STREAM_BLOCK as i64 + 100;
        let range = Range::new(at, at + 1024);
        let want = render_clips(&full, t, range);
        assert!(want[0].iter().any(|v| v.abs() > 0.1));
        let _paused = lock(&st.gate);
        cue_streams(&disk, &[at]);
        let before = st.misses();
        let _busy = lock(&st.cache);
        let got = on_audio_thread(move || render_clips(&disk, t, range));
        assert_eq!(got, want, "the cached block played while the cache was held");
        assert_eq!(st.misses(), before);
    }

    /// The worker's pass over the registry takes its write lock only to release a dropped
    /// source, so while every source is alive it never holds the audio thread's `try_read` off.
    #[test]
    fn a_worker_pass_with_nothing_to_release_leaves_the_registry_readable() {
        let dir = Scratch::new("reap-read");
        let (path, _) = write_wav(&dir.0, BitDepth::Int16, "wav", EncodeFormat::Wav);
        let stub = open_streamed(&path, 48_000, 0).unwrap().unwrap();
        let st = streamed(&stub).unwrap();
        let registry: RwLock<Streams> = RwLock::new(vec![(Arc::downgrade(&stub), Arc::clone(&st))]);
        let (done, finished) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            let reading = registry.read().unwrap();
            scope.spawn(|| {
                reap(&registry);
                let _ = done.send(());
            });
            // A pass that wanted the write lock would wait here until the read guard is dropped.
            assert!(finished.recv_timeout(std::time::Duration::from_secs(10)).is_ok(), "the pass waited on a reader");
            drop(reading);
        });
        assert_eq!(registry.read().unwrap().len(), 1, "a live source is kept");
        drop(stub);
        reap(&registry);
        assert!(registry.read().unwrap().is_empty(), "a dropped source is released");
    }

    fn one_clip_tracks(s: &mut Session, clips: &[(i64, i64)]) -> Vec<TrackId> {
        clips
            .iter()
            .map(|&(start, offset)| {
                let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
                let clip = Clip::audio(s.new_clip_id(), "clip", SourceId(7), offset, start, 1_000);
                if let Some(pl) = s.track_mut(t).and_then(|t| t.playlist_mut()) {
                    pl.clips = vec![clip];
                }
                t
            })
            .collect()
    }

    /// Renders `s` at `pos`, one mixer block at a time on a stand-in audio thread, until `done`.
    /// A hint is skipped while another test's dropped source has the registry locked, so a block
    /// is rendered again (a new hint round) until every hint got through.
    fn render_until(s: Session, pos: i64, done: impl Fn() -> bool + Send + Sync + 'static) {
        on_audio_thread(move || {
            let mut eng = crate::MixEngine::new(48_000.0, 512);
            let mut out = vec![vec![0.0; 512]; 2];
            for _ in 0..300 {
                eng.render(&s, pos, 512, &mut out);
                if done() {
                    break;
                }
            }
        });
    }

    fn shared_source(dir: &Scratch, blocks: usize) -> (Session, Arc<StreamedAudio>) {
        let stub = open_streamed(&write_long(&dir.0, blocks), 48_000, 0).unwrap().unwrap();
        let st = streamed(&stub).unwrap();
        let mut s = Session::default();
        s.pool.insert(SourceId(7), stub);
        (s, st)
    }

    fn block_offset(block: u64) -> i64 {
        (block * STREAM_BLOCK as u64) as i64
    }

    /// A soloed track makes a frozen return play live. When the solo ends, the return's delays are
    /// filled from its render, which can be further back than the block before the playhead.
    #[test]
    fn a_frozen_return_keeps_what_its_delays_need_while_it_plays_live() {
        struct Late(Box<dyn soundcraft_dsp::Plugin>);
        impl soundcraft_dsp::Plugin for Late {
            fn info(&self) -> &'static soundcraft_dsp::PluginInfo {
                self.0.info()
            }
            fn prepare(&mut self, sr: f32, block: usize, ch: usize) {
                self.0.prepare(sr, block, ch);
            }
            fn reset(&mut self) {
                self.0.reset();
            }
            fn set_param(&mut self, id: &str, v: f32) -> bool {
                self.0.set_param(id, v)
            }
            fn param(&self, id: &str) -> Option<f32> {
                self.0.param(id)
            }
            fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
                self.0.process(io, frames);
            }
            fn latency(&self) -> usize {
                3 * STREAM_BLOCK
            }
        }
        let dir = Scratch::new("frozen-return");
        let (mut s, st) = shared_source(&dir, 60);
        let vox = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let verb = s.add_track(TrackKind::Aux, ChannelFormat::Mono, None);
        let slot = s.track_mut(vox).unwrap();
        slot.mixer.inserts[0] = Some(soundcraft_model::Insert::new("clap:test.late"));
        slot.mixer.solo = true;
        crate::set_frozen_source(&mut s, verb, Some(SourceId(7)));
        let _paused = lock(&st.gate);
        on_audio_thread(move || {
            let mut eng = crate::MixEngine::new(48_000.0, 512);
            eng.set_external_instances(true);
            let mut gain = soundcraft_dsp::create("gain").unwrap();
            gain.prepare(48_000.0, 512, 1);
            eng.adopt(vec![crate::PreparedInstance {
                track: vox,
                slot: 0,
                id: "clap:test.late".into(),
                ch: 1,
                plugin: Box::new(Late(gain)),
                values: None,
            }]);
            let mut out = vec![vec![0.0f32; 512]; 2];
            for n in 0..3 {
                eng.render(&s, block_offset(50) + 512 * n, 512, &mut out);
            }
        });
        let want = st.wanted();
        assert!((47..=51).all(|b| want.contains(&b)), "{want:?}");
    }

    /// Clips of one source playing in the same block each keep their read-ahead: one clip's
    /// hint does not push another's out. The clips are further apart than one clip's read-ahead,
    /// so each block wanted comes from its own clip's hint.
    #[test]
    fn every_clip_playing_a_shared_source_is_read_ahead() {
        let _own = own_budget(STREAM_CACHE_DEFAULT);
        let dir = Scratch::new("hints");
        let at: Vec<u64> = (0..6).map(|k| 1 + 6 * k).collect();
        let (mut s, st) = shared_source(&dir, 40);
        one_clip_tracks(&mut s, &at.iter().map(|&b| (0, block_offset(b))).collect::<Vec<_>>());
        let (hinted, blocks) = (Arc::clone(&st), at.clone());
        render_until(s, 0, move || blocks.iter().all(|b| hinted.wanted().contains(&(b + 1))));
        let want = st.wanted();
        for b in at {
            assert!(want.contains(&(b + 1)), "the clip playing block {b} has its next block wanted: {want:?}");
        }
        assert!(want.len() <= STREAM_CACHE_BLOCKS);
    }

    /// An audio track hears its input instead of its clips while it records without a punch range,
    /// or while its input is monitored. A clip behind that is read ahead all the same, so it sounds
    /// from the first sample after a punch-out on the fly.
    #[test]
    fn a_clip_behind_a_punch_out_is_read_before_it_is_heard() {
        // (built anew on each attempt)
        let silent_after = |armed: bool, option: bool, monitor: bool, bus: bool, direct: bool| {
            on_audio_thread(move || {
                let stub = open_streamed_mono(Path::new("take.mxf"), 48_000, 12 * STREAM_BLOCK as u64, |_, n| Ok(vec![0.5; n]), None).unwrap();
                let st = streamed(&stub).unwrap();
                let mut s = Session::default();
                s.pool.insert(SourceId(7), stub);
                s.edit.click = false;
                let t = one_clip_tracks(&mut s, &[(0, 0)])[0];
                s.edit.set_flag(crate::MONITOR_ARMED_INPUT, option);
                if bus {
                    let input = s.add_bus("Mix", ChannelFormat::Mono);
                    s.track_mut(t).unwrap().mixer.input = soundcraft_model::Route::Bus(input);
                }
                let track = s.track_mut(t).unwrap();
                track.playlist_mut().unwrap().clips[0].length = block_offset(12);
                (track.mixer.record_arm, track.mixer.input_monitor) = (armed, monitor);
                s.edit.set_flag("options.low_latency_monitoring", direct);
                let mut eng = crate::MixEngine::new(48_000.0, 512);
                eng.direct_monitor_available = direct;
                let mut out = vec![vec![0.0; 512]; 2];
                (eng.recording, eng.input) = (armed, vec![vec![0.0; 512]]);
                let punch_out = block_offset(5);
                // (again until the block behind the punch-out was read, for as long as a slow disk may take)
                for _ in 0..500 {
                    eng.render(&s, punch_out - 512, 512, &mut out);
                    if st.cached(5).is_some() {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
                let replaced = armed || monitor;
                assert!(!replaced || out[0].iter().all(|v| *v == 0.0), "the input replaces the clip until then");
                eng.recording = false;
                s.track_mut(t).unwrap().mixer.input_monitor = false;
                eng.render(&s, punch_out, 512, &mut out);
                out[0].iter().filter(|v| **v == 0.0).count()
            })
        };
        assert_eq!(silent_after(false, false, false, false, false), 0, "an unarmed track plays on");
        assert_eq!(silent_after(true, true, false, true, false), 0, "an armed track monitoring its bus");
        for (armed, option, monitor) in [(true, false, false), (true, true, false), (false, false, true)] {
            for direct in [false, true] {
                let silent = silent_after(armed, option, monitor, false, direct);
                assert_eq!(silent, 0, "armed {armed}, option {option}, monitored {monitor}, by the interface {direct}");
            }
        }
    }

    /// A short loop renders the same position on every pass. Each pass is still a new round, so
    /// a clip moved into the loop between passes gets its read-ahead.
    #[test]
    fn a_block_at_the_same_position_again_starts_a_new_hint_round() {
        let _own = own_budget(STREAM_CACHE_DEFAULT);
        let dir = Scratch::new("same-pos");
        let at: Vec<u64> = (0..HINTS as u64).map(|k| 4 * k).collect();
        let (mut s, st) = shared_source(&dir, 40);
        one_clip_tracks(&mut s, &at.iter().map(|&b| (0, block_offset(b))).collect::<Vec<_>>());
        let (hinted, blocks) = (Arc::clone(&st), at.clone());
        render_until(s.clone(), 0, move || blocks.iter().all(|b| hinted.wanted().contains(b)));
        assert!(at.iter().all(|b| st.wanted().contains(b)), "{:?}", st.wanted());
        let moved = 36;
        let first = s.tracks[0].id;
        if let Some(pl) = s.track_mut(first).and_then(|t| t.playlist_mut()) {
            pl.clips[0].content = soundcraft_model::ClipContent::Audio { source: SourceId(7), offset: block_offset(moved) };
        }
        let hinted = Arc::clone(&st);
        render_until(s, 0, move || hinted.wanted().contains(&moved));
        assert!(st.wanted().contains(&moved), "the moved clip is read ahead: {:?}", st.wanted());
    }

    /// Clips about to start never take the read-ahead of a clip that plays, even when there are
    /// more of them than hint slots and they come first in the mix.
    #[test]
    fn a_playing_clip_is_read_ahead_before_clips_about_to_start() {
        let _own = own_budget(STREAM_CACHE_DEFAULT);
        let dir = Scratch::new("playing-first");
        let (mut s, st) = shared_source(&dir, 40);
        let upcoming: Vec<(i64, i64)> = (0..HINTS as u64).map(|k| (600, block_offset(2 * k))).collect();
        one_clip_tracks(&mut s, &upcoming);
        let playing = 30;
        one_clip_tracks(&mut s, &[(0, block_offset(playing))]);
        let hinted = Arc::clone(&st);
        render_until(s, 0, move || hinted.wanted().contains(&playing));
        assert!(st.wanted().contains(&playing), "{:?}", st.wanted());
    }

    /// A clip that starts in the next block gets its first block read before it plays, not on its
    /// first (silent) buffer.
    #[test]
    fn a_clip_about_to_start_is_read_ahead_before_it_plays() {
        let _own = own_budget(STREAM_CACHE_DEFAULT);
        let dir = Scratch::new("upcoming");
        let stub = open_streamed(&write_long(&dir.0, 6), 48_000, 0).unwrap().unwrap();
        let st = streamed(&stub).unwrap();
        let mut s = Session::default();
        s.pool.insert(SourceId(7), Arc::clone(&stub));
        one_clip_tracks(&mut s, &[(2_000, 4 * STREAM_BLOCK as i64)]);
        // A hint is skipped while another test has the registry locked, which can take long on a
        // busy computer; the blocks before the clip each hint again, as playback renders them.
        let hinted = Arc::clone(&st);
        on_audio_thread(move || {
            let mut eng = crate::MixEngine::new(48_000.0, 512);
            let mut out = vec![vec![0.0; 512]; 2];
            let started = std::time::Instant::now();
            for pos in (0..1_536).step_by(512).cycle().take_while(|_| started.elapsed() < BUSY_LIMIT) {
                eng.render(&s, pos, 512, &mut out);
                if hinted.wanted().contains(&4) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        });
        assert!(st.wanted().contains(&4), "{:?}", st.wanted());
    }

    /// A session of many long takes plays in real time without a dropout: the audio thread
    /// renders 64 streamed sources for thousands of small callbacks while the worker reads ahead
    /// of all of them, from the cue at the start on. No sample is played as silence, neither
    /// because a stream's cache was busy nor because its block was not read in time.
    #[test]
    fn sixty_four_streams_play_in_real_time_without_a_miss() {
        const STREAMS_PLAYED: usize = 64;
        const CALLBACK: usize = 128;
        const BLOCKS: usize = 8;
        let _cues = cue_round();
        let dir = Scratch::new("sixty-four");
        let mut s = Session::default();
        let mut streams = Vec::new();
        for i in 0..STREAMS_PLAYED {
            let buf = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; BLOCKS * STREAM_BLOCK]] };
            let bytes = craft_audio::encode(&buf, &EncodeOptions::new(EncodeFormat::Wav).with_bit_depth(BitDepth::Int16)).unwrap();
            let path = dir.0.join(format!("take-{i}.wav"));
            std::fs::write(&path, &bytes).unwrap();
            let stub = open_streamed(&path, 48_000, 0).unwrap().unwrap();
            streams.push(streamed(&stub).unwrap());
            let id = SourceId(1_000 + i as u64);
            s.pool.insert(id, stub);
            let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
            let clip = Clip::audio(s.new_clip_id(), "take", id, 0, 0, (BLOCKS * STREAM_BLOCK) as i64);
            if let Some(pl) = s.track_mut(t).and_then(|t| t.playlist_mut()) {
                pl.clips = vec![clip];
            }
        }
        // Six blocks of playback, ending before the read-ahead runs past the files.
        let callbacks = 6 * STREAM_BLOCK / CALLBACK;
        let misses = |streams: &[Arc<StreamedAudio>]| streams.iter().map(|st| st.misses()).sum::<u64>();
        // Another test that registers or drops a source holds the registry for a moment, and the
        // audio thread then plays silence on purpose; play again from cold caches when that
        // happened on this test's audio thread.
        for attempt in 0.. {
            streams.iter().for_each(|st| clear_cache(st));
            let before = misses(&streams);
            cue_streams(&s, &[0]);
            let played = s.clone();
            let registry_here = std::thread::spawn(move || {
                crate::mark_audio_thread();
                let mut eng = crate::MixEngine::new(48_000.0, CALLBACK);
                let mut out = vec![vec![0.0; CALLBACK]; 2];
                let start = std::time::Instant::now();
                for n in 0..callbacks {
                    let due = start + std::time::Duration::from_secs_f64((n * CALLBACK) as f64 / 48_000.0);
                    if let Some(wait) = due.checked_duration_since(std::time::Instant::now()) {
                        std::thread::sleep(wait);
                    }
                    eng.render(&played, (n * CALLBACK) as i64, CALLBACK, &mut out);
                }
                REGISTRY_MISSES_HERE.with(std::cell::Cell::get)
            })
            .join()
            .unwrap();
            assert_eq!(misses(&streams) - before, 0, "every streamed sample was cached when the audio thread played it");
            if registry_here == 0 || attempt == 3 {
                assert_eq!(registry_here, 0, "the audio thread always reached the streams");
                break;
            }
        }
    }

    /// A clip about to start whose effects read it already asks like one that plays. Otherwise clips that start
    /// later can keep its first block from being read in time.
    #[test]
    fn a_clip_its_effects_read_ahead_is_read_before_clips_that_start_later() {
        let dir = Scratch::new("lookahead-first");
        let (mut s, st) = shared_source(&dir, 40);
        let later: Vec<(i64, i64)> = (0..HINTS as u64).map(|k| (5_000, block_offset(2 * k))).collect();
        one_clip_tracks(&mut s, &later);
        // Starts 88 samples after the first block of 512, and is read 480 samples ahead.
        let soon = 30;
        let t = one_clip_tracks(&mut s, &[(600, block_offset(soon))])[0];
        let clip = s.track(t).unwrap().clips()[0].id.0;
        s.edit.values.insert(format!("clip_fx.{clip}.comp.lookahead"), 10.0);
        let hinted = Arc::clone(&st);
        render_until(s, 0, move || hinted.wanted().contains(&soon));
        assert!(st.wanted().contains(&soon), "{:?}", st.wanted());
    }
}
