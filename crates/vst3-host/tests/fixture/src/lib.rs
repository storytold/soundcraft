//! Test-only VST3 plugin for soundcraft-vst3-host (twelve audio module classes):
//!
//! - "Fixture Gain" (`Fx`): stereo or mono in → out × gain, with a separate edit controller
//!   (connected through IConnectionPoint, synced through the component state). Params: 7 "Gain"
//!   (plain 0..2, linear, units dB), 3 "Mode" (3 steps: A/B/C), 12 "Freq" (20..20000 Hz, log),
//!   9 hidden, 11 bypass, 15 "Shape" (0..1, flat at 0.5 over the middle half of its travel).
//!   The gain is sample-accurate, and MIDI CC 5 on channel 1 drives it too (`IMidiMapping`).
//!   Starts at gain 0.5 (its state) although the declared default is 1.0.
//!   Reports 3 samples of latency, 16 in mode C (at once, but never announced with
//!   `restartComponent`, like a plugin that announces it later from a timer). State: the component
//!   stores the gain (one LE f64), the controller the Freq value, latest connection report and
//!   Shape value (three LE f64s; Shape may be left out), then the track name the host last gave its
//!   `IInfoListener` (UTF-8; nothing before it was given one, and not read back). The controller is introduced by a component message while the halves connect
//!   and reports no parameters before that answer. In an offline `process` the component posts a
//!   message to the controller through its connection point (like NI's content-driven processors);
//!   the controller's `notify` reports the thread it ran on both in its state and as a Level edit —
//!   1.0 on the module's UI thread, 0.0 anywhere else. Its controller has an editor view
//!   (`IPlugView`, 320×240, no real drawing) supporting NSView/HWND/X11, resizable between
//!   200×150 and 1200×900 (`canResize`, `checkSizeConstraint` clamps into that range).
//! - "Fixture Synth" (`Instrument|Synth`): a single-component instrument (the component is also
//!   its edit controller). No audio input, one stereo output, one event input; every output
//!   sample is the velocity of the held note (sample-accurate), 0 when none. Poly pressure, and
//!   MIDI CC 7 through `IMidiMapping` (hidden parameter 1), set it to their value too. On channel
//!   1, Program Change (controller 130) maps to the hidden Program Change parameter 2000 with 8
//!   programs: each sets the output to 10 + its number, and the last one outputs the project time
//!   instead (samples on the left channel, quarter notes on the right). Its state is one byte:
//!   the number of programs less one (the parameter's step count, 7 by default); loading another
//!   changes the bank size, as an instrument that loads another bank does. A second byte loaded
//!   with it changes what controller 130 answers (see the `MAPPING_*` constants).
//! - "Fixture Synth Channel 1" (`Instrument|Synth`): the same instrument, but `IMidiMapping`
//!   answers for channel 1 only, as many plug-ins do.
//! - "Fixture Kit Synth" (`Instrument|Synth`): "Fixture Synth", but silent until it has loaded its
//!   sounds. On Windows a thread reads them from a file piece by piece, and posts each piece to the
//!   hidden window of the thread that made the plugin; it reads the next one once that arrived.
//! - "Fixture Late Synth" (`Instrument|Synth`): "Fixture Synth", but on macOS silent until the main thread's
//!   queue has run a few times.
//! - "Fixture Shy Synth" (`Instrument|Synth`): "Fixture Synth", but on macOS silent once that queue has run.
//! - "Fixture CC Synth" (`Instrument|Synth`): a single-component instrument that hosts MIDI
//!   controllers the way JUCE does: 16 × 130 visible stand-in parameters (`IMidiMapping` on every
//!   channel), each change played as that controller, CC 121 resetting the channel's controllers.
//!   Every left sample is channel 1's CC 5. Channel 1's CC 11 is a real, automatable parameter
//!   that starts at 0.75 in the controller and at 0 in the processor, as if activating reset it;
//!   every right sample is its value. Its state is one `f64` that only the controller takes: the
//!   value it then reports for CC 5.
//! - "Fixture Wide 16x64", "Fixture Wide 32 buses", "Fixture Wide 65 buses", "Fixture Wide 65
//!   channels" (`Fx`): effects advertising wide layouts (16 buses of 64 channels, 32 and 65 buses
//!   of 2 channels, one bus of 65 channels per direction), through `getBusInfo` only. `process` writes 1.0 into every channel
//!   of output bus 0 when the host's buffers match the advertised layout (2.0 when the host set it
//!   up and runs it with `kOffline`), -1.0 when they do not or when `process` gets another
//!   `processMode` than `setupProcessing` did. Report 3 samples of latency.
//! - "Fixture Echo" (`Fx`): stereo in → out one sample late, like the shortest delay line. It
//!   keeps the last input sample until `setProcessing(false)`, which drops it (as plugins drop
//!   delay lines and reverb tails there); `setActive` does not.
//! - "Fixture Mono In" (`Fx`): starts mono in and out, and accepts only a mono input with a stereo
//!   output; the right output is the input at half level.
//! - "Fixture Any Layout" (`Fx`): "Fixture Echo", but accepts every bus arrangement it is asked for.
//! - "Fixture CC" (`Fx`): a single-component effect whose parameters MIDI controllers drive through
//!   `IMidiMapping`: 1 "Volume" (automatable, CC 7 on channel 1) and 2 "Expression" (not
//!   automatable, CC 11 on channel 2 only). Channel 1's Program Change has 8 programs. Both report 0, their default, while the processor
//!   starts at 1.0: a host that sends an untouched default silences it. Output channel 0 is the
//!   processor's Volume, channel 1 its Expression. It loads both as LE f64 but saves no state, so the
//!   controller is not synced at creation. It reports an editor edit of Volume to 0.75.
//!
//! The module checks the host's module lifecycle the way real plugins depend on it (see "module
//! lifecycle" below) and aborts the process when it is broken. With `VST3_FIXTURE_CRASH_IN` set,
//! "Fixture Gain" ends the process itself: `state` when its state is restored, `second_activate`
//! the second time it is activated.
//!
//! Test code: panics are fine here, the host must survive anything anyway.

#![allow(non_snake_case, clippy::missing_safety_doc)]

use std::ffi::{c_char, c_int, c_void};
use std::io::Write;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicI64, AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use vst3::Steinberg::Vst::*;
use vst3::Steinberg::*;
use vst3::{Class, ComPtr, ComRef, ComWrapper, Interface, uid};

const GAIN_CID: TUID = uid(0x5C0A1D00, 0x11112222, 0x33334444, 0x55556666);
const GAIN_CTRL_CID: TUID = uid(0x5C0A1D01, 0x11112222, 0x33334444, 0x55556666);
const SYNTH_CID: TUID = uid(0x5C0A1D02, 0x11112222, 0x33334444, 0x55556666);
const WIDE16_CID: TUID = uid(0x5C0A1D03, 0x11112222, 0x33334444, 0x55556666);
const WIDE65B_CID: TUID = uid(0x5C0A1D04, 0x11112222, 0x33334444, 0x55556666);
const WIDE65_CID: TUID = uid(0x5C0A1D05, 0x11112222, 0x33334444, 0x55556666);
const WIDE32_CID: TUID = uid(0x5C0A1D06, 0x11112222, 0x33334444, 0x55556666);
const ECHO_CID: TUID = uid(0x5C0A1D07, 0x11112222, 0x33334444, 0x55556666);
const MONO_IN_CID: TUID = uid(0x5C0A1D08, 0x11112222, 0x33334444, 0x55556666);
const ANY_LAYOUT_CID: TUID = uid(0x5C0A1D09, 0x11112222, 0x33334444, 0x55556666);
const CC_SYNTH_CID: TUID = uid(0x5C0A1D0A, 0x11112222, 0x33334444, 0x55556666);
const SYNTH_CH1_CID: TUID = uid(0x5C0A1D0B, 0x11112222, 0x33334444, 0x55556666);
const CC_CID: TUID = uid(0x5C0A1D0C, 0x11112222, 0x33334444, 0x55556666);
const KIT_SYNTH_CID: TUID = uid(0x5C0A1D0D, 0x11112222, 0x33334444, 0x55556666);
const LATE_SYNTH_CID: TUID = uid(0x5C0A1D10, 0x11112222, 0x33334444, 0x55556666);
const SHY_SYNTH_CID: TUID = uid(0x5C0A1D11, 0x11112222, 0x33334444, 0x55556666);

fn copy_c8(src: &str, dst: &mut [c_char]) {
    for (d, s) in dst.iter_mut().zip(src.bytes().chain(std::iter::once(0))) {
        *d = s as c_char;
    }
}

fn copy_c16(src: &str, dst: &mut [TChar]) {
    let mut n = 0;
    for (d, s) in dst.iter_mut().zip(src.encode_utf16()) {
        *d = s;
        n += 1;
    }
    if let Some(z) = dst.get_mut(n) {
        *z = 0;
    }
}

fn audio_bus(bus: *mut BusInfo, dir: BusDirection, name: &str) {
    let b = unsafe { &mut *bus };
    b.mediaType = MediaTypes_::kAudio as MediaType;
    b.direction = dir;
    b.channelCount = 2;
    copy_c16(name, &mut b.name);
    b.busType = BusTypes_::kMain as BusType;
    b.flags = BusInfo_::BusFlags_::kDefaultActive as u32;
}

unsafe fn channels<'a>(bus: &AudioBusBuffers, frames: usize) -> Vec<&'a mut [f32]> {
    let n = bus.numChannels.max(0) as usize;
    let table = unsafe { std::slice::from_raw_parts(bus.__field0.channelBuffers32, n) };
    table.iter().map(|&p| unsafe { std::slice::from_raw_parts_mut(p, frames) }).collect()
}

// ---- call log ------------------------------------------------------------------------------

