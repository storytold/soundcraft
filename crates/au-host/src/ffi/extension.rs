//! Loading a unit that macOS only hands over later: an AUv3 app extension, which runs in a process of its own.
//!
//! macOS delivers it through the main thread's run loop. Another thread can simply wait for it. The main thread has to
//! run its loop meanwhile, and does so in a mode of its own: what waits for the default mode, such as the window
//! events winit puts off while it handles one, stays put off, as it does under a modal dialog.

use super::{AudioComponent, AudioComponentInstanceDispose, AudioUnit, CFTypeRef, OSStatus, window};
use std::ffi::c_char;
use std::ptr;
use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

/// How long a unit may take to arrive. The first one of an app starts that app's extension.
pub const PATIENCE: Duration = Duration::from_secs(10);
/// How long the main thread runs its loop before it looks at the time again.
const TURN: f64 = 0.02;

const LOAD_OUT_OF_PROCESS: u32 = 1;

#[link(name = "AudioToolbox", kind = "framework")]
unsafe extern "C" {
    fn AudioComponentInstantiate(component: AudioComponent, options: u32, handler: &block2::DynBlock<dyn Fn(AudioUnit, OSStatus)>);
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRunLoopGetMain() -> CFTypeRef;
    fn CFRunLoopAddCommonMode(run_loop: CFTypeRef, mode: CFTypeRef);
    fn CFRunLoopRunInMode(mode: CFTypeRef, seconds: f64, return_after_source: u8) -> i32;
    fn CFStringCreateWithCString(alloc: CFTypeRef, text: *const c_char, encoding: u32) -> CFTypeRef;
}

/// A unit on its way from macOS to the thread that asked for it.
struct Unit(AudioUnit);

// SAFETY: an Audio Unit instance may be used from any thread as long as calls are not concurrent, and a `Unit` has one
// owner at a time.
unsafe impl Send for Unit {}

/// The component to load, on its way to the thread that asks macOS for it.
struct Wanted(AudioComponent);

// SAFETY: a registered component lives as long as the process, and any thread may create instances of it.
unsafe impl Send for Wanted {}

enum Arrival {
    Awaited,
    Here(Unit, OSStatus),
    /// Nobody waits any more.
    GivenUp,
}

struct Delivery {
    state: Mutex<Arrival>,
    arrived: Condvar,
}

impl Delivery {
    fn new() -> Delivery {
        Delivery { state: Mutex::new(Arrival::Awaited), arrived: Condvar::new() }
    }

    /// Hands over the unit, or gives it back when nobody waits for it any more.
    fn deliver(&self, unit: Unit, status: OSStatus) -> Option<Unit> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if matches!(*state, Arrival::GivenUp) {
            return Some(unit);
        }
        *state = Arrival::Here(unit, status);
        self.arrived.notify_all();
        None
    }

    /// Waits for the unit until `patience` is over; then it is given up, and what still arrives is not taken.
    fn wait(&self, patience: Duration) -> Option<(Unit, OSStatus)> {
        let end = Instant::now() + patience;
        let main = window::on_main_thread();
        loop {
            let waited = main && turn_main_loop();
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            let left = end.saturating_duration_since(Instant::now());
            if matches!(*state, Arrival::Awaited) && !left.is_zero() {
                if !waited {
                    let pause = if main { left.min(Duration::from_secs_f64(TURN)) } else { left };
                    drop(self.arrived.wait_timeout(state, pause));
                }
                continue;
            }
            return match std::mem::replace(&mut *state, Arrival::GivenUp) {
                Arrival::Here(unit, status) => Some((unit, status)),
                Arrival::Awaited | Arrival::GivenUp => None,
            };
        }
    }
}

