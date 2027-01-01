use super::{
    Arc, AtomicI32, AtomicU32, AtomicU64, Class, ComWrapper, IBStreamTrait, IEventListTrait, IParamValueQueueTrait, IParameterChangesTrait,
    MAX_BUS_CHANNELS, MAX_BUSES, MAX_STATE_BYTES, Mutex, Ordering, PoisonError, c_void, sb, sv,
};
use soundcraft_dsp::{SysExQueue, SysExSpan};
use std::cmp::Reverse;

/// Points one input queue holds per block. Host values and controller points for one parameter
/// rarely number more than a few per block; a fuller queue keeps the latest state (see
/// [`ParamQueue::insert`]).
pub(crate) const QUEUE_POINTS: usize = 8;

/// A point the host has for one `process` call, before it has a queue.
#[derive(Debug, Clone, Copy)]
pub(super) struct HostPoint {
    pub offset: i32,
    /// Which host call made it (see [`Point::order`]).
    pub order: u64,
    /// Its place as handed over, to tell apart points of one call order.
    pub seq: usize,
    pub id: u32,
    pub value: f64,
}

/// One automation point.
#[derive(Default)]
struct Point {
    offset: AtomicI32,
    value: AtomicU64,
    /// Which host call made it, so the later call wins at a shared offset.
    order: AtomicU64,
}

impl Point {
    fn read(&self) -> (i32, u64, u64) {
        (self.offset.load(Ordering::Relaxed), self.value.load(Ordering::Relaxed), self.order.load(Ordering::Relaxed))
    }

    fn write(&self, (offset, value, order): (i32, u64, u64)) {
        self.offset.store(offset, Ordering::Relaxed);
        self.value.store(value, Ordering::Relaxed);
        self.order.store(order, Ordering::Relaxed);
    }
}

/// One parameter's points for one block, sorted by offset, in its own part of the pool's storage,
/// which never grows. The host may add several points (a host value and controller points); of a
/// plugin's output changes only the last is kept.
pub(crate) struct ParamQueue {
    id: AtomicU32,
    /// The storage of the whole pool; this queue's part is `first..first + cap`.
    pool: Arc<[Point]>,
    first: usize,
    cap: usize,
    points: AtomicI32,
}

impl ParamQueue {
    fn slots(&self) -> &[Point] {
        self.pool.get(self.first..self.first.saturating_add(self.cap)).unwrap_or(&[])
    }

    /// The points in use, in offset order.
    fn used(&self) -> &[Point] {
        let n = usize::try_from(self.points.load(Ordering::Relaxed)).unwrap_or(0);
        let slots = self.slots();
        slots.get(..n).unwrap_or(slots)
    }

    /// Adds a point in offset order. At an offset that already has one, the later call (higher
    /// `order`) wins, whichever arrives first. When full, the new point takes the place of the
    /// point just before it, so the parameter still ends the block where the latest calls put
    /// it; a point earlier than all of them is dropped.
    fn insert(&self, offset: i32, value: f64, order: u64) {
        let (used, slots) = (self.used(), self.slots());
        let new = (offset, value.to_bits(), order);
        let at = used.iter().position(|p| p.read().0 >= offset).unwrap_or(used.len());
        if let Some(there) = used.get(at)
            && there.read().0 == offset
        {
            if order >= there.read().2 {
                there.write(new);
            }
        } else if let Some(moved) = slots.get(at..=used.len()) {
            for pair in moved.windows(2).rev() {
                if let [from, to] = pair {
                    to.write(from.read());
                }
            }
            if let Some(p) = moved.first() {
                p.write(new);
            }
            self.points.store(i32::try_from(used.len() + 1).unwrap_or(i32::MAX), Ordering::Relaxed);
        } else if let Some(before) = at.checked_sub(1).and_then(|i| used.get(i)) {
            before.write(new);
        }
    }
}

impl Class for ParamQueue {
    type Interfaces = (sv::IParamValueQueue,);
}

