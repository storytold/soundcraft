//! Plugin editors must be driven from the process main thread, which the standard test harness
//! never uses, so this test binary has its own `main` (`harness = false`). The gain fixture's
//! floating GUI is window-less; the embedded fixture's GUI lives in a real host window (macOS and
//! Windows), which briefly appears on screen. Set `SOUNDCRAFT_SKIP_GUI_TESTS=1` to skip that part
//! (it is skipped anyway on macOS without a screen, e.g. outside a login session).

mod common;

use soundcraft_dsp::Plugin;
use soundcraft_dsp::plugin_activity::{self, Action, Note};
use std::path::Path;
use std::sync::Mutex;

const GAIN: &str = "clap:org.soundcraft.test.gain";
const EMBEDDED: &str = "clap:org.soundcraft.test.embedded";

/// Runs one 64-frame stereo block of ones through `p` and returns the output.
fn block(p: &mut Box<dyn Plugin>) -> Vec<Vec<f32>> {
    let mut io = vec![vec![1.0f32; 64]; 2];
    p.process(&mut io, 64);
    io
}

/// What the host and the fixture logged, to tell which way they went.
static LOG: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn logged(part: &str) -> bool {
    LOG.lock().unwrap().iter().any(|l| l.contains(part))
}

struct Logger;

impl log::Log for Logger {
    fn enabled(&self, m: &log::Metadata) -> bool {
        m.level() <= log::Level::Debug
    }
    fn log(&self, r: &log::Record) {
        if self.enabled(r.metadata()) {
            LOG.lock().unwrap().push(r.args().to_string());
        }
    }
    fn flush(&self) {}
}

/// `(process calls, params.flush calls)` of every gain fixture so far in this process, as the
/// fixture publishes them (it shares our process, so the file is named after our pid, in the
/// folder `common::fixture_dir` made for the fixture build).
fn counters() -> (u64, u64) {
    let path = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("clap-fixture-counters").join(std::process::id().to_string());
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let mut it = text.split_whitespace().map(|w| w.parse::<u64>().expect("counter"));
    (it.next().unwrap_or(0), it.next().unwrap_or(0))
}

/// A prepared gain fixture (48 kHz, 64 frames, 2 channels) and its editor handle, not yet opened.
fn gain_with_editor() -> (Box<dyn Plugin>, Box<dyn soundcraft_dsp::PluginEditor>) {
    let mut p = soundcraft_clap_host::create(GAIN).expect("fixture");
    p.prepare(48_000.0, 64, 2);
    let ed = p.editor().expect("editor handle");
    (p, ed)
}

/// An edit made in the plugin's editor while the transport is stopped (no `process`) reaches the
/// UI through `Plugin::flush`: the fixture asks for `params.request_flush` from `gui.show`.
fn gui_edit_applies_without_process() {
    let (p0, f0) = counters();
    let (mut p, mut ed) = gain_with_editor();
    ed.open().expect("open");
    p.flush();
    assert_eq!(ed.idle(), vec![("7".to_string(), 0.25)], "the edit is reported without any process call");
    assert!(ed.idle().is_empty(), "drained");
    let (p1, f1) = counters();
    assert_eq!((p1 - p0, f1 - f0), (0, 1), "one flush, no process");
    ed.close();
}

/// Requests are coalesced, and `flush` does nothing without one.
fn flush_is_coalesced_and_conditional() {
    let (mut p, mut ed) = gain_with_editor();
    let (_, f0) = counters();
    p.flush();
    p.flush();
    assert_eq!(counters().1 - f0, 0, "no request, no flush");
    ed.open().expect("open");
    p.flush();
    p.flush();
    assert_eq!(counters().1 - f0, 1, "one request, one flush");
    assert_eq!(ed.idle().len(), 1);
    // A processed block applies the pending edit itself and clears the request.
    ed.close();
    ed.open().expect("reopen: the fixture edits again and requests a flush");
    let (pc, fc) = counters();
    let _ = block(&mut p);
    p.flush();
    assert_eq!(counters().1 - fc, 0, "process cleared the request");
    assert_eq!(counters().0 - pc, 1);
    assert_eq!(ed.idle(), vec![("7".to_string(), 0.25)]);
    ed.close();
}

