//! Runtime access to verified, mono, session-rate recordings. No cache state is serialized.
use super::SourceAudio;
use craft_audio::AudioBuffer;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock, RwLock};

/// Frames in one mono playback page.
pub const AUDIO_PAGE_FRAMES: usize = 32_768;
/// Capacity of each of the transport and foreground page caches.
pub const AUDIO_CACHE_PAGES: usize = 256;

/// A host-owned reader supplies verified ranges without retaining decoded PCM.
pub trait MonoReader: Send + Sync + std::fmt::Debug {
    fn read(&self, start: usize, frames: usize) -> std::io::Result<Vec<f32>>;
    /// Check the backing recording on a host control thread during a catalog refresh.
    fn is_current(&self) -> bool {
        true
    }
}

#[derive(Debug)]
pub struct PagedAudio {
    first_key: u64,
    frames: usize,
    rate: u32,
    reader: Box<dyn MonoReader>,
    whole: OnceLock<Arc<SourceAudio>>,
    /// Held while the whole recording is built, so concurrent first callers build it once.
    building: Mutex<()>,
    error: OnceLock<String>,
    misses: AtomicU64,
}

struct Slot {
    key: AtomicU64,
    touched: AtomicU64,
    data: RwLock<Option<Arc<SourceAudio>>>,
}

/// Fixed-size caches. Offline rendering/waveforms cannot evict the transport's lookahead.
/// A hit only reads its slot. File access and eviction occur on non-realtime callers.
struct Cache {
    slots: Vec<Slot>,
    clock: AtomicU64,
    writer: Mutex<()>,
}
impl Cache {
    fn new() -> Self {
        Self {
            slots: (0..AUDIO_CACHE_PAGES).map(|_| Slot { key: 0.into(), touched: 0.into(), data: RwLock::new(None) }).collect(),
            clock: 1.into(),
            writer: Mutex::new(()),
        }
    }
    fn with<T>(&self, key: u64, visit: impl FnOnce(&SourceAudio) -> T) -> Option<T> {
        let slot = self.slots.iter().find(|s| s.key.load(Ordering::Acquire) == key)?;
        let guard = slot.data.try_read().ok()?;
        if slot.key.load(Ordering::Acquire) != key {
            return None;
        }
        slot.touched.store(self.clock.fetch_add(1, Ordering::Relaxed), Ordering::Relaxed);
        Some(visit(guard.as_deref()?))
    }
    fn load(&self, audio: &PagedAudio, page: usize) -> std::io::Result<Arc<SourceAudio>> {
        let key = audio.key(page).ok_or_else(|| std::io::Error::other("page outside recording"))?;
        let get = || {
            let slot = self.slots.iter().find(|s| s.key.load(Ordering::Acquire) == key)?;
            let data = slot.data.read().ok()?;
            if slot.key.load(Ordering::Acquire) != key {
                return None;
            }
            slot.touched.store(self.clock.fetch_add(1, Ordering::Relaxed), Ordering::Relaxed);
            data.clone()
        };
        if let Some(hit) = get() {
            return Ok(hit);
        }
        let start = page * AUDIO_PAGE_FRAMES;
        let count = (audio.frames - start).min(AUDIO_PAGE_FRAMES);
        let samples = audio.reader.read(start, count)?;
        if samples.len() != count {
            return Err(std::io::Error::other("short audio page"));
        }
        let new = Arc::new(SourceAudio::new(AudioBuffer { sample_rate: audio.rate, channels: vec![samples] }));
        let _writer = self.writer.lock().map_err(|_| std::io::Error::other("audio cache unavailable"))?;
        if let Some(hit) = get() {
            return Ok(hit);
        }
        let slot = self.slots.iter().min_by_key(|s| s.touched.load(Ordering::Relaxed)).ok_or_else(|| std::io::Error::other("empty audio cache"))?;
        let mut data = slot.data.write().map_err(|_| std::io::Error::other("audio cache unavailable"))?;
        *data = Some(new.clone());
        slot.key.store(key, Ordering::Release);
        slot.touched.store(self.clock.fetch_add(1, Ordering::Relaxed), Ordering::Relaxed);
        Ok(new)
    }
}
static PLAYBACK: LazyLock<Cache> = LazyLock::new(Cache::new);
static OFFLINE: LazyLock<Cache> = LazyLock::new(Cache::new);

