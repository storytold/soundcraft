//! Test-only CLAP plugins for soundcraft-clap-host: a gain effect and a "DC synth".
//!
//! - `org.soundcraft.test.gain`: stereo in/out, param 7 "Gain" (0..2, default 1), param 3 "Mode"
//!   (stepped enum A/B/C), hidden param 9, latency 3 samples. Mode C needs 16: like LSP, the
//!   plugin finds that out in `process`, asks for `on_main_thread`, from there for a second
//!   `on_main_thread`, and from that one for a restart; it reports 16 once activated again.
//! - `org.soundcraft.test.synth`: instrument, stereo out, CLAP note port; outputs a constant equal
//!   to the velocity of the held note (0 when none), switching at the event's sample offset. A
//!   MIDI CC 7 (volume) sets the constant to its value / 127. Automatable param 12 "Volume"
//!   (0..2, default 1) scales the output. `reset` leaves the note sounding.
//!   No fixture activates at a sample rate above 768 kHz.
//!
//! - `org.soundcraft.test.wide16`, `.wide49ports`, `.wide65ports`, `.wide65ch`: effects advertising
//!   wide layouts (16 ports of 64 channels, 49 and 65 ports of 2 channels, one port of 65 channels per direction).
//!   `process` writes 1.0 into every output channel it was given when the host's buffers match the
//!   advertised layout (2.0 once the host set the offline render mode through `clap.render`), -1.0
//!   when they do not.
//! - `org.soundcraft.test.invalid_id`: the gain, but its "Gain" parameter reports `CLAP_INVALID_ID`,
//!   and it refuses to save its state when set to Mode C.
//! - `org.soundcraft.test.mono_in`: the gain with a mono input port and a stereo output port.
//! - `org.soundcraft.test.menu_isolation_a` and `.menu_isolation_b`: instruments with a shared
//!   menu-search-only name token, so UI tests can match two controlled instruments and no effects.
//!
//! The gain plugin also implements `clap.state` (gain and mode as two little-endian f64s) and a
//! floating-only `clap.gui` without a real window: showing it "edits" the gain to 0.25 in the GUI,
//! reported as an output parameter event by the next `process` or, when the host answers the
//! `params.request_flush` it makes from `gui.show` first, by `params.flush`. The gain plugin counts
//! its `process` and `params.flush` calls into `<dir>/<pid>` ("process flush", decimal), where
//! `<dir>` is the folder named by `SOUNDCRAFT_FIXTURE_COUNTERS_DIR` when the fixture was built (a
//! private folder of the test harness; nothing is written without it), so a test in the same
//! process can read them, and `params.flush` asserts that it never overlaps a `process` call. It
//! implements `clap.track-info` too: told the track info changed, it asks the host for it. It logs
//! the track name it gets and the editor titles the host suggests as warnings through the host's
//! `clap.log`, where the editor test reads them.
//!
//! In mode B it saves half the gain it
//! plays, and plays gains twice as loud once it was restored: it sounds the same after its state
//! alone, but not with the gain it was once set to on top (as a synth that saves its octave one
//! lower than it takes it).
//!
//! - `org.soundcraft.test.embedded`: the gain plugin with an embedded-only `clap.gui` instead
//!   (Cocoa on macOS): `set_parent` adds a child `NSView` to the host's view, `get_size` starts at
//!   400×300, `can_resize` is true, `adjust_size` clamps to 200..=800 × 150..=600 and `set_size`
//!   resizes the child view, so a test can read the negotiated size off the view.
#![allow(clippy::missing_safety_doc, non_upper_case_globals)]

use clap_sys::audio_buffer::clap_audio_buffer;
use clap_sys::entry::clap_plugin_entry;
use clap_sys::events::*;
use clap_sys::ext::audio_ports::*;
use clap_sys::ext::gui::*;
use clap_sys::ext::latency::*;
use clap_sys::ext::log::*;
use clap_sys::ext::note_ports::*;
use clap_sys::ext::params::*;
use clap_sys::ext::render::*;
use clap_sys::ext::state::*;
use clap_sys::ext::timer_support::*;
use clap_sys::ext::track_info::*;
use clap_sys::factory::plugin_factory::*;
use clap_sys::host::clap_host;
use clap_sys::id::{CLAP_INVALID_ID, clap_id};
use clap_sys::plugin::*;
use clap_sys::process::*;
use clap_sys::stream::*;
use clap_sys::version::CLAP_VERSION;
use std::ffi::{CStr, CString, c_char, c_void};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU8, AtomicU32, AtomicU64, Ordering};

/// Set while `process` runs; `params.flush` must never see it.
static IN_PROCESS: AtomicBool = AtomicBool::new(false);
static PROCESS_CALLS: AtomicU64 = AtomicU64::new(0);
static FLUSH_CALLS: AtomicU64 = AtomicU64::new(0);

/// The counters file of this process: `<SOUNDCRAFT_FIXTURE_COUNTERS_DIR>/<pid>`, where the folder is
/// the private one the test harness passes at build time. Created once, exclusively (an existing
/// file or link of that name is removed first, never followed); `None` without the folder.
static COUNTERS_FILE: Mutex<Option<std::fs::File>> = Mutex::new(None);

fn open_counters() -> Option<std::fs::File> {
    let dir = option_env!("SOUNDCRAFT_FIXTURE_COUNTERS_DIR")?;
    let path = std::path::Path::new(dir).join(std::process::id().to_string());
    let _ = std::fs::remove_file(&path);
    std::fs::OpenOptions::new().write(true).create_new(true).open(path).ok()
}

/// Publishes the call counters for the test that loaded this library (same process, same pid).
fn publish_counters() {
    use std::io::{Seek, SeekFrom};
    let Ok(mut guard) = COUNTERS_FILE.lock() else { return };
    if guard.is_none() {
        *guard = open_counters();
    }
    if let Some(f) = guard.as_mut() {
        let text = format!("{} {}", PROCESS_CALLS.load(Ordering::Relaxed), FLUSH_CALLS.load(Ordering::Relaxed));
        // The counters only grow, so the text never gets shorter and needs no truncation.
        let _ = f.seek(SeekFrom::Start(0)).and_then(|_| f.write_all(text.as_bytes()));
    }
}
use std::io::Write;

struct Features<const N: usize>([*const c_char; N]);
unsafe impl<const N: usize> Sync for Features<N> {}

static GAIN_FEATURES: Features<3> = Features([c"audio-effect".as_ptr(), c"stereo".as_ptr(), std::ptr::null()]);
static SYNTH_FEATURES: Features<3> = Features([c"instrument".as_ptr(), c"synthesizer".as_ptr(), std::ptr::null()]);

static WIDE_FEATURES: Features<2> = Features([c"audio-effect".as_ptr(), std::ptr::null()]);

const fn wide_desc(id: &'static CStr, name: &'static CStr) -> clap_plugin_descriptor {
    clap_plugin_descriptor {
        clap_version: CLAP_VERSION,
        id: id.as_ptr(),
        name: name.as_ptr(),
        vendor: c"SoundCraft tests".as_ptr(),
        url: std::ptr::null(),
        manual_url: std::ptr::null(),
        support_url: std::ptr::null(),
        version: c"1.0.0".as_ptr(),
        description: std::ptr::null(),
        features: WIDE_FEATURES.0.as_ptr(),
    }
}

static WIDE16_DESC: clap_plugin_descriptor = wide_desc(c"org.soundcraft.test.wide16", c"Fixture Wide 16x64");
static WIDE49_DESC: clap_plugin_descriptor = wide_desc(c"org.soundcraft.test.wide49ports", c"Fixture Wide 49 ports");
static WIDE65P_DESC: clap_plugin_descriptor = wide_desc(c"org.soundcraft.test.wide65ports", c"Fixture Wide 65 ports");
static WIDE65_DESC: clap_plugin_descriptor = wide_desc(c"org.soundcraft.test.wide65ch", c"Fixture Wide 65 channels");

