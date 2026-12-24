//! Plugin editors must be driven from the process main thread, which the standard test harness
//! never uses, so this test binary has its own `main` (`harness = false`). The gain fixture's
//! floating GUI is window-less; the embedded fixture's GUI lives in a real host window (macOS and
//! Windows), which briefly appears on screen. Set `SOUNDCRAFT_SKIP_GUI_TESTS=1` to skip that part
//! (it is skipped anyway on macOS without a screen, e.g. outside a login session).

mod common;

use soundcraft_dsp::Plugin;
use std::sync::Mutex;

const GAIN: &str = "clap:org.soundcraft.test.gain";
const EMBEDDED: &str = "clap:org.soundcraft.test.embedded";

fn block(p: &mut Box<dyn Plugin>) -> Vec<Vec<f32>> {
    let mut io = vec![vec![1.0f32; 64]; 2];
    p.process(&mut io, 64);
    io
}

/// The warnings logged, to tell which way the host went.
static WARNINGS: Mutex<Vec<String>> = Mutex::new(Vec::new());
/// How many fixture plugins were destroyed (the fixture says so through the host's log).
static DESTROYED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

struct Warnings;

impl log::Log for Warnings {
    fn enabled(&self, m: &log::Metadata) -> bool {
        m.level() <= log::Level::Debug
    }
    fn log(&self, r: &log::Record) {
        let text = r.args().to_string();
        if text == "clap plugin: fixture destroyed" {
            DESTROYED.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        } else if r.level() <= log::Level::Warn {
            WARNINGS.lock().unwrap().push(text);
        }
    }
    fn flush(&self) {}
}

fn destroyed() -> usize {
    DESTROYED.load(std::sync::atomic::Ordering::SeqCst)
}

