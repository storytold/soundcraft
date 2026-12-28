//! The C interface of `cpp/guitar.cpp`.

use std::ptr::NonNull;
use std::sync::{Arc, Mutex, OnceLock, PoisonError, Weak};
use std::time::Duration;

#[repr(C)]
struct Raw {
    _private: [u8; 0],
}

unsafe extern "C" {
    fn orion_guitar_catalog(into: *mut u8, room: i32) -> i32;
    fn orion_guitar_new() -> *mut Raw;
    fn orion_guitar_free(g: *mut Raw);
    fn orion_guitar_ask(g: *mut Raw, text: *const u8, length: i32);
    fn orion_guitar_prepare(g: *mut Raw, rate: f64, here: i32);
    fn orion_guitar_reset(g: *mut Raw);
    fn orion_guitar_work(g: *mut Raw);
    fn orion_guitar_latency(g: *const Raw) -> i32;
    fn orion_guitar_process(g: *mut Raw, left: *mut f32, right: *mut f32, frames: i32, bpm: f64, input: f32, output: f32);
    fn orion_guitar_peaks(g: *const Raw, input: *mut f32, output: *mut f32);
    fn orion_guitar_status(g: *mut Raw, into: *mut u8, room: i32) -> i32;
}

/// Reads a text whose length is only known by asking for it.
fn text(read: impl Fn(*mut u8, i32) -> i32) -> String {
    let mut room = read(std::ptr::null_mut(), 0);
    loop {
        let mut bytes = vec![0u8; usize::try_from(room).unwrap_or(0)];
        let all = read(bytes.as_mut_ptr(), room);
        // It may have grown between the two.
        if all <= room {
            bytes.truncate(usize::try_from(all).unwrap_or(0));
            return String::from_utf8_lossy(&bytes).into_owned();
        }
        room = all;
    }
}

/// Every effect there is, with its parameters and presets, as JSON.
pub fn catalog() -> &'static str {
    static TEXT: OnceLock<String> = OnceLock::new();
    // SAFETY: it writes at most `room` bytes to `into`, which has that many.
    TEXT.get_or_init(|| text(|into, room| unsafe { orion_guitar_catalog(into, room) }))
}

/// The C++ object, for the one that plays it and the thread that builds its chains.
struct Unit {
    raw: NonNull<Raw>,
    /// Held while `orion_guitar_work` runs on the builder's thread, and by `prepare`.
    building: Mutex<()>,
}

// SAFETY: it holds nothing of the thread that made it. Only `Rig`, which isn't `Sync`, calls what plays it. `orion_guitar_work`
// may run beside that, as `orion_guitar_ask` and `orion_guitar_status` may: they share a lock and atomics (cpp/guitar.cpp).
unsafe impl Send for Unit {}
// SAFETY: as above.
unsafe impl Sync for Unit {}

impl Drop for Unit {
    fn drop(&mut self) {
        // SAFETY: the pointer is from `orion_guitar_new`, and nothing uses it after this.
        unsafe { orion_guitar_free(self.raw.as_ptr()) }
    }
}

/// The rigs whose chains are built by the thread that is kept for it: a capture of an amplifier takes a second to load.
static UNITS: Mutex<Vec<Weak<Unit>>> = Mutex::new(Vec::new());

fn builder() -> Option<&'static std::thread::Thread> {
    static BUILDER: OnceLock<Option<std::thread::Thread>> = OnceLock::new();
    BUILDER.get_or_init(|| std::thread::Builder::new().name("guitar".into()).spawn(build_all).ok().map(|h| h.thread().clone())).as_ref()
}

fn build_all() {
    loop {
        let units: Vec<Arc<Unit>> = {
            let mut all = UNITS.lock().unwrap_or_else(PoisonError::into_inner);
            all.retain(|u| u.strong_count() > 0);
            all.iter().filter_map(Weak::upgrade).collect()
        };
        if units.is_empty() {
            std::thread::park();
            continue;
        }
        for unit in &units {
            let _turn = unit.building.lock().unwrap_or_else(PoisonError::into_inner);
            // SAFETY: the pointer lives as long as `unit`; this is what runs beside the playing side, see `Unit`.
            unsafe { orion_guitar_work(unit.raw.as_ptr()) }
        }
        drop(units);
        std::thread::sleep(Duration::from_millis(8));
    }
}

