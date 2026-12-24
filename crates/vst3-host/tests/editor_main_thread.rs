//! VST3 editors on the process main thread (`harness = false`: the standard harness never runs
//! tests there). Opening a real window would flash on screen, so this only checks what the
//! main thread changes without one: the view probe and the parameter round trip through the
//! controller. The window itself is exercised manually (see `installed_plugins_smoke`).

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
    drop(p);
    assert_eq!(ed.value_text("13", 0.375), None, "the plugin is gone");
    assert_eq!(ed.param("7"), None, "the plugin is gone");
    assert_eq!(ed.value_from_text("13", "-6.0 dB"), None, "the plugin is gone");
    assert!(!ed.is_open());
    assert!(ed.open().is_err(), "the plugin is gone");
    a_plugin_dropped_here_waits_for_its_messages(&gain);
    a_waiting_copy_makes_room_for_a_new_one(&gain);
    stems_do_not_keep_every_copy(&gain);
    // Last: it shuts the host down.
    a_plugin_dropped_on_another_thread_goes_on_this_one(&gain);
    println!("editor_main_thread: ok");
}

/// Another thread lets go of a playing plugin (the audio device's thread, of its callback). Its
/// handles find it gone at once, but it waits for the UI thread to stop and terminate it.
fn a_plugin_dropped_on_another_thread_goes_on_this_one(gain: &str) {
    use soundcraft_dsp::Plugin as _;
    let end = |calls: Vec<String>| calls.iter().any(|c| c == "setActive(false)");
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