impl PagedAudio {
    pub fn new(rate: u32, frames: usize, reader: Box<dyn MonoReader>) -> std::io::Result<Self> {
        if frames == 0 || rate == 0 {
            return Err(std::io::Error::other("invalid recording dimensions"));
        }
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let pages = frames.div_ceil(AUDIO_PAGE_FRAMES) as u64;
        let mut first_key = NEXT.load(Ordering::Relaxed);
        loop {
            let next = first_key.checked_add(pages).ok_or_else(|| std::io::Error::other("audio page IDs exhausted"))?;
            match NEXT.compare_exchange_weak(first_key, next, Ordering::Relaxed, Ordering::Relaxed) {
                Ok(_) => break,
                Err(changed) => first_key = changed,
            }
        }
        LazyLock::force(&PLAYBACK);
        Ok(Self { first_key, frames, rate, reader, whole: OnceLock::new(), building: Mutex::new(()), error: OnceLock::new(), misses: 0.into() })
    }
    fn key(&self, page: usize) -> Option<u64> {
        (page < self.frames.div_ceil(AUDIO_PAGE_FRAMES)).then(|| self.first_key + page as u64)
    }
    pub fn frames(&self) -> usize {
        self.frames
    }
    pub fn page(&self, page: usize) -> std::io::Result<Arc<SourceAudio>> {
        self.load(&OFFLINE, page)
    }
    fn load(&self, cache: &Cache, page: usize) -> std::io::Result<Arc<SourceAudio>> {
        // A page past the end is the caller's mistake, not a failed read: it must not mark the
        // recording unavailable.
        if self.key(page).is_none() {
            return Err(std::io::Error::other("page outside recording"));
        }
        if let Some(error) = self.error.get() {
            return Err(std::io::Error::other(error.clone()));
        }
        cache.load(self, page).inspect_err(|e| {
            self.error.get_or_init(|| e.to_string());
        })
    }
    pub fn error(&self) -> Option<&str> {
        self.error.get().map(String::as_str)
    }
    pub fn is_current(&self) -> bool {
        self.error().is_none() && self.reader.is_current()
    }
    pub fn misses(&self) -> u64 {
        self.misses.load(Ordering::Relaxed)
    }
    pub fn prefetch(&self, page: usize) -> std::io::Result<()> {
        self.load(&PLAYBACK, page).map(drop)
    }
    /// The visitor borrows a pinned page. No allocation, file I/O, blocking lock or last-Arc drop on the callback.
    pub fn with_ready<T>(&self, page: usize, f: impl FnOnce(&SourceAudio) -> T) -> Option<T> {
        let hit = if self.error.get().is_none() { PLAYBACK.with(self.key(page)?, f) } else { None };
        if hit.is_none() {
            self.misses.fetch_add(1, Ordering::Relaxed);
        }
        hit
    }
    /// The whole recording, built once. After a failed read it is unavailable, even if it was
    /// built before the failure, so a cached copy is never served or saved as current audio.
    fn materialize(&self) -> Option<&Arc<SourceAudio>> {
        if self.error.get().is_some() {
            return None;
        }
        if let Some(full) = self.whole.get() {
            return Some(full);
        }
        let _building = self.building.lock().ok()?;
        if let Some(full) = self.whole.get() {
            return Some(full);
        }
        let mut samples = Vec::new();
        samples.try_reserve_exact(self.frames).ok()?;
        for n in 0..self.frames.div_ceil(AUDIO_PAGE_FRAMES) {
            samples.extend_from_slice(self.page(n).ok()?.channel(0)?);
        }
        let _ = self.whole.set(Arc::new(SourceAudio::new(AudioBuffer { sample_rate: self.rate, channels: vec![samples] })));
        self.whole.get()
    }
}