/// `clap_host.request_process` alone neither flushes nor processes.
fn request_process_is_ignored() {
    let (mut p, _ed) = gain_with_editor();
    let (p0, f0) = counters();
    p.reset(); // the fixture calls request_process from `reset`
    p.flush();
    p.flush();
    assert_eq!(counters(), (p0, f0));
}

/// A request made before `prepare` survives activation: the pending edit reaches `idle` through
/// the first flush, without `process`. After a processed block (the plugin is then in the
/// processing state) a flush leaves that state first (the fixture asserts `params.flush` never
/// runs while processing).
fn flush_guards() {
    let (p0, f0) = counters();
    let mut p = soundcraft_clap_host::create(GAIN).expect("fixture");
    let mut ed = p.editor().expect("editor handle");
    ed.open().expect("open: requests a flush");
    p.prepare(48_000.0, 64, 2);
    p.flush();
    assert_eq!(counters(), (p0, f0 + 1), "the request survived prepare: one flush, no process");
    assert_eq!(ed.idle(), vec![("7".to_string(), 0.25)], "the pending edit got through");
    ed.close();
    let mut ed = p.editor().expect("editor handle");
    ed.open().expect("open");
    let _ = block(&mut p);
    ed.close();
    ed.open().expect("reopen: requests a flush again");
    p.flush();
    assert_eq!(counters().1 - f0, 2, "flushed after a processed block, outside the processing state");
    let _ = block(&mut p);
    assert_eq!(counters().0 - p0, 2, "processing restarts on the next block");
    ed.close();
}

/// Smoke test: the main thread opens, services and closes the editor a fixed number of times while
/// the audio thread alternates blocks and flushes until told to stop. (Overlap is impossible by
/// type, `&mut self`; the fixture still asserts it.) The editor is opened before the audio thread
/// starts, so its first block reports the pending edit; the main thread waits for that block (and
/// the flush after it) before its first `idle`, so the first `idle` returns that edit
/// deterministically. The audio thread keeps running for the whole churn, so every close/open/idle
/// cycle really overlaps it.
fn editor_alongside_block_and_flush() {
    const CYCLES: u32 = 50;
    let (mut p, mut ed) = gain_with_editor();
    let (p0, _) = counters();
    // Opened before the audio thread starts, so an edit is pending whatever the scheduling: the
    // first block applies it.
    ed.open().expect("open");
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (first_done, first_signal) = std::sync::mpsc::channel();
    let audio = {
        let stop = std::sync::Arc::clone(&stop);
        std::thread::spawn(move || {
            let mut blocks = 0u32;
            while blocks == 0 || !stop.load(std::sync::atomic::Ordering::Acquire) {
                let _ = block(&mut p);
                p.flush();
                if blocks == 0 {
                    first_done.send(()).expect("the main thread is waiting");
                }
                blocks += 1;
            }
            (p, blocks)
        })
    };
    first_signal.recv().expect("the audio thread ran its first block");
    let first = ed.idle();
    assert_eq!(first, vec![("7".to_string(), 0.25)], "the first block's edit reaches the first idle");
    for _ in 0..CYCLES {
        ed.close();
        ed.open().expect("reopen");
        let _ = ed.idle();
    }
    stop.store(true, std::sync::atomic::Ordering::Release);
    let (p, blocks) = audio.join().expect("the fixture saw an overlap or panicked");
    ed.close();
    // No concurrent writer is left, so the counters file reads whole.
    assert!(blocks >= 1);
    assert_eq!(counters().0 - p0, u64::from(blocks), "every block was processed");
    drop(p);
}