thread_local! {
    /// The Fixture Gain component's `setActive`/`setProcessing` calls made on this thread, oldest
    /// first. Thread-local so tests running in parallel do not see each other's calls.
    static CALLS: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

thread_local! {
    /// Test switches for the Fixture Gain component on this thread: refuse the next
    /// `setActive(true)`, and forget the gain on every `setActive(true)` (as a plugin that resets
    /// its parameters while activating).
    static FAIL_NEXT_ACTIVATE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static FORGET_GAIN_ON_ACTIVATE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static ECHO_MEMORY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static HIDE_GAIN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static SHOW_DOUBLE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// The last normalized Freq (12) value the Fixture Gain processor received on this thread,
    /// from the default the parameter starts at.
    static RECEIVED_FREQ: std::cell::Cell<f64> = const { std::cell::Cell::new(0.5) };
    /// The same for Shape (15).
    static RECEIVED_SHAPE: std::cell::Cell<f64> = const { std::cell::Cell::new(0.0) };
}

/// Test hook: `fail_next_activate` makes the next `setActive(true)` on this thread fail;
/// `forget_gain` makes every `setActive(true)` on this thread reset the gain to its start value.
#[unsafe(no_mangle)]
extern "C" fn fixture_set_activation_mode(fail_next_activate: bool, forget_gain: bool) {
    FAIL_NEXT_ACTIVATE.with(|c| c.set(fail_next_activate));
    FORGET_GAIN_ON_ACTIVATE.with(|c| c.set(forget_gain));
}

/// Test hook: when enabled on this thread, `GainProcessor` adds the previous block's last input
/// sample to the output and clears that memory on `setActive(true)`.
#[unsafe(no_mangle)]
extern "C" fn fixture_set_echo_memory(enabled: bool) {
    ECHO_MEMORY.with(|c| c.set(enabled));
}

/// Test hook: while `doubled` on this thread, the gain controller shows a restored gain as twice
/// what the component's state holds and plays (as a synth that shows its octave another way than
/// it saves it).
#[unsafe(no_mangle)]
extern "C" fn fixture_set_gain_shown_doubled(doubled: bool) {
    SHOW_DOUBLE.with(|c| c.set(doubled));
}

/// Test hook: whether the gain is a plugin that allows only one copy of itself at a time.
#[unsafe(no_mangle)]
extern "C" fn fixture_set_one_copy(only: bool) {
    ONE_COPY.store(only, Ordering::SeqCst);
}

/// Test hook: while `hidden` on this thread, the gain controller reports no usable gain value.
#[unsafe(no_mangle)]
extern "C" fn fixture_set_gain_hidden(hidden: bool) {
    HIDE_GAIN.with(|c| c.set(hidden));
}

fn log_call(call: impl Into<String>) {
    let _ = CALLS.try_with(|c| c.borrow_mut().push(call.into()));
}

/// Test hook: writes this thread's logged calls, comma separated, into `buf` (at most `cap`
/// bytes), clears the log and returns the number of bytes written.
#[unsafe(no_mangle)]
extern "C" fn fixture_take_call_log(buf: *mut u8, cap: usize) -> usize {
    let text = CALLS.with(|c| c.take()).join(",");
    let n = text.len().min(cap);
    unsafe { std::ptr::copy_nonoverlapping(text.as_ptr(), buf, n) };
    n
}

// ---- gain ----------------------------------------------------------------------------------

/// Asks the host for the reusable message this processor posts, as a content-driven plugin does.
/// Using the host object (rather than a fixture-owned immutable message) exercises the storage
/// lifetime and repeated-send semantics of the host's deferred connection delivery.
fn host_message(context: *mut FUnknown) -> Option<ComPtr<IMessage>> {
    let unknown = unsafe { ComRef::from_raw(context) }?;
    let host = unknown.cast::<IHostApplication>()?;
    let mut cid = IMessage::IID.map(|b| b as c_char);
    let mut iid = IMessage::IID.map(|b| b as c_char);
    let mut obj: *mut c_void = std::ptr::null_mut();
    if unsafe { host.createInstance(&mut cid, &mut iid, &mut obj) } != kResultOk {
        return None;
    }
    let message = unsafe { ComPtr::from_raw(obj.cast::<IMessage>()) }?;
    unsafe { message.setMessageID(c"FixtureSync".as_ptr()) };
    Some(message)
}

/// Writes the message's one binary payload and posts it. The caller may rewrite and post the
/// same object again before the host's delivery idle: each delivery carries what the object held
/// when it was posted.
fn post_fixture_sync(peer: &ComPtr<IConnectionPoint>, message: &ComPtr<IMessage>, payload: u32) {
    unsafe {
        let attrs = message.getAttributes();
        if let Some(attrs) = ComRef::from_raw(attrs) {
            let bytes = payload.to_le_bytes();
            attrs.setBinary(c"payload".as_ptr(), bytes.as_ptr().cast(), bytes.len() as u32);
        }
        peer.notify(message.as_ptr());
    }
}

/// The first byte of a connection message's `payload` binary attribute.
fn fixture_sync_payload(message: *mut IMessage) -> Option<u8> {
    unsafe {
        let message = ComRef::from_raw(message)?;
        let attrs = ComRef::from_raw(message.getAttributes())?;
        let (mut data, mut size): (*const c_void, u32) = (std::ptr::null(), 0);
        (attrs.getBinary(c"payload".as_ptr(), &mut data, &mut size) == kResultOk && !data.is_null() && size >= 1).then(|| *data.cast::<u8>())
    }
}

/// Whether a connection message carries `id` (NUL-terminated, as `IMessage` requires).
fn is_message(message: *mut IMessage, id: &std::ffi::CStr) -> bool {
    unsafe { ComRef::from_raw(message).is_some_and(|m| std::ffi::CStr::from_ptr(m.getMessageID()) == id) }
}

struct GainProcessor {
    /// Normalized gain (plain = 2 × normalized).
    gain: AtomicU64,
    /// Normalized mode (C = 1.0).
    mode: AtomicU64,
    arrangement: AtomicU64,
    /// The peer connection point and the reusable message posted to it, as a content-driven
    /// processor does (NI instruments post once per `process` call — #1358). `connect` and
    /// `disconnect` run on the UI thread, `process` reads it on the render thread.
    conn: Mutex<Option<(ComPtr<IConnectionPoint>, ComPtr<IMessage>)>>,
    /// The host-created reusable message, made in `initialize` before either half connects.
    host_message: Mutex<Option<ComPtr<IMessage>>>,
    /// Offline blocks already posted (drives the repeated-send fixture sequence).
    message_block: AtomicU32,
    _one: Live,
    /// Optional 1-sample-from-previous-block memory (`f32` bits), cleared on `setActive(true)`.
    prev_sample: AtomicU32,
    _live: Live,
}

impl Drop for GainProcessor {
    fn drop(&mut self) {
        messages::gone(self as *const Self as usize);
    }
}

impl Class for GainProcessor {
    type Interfaces = (IComponent, IAudioProcessor, IConnectionPoint);
}

impl IPluginBaseTrait for GainProcessor {
    unsafe fn initialize(&self, context: *mut FUnknown) -> tresult {
        assert!(!context.is_null(), "host context");
        messages::post(self as *const Self as usize);
        let Some(message) = host_message(context) else { return kResultFalse };
        *self.host_message.lock().unwrap() = Some(message);
        if messages::fails(2) { kInternalError } else { kResultOk }
    }
    unsafe fn terminate(&self) -> tresult {
        *self.conn.lock().unwrap() = None;
        *self.host_message.lock().unwrap() = None;
        kResultOk
    }
}

impl IConnectionPointTrait for GainProcessor {
    unsafe fn connect(&self, other: *mut IConnectionPoint) -> tresult {
        let Some(peer) = (unsafe { ComRef::from_raw(other) }) else { return kInvalidArgument };
        let Some(message) = self.host_message.lock().unwrap().clone() else { return kNotInitialized };
        *self.conn.lock().unwrap() = Some((peer.to_com_ptr(), message));
        kResultOk
    }
    unsafe fn disconnect(&self, other: *mut IConnectionPoint) -> tresult {
        let mut conn = self.conn.lock().unwrap();
        if conn.as_ref().is_some_and(|(p, _)| p.as_ptr() == other) {
            *conn = None;
        }
        kResultOk
    }
    unsafe fn notify(&self, message: *mut IMessage) -> tresult {
        // The controller introduces itself while the halves connect; answer through the peer
        // connection so it can learn that its parameters exist before the host reads them.
        let peer = self.conn.lock().unwrap().as_ref().map(|(p, _)| p.clone());
        if is_message(message, c"FixtureHello")
            && let (Some(peer), Some(m)) = (peer, unsafe { ComRef::from_raw(message) })
        {
            unsafe { m.setMessageID(c"FixtureReply".as_ptr()) };
            unsafe { peer.notify(message) };
        }
        kResultOk
    }
}

impl IComponentTrait for GainProcessor {
    unsafe fn getControllerClassId(&self, class_id: *mut TUID) -> tresult {
        unsafe { *class_id = GAIN_CTRL_CID };
        kResultOk
    }
    unsafe fn setIoMode(&self, _mode: IoMode) -> tresult {
        kResultOk
    }
    unsafe fn getBusCount(&self, media: MediaType, _dir: BusDirection) -> i32 {
        if media == MediaTypes_::kAudio as MediaType { 1 } else { 0 }
    }
    unsafe fn getBusInfo(&self, media: MediaType, dir: BusDirection, index: i32, bus: *mut BusInfo) -> tresult {
        if media != MediaTypes_::kAudio as MediaType || index != 0 {
            return kInvalidArgument;
        }
        audio_bus(bus, dir, "Main");
        kResultOk
    }
    unsafe fn getRoutingInfo(&self, _i: *mut RoutingInfo, _o: *mut RoutingInfo) -> tresult {
        kNotImplemented
    }
    unsafe fn activateBus(&self, _m: MediaType, _d: BusDirection, _i: i32, _s: TBool) -> tresult {
        kResultOk
    }
    unsafe fn setActive(&self, state: TBool) -> tresult {
        if state == 0 {
            messages::post(self as *const Self as usize);
        }
        log_call(if state != 0 { "setActive(true)" } else { "setActive(false)" });
        if state != 0 {
            static ACTIVATIONS: AtomicU32 = AtomicU32::new(0);
            if ACTIVATIONS.fetch_add(1, Ordering::SeqCst) == 1 {
                crash_if_asked("second_activate");
            }
            if FAIL_NEXT_ACTIVATE.with(|c| c.replace(false)) {
                return kInternalError;
            }
            self.prev_sample.store(0.0f32.to_bits(), Ordering::Relaxed);
            if FORGET_GAIN_ON_ACTIVATE.with(|c| c.get()) {
                self.gain.store(0.25f64.to_bits(), Ordering::Relaxed);
            }
        }
        kResultOk
    }
    unsafe fn setState(&self, state: *mut IBStream) -> tresult {
        let Some(s) = (unsafe { ComRef::from_raw(state) }) else { return kInvalidArgument };
        let mut bytes = [0u8; 8];
        let mut n = 0;
        if unsafe { s.read(bytes.as_mut_ptr().cast(), 8, &mut n) } != kResultOk || n != 8 {
            return kResultFalse;
        }
        crash_if_asked("state");
        let g = f64::from_le_bytes(bytes);
        if !(0.0..=1.0).contains(&g) {
            return kResultFalse;
        }
        self.gain.store(g.to_bits(), Ordering::Relaxed);
        kResultOk
    }
    unsafe fn getState(&self, state: *mut IBStream) -> tresult {
        let Some(s) = (unsafe { ComRef::from_raw(state) }) else { return kInvalidArgument };
        let mut bytes = f64::from_bits(self.gain.load(Ordering::Relaxed)).to_le_bytes();
        let mut n = 0;
        unsafe { s.write(bytes.as_mut_ptr().cast(), 8, &mut n) }
    }
}

impl IAudioProcessorTrait for GainProcessor {
    unsafe fn setBusArrangements(&self, inputs: *mut SpeakerArrangement, n_in: i32, outputs: *mut SpeakerArrangement, n_out: i32) -> tresult {
        crash_if_asked("arrangement");
        if n_in != 1 || n_out != 1 {
            return kResultFalse;
        }
        let (i, o) = unsafe { (*inputs, *outputs) };
        if i != o || (i != SpeakerArr::kStereo && i != SpeakerArr::kMono) {
            return kResultFalse;
        }
        self.arrangement.store(i, Ordering::Relaxed);
        kResultTrue
    }
    unsafe fn getBusArrangement(&self, _dir: BusDirection, index: i32, arr: *mut SpeakerArrangement) -> tresult {
        if index != 0 {
            return kInvalidArgument;
        }
        unsafe { *arr = self.arrangement.load(Ordering::Relaxed) };
        kResultOk
    }
    unsafe fn canProcessSampleSize(&self, size: i32) -> tresult {
        if size == SymbolicSampleSizes_::kSample32 as i32 { kResultOk } else { kNotImplemented }
    }
    unsafe fn getLatencySamples(&self) -> u32 {
        if f64::from_bits(self.mode.load(Ordering::Relaxed)) > 0.75 { 16 } else { 3 }
    }
    unsafe fn setupProcessing(&self, setup: *mut ProcessSetup) -> tresult {
        let s = unsafe { &*setup };
        assert_eq!(s.symbolicSampleSize, SymbolicSampleSizes_::kSample32 as i32);
        assert!(s.maxSamplesPerBlock > 0 && s.sampleRate > 0.0);
        kResultOk
    }
    unsafe fn setProcessing(&self, state: TBool) -> tresult {
        log_call(if state != 0 { "setProcessing(true)" } else { "setProcessing(false)" });
        kNotImplemented
    }
    unsafe fn process(&self, data: *mut ProcessData) -> tresult {
        let d = unsafe { &*data };
        assert!(!d.processContext.is_null());
        // The gain at the start of the block, then each of its points, in queue order.
        let mut gains = vec![(0, f64::from_bits(self.gain.load(Ordering::Relaxed)))];
        if let Some(changes) = unsafe { ComRef::from_raw(d.inputParameterChanges) } {
            for i in 0..unsafe { changes.getParameterCount() } {
                let Some(q) = (unsafe { ComRef::from_raw(changes.getParameterData(i)) }) else { continue };
                for k in 0..unsafe { q.getPointCount() } {
                    let (mut off, mut v) = (0, 0.0);
                    if unsafe { q.getPoint(k, &mut off, &mut v) } != kResultOk {
                        continue;
                    }
                    match unsafe { q.getParameterId() } {
                        7 => {
                            self.gain.store(v.to_bits(), Ordering::Relaxed);
                            gains.push((off.max(0) as usize, v));
                        }
                        3 => self.mode.store(v.to_bits(), Ordering::Relaxed),
                        12 => {
                            // The default the host sends first is not worth a line.
                            if (RECEIVED_FREQ.replace(v) - v).abs() > 1e-4 {
                                log_call(format!("freq={v}"));
                            }
                        }
                        15 => {
                            if (RECEIVED_SHAPE.replace(v) - v).abs() > 1e-4 {
                                log_call(format!("shape={v}"));
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        if d.numInputs != 1 || d.numOutputs != 1 {
            return kResultOk;
        }
        let frames = d.numSamples.max(0) as usize;
        let gain_at = |frame: usize| gains.iter().take_while(|g| g.0 <= frame).last().map_or(0.0, |g| 2.0 * g.1 as f32);
        let echo = ECHO_MEMORY.with(|c| c.get());
        let prev = if echo { f32::from_bits(self.prev_sample.load(Ordering::Relaxed)) } else { 0.0 };
        let (ins, outs) = unsafe { (channels(&*d.inputs, frames), channels(&*d.outputs, frames)) };
        for (i, o) in ins.iter().zip(outs) {
            for (frame, (x, y)) in i.iter().zip(o.iter_mut()).enumerate() {
                *y = gain_at(frame) * x + prev;
            }
        }
        // Offline renders have no UI idle loop of their own: post the sync message here, like
        // NI's processors do every block, so the tests can check which thread delivers it. From
        // the second block, rewrite the reusable host message and post it twice before the idle:
        // each delivery has to bring the payload of its own post.
        if d.processMode == ProcessModes_::kOffline as i32
            && let Some((peer, message)) = &*self.conn.lock().unwrap()
        {
            let block = self.message_block.fetch_add(1, Ordering::Relaxed) + 1;
            if block == 1 {
                post_fixture_sync(peer, message, 1);
            } else {
                let rewritten = block.saturating_mul(2);
                post_fixture_sync(peer, message, rewritten);
                post_fixture_sync(peer, message, rewritten.saturating_add(1));
            }
        }
        if echo && let Some(last) = ins.first().and_then(|c| c.last()) {
            self.prev_sample.store(last.to_bits(), Ordering::Relaxed);
        }
        kResultOk
    }
    unsafe fn getTailSamples(&self) -> u32 {
        0
    }
}

/// Per-controller repeated-send observations. The first offline block posts once; every later
/// block posts the same rewritten host message twice, so even-numbered deliveries start a pair
/// and odd-numbered ones complete it.
#[derive(Default)]
struct ConnCheck {
    deliveries: usize,
    pair_payload: Option<u8>,
}

struct GainController {
    gain: AtomicU64,
    freq: AtomicU64,
    shape: AtomicU64,
    /// The thread that created the instance; edit-controller methods are only legal there.
    thread: AtomicUsize,
    /// The host-created introduction sent while connecting, as a controller that learns its
    /// parameter set only after the component answers.
    hello: Mutex<Option<ComPtr<IMessage>>>,
    introduced: AtomicBool,
    /// Latest delivery report (f64 bits; NaN until a fixture sync message arrives). Saved in the
    /// controller state so tests can read it without an editor idle draining the connection queues.
    conn_report: AtomicU64,
    /// The host's component handler, kept so `notify` can report back as an edit.
    handler: Mutex<Option<ComPtr<IComponentHandler>>>,
    conn_check: Mutex<ConnCheck>,
    /// The track name from the host's last `setChannelContextInfos` (empty before one).
    channel: Mutex<String>,
    _live: Live,
}

struct View {
    attached: std::sync::atomic::AtomicBool,
    _live: Live,
}

impl Class for View {
    type Interfaces = (IPlugView,);
}

impl IPlugViewTrait for View {
    unsafe fn isPlatformTypeSupported(&self, t: FIDString) -> tresult {
        let t = unsafe { std::ffi::CStr::from_ptr(t) }.to_bytes();
        if t == b"NSView" || t == b"HWND" || t == b"X11EmbedWindowID" { kResultTrue } else { kResultFalse }
    }
    unsafe fn attached(&self, parent: *mut c_void, _t: FIDString) -> tresult {
        if parent.is_null() {
            return kInvalidArgument;
        }
        self.attached.store(true, Ordering::Relaxed);
        kResultOk
    }
    unsafe fn removed(&self) -> tresult {
        assert!(self.attached.swap(false, Ordering::Relaxed), "removed without attached");
        kResultOk
    }
    unsafe fn onWheel(&self, _d: f32) -> tresult {
        kResultFalse
    }
    unsafe fn onKeyDown(&self, _k: char16, _c: i16, _m: i16) -> tresult {
        kResultFalse
    }
    unsafe fn onKeyUp(&self, _k: char16, _c: i16, _m: i16) -> tresult {
        kResultFalse
    }
    unsafe fn getSize(&self, size: *mut ViewRect) -> tresult {
        let r = unsafe { &mut *size };
        *r = ViewRect { left: 0, top: 0, right: 320, bottom: 240 };
        kResultOk
    }
    unsafe fn onSize(&self, _s: *mut ViewRect) -> tresult {
        kResultOk
    }
    unsafe fn onFocus(&self, _s: TBool) -> tresult {
        kResultOk
    }
    unsafe fn setFrame(&self, _f: *mut IPlugFrame) -> tresult {
        kResultOk
    }
    unsafe fn canResize(&self) -> tresult {
        kResultTrue
    }
    /// Resizable between 200×150 and 1200×900 (a proposal outside is clamped into that range).
    unsafe fn checkSizeConstraint(&self, r: *mut ViewRect) -> tresult {
        let Some(r) = (unsafe { r.as_mut() }) else { return kInvalidArgument };
        r.right = r.left + (r.right - r.left).clamp(200, 1200);
        r.bottom = r.top + (r.bottom - r.top).clamp(150, 900);
        kResultTrue
    }
}

impl Drop for GainController {
    fn drop(&mut self) {
        messages::gone(self as *const Self as usize);
    }
}

impl Class for GainController {
    type Interfaces = (IEditController, IConnectionPoint, IMidiMapping, ChannelContext::IInfoListener);
}

impl ChannelContext::IInfoListenerTrait for GainController {
    unsafe fn setChannelContextInfos(&self, list: *mut IAttributeList) -> tresult {
        check_controller_thread(&self.thread);
        let Some(l) = (unsafe { ComRef::from_raw(list) }) else { return kInvalidArgument };
        let mut name: String128 = [0; 128];
        if unsafe { l.getString(ChannelContext::kChannelNameKey, name.as_mut_ptr(), size_of::<String128>() as u32) } != kResultOk {
            return kResultFalse;
        }
        let units: Vec<u16> = name.iter().copied().take_while(|&c| c != 0).collect();
        let mut length = 0i64;
        let told = if unsafe { l.getInt(ChannelContext::kChannelNameLengthKey, &mut length) } == kResultOk && length == units.len() as i64 {
            String::from_utf16_lossy(&units)
        } else {
            "(a name length that does not match the name)".to_string()
        };
        *self.channel.lock().unwrap() = told;
        kResultOk
    }
}

impl IMidiMappingTrait for GainController {
    unsafe fn getMidiControllerAssignment(&self, bus: i32, channel: i16, ctrl: CtrlNumber, id: *mut ParamID) -> tresult {
        if bus != 0 || channel != 0 || ctrl != 5 {
            return kResultFalse;
        }
        unsafe { *id = 7 };
        kResultOk
    }
}

impl IPluginBaseTrait for GainController {
    unsafe fn initialize(&self, context: *mut FUnknown) -> tresult {
        assert!(!context.is_null(), "host context");
        let Some(message) = host_message(context) else { return kResultFalse };
        *self.hello.lock().unwrap() = Some(message);
        self.thread.store(os_thread(), Ordering::SeqCst);
        messages::post(self as *const Self as usize);
        if messages::fails(3) { kInternalError } else { kResultOk }
    }
    unsafe fn terminate(&self) -> tresult {
        *self.hello.lock().unwrap() = None;
        kResultOk
    }
}

impl IConnectionPointTrait for GainController {
    unsafe fn connect(&self, other: *mut IConnectionPoint) -> tresult {
        let Some(peer) = (unsafe { ComRef::from_raw(other) }) else { return kInvalidArgument };
        let Some(hello) = self.hello.lock().unwrap().clone() else { return kNotInitialized };
        unsafe { hello.setMessageID(c"FixtureHello".as_ptr()) };
        unsafe { peer.notify(hello.as_ptr()) };
        kResultOk
    }
    unsafe fn disconnect(&self, _other: *mut IConnectionPoint) -> tresult {
        kResultOk
    }
    unsafe fn notify(&self, message: *mut IMessage) -> tresult {
        // The component's answer introduces this controller; before it the controller acts like
        // one that cannot know its parameter set yet.
        if is_message(message, c"FixtureReply") {
            self.introduced.store(true, Ordering::Relaxed);
            return kResultOk;
        }
        // `notify` is a UI-thread call in the VST3 contract. Report the thread it ran on as a
        // Level edit the host's tests read back. Of a repeated-send pair the first must bring the
        // even payload and the second the odd one after it: the odd one twice means the rewrite
        // reached the message that was already posted.
        let on_ui_thread = os_thread() == ENTRY_THREAD.load(Ordering::SeqCst);
        let payload = fixture_sync_payload(message);
        let mut check = self.conn_check.lock().unwrap();
        check.deliveries += 1;
        let mut report: f64 = if on_ui_thread { 0.5 } else { 0.0 };
        if check.deliveries == 1 {
            report += 0.5;
        } else if check.deliveries % 2 == 0 {
            check.pair_payload = payload;
        } else {
            let each_its_own = matches!((check.pair_payload.take(), payload), (Some(first), Some(last)) if first % 2 == 0 && last == first + 1);
            if each_its_own {
                report += 0.5;
            }
        }
        drop(check);
        self.conn_report.store(report.to_bits(), Ordering::Relaxed);
        if let Some(h) = &*self.handler.lock().unwrap() {
            unsafe { h.performEdit(13, report) };
        }
        kResultOk
    }
}

/// Edit-controller methods are only legal on the thread that created the instance (the host's
/// UI thread in the app, the creating thread in these tests): a call from the audio thread is
/// the race that crashes real plugins that are not internally synchronised (#722).
fn check_controller_thread(thread: &AtomicUsize) {
    let t = thread.load(Ordering::SeqCst);
    if t != 0 && os_thread() != t {
        violation("edit controller method called off the creating thread");
    }
}

const GAIN_PARAMS: [(u32, &str, &str, i32, f64, i32); 8] = [
    (7, "Gain", "dB", 0, 0.5, ParameterInfo_::ParameterFlags_::kCanAutomate),
    (9, "Secret", "", 0, 0.0, ParameterInfo_::ParameterFlags_::kIsHidden),
    (3, "Mode", "", 2, 0.0, ParameterInfo_::ParameterFlags_::kIsList),
    (11, "Bypass", "", 1, 0.0, ParameterInfo_::ParameterFlags_::kIsBypass),
    (12, "Freq", "Hz", 0, 0.5, 0),
    // Like JUCE and the SDK's default `Parameter`: no plain mapping (identity), so the real range
    // is only in the plugin's own text (-24..+24, the default 0.375 is -6), without the units.
    (13, "Level", "dB", 0, 0.375, ParameterInfo_::ParameterFlags_::kCanAutomate),
    // Identity too, but its text already carries the units (0..12 dB).
    (14, "Drive", "dB", 0, 0.0, ParameterInfo_::ParameterFlags_::kCanAutomate),
    // Many normalized values share the plain value 0.5.
    (15, "Shape", "", 0, 0.0, ParameterInfo_::ParameterFlags_::kCanAutomate),
];

impl IEditControllerTrait for GainController {
    unsafe fn setComponentState(&self, state: *mut IBStream) -> tresult {
        check_controller_thread(&self.thread);
        let Some(s) = (unsafe { ComRef::from_raw(state) }) else { return kInvalidArgument };
        let mut bytes = [0u8; 8];
        let mut n = 0;
        if unsafe { s.read(bytes.as_mut_ptr().cast(), 8, &mut n) } == kResultOk && n == 8 {
            let shown = if SHOW_DOUBLE.with(|c| c.get()) { 2.0 } else { 1.0 };
            self.gain.store((shown * f64::from_le_bytes(bytes)).to_bits(), Ordering::Relaxed);
        }
        kResultOk
    }
    unsafe fn setState(&self, state: *mut IBStream) -> tresult {
        check_controller_thread(&self.thread);
        let Some(s) = (unsafe { ComRef::from_raw(state) }) else { return kInvalidArgument };
        let mut bytes = [0u8; 16];
        let mut n = 0;
        if unsafe { s.read(bytes.as_mut_ptr().cast(), 16, &mut n) } == kResultOk && n >= 8 {
            self.freq.store(f64::from_le_bytes(bytes[..8].try_into().unwrap()).clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
            if n == 16 {
                self.conn_report.store(u64::from_le_bytes(bytes[8..].try_into().unwrap()), Ordering::Relaxed);
            }
        }
        if unsafe { s.read(bytes.as_mut_ptr().cast(), 8, &mut n) } == kResultOk && n == 8 {
            self.shape.store(f64::from_le_bytes(bytes[..8].try_into().unwrap()).clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
        }
        kResultOk
    }
    unsafe fn getState(&self, state: *mut IBStream) -> tresult {
        check_controller_thread(&self.thread);
        let Some(s) = (unsafe { ComRef::from_raw(state) }) else { return kInvalidArgument };
        let mut bytes = vec![0u8; 24];
        bytes[..8].copy_from_slice(&f64::from_bits(self.freq.load(Ordering::Relaxed)).to_le_bytes());
        bytes[8..16].copy_from_slice(&self.conn_report.load(Ordering::Relaxed).to_le_bytes());
        bytes[16..].copy_from_slice(&f64::from_bits(self.shape.load(Ordering::Relaxed)).to_le_bytes());
        bytes.extend_from_slice(self.channel.lock().unwrap().as_bytes());
        let mut n = 0;
        unsafe { s.write(bytes.as_mut_ptr().cast(), bytes.len() as i32, &mut n) }
    }
    unsafe fn getParameterCount(&self) -> i32 {
        check_controller_thread(&self.thread);
        if self.introduced.load(Ordering::Relaxed) { GAIN_PARAMS.len() as i32 } else { 0 }
    }
    unsafe fn getParameterInfo(&self, index: i32, info: *mut ParameterInfo) -> tresult {
        check_controller_thread(&self.thread);
        let Some(&(id, title, units, steps, def, flags)) = GAIN_PARAMS.get(index as usize) else { return kInvalidArgument };
        let i = unsafe { &mut *info };
        i.id = id;
        copy_c16(title, &mut i.title);
        copy_c16(title, &mut i.shortTitle);
        copy_c16(units, &mut i.units);
        i.stepCount = steps;
        i.defaultNormalizedValue = def;
        i.unitId = 0;
        i.flags = flags;
        kResultOk
    }
    unsafe fn getParamStringByValue(&self, id: u32, n: f64, string: *mut String128) -> tresult {
        check_controller_thread(&self.thread);
        let s = unsafe { &mut *string };
        let text = match id {
            3 => ["A", "B", "C"][((n * 2.0).round() as usize).min(2)].to_string(),
            13 => format!("{:.1}", 48.0 * n - 24.0).replace('-', "\u{2212}"),
            14 => format!("{:.1} dB", 12.0 * n),
            _ => format!("{:.2}", unsafe { self.normalizedParamToPlain(id, n) }),
        };
        copy_c16(&text, s);
        kResultOk
    }
    unsafe fn getParamValueByString(&self, id: u32, s: *mut TChar, v: *mut f64) -> tresult {
        check_controller_thread(&self.thread);
        if id != 13 || s.is_null() || v.is_null() {
            return kNotImplemented;
        }
        let len = (0..128).position(|i| unsafe { *s.add(i) } == 0).unwrap_or(128);
        let text = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(s, len) }).replace('\u{2212}', "-");
        // The number only. `units` carries "dB"; this parser does not strip it, so a host that
        // appended the unit has to take that one suffix off before the text will parse.
        let Ok(db) = text.trim().parse::<f64>() else { return kInvalidArgument };
        unsafe { *v = ((db + 24.0) / 48.0).clamp(0.0, 1.0) };
        kResultOk
    }
    unsafe fn normalizedParamToPlain(&self, id: u32, n: f64) -> f64 {
        check_controller_thread(&self.thread);
        match id {
            7 => 2.0 * n,
            3 => (n * 2.0).round(),
            12 => 20.0 * 1000f64.powf(n),
            15 => (2.0 * n).min(0.5) + (2.0 * n - 1.5).max(0.0),
            _ => n,
        }
    }
    unsafe fn plainParamToNormalized(&self, id: u32, v: f64) -> f64 {
        check_controller_thread(&self.thread);
        match id {
            7 => v / 2.0,
            3 => v / 2.0,
            12 => (v / 20.0).ln() / 1000f64.ln(),
            15 => {
                if v <= 0.5 {
                    v / 2.0
                } else {
                    v / 2.0 + 0.5
                }
            }
            _ => v,
        }
    }
    unsafe fn getParamNormalized(&self, id: u32) -> f64 {
        check_controller_thread(&self.thread);
        match id {
            7 if HIDE_GAIN.with(|c| c.get()) => f64::NAN,
            7 => f64::from_bits(self.gain.load(Ordering::Relaxed)),
            12 => f64::from_bits(self.freq.load(Ordering::Relaxed)),
            15 => f64::from_bits(self.shape.load(Ordering::Relaxed)),
            _ => 0.0,
        }
    }
    unsafe fn setParamNormalized(&self, id: u32, v: f64) -> tresult {
        check_controller_thread(&self.thread);
        if id == 7 {
            self.gain.store(v.to_bits(), Ordering::Relaxed);
        } else if id == 12 {
            self.freq.store(v.to_bits(), Ordering::Relaxed);
        } else if id == 15 {
            self.shape.store(v.to_bits(), Ordering::Relaxed);
        }
        kResultOk
    }
    unsafe fn setComponentHandler(&self, handler: *mut IComponentHandler) -> tresult {
        check_controller_thread(&self.thread);
        // Exercise the host's handler: an edit from the "plugin GUI" must be accepted.
        if let Some(h) = unsafe { ComRef::from_raw(handler) } {
            *self.handler.lock().unwrap() = Some(h.to_com_ptr());
            assert_eq!(unsafe { h.beginEdit(7) }, kResultOk);
            assert_eq!(unsafe { h.performEdit(7, 0.9) }, kResultOk);
            assert_eq!(unsafe { h.endEdit(7) }, kResultOk);
        }
        kResultOk
    }
    unsafe fn createView(&self, name: FIDString) -> *mut IPlugView {
        check_controller_thread(&self.thread);
        if name.is_null() || unsafe { std::ffi::CStr::from_ptr(name) }.to_bytes() != b"editor" {
            return std::ptr::null_mut();
        }
        match ComWrapper::new(View { attached: std::sync::atomic::AtomicBool::new(false), _live: Live::new(&OBJECTS) }).to_com_ptr::<IPlugView>() {
            Some(p) => p.into_raw(),
            None => std::ptr::null_mut(),
        }
    }
}

// ---- synth ---------------------------------------------------------------------------------

struct Synth {
    level: AtomicU32,
    context_output: AtomicBool,
    /// The Program Change parameter's step count: the number of programs less one.
    programs: AtomicI32,
    /// One of the `MAPPING_*` constants.
    mapping: AtomicU8,
    /// Packed channel/key of the one test voice, or MAX when no key is held.
    active_note: AtomicU32,
    /// `IMidiMapping` answers for channel 1 only.
    first_channel_only: bool,
    /// The thread that created the instance; edit-controller methods are only legal there.
    thread: AtomicUsize,
    /// The sounds it needs before it plays ("Fixture Kit Synth").
    kit: Option<messages::Kit>,
    _live: Live,
}

impl Class for Synth {
    type Interfaces = (IComponent, IAudioProcessor, IEditController, IMidiMapping);
}

/// The synth's hidden parameter that MIDI CC 7 drives.
const VOLUME_PARAM: ParamID = 1;
const PROGRAM_PARAM: ParamID = 2000;

/// Controller 130 answers with the entry past channel 1's row of a 130-controller table: channel
/// 2's Bank Select, here the volume parameter.
const MAPPING_PAST_THE_ROW: u8 = 1;
/// Program Change drives the volume parameter, which the controller doesn't report.
const MAPPING_UNREPORTED: u8 = 2;
/// From the next `setupProcessing` on, no Program Change is assigned.
const MAPPING_DROPPED_AT_SETUP: u8 = 3;
const MAPPING_DROPPED: u8 = 4;

impl IMidiMappingTrait for Synth {
    unsafe fn getMidiControllerAssignment(&self, bus: i32, channel: i16, ctrl: CtrlNumber, id: *mut ParamID) -> tresult {
        let channels = if self.first_channel_only { 0..1 } else { 0..16 };
        if bus != 0 || !channels.contains(&channel) {
            return kResultFalse;
        }
        let mapping = self.mapping.load(Ordering::Relaxed);
        let param = match (channel, ctrl) {
            (_, 7) => VOLUME_PARAM + channel as u32,
            (1, 0) if mapping == MAPPING_PAST_THE_ROW => VOLUME_PARAM,
            (0, 130) if matches!(mapping, MAPPING_PAST_THE_ROW | MAPPING_UNREPORTED) => VOLUME_PARAM,
            (0, 130) if mapping != MAPPING_DROPPED => PROGRAM_PARAM,
            _ => return kResultFalse,
        };
        unsafe { *id = param };
        kResultOk
    }
}

impl IPluginBaseTrait for Synth {
    unsafe fn initialize(&self, _context: *mut FUnknown) -> tresult {
        self.thread.store(os_thread(), Ordering::SeqCst);
        kResultOk
    }
    unsafe fn terminate(&self) -> tresult {
        kResultOk
    }
}

impl IComponentTrait for Synth {
    unsafe fn getControllerClassId(&self, _class_id: *mut TUID) -> tresult {
        kNotImplemented
    }
    unsafe fn setIoMode(&self, _mode: IoMode) -> tresult {
        kResultOk
    }
    unsafe fn getBusCount(&self, media: MediaType, dir: BusDirection) -> i32 {
        let out = dir == BusDirections_::kOutput as BusDirection;
        if media == MediaTypes_::kAudio as MediaType && out {
            1
        } else if media == MediaTypes_::kEvent as MediaType && !out {
            1
        } else {
            0
        }
    }
    unsafe fn getBusInfo(&self, media: MediaType, dir: BusDirection, index: i32, bus: *mut BusInfo) -> tresult {
        if index != 0 {
            return kInvalidArgument;
        }
        if media == MediaTypes_::kAudio as MediaType && dir == BusDirections_::kOutput as BusDirection {
            audio_bus(bus, dir, "Out");
            return kResultOk;
        }
        if media == MediaTypes_::kEvent as MediaType && dir == BusDirections_::kInput as BusDirection {
            let b = unsafe { &mut *bus };
            b.mediaType = media;
            b.direction = dir;
            b.channelCount = 16;
            copy_c16("Notes", &mut b.name);
            b.busType = BusTypes_::kMain as BusType;
            b.flags = BusInfo_::BusFlags_::kDefaultActive as u32;
            return kResultOk;
        }
        kInvalidArgument
    }
    unsafe fn getRoutingInfo(&self, _i: *mut RoutingInfo, _o: *mut RoutingInfo) -> tresult {
        kNotImplemented
    }
    unsafe fn activateBus(&self, _m: MediaType, _d: BusDirection, _i: i32, _s: TBool) -> tresult {
        kResultOk
    }
    unsafe fn setActive(&self, _state: TBool) -> tresult {
        kResultOk
    }
    unsafe fn setState(&self, state: *mut IBStream) -> tresult {
        let Some(s) = (unsafe { ComRef::from_raw(state) }) else { return kInvalidArgument };
        let mut bytes = [0u8; 2];
        let mut n = 0;
        // An empty state keeps the bank as it is.
        if unsafe { s.read(bytes.as_mut_ptr().cast(), 2, &mut n) } == kResultOk {
            if n >= 1 && bytes[0] > 0 {
                self.programs.store(i32::from(bytes[0]), Ordering::Relaxed);
            }
            if n == 2 {
                self.mapping.store(bytes[1], Ordering::Relaxed);
            }
        }
        kResultOk
    }
    unsafe fn getState(&self, state: *mut IBStream) -> tresult {
        let Some(s) = (unsafe { ComRef::from_raw(state) }) else { return kInvalidArgument };
        let mut byte = u8::try_from(self.programs.load(Ordering::Relaxed)).unwrap_or(u8::MAX);
        let mut n = 0;
        unsafe { s.write((&raw mut byte).cast(), 1, &mut n) }
    }
}

impl IAudioProcessorTrait for Synth {
    unsafe fn setBusArrangements(&self, _i: *mut SpeakerArrangement, n_in: i32, outputs: *mut SpeakerArrangement, n_out: i32) -> tresult {
        if n_in == 0 && n_out == 1 && unsafe { *outputs } == SpeakerArr::kStereo { kResultTrue } else { kResultFalse }
    }
    unsafe fn getBusArrangement(&self, dir: BusDirection, index: i32, arr: *mut SpeakerArrangement) -> tresult {
        if dir != BusDirections_::kOutput as BusDirection || index != 0 {
            return kInvalidArgument;
        }
        unsafe { *arr = SpeakerArr::kStereo };
        kResultOk
    }
    unsafe fn canProcessSampleSize(&self, size: i32) -> tresult {
        if size == SymbolicSampleSizes_::kSample32 as i32 { kResultOk } else { kNotImplemented }
    }
    unsafe fn getLatencySamples(&self) -> u32 {
        0
    }
    unsafe fn setupProcessing(&self, _setup: *mut ProcessSetup) -> tresult {
        let _ = self.mapping.compare_exchange(MAPPING_DROPPED_AT_SETUP, MAPPING_DROPPED, Ordering::Relaxed, Ordering::Relaxed);
        kResultOk
    }
    unsafe fn setProcessing(&self, _state: TBool) -> tresult {
        kResultOk
    }
    unsafe fn process(&self, data: *mut ProcessData) -> tresult {
        let d = unsafe { &*data };
        if d.numOutputs != 1 {
            return kResultOk;
        }
        let frames = d.numSamples.max(0) as usize;
        let mut events = Vec::new();
        if let Some(list) = unsafe { ComRef::from_raw(d.inputEvents) } {
            for i in 0..unsafe { list.getEventCount() } {
                let mut e: Event = unsafe { std::mem::zeroed() };
                if unsafe { list.getEvent(i, &mut e) } == kResultOk {
                    events.push(e);
                }
            }
        }
        // Every volume and program point of the block, in queue order at one offset.
        let mut points = Vec::new();
        if let Some(changes) = unsafe { ComRef::from_raw(d.inputParameterChanges) } {
            for i in 0..unsafe { changes.getParameterCount() } {
                let Some(queue) = (unsafe { ComRef::from_raw(changes.getParameterData(i)) }) else { continue };
                let id = unsafe { queue.getParameterId() };
                if id != PROGRAM_PARAM && !(VOLUME_PARAM..VOLUME_PARAM + 16).contains(&id) {
                    continue;
                }
                for point in 0..unsafe { queue.getPointCount() } {
                    let (mut at, mut value) = (0, 0.0);
                    if unsafe { queue.getPoint(point, &mut at, &mut value) } == kResultOk {
                        points.push((at.max(0) as usize, id, value));
                    }
                }
            }
        }
        points.sort_by_key(|&(at, _, _)| at);
        let mut points = points.into_iter().peekable();
        let context = unsafe { d.processContext.as_ref() }.map(|c| [c.projectTimeSamples as f32, c.projectTimeMusic as f32]);
        let outs = unsafe { channels(&*d.outputs, frames) };
        let mut level = f32::from_bits(self.level.load(Ordering::Relaxed));
        let mut active_note = self.active_note.load(Ordering::Relaxed);
        let mut context_output = self.context_output.load(Ordering::Relaxed);
        let mut out = vec![[0.0f32; 2]; frames];
        for (i, o) in out.iter_mut().enumerate() {
            for e in events.iter().filter(|e| e.sampleOffset as usize == i) {
                if e.r#type == Event_::EventTypes_::kNoteOnEvent as u16 {
                    let on = unsafe { e.__field0.noteOn };
                    active_note = (u32::from(on.channel as u16) << 8) | u32::from(on.pitch as u16);
                    level = on.velocity + f32::from(on.channel);
                } else if e.r#type == Event_::EventTypes_::kNoteOffEvent as u16 {
                    let off = unsafe { e.__field0.noteOff };
                    if active_note == (u32::from(off.channel as u16) << 8) | u32::from(off.pitch as u16) {
                        level = 0.0;
                        active_note = u32::MAX;
                    }
                } else if e.r#type == Event_::EventTypes_::kPolyPressureEvent as u16 {
                    level = unsafe { e.__field0.polyPressure.pressure };
                }
            }
            while let Some((_, id, value)) = points.next_if(|&(at, _, _)| at == i) {
                if id == PROGRAM_PARAM {
                    // The last test program exposes the process context on the stereo output.
                    context_output = value == 1.0;
                    level = 10.0 + (value * f64::from(self.programs.load(Ordering::Relaxed))).round() as f32;
                } else {
                    // Encode the mapped channel in the test signal, so routing a channel-10
                    // controller through channel 1 cannot accidentally pass the integration test.
                    level = value as f32 + (id - VOLUME_PARAM) as f32;
                }
            }
            *o =
                if self.kit.as_ref().is_none_or(messages::Kit::loaded) { context.filter(|_| context_output).unwrap_or([level; 2]) } else { [0.0; 2] };
        }
        self.level.store(level.to_bits(), Ordering::Relaxed);
        self.active_note.store(active_note, Ordering::Relaxed);
        self.context_output.store(context_output, Ordering::Relaxed);
        for (index, ch) in outs.into_iter().enumerate() {
            for (sample, frame) in ch.iter_mut().zip(&out) {
                *sample = frame.get(index).copied().unwrap_or(0.0);
            }
        }
        kResultOk
    }
    unsafe fn getTailSamples(&self) -> u32 {
        0
    }
}

impl IEditControllerTrait for Synth {
    unsafe fn setComponentState(&self, _state: *mut IBStream) -> tresult {
        check_controller_thread(&self.thread);
        kResultOk
    }
    unsafe fn setState(&self, _state: *mut IBStream) -> tresult {
        check_controller_thread(&self.thread);
        kResultOk
    }
    unsafe fn getState(&self, _state: *mut IBStream) -> tresult {
        check_controller_thread(&self.thread);
        kResultOk
    }
    unsafe fn getParameterCount(&self) -> i32 {
        check_controller_thread(&self.thread);
        1
    }
    unsafe fn getParameterInfo(&self, index: i32, info: *mut ParameterInfo) -> tresult {
        check_controller_thread(&self.thread);
        if index != 0 {
            return kInvalidArgument;
        }
        let info = unsafe { &mut *info };
        info.id = PROGRAM_PARAM;
        copy_c16("Program", &mut info.title);
        info.stepCount = self.programs.load(Ordering::Relaxed);
        info.flags = ParameterInfo_::ParameterFlags_::kIsProgramChange | ParameterInfo_::ParameterFlags_::kIsHidden;
        kResultOk
    }
    unsafe fn getParamStringByValue(&self, _id: u32, _n: f64, _s: *mut String128) -> tresult {
        check_controller_thread(&self.thread);
        kInvalidArgument
    }
    unsafe fn getParamValueByString(&self, _id: u32, _s: *mut TChar, _v: *mut f64) -> tresult {
        check_controller_thread(&self.thread);
        kInvalidArgument
    }
    unsafe fn normalizedParamToPlain(&self, _id: u32, n: f64) -> f64 {
        check_controller_thread(&self.thread);
        n
    }
    unsafe fn plainParamToNormalized(&self, _id: u32, v: f64) -> f64 {
        check_controller_thread(&self.thread);
        v
    }
    unsafe fn getParamNormalized(&self, _id: u32) -> f64 {
        check_controller_thread(&self.thread);
        0.0
    }
    unsafe fn setParamNormalized(&self, _id: u32, _v: f64) -> tresult {
        check_controller_thread(&self.thread);
        kResultOk
    }
    unsafe fn setComponentHandler(&self, _handler: *mut IComponentHandler) -> tresult {
        check_controller_thread(&self.thread);
        kResultOk
    }
    unsafe fn createView(&self, _name: FIDString) -> *mut IPlugView {
        check_controller_thread(&self.thread);
        std::ptr::null_mut()
    }
}

// ---- MIDI controller stand-ins (like JUCE) -------------------------------------------------

/// Controllers per channel in VST3 numbering: CC 0–127, then aftertouch (128) and pitch bend (129).
const CC_PER_CHANNEL: u32 = 130;
/// Id of channel 1's CC 0; channel `c`, controller `n` is `CC_BASE + 130 * c + n`.
const CC_BASE: u32 = 1_000_000;
const CC_RESET_ALL: u32 = 121;
/// The one parameter that is more than a stand-in, and the value the controller reports for it.
const CC_REAL: u32 = 11;
const CC_REAL_VALUE: f64 = 0.75;

/// What JUCE's VST3 wrapper does with `JUCE_VST3_EMULATE_MIDI_CC_WITH_PARAMETERS`: every MIDI
/// controller of every channel is a visible parameter (`IMidiMapping` points at it), and each
/// change to one is played as that controller message, in time order and then queue order.
/// CC 121 ("reset all controllers") sets the channel's controllers back to 0. The output is
/// channel 1's CC 5 (left) and [`CC_REAL`] (right) after the block's changes.
struct CcSynth {
    controllers: std::sync::Mutex<[[f64; CC_PER_CHANNEL as usize]; 16]>,
    /// What the controller reports for channel 1's CC 5, from the state; the processor is not told.
    reported: std::sync::Mutex<f64>,
    _live: Live,
}

impl Class for CcSynth {
    type Interfaces = (IComponent, IAudioProcessor, IEditController, IMidiMapping);
}

impl IMidiMappingTrait for CcSynth {
    unsafe fn getMidiControllerAssignment(&self, bus: i32, channel: i16, ctrl: CtrlNumber, id: *mut ParamID) -> tresult {
        if bus != 0 || !(0..16).contains(&channel) || !(0..CC_PER_CHANNEL as i16).contains(&ctrl) {
            return kResultFalse;
        }
        unsafe { *id = CC_BASE + CC_PER_CHANNEL * channel as u32 + ctrl as u32 };
        kResultOk
    }
}

impl IPluginBaseTrait for CcSynth {
    unsafe fn initialize(&self, _context: *mut FUnknown) -> tresult {
        kResultOk
    }
    unsafe fn terminate(&self) -> tresult {
        kResultOk
    }
}

impl IComponentTrait for CcSynth {
    unsafe fn getControllerClassId(&self, _class_id: *mut TUID) -> tresult {
        kNotImplemented
    }
    unsafe fn setIoMode(&self, _mode: IoMode) -> tresult {
        kResultOk
    }
    unsafe fn getBusCount(&self, media: MediaType, dir: BusDirection) -> i32 {
        let out = dir == BusDirections_::kOutput as BusDirection;
        i32::from((media == MediaTypes_::kAudio as MediaType && out) || (media == MediaTypes_::kEvent as MediaType && !out))
    }
    unsafe fn getBusInfo(&self, media: MediaType, dir: BusDirection, index: i32, bus: *mut BusInfo) -> tresult {
        if index != 0 {
            return kInvalidArgument;
        }
        if media == MediaTypes_::kAudio as MediaType && dir == BusDirections_::kOutput as BusDirection {
            audio_bus(bus, dir, "Out");
            return kResultOk;
        }
        if media == MediaTypes_::kEvent as MediaType && dir == BusDirections_::kInput as BusDirection {
            let b = unsafe { &mut *bus };
            b.mediaType = media;
            b.direction = dir;
            b.channelCount = 16;
            copy_c16("MIDI", &mut b.name);
            b.busType = BusTypes_::kMain as BusType;
            b.flags = BusInfo_::BusFlags_::kDefaultActive as u32;
            return kResultOk;
        }
        kInvalidArgument
    }
    unsafe fn getRoutingInfo(&self, _i: *mut RoutingInfo, _o: *mut RoutingInfo) -> tresult {
        kNotImplemented
    }
    unsafe fn activateBus(&self, _m: MediaType, _d: BusDirection, _i: i32, _s: TBool) -> tresult {
        kResultOk
    }
    unsafe fn setActive(&self, _state: TBool) -> tresult {
        kResultOk
    }
    unsafe fn setState(&self, _state: *mut IBStream) -> tresult {
        kResultOk
    }
    unsafe fn getState(&self, _state: *mut IBStream) -> tresult {
        kResultOk
    }
}

impl IAudioProcessorTrait for CcSynth {
    unsafe fn setBusArrangements(&self, _i: *mut SpeakerArrangement, n_in: i32, outputs: *mut SpeakerArrangement, n_out: i32) -> tresult {
        if n_in == 0 && n_out == 1 && unsafe { *outputs } == SpeakerArr::kStereo { kResultTrue } else { kResultFalse }
    }
    unsafe fn getBusArrangement(&self, dir: BusDirection, index: i32, arr: *mut SpeakerArrangement) -> tresult {
        if dir != BusDirections_::kOutput as BusDirection || index != 0 {
            return kInvalidArgument;
        }
        unsafe { *arr = SpeakerArr::kStereo };
        kResultOk
    }
    unsafe fn canProcessSampleSize(&self, size: i32) -> tresult {
        if size == SymbolicSampleSizes_::kSample32 as i32 { kResultOk } else { kNotImplemented }
    }
    unsafe fn getLatencySamples(&self) -> u32 {
        0
    }
    unsafe fn setupProcessing(&self, _setup: *mut ProcessSetup) -> tresult {
        kResultOk
    }
    unsafe fn setProcessing(&self, _state: TBool) -> tresult {
        kResultOk
    }
    unsafe fn process(&self, data: *mut ProcessData) -> tresult {
        let d = unsafe { &*data };
        // (offset, channel, controller, value) in queue order, then sorted by offset only.
        let mut messages = Vec::new();
        if let Some(changes) = unsafe { ComRef::from_raw(d.inputParameterChanges) } {
            for i in 0..unsafe { changes.getParameterCount() } {
                let Some(q) = (unsafe { ComRef::from_raw(changes.getParameterData(i)) }) else { continue };
                let Some(n) = unsafe { q.getParameterId() }.checked_sub(CC_BASE).filter(|&n| n < 16 * CC_PER_CHANNEL) else { continue };
                for k in 0..unsafe { q.getPointCount() } {
                    let (mut at, mut v) = (0i32, 0f64);
                    if unsafe { q.getPoint(k, &mut at, &mut v) } == kResultOk {
                        messages.push((at, (n / CC_PER_CHANNEL) as usize, n % CC_PER_CHANNEL, v));
                    }
                }
            }
        }
        messages.sort_by_key(|m| m.0);
        let mut controllers = self.controllers.lock().unwrap();
        for (_, ch, n, v) in messages {
            if n == CC_RESET_ALL {
                controllers[ch] = [0.0; CC_PER_CHANNEL as usize];
            } else {
                controllers[ch][n as usize] = v;
            }
        }
        if d.numOutputs == 1 {
            let levels = [controllers[0][5] as f32, controllers[0][CC_REAL as usize] as f32];
            for (ch, level) in unsafe { channels(&*d.outputs, d.numSamples.max(0) as usize) }.into_iter().zip(levels) {
                ch.fill(level);
            }
        }
        kResultOk
    }
    unsafe fn getTailSamples(&self) -> u32 {
        0
    }
}

impl IEditControllerTrait for CcSynth {
    unsafe fn setComponentState(&self, state: *mut IBStream) -> tresult {
        let mut value = [0u8; 8];
        let mut n = 0i32;
        if let Some(s) = unsafe { ComRef::from_raw(state) }
            && unsafe { s.read(value.as_mut_ptr().cast(), 8, &mut n) } == kResultOk
            && n == 8
        {
            *self.reported.lock().unwrap() = f64::from_le_bytes(value);
        }
        kResultOk
    }
    unsafe fn setState(&self, _state: *mut IBStream) -> tresult {
        kResultOk
    }
    unsafe fn getState(&self, _state: *mut IBStream) -> tresult {
        kResultOk
    }
    unsafe fn getParameterCount(&self) -> i32 {
        (16 * CC_PER_CHANNEL) as i32
    }
    unsafe fn getParameterInfo(&self, index: i32, info: *mut ParameterInfo) -> tresult {
        let Some(index) = u32::try_from(index).ok().filter(|&i| i < 16 * CC_PER_CHANNEL) else { return kInvalidArgument };
        let i = unsafe { &mut *info };
        i.id = CC_BASE + index;
        let title = format!("MIDI CC {}|{}", index / CC_PER_CHANNEL, index % CC_PER_CHANNEL);
        copy_c16(&title, &mut i.title);
        copy_c16(&title, &mut i.shortTitle);
        copy_c16("", &mut i.units);
        i.stepCount = 0;
        i.defaultNormalizedValue = 0.0;
        i.unitId = 0;
        i.flags = if index == CC_REAL { ParameterInfo_::ParameterFlags_::kCanAutomate as i32 } else { 0 };
        kResultOk
    }
    unsafe fn getParamStringByValue(&self, _id: u32, n: f64, string: *mut String128) -> tresult {
        copy_c16(&format!("{n:.3}"), unsafe { &mut *string });
        kResultOk
    }
    unsafe fn getParamValueByString(&self, _id: u32, _s: *mut TChar, _v: *mut f64) -> tresult {
        kNotImplemented
    }
    unsafe fn normalizedParamToPlain(&self, _id: u32, n: f64) -> f64 {
        n
    }
    unsafe fn plainParamToNormalized(&self, _id: u32, v: f64) -> f64 {
        v
    }
    unsafe fn getParamNormalized(&self, id: u32) -> f64 {
        match id.wrapping_sub(CC_BASE) {
            CC_REAL => CC_REAL_VALUE,
            5 => *self.reported.lock().unwrap(),
            _ => 0.0,
        }
    }
    unsafe fn setParamNormalized(&self, _id: u32, _v: f64) -> tresult {
        kResultOk
    }
    unsafe fn setComponentHandler(&self, _handler: *mut IComponentHandler) -> tresult {
        kResultOk
    }
    unsafe fn createView(&self, _name: FIDString) -> *mut IPlugView {
        std::ptr::null_mut()
    }
}

// ---- controller-driven parameters ------------------------------------------------------------

/// (id, title, flags, mapped channel (0-based), controller)
const CC_PARAMS: [(u32, &str, i32, i16, CtrlNumber); 2] =
    [(1, "Volume", ParameterInfo_::ParameterFlags_::kCanAutomate, 0, 7), (2, "Expression", 0, 1, 11)];

/// Its hidden Program Change parameter, for channel 1. Neither sound nor state follows it.
const CC_PROGRAM: u32 = 3;

struct Cc {
    /// What the processor plays, per entry of `CC_PARAMS`.
    played: [AtomicU64; 2],
    /// What the controller reports, per entry of `CC_PARAMS`.
    shown: [AtomicU64; 2],
    _live: Live,
}

impl Cc {
    fn index(id: u32) -> Option<usize> {
        CC_PARAMS.iter().position(|p| p.0 == id)
    }
}

impl Class for Cc {
    type Interfaces = (IComponent, IAudioProcessor, IEditController, IMidiMapping);
}

impl IMidiMappingTrait for Cc {
    unsafe fn getMidiControllerAssignment(&self, bus: i32, channel: i16, ctrl: CtrlNumber, id: *mut ParamID) -> tresult {
        match CC_PARAMS.iter().find(|p| bus == 0 && p.3 == channel && p.4 == ctrl) {
            Some(p) => {
                unsafe { *id = p.0 };
                kResultOk
            }
            None if (bus, channel, ctrl) == (0, 0, 130) => {
                unsafe { *id = CC_PROGRAM };
                kResultOk
            }
            None => kResultFalse,
        }
    }
}

impl IPluginBaseTrait for Cc {
    unsafe fn initialize(&self, _context: *mut FUnknown) -> tresult {
        kResultOk
    }
    unsafe fn terminate(&self) -> tresult {
        kResultOk
    }
}

impl IComponentTrait for Cc {
    unsafe fn getControllerClassId(&self, _class_id: *mut TUID) -> tresult {
        kNotImplemented
    }
    unsafe fn setIoMode(&self, _mode: IoMode) -> tresult {
        kResultOk
    }
    unsafe fn getBusCount(&self, media: MediaType, _dir: BusDirection) -> i32 {
        if media == MediaTypes_::kAudio as MediaType { 1 } else { 0 }
    }
    unsafe fn getBusInfo(&self, media: MediaType, dir: BusDirection, index: i32, bus: *mut BusInfo) -> tresult {
        if media != MediaTypes_::kAudio as MediaType || index != 0 {
            return kInvalidArgument;
        }
        audio_bus(bus, dir, "Main");
        kResultOk
    }
    unsafe fn getRoutingInfo(&self, _i: *mut RoutingInfo, _o: *mut RoutingInfo) -> tresult {
        kNotImplemented
    }
    unsafe fn activateBus(&self, _m: MediaType, _d: BusDirection, _i: i32, _s: TBool) -> tresult {
        kResultOk
    }
    unsafe fn setActive(&self, _state: TBool) -> tresult {
        kResultOk
    }
    unsafe fn setState(&self, state: *mut IBStream) -> tresult {
        let Some(s) = (unsafe { ComRef::from_raw(state) }) else { return kInvalidArgument };
        for played in &self.played {
            let mut bytes = [0u8; 8];
            let mut n = 0;
            if unsafe { s.read(bytes.as_mut_ptr().cast(), 8, &mut n) } != kResultOk || n != 8 {
                return kResultFalse;
            }
            played.store(f64::from_le_bytes(bytes).to_bits(), Ordering::Relaxed);
        }
        kResultOk
    }
    unsafe fn getState(&self, _state: *mut IBStream) -> tresult {
        kNotImplemented
    }
}

impl IAudioProcessorTrait for Cc {
    unsafe fn setBusArrangements(&self, _i: *mut SpeakerArrangement, n_in: i32, outputs: *mut SpeakerArrangement, n_out: i32) -> tresult {
        if n_in == 1 && n_out == 1 && unsafe { *outputs } == SpeakerArr::kStereo { kResultTrue } else { kResultFalse }
    }
    unsafe fn getBusArrangement(&self, _dir: BusDirection, index: i32, arr: *mut SpeakerArrangement) -> tresult {
        if index != 0 {
            return kInvalidArgument;
        }
        unsafe { *arr = SpeakerArr::kStereo };
        kResultOk
    }
    unsafe fn canProcessSampleSize(&self, size: i32) -> tresult {
        if size == SymbolicSampleSizes_::kSample32 as i32 { kResultOk } else { kNotImplemented }
    }
    unsafe fn getLatencySamples(&self) -> u32 {
        0
    }
    unsafe fn setupProcessing(&self, _setup: *mut ProcessSetup) -> tresult {
        kResultOk
    }
    unsafe fn setProcessing(&self, _state: TBool) -> tresult {
        kResultOk
    }
    unsafe fn process(&self, data: *mut ProcessData) -> tresult {
        let d = unsafe { &*data };
        if let Some(changes) = unsafe { ComRef::from_raw(d.inputParameterChanges) } {
            for i in 0..unsafe { changes.getParameterCount() } {
                let Some(q) = (unsafe { ComRef::from_raw(changes.getParameterData(i)) }) else { continue };
                let (mut at, mut v) = (0i32, 0f64);
                let n = unsafe { q.getPointCount() };
                if let Some(k) = Cc::index(unsafe { q.getParameterId() })
                    && n > 0
                    && unsafe { q.getPoint(n - 1, &mut at, &mut v) } == kResultOk
                {
                    self.played[k].store(v.to_bits(), Ordering::Relaxed);
                }
            }
        }
        if d.numOutputs == 1 {
            let outs = unsafe { channels(&*d.outputs, d.numSamples.max(0) as usize) };
            for (ch, played) in outs.into_iter().zip(&self.played) {
                ch.fill(f64::from_bits(played.load(Ordering::Relaxed)) as f32);
            }
        }
        kResultOk
    }
    unsafe fn getTailSamples(&self) -> u32 {
        0
    }
}

impl IEditControllerTrait for Cc {
    unsafe fn setComponentState(&self, state: *mut IBStream) -> tresult {
        let Some(s) = (unsafe { ComRef::from_raw(state) }) else { return kInvalidArgument };
        for shown in &self.shown {
            let mut bytes = [0u8; 8];
            let mut n = 0;
            if unsafe { s.read(bytes.as_mut_ptr().cast(), 8, &mut n) } == kResultOk && n == 8 {
                shown.store(f64::from_le_bytes(bytes).to_bits(), Ordering::Relaxed);
            }
        }
        kResultOk
    }
    unsafe fn setState(&self, _state: *mut IBStream) -> tresult {
        kResultOk
    }
    unsafe fn getState(&self, _state: *mut IBStream) -> tresult {
        kResultOk
    }
    unsafe fn getParameterCount(&self) -> i32 {
        CC_PARAMS.len() as i32 + 1
    }
    unsafe fn getParameterInfo(&self, index: i32, info: *mut ParameterInfo) -> tresult {
        const PROGRAM_FLAGS: i32 = ParameterInfo_::ParameterFlags_::kIsProgramChange | ParameterInfo_::ParameterFlags_::kIsHidden;
        let (id, title, flags, steps) = match CC_PARAMS.get(index as usize) {
            Some(&(id, title, flags, ..)) => (id, title, flags, 0),
            None if index as usize == CC_PARAMS.len() => (CC_PROGRAM, "Program", PROGRAM_FLAGS, 7),
            None => return kInvalidArgument,
        };
        let i = unsafe { &mut *info };
        i.id = id;
        copy_c16(title, &mut i.title);
        copy_c16(title, &mut i.shortTitle);
        copy_c16("", &mut i.units);
        i.stepCount = steps;
        i.defaultNormalizedValue = 0.0;
        i.unitId = 0;
        i.flags = flags;
        kResultOk
    }
    unsafe fn getParamStringByValue(&self, _id: u32, _n: f64, _s: *mut String128) -> tresult {
        kNotImplemented
    }
    unsafe fn getParamValueByString(&self, _id: u32, _s: *mut TChar, _v: *mut f64) -> tresult {
        kNotImplemented
    }
    unsafe fn normalizedParamToPlain(&self, _id: u32, n: f64) -> f64 {
        n
    }
    unsafe fn plainParamToNormalized(&self, _id: u32, v: f64) -> f64 {
        v
    }
    unsafe fn getParamNormalized(&self, id: u32) -> f64 {
        Cc::index(id).map_or(0.0, |k| f64::from_bits(self.shown[k].load(Ordering::Relaxed)))
    }
    unsafe fn setParamNormalized(&self, id: u32, v: f64) -> tresult {
        if let Some(k) = Cc::index(id) {
            self.shown[k].store(v.to_bits(), Ordering::Relaxed);
        }
        kResultOk
    }
    unsafe fn setComponentHandler(&self, handler: *mut IComponentHandler) -> tresult {
        if let Some(h) = unsafe { ComRef::from_raw(handler) } {
            assert_eq!(unsafe { h.performEdit(1, 0.75) }, kResultOk);
        }
        kResultOk
    }
    unsafe fn createView(&self, _name: FIDString) -> *mut IPlugView {
        std::ptr::null_mut()
    }
}

// ---- wide layouts --------------------------------------------------------------------------

struct Wide {
    buses: i32,
    channels: i32,
    /// The `processMode` of the last `setupProcessing`.
    mode: AtomicI32,
    _live: Live,
}

impl Class for Wide {
    type Interfaces = (IComponent, IAudioProcessor);
}

impl IPluginBaseTrait for Wide {
    unsafe fn initialize(&self, _context: *mut FUnknown) -> tresult {
        kResultOk
    }
    unsafe fn terminate(&self) -> tresult {
        kResultOk
    }
}

impl IComponentTrait for Wide {
    unsafe fn getControllerClassId(&self, _class_id: *mut TUID) -> tresult {
        kNotImplemented
    }
    unsafe fn setIoMode(&self, _mode: IoMode) -> tresult {
        kResultOk
    }
    unsafe fn getBusCount(&self, media: MediaType, _dir: BusDirection) -> i32 {
        if media == MediaTypes_::kAudio as MediaType { self.buses } else { 0 }
    }
    unsafe fn getBusInfo(&self, media: MediaType, dir: BusDirection, index: i32, bus: *mut BusInfo) -> tresult {
        if media != MediaTypes_::kAudio as MediaType || !(0..self.buses).contains(&index) {
            return kInvalidArgument;
        }
        audio_bus(bus, dir, "Wide");
        unsafe { (*bus).channelCount = self.channels };
        kResultOk
    }
    unsafe fn getRoutingInfo(&self, _i: *mut RoutingInfo, _o: *mut RoutingInfo) -> tresult {
        kNotImplemented
    }
    unsafe fn activateBus(&self, _m: MediaType, _d: BusDirection, _i: i32, _s: TBool) -> tresult {
        kResultOk
    }
    unsafe fn setActive(&self, _state: TBool) -> tresult {
        kResultOk
    }
    unsafe fn setState(&self, _state: *mut IBStream) -> tresult {
        kResultOk
    }
    unsafe fn getState(&self, _state: *mut IBStream) -> tresult {
        kResultOk
    }
}

impl IAudioProcessorTrait for Wide {
    unsafe fn setBusArrangements(&self, _i: *mut SpeakerArrangement, _n_in: i32, _o: *mut SpeakerArrangement, _n_out: i32) -> tresult {
        kResultFalse
    }
    unsafe fn getBusArrangement(&self, _dir: BusDirection, _index: i32, _arr: *mut SpeakerArrangement) -> tresult {
        kNotImplemented
    }
    unsafe fn canProcessSampleSize(&self, size: i32) -> tresult {
        if size == SymbolicSampleSizes_::kSample32 as i32 { kResultOk } else { kNotImplemented }
    }
    unsafe fn getLatencySamples(&self) -> u32 {
        3
    }
    unsafe fn setupProcessing(&self, setup: *mut ProcessSetup) -> tresult {
        self.mode.store(unsafe { &*setup }.processMode, Ordering::Relaxed);
        kResultOk
    }
    unsafe fn setProcessing(&self, _state: TBool) -> tresult {
        kResultOk
    }
    unsafe fn process(&self, data: *mut ProcessData) -> tresult {
        let d = unsafe { &*data };
        let fits =
            |bufs: *mut AudioBusBuffers, n: i32| n == self.buses && (0..n as usize).all(|i| unsafe { &*bufs.add(i) }.numChannels == self.channels);
        let ok = fits(d.inputs, d.numInputs) && fits(d.outputs, d.numOutputs) && d.processMode == self.mode.load(Ordering::Relaxed);
        let fit = if d.processMode == ProcessModes_::kOffline as i32 { 2.0 } else { 1.0 };
        if d.numOutputs > 0 {
            for ch in unsafe { channels(&*d.outputs, d.numSamples.max(0) as usize) } {
                ch.fill(if ok { fit } else { -1.0 });
            }
        }
        kResultOk
    }
    unsafe fn getTailSamples(&self) -> u32 {
        0
    }
}

// ---- echo ----------------------------------------------------------------------------------

struct Echo {
    /// The last input sample of each channel (f32 bits), played at the start of the next block.
    held: [AtomicU32; 2],
    /// "Fixture Mono In" instead: its output arrangement (its input is always mono).
    mono_in: Option<AtomicU64>,
    /// "Fixture Any Layout" instead.
    any_layout: bool,
    _live: Live,
}

impl Class for Echo {
    type Interfaces = (IComponent, IAudioProcessor);
}

impl IPluginBaseTrait for Echo {
    unsafe fn initialize(&self, _context: *mut FUnknown) -> tresult {
        kResultOk
    }
    unsafe fn terminate(&self) -> tresult {
        kResultOk
    }
}

impl IComponentTrait for Echo {
    unsafe fn getControllerClassId(&self, _class_id: *mut TUID) -> tresult {
        kNotImplemented
    }
    unsafe fn setIoMode(&self, _mode: IoMode) -> tresult {
        kResultOk
    }
    unsafe fn getBusCount(&self, media: MediaType, _dir: BusDirection) -> i32 {
        if media == MediaTypes_::kAudio as MediaType { 1 } else { 0 }
    }
    unsafe fn getBusInfo(&self, media: MediaType, dir: BusDirection, index: i32, bus: *mut BusInfo) -> tresult {
        if media != MediaTypes_::kAudio as MediaType || index != 0 {
            return kInvalidArgument;
        }
        audio_bus(bus, dir, "Main");
        kResultOk
    }
    unsafe fn getRoutingInfo(&self, _i: *mut RoutingInfo, _o: *mut RoutingInfo) -> tresult {
        kNotImplemented
    }
    unsafe fn activateBus(&self, _m: MediaType, _d: BusDirection, _i: i32, _s: TBool) -> tresult {
        kResultOk
    }
    unsafe fn setActive(&self, _state: TBool) -> tresult {
        kResultOk
    }
    unsafe fn setState(&self, _state: *mut IBStream) -> tresult {
        kResultOk
    }
    unsafe fn getState(&self, _state: *mut IBStream) -> tresult {
        kResultOk
    }
}

impl IAudioProcessorTrait for Echo {
    unsafe fn setBusArrangements(&self, inputs: *mut SpeakerArrangement, n_in: i32, outputs: *mut SpeakerArrangement, n_out: i32) -> tresult {
        if n_in != 1 || n_out != 1 {
            return kResultFalse;
        }
        // SAFETY: the host passes arrays of `n_in` input and `n_out` output arrangements, valid
        // for this call; both counts are 1 here, so the first entry of each exists.
        let (i, o) = unsafe { (*inputs, *outputs) };
        if self.any_layout {
            return kResultTrue;
        }
        if let Some(out) = &self.mono_in {
            if i != SpeakerArr::kMono || o != SpeakerArr::kStereo {
                return kResultFalse;
            }
            out.store(o, Ordering::Relaxed);
            return kResultTrue;
        }
        if i == o && (i == SpeakerArr::kStereo || i == SpeakerArr::kMono) { kResultTrue } else { kResultFalse }
    }
    unsafe fn getBusArrangement(&self, dir: BusDirection, _index: i32, arr: *mut SpeakerArrangement) -> tresult {
        let Some(out) = &self.mono_in else { return kNotImplemented };
        let input = dir == BusDirections_::kInput as BusDirection;
        // SAFETY: the host passes a pointer to one writable arrangement.
        unsafe { *arr = if input { SpeakerArr::kMono } else { out.load(Ordering::Relaxed) } };
        kResultOk
    }
    unsafe fn canProcessSampleSize(&self, size: i32) -> tresult {
        if size == SymbolicSampleSizes_::kSample32 as i32 { kResultOk } else { kNotImplemented }
    }
    unsafe fn getLatencySamples(&self) -> u32 {
        0
    }
    unsafe fn setupProcessing(&self, _setup: *mut ProcessSetup) -> tresult {
        kResultOk
    }
    unsafe fn setProcessing(&self, state: TBool) -> tresult {
        if state == 0 {
            self.held.iter().for_each(|h| h.store(0, Ordering::Relaxed));
        }
        kResultOk
    }
    unsafe fn process(&self, data: *mut ProcessData) -> tresult {
        // SAFETY: the host passes a valid `ProcessData` that outlives this call.
        let d = unsafe { &*data };
        if d.numInputs != 1 || d.numOutputs != 1 {
            return kResultOk;
        }
        let frames = d.numSamples.max(0) as usize;
        // SAFETY: with one input and one output bus, `inputs` and `outputs` each point at one
        // `AudioBusBuffers` whose channel tables hold `numChannels` buffers of at least
        // `numSamples` floats, valid for this call; the host keeps inputs and outputs apart.
        let (ins, outs) = unsafe { (channels(&*d.inputs, frames), channels(&*d.outputs, frames)) };
        if self.mono_in.is_some() {
            for (o, gain) in outs.into_iter().zip([1.0, 0.5]) {
                o.iter_mut().zip(ins[0].iter()).for_each(|(y, x)| *y = x * gain);
            }
            return kResultOk;
        }
        for ((i, o), held) in ins.iter().zip(outs).zip(&self.held) {
            let mut last = f32::from_bits(held.load(Ordering::Relaxed));
            for (x, y) in i.iter().zip(o.iter_mut()) {
                let now = *x;
                *y = last;
                last = now;
            }
            held.store(last.to_bits(), Ordering::Relaxed);
        }
        kResultOk
    }
    unsafe fn getTailSamples(&self) -> u32 {
        1
    }
}

// ---- factory -------------------------------------------------------------------------------

struct Factory {
    _live: Live,
}

impl Class for Factory {
    type Interfaces = (IPluginFactory2,);
}

const CLASSES: [(TUID, &str, &str, &str); 16] = [
    (GAIN_CID, "Audio Module Class", "Fixture Gain", "Fx"),
    (GAIN_CTRL_CID, "Component Controller Class", "Fixture Gain", ""),
    (SYNTH_CID, "Audio Module Class", "Fixture Synth", "Instrument|Synth"),
    (WIDE16_CID, "Audio Module Class", "Fixture Wide 16x64", "Fx"),
    (WIDE32_CID, "Audio Module Class", "Fixture Wide 32 buses", "Fx"),
    (WIDE65B_CID, "Audio Module Class", "Fixture Wide 65 buses", "Fx"),
    (WIDE65_CID, "Audio Module Class", "Fixture Wide 65 channels", "Fx"),
    (ECHO_CID, "Audio Module Class", "Fixture Echo", "Fx"),
    (MONO_IN_CID, "Audio Module Class", "Fixture Mono In", "Fx"),
    (ANY_LAYOUT_CID, "Audio Module Class", "Fixture Any Layout", "Fx"),
    (CC_SYNTH_CID, "Audio Module Class", "Fixture CC Synth", "Instrument|Synth"),
    (SYNTH_CH1_CID, "Audio Module Class", "Fixture Synth Channel 1", "Instrument|Synth"),
    (CC_CID, "Audio Module Class", "Fixture CC", "Fx"),
    (KIT_SYNTH_CID, "Audio Module Class", "Fixture Kit Synth", "Instrument|Synth"),
    (LATE_SYNTH_CID, "Audio Module Class", "Fixture Late Synth", "Instrument|Synth"),
    (SHY_SYNTH_CID, "Audio Module Class", "Fixture Shy Synth", "Instrument|Synth"),
];

impl IPluginFactoryTrait for Factory {
    unsafe fn getFactoryInfo(&self, info: *mut PFactoryInfo) -> tresult {
        let i = unsafe { &mut *info };
        copy_c8("SoundCraft tests", &mut i.vendor);
        copy_c8("https://example.invalid", &mut i.url);
        copy_c8("tests@example.invalid", &mut i.email);
        i.flags = PFactoryInfo_::FactoryFlags_::kUnicode as i32;
        kResultOk
    }
    unsafe fn countClasses(&self) -> i32 {
        CLASSES.len() as i32
    }
    unsafe fn getClassInfo(&self, index: i32, info: *mut PClassInfo) -> tresult {
        let Some(&(cid, cat, name, _)) = CLASSES.get(index as usize) else { return kInvalidArgument };
        let i = unsafe { &mut *info };
        i.cid = cid;
        i.cardinality = PClassInfo_::ClassCardinality_::kManyInstances as i32;
        copy_c8(cat, &mut i.category);
        copy_c8(name, &mut i.name);
        kResultOk
    }
    unsafe fn createInstance(&self, cid: FIDString, iid: FIDString, obj: *mut *mut c_void) -> tresult {
        set_up_late_state();
        let cid = unsafe { *(cid as *const TUID) };
        if cid != GAIN_CTRL_CID {
            note_made(cid == SYNTH_CID);
        }
        let unknown = if cid == GAIN_CID && ONE_COPY.load(Ordering::SeqCst) && GAINS.load(Ordering::SeqCst) > 0 {
            None
        } else if cid == GAIN_CID {
            ComWrapper::new(GainProcessor {
                gain: AtomicU64::new(0.25f64.to_bits()),
                mode: AtomicU64::new(0f64.to_bits()),
                arrangement: AtomicU64::new(SpeakerArr::kStereo),
                conn: Mutex::new(None),
                host_message: Mutex::new(None),
                message_block: AtomicU32::new(0),
                _one: Live::new(&GAINS),
                prev_sample: AtomicU32::new(0.0f32.to_bits()),
                _live: Live::new(&OBJECTS),
            })
            .to_com_ptr::<FUnknown>()
        } else if cid == GAIN_CTRL_CID {
            ComWrapper::new(GainController {
                gain: AtomicU64::new(0.5f64.to_bits()),
                freq: AtomicU64::new(0.5f64.to_bits()),
                shape: AtomicU64::new(0.0f64.to_bits()),
                thread: AtomicUsize::new(0),
                hello: Mutex::new(None),
                introduced: AtomicBool::new(false),
                conn_report: AtomicU64::new(f64::NAN.to_bits()),
                handler: Mutex::new(None),
                conn_check: Mutex::new(ConnCheck::default()),
                channel: Mutex::new(String::new()),
                _live: Live::new(&OBJECTS),
            })
            .to_com_ptr::<FUnknown>()
        } else if cid == SYNTH_CID || cid == SYNTH_CH1_CID || [KIT_SYNTH_CID, LATE_SYNTH_CID, SHY_SYNTH_CID].contains(&cid) {
            let kit = match cid {
                KIT_SYNTH_CID => Some(messages::Kit::load()),
                LATE_SYNTH_CID => Some(messages::Kit::on_the_queue(false)),
                SHY_SYNTH_CID => Some(messages::Kit::on_the_queue(true)),
                _ => None,
            };
            ComWrapper::new(Synth {
                level: AtomicU32::new(0),
                context_output: AtomicBool::new(false),
                programs: AtomicI32::new(7),
                mapping: AtomicU8::new(0),
                active_note: AtomicU32::new(u32::MAX),
                first_channel_only: cid == SYNTH_CH1_CID,
                thread: AtomicUsize::new(0),
                kit,
                _live: Live::new(&OBJECTS),
            })
            .to_com_ptr::<FUnknown>()
        } else if cid == ECHO_CID || cid == MONO_IN_CID || cid == ANY_LAYOUT_CID {
            let mono_in = (cid == MONO_IN_CID).then(|| AtomicU64::new(SpeakerArr::kMono));
            ComWrapper::new(Echo {
                held: [AtomicU32::new(0), AtomicU32::new(0)],
                mono_in,
                any_layout: cid == ANY_LAYOUT_CID,
                _live: Live::new(&OBJECTS),
            })
            .to_com_ptr::<FUnknown>()
        } else if cid == CC_SYNTH_CID {
            ComWrapper::new(CcSynth {
                controllers: std::sync::Mutex::new([[0.0; CC_PER_CHANNEL as usize]; 16]),
                reported: std::sync::Mutex::new(0.0),
                _live: Live::new(&OBJECTS),
            })
            .to_com_ptr::<FUnknown>()
        } else if cid == CC_CID {
            let played = [AtomicU64::new(1f64.to_bits()), AtomicU64::new(1f64.to_bits())];
            let shown = [AtomicU64::new(0), AtomicU64::new(0)];
            ComWrapper::new(Cc { played, shown, _live: Live::new(&OBJECTS) }).to_com_ptr::<FUnknown>()
        } else if let Some((buses, channels)) = [(WIDE16_CID, (16, 64)), (WIDE32_CID, (32, 2)), (WIDE65B_CID, (65, 2)), (WIDE65_CID, (1, 65))]
            .into_iter()
            .find_map(|(c, layout)| (c == cid).then_some(layout))
        {
            ComWrapper::new(Wide { buses, channels, mode: AtomicI32::new(-1), _live: Live::new(&OBJECTS) }).to_com_ptr::<FUnknown>()
        } else {
            None
        };
        match unknown {
            Some(u) => {
                let p = u.as_ptr();
                unsafe { ((*(*p).vtbl).queryInterface)(p, iid as *const TUID, obj) }
            }
            None => kInvalidArgument,
        }
    }
}

impl IPluginFactory2Trait for Factory {
    unsafe fn getClassInfo2(&self, index: i32, info: *mut PClassInfo2) -> tresult {
        let Some(&(cid, cat, name, subs)) = CLASSES.get(index as usize) else { return kInvalidArgument };
        let i = unsafe { &mut *info };
        i.cid = cid;
        i.cardinality = PClassInfo_::ClassCardinality_::kManyInstances as i32;
        copy_c8(cat, &mut i.category);
        copy_c8(name, &mut i.name);
        i.classFlags = 0;
        copy_c8(subs, &mut i.subCategories);
        copy_c8("", &mut i.vendor);
        copy_c8("1.2.3", &mut i.version);
        copy_c8("VST 3.8.0", &mut i.sdkVersion);
        kResultOk
    }
}

// ---- module lifecycle ----------------------------------------------------------------------
//
// The contract real plugins rely on: the host runs the module exit once the factory and every
// plugin object are released, on the thread that ran the module entry, and before the process
// tears down the module's statics. Breaking it ends the process with status 3, much as real
// plugins crash (HALion Sonic segfaults in its static destructors when the module exit never ran,
// and in its module exit when that runs from an exit handler after it was used; Massive X in its
// module exit when that runs on another thread than the entry).

/// Module entries minus module exits (they nest, as in the VST3 SDK).
static ENTERED: AtomicI64 = AtomicI64::new(0);
/// The OS thread that ran the outermost module entry.
static ENTRY_THREAD: AtomicUsize = AtomicUsize::new(0);
/// Factories handed out and not yet released.
static FACTORIES: AtomicI64 = AtomicI64::new(0);
/// Plugin objects alive: components, controllers, views.
static OBJECTS: AtomicI64 = AtomicI64::new(0);
/// Gain components alive.
static GAINS: AtomicI64 = AtomicI64::new(0);
/// The factory refuses a second gain component while there is one.
static ONE_COPY: AtomicBool = AtomicBool::new(false);
static TEARDOWN_REGISTERED: AtomicBool = AtomicBool::new(false);
/// With `VST3_FIXTURE_LATE_STATE` set, the first plugin made sets up state that the process exit
/// tears down, like a static a real plugin initialises lazily; the module exit needs it.
static LATE_STATE_REGISTERED: AtomicBool = AtomicBool::new(false);
static LATE_STATE_GONE: AtomicBool = AtomicBool::new(false);

unsafe extern "C" {
    fn atexit(f: extern "C" fn()) -> c_int;
    fn _exit(status: c_int) -> !;
}

/// Counts itself in one of the counters above for as long as it exists.
struct Live(&'static AtomicI64);

impl Live {
    fn new(counter: &'static AtomicI64) -> Live {
        counter.fetch_add(1, Ordering::SeqCst);
        Live(counter)
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Ends the process at once with status 3 (no crash report: one test expects this).
fn violation(what: &str) -> ! {
    eprintln!("vst3-fixture: host contract violation: {what}");
    unsafe { _exit(3) }
}

/// Stands in for a plugin that crashes: the process is gone, and nothing of the host runs after it.
fn crash_if_asked(at: &str) {
    if std::env::var("VST3_FIXTURE_CRASH_IN").is_ok_and(|v| v == at) {
        unsafe { _exit(9) }
    }
}

/// The OS id of the calling thread (`std::thread::current` is gone in exit handlers).
fn os_thread() -> usize {
    #[cfg(unix)]
    {
        unsafe extern "C" {
            fn pthread_self() -> usize;
        }
        unsafe { pthread_self() }
    }
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetCurrentThreadId() -> u32;
        }
        unsafe { GetCurrentThreadId() as usize }
    }
}

fn module_entry() -> bool {
    if ENTERED.fetch_add(1, Ordering::SeqCst) == 0 {
        ENTRY_THREAD.store(os_thread(), Ordering::SeqCst);
    }
    if !TEARDOWN_REGISTERED.swap(true, Ordering::SeqCst) {
        unsafe { atexit(static_teardown) };
    }
    true
}

/// For the tests of plugins tried in a helper process: a process that makes a plugin adds its process id to the
/// file `PLUGIN_FIXTURE_LOG` names, and the synth crashes the process making it while `PLUGIN_FIXTURE_CRASH` is set.
/// While `PLUGIN_FIXTURE_GATE` names a file that isn't there, making a plugin waits for it (a helper is ended after a while).
/// While `PLUGIN_FIXTURE_HANG` names a file, making a plugin takes a minute, and the file grows as long as the process lives.
fn note_made(synth: bool) {
    if let Some(path) = std::env::var_os("PLUGIN_FIXTURE_LOG") {
        let mut log = std::fs::OpenOptions::new().create(true).append(true).open(path).expect("fixture log");
        writeln!(log, "{}", std::process::id()).expect("fixture log");
    }
    if let Some(path) = std::env::var_os("PLUGIN_FIXTURE_GATE") {
        while !std::path::Path::new(&path).exists() {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
    if let Some(path) = std::env::var_os("PLUGIN_FIXTURE_HANG") {
        let mut beat = std::fs::OpenOptions::new().create(true).append(true).open(path).expect("fixture beat");
        for _ in 0..1200 {
            beat.write_all(b".").expect("fixture beat");
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
    if synth && std::env::var_os("PLUGIN_FIXTURE_CRASH").is_some() {
        std::process::abort();
    }
}

/// Called whenever the factory makes a plugin object.
fn set_up_late_state() {
    if std::env::var_os("VST3_FIXTURE_LATE_STATE").is_some() && !LATE_STATE_REGISTERED.swap(true, Ordering::SeqCst) {
        unsafe { atexit(late_state_teardown) };
    }
}

extern "C" fn late_state_teardown() {
    LATE_STATE_GONE.store(true, Ordering::SeqCst);
}

fn module_exit() -> bool {
    let left = ENTERED.fetch_sub(1, Ordering::SeqCst) - 1;
    if left < 0 {
        violation("module exit without a module entry");
    }
    let (factories, objects) = (FACTORIES.load(Ordering::SeqCst), OBJECTS.load(Ordering::SeqCst));
    if left == 0 && (factories != 0 || objects != 0) {
        violation(&format!("module exit with {factories} factories and {objects} plugin objects alive"));
    }
    if left == 0 && os_thread() != ENTRY_THREAD.load(Ordering::SeqCst) {
        violation("module exit on another thread than the module entry");
    }
    if LATE_STATE_GONE.load(Ordering::SeqCst) {
        violation("module exit after the process exit tore down state the module set up while in use");
    }
    true
}

/// Stands in for the C++ static destructors a real module registers while it loads.
extern "C" fn static_teardown() {
    if ENTERED.load(Ordering::SeqCst) > 0 && OBJECTS.load(Ordering::SeqCst) == 0 {
        violation("static teardown of a module that is not in use but was never exited");
    }
}

#[cfg(target_os = "windows")]
#[unsafe(no_mangle)]
extern "system" fn InitDll() -> bool {
    module_entry()
}

#[cfg(target_os = "windows")]
#[unsafe(no_mangle)]
extern "system" fn ExitDll() -> bool {
    module_exit()
}

#[cfg(target_os = "macos")]
#[unsafe(no_mangle)]
extern "C" fn bundleEntry(bundle: *mut c_void) -> bool {
    !bundle.is_null() && module_entry()
}

#[cfg(target_os = "macos")]
#[unsafe(no_mangle)]
extern "C" fn bundleExit() -> bool {
    module_exit()
}

#[cfg(all(unix, not(target_os = "macos")))]
#[unsafe(no_mangle)]
extern "C" fn ModuleEntry(handle: *mut c_void) -> bool {
    !handle.is_null() && module_entry()
}

#[cfg(all(unix, not(target_os = "macos")))]
#[unsafe(no_mangle)]
extern "C" fn ModuleExit() -> bool {
    module_exit()
}

#[unsafe(no_mangle)]
extern "system" fn GetPluginFactory() -> *mut IPluginFactory {
    match ComWrapper::new(Factory { _live: Live::new(&FACTORIES) }).to_com_ptr::<IPluginFactory>() {
        Some(p) => p.into_raw(),
        None => std::ptr::null_mut(),
    }
}

// ---- messages to itself --------------------------------------------------------------------

/// One hidden window for all Fixture Gain objects, to which each posts work to finish on the main
/// thread, as many plugins do on Windows. Off until a test turns it on for its thread.
mod messages {
    use std::cell::Cell;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, Ordering};

    thread_local! {
        /// 0: off, 1: post when starting and stopping, 2 and 3: also fail to start after posting
        /// (2 the component, 3 the controller).
        static MODE: Cell<u32> = const { Cell::new(0) };
    }
    static HANDLED: AtomicU32 = AtomicU32::new(0);
    static LATE: AtomicU32 = AtomicU32::new(0);

    pub fn fails(mode: u32) -> bool {
        MODE.with(|m| m.get()) == mode
    }

    /// Test hook: see `MODE`.
    #[unsafe(no_mangle)]
    extern "C" fn fixture_set_messages(mode: u32) {
        MODE.with(|m| m.set(mode));
    }

    /// Test hook: how many messages arrived since the last call, and how many of them for an object
    /// that was gone (in the upper half).
    #[unsafe(no_mangle)]
    extern "C" fn fixture_take_messages() -> u64 {
        u64::from(HANDLED.swap(0, Ordering::Relaxed)) | (u64::from(LATE.swap(0, Ordering::Relaxed)) << 32)
    }

    pub fn post(_object: usize) {
        #[cfg(windows)]
        if !fails(0) {
            window::post(_object);
        }
    }

    pub fn gone(_object: usize) {
        #[cfg(windows)]
        window::gone(_object);
    }

    /// Sounds that load in pieces, each finished by a message. Elsewhere than on Windows they are there at once.
    pub struct Kit {
        arrived: Arc<AtomicU32>,
        /// Plays until they have arrived instead.
        shy: bool,
    }

    /// How many pieces there are, and how long a thread is busy with each: more in all than a host that
    /// doesn't see it reading waits for (250 ms).
    const PIECES: u32 = 6;
    #[cfg(windows)]
    const PIECE: std::time::Duration = std::time::Duration::from_millis(100);

    impl Kit {
        pub fn load() -> Kit {
            let arrived = Arc::new(AtomicU32::new(if cfg!(windows) { 0 } else { PIECES }));
            #[cfg(windows)]
            window::load(&arrived);
            Kit { arrived, shy: false }
        }

        /// Its pieces come through the main thread's queue on macOS. Elsewhere it plays at once.
        pub fn on_the_queue(shy: bool) -> Kit {
            let arrived = Arc::new(AtomicU32::new(if cfg!(target_os = "macos") || shy { 0 } else { PIECES }));
            #[cfg(target_os = "macos")]
            queue::load(&arrived);
            Kit { arrived, shy }
        }

        pub fn loaded(&self) -> bool {
            (self.arrived.load(Ordering::SeqCst) >= PIECES) != self.shy
        }
    }

    #[cfg(target_os = "macos")]
    mod queue {
        use super::PIECES;
        use std::ffi::c_void;
        use std::sync::atomic::{AtomicU32, Ordering};
        use std::sync::{Arc, Weak};

        unsafe extern "C" {
            static _dispatch_main_q: c_void;
            fn dispatch_async_f(queue: *const c_void, context: *mut c_void, work: unsafe extern "C" fn(*mut c_void));
        }

        /// One piece is there; asks for the next one.
        unsafe extern "C" fn arrive(count: *mut c_void) {
            // SAFETY: from `Weak::into_raw` in `load`, and each piece of work runs once.
            if let Some(count) = unsafe { Weak::from_raw(count as *const AtomicU32) }.upgrade()
                && count.fetch_add(1, Ordering::SeqCst) + 1 < PIECES
            {
                load(&count);
            }
        }

        pub fn load(arrived: &Arc<AtomicU32>) {
            // SAFETY: the system's main queue; the work owns this `Weak`, and `arrive` takes it back.
            unsafe { dispatch_async_f(&raw const _dispatch_main_q, Weak::into_raw(Arc::downgrade(arrived)) as *mut c_void, arrive) };
        }
    }

    #[cfg(windows)]
    mod window {
        use super::{HANDLED, LATE, PIECE, PIECES};
        use std::collections::HashSet;
        use std::ffi::c_void;
        use std::io::Read as _;
        use std::sync::atomic::{AtomicU32, Ordering};
        use std::sync::{Arc, LazyLock, Mutex, Weak};

        type Handle = *mut c_void;
        type Procedure = unsafe extern "system" fn(Handle, u32, usize, isize) -> isize;

        #[link(name = "user32")]
        unsafe extern "system" {
            #[rustfmt::skip]
            fn CreateWindowExW(
                ex: u32,
                class: *const u16,
                title: *const u16,
                style: u32,
                x: i32,
                y: i32,
                w: i32,
                h: i32,
                parent: Handle,
                menu: Handle,
                instance: Handle,
                param: Handle,
            ) -> Handle;
            fn CallWindowProcW(old: isize, window: Handle, message: u32, w: usize, l: isize) -> isize;
            fn SetWindowLongPtrW(window: Handle, index: i32, value: isize) -> isize;
            fn PostMessageW(window: Handle, message: u32, w: usize, l: isize) -> i32;
        }
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetModuleHandleExW(flags: u32, address: *const c_void, module: *mut Handle) -> i32;
        }

        const WM_APP: u32 = 0x8000;
        /// A piece of a kit has been read: `l` is a `Weak` of the count, which the message owns. It doesn't
        /// keep the kit, so one that is never handed out doesn't keep the thread that reads it either.
        const PIECE_READ: u32 = WM_APP + 1;
        const GWLP_WNDPROC: i32 = -4;

        static ALIVE: LazyLock<Mutex<HashSet<usize>>> = LazyLock::new(Mutex::default);
        /// The window, and the procedure of the system class it is made from.
        static WINDOW: LazyLock<(usize, isize)> = LazyLock::new(|| unsafe {
            let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
            let null = std::ptr::null_mut();
            let mut this = null;
            // The module this code is in, found by an address, without counting a reference.
            GetModuleHandleExW(4 | 2, procedure as Procedure as *const c_void, &mut this);
            let h = CreateWindowExW(0, class.as_ptr(), std::ptr::null(), 0, 0, 0, 0, 0, null, null, this, null);
            (h as usize, SetWindowLongPtrW(h, GWLP_WNDPROC, procedure as Procedure as isize))
        });

        unsafe extern "system" fn procedure(window: Handle, message: u32, w: usize, l: isize) -> isize {
            if message == WM_APP {
                HANDLED.fetch_add(1, Ordering::Relaxed);
                if !ALIVE.lock().unwrap().contains(&w) {
                    LATE.fetch_add(1, Ordering::Relaxed);
                }
                return 0;
            }
            if message == PIECE_READ {
                // SAFETY: `l` is from `Weak::into_raw` in `load`, and each message is handled once.
                if let Some(count) = unsafe { Weak::from_raw(l as *const AtomicU32) }.upgrade() {
                    count.fetch_add(1, Ordering::SeqCst);
                }
                return 0;
            }
            unsafe { CallWindowProcW(WINDOW.1, window, message, w, l) }
        }

        /// Reads some file (the program's own) over and over, on a thread that ends early once the kit is gone.
        pub fn load(arrived: &Arc<AtomicU32>) {
            // The window belongs to the thread that makes it.
            let window = WINDOW.0;
            let arrived = Arc::downgrade(arrived);
            std::thread::spawn(move || {
                for piece in 0..PIECES {
                    let started = std::time::Instant::now();
                    while started.elapsed() < PIECE {
                        let mut some = [0u8; 4096];
                        let exe = std::env::current_exe().and_then(std::fs::File::open);
                        exe.and_then(|mut f| f.read(&mut some)).expect("a file to read");
                        std::thread::sleep(PIECE / 20);
                    }
                    if arrived.strong_count() == 0 {
                        return;
                    }
                    // SAFETY: accepts any handle. The message owns this `Weak`, and `procedure` takes it back.
                    unsafe { PostMessageW(window as Handle, PIECE_READ, 0, Weak::into_raw(arrived.clone()) as isize) };
                    // The next piece waits for this one, without holding on to the kit.
                    while arrived.upgrade().is_some_and(|count| count.load(Ordering::SeqCst) <= piece) {
                        std::thread::sleep(PIECE / 20);
                    }
                }
            });
        }

        pub fn post(object: usize) {
            ALIVE.lock().unwrap().insert(object);
            unsafe { PostMessageW(WINDOW.0 as Handle, WM_APP, object, 0) };
        }

        pub fn gone(object: usize) {
            ALIVE.lock().unwrap().remove(&object);
        }
    }
}
