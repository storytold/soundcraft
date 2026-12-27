//! VST3 editors on the process main thread (`harness = false`: the standard harness never runs
//! tests there). Opening a real window would flash on screen, so this only checks what the
//! main thread changes without one: the view probe and the parameter round trip through the
//! controller. On macOS one real window opens briefly to check that a hidden editor (as AppKit
//! hides it while the app is inactive) stays open and a closed one doesn't; set
//! `SOUNDCRAFT_SKIP_GUI_TESTS=1` to skip that (it is skipped anyway without a screen). The window
//! is otherwise exercised manually (see `installed_plugins_smoke`).

mod common;

fn main() {
    soundcraft_vst3_host::register_ui_thread();
    // nextest lists custom-harness tests with `--list`; each binary here is one test.
    if std::env::args().any(|a| a == "--list") {
        println!("editor_main_thread: test");
        return;
    }
    let dir = common::fixture_dir();
    let gain = soundcraft_vst3_host::scan_paths(&[dir.to_path_buf()]).into_iter().find(|d| d.name == "Fixture Gain").expect("fixture").id;
    choice_labels_off_the_main_thread_are_replaced(&gain);
    let mut p = soundcraft_vst3_host::instantiate_plugin(&gain).expect("instantiate");
    the_view_is_probed_and_resizes_within_its_constraints(&mut p);
    let mut ed = soundcraft_dsp::Plugin::editor(&mut p).expect("editor handle");
    assert!(!ed.is_open());
    assert_eq!(ed.idle().len(), 1, "the fixture's setup edit");
    // Session → editor: the controller follows (seen through the component handler round trip
    // below and through the editor's own value).
    ed.set_param("7", 1.5);
    ed.set_param("nope", 1.0);
    assert!(ed.idle().is_empty(), "set_param is not reported back as an edit");
    // #599: an identity-mapped (JUCE-style) parameter shows the plugin's own text, verbatim, with
    // its units appended once; correctly mapped parameters and choices keep SoundCraft's format.
    assert_eq!(ed.value_text("13", 0.375).as_deref(), Some("\u{2212}6.0 dB"));
    assert_eq!(ed.value_text("13", 1.0).as_deref(), Some("24.0 dB"));
    assert_eq!(ed.value_text("14", 0.25).as_deref(), Some("3.0 dB"), "units already in the text");
    assert_eq!(ed.value_text("7", 1.5), None);
    assert_eq!(ed.value_text("3", 1.0), None);
    assert_eq!(ed.value_text("nope", 0.5), None);
    assert!((soundcraft_dsp::Plugin::value_from_text(&mut p, "13", "-6.0 dB").unwrap_or(-1.0) - 0.375).abs() < 1e-6);
    assert_eq!(soundcraft_dsp::Plugin::value_from_text(&mut p, "13", "bad"), None);
    // The fixture's text for "Level" has no unit, and its parser does not strip "dB". The host
    // appends the unit on the way out and takes that one suffix back off on the way in.
    let shown = soundcraft_dsp::Plugin::value_text(&mut p, "13", 0.375).expect("level text");
    assert_eq!(shown, "\u{2212}6.0 dB");
    let back = soundcraft_dsp::Plugin::value_from_text(&mut p, "13", &shown).expect("round trip");
    assert!((back - 0.375).abs() < 1e-6, "{shown} -> {back}");
    assert_eq!(soundcraft_dsp::Plugin::value_from_text(&mut p, "13", &"x".repeat(257)), None, "over 256 scalars is refused before the plugin parse");
    assert_eq!(ed.value_from_text("13", &"x".repeat(257)), None, "over 256 scalars is refused before the editor parse");
    // The editor handle parses every mapping (not only the identity display) and reads the live
    // value, on the main thread, through the same controller. It strips one appended unit too.
    assert!((ed.value_from_text("13", "-6.0 dB").unwrap_or(-1.0) - 0.375).abs() < 1e-6);
    let editor_back = ed.value_from_text("13", &shown).expect("editor round trip");
    assert!((editor_back - back).abs() < 1e-6, "{shown} -> {editor_back}");
    assert_eq!(ed.value_from_text("13", "bad"), None);
    assert!((ed.param("7").unwrap_or(-1.0) - 1.5).abs() < 1e-6);
    #[cfg(target_os = "macos")]
    hidden_is_not_closed(&mut *ed);
    drop(p);
    assert_eq!(ed.value_text("13", 0.375), None, "the plugin is gone");
    assert_eq!(ed.param("7"), None, "the plugin is gone");
    assert_eq!(ed.value_from_text("13", "-6.0 dB"), None, "the plugin is gone");
    assert!(!ed.is_open());
    assert!(ed.open().is_err(), "the plugin is gone");
    a_playing_plugins_unannounced_latency_is_followed(&gain);
    a_plugin_without_a_controller_has_a_handle_but_no_window(dir);
    // Before the first frame: it goes where it is dropped, as in a program without a window.
    #[cfg(windows)]
    a_plugin_that_goes_leaves_no_message_behind(&gain, false);
    a_plugin_dropped_here_waits_for_its_messages(&gain);
    a_waiting_copy_makes_room_for_a_new_one(&gain);
    stems_do_not_keep_every_copy(&gain);
    a_plugin_made_on_another_thread_is_destroyed_there(&gain);
    #[cfg(windows)]
    a_plugin_that_goes_leaves_no_message_behind(&gain, true);
    // Stays last: it shuts the host down, and no plugin starts after that.
    a_plugin_dropped_on_another_thread_goes_on_this_one(&gain);
    println!("editor_main_thread: ok");
}