/// Custom harness entry point: answers nextest's `--list`, then drives the editor lifecycle on the main
/// thread and runs the flush scenarios above.
fn main() {
    // nextest lists custom-harness tests with `--list`; each binary here is one test.
    if std::env::args().any(|a| a == "--list") {
        println!("editor_main_thread: test");
        return;
    }
    if let Some(dir) = std::env::var_os(CRASH_NOTE_DIR) {
        ends_in_a_callback(Path::new(&dir));
        return;
    }
    if std::env::var_os(UNLISTED).is_some() {
        knows_a_switched_off_plugin_before_any_list();
        return;
    }
    a_crash_in_a_callback_is_named_by_the_next_launch();
    a_switched_off_plugin_is_known_before_anything_read_the_list();
    log::set_logger(&Logger).expect("logger");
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
    // `clap.track-info`: told it changed, the plugin asks for the track's name; the floating
    // editor's title names the track, and both follow a rename (the fixture logs what it gets).
    ed.set_track_name("Kick");
    ed.open().expect("open on the main thread");
    assert!(ed.is_open());
    ed.open().expect("opening again just raises it");
    a_rename_reaches_the_plugin_and_its_window(ed.as_mut());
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
    only_the_main_thread_drives_the_editor(p.as_mut(), ed.as_ref());
    assert_eq!(ed.idle(), vec![("7".to_string(), 0.25)]);
    assert_eq!(ed.gestures(), vec![soundcraft_dsp::ParamGesture { id: "7".into(), value: 0.25, before: Some(1.5), held: false }]);
    assert!((ed.param("7").unwrap_or(-1.0) - 0.25).abs() < 1e-6, "the live value follows the edit");
    assert!(ed.idle().is_empty(), "drained");
    // The fixture asks to be shown from inside its own `show`, and edits the gain each time it is shown.
    block(&mut p);
    assert!(ed.idle().is_empty(), "shown once, not again at every idle");
    assert!(ed.is_open(), "raising it hides it only for a moment, whatever the plugin says from inside `hide`");
    // At full gain the fixture declines to be hidden, which could mean it is hidden already: the click
    // gets a fresh editor, shown once (the fixture refuses a second `show` on the same one).
    p.set_param("7", 2.0);
    block(&mut p);
    ed.open().expect("a fresh editor");
    block(&mut p);
    assert!(ed.is_open());
    assert_eq!(ed.idle(), vec![("7".to_string(), 0.25)], "shown once on the fresh editor");
    p.set_param("7", 0.25);
    block(&mut p);
    // The plugin asks to be hidden, and says so again from inside `hide`. The next click brings it back to stay.
    p.set_param("3", 1.0);
    block(&mut p);
    ed.idle();
    assert!(!ed.is_open(), "hidden, as it asked");
    ed.open().expect("open again");
    ed.idle();
    assert!(ed.is_open(), "the request from inside `hide` was about that hide");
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
    assert!(logged("destroyed on its own thread"), "the plugin was not destroyed");
    assert!(!ed.is_open());
    assert_eq!(ed.param("7"), None, "the plugin is gone");
    assert_eq!(ed.value_from_text("3", "b"), None, "the plugin is gone");
    assert!(ed.open().is_err());
    assert!(ed.idle().is_empty());
    ed.close();
    gui_edit_applies_without_process();
    flush_is_coalesced_and_conditional();
    request_process_is_ignored();
    flush_guards();
    editor_alongside_block_and_flush();
    #[cfg(windows)]
    a_dropped_plugin_leaves_no_message_behind();
    a_plugin_dropped_on_another_thread_goes_on_this_one();
    embedded();
    a_playing_plugin_gets_the_restart_it_asks_for();
    println!("editor_main_thread: ok");
}