impl IParamValueQueueTrait for ParamQueue {
    unsafe fn getParameterId(&self) -> sv::ParamID {
        self.id.load(Ordering::Relaxed)
    }
    unsafe fn getPointCount(&self) -> sb::int32 {
        self.points.load(Ordering::Relaxed)
    }
    unsafe fn getPoint(&self, index: sb::int32, offset: *mut sb::int32, value: *mut sv::ParamValue) -> sb::tresult {
        let Some(point) = usize::try_from(index).ok().and_then(|i| self.used().get(i)) else {
            return sb::kInvalidArgument;
        };
        // SAFETY: out-pointers from the plugin (or null, handled).
        if let (Some(o), Some(v)) = (unsafe { offset.as_mut() }, unsafe { value.as_mut() }) {
            let (at, bits, _) = point.read();
            *o = at;
            *v = f64::from_bits(bits);
            sb::kResultOk
        } else {
            sb::kInvalidArgument
        }
    }
    unsafe fn addPoint(&self, offset: sb::int32, value: sv::ParamValue, index: *mut sb::int32) -> sb::tresult {
        // The plugin's last point is the one kept.
        let Some(point) = self.slots().first() else { return sb::kOutOfMemory };
        point.write((offset, value.to_bits(), 0));
        self.points.store(1, Ordering::Relaxed);
        // SAFETY: out-pointer from the plugin (or null, handled).
        if let Some(i) = unsafe { index.as_mut() } {
            *i = 0;
        }
        sb::kResultOk
    }
}

/// A fixed pool of parameter queues (`IParameterChanges`), reused every block.
pub(crate) struct ParamChanges {
    pub(super) queues: Vec<ComWrapper<ParamQueue>>,
    count: AtomicI32,
}

impl Class for ParamChanges {
    type Interfaces = (sv::IParameterChanges,);
}

impl ParamChanges {
    /// `cap` queues of `points` points each, all points in one allocation.
    pub(super) fn new(cap: usize, points: usize) -> ParamChanges {
        let pool: Arc<[Point]> = (0..cap.saturating_mul(points)).map(|_| Point::default()).collect();
        let queue = |i: usize| ParamQueue {
            id: AtomicU32::new(0),
            pool: Arc::clone(&pool),
            first: i.saturating_mul(points),
            cap: points,
            points: AtomicI32::new(0),
        };
        ParamChanges { queues: (0..cap).map(|i| ComWrapper::new(queue(i))).collect(), count: AtomicI32::new(0) }
    }

    pub(super) fn clear(&self) {
        self.count.store(0, Ordering::Relaxed);
    }

    /// Finds or adds the queue for `id`; `None` when the pool is full.
    fn queue_for(&self, id: u32) -> Option<(i32, &ParamQueue)> {
        let n = self.count.load(Ordering::Relaxed).max(0);
        for (i, q) in self.queues.iter().enumerate().take(n as usize) {
            if q.id.load(Ordering::Relaxed) == id {
                return Some((i32::try_from(i).ok()?, q));
            }
        }
        let q = self.queues.get(n as usize)?;
        q.id.store(id, Ordering::Relaxed);
        q.points.store(0, Ordering::Relaxed);
        self.count.store(n + 1, Ordering::Relaxed);
        Some((n, q))
    }

    /// Host side: the points of one call. A plugin may apply equal offsets queue by queue, so only
    /// the latest write of a parameter at an offset takes part, and queues are made in the order of
    /// the points that remain: by offset, then by call. A queue keeps its place for its later
    /// points. Sorts `points` in place, without allocating.
    pub(super) fn set_all(&self, points: &mut Vec<HostPoint>) {
        points.sort_unstable_by_key(|p| (p.offset, p.id, Reverse((p.order, p.seq))));
        points.dedup_by_key(|p| (p.offset, p.id));
        points.sort_unstable_by_key(|p| (p.offset, p.order, p.seq));
        for p in points.iter() {
            self.set(p.id, p.offset, p.value, p.order);
        }
    }

    /// Host side: a point for `id` at `offset`, made by the `order`-th call (see
    /// [`ParamQueue::insert`]).
    pub(super) fn set(&self, id: u32, offset: i32, value: f64, order: u64) {
        if let Some((_, q)) = self.queue_for(id) {
            q.insert(offset, value, order);
        }
    }

    fn queue_ptr(&self, index: usize) -> *mut sv::IParamValueQueue {
        self.queues.get(index).and_then(|q| q.as_com_ref::<sv::IParamValueQueue>()).map_or(std::ptr::null_mut(), |r| r.as_ptr())
    }
}