/// The fixture posts to a window its objects share, when it starts and when it stops. None of it may
/// arrive for an object that is gone, also when the component or the controller fails to start.
/// With `frames` a dropped plugin first waits two of them, and stops (and posts) only then.
#[cfg(windows)]
#[allow(unsafe_code)] // this thread's own message queue
fn a_plugin_that_goes_leaves_no_message_behind(gain: &str, frames: bool) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{DispatchMessageW, MSG, PM_REMOVE, PeekMessageW};
    for (mode, starts, posted) in [(1, true, 3), (3, true, 3), (2, false, 1)] {
        common::set_fixture_messages(mode);
        let p = soundcraft_vst3_host::instantiate_plugin(gain);
        assert_eq!(p.is_ok(), starts, "mode {mode}");
        if let Ok(mut p) = p {
            soundcraft_dsp::Plugin::prepare(&mut p, 48_000.0, 64, 2);
        }
        if frames {
            soundcraft_vst3_host::release_dropped();
            soundcraft_vst3_host::release_dropped();
        }
        common::set_fixture_messages(0);
        // SAFETY: all zeros is a valid `MSG`, and `msg` is writable. Only this thread's messages are taken.
        unsafe {
            let mut msg: MSG = std::mem::zeroed();
            while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                DispatchMessageW(&msg);
            }
        }
        let (all, late) = common::take_fixture_messages();
        assert!(all >= posted, "mode {mode}: {all} messages");
        assert_eq!(late, 0, "mode {mode}: messages for an object that is gone");
    }
    // One that failed to start is not tried again until its file is read again.
    let file = soundcraft_vst3_host::cached().into_iter().flatten().find(|d| d.id == gain).expect("fixture").path;
    soundcraft_vst3_host::rescan_file(&file).expect("read again");
}

/// Another thread lets go of a playing plugin (the audio device's thread, of its callback). Its
/// handles find it gone at once, but it waits for the UI thread to stop and terminate it.
fn a_plugin_dropped_on_another_thread_goes_on_this_one(gain: &str) {
    use soundcraft_dsp::Plugin as _;
    let end = |calls: Vec<String>| calls.iter().any(|c| c == "setActive(false)");

    // A bounded release takes only some of a queue, so a session with many instances does not
    // spend one UI turn terminating all of them.
    soundcraft_vst3_host::release_dropped();
    let waiting: Vec<_> = (0..2).map(|_| soundcraft_vst3_host::instantiate_plugin(gain).expect("instantiate")).collect();
    for p in waiting {
        std::thread::spawn(move || drop(p)).join().expect("no panic");
    }
    let first = soundcraft_vst3_host::release_dropped_within(std::time::Duration::ZERO);
    assert!(first > 0, "one ready instance at a time with no frame budget");
    let second = soundcraft_vst3_host::release_dropped_within(std::time::Duration::ZERO);
    assert!(second < first, "the bounded release makes progress: {first} -> {second}");
    soundcraft_vst3_host::release_dropped();

    for at_exit in [false, true] {
        let mut p = soundcraft_vst3_host::instantiate_plugin(gain).expect("instantiate");
        p.prepare(48_000.0, 64, 2);
        p.process(&mut [vec![0.5; 64], vec![0.5; 64]], 64);
        let mut ed = p.editor().expect("editor handle");
        common::take_fixture_calls();
        let there = std::thread::spawn(move || {
            drop(p);
            soundcraft_vst3_host::release_dropped();
            common::take_fixture_calls()
        });
        let there = there.join().expect("no panic");
        assert!(there.is_empty(), "stopped on another thread: {there:?}");
        assert_eq!(ed.param("7"), None, "the plugin is gone");
        assert!(ed.open().is_err(), "the plugin is gone");
        assert!(!end(common::take_fixture_calls()), "it waits for the UI thread to come by");
        if at_exit {
            soundcraft_vst3_host::shutdown();
        } else {
            soundcraft_vst3_host::release_dropped();
            assert!(!end(common::take_fixture_calls()), "what it posted just before is delivered first");
            soundcraft_vst3_host::release_dropped();
        }
        assert!(end(common::take_fixture_calls()), "stopped here, at exit: {at_exit}");
    }
}

