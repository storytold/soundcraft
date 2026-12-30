//! Audio Unit editors on the process main thread (`harness = false`: the standard harness never
//! runs tests there), against the units Apple ships with macOS. A view only ever lives inside a
//! host window (a Cocoa view outside one can crash the process once its unit is gone), so the
//! size probe puts it in a window that is never shown. One real window opens briefly to check that a
//! hidden editor (as AppKit hides it while the app is inactive) stays open and a closed one doesn't;
//! set `SOUNDCRAFT_SKIP_GUI_TESTS=1` to skip that. Skips (passes) when a unit is missing or there is no graphical session.

#[cfg(target_os = "macos")]
fn main() {
    use soundcraft_dsp::Plugin;

    const DELAY: &str = "au:aufx:dely:appl";
    const REVERB2: &str = "au:aufx:rvb2:appl";

    let all = soundcraft_au_host::scan();
    if ![DELAY, REVERB2].iter().all(|id| all.iter().any(|d| d.id == *id)) {
        eprintln!("editor_main_thread: Apple units missing; skipping");
        return;
    }
    // Windows need a login (Aqua) session; ssh and background jobs run in another one.
    let session =
        std::process::Command::new("launchctl").arg("managername").output().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).ok();
    if session.as_deref() != Some("Aqua") {
        eprintln!("editor_main_thread: no graphical session ({session:?}); skipping");
        return;
    }

    // A unit without a Cocoa view has no editor window: its handle only converts parameter text,
    // and the plugin window keeps the generic sliders.
    let mut reverb = soundcraft_au_host::instantiate_plugin(REVERB2).expect("AUReverb2");
    let mut handle = reverb.editor().expect("parameter handle");
    assert!(!handle.has_window(), "AUReverb2 has no view of its own");
    assert!(handle.open().is_err());
    assert!(reverb.open_editor().is_err());

    let mut p = soundcraft_au_host::instantiate_plugin(DELAY).expect("AUDelay");
    let mut ed = p.editor().expect("AUDelay has a Cocoa view");
    assert!(!ed.is_open());
    // The view is Apple's, so its exact size is not ours to pin.
    let size = p.editor_size().expect("AUDelay's view has a size");
    assert!(size.0 > 0 && size.1 > 0, "{size:?}");
    assert!(!ed.is_open(), "the probe shows no window");
    assert_eq!(p.editor_size(), Ok(size), "probing twice");

    // Views and windows are main-thread only.
    let off_main = std::thread::spawn(move || {
        let r = ed.open();
        (r, ed)
    });
    let (r, mut ed) = off_main.join().expect("thread");
    assert!(r.is_err_and(|e| e.contains("main thread")));
    assert!(!ed.is_open());

    assert!(ed.idle().is_empty());
    ed.set_param("0", 0.25);
    assert!(ed.idle().is_empty(), "set_param is not reported back as an edit");

    hidden_is_not_closed(&mut *ed);

    drop(p);
    assert!(!ed.is_open());
    assert!(ed.open().is_err(), "the plugin is gone");
    assert!(ed.idle().is_empty());
    ed.set_param("0", 0.5);
    ed.close();
    println!("editor_main_thread: ok");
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
        let windows = || NSApplication::sharedApplication(mtm).windows();
        let before = windows();
        ed.open().expect("open");
        // Not by visibility: this process may never be the active app, and AppKit then keeps the window hidden.
        let w = windows().iter().find(|w| !before.containsObject(w)).expect("the editor window");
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

#[cfg(not(target_os = "macos"))]
fn main() {}