fn main() {
    // nextest lists custom-harness tests with `--list`; each binary here is one test.
    if std::env::args().any(|a| a == "--list") {
        println!("editor_main_thread: test");
        return;
    }
    log::set_logger(&Warnings).expect("logger");
    log::set_max_level(log::LevelFilter::Debug);
    common::fixture_dir();
    #[cfg(target_os = "macos")]
    if std::env::var_os("FIXTURE_HEIGHT").is_some() {
        objc_pool(editor_taller_than_the_screen);
        return;
    }
    let mut p = soundcraft_clap_host::create(GAIN).expect("fixture");
    plugin_text_on_the_main_thread(p.as_mut());
    p.prepare(48_000.0, 64, 2);
    let mut ed = p.editor().expect("editor handle");
    assert!(!ed.is_open());
    editor_text_before_any_edit(ed.as_mut());
    ed.open().expect("open on the main thread");
    assert!(ed.is_open());
    ed.open().expect("opening again just raises it");
    // The fixture "edits" the gain in its GUI; the edit arrives as an output event of the next
    // block and is reported (in SoundCraft units) by idle.
    let io = block(&mut p);
    assert!((io[0][10] - 0.25).abs() < 1e-6, "{}", io[0][10]);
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
    ed.open().expect("reopen");
    let before = destroyed();
    drop(p);
    assert_eq!(destroyed(), before + 1, "the plugin was not destroyed");
    assert!(!ed.is_open());
    assert_eq!(ed.param("7"), None, "the plugin is gone");
    assert_eq!(ed.value_from_text("3", "b"), None, "the plugin is gone");
    assert!(ed.open().is_err());
    assert!(ed.idle().is_empty());
    ed.close();
    #[cfg(windows)]
    a_dropped_plugin_leaves_no_message_behind();
    // #901: a plugin dropped on another thread with its editor open (an audio callback dropped
    // by the device's thread) does not destroy the editor there, clap.gui being main-thread only,
    // nor the plugin under it (the fixture aborts if it is). On macOS the main queue takes the
    // whole teardown (GUI, then plugin) to the main thread; elsewhere, with no host window to
    // reach the main thread through (a floating editor), it warns and leaks both.
    let mut p = soundcraft_clap_host::create(GAIN).expect("fixture");
    p.prepare(48_000.0, 64, 2);
    let mut ed = p.editor().expect("editor handle");
    ed.open().expect("open on the main thread");
    let before = destroyed();
    std::thread::Builder::new().name("audio".into()).spawn(move || drop(p)).expect("spawn").join().expect("no panic");
    assert_eq!(destroyed(), before, "the plugin was destroyed off the main thread");
    let left = "clap: editor still open while its plugin is dropped off the main thread; leaking the plugin rather than destroying it under its GUI";
    #[cfg(target_os = "macos")]
    {
        // The main queue runs when the run loop does; the fixture aborts if the plugin goes
        // before its GUI.
        objc_pool(|| {
            objc2_foundation::NSRunLoop::currentRunLoop().runUntilDate(&objc2_foundation::NSDate::dateWithTimeIntervalSinceNow(0.2));
        });
        assert!(!WARNINGS.lock().unwrap().iter().any(|w| w == left), "leaked: {:?}", WARNINGS.lock().unwrap());
        // The teardown ran, not just went somewhere: the plugin is gone (its GUI first, or the
        // fixture aborts).
        assert_eq!(destroyed(), before + 1, "the teardown never ran on the main thread");
    }
    #[cfg(not(target_os = "macos"))]
    {
        assert!(WARNINGS.lock().unwrap().iter().any(|w| w == left), "{:?}", WARNINGS.lock().unwrap());
        assert_eq!(destroyed(), before, "a leaked plugin was destroyed");
    }
    assert!(!ed.is_open());
    assert!(ed.open().is_err());
    embedded();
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

/// The visible host window of the embedded fixture, its content size and its child view's size.
#[cfg(target_os = "macos")]
fn host_window() -> Option<(objc2::rc::Retained<objc2_app_kit::NSWindow>, (f64, f64), (f64, f64))> {
    let mtm = objc2::MainThreadMarker::new().expect("main thread");
    let w = objc2_app_kit::NSApplication::sharedApplication(mtm)
        .windows()
        .iter()
        .find(|w| w.isVisible() && w.title().to_string() == "Fixture Embedded")?;
    let content = w.contentView()?;
    let child = content.subviews().firstObject()?;
    let (c, v) = (content.frame().size, child.frame().size);
    Some((w, (c.width, c.height), (v.width, v.height)))
}

/// Whether any window of the embedded fixture is on screen, with or without the plugin's view
/// (an empty host window left behind counts).
#[cfg(target_os = "macos")]
fn fixture_window_shown() -> bool {
    let mtm = objc2::MainThreadMarker::new().expect("main thread");
    objc2_app_kit::NSApplication::sharedApplication(mtm).windows().iter().any(|w| w.isVisible() && w.title().to_string() == "Fixture Embedded")
}

/// Real windows can be opened: not opted out, and (macOS) a screen to put them on.
fn gui_available() -> bool {
    let skipped = std::env::var_os("SOUNDCRAFT_SKIP_GUI_TESTS").is_some_and(|v| !v.is_empty() && v != "0");
    #[cfg(target_os = "macos")]
    {
        let mtm = objc2::MainThreadMarker::new().expect("main thread");
        !skipped && objc2_app_kit::NSScreen::mainScreen(mtm).is_some()
    }
    #[cfg(not(target_os = "macos"))]
    !skipped
}

/// An embedded-only CLAP editor (no floating window): hosted in a window of ours on macOS and
/// Windows. (X11 hosts it too, but needs an X server; it is not exercised here.)
fn embedded() {
    let mut p = soundcraft_clap_host::create(EMBEDDED).expect("embedded fixture");
    p.prepare(48_000.0, 64, 2);
    let mut ed = p.editor().expect("editor handle");
    if !cfg!(any(target_os = "macos", windows)) {
        return;
    }
    if !gui_available() {
        println!("editor_main_thread: no GUI session; embedded editor windows skipped");
        return;
    }
    objc_pool(|| {
        ed.open().expect("embedded editor opens");
        assert!(ed.is_open());
        #[cfg(target_os = "macos")]
        {
            use objc2_app_kit::NSWindowStyleMask;
            use objc2_foundation::NSSize;
            let (w, content, child) = host_window().expect("host window with the plugin's view");
            assert_eq!((content, child), ((400.0, 300.0), (400.0, 300.0)), "sized by get_size");
            assert!(w.styleMask().contains(NSWindowStyleMask::Resizable), "can_resize gives a resize handle");
            // The fixture's `show` asked for 300×200 (`request_resize`): applied by idle.
            let io = block(&mut p);
            assert!((io[0][10] - 0.25).abs() < 1e-6);
            assert_eq!(ed.idle(), vec![("7".to_string(), 0.25)]);
            let (_, content, child) = host_window().expect("still open");
            assert_eq!((content, child), ((300.0, 200.0), (300.0, 200.0)), "request_resize applied");
            // A user resize is negotiated: adjust_size clamps it, the window follows, set_size
            // resizes the plugin's view.
            w.setContentSize(NSSize::new(1000.0, 1000.0));
            let (_, content, child) = host_window().expect("still open");
            assert_eq!((content, child), ((800.0, 600.0), (800.0, 600.0)), "user resize adjusted");
            // Hidden (as AppKit does when the app deactivates) is not closed.
            w.orderOut(None);
            assert!(ed.idle().is_empty());
            assert!(ed.is_open(), "a hidden editor stays open");
            ed.open().expect("raise");
            assert!(host_window().is_some(), "raised again");
            // The user closes the window: the editor notices and frees the GUI in idle.
            w.performClose(None);
            assert!(!ed.is_open());
            assert!(ed.idle().is_empty());
            assert!(!fixture_window_shown(), "a closed editor's window is still on screen");
            // Closed by the user and reopened before the next idle: a fresh editor, not the
            // closed window brought back (and then freed by idle).
            ed.open().expect("reopen");
            let (w, _, _) = host_window().expect("reopened");
            w.performClose(None);
            assert!(!ed.is_open());
            ed.open().expect("reopen before idle");
            assert!(ed.idle().is_empty());
            assert!(ed.is_open(), "the reopened editor survives idle");
            assert!(host_window().is_some());
        }
        ed.close();
        assert!(!ed.is_open());
        // Reopen, then drop the instance with the editor open: the GUI goes first (the fixture
        // asserts that), and the window with it.
        ed.open().expect("reopen");
        assert!(ed.is_open());
        drop(p);
        assert!(!ed.is_open());
        #[cfg(target_os = "macos")]
        assert!(!fixture_window_shown(), "the host window closed with the instance");
        assert!(ed.open().is_err());
        // Dropped off the main thread with the editor open (an audio callback dropped by the
        // device's thread): nothing is torn down there (clap.gui is main-thread only); the main
        // thread destroys the GUI, closes the window, then destroys the plugin (the fixture aborts
        // if the plugin goes first). (Windows: unit tests in `ffi/instance.rs`.)
        #[cfg(target_os = "macos")]
        {
            let mut p = soundcraft_clap_host::create(EMBEDDED).expect("embedded fixture");
            p.prepare(48_000.0, 64, 2);
            let mut ed = p.editor().expect("editor handle");
            ed.open().expect("embedded editor opens");
            std::thread::Builder::new().name("audio".into()).spawn(move || drop(p)).expect("spawn").join().expect("no panic");
            assert!(!ed.is_open());
            // The main queue runs when the run loop does.
            objc2_foundation::NSRunLoop::currentRunLoop().runUntilDate(&objc2_foundation::NSDate::dateWithTimeIntervalSinceNow(0.2));
            assert!(!fixture_window_shown(), "the host window outlived an instance dropped off the main thread");
            // The fixture's height comes from its environment, so this part has a process of its own.
            let exe = std::env::current_exe().expect("test binary");
            let status = std::process::Command::new(exe).env("FIXTURE_HEIGHT", "5000").status().expect("run");
            assert!(status.success(), "an editor taller than the screen: {status}");
        }
    });
}

/// macOS shortens a resizable window that doesn't fit its screen: the plugin's view takes the size
/// the window got, both when it opens and after a `request_resize`, or its top is out of reach.
#[cfg(target_os = "macos")]
fn editor_taller_than_the_screen() {
    let mut p = soundcraft_clap_host::create(EMBEDDED).expect("embedded fixture");
    let mut ed = p.editor().expect("editor handle");
    ed.open().expect("embedded editor opens");
    let (_, content, child) = host_window().expect("open");
    assert!(content.1 < 4900.0, "this screen is too tall for the test");
    assert_eq!(content, child, "opened: the plugin's view is not the size of its window");
    // The fixture's `show` asked for another height, still taller than the screen.
    ed.idle();
    let (_, content, child) = host_window().expect("still open");
    assert!(content.1 < 4900.0, "this screen is too tall for the test");
    assert_eq!(content, child, "after its request_resize, the plugin's view is not the size of its window");
}

/// Runs `f` inside an autorelease pool (the app's event loop provides one; this test has none).
#[cfg(target_os = "macos")]
fn objc_pool(f: impl FnOnce()) {
    objc2::rc::autoreleasepool(|_| f());
}

#[cfg(not(target_os = "macos"))]
fn objc_pool(f: impl FnOnce()) {
    f();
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