/// One rig, for one or two channels.
pub struct Rig(Arc<Unit>, std::marker::PhantomData<std::cell::Cell<()>>);

/// What sets a playing rig and reads how it is, from any thread but the one that plays it.
#[derive(Clone)]
pub struct Remote(Weak<Unit>);

impl Remote {
    /// Asks for the chain `rig` describes, as JSON.
    pub fn ask(&self, rig: &str) {
        if let (Some(unit), Ok(length)) = (self.0.upgrade(), i32::try_from(rig.len())) {
            // SAFETY: the pointer lives as long as `unit`; it reads `length` bytes and copies them under a lock.
            unsafe { orion_guitar_ask(unit.raw.as_ptr(), rig.as_ptr(), length) }
        }
    }

    /// How the chain is, as JSON: `{nodes: {id: {loaded}}}`. `None` once the rig is gone.
    pub fn status(&self) -> Option<String> {
        let unit = self.0.upgrade()?;
        // SAFETY: as in `ask`; it writes at most `room` bytes to `into`, which has that many.
        Some(text(|into, room| unsafe { orion_guitar_status(unit.raw.as_ptr(), into, room) }))
    }

    /// The loudest sample that went in and came out in the last block.
    pub fn peaks(&self) -> Option<[f32; 2]> {
        let unit = self.0.upgrade()?;
        let (mut input, mut output) = (0.0, 0.0);
        // SAFETY: as in `ask`; it only reads atomics.
        unsafe { orion_guitar_peaks(unit.raw.as_ptr(), &raw mut input, &raw mut output) }
        Some([input, output])
    }
}

impl Rig {
    /// `None` when there is no memory for it.
    pub fn new() -> Option<Self> {
        // SAFETY: takes nothing; a null pointer means it failed.
        let raw = NonNull::new(unsafe { orion_guitar_new() })?;
        Some(Self(Arc::new(Unit { raw, building: Mutex::new(()) }), std::marker::PhantomData))
    }

    fn raw(&self) -> *mut Raw {
        self.0.raw.as_ptr()
    }

    pub fn remote(&self) -> Remote {
        Remote(Arc::downgrade(&self.0))
    }

    /// Makes it ready for a sample rate; `offline`, it builds its chain here and as it plays, else a thread of its own does. Not for the audio thread.
    pub fn prepare(&mut self, rate: f64, offline: bool) {
        let here = offline || builder().is_none();
        {
            let _turn = self.0.building.lock().unwrap_or_else(PoisonError::into_inner);
            // SAFETY: the pointer is from `orion_guitar_new` and lives as long as `self`, and the builder isn't at it.
            unsafe { orion_guitar_prepare(self.raw(), rate, i32::from(here)) }
        }
        let mut all = UNITS.lock().unwrap_or_else(PoisonError::into_inner);
        all.retain(|u| u.strong_count() > 0 && !std::ptr::eq(u.as_ptr(), Arc::as_ptr(&self.0)));
        if !here {
            all.push(Arc::downgrade(&self.0));
            drop(all);
            if let Some(b) = builder() {
                b.unpark();
            }
        }
    }

    pub fn reset(&mut self) {
        // SAFETY: as in `prepare`; what it resets is the playing side's.
        unsafe { orion_guitar_reset(self.raw()) }
    }

    /// By how many samples it holds the sound back.
    pub fn latency(&self) -> usize {
        // SAFETY: as in `prepare`; it only reads an atomic.
        usize::try_from(unsafe { orion_guitar_latency(self.raw()) }).unwrap_or(0)
    }

    /// Plays the frames both channels have, in place, at `bpm` quarter notes a minute, `gains` times as loud going in and
    /// coming out. Silent until its first chain is built.
    pub fn process(&mut self, left: &mut [f32], right: Option<&mut [f32]>, bpm: f64, gains: [f32; 2]) {
        let frames = right.as_ref().map_or(left.len(), |r| r.len().min(left.len()));
        let Ok(frames) = i32::try_from(frames) else { return };
        let right = right.map_or(std::ptr::null_mut(), <[f32]>::as_mut_ptr);
        // SAFETY: as in `prepare`; both slices hold at least `frames` values and don't overlap, and a null right channel is
        // allowed.
        unsafe { orion_guitar_process(self.raw(), left.as_mut_ptr(), right, frames, bpm, gains[0], gains[1]) }
    }
}