/// The open editor was told "Kick": the plugin and the window title get each later name.
fn a_rename_reaches_the_plugin_and_its_window(ed: &mut dyn soundcraft_dsp::PluginEditor) {
    ed.set_track_name("Snare");
    let log = LOG.lock().unwrap().clone();
    let told = log.iter().filter_map(|l| l.strip_prefix("clap plugin: ")).filter(|l| l.starts_with("track name: ") || l.starts_with("title: "));
    assert_eq!(told.collect::<Vec<_>>(), ["track name: Kick", "title: Kick — Fixture Gain", "track name: Snare", "title: Snare — Fixture Gain"]);
    // Both are C strings: a NUL in the track's name must not cut the name or keep the title back.
    ed.set_track_name("To\0m");
    assert!(logged("track name: Tom"), "the name without the NUL");
    assert!(logged("title: Tom — Fixture Gain"), "the title without the NUL");
}

/// #901, #902: another thread lets go of a plugin that has its editor open (the audio device's thread, of
/// its callback). Its handles find it gone at once, but it waits for the main thread to destroy it
/// and its editor: `clap.gui` and `destroy` are main-thread only, and stopping it can leave messages
/// for it there. The fixture asserts that its GUI goes first.
fn a_plugin_dropped_on_another_thread_goes_on_this_one() {
    let drop_elsewhere = |open: bool| {
        LOG.lock().unwrap().clear();
        let mut p = soundcraft_clap_host::create(GAIN).expect("fixture");
        p.prepare(48_000.0, 64, 2);
        block(&mut p);
        let mut ed = p.editor().expect("editor handle");
        if open {
            ed.open().expect("open on the main thread");
        }
        std::thread::Builder::new().name("audio".into()).spawn(move || drop(p)).expect("spawn").join().expect("no panic");
        assert!(!ed.is_open());
        assert_eq!(ed.param("7"), None, "the plugin is gone");
        assert!(ed.idle().is_empty());
        if !open {
            // Asked with its GUI still there, the handle would close that itself, which is the release's job here.
            assert!(ed.open().is_err());
        }
        assert!(!logged("destroyed on"), "it waits for the main thread: {:?}", LOG.lock().unwrap());
        #[cfg(windows)]
        hand_out_messages();
    };
    let gone_here = || {
        assert!(logged("destroyed on its own thread"), "{:?}", LOG.lock().unwrap());
        assert!(!logged("editor still open"), "{:?}", LOG.lock().unwrap());
    };
    for open in [true, false] {
        drop_elsewhere(open);
        std::thread::spawn(soundcraft_clap_host::release_dropped).join().expect("no panic");
        assert!(!logged("destroyed on"), "only the main thread lets go of it");
        soundcraft_clap_host::release_dropped();
        gone_here();
    }
    // The app's exit leaves none behind.
    drop_elsewhere(true);
    soundcraft_clap_host::shutdown();
    gone_here();
    #[cfg(windows)]
    hand_out_messages();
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
        // if the plugin goes first).
        LOG.lock().unwrap().clear();
        let mut p = soundcraft_clap_host::create(EMBEDDED).expect("embedded fixture");
        p.prepare(48_000.0, 64, 2);
        let mut ed = p.editor().expect("editor handle");
        ed.open().expect("embedded editor opens");
        std::thread::Builder::new().name("audio".into()).spawn(move || drop(p)).expect("spawn").join().expect("no panic");
        assert!(!ed.is_open());
        assert!(!logged("destroyed on"), "it waits for the main thread: {:?}", LOG.lock().unwrap());
        soundcraft_clap_host::release_dropped();
        soundcraft_clap_host::release_dropped();
        assert_eq!(LOG.lock().unwrap().iter().filter(|l| l.contains("destroyed on")).count(), 1, "destroyed once");
        assert!(logged("destroyed on its own thread"), "{:?}", LOG.lock().unwrap());
        #[cfg(target_os = "macos")]
        {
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
fn only_the_main_thread_drives_the_editor(p: &mut dyn Plugin, ed: &dyn soundcraft_dsp::PluginEditor) {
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
}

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
fn a_dropped_plugin_leaves_no_message_behind() {
    let _first = soundcraft_clap_host::create(GAIN).expect("fixture");
    let mut copy = soundcraft_clap_host::create(GAIN).expect("fixture");
    copy.prepare(48_000.0, 64, 2);
    drop(copy);
    hand_out_messages();
}

#[cfg(windows)]
#[allow(unsafe_code)] // this thread's own message queue
fn hand_out_messages() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{DispatchMessageW, MSG, PM_REMOVE, PeekMessageW};
    // SAFETY: `PeekMessageW`/`DispatchMessageW` on this thread's own queue; `msg` outlives both.
    unsafe {
        let mut msg: MSG = std::mem::zeroed();
        while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
            DispatchMessageW(&msg);
        }
    }
}

