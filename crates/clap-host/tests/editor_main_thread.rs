//! Plugin editors must be driven from the process main thread, which the standard test harness
//! never uses, so this test binary has its own `main` (`harness = false`). The fixture's GUI is
//! window-less: nothing appears on screen.

mod common;

use soundcraft_dsp::Plugin;
use std::sync::Mutex;

const GAIN: &str = "clap:org.soundcraft.test.gain";

fn block(p: &mut Box<dyn Plugin>) -> Vec<Vec<f32>> {
    let mut io = vec![vec![1.0f32; 64]; 2];
    p.process(&mut io, 64);
    io
}

/// The warnings logged, to tell which way the host went.
static WARNINGS: Mutex<Vec<String>> = Mutex::new(Vec::new());

struct Warnings;

impl log::Log for Warnings {
    fn enabled(&self, m: &log::Metadata) -> bool {
        m.level() <= log::Level::Warn
    }
    fn log(&self, r: &log::Record) {
        if self.enabled(r.metadata()) {
            WARNINGS.lock().unwrap().push(r.args().to_string());
        }
    }
    fn flush(&self) {}
}

fn main() {
    // nextest lists custom-harness tests with `--list`; each binary here is one test.
    if std::env::args().any(|a| a == "--list") {
        println!("editor_main_thread: test");
        return;
    }
    log::set_logger(&Warnings).expect("logger");
    log::set_max_level(log::LevelFilter::Warn);
    common::fixture_dir();
    let mut p = soundcraft_clap_host::create(GAIN).expect("fixture");
    plugin_text_on_the_main_thread(p.as_mut());
    p.prepare(48_000.0, 64, 2);
    let mut ed = p.editor().expect("editor handle");
    assert!(!ed.is_open());
    editor_text_before_any_edit(ed.as_mut());
    ed.open().expect("open on the main thread");
    assert!(ed.is_open());
    ed.open().expect("opening again just raises it");
    // What it does in its first moments isn't someone's hand.
    std::thread::sleep(soundcraft_dsp::GestureTracker::OPENING);
    // Automation moves it meanwhile: a gesture starts from there.
    p.set_param("7", 1.5);
    // The fixture "edits" the gain in its GUI; the edit arrives as an output event of the next
    // block and is reported (in SoundCraft units) by idle.
    let io = block(&mut p);
    assert!((io[0][10] - 0.25).abs() < 1e-6, "{}", io[0][10]);
    // Automation reaches the clicked value before the editor is polled: the click still counts.
    p.set_param("7", 0.25);
    // Only the main thread drives the editor, on every platform (#901). Another thread, named or
    // not, is refused: it neither takes the edit idle reports nor closes or reopens the editor.
    for name in [None, Some("soundcraft-ui")] {
        let mut other = p.editor().expect("editor handle");
        let thread = match name {
            Some(n) => std::thread::Builder::new().name(n.to_string()),
            None => std::thread::Builder::new(),
        };
        let seen = thread
            .spawn(move || {
                let edits = other.idle();
                other.close();
                (edits, other.open().map_err(|e| e.contains("main thread")))
            })
            .expect("spawn")
            .join()
            .expect("no panic");
        assert_eq!(seen, (Vec::new(), Err(true)), "{name:?}");
        assert!(ed.is_open(), "{name:?}");
    }
    assert_eq!(ed.idle(), vec![("7".to_string(), 0.25)]);
    assert_eq!(ed.gestures(), vec![soundcraft_dsp::ParamGesture { id: "7".into(), value: 0.25, before: Some(1.5), held: false }]);
    assert!((ed.param("7").unwrap_or(-1.0) - 0.25).abs() < 1e-6, "the live value follows the edit");
    assert!(ed.idle().is_empty(), "drained");
    ed.close();
    assert!(!ed.is_open());
    // Through the Plugin trait as well.
    p.open_editor().expect("open via the trait");
    assert!(ed.is_open(), "the handle sees the same editor");
    p.close_editor();
    assert!(!ed.is_open());
    // Dropping the instance with its editor open destroys the GUI first (the fixture asserts
    // that); the handle then refuses politely.
    p.set_param("7", 1.5);
    block(&mut p);
    ed.open().expect("reopen");
    // The edit it makes as its window opens reaches the session, but isn't someone's hand.
    block(&mut p);
    assert_eq!(ed.idle(), vec![("7".to_string(), 0.25)]);
    assert!(ed.gestures().is_empty(), "nobody touched it");
    drop(p);
    assert!(!ed.is_open());
    assert_eq!(ed.param("7"), None, "the plugin is gone");
    assert_eq!(ed.value_from_text("3", "b"), None, "the plugin is gone");
    assert!(ed.open().is_err());
    assert!(ed.idle().is_empty());
    ed.close();
    #[cfg(windows)]
    a_dropped_plugin_leaves_no_message_behind();
    // #901: a plugin dropped on another thread with its editor open (an audio callback dropped
    // by the device's thread) does not destroy the editor there, clap.gui being main-thread only:
    // it warns and leaves it.
    let mut p = soundcraft_clap_host::create(GAIN).expect("fixture");
    p.prepare(48_000.0, 64, 2);
    let mut ed = p.editor().expect("editor handle");
    ed.open().expect("open on the main thread");
    std::thread::Builder::new().name("audio".into()).spawn(move || drop(p)).expect("spawn").join().expect("no panic");
    let left = "clap: editor still open while its plugin is destroyed off the main thread";
    assert!(WARNINGS.lock().unwrap().iter().any(|w| w == left), "{:?}", WARNINGS.lock().unwrap());
    assert!(!ed.is_open());
    assert!(ed.open().is_err());
    a_playing_plugin_gets_the_restart_it_asks_for();
    println!("editor_main_thread: ok");
}