static MONO_IN_DESC: clap_plugin_descriptor = wide_desc(c"org.soundcraft.test.mono_in", c"Fixture Mono In");

static GAIN_DESC: clap_plugin_descriptor = clap_plugin_descriptor {
    clap_version: CLAP_VERSION,
    id: c"org.soundcraft.test.gain".as_ptr(),
    name: c"Fixture Gain".as_ptr(),
    vendor: c"SoundCraft tests".as_ptr(),
    url: c"".as_ptr(),
    manual_url: c"".as_ptr(),
    support_url: c"".as_ptr(),
    version: c"1.0.0".as_ptr(),
    description: c"test gain".as_ptr(),
    features: GAIN_FEATURES.0.as_ptr(),
};

static EMBEDDED_DESC: clap_plugin_descriptor = clap_plugin_descriptor {
    clap_version: CLAP_VERSION,
    id: c"org.soundcraft.test.embedded".as_ptr(),
    name: c"Fixture Embedded".as_ptr(),
    vendor: c"SoundCraft tests".as_ptr(),
    url: std::ptr::null(),
    manual_url: std::ptr::null(),
    support_url: std::ptr::null(),
    version: c"1.0.0".as_ptr(),
    description: std::ptr::null(),
    features: GAIN_FEATURES.0.as_ptr(),
};

static SYNTH_DESC: clap_plugin_descriptor = clap_plugin_descriptor {
    clap_version: CLAP_VERSION,
    id: c"org.soundcraft.test.synth".as_ptr(),
    name: c"Fixture Synth".as_ptr(),
    vendor: c"SoundCraft tests".as_ptr(),
    url: std::ptr::null(),
    manual_url: std::ptr::null(),
    support_url: std::ptr::null(),
    version: c"1.0.0".as_ptr(),
    description: std::ptr::null(),
    features: SYNTH_FEATURES.0.as_ptr(),
};

/// Gain and synth fixtures that tell the host their start values in the first block after loading,
/// like plugins that announce their parameters. Changing "Mode" also moves their gain, reported too.
static REPORTER_DESC: clap_plugin_descriptor =
    clap_plugin_descriptor { id: c"org.soundcraft.test.reporter".as_ptr(), name: c"Fixture Reporter".as_ptr(), ..GAIN_DESC };
static REPORTER_SYNTH_DESC: clap_plugin_descriptor =
    clap_plugin_descriptor { id: c"org.soundcraft.test.reporter-synth".as_ptr(), name: c"Fixture Reporter Synth".as_ptr(), ..SYNTH_DESC };
/// The gain whose "Gain" parameter reports `CLAP_INVALID_ID` as its id.
static INVALID_ID_DESC: clap_plugin_descriptor =
    clap_plugin_descriptor { id: c"org.soundcraft.test.invalid_id".as_ptr(), name: c"Fixture Invalid Id".as_ptr(), ..GAIN_DESC };
const fn menu_isolation_desc(id: &'static CStr, name: &'static CStr) -> clap_plugin_descriptor {
    clap_plugin_descriptor {
        clap_version: CLAP_VERSION,
        id: id.as_ptr(),
        name: name.as_ptr(),
        vendor: c"SoundCraft tests".as_ptr(),
        url: std::ptr::null(),
        manual_url: std::ptr::null(),
        support_url: std::ptr::null(),
        version: c"1.0.0".as_ptr(),
        description: std::ptr::null(),
        features: SYNTH_FEATURES.0.as_ptr(),
    }
}

static MENU_ISOLATION_A_DESC: clap_plugin_descriptor =
    menu_isolation_desc(c"org.soundcraft.test.menu_isolation_a", c"Fixture Menu Search Isolation Synth A");
static MENU_ISOLATION_B_DESC: clap_plugin_descriptor =
    menu_isolation_desc(c"org.soundcraft.test.menu_isolation_b", c"Fixture Menu Search Isolation Synth B");

/// An `f64` the plugin's threads share.
struct F64(AtomicU64);

impl F64 {
    fn new(v: f64) -> F64 {
        F64(AtomicU64::new(v.to_bits()))
    }
    fn get(&self) -> f64 {
        f64::from_bits(self.0.load(Ordering::SeqCst))
    }
    fn set(&self, v: f64) {
        self.0.store(v.to_bits(), Ordering::SeqCst);
    }
}

/// The host calls in from its main and audio threads at once, so the instance is only ever
/// borrowed shared ([`fx`]) and what changes after creation is atomic or locked.
struct Fx {
    plugin: clap_plugin,
    host: *const clap_host,
    synth: bool,
    /// The saved state ends with how often it has started to process.
    tells_starts: bool,
    starts: AtomicU8,
    /// The input port is mono (the output stays stereo).
    mono_in: bool,
    /// `(ports per direction, channels per port)` for the wide fixtures.
    wide: Option<(u32, u32)>,
    gain: F64,
    /// The gain plays this many times as loud: 2 after a state in mode B.
    scale: F64,
    mode: F64,
    level: F64,
    note: Mutex<Option<(i16, i16)>>,
    /// The latency the plugin was activated with, and whether it asked for a restart to change it.
    latency: AtomicU32,
    restart_wanted: AtomicBool,
    /// The first `on_main_thread` after a latency change only asks for another one.
    second_callback_asked: AtomicBool,
    active: AtomicBool,
    processing: AtomicBool,
    gui_created: AtomicBool,
    /// The thread that made it, which must also destroy it.
    made_on: std::thread::ThreadId,
    gui_visible: AtomicBool,
    /// Set from the main thread by `gui.show`, consumed on the audio thread.
    gui_edit_pending: AtomicBool,
    /// Reports its parameters by itself (see `REPORTER_DESC`), and for how many blocks the start values are due.
    reporter: bool,
    start_reports_due: AtomicU8,
    /// `clap.render` set the offline mode (wide fixtures only).
    offline: AtomicBool,
    /// The embedded-only GUI variant.
    embedded: bool,
    /// The embedded GUI's child view (macOS), owned (one retain) until `gui_destroy`.
    gui_view: AtomicPtr<c_void>,
}

unsafe fn fx<'a>(p: *const clap_plugin) -> &'a Fx {
    unsafe { &*((*p).plugin_data as *const Fx) }
}

unsafe extern "C" fn init(p: *const clap_plugin) -> bool {
    let f = unsafe { fx(p) };
    // Exercise the host's extension lookup + log callback.
    let host = unsafe { &*f.host };
    if let Some(ge) = host.get_extension {
        let log = unsafe { ge(f.host, CLAP_EXT_LOG.as_ptr()) } as *const clap_host_log;
        if let Some(l) = unsafe { log.as_ref() }.and_then(|l| l.log) {
            unsafe { l(f.host, CLAP_LOG_INFO, c"fixture init".as_ptr()) };
        }
        let none = unsafe { ge(f.host, c"clap.does-not-exist".as_ptr()) };
        if !none.is_null() {
            return false;
        }
        let timers = unsafe { ge(f.host, CLAP_EXT_TIMER_SUPPORT.as_ptr()) } as *const clap_host_timer_support;
        if crashes_in("on_timer")
            && let Some(add) = unsafe { timers.as_ref() }.and_then(|t| t.register_timer)
        {
            unsafe { add(f.host, 1, &mut 0) };
        }
    }
    #[cfg(windows)]
    window::post(p as usize);
    true
}

unsafe extern "C" fn destroy(p: *const clap_plugin) {
    let f = unsafe { fx(p) };
    // The GUI goes first, always: a host that can't destroy it (dropped off the GUI's thread;
    // clap.gui is main-thread only) must not destroy the plugin either, as the GUI may still draw
    // or run timers into it. (A panic here aborts the test process.)
    assert!(!f.gui_created.load(Ordering::SeqCst), "plugin destroyed with its GUI alive");
    let here = if f.made_on == std::thread::current().id() { c"destroyed on its own thread" } else { c"destroyed on another thread" };
    let log = unsafe { ((*f.host).get_extension.unwrap())(f.host, CLAP_EXT_LOG.as_ptr()) } as *const clap_host_log;
    if let Some(l) = unsafe { log.as_ref() }.and_then(|l| l.log) {
        unsafe { l(f.host, CLAP_LOG_INFO, here.as_ptr()) };
    }
    let data = unsafe { (*p).plugin_data } as *mut Fx;
    drop(unsafe { Box::from_raw(data) });
    #[cfg(windows)]
    window::gone(p as usize);
}

