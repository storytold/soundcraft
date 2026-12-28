//! The C interface of `cpp/valvra.cpp`.

use std::ptr::NonNull;
use std::sync::{Arc, Mutex, OnceLock, PoisonError, Weak};
use std::time::Duration;

#[repr(C)]
struct Raw {
    _private: [u8; 0],
}

/// What it measured in the last block.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Meters {
    /// RMS, slowly followed, after the input trim.
    pub input_db: f32,
    pub input_peak_db: f32,
    /// RMS before the output gain and the level match.
    pub output_db: f32,
    pub output_peak_db: f32,
    /// How far the power supply gives in.
    pub sag_percent: f32,
    /// 0.85 to 1: the tubes getting warm.
    pub warmup: f32,
    /// How far the heat moved the first tube's bias, in volts.
    pub thermal: f32,
    pub reduction_db: f32,
    /// The output transformer's field, magnetization and the most of it.
    pub field: f32,
    pub magnetization: f32,
    pub saturation: f32,
    /// 0 to 100: how near the level and the drive are to where the circuit is at its best.
    pub score: f32,
    /// What keeps it from there, by `REASONS`.
    pub reason: i32,
}

unsafe extern "C" {
    fn orion_valvra_new() -> *mut Raw;
    fn orion_valvra_free(v: *mut Raw);
    fn orion_valvra_prepare(v: *mut Raw, rate: f64, here: i32);
    fn orion_valvra_work(v: *mut Raw);
    fn orion_valvra_reset(v: *mut Raw);
    fn orion_valvra_set(v: *mut Raw, param: i32, value: f32);
    fn orion_valvra_warm_up(v: *mut Raw);
    fn orion_valvra_latency(v: *const Raw) -> i32;
    fn orion_valvra_process(v: *mut Raw, left: *mut f32, right: *mut f32, frames: i32);
    fn orion_valvra_meters(v: *const Raw, out: *mut Meters);
}

/// The C++ object, for the one that plays it and the thread that builds its circuits.
struct Unit {
    raw: NonNull<Raw>,
    /// Held while `orion_valvra_work` runs on the builder's thread, and by `prepare`.
    building: Mutex<()>,
}

// SAFETY: it holds nothing of the thread that made it. Only `Valvra`, which isn't `Sync`, calls what plays and changes it, and
// `orion_valvra_work` may run beside those: the two take turns by an atomic (`Turn` in cpp/valvra.cpp).
unsafe impl Send for Unit {}
// SAFETY: as above.
unsafe impl Sync for Unit {}

impl Drop for Unit {
    fn drop(&mut self) {
        // SAFETY: the pointer is from `orion_valvra_new`, and nothing uses it after this.
        unsafe { orion_valvra_free(self.raw.as_ptr()) }
    }
}

/// The units whose circuits are built by the thread that is kept for it: building takes some milliseconds, which the audio
/// thread doesn't have.
static UNITS: Mutex<Vec<Weak<Unit>>> = Mutex::new(Vec::new());

fn builder() -> Option<&'static std::thread::Thread> {
    static BUILDER: OnceLock<Option<std::thread::Thread>> = OnceLock::new();
    BUILDER.get_or_init(|| std::thread::Builder::new().name("valvra".into()).spawn(build_all).ok().map(|h| h.thread().clone())).as_ref()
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
            // SAFETY: the pointer lives as long as `unit`; it does nothing unless it was asked for a circuit, and then only
            // touches what the playing side leaves alone until it is told that the circuit is ready.
            unsafe { orion_valvra_work(unit.raw.as_ptr()) }
        }
        drop(units);
        std::thread::sleep(Duration::from_millis(8));
    }
}

/// One Valvra, for one or two channels.
pub struct Valvra(Arc<Unit>, std::marker::PhantomData<std::cell::Cell<()>>);

impl Valvra {
    /// `None` when there is no memory for it.
    pub fn new() -> Option<Self> {
        // SAFETY: takes nothing; a null pointer means it failed.
        let raw = NonNull::new(unsafe { orion_valvra_new() })?;
        Some(Self(Arc::new(Unit { raw, building: Mutex::new(()) }), std::marker::PhantomData))
    }

    fn raw(&self) -> *mut Raw {
        self.0.raw.as_ptr()
    }

    /// Makes it ready for a sample rate; `offline`, it builds its circuits as it plays, else a thread of its own does. Not
    /// for the audio thread.
    pub fn prepare(&mut self, rate: f64, offline: bool) {
        let here = offline || builder().is_none();
        {
            let _turn = self.0.building.lock().unwrap_or_else(PoisonError::into_inner);
            // SAFETY: the pointer is from `orion_valvra_new` and lives as long as `self`, and the builder isn't at it.
            unsafe { orion_valvra_prepare(self.raw(), rate, i32::from(here)) }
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
        // SAFETY: as in `prepare`.
        unsafe { orion_valvra_reset(self.raw()) }
    }

    /// Sets parameter `param` by its place in the list `cpp/valvra.cpp` has; one that isn't there does nothing.
    pub fn set(&mut self, param: usize, value: f32) {
        let Ok(param) = i32::try_from(param) else { return };
        // SAFETY: as in `prepare`; the index and the value are checked there.
        unsafe { orion_valvra_set(self.raw(), param, value) }
    }

    /// Has the tubes start cold again.
    pub fn warm_up(&mut self) {
        // SAFETY: as in `prepare`.
        unsafe { orion_valvra_warm_up(self.raw()) }
    }

    /// By how many samples it holds the sound back.
    pub fn latency(&self) -> usize {
        // SAFETY: as in `prepare`; it only reads.
        usize::try_from(unsafe { orion_valvra_latency(self.raw()) }).unwrap_or(0)
    }

    /// Plays the frames both channels have, in place.
    pub fn process(&mut self, left: &mut [f32], right: Option<&mut [f32]>) {
        let frames = right.as_ref().map_or(left.len(), |r| r.len().min(left.len()));
        let Ok(frames) = i32::try_from(frames) else { return };
        let right = right.map_or(std::ptr::null_mut(), <[f32]>::as_mut_ptr);
        // SAFETY: as in `prepare`; both slices hold at least `frames` values and don't overlap, and a null right channel is
        // allowed.
        unsafe { orion_valvra_process(self.raw(), left.as_mut_ptr(), right, frames) }
    }

    pub fn meters(&self) -> Meters {
        let mut m = Meters::default();
        // SAFETY: as in `prepare`; `m` has the layout of `OrionValvraMeters`.
        unsafe { orion_valvra_meters(self.raw(), &raw mut m) }
        m
    }
}