impl IParameterChangesTrait for ParamChanges {
    unsafe fn getParameterCount(&self) -> sb::int32 {
        self.count.load(Ordering::Relaxed)
    }
    unsafe fn getParameterData(&self, index: sb::int32) -> *mut sv::IParamValueQueue {
        if index < 0 || index >= self.count.load(Ordering::Relaxed) {
            return std::ptr::null_mut();
        }
        self.queue_ptr(index as usize)
    }
    unsafe fn addParameterData(&self, id: *const sv::ParamID, index: *mut sb::int32) -> *mut sv::IParamValueQueue {
        // SAFETY: in-pointer from the plugin (or null, handled).
        let Some(&id) = (unsafe { id.as_ref() }) else { return std::ptr::null_mut() };
        let Some((i, _)) = self.queue_for(id) else { return std::ptr::null_mut() };
        // SAFETY: out-pointer from the plugin (or null, handled).
        if let Some(out) = unsafe { index.as_mut() } {
            *out = i;
        }
        self.queue_ptr(i as usize)
    }
}

/// A bounded event list (`IEventList`). Only ever touched by one thread at a time (the host
/// fills it, then the plugin reads it inside `process`), so the lock is never contended; the
/// plugin side uses `try_lock` and never blocks.
pub(crate) struct EventList {
    events: Mutex<Vec<sv::Event>>,
    cap: usize,
}

impl Class for EventList {
    type Interfaces = (sv::IEventList,);
}

impl EventList {
    pub(super) fn new(cap: usize) -> EventList {
        EventList { events: Mutex::new(Vec::with_capacity(cap)), cap }
    }
    pub(super) fn with<R>(&self, f: impl FnOnce(&mut Vec<sv::Event>) -> R) -> Option<R> {
        match self.events.try_lock() {
            Ok(mut g) => Some(f(&mut g)),
            Err(std::sync::TryLockError::Poisoned(p)) => Some(f(&mut p.into_inner())),
            Err(std::sync::TryLockError::WouldBlock) => None,
        }
    }
}

impl IEventListTrait for EventList {
    unsafe fn getEventCount(&self) -> sb::int32 {
        self.with(|v| i32::try_from(v.len()).unwrap_or(i32::MAX)).unwrap_or(0)
    }
    unsafe fn getEvent(&self, index: sb::int32, e: *mut sv::Event) -> sb::tresult {
        // SAFETY: out-pointer from the plugin (or null, handled).
        let Some(out) = (unsafe { e.as_mut() }) else { return sb::kInvalidArgument };
        let Ok(i) = usize::try_from(index) else { return sb::kInvalidArgument };
        match self.with(|v| v.get(i).copied()).flatten() {
            Some(ev) => {
                *out = ev;
                sb::kResultOk
            }
            None => sb::kInvalidArgument,
        }
    }
    unsafe fn addEvent(&self, e: *mut sv::Event) -> sb::tresult {
        // SAFETY: in-pointer from the plugin (or null, handled).
        let Some(&ev) = (unsafe { e.as_ref() }) else { return sb::kInvalidArgument };
        let cap = self.cap;
        // Output events (e.g. MIDI out) are accepted while there is room; SoundCraft ignores them.
        match self.with(|v| {
            if v.len() < cap {
                v.push(ev);
                true
            } else {
                false
            }
        }) {
            Some(true) => sb::kResultOk,
            _ => sb::kResultFalse,
        }
    }
}

/// An in-memory `IBStream`, used to hand the component's state to its controller.
pub(crate) struct MemoryStream {
    pub(super) inner: Mutex<(Vec<u8>, usize)>,
}

impl Class for MemoryStream {
    type Interfaces = (sb::IBStream,);
}

impl MemoryStream {
    pub(super) fn new(data: Vec<u8>) -> ComWrapper<MemoryStream> {
        ComWrapper::new(MemoryStream { inner: Mutex::new((data, 0)) })
    }

    pub(super) fn take(&self) -> Vec<u8> {
        std::mem::take(&mut self.lock().0)
    }