#[derive(Clone, Debug)]
pub enum PoolAudio {
    Resident(Arc<SourceAudio>),
    Paged(Arc<PagedAudio>),
}
impl From<Arc<SourceAudio>> for PoolAudio {
    fn from(a: Arc<SourceAudio>) -> Self {
        Self::Resident(a)
    }
}
impl PoolAudio {
    pub fn frames(&self) -> usize {
        match self {
            Self::Resident(a) => a.frames(),
            Self::Paged(a) => a.frames,
        }
    }
    pub fn channels(&self) -> u16 {
        match self {
            Self::Resident(a) => a.buffer.num_channels(),
            Self::Paged(_) => 1,
        }
    }
    pub fn rate(&self) -> u32 {
        match self {
            Self::Resident(a) => a.buffer.sample_rate,
            Self::Paged(a) => a.rate,
        }
    }
    pub fn error(&self) -> Option<&str> {
        match self {
            Self::Resident(_) => None,
            Self::Paged(a) => a.error(),
        }
    }
    pub fn ready_full(&self) -> Option<&Arc<SourceAudio>> {
        match self {
            Self::Resident(a) => Some(a),
            Self::Paged(a) => a.whole.get().filter(|_| a.error().is_none()),
        }
    }
    pub(super) fn full(&self) -> Option<&Arc<SourceAudio>> {
        match self {
            Self::Resident(a) => Some(a),
            Self::Paged(a) => a.materialize(),
        }
    }
    pub(super) fn same(&self, rhs: &Self) -> bool {
        match (self, rhs) {
            (Self::Resident(a), Self::Resident(b)) => Arc::ptr_eq(a, b),
            (Self::Paged(a), Self::Paged(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{SourceId, SourcePool};
    use std::sync::atomic::AtomicBool;

    /// A recording whose sample `n` is `n` (scaled), logging each range it is asked for.
    #[derive(Debug, Default)]
    struct Recording {
        frames: usize,
        reads: Reads,
        fail: Arc<AtomicBool>,
    }
    impl MonoReader for Recording {
        fn read(&self, start: usize, frames: usize) -> std::io::Result<Vec<f32>> {
            self.reads.lock().unwrap().push((start, frames));
            if self.fail.load(Ordering::Relaxed) {
                return Err(std::io::Error::other("drive disconnected"));
            }
            Ok((start..(start + frames).min(self.frames)).map(|n| n as f32 / 1e6).collect())
        }
    }
    type Reads = Arc<Mutex<Vec<(usize, usize)>>>;

    fn paged(frames: usize) -> (Arc<PagedAudio>, Reads, Arc<AtomicBool>) {
        let rec = Recording { frames, ..Default::default() };
        let (reads, fail) = (rec.reads.clone(), rec.fail.clone());
        (Arc::new(PagedAudio::new(48_000, frames, Box::new(rec)).unwrap()), reads, fail)
    }

    #[test]
    fn a_page_reads_only_its_range_and_the_last_page_is_short() {
        let frames = AUDIO_PAGE_FRAMES * 2 + 100;
        let (audio, reads, _) = paged(frames);
        let last = audio.page(2).unwrap();
        assert_eq!(last.frames(), 100);
        assert_eq!(last.channel(0).unwrap()[0], (2 * AUDIO_PAGE_FRAMES) as f32 / 1e6);
        assert_eq!(*reads.lock().unwrap(), [(2 * AUDIO_PAGE_FRAMES, 100)], "only the requested page is read");
        audio.page(2).unwrap();
        assert_eq!(reads.lock().unwrap().len(), 1, "a cached page is not read again");
        assert!(audio.page(3).is_err(), "a page past the recording is refused");
        assert!(audio.error().is_none() && audio.page(0).is_ok(), "an out-of-range request does not mark the recording unavailable");
    }

    #[test]
    fn a_failed_read_is_sticky_and_the_source_stops_counting_as_available() {
        let (audio, reads, fail) = paged(AUDIO_PAGE_FRAMES * 3);
        let mut pool = SourcePool::default();
        pool.insert(SourceId(1), PoolAudio::Paged(audio.clone()));
        assert!(pool.contains(SourceId(1)));
        fail.store(true, Ordering::Relaxed);
        assert!(audio.page(1).is_err());
        assert!(audio.error().is_some() && !audio.is_current());
        fail.store(false, Ordering::Relaxed);
        let before = reads.lock().unwrap().len();
        assert!(audio.page(0).is_err(), "the error stays after the drive returns");
        assert_eq!(reads.lock().unwrap().len(), before, "no further reads after an error");
        assert!(!pool.contains(SourceId(1)));
    }

    #[test]
    fn the_realtime_path_only_sees_prefetched_pages() {
        let (audio, reads, _) = paged(AUDIO_PAGE_FRAMES * 2);
        assert_eq!(audio.with_ready(1, |p| p.frames()), None, "an unfetched page is a miss, not a read");
        assert!(reads.lock().unwrap().is_empty());
        assert!(audio.misses() > 0);
        audio.prefetch(1).unwrap();
        assert_eq!(audio.with_ready(1, |p| p.frames()), Some(AUDIO_PAGE_FRAMES));
        assert_eq!(reads.lock().unwrap().len(), 1, "the ready page was read once, by prefetch");
    }

    #[test]
    fn the_pool_inspects_a_paged_source_without_reading_and_materializes_it_once() {
        let frames = AUDIO_PAGE_FRAMES + 7;
        let (audio, reads, _) = paged(frames);
        let mut pool = SourcePool::default();
        pool.insert(SourceId(2), PoolAudio::Paged(audio));
        let media = pool.media(SourceId(2)).unwrap();
        assert_eq!((media.frames(), media.channels(), media.rate()), (frames, 1, 48_000));
        assert!(media.ready_full().is_none() && reads.lock().unwrap().is_empty(), "inspection reads nothing");
        let full = pool.get(SourceId(2)).unwrap().clone();
        assert_eq!(full.frames(), frames);
        assert_eq!(full.channel(0).unwrap()[frames - 1], (frames - 1) as f32 / 1e6);
        let after = reads.lock().unwrap().len();
        assert!(Arc::ptr_eq(pool.get(SourceId(2)).unwrap(), &full));
        assert_eq!(reads.lock().unwrap().len(), after, "the whole recording is materialized once");
    }
}