/// A bounce makes, plays and drops its own copies within one frame. A plugin can post messages to a window of its own
/// meanwhile, which are delivered between that frame and the next one: until then the copy must stay.
fn a_plugin_dropped_here_waits_for_its_messages(gain: &str) {
    use soundcraft_dsp::Plugin as _;
    let ended = || common::take_fixture_calls().iter().any(|c| c == "setActive(false)");
    let used = || {
        let mut p = soundcraft_vst3_host::instantiate_plugin(gain).expect("instantiate");
        p.prepare(48_000.0, 64, 2);
        p.process(&mut [vec![0.5; 64], vec![0.5; 64]], 64);
        let ed = p.editor().expect("editor handle");
        common::take_fixture_calls();
        drop(p);
        ed
    };
    soundcraft_vst3_host::release_dropped();
    let ed = used();
    assert_eq!(ed.param("7"), None, "its handles find it gone at once");
    assert!(!ended(), "dropped in the middle of a frame");
    soundcraft_vst3_host::release_dropped();
    assert!(!ended(), "still the same frame: no message was delivered yet");
    soundcraft_vst3_host::release_dropped();
    assert!(ended(), "the next frame");
}

/// Some plugins allow only one copy of themselves. The one a bounce just used still waits for its messages when the next
/// is made: here it goes for the new one, and on another thread, which can't end it, the refusal isn't remembered.
fn a_waiting_copy_makes_room_for_a_new_one(gain: &str) {
    let make = || soundcraft_vst3_host::instantiate_plugin(gain).map_err(|e| e.to_string());
    soundcraft_vst3_host::release_dropped();
    common::set_fixture_one_copy(true);
    drop(make().expect("the only copy"));
    std::thread::scope(|s| s.spawn(|| assert!(make().is_err(), "one still waits, and can't be ended there")).join().expect("no panic"));
    drop(make().expect("the waiting copy made room"));
    soundcraft_vst3_host::release_dropped();
    soundcraft_vst3_host::release_dropped();
    common::set_fixture_one_copy(false);
}

/// Stems make every plugin again for each stem, all within one frame: the copies don't all pile up until it ends.
fn stems_do_not_keep_every_copy(gain: &str) {
    use soundcraft_dsp::Plugin as _;
    let (mut made, mut ended) = (0, 0);
    while ended == 0 && made < 2_000 {
        let mut p = soundcraft_vst3_host::instantiate_plugin(gain).expect("instantiate");
        p.prepare(48_000.0, 64, 2);
        common::take_fixture_calls();
        drop(p);
        made += 1;
        ended += common::take_fixture_calls().iter().filter(|c| *c == "setActive(false)").count();
    }
    assert!(ended > 0, "{made} copies wait in one frame");
    soundcraft_vst3_host::release_dropped();
    soundcraft_vst3_host::release_dropped();
}

/// A copy made off the UI thread is tied to that creating thread too. The UI thread's rounds
/// still say when its messages are past; only its own thread may then terminate it.
fn a_plugin_made_on_another_thread_is_destroyed_there(gain: &str) {
    use soundcraft_dsp::Plugin as _;
    // Be past the first round even when this harness's order changes.
    soundcraft_vst3_host::release_dropped();
    let (waiting_tx, waiting_rx) = std::sync::mpsc::channel();
    let (pump_tx, pump_rx) = std::sync::mpsc::channel();
    let ended = std::thread::scope(|s| {
        let worker = s.spawn(move || {
            let mut p = soundcraft_vst3_host::instantiate_plugin(gain).expect("instantiate");
            p.prepare(48_000.0, 64, 2);
            common::take_fixture_calls();
            drop(p);
            soundcraft_vst3_host::release_dropped();
            let early = common::take_fixture_calls().iter().any(|c| c == "setActive(false)");
            waiting_tx.send(early).expect("report");
            pump_rx.recv().expect("pump signal");
            soundcraft_vst3_host::release_dropped();
            common::take_fixture_calls().iter().any(|c| c == "setActive(false)")
        });
        assert!(!waiting_rx.recv().expect("worker report"), "the message rounds still govern when it ends");
        soundcraft_vst3_host::release_dropped();
        soundcraft_vst3_host::release_dropped();
        pump_tx.send(()).expect("pump signal");
        worker.join().expect("no panic")
    });
    assert!(ended, "destroyed on its creating thread");
}