    pub(super) fn lock(&self) -> std::sync::MutexGuard<'_, (Vec<u8>, usize)> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl IBStreamTrait for MemoryStream {
    unsafe fn read(&self, buffer: *mut c_void, num_bytes: sb::int32, num_read: *mut sb::int32) -> sb::tresult {
        let mut g = self.lock();
        let (data, pos) = &mut *g;
        let want = usize::try_from(num_bytes).unwrap_or(0);
        let avail = data.len().saturating_sub(*pos);
        let n = want.min(avail);
        if n > 0 && !buffer.is_null() {
            let Some(src) = data.get(*pos..*pos + n) else { return sb::kInternalError };
            // SAFETY: the plugin provides `buffer` with room for `num_bytes` ≥ `n` bytes; `src`
            // is `n` valid bytes; the regions cannot overlap (ours is a private Vec).
            unsafe { std::ptr::copy_nonoverlapping(src.as_ptr(), buffer.cast::<u8>(), n) };
            *pos += n;
        }
        // SAFETY: out-pointer from the plugin (or null, handled).
        if let Some(r) = unsafe { num_read.as_mut() } {
            *r = i32::try_from(n).unwrap_or(0);
        }
        sb::kResultOk
    }
    unsafe fn write(&self, buffer: *mut c_void, num_bytes: sb::int32, num_written: *mut sb::int32) -> sb::tresult {
        let mut g = self.lock();
        let (data, pos) = &mut *g;
        let n = usize::try_from(num_bytes).unwrap_or(0);
        let end = pos.saturating_add(n);
        if buffer.is_null() || end > MAX_STATE_BYTES {
            return sb::kResultFalse;
        }
        if data.len() < end {
            data.resize(end, 0);
        }
        // SAFETY: the plugin provides `n` readable bytes at `buffer`; the destination range was
        // just made valid.
        let src = unsafe { std::slice::from_raw_parts(buffer.cast::<u8>(), n) };
        if let Some(dst) = data.get_mut(*pos..end) {
            dst.copy_from_slice(src);
        }
        *pos = end;
        // SAFETY: out-pointer from the plugin (or null, handled).
        if let Some(w) = unsafe { num_written.as_mut() } {
            *w = num_bytes;
        }
        sb::kResultOk
    }
    unsafe fn seek(&self, pos: sb::int64, mode: sb::int32, result: *mut sb::int64) -> sb::tresult {
        let mut g = self.lock();
        let len = i64::try_from(g.0.len()).unwrap_or(i64::MAX);
        let cur = i64::try_from(g.1).unwrap_or(0);
        let base = match mode as u32 {
            x if x == sb::IBStream_::IStreamSeekMode_::kIBSeekSet as u32 => 0,
            x if x == sb::IBStream_::IStreamSeekMode_::kIBSeekCur as u32 => cur,
            x if x == sb::IBStream_::IStreamSeekMode_::kIBSeekEnd as u32 => len,
            _ => return sb::kInvalidArgument,
        };
        let new = base.saturating_add(pos).clamp(0, len);
        g.1 = usize::try_from(new).unwrap_or(0);
        // SAFETY: out-pointer from the plugin (or null, handled).
        if let Some(r) = unsafe { result.as_mut() } {
            *r = new;
        }
        sb::kResultOk
    }
    unsafe fn tell(&self, pos: *mut sb::int64) -> sb::tresult {
        let g = self.lock();
        // SAFETY: out-pointer from the plugin (or null, handled).
        match unsafe { pos.as_mut() } {
            Some(p) => {
                *p = i64::try_from(g.1).unwrap_or(0);
                sb::kResultOk
            }
            None => sb::kInvalidArgument,
        }
    }
}

// ---- events and buffers --------------------------------------------------------------------

/// A host → plugin note or SysEx event, safe to build anywhere; converted inside `process`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum NoteEvent {
    On { time: u32, channel: u8, key: u8, velocity: f32 },
    Off { time: u32, channel: u8, key: u8 },
    Pressure { time: u32, channel: u8, key: u8, pressure: f32 },
    SysEx { time: u32, message: SysExSpan },
}

impl NoteEvent {
    pub fn time(&self) -> u32 {
        match *self {
            NoteEvent::On { time, .. } | NoteEvent::Off { time, .. } | NoteEvent::Pressure { time, .. } | NoteEvent::SysEx { time, .. } => time,
        }
    }
    pub fn set_time(&mut self, t: u32) {
        match self {
            NoteEvent::On { time, .. } | NoteEvent::Off { time, .. } | NoteEvent::Pressure { time, .. } | NoteEvent::SysEx { time, .. } => *time = t,
        }
    }