unsafe extern "C" fn activate(p: *const clap_plugin, sr: f64, min: u32, max: u32) -> bool {
    let f = unsafe { fx(p) };
    if f.active.load(Ordering::SeqCst) || !(sr > 0.0 && sr <= 768_000.0) || min == 0 || max < min {
        return false;
    }
    // Slow, as real plugins are: blocks that come meanwhile must not play the dry input.
    if f.gain.get() != 1.0 {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    f.active.store(true, Ordering::SeqCst);
    f.latency.store(latency_for(f.mode.get()), Ordering::SeqCst);
    if crashes_in("on_main_thread") {
        let host = unsafe { &*f.host };
        unsafe { (host.request_callback.unwrap())(f.host) };
    }
    true
}

fn latency_for(mode: f64) -> u32 {
    match mode {
        2.0.. => 16,
        // Only a state can hold a mode between the steps: 30 s at 48 kHz, more than a host makes up for.
        m if m > 1.0 => 1_440_000,
        _ => 3,
    }
}

unsafe extern "C" fn deactivate(p: *const clap_plugin) {
    let f = unsafe { fx(p) };
    assert!(!f.processing.load(Ordering::SeqCst), "deactivate while processing");
    f.active.store(false, Ordering::SeqCst);
    #[cfg(windows)]
    window::post(p as usize);
}

unsafe extern "C" fn start_processing(p: *const clap_plugin) -> bool {
    let f = unsafe { fx(p) };
    assert!(f.active.load(Ordering::SeqCst), "start_processing while inactive");
    f.starts.fetch_add(1, Ordering::SeqCst);
    f.processing.store(true, Ordering::SeqCst);
    true
}

unsafe extern "C" fn stop_processing(p: *const clap_plugin) {
    unsafe { fx(p) }.processing.store(false, Ordering::SeqCst);
}

/// Leaves the synth's note sounding, then calls `clap_host.request_process` (never
/// `params.request_flush`), which the host is expected to ignore. CLAP asks `reset` to kill voices,
/// but some synths' doesn't (Surge XT's), so the host must send the releases itself. Every fixture
/// plugin shares this function and the `Fx` state behind `plugin_data`, so reading the host pointer
/// is valid for all of them.
unsafe extern "C" fn reset(p: *const clap_plugin) {
    let f = unsafe { fx(p) };
    if let Some(rp) = unsafe { (*f.host).request_process } {
        unsafe { rp(f.host) };
    }
}

fn apply(f: &Fx, h: &clap_event_header) -> bool {
    if h.space_id != CLAP_CORE_EVENT_SPACE_ID {
        return true;
    }
    match h.type_ {
        CLAP_EVENT_PARAM_VALUE => {
            let e = unsafe { &*(h as *const clap_event_header as *const clap_event_param_value) };
            match e.param_id {
                7 | 12 => f.gain.set(e.value),
                3 => {
                    f.mode.set(e.value);
                    // Mode B: the plugin wants its editor hidden.
                    if f.mode.get() == 1.0 && f.gui_visible.load(Ordering::SeqCst) {
                        let host = unsafe { &*f.host };
                        let hg = unsafe { (host.get_extension.unwrap())(f.host, CLAP_EXT_GUI.as_ptr()) } as *const clap_host_gui;
                        let hg = unsafe { hg.as_ref() }.expect("host gui extension");
                        assert!(unsafe { (hg.request_hide.unwrap())(f.host) });
                    }
                }
                _ => {}
            }
        }
        CLAP_EVENT_NOTE_ON => {
            let e = unsafe { &*(h as *const clap_event_header as *const clap_event_note) };
            f.level.set(e.velocity);
            *f.note.lock().unwrap() = Some((e.channel, e.key));
        }
        CLAP_EVENT_NOTE_OFF => {
            let e = unsafe { &*(h as *const clap_event_header as *const clap_event_note) };
            let mut note = f.note.lock().unwrap();
            if *note == Some((e.channel, e.key)) {
                f.level.set(0.0);
                *note = None;
            }
        }
        CLAP_EVENT_MIDI_SYSEX => {
            // The level that the test's own message gives.
            // SAFETY: the header's type says that it starts a `clap_event_midi_sysex`.
            let e = unsafe { &*(h as *const clap_event_header as *const clap_event_midi_sysex) };
            // SAFETY: the host keeps `size` bytes readable at `buffer` during `process`.
            let message = unsafe { std::slice::from_raw_parts(e.buffer, e.size as usize) };
            if let [0xF0, 0x7D, level, 0xF7] = message {
                f.level.set(f64::from(*level) / 127.0);
            }
        }
        CLAP_EVENT_MIDI => {
            let e = unsafe { &*(h as *const clap_event_header as *const clap_event_midi) };
            if e.data == [0xB0, 119, 1] {
                // Let the fixture abort after consuming a prefix of the input events.
                return false;
            }
            if e.data[0] & 0xF0 == 0xB0 && e.data[1] == 7 {
                f.level.set(f64::from(e.data[2]) / 127.0);
            }
        }
        _ => {}
    }
    true
}

/// Fill output port `i` with `fit * (i + 1)` when all ports have the wide layout, else the first with
/// -1.0. False, with nothing written, for an input the plugin gives up on (above [`WIDE_GIVES_UP`]).
unsafe fn fill_wide(pr: &clap_process, ports: u32, channels: u32, n: usize, fit: f32) -> bool {
    let fits = |bufs: *const clap_audio_buffer, n: u32| {
        n == ports && (0..n as usize).all(|i| unsafe { &*bufs.add(i) }.channel_count == channels)
    };
    let ok = fits(pr.audio_inputs, pr.audio_inputs_count) && fits(pr.audio_outputs, pr.audio_outputs_count);
    if ok && n > 0 && unsafe { **(*pr.audio_inputs).data32 } > WIDE_GIVES_UP {
        return false;
    }
    let written = if ok { pr.audio_outputs_count as usize } else { pr.audio_outputs_count.min(1) as usize };
    for port in 0..written {
        let out = unsafe { &*pr.audio_outputs.add(port) };
        let level = if ok { fit * (port + 1) as f32 } else { -1.0 };
        for c in 0..out.channel_count as usize {
            let o = unsafe { *out.data32.add(c) };
            for i in 0..n {
                unsafe { *o.add(i) = level };
            }
        }
    }
    true
}

/// An input sample louder than this makes a wide plugin report a processing error.
const WIDE_GIVES_UP: f32 = 1000.0;

/// Tell the host that the gain is now `value`.
unsafe fn push_param(out_events: *const clap_output_events, param_id: u32, value: f64) {
    let e = clap_event_param_value {
        header: clap_event_header {
            size: std::mem::size_of::<clap_event_param_value>() as u32,
            time: 0,
            space_id: CLAP_CORE_EVENT_SPACE_ID,
            type_: CLAP_EVENT_PARAM_VALUE,
            flags: 0,
        },
        param_id,
        cookie: std::ptr::null_mut(),
        note_id: -1,
        port_index: -1,
        channel: -1,
        key: -1,
        value,
    };
    let out = unsafe { &*out_events };
    assert!(unsafe { (out.try_push.unwrap())(out_events, &e.header) });
}

/// Push the host-visible parameter edit and an ignorable note event onto the output queue.
unsafe fn push_gui_edit(out_events: *const clap_output_events, gain: u32) {
    let out = unsafe { &*out_events };
    // The hand on the control: a gesture around the value.
    let gesture = |type_| {
        let size = std::mem::size_of::<clap_event_param_gesture>() as u32;
        let header = clap_event_header { size, time: 0, space_id: CLAP_CORE_EVENT_SPACE_ID, type_, flags: 0 };
        let e = clap_event_param_gesture { header, param_id: gain };
        assert!(unsafe { (out.try_push.unwrap())(out_events, &e.header) });
    };
    gesture(CLAP_EVENT_PARAM_GESTURE_BEGIN);
    unsafe { push_param(out_events, gain, 0.25) };
    gesture(CLAP_EVENT_PARAM_GESTURE_END);
    // Other event types are accepted and ignored by the host.
    let note = clap_event_note {
        header: clap_event_header {
            size: std::mem::size_of::<clap_event_note>() as u32,
            time: 0,
            space_id: CLAP_CORE_EVENT_SPACE_ID,
            type_: CLAP_EVENT_NOTE_END,
            flags: 0,
        },
        note_id: -1,
        port_index: 0,
        channel: 0,
        key: 60,
        velocity: 0.0,
    };
    assert!(unsafe { (out.try_push.unwrap())(out_events, &note.header) });
}

/// Asserts the plugin is in the processing state, marks the call as running so `params.flush` can
/// detect an overlap, runs `process_block`, and counts the call for the plain gain fixture.
unsafe extern "C" fn process(p: *const clap_plugin, pr: *const clap_process) -> clap_process_status {
    let f = unsafe { fx(p) };
    let pr = unsafe { &*pr };
    assert!(f.processing.load(Ordering::SeqCst), "process while not processing");
    IN_PROCESS.store(true, Ordering::SeqCst);
    let status = unsafe { process_block(f, pr) };
    IN_PROCESS.store(false, Ordering::SeqCst);
    if !f.synth && f.wide.is_none() {
        PROCESS_CALLS.fetch_add(1, Ordering::Relaxed);
        publish_counters();
    }
    status
}

/// The audio work of one `process` call: renders the wide variant (and returns early), or the synth
/// or gain variant, which also applies the input events and reports a pending GUI edit as an output
/// event; returns an error status on a wrong port count. Split from `process` so that wraps it with
/// the overlap flag and the counters.
unsafe fn process_block(f: &Fx, pr: &clap_process) -> clap_process_status {
    let n = pr.frames_count as usize;
    let ev = unsafe { &*pr.in_events };
    let count = unsafe { (ev.size.unwrap())(pr.in_events) };
    if let Some((ports, channels)) = f.wide {
        let played = unsafe { fill_wide(pr, ports, channels, n, if f.offline.load(Ordering::SeqCst) { 2.0 } else { 1.0 }) };
        return if played { CLAP_PROCESS_CONTINUE } else { CLAP_PROCESS_ERROR };
    }
    if pr.audio_outputs_count != 1 {
        return CLAP_PROCESS_ERROR;
    }
    let out: &clap_audio_buffer = unsafe { &*pr.audio_outputs };
    let input: Option<&clap_audio_buffer> = if f.synth {
        if pr.audio_inputs_count != 0 {
            return CLAP_PROCESS_ERROR;
        }
        None
    } else {
        if pr.audio_inputs_count != 1 {
            return CLAP_PROCESS_ERROR;
        }
        Some(unsafe { &*pr.audio_inputs })
    };
    let gain_id = if f.synth { 12 } else { 7 };
    let mut next = 0u32;
    let mode = f.mode.get();
    if f.gui_edit_pending.load(Ordering::SeqCst) {
        // The edit comes after what the host sets at the start of the block.
        while next < count && unsafe { &*(ev.get.unwrap())(pr.in_events, next) }.time == 0 {
            apply(f, unsafe { &*(ev.get.unwrap())(pr.in_events, next) });
            next += 1;
        }
        f.gui_edit_pending.store(false, Ordering::SeqCst);
        f.gain.set(0.25);
        unsafe { push_gui_edit(pr.out_events, gain_id) };
    }
    let due = f.start_reports_due.load(Ordering::SeqCst);
    if due > 0 {
        f.start_reports_due.store(due - 1, Ordering::SeqCst);
        unsafe { push_param(pr.out_events, gain_id, 1.0) };
    }
    let mut last_time = 0u32;
    for i in 0..n {
        while next < count {
            let h = unsafe { &*(ev.get.unwrap())(pr.in_events, next) };
            assert!(h.time >= last_time, "events not sorted");
            assert!((h.time as usize) < n, "event time outside the block");
            if h.time as usize > i {
                break;
            }
            last_time = h.time;
            if !apply(f, h) {
                return CLAP_PROCESS_ERROR;
            }
            next += 1;
        }
        for c in 0..out.channel_count as usize {
            let o = unsafe { *out.data32.add(c) };
            let v = match input {
                Some(inp) => {
                    let x = unsafe { *(*inp.data32.add(c.min(inp.channel_count as usize - 1))).add(i) };
                    x * (f.gain.get() * f.scale.get()) as f32
                }
                None => (f.level.get() * f.gain.get()) as f32,
            };
            unsafe { *o.add(i) = v };
        }
    }
    if f.reporter && f.mode.get() != mode {
        f.gain.set(0.25);
        // The value it loaded with is gone, so it isn't announced again.
        f.start_reports_due.store(0, Ordering::SeqCst);
        unsafe { push_param(pr.out_events, gain_id, 0.25) };
    }
    if latency_for(f.mode.get()) != f.latency.load(Ordering::SeqCst) && !f.restart_wanted.swap(true, Ordering::SeqCst) {
        let host = unsafe { &*f.host };
        unsafe { (host.request_callback.unwrap())(f.host) };
    }
    CLAP_PROCESS_CONTINUE
}

// ---- extensions ----

unsafe extern "C" fn params_count(p: *const clap_plugin) -> u32 {
    if unsafe { fx(p) }.synth { 1 } else { 3 }
}

fn write_name(dst: &mut [c_char], s: &CStr) {
    for (d, b) in dst.iter_mut().zip(s.to_bytes_with_nul()) {
        *d = *b as c_char;
    }
}

unsafe extern "C" fn params_get_info(p: *const clap_plugin, index: u32, info: *mut clap_param_info) -> bool {
    let info = unsafe { &mut *info };
    let synth = unsafe { fx(p) }.synth;
    let (id, name, flags, min, max, def): (clap_id, &CStr, u32, f64, f64, f64) = match index {
        0 if synth => (12, c"Volume", CLAP_PARAM_IS_AUTOMATABLE, 0.0, 2.0, 1.0),
        _ if synth => return false,
        // SAFETY: `p` is the live plugin the host passed to this callback, and its `desc` points to one of the static descriptors.
        0 if unsafe { (*(*p).desc).id } == INVALID_ID_DESC.id => (CLAP_INVALID_ID, c"Gain", CLAP_PARAM_IS_AUTOMATABLE, 0.0, 2.0, 1.0),
        0 => (7, c"Gain", CLAP_PARAM_IS_AUTOMATABLE, 0.0, 2.0, 1.0),
        1 => (3, c"Mode", CLAP_PARAM_IS_STEPPED | CLAP_PARAM_IS_ENUM, 0.0, 2.0, 0.0),
        2 => (9, c"Secret", CLAP_PARAM_IS_HIDDEN, 0.0, 1.0, 0.0),
        _ => return false,
    };
    info.id = id;
    info.flags = flags;
    info.cookie = std::ptr::null_mut();
    write_name(&mut info.name, name);
    write_name(&mut info.module, c"");
    info.min_value = min;
    info.max_value = max;
    info.default_value = def;
    true
}

unsafe extern "C" fn params_get_value(p: *const clap_plugin, id: clap_id, out: *mut f64) -> bool {
    let f = unsafe { fx(p) };
    let v = match id {
        7 if !f.synth => f.gain.get(),
        12 if f.synth => f.gain.get(),
        // A state can hold a mode between the steps, which has no value to report.
        3 if f.mode.get().fract() == 0.0 => f.mode.get(),
        9 => 0.0,
        _ => return false,
    };
    unsafe { *out = v };
    true
}

unsafe extern "C" fn params_value_to_text(_p: *const clap_plugin, id: clap_id, v: f64, buf: *mut c_char, cap: u32) -> bool {
    if id != 3 || cap < 2 {
        return false;
    }
    let label = [b'A', b'B', b'C'].get(v.round() as usize).copied().unwrap_or(b'?');
    unsafe {
        *buf = label as c_char;
        *buf.add(1) = 0;
    }
    true
}

unsafe extern "C" fn params_text_to_value(_p: *const clap_plugin, id: clap_id, text: *const c_char, out: *mut f64) -> bool {
    if id != 3 || text.is_null() || out.is_null() {
        return false;
    }
    let Ok(text) = unsafe { CStr::from_ptr(text) }.to_str() else { return false };
    let value = match text.trim().to_ascii_uppercase().as_str() {
        "A" => 0.0,
        "B" => 1.0,
        "C" => 2.0,
        _ => return false,
    };
    unsafe { *out = value };
    true
}

/// Asserts it overlaps neither `process` nor the processing state, counts the call for the plain gain
/// fixture, reports a pending GUI edit as an output event, then applies the input parameter events.
unsafe extern "C" fn params_flush(p: *const clap_plugin, inp: *const clap_input_events, out: *const clap_output_events) {
    let f = unsafe { fx(p) };
    assert!(!IN_PROCESS.load(Ordering::SeqCst), "params.flush overlapped process");
    assert!(!f.processing.load(Ordering::SeqCst), "params.flush while the plugin is in the processing state");
    if !f.synth && f.wide.is_none() {
        FLUSH_CALLS.fetch_add(1, Ordering::Relaxed);
        publish_counters();
    }
    // The GUI edit made before the host answered `request_flush` (the nice-plug pattern).
    if f.gui_edit_pending.swap(false, Ordering::SeqCst) {
        f.gain.set(0.25);
        unsafe { push_gui_edit(out, if f.synth { 12 } else { 7 }) };
    }
    let ev = unsafe { &*inp };
    let n = unsafe { (ev.size.unwrap())(inp) };
    for i in 0..n {
        apply(f, unsafe { &*(ev.get.unwrap())(inp, i) });
    }
}

static PARAMS: clap_plugin_params = clap_plugin_params {
    count: Some(params_count),
    get_info: Some(params_get_info),
    get_value: Some(params_get_value),
    value_to_text: Some(params_value_to_text),
    text_to_value: Some(params_text_to_value),
    flush: Some(params_flush),
};

unsafe extern "C" fn ports_count(p: *const clap_plugin, is_input: bool) -> u32 {
    if let Some((ports, _)) = unsafe { fx(p) }.wide {
        return ports;
    }
    if is_input && unsafe { fx(p) }.synth { 0 } else { 1 }
}

unsafe extern "C" fn ports_get(p: *const clap_plugin, index: u32, is_input: bool, info: *mut clap_audio_port_info) -> bool {
    if let Some((ports, channels)) = unsafe { fx(p) }.wide {
        if index >= ports {
            return false;
        }
        let info = unsafe { &mut *info };
        info.id = index * 2 + u32::from(is_input);
        let name = CString::new(format!("wide {}", index + 1)).unwrap_or_default();
        write_name(&mut info.name, &name);
        info.flags = if index == 0 { CLAP_AUDIO_PORT_IS_MAIN } else { 0 };
        info.channel_count = channels;
        info.port_type = std::ptr::null();
        info.in_place_pair = clap_sys::id::CLAP_INVALID_ID;
        return true;
    }
    if index != 0 || (is_input && unsafe { fx(p) }.synth) {
        return false;
    }
    let info = unsafe { &mut *info };
    info.id = if is_input { 0 } else { 1 };
    write_name(&mut info.name, c"main");
    info.flags = CLAP_AUDIO_PORT_IS_MAIN;
    let mono = is_input && unsafe { fx(p) }.mono_in;
    info.channel_count = if mono { 1 } else { 2 };
    info.port_type = if mono { CLAP_PORT_MONO.as_ptr() } else { CLAP_PORT_STEREO.as_ptr() };
    info.in_place_pair = clap_sys::id::CLAP_INVALID_ID;
    true
}

static PORTS: clap_plugin_audio_ports = clap_plugin_audio_ports { count: Some(ports_count), get: Some(ports_get) };

unsafe extern "C" fn latency_get(p: *const clap_plugin) -> u32 {
    unsafe { fx(p) }.latency.load(Ordering::SeqCst)
}

static LATENCY: clap_plugin_latency = clap_plugin_latency { get: Some(latency_get) };

unsafe extern "C" fn notes_count(p: *const clap_plugin, is_input: bool) -> u32 {
    if is_input && unsafe { fx(p) }.synth { 1 } else { 0 }
}

unsafe extern "C" fn notes_get(_p: *const clap_plugin, index: u32, is_input: bool, info: *mut clap_note_port_info) -> bool {
    if index != 0 || !is_input {
        return false;
    }
    let info = unsafe { &mut *info };
    info.id = 0;
    info.supported_dialects = CLAP_NOTE_DIALECT_CLAP | CLAP_NOTE_DIALECT_MIDI;
    info.preferred_dialect = CLAP_NOTE_DIALECT_CLAP;
    write_name(&mut info.name, c"notes");
    true
}

static NOTES: clap_plugin_note_ports = clap_plugin_note_ports { count: Some(notes_count), get: Some(notes_get) };

/// While this file is there, the instance whose gain it holds doesn't come back from giving its state.
fn hold_file() -> std::path::PathBuf {
    std::env::temp_dir().join(format!("soundcraft-clap-hold-{}", std::process::id()))
}

unsafe extern "C" fn state_save(p: *const clap_plugin, stream: *const clap_ostream) -> bool {
    let f = unsafe { fx(p) };
    // The invalid-ID fixture also models a plugin that accepts Mode C but
    // cannot serialize that setting. Its original Mode A remains readable.
    if std::ptr::eq(f.plugin.desc, &INVALID_ID_DESC) && f.mode.get() == 2.0 {
        return false;
    }
    while std::fs::read_to_string(hold_file()).is_ok_and(|gain| gain.parse() == Ok(f.gain.get())) {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let mut bytes = [0u8; 16];
    let saved = if f.mode.get() == 1.0 { f.gain.get() * f.scale.get() / 2.0 } else { f.gain.get() };
    bytes[..8].copy_from_slice(&saved.to_le_bytes());
    bytes[8..].copy_from_slice(&f.mode.get().to_le_bytes());
    let s = unsafe { &*stream };
    // Write in two pieces to exercise appending.
    let a = unsafe { (s.write.unwrap())(stream, bytes.as_ptr().cast(), 5) };
    let b = unsafe { (s.write.unwrap())(stream, bytes[5..].as_ptr().cast(), 11) };
    let told = !f.tells_starts || unsafe { (s.write.unwrap())(stream, (&raw const f.starts).cast(), 1) } == 1;
    a == 5 && b == 11 && told
}

unsafe extern "C" fn state_load(p: *const clap_plugin, stream: *const clap_istream) -> bool {
    let f = unsafe { fx(p) };
    let s = unsafe { &*stream };
    let mut bytes = [0u8; 17];
    let mut got = 0usize;
    loop {
        let n = unsafe { (s.read.unwrap())(stream, bytes[got..].as_mut_ptr().cast(), (17 - got) as u64) };
        if n <= 0 {
            break;
        }
        got += n as usize;
        if got == 17 {
            break;
        }
    }
    if got != 16 + usize::from(f.tells_starts) {
        return false;
    }
    let gain = f64::from_le_bytes(bytes[..8].try_into().unwrap());
    let mode = f64::from_le_bytes(bytes[8..16].try_into().unwrap());
    if !(0.0..=2.0).contains(&gain) || !(0.0..=2.0).contains(&mode) {
        return false;
    }
    f.gain.set(gain);
    f.mode.set(mode);
    f.scale.set(if mode == 1.0 { 2.0 } else { 1.0 });
    true
}

static STATE: clap_plugin_state = clap_plugin_state { save: Some(state_save), load: Some(state_load) };

unsafe extern "C" fn gui_is_api_supported(p: *const clap_plugin, api: *const c_char, floating: bool) -> bool {
    assert!(!api.is_null());
    if unsafe { fx(p) }.embedded {
        let api = unsafe { CStr::from_ptr(api) };
        !floating && (api == CLAP_WINDOW_API_COCOA || api == CLAP_WINDOW_API_WIN32 || api == CLAP_WINDOW_API_X11)
    } else {
        floating
    }
}

unsafe extern "C" fn gui_create(p: *const clap_plugin, _api: *const c_char, floating: bool) -> bool {
    let f = unsafe { fx(p) };
    assert!(floating != f.embedded && !f.gui_created.load(Ordering::SeqCst), "create");
    f.gui_created.store(true, Ordering::SeqCst);
    true
}

unsafe extern "C" fn gui_destroy(p: *const clap_plugin) {
    let f = unsafe { fx(p) };
    assert!(f.gui_created.load(Ordering::SeqCst), "destroy without create");
    let view = f.gui_view.swap(std::ptr::null_mut(), Ordering::SeqCst);
    if !view.is_null() {
        unsafe { cocoa::remove_and_release(view) };
    }
    f.gui_created.store(false, Ordering::SeqCst);
    f.gui_visible.store(false, Ordering::SeqCst);
}

unsafe extern "C" fn gui_set_scale(p: *const clap_plugin, scale: f64) -> bool {
    // CLAP: Cocoa uses logical pixels, so a host never sets a scale there.
    assert!(!(cfg!(target_os = "macos") && unsafe { fx(p) }.embedded), "set_scale on Cocoa");
    scale > 0.0
}

/// The embedded GUI's height: 300, or `FIXTURE_HEIGHT` (a test of an editor taller than the screen).
fn gui_height() -> u32 {
    std::env::var("FIXTURE_HEIGHT").ok().and_then(|v| v.parse().ok()).unwrap_or(300)
}

unsafe extern "C" fn gui_get_size(p: *const clap_plugin, w: *mut u32, h: *mut u32) -> bool {
    assert!(unsafe { fx(p) }.gui_created.load(Ordering::SeqCst));
    unsafe {
        *w = 400;
        *h = gui_height();
    }
    true
}

unsafe extern "C" fn gui_can_resize(_p: *const clap_plugin) -> bool {
    true
}

unsafe extern "C" fn gui_adjust_size(_p: *const clap_plugin, w: *mut u32, h: *mut u32) -> bool {
    unsafe {
        *w = (*w).clamp(200, 800);
        *h = (*h).clamp(150, gui_height().max(600));
    }
    true
}

unsafe extern "C" fn gui_set_size(p: *const clap_plugin, w: u32, h: u32) -> bool {
    let f = unsafe { fx(p) };
    assert!(f.gui_created.load(Ordering::SeqCst), "set_size without a GUI");
    if !(200..=800).contains(&w) || !(150..=gui_height().max(600)).contains(&h) {
        return false;
    }
    let view = f.gui_view.load(Ordering::SeqCst);
    if !view.is_null() {
        unsafe { cocoa::set_size(view, f64::from(w), f64::from(h)) };
    }
    true
}

unsafe extern "C" fn gui_set_parent(p: *const clap_plugin, window: *const clap_window) -> bool {
    let f = unsafe { fx(p) };
    assert!(f.gui_created.load(Ordering::SeqCst) && f.gui_view.load(Ordering::SeqCst).is_null(), "set_parent");
    let window = unsafe { &*window };
    if cfg!(target_os = "macos") {
        assert_eq!(unsafe { CStr::from_ptr(window.api) }, CLAP_WINDOW_API_COCOA);
        let parent = unsafe { window.specific.cocoa };
        assert!(!parent.is_null(), "no parent view");
        let view = unsafe { cocoa::add_child(parent, 400.0, f64::from(gui_height())) };
        f.gui_view.store(view, Ordering::SeqCst);
        !view.is_null()
    } else {
        true
    }
}

unsafe extern "C" fn gui_suggest_title(p: *const clap_plugin, title: *const c_char) {
    let f = unsafe { fx(p) };
    assert!(f.gui_created.load(Ordering::SeqCst));
    let title = unsafe { CStr::from_ptr(title) }.to_string_lossy();
    assert!(!title.is_empty());
    unsafe { tell_host(f, &format!("title: {title}")) };
}

/// Logs `msg` as a warning through the host's `clap.log`.
unsafe fn tell_host(f: &Fx, msg: &str) {
    let host = unsafe { &*f.host };
    let log = unsafe { (host.get_extension.unwrap())(f.host, CLAP_EXT_LOG.as_ptr()) } as *const clap_host_log;
    let log = unsafe { log.as_ref() }.and_then(|l| l.log).expect("host log extension");
    let msg = std::ffi::CString::new(msg).unwrap();
    unsafe { log(f.host, CLAP_LOG_WARNING, msg.as_ptr()) };
}

/// `clap.track-info`: the host says the track info changed; ask for it and log the name.
unsafe extern "C" fn track_info_changed(p: *const clap_plugin) {
    let f = unsafe { fx(p) };
    let host = unsafe { &*f.host };
    let ext = unsafe { (host.get_extension.unwrap())(f.host, CLAP_EXT_TRACK_INFO.as_ptr()) } as *const clap_host_track_info;
    let get = unsafe { ext.as_ref() }.and_then(|t| t.get).expect("host track-info extension");
    let mut info: clap_track_info = unsafe { std::mem::zeroed() };
    let name = if unsafe { get(f.host, &mut info) } && info.flags & CLAP_TRACK_INFO_HAS_TRACK_NAME != 0 {
        unsafe { CStr::from_ptr(info.name.as_ptr()) }.to_string_lossy().into_owned()
    } else {
        "(none)".to_string()
    };
    unsafe { tell_host(f, &format!("track name: {name}")) };
}

static TRACK_INFO: clap_plugin_track_info = clap_plugin_track_info { changed: Some(track_info_changed) };

/// Marks the GUI visible with a pending edit, asks the host to flush it through
/// `params.request_flush`, then exercises the host GUI extension.
unsafe extern "C" fn gui_show(p: *const clap_plugin) -> bool {
    let f = unsafe { fx(p) };
    assert!(f.gui_created.load(Ordering::SeqCst), "show without create");
    // A real plugin may start its editor's thread here, and lose the first one to a second call.
    assert!(!f.gui_visible.swap(true, Ordering::SeqCst), "shown while it's already on screen");
    f.gui_edit_pending.store(true, Ordering::SeqCst);
    // Exercise the host GUI extension.
    let host = unsafe { &*f.host };
    // Like nice-plug: an edit in the GUI asks the host to flush the parameter change. The reporting
    // fixtures ask for none: they hand their edit over with a block, as plugins that report from
    // `process` do, and announce their start values after it.
    let hp = unsafe { (host.get_extension.unwrap())(f.host, CLAP_EXT_PARAMS.as_ptr()) } as *const clap_host_params;
    if !f.reporter
        && let Some(rf) = unsafe { hp.as_ref() }.and_then(|h| h.request_flush)
    {
        unsafe { rf(f.host) };
    }
    let hg = unsafe { (host.get_extension.unwrap())(f.host, CLAP_EXT_GUI.as_ptr()) } as *const clap_host_gui;
    let hg = unsafe { hg.as_ref() }.expect("host gui extension");
    assert!(unsafe { (hg.request_resize.unwrap())(f.host, 300, gui_height() - 100) });
    assert!(unsafe { (hg.request_show.unwrap())(f.host) });
    true
}

unsafe extern "C" fn gui_hide(p: *const clap_plugin) -> bool {
    let f = unsafe { fx(p) };
    // At full gain it declines, and stays on screen.
    f.gui_visible.store(f.gain.get() == 2.0, Ordering::SeqCst);
    // A plugin may say that its window went away, whoever hid it.
    let host = unsafe { &*f.host };
    let hg = unsafe { (host.get_extension.unwrap())(f.host, CLAP_EXT_GUI.as_ptr()) } as *const clap_host_gui;
    let hg = unsafe { hg.as_ref() }.expect("host gui extension");
    assert!(unsafe { (hg.request_hide.unwrap())(f.host) });
    unsafe { (hg.closed.unwrap())(f.host, false) };
    !f.gui_visible.load(Ordering::SeqCst)
}

static GUI_EMBEDDED: clap_plugin_gui = clap_plugin_gui {
    is_api_supported: Some(gui_is_api_supported),
    get_preferred_api: None,
    create: Some(gui_create),
    destroy: Some(gui_destroy),
    set_scale: Some(gui_set_scale),
    get_size: Some(gui_get_size),
    can_resize: Some(gui_can_resize),
    get_resize_hints: None,
    adjust_size: Some(gui_adjust_size),
    set_size: Some(gui_set_size),
    set_parent: Some(gui_set_parent),
    set_transient: None,
    suggest_title: None,
    show: Some(gui_show),
    hide: Some(gui_hide),
};

/// Just enough AppKit, through the Objective-C runtime, for the embedded GUI's child view.
#[cfg(target_os = "macos")]
mod cocoa {
    use std::ffi::{c_char, c_void};

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Rect {
        x: f64,
        y: f64,
        w: f64,
        h: f64,
    }

    #[link(name = "objc")]
    unsafe extern "C" {
        fn objc_getClass(name: *const c_char) -> *mut c_void;
        fn sel_registerName(name: *const c_char) -> *mut c_void;
        fn objc_msgSend();
    }

    #[link(name = "AppKit", kind = "framework")]
    unsafe extern "C" {}

    /// A new `NSView` of `w`×`h` added to `parent` (one retain, owned by the caller).
    pub unsafe fn add_child(parent: *mut c_void, w: f64, h: f64) -> *mut c_void {
        unsafe {
            let send0: unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void = std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
            let init: unsafe extern "C" fn(*mut c_void, *mut c_void, Rect) -> *mut c_void =
                std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
            let send1: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) = std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
            let view = send0(objc_getClass(c"NSView".as_ptr()), sel_registerName(c"alloc".as_ptr()));
            let view = init(view, sel_registerName(c"initWithFrame:".as_ptr()), Rect { x: 0.0, y: 0.0, w, h });
            send1(parent, sel_registerName(c"addSubview:".as_ptr()), view);
            view
        }
    }

    pub unsafe fn set_size(view: *mut c_void, w: f64, h: f64) {
        unsafe {
            let send: unsafe extern "C" fn(*mut c_void, *mut c_void, f64, f64) = std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
            send(view, sel_registerName(c"setFrameSize:".as_ptr()), w, h);
        }
    }

    pub unsafe fn remove_and_release(view: *mut c_void) {
        unsafe {
            let send0: unsafe extern "C" fn(*mut c_void, *mut c_void) = std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
            send0(view, sel_registerName(c"removeFromSuperview".as_ptr()));
            send0(view, sel_registerName(c"release".as_ptr()));
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod cocoa {
    use std::ffi::c_void;
    pub unsafe fn add_child(_parent: *mut c_void, _w: f64, _h: f64) -> *mut c_void {
        std::ptr::null_mut()
    }
    pub unsafe fn set_size(_view: *mut c_void, _w: f64, _h: f64) {}
    pub unsafe fn remove_and_release(_view: *mut c_void) {}
}

static GUI: clap_plugin_gui = clap_plugin_gui {
    is_api_supported: Some(gui_is_api_supported),
    get_preferred_api: None,
    create: Some(gui_create),
    destroy: Some(gui_destroy),
    set_scale: Some(gui_set_scale),
    get_size: None,
    can_resize: None,
    get_resize_hints: None,
    adjust_size: None,
    set_size: None,
    set_parent: None,
    set_transient: None,
    suggest_title: Some(gui_suggest_title),
    show: Some(gui_show),
    hide: Some(gui_hide),
};

unsafe extern "C" fn render_hard_realtime(_p: *const clap_plugin) -> bool {
    false
}

unsafe extern "C" fn render_set(p: *const clap_plugin, mode: clap_plugin_render_mode) -> bool {
    unsafe { fx(p) }.offline.store(mode == CLAP_RENDER_OFFLINE, Ordering::SeqCst);
    true
}

static RENDER: clap_plugin_render = clap_plugin_render { has_hard_realtime_requirement: Some(render_hard_realtime), set: Some(render_set) };

unsafe extern "C" fn get_extension(p: *const clap_plugin, id: *const c_char) -> *const c_void {
    let id = unsafe { CStr::from_ptr(id) };
    let synth = unsafe { fx(p) }.synth;
    if id == CLAP_EXT_TIMER_SUPPORT && crashes_in("on_timer") {
        &TIMER as *const _ as *const c_void
    } else if id == CLAP_EXT_PARAMS {
        &PARAMS as *const _ as *const c_void
    } else if id == CLAP_EXT_AUDIO_PORTS {
        &PORTS as *const _ as *const c_void
    } else if id == CLAP_EXT_LATENCY && !synth {
        &LATENCY as *const _ as *const c_void
    } else if id == CLAP_EXT_NOTE_PORTS && synth {
        &NOTES as *const _ as *const c_void
    } else if id == CLAP_EXT_STATE && (!synth || unsafe { fx(p) }.tells_starts || unsafe { fx(p) }.reporter) {
        &STATE as *const _ as *const c_void
    } else if id == CLAP_EXT_GUI && unsafe { fx(p) }.embedded {
        &GUI_EMBEDDED as *const _ as *const c_void
    } else if id == CLAP_EXT_GUI && (!synth || unsafe { fx(p) }.reporter) {
        &GUI as *const _ as *const c_void
    } else if id == CLAP_EXT_TRACK_INFO && !synth {
        &TRACK_INFO as *const _ as *const c_void
    } else if id == CLAP_EXT_RENDER && unsafe { fx(p) }.wide.is_some() {
        &RENDER as *const _ as *const c_void
    } else {
        std::ptr::null()
    }
}

/// Whether the test wants the plugin to end the process in `at`: it is gone at once, and nothing of the host
/// runs after it.
fn crashes_in(at: &str) -> bool {
    std::env::var("CLAP_FIXTURE_CRASH_IN").is_ok_and(|v| v == at)
}

fn crash() -> ! {
    unsafe extern "C" {
        fn _exit(status: i32) -> !;
    }
    unsafe { _exit(9) }
}

unsafe extern "C" fn on_timer(_p: *const clap_plugin, _id: clap_id) {
    crash()
}

static TIMER: clap_plugin_timer_support = clap_plugin_timer_support { on_timer: Some(on_timer) };

unsafe extern "C" fn on_main_thread(p: *const clap_plugin) {
    if crashes_in("on_main_thread") {
        crash()
    }
    let f = unsafe { fx(p) };
    if !f.restart_wanted.load(Ordering::SeqCst) {
        return;
    }
    let host = unsafe { &*f.host };
    if f.second_callback_asked.swap(true, Ordering::SeqCst) {
        f.restart_wanted.store(false, Ordering::SeqCst);
        f.second_callback_asked.store(false, Ordering::SeqCst);
        unsafe { (host.request_restart.unwrap())(f.host) };
    } else {
        unsafe { (host.request_callback.unwrap())(f.host) };
    }
}

// ---- factory + entry ----

unsafe extern "C" fn factory_count(_f: *const clap_plugin_factory) -> u32 {
    13
}

unsafe extern "C" fn factory_desc(_f: *const clap_plugin_factory, i: u32) -> *const clap_plugin_descriptor {
    match i {
        0 => &GAIN_DESC,
        1 => &SYNTH_DESC,
        2 => &WIDE16_DESC,
        3 => &WIDE65P_DESC,
        4 => &WIDE65_DESC,
        5 => &MONO_IN_DESC,
        6 => &MENU_ISOLATION_A_DESC,
        7 => &MENU_ISOLATION_B_DESC,
        8 => &EMBEDDED_DESC,
        9 => &WIDE49_DESC,
        10 => &REPORTER_DESC,
        11 => &REPORTER_SYNTH_DESC,
        12 => &INVALID_ID_DESC,
        _ => std::ptr::null(),
    }
}

/// While the variable `named` names a file, takes a minute, and that file grows as long as the process lives.
fn hang(named: &str) {
    if let Some(path) = std::env::var_os(named) {
        let mut beat = std::fs::OpenOptions::new().create(true).append(true).open(path).expect("fixture beat");
        for _ in 0..1200 {
            beat.write_all(b".").expect("fixture beat");
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
}

/// For the tests of plugins tried in a helper process: a process that makes a plugin adds its process id to the
/// file `PLUGIN_FIXTURE_LOG` names, and the synth crashes the process making it while `PLUGIN_FIXTURE_CRASH` is set.
/// While `PLUGIN_FIXTURE_GATE` names a file that isn't there, making a plugin waits for it (a helper is ended after a while).
/// While `PLUGIN_FIXTURE_HANG` is set, making a plugin hangs (see [`hang`]). Loading the file does with `PLUGIN_FIXTURE_LOAD_HANG`.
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
    hang("PLUGIN_FIXTURE_HANG");
    if synth && std::env::var_os("PLUGIN_FIXTURE_CRASH").is_some() {
        std::process::abort();
    }
}

/// Creates the fixture instance for a plugin id (gain, synth or one of the wide variants); null for
/// an unknown id.
unsafe extern "C" fn factory_create(_f: *const clap_plugin_factory, host: *const clap_host, id: *const c_char) -> *const clap_plugin {
    let id = unsafe { CStr::from_ptr(id) };
    let embedded = id == c"org.soundcraft.test.embedded";
    let reporter = id == c"org.soundcraft.test.reporter" || id == c"org.soundcraft.test.reporter-synth";
    let (desc, synth, wide) = if id == c"org.soundcraft.test.gain" {
        (&GAIN_DESC as *const _, false, None)
    } else if embedded {
        (&EMBEDDED_DESC as *const _, false, None)
    } else if id == c"org.soundcraft.test.synth" {
        (&SYNTH_DESC as *const _, true, None)
    } else if id == c"org.soundcraft.test.reporter" {
        (&REPORTER_DESC as *const _, false, None)
    } else if id == c"org.soundcraft.test.reporter-synth" {
        (&REPORTER_SYNTH_DESC as *const _, true, None)
    } else if id == c"org.soundcraft.test.invalid_id" {
        (&INVALID_ID_DESC as *const _, false, None)
    } else if id == c"org.soundcraft.test.menu_isolation_a" {
        (&MENU_ISOLATION_A_DESC as *const _, true, None)
    } else if id == c"org.soundcraft.test.menu_isolation_b" {
        (&MENU_ISOLATION_B_DESC as *const _, true, None)
    } else if id == c"org.soundcraft.test.wide16" {
        (&WIDE16_DESC as *const _, false, Some((16, 64)))
    } else if id == c"org.soundcraft.test.wide49ports" {
        (&WIDE49_DESC as *const _, false, Some((49, 2)))
    } else if id == c"org.soundcraft.test.wide65ports" {
        (&WIDE65P_DESC as *const _, false, Some((65, 2)))
    } else if id == c"org.soundcraft.test.wide65ch" {
        (&WIDE65_DESC as *const _, false, Some((1, 65)))
    } else if id == c"org.soundcraft.test.mono_in" {
        (&MONO_IN_DESC as *const _, false, None)
    } else {
        return std::ptr::null();
    };
    note_made(synth);
    let b = Box::new(Fx {
        plugin: clap_plugin {
            desc,
            plugin_data: std::ptr::null_mut(),
            init: Some(init),
            destroy: Some(destroy),
            activate: Some(activate),
            deactivate: Some(deactivate),
            start_processing: Some(start_processing),
            stop_processing: Some(stop_processing),
            reset: Some(reset),
            process: Some(process),
            get_extension: Some(get_extension),
            on_main_thread: Some(on_main_thread),
        },
        host,
        synth,
        mono_in: id == c"org.soundcraft.test.mono_in",
        wide,
        gain: F64::new(1.0),
        scale: F64::new(1.0),
        mode: F64::new(0.0),
        level: F64::new(0.0),
        note: Mutex::new(None),
        latency: AtomicU32::new(3),
        restart_wanted: AtomicBool::new(false),
        second_callback_asked: AtomicBool::new(false),
        active: AtomicBool::new(false),
        processing: AtomicBool::new(false),
        gui_created: AtomicBool::new(false),
        made_on: std::thread::current().id(),
        gui_visible: AtomicBool::new(false),
        gui_edit_pending: AtomicBool::new(false),
        tells_starts: id == c"org.soundcraft.test.menu_isolation_b",
        starts: AtomicU8::new(0),
        reporter,
        start_reports_due: AtomicU8::new(if reporter { 2 } else { 0 }),
        offline: AtomicBool::new(false),
        embedded,
        gui_view: AtomicPtr::new(std::ptr::null_mut()),
    });
    let raw = Box::into_raw(b);
    unsafe {
        (*raw).plugin.plugin_data = raw as *mut c_void;
        &(*raw).plugin
    }
}

static FACTORY: clap_plugin_factory =
    clap_plugin_factory { get_plugin_count: Some(factory_count), get_plugin_descriptor: Some(factory_desc), create_plugin: Some(factory_create) };

unsafe extern "C" fn entry_init(_path: *const c_char) -> bool {
    hang("PLUGIN_FIXTURE_LOAD_HANG");
    true
}
unsafe extern "C" fn entry_deinit() {}
unsafe extern "C" fn entry_get_factory(id: *const c_char) -> *const c_void {
    if unsafe { CStr::from_ptr(id) } == CLAP_PLUGIN_FACTORY_ID { &FACTORY as *const _ as *const c_void } else { std::ptr::null() }
}

#[unsafe(no_mangle)]
pub static clap_entry: clap_plugin_entry =
    clap_plugin_entry { clap_version: CLAP_VERSION, init: Some(entry_init), deinit: Some(entry_deinit), get_factory: Some(entry_get_factory) };

/// One hidden window for all instances, to which each posts work to finish on the main thread, as
/// many plugins do on Windows. A message for an instance that is gone ends the process.
#[cfg(windows)]
mod window {
    use std::collections::HashSet;
    use std::ffi::c_void;
    use std::sync::{LazyLock, Mutex};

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
    const GWLP_WNDPROC: i32 = -4;

    static ALIVE: Mutex<Option<HashSet<usize>>> = Mutex::new(None);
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
            let alive = ALIVE.lock().unwrap().as_ref().is_some_and(|a| a.contains(&w));
            assert!(alive, "a message for a plugin that is gone");
            return 0;
        }
        unsafe { CallWindowProcW(WINDOW.1, window, message, w, l) }
    }

    pub fn post(instance: usize) {
        ALIVE.lock().unwrap().get_or_insert_default().insert(instance);
        unsafe { PostMessageW(WINDOW.0 as Handle, WM_APP, instance, 0) };
    }

    pub fn gone(instance: usize) {
        if let Some(a) = ALIVE.lock().unwrap().as_mut() {
            a.remove(&instance);
        }
    }
}