/// The plugin finds a new latency while the audio thread plays it, and asks for the restart that
/// makes it count: the handle on the main thread gives it that, and the plugin plays on. The
/// fixture asserts that it is never deactivated while it processes, nor processed while inactive.
fn a_playing_plugin_gets_the_restart_it_asks_for() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    let mut p = soundcraft_clap_host::create(GAIN).expect("fixture");
    p.prepare(48_000.0, 64, 2);
    p.set_param("7", 0.5);
    let mut ed = p.editor().expect("handle");
    assert_eq!(p.latency(), 3);
    let (stop, seen) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicUsize::new(3)));
    let (stopping, seeing) = (Arc::clone(&stop), Arc::clone(&seen));
    let audio = std::thread::Builder::new()
        .name("audio".into())
        .spawn(move || {
            let mut mode = 0.0;
            while !stopping.load(Ordering::Relaxed) {
                // Back to the short latency once the long one counts.
                let want = if p.latency() == 16 { 0.0 } else { 2.0 };
                if want != mode {
                    mode = want;
                    p.set_param("3", mode);
                }
                let io = block(&mut p);
                assert!(
                    io[0].iter().all(|x| *x == 0.5) || io[0].iter().all(|x| *x == 0.0),
                    "a block is processed, or silent for the restart: {}",
                    io[0][0]
                );
                seeing.store(p.latency(), Ordering::Relaxed);
                std::thread::yield_now();
            }
            p
        })
        .expect("spawn");
    let begun = std::time::Instant::now();
    for want in [16, 3, 16] {
        while seen.load(Ordering::Relaxed) != want {
            assert!(begun.elapsed().as_secs() < 30, "the latency of {want} never came");
            ed.idle();
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }
    stop.store(true, Ordering::Relaxed);
    let mut p = audio.join().expect("the audio thread is fine");
    assert_eq!(block(&mut p)[0], vec![0.5; 64], "still playing after the restarts");
}

/// The plugin answers choice and value text on the main thread, and refuses text it can't parse.
fn plugin_text_on_the_main_thread(p: &mut dyn Plugin) {
    let info = soundcraft_clap_host::plugin_info(GAIN).expect("info");
    assert_eq!(info.param("3").expect("mode").choices, &["A", "B", "C"], "the main thread reads the plugin's choice text");
    assert_eq!(p.value_text("3", 1.0).as_deref(), Some("B"));
    assert_eq!(p.value_from_text("3", "b"), Some(1.0));
    assert_eq!(p.value_from_text("3", "not a mode"), None);
    assert_eq!(p.value_from_text("3", &"x".repeat(257)), None);
}

/// Text and the live value go through the same main-thread handle as the window, before any GUI
/// edit.
fn editor_text_before_any_edit(ed: &mut dyn soundcraft_dsp::PluginEditor) {
    assert_eq!(ed.value_text("3", 1.0).as_deref(), Some("B"));
    assert_eq!(ed.value_from_text("3", "b"), Some(1.0));
    assert_eq!(ed.value_from_text("3", "nope"), None);
    assert!((ed.param("7").unwrap_or(-1.0) - 1.0).abs() < 1e-6);
}

/// The fixture posts to a window its instances share, when it starts and when it stops, and ends the
/// process if a message arrives for an instance that is gone. A bounce makes, runs and drops one
/// before anyone hands out messages.
#[cfg(windows)]
#[allow(unsafe_code)] // this thread's own message queue
fn a_dropped_plugin_leaves_no_message_behind() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{DispatchMessageW, MSG, PM_REMOVE, PeekMessageW};
    let _first = soundcraft_clap_host::create(GAIN).expect("fixture");
    let mut copy = soundcraft_clap_host::create(GAIN).expect("fixture");
    copy.prepare(48_000.0, 64, 2);
    drop(copy);
    // SAFETY: `PeekMessageW`/`DispatchMessageW` on this thread's own queue; `msg` outlives both.
    unsafe {
        let mut msg: MSG = std::mem::zeroed();
        while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
            DispatchMessageW(&msg);
        }
    }
}