/// Runs the main thread's loop for one [`TURN`] in our own mode. Only for the main thread. `false` when the loop came back
/// at once as it has nothing to wait for, as in the command line, which has no window.
fn turn_main_loop() -> bool {
    /// `kCFRunLoopRunFinished`: the mode has no sources or timers.
    const FINISHED: i32 = 1;
    static MODE: OnceLock<usize> = OnceLock::new();
    let mode = *MODE.get_or_init(|| {
        // SAFETY: the text is NUL-terminated ASCII; the string is kept for the process, and the main loop always exists.
        unsafe {
            let mode = CFStringCreateWithCString(ptr::null(), c"ai.storyteller.soundcraft.audio-unit-load".as_ptr(), super::CF_STRING_ENCODING_UTF8);
            if !mode.is_null() {
                // A common mode, as macOS hands units over in those.
                CFRunLoopAddCommonMode(CFRunLoopGetMain(), mode);
            }
            mode as usize
        }
    }) as CFTypeRef;
    // SAFETY: `mode` is a live string where it is used; this runs the calling thread's own loop.
    !mode.is_null() && unsafe { CFRunLoopRunInMode(mode, TURN, 1) } != FINISHED
}

/// Creates an instance of `comp`, a live component, and waits for it at most `patience`. Never on the audio thread.
pub fn load(comp: AudioComponent, patience: Duration) -> Result<AudioUnit, String> {
    let delivery = Arc::new(Delivery::new());
    let there = Arc::clone(&delivery);
    let wanted = Wanted(comp);
    // On a thread of its own: macOS may wait for the unit's process inside the call, without a limit.
    let ask = move || {
        let Wanted(comp) = { wanted };
        let handler = block2::RcBlock::new(move |unit: AudioUnit, status: OSStatus| {
            if let Some(Unit(late)) = there.deliver(Unit(unit), status)
                && !late.is_null()
            {
                // SAFETY: macOS just handed over this instance, and nobody else has it.
                unsafe {
                    AudioComponentInstanceDispose(late);
                }
            }
        });
        // SAFETY: `comp` is a live component. macOS copies the block, which owns all it uses, and may call it on any thread.
        unsafe { AudioComponentInstantiate(comp, LOAD_OUT_OF_PROCESS, &handler) };
    };
    std::thread::Builder::new().name("audio-unit-load".into()).spawn(ask).map_err(|e| e.to_string())?;
    match delivery.wait(patience) {
        Some((Unit(unit), 0)) if !unit.is_null() => Ok(unit),
        Some((Unit(unit), status)) => {
            if !unit.is_null() {
                // SAFETY: macOS handed over this instance along with its failure, and nobody else has it.
                unsafe {
                    AudioComponentInstanceDispose(unit);
                }
            }
            Err(format!("AudioComponentInstantiate failed ({status})"))
        }
        None => Err(format!("it did not load within {} seconds", patience.as_secs())),
    }
}

#[cfg(test)]
mod tests {
    use super::super::{AudioComponentDescription, AudioComponentFindNext};
    use super::*;

    /// macOS has no AUv3 of its own, but it also puts its older units into a process of their own when asked to.
    #[test]
    fn a_unit_comes_from_a_process_of_its_own() {
        let [component_type, component_sub_type, component_manufacturer] = [b"aufx", b"lpas", b"appl"].map(|code| u32::from_be_bytes(*code));
        let desc = AudioComponentDescription { component_type, component_sub_type, component_manufacturer, ..Default::default() };
        // SAFETY: `desc` is a valid description.
        let comp = unsafe { AudioComponentFindNext(ptr::null_mut(), &desc) };
        assert!(!comp.is_null(), "macOS ships this unit");
        let unit = load(comp, PATIENCE).unwrap();
        // SAFETY: `load` gave this instance to us alone.
        let status = unsafe { AudioComponentInstanceDispose(unit) };
        assert_eq!(status, 0);
    }

    #[test]
    fn a_unit_that_comes_too_late_is_given_back() {
        let delivery = Delivery::new();
        assert!(delivery.wait(Duration::from_millis(1)).is_none());
        assert!(delivery.deliver(Unit(ptr::null_mut()), 0).is_some());
    }

    #[test]
    fn a_waiting_thread_gets_the_unit_another_one_delivers() {
        let delivery = Arc::new(Delivery::new());
        let there = Arc::clone(&delivery);
        let sender = std::thread::spawn(move || there.deliver(Unit(ptr::null_mut()), -7).is_none());
        assert!(delivery.wait(PATIENCE).is_some_and(|(_, status)| status == -7));
        assert!(sender.join().unwrap(), "it was taken");
    }
}