const CRASH_NOTE_DIR: &str = "SOUNDCRAFT_TEST_CRASH_NOTE_DIR";
/// Set for the callbacks an offline render runs; else the ones the app runs once per frame.
const OFFLINE: &str = "SOUNDCRAFT_TEST_CRASH_OFFLINE";

/// The process that crashes: this test binary again. The plugin is loaded, its window never opened.
fn ends_in_a_callback(dir: &Path) {
    common::fixture_dir();
    let mut p = soundcraft_clap_host::create(GAIN).expect("fixture");
    plugin_activity::start(dir).unwrap();
    let mut ed = p.editor().expect("editor handle");
    std::thread::sleep(std::time::Duration::from_millis(20));
    if std::env::var_os(OFFLINE).is_some() {
        p.idle();
    } else {
        ed.idle();
    }
    plugin_activity::finish();
}

fn a_crash_in_a_callback_is_named_by_the_next_launch() {
    let run = |crash: &str, offline: bool| {
        let tmp = Path::new(env!("CARGO_TARGET_TMPDIR"));
        let dir = tmp.join(format!("callback-note-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        if offline {
            command.env(OFFLINE, "1");
        }
        let mut child = command.env(CRASH_NOTE_DIR, &dir).env("CLAP_FIXTURE_CRASH_IN", crash).spawn().unwrap();
        let ended_well = child.wait().unwrap().success();
        // The process that crashes can't remove the fixture it installed.
        let _ = std::fs::remove_dir_all(tmp.join(format!("clap-fixture-install-{}", child.id())));
        let notes = plugin_activity::take_previous(&dir).notes;
        let _ = std::fs::remove_dir_all(&dir);
        (ended_well, notes)
    };
    let named = vec![Note { plugin: "Fixture Gain".into(), format: "CLAP".into(), action: Action::Callback }];
    assert_eq!(run("on_main_thread", false), (false, named.clone()));
    assert_eq!(run("on_main_thread", true), (false, named.clone()));
    if cfg!(all(unix, not(target_os = "macos"))) {
        assert_eq!(run("on_timer", false), (false, named));
    }
    assert_eq!(run("never", false), (true, Vec::new()), "a normal run leaves nothing to report");
}

const UNLISTED: &str = "SOUNDCRAFT_TEST_UNLISTED";

/// In its own process, since the list is kept for the whole run: nothing has asked for it yet.
fn knows_a_switched_off_plugin_before_any_list() {
    assert_eq!(soundcraft_clap_host::held_name(GAIN), None);
    assert!(!soundcraft_clap_host::is_scanned(), "with nothing switched off there is no need to read the plugin files");
    plugin_activity::hold(&[Note { plugin: "Fixture Gain".into(), format: "CLAP".into(), action: Action::Load }]);
    assert_eq!(soundcraft_clap_host::held_name(GAIN).as_deref(), Some("Fixture Gain"));
}

fn a_switched_off_plugin_is_known_before_anything_read_the_list() {
    let exe = std::env::current_exe().unwrap();
    let ran = std::process::Command::new(exe).env(UNLISTED, "1").env("CLAP_PATH", common::fixture_dir()).status().unwrap();
    assert!(ran.success());
}