    /// The bytes of a SysEx message stay those of `sysex`.
    pub(super) fn to_raw(self, sysex: &SysExQueue, offset: u32) -> sv::Event {
        // SAFETY: `Event` is plain data (numbers and a union of plain structs); all-zero is valid.
        let mut e: sv::Event = unsafe { std::mem::zeroed() };
        e.busIndex = 0;
        e.sampleOffset = i32::try_from(self.time().saturating_sub(offset)).unwrap_or(0);
        e.flags = sv::Event_::EventFlags_::kIsLive as u16;
        match self {
            NoteEvent::On { channel, key, velocity, .. } => {
                e.r#type = sv::Event_::EventTypes_::kNoteOnEvent as u16;
                e.__field0.noteOn =
                    sv::NoteOnEvent { channel: i16::from(channel), pitch: i16::from(key), tuning: 0.0, velocity, length: 0, noteId: -1 };
            }
            NoteEvent::Off { channel, key, .. } => {
                e.r#type = sv::Event_::EventTypes_::kNoteOffEvent as u16;
                e.__field0.noteOff = sv::NoteOffEvent { channel: i16::from(channel), pitch: i16::from(key), velocity: 0.0, noteId: -1, tuning: 0.0 };
            }
            NoteEvent::Pressure { channel, key, pressure, .. } => {
                e.r#type = sv::Event_::EventTypes_::kPolyPressureEvent as u16;
                e.__field0.polyPressure = sv::PolyPressureEvent { channel: i16::from(channel), pitch: i16::from(key), pressure, noteId: -1 };
            }
            NoteEvent::SysEx { message, .. } => {
                let bytes = sysex.get(message);
                e.r#type = sv::Event_::EventTypes_::kDataEvent as u16;
                e.__field0.data = sv::DataEvent {
                    size: u32::try_from(bytes.len()).unwrap_or(0),
                    r#type: sv::DataEvent_::DataTypes_::kMidiSysEx as u32,
                    bytes: bytes.as_ptr(),
                };
            }
        }
        e
    }
}

/// Planar f32 buffers for every audio bus in one direction, with the pointer tables VST3 needs.
/// Allocated in `new`; `process` only rewrites pointers in place (no allocation).
pub(crate) struct BusBuffers {
    data: Vec<Vec<Vec<f32>>>,
    ptrs: Vec<Vec<*mut f32>>,
    pub(super) bufs: Vec<sv::AudioBusBuffers>,
    pub(super) frames: usize,
}

// SAFETY: the raw pointers only ever point into `data`, which this struct owns; moving the struct
// to another thread moves that ownership with it.
unsafe impl Send for BusBuffers {}

impl BusBuffers {
    /// One buffer set per bus, `channels[b]` channels each (capped), `frames` long.
    pub fn new(channels: &[u32], frames: usize) -> BusBuffers {
        let data: Vec<Vec<Vec<f32>>> =
            channels.iter().take(MAX_BUSES as usize).map(|&c| (0..c.min(MAX_BUS_CHANNELS)).map(|_| vec![0.0; frames]).collect()).collect();
        let ptrs = data.iter().map(|p| vec![std::ptr::null_mut(); p.len()]).collect();
        let bufs = data
            .iter()
            .map(|_| sv::AudioBusBuffers {
                numChannels: 0,
                silenceFlags: 0,
                __field0: sv::AudioBusBuffers__type0 { channelBuffers32: std::ptr::null_mut() },
            })
            .collect();
        BusBuffers { data, ptrs, bufs, frames }
    }

    pub fn channels(&self, bus: usize) -> usize {
        self.data.get(bus).map_or(0, Vec::len)
    }

    pub fn channel(&self, bus: usize, ch: usize) -> Option<&[f32]> {
        self.data.get(bus).and_then(|p| p.get(ch)).map(Vec::as_slice)
    }

    pub fn channel_mut(&mut self, bus: usize, ch: usize) -> Option<&mut [f32]> {
        self.data.get_mut(bus).and_then(|p| p.get_mut(ch)).map(Vec::as_mut_slice)
    }

    /// Points the VST3 tables at the current data (no allocation).
    pub(super) fn refresh(&mut self) {
        for ((d, p), b) in self.data.iter_mut().zip(self.ptrs.iter_mut()).zip(self.bufs.iter_mut()) {
            for (dc, pc) in d.iter_mut().zip(p.iter_mut()) {
                *pc = dc.as_mut_ptr();
            }
            b.numChannels = i32::try_from(p.len()).unwrap_or(0);
            b.silenceFlags = 0;
            b.__field0.channelBuffers32 = p.as_mut_ptr();
        }
    }
}