/// The view's size is probed without a window, and a resize is negotiated with the view.
fn the_view_is_probed_and_resizes_within_its_constraints(p: &mut soundcraft_vst3_host::Vst3Plugin) {
    // Editor windows are hosted on macOS, Windows and X11 (Linux, BSDs); elsewhere the probe reports "unsupported".
    if cfg!(any(target_os = "macos", windows, unix)) {
        assert_eq!(p.editor_size(), Ok((320, 240)));
    } else {
        assert!(p.editor_size().is_err());
    }
    // A resizable view: user resizes of the host window are negotiated with the view.
    assert_eq!(p.editor_resize(640, 480), Ok(Some((640, 480))), "a size the view accepts stands");
    assert_eq!(p.editor_resize(50, 2000), Ok(Some((200, 900))), "checkSizeConstraint clamps the request");
}

/// The fixture's latency depends on its mode, and it never says so. While another thread plays it,
/// `idle` finds the new one.
fn a_playing_plugins_unannounced_latency_is_followed(gain: &str) {
    let mut p = soundcraft_vst3_host::create(gain).expect("instantiate");
    p.prepare(48_000.0, 64, 2);
    let mut ed = p.editor().expect("editor handle");
    let before = p.latency();
    assert!(p.set_param("3", 2.0), "mode C takes longer");
    let after = std::thread::scope(|s| {
        let audio = s.spawn(|| {
            let mut io = vec![vec![0.5f32; 64]; 2];
            let give_up = std::time::Instant::now() + std::time::Duration::from_secs(20);
            while p.latency() == before && std::time::Instant::now() < give_up {
                p.process(&mut io, 64);
                std::thread::yield_now();
            }
            p.latency()
        });
        while !audio.is_finished() {
            ed.idle();
            std::thread::yield_now();
        }
        audio.join().expect("audio thread")
    });
    assert!(after > before, "the playing plugin's latency went from {before} to {after}");
    drop(p);
    ed.idle();
}

/// Its handle is there for the latency only.
fn a_plugin_without_a_controller_has_a_handle_but_no_window(dir: &std::path::Path) {
    let echo = soundcraft_vst3_host::scan_paths(&[dir.to_path_buf()]).into_iter().find(|d| d.name == "Fixture Echo").expect("fixture").id;
    let mut p = soundcraft_vst3_host::create(&echo).expect("instantiate");
    let mut ed = p.editor().expect("handle");
    assert!(!ed.has_window());
    assert!(ed.open().is_err());
}

/// The first introspection runs off the main thread, where the controller's text cannot be read:
/// its choice labels are step numbers, and that info must not stay cached. The main thread, and
/// every thread after it, gets the plugin's own labels.
fn choice_labels_off_the_main_thread_are_replaced(gain: &str) {
    let mode_labels = || soundcraft_vst3_host::plugin_info(gain).expect("info").param("3").expect("mode").choices.to_vec();
    let off_main = std::thread::scope(|s| s.spawn(mode_labels).join().expect("off-main lookup"));
    if cfg!(any(target_os = "macos", windows, unix)) {
        assert_eq!(off_main, ["0", "1", "2"], "off the main thread the labels cannot be read");
    }
    assert_eq!(mode_labels(), ["A", "B", "C"], "the main thread reads the plugin's choice text");
    let again = std::thread::scope(|s| s.spawn(mode_labels).join().expect("off-main lookup"));
    assert_eq!(again, ["A", "B", "C"], "once read on the main thread, every thread gets the real labels");
}

/// Hiding the window (AppKit does when the app deactivates) keeps the editor; the user closing it
/// frees it.
#[cfg(target_os = "macos")]
fn hidden_is_not_closed(ed: &mut dyn soundcraft_dsp::PluginEditor) {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSScreen};
    if std::env::var_os("SOUNDCRAFT_SKIP_GUI_TESTS").is_some_and(|v| !v.is_empty() && v != "0") {
        return;
    }
    let mtm = MainThreadMarker::new().expect("main thread");
    if NSScreen::mainScreen(mtm).is_none() {
        println!("editor_main_thread: no screen; window checks skipped");
        return;
    }
    objc2::rc::autoreleasepool(|_| {
        // By title only: this process may never be the active app, and AppKit then keeps the window hidden.
        let window = || NSApplication::sharedApplication(mtm).windows().iter().find(|w| w.title().to_string() == "Fixture Gain");
        ed.open().expect("open");
        let w = window().expect("the editor window");
        w.orderOut(None);
        let _ = ed.idle();
        assert!(ed.is_open(), "a hidden editor stays open");
        ed.open().expect("raise");
        assert!(ed.is_open(), "raised");
        w.performClose(None);
        assert!(!ed.is_open(), "closed by the user");
        let _ = ed.idle();
        assert!(!w.isVisible());
        ed.open().expect("reopen");
        assert!(ed.is_open());
        ed.close();
        assert!(!ed.is_open());
    });
}
