//! A plugin's first use is tried in a helper process, and one that crashes there is refused with a reason (`harness = false`: this binary is also its own helper, and what is
//! switched on lasts for the whole process, so each launch of the "app" is a child process).

mod common;

use soundcraft_vst3_host as host;
use std::path::{Path, PathBuf};
use std::process::Command;

fn var(name: &str) -> PathBuf {
    std::env::var_os(name).expect(name).into()
}

/// The processes that made a plugin so far, one entry for each time.
fn made() -> Vec<u32> {
    std::fs::read_to_string(var("PLUGIN_FIXTURE_LOG")).unwrap_or_default().lines().map(|l| l.parse().expect("a process id")).collect()
}

/// Starts as the app does, with the fixture found: the ids of its gain and its synth.
fn start() -> (String, String) {
    // Only the fixture, never the plugins installed here.
    host::set_system_folders(false);
    host::isolated::enable(std::env::current_exe().expect("test binary"), Some(var("CACHE").join("scan.json")));
    host::add_search_dir(&var("FIXTURE_DIR"));
    let id = |name: &str| host::scan().into_iter().find(|d| d.name == name).expect("fixture").id;
    (id("Fixture Gain"), id("Fixture Synth"))
}

fn first_launch() {
    let (gain, synth) = start();
    let app = std::process::id();
    assert!(host::plugin_info(&gain).is_some());
    let by = made();
    assert!(by.len() == 2 && by[0] != app && by[1] == app, "a helper first, then the app ({app}): {by:?}");

    assert_eq!(host::failure_reason(&synth), None, "not tried yet");
    assert!(host::plugin_info(&synth).is_none(), "it crashes when it is made");
    let why = host::failure_reason(&synth).expect("refused with a reason");
    assert!(why.contains("crashed") && why.contains("Fixture"), "{why}");
    let tried = made().len();
    assert!(host::plugin_info(&synth).is_none() && host::instantiate(&synth).is_err());
    assert_eq!(made().len(), tried, "a plugin that crashed isn't tried again on its own");
    let file = host::scan().into_iter().find(|d| d.id == synth).expect("still listed").path;
    host::rescan_file(&file).expect("read again");
    assert!(host::plugin_info(&synth).is_none());
    assert_eq!(made().len(), tried + 1, "but it is after a rescan");

    assert!(host::instantiate(&gain).is_ok());
    assert_eq!(made().last(), Some(&app), "a plugin in use needs no helper");
}

/// Nothing changed since the plugins were tried.
fn next_launch() {
    let (gain, synth) = start();
    // The rescan in the first launch forgot the gain's try, so this launch makes it anew; the one after needs none.
    assert!(host::plugin_info(&gain).is_some());
    let before = made().len();
    assert!(host::plugin_info(&synth).is_none() && host::failure_reason(&synth).is_some());
    assert_eq!(made().len(), before, "still refused, without a helper");
}

fn third_launch() {
    let (gain, _) = start();
    let before = made().len();
    assert!(host::plugin_info(&gain).is_some());
    assert_eq!(made()[before..], [std::process::id()], "no helper for a plugin that worked before");
}

/// Nothing changed but SoundCraft itself.
fn another_build() {
    let (_, synth) = start();
    let before = made().len();
    assert!(host::plugin_info(&synth).is_none());
    assert_eq!(made().len(), before + 1, "a plugin that crashed another build is tried again");
}

fn after_an_update() {
    let (gain, _) = start();
    let before = made().len();
    assert!(host::plugin_info(&gain).is_some());
    assert_eq!(made().len(), before + 2, "a changed plugin is tried again");
}

/// Has the plugins made from now on wait until [`let_go`].
fn hold() {
    let _ = std::fs::remove_file(var("PLUGIN_FIXTURE_GATE"));
}

fn let_go() {
    std::fs::write(var("PLUGIN_FIXTURE_GATE"), "").expect("open the gate");
}

/// A thread that must not stand still, such as the window's, goes on while a plugin is tried, and gets it afterwards.
fn a_window_goes_on() {
    let (gain, synth) = start();
    host::rescan();
    let before = made().len();
    host::set_waiting(false);
    hold();
    assert!(host::plugin_info(&gain).is_none() && host::instantiate(&gain).is_err(), "not there yet");
    assert!(host::trying(&gain) && host::tries() == (1, 0));
    assert_eq!(host::failure_reason(&gain), None, "it didn't fail");
    // A bounce started meanwhile waits for that same try.
    let id = gain.clone();
    let bounce = std::thread::spawn(move || host::instantiate(&id).is_ok());
    let_go();
    assert!(bounce.join().expect("the bounce"), "nothing goes out without it");
    assert!(!host::trying(&gain) && host::tries() == (0, 1));
    assert!(host::plugin_info(&gain).is_some(), "and the window has it too");
    let by = made().split_off(before);
    assert_eq!(by.iter().filter(|&&p| p != std::process::id()).count(), 1, "one helper for both: {by:?}");

    hold();
    assert!(host::plugin_info(&synth).is_none() && host::trying(&synth));
    let_go();
    while host::trying(&synth) {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(host::plugin_info(&synth).is_none() && !host::trying(&synth), "it crashed: not tried again on its own");
    assert!(host::failure_reason(&synth).is_some_and(|why| why.contains("crashed")));
    host::rescan();
    hold();
    assert!(host::plugin_info(&synth).is_none() && host::trying(&synth), "but it is after a rescan");
    assert_eq!(host::failure_reason(&synth), None, "and what the last try said is gone");
    let_go();
}

/// A thread that takes turns loads one new plugin in each.
fn a_window_takes_turns() {
    let (gain, synth) = start();
    host::rescan();
    host::set_waiting(false);
    soundcraft_dsp::load_turn::begin();
    assert!(host::plugin_info(&gain).is_none() && host::plugin_info(&synth).is_none());
    while host::trying(&gain) || host::trying(&synth) {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(host::plugin_info(&gain).is_some());
    assert!(host::plugin_info(&synth).is_none() && soundcraft_dsp::load_turn::is_put_off(&synth));
    soundcraft_dsp::load_turn::begin();
    assert!(host::plugin_info(&synth).is_some() && !soundcraft_dsp::load_turn::is_put_off(&synth));
}

/// Has a plugin tried that hangs, until this process is killed.
fn a_plugin_hangs() {
    let (gain, _) = start();
    host::set_waiting(false);
    assert!(host::plugin_info(&gain).is_none() && host::trying(&gain));
    std::thread::sleep(std::time::Duration::from_secs(60));
}

/// Has the plugins scanned while one hangs as it loads, until this process is killed.
fn a_scan_hangs() {
    start();
}

/// The app is killed while a plugin hangs in a helper (`hangs` tells the fixture where): the helper ends too.
fn a_killed_app_leaves_no_helper(case: &str, hangs: &str, dir: &Path, cache: &Path) {
    let beat = cache.join(format!("{case}.beat"));
    let beats = || std::fs::metadata(&beat).map_or(0, |m| m.len());
    // Checks once a second, for half a minute, what the beats have come to.
    let wait_for = |what: &str, done: &dyn Fn(u64, u64) -> bool| {
        let mut before = beats();
        for _ in 0..30 {
            std::thread::sleep(std::time::Duration::from_secs(1));
            let now = beats();
            if done(before, now) {
                return;
            }
            before = now;
        }
        panic!("{what}");
    };
    let mut app = app(case, dir, cache).env(hangs, &beat).spawn().expect("run the child");
    wait_for("the helper gets to where the plugin hangs", &|before, now| now > before);
    app.kill().expect("kill the app");
    let _ = app.wait();
    wait_for("the helper ends with the app", &|before, now| now == before);
}

fn app(case: &str, dir: &Path, cache: &Path) -> Command {
    let mut app = Command::new(std::env::current_exe().expect("test binary"));
    app.arg(case).env("FIXTURE_DIR", dir).env("CACHE", cache).env("PLUGIN_FIXTURE_LOG", cache.join("made.log"));
    if case != "a-window-takes-turns" {
        app.env("PLUGIN_FIXTURE_CRASH", "1");
    }
    if case == "a-window-goes-on" {
        app.env("PLUGIN_FIXTURE_GATE", cache.join("gate"));
    }
    app
}

fn launch(case: &str, dir: &Path, cache: &Path) {
    let out = app(case, dir, cache).output().expect("run the child");
    assert!(out.status.success(), "{case}: {:?}\n{}", out.status, String::from_utf8_lossy(&out.stderr));
}

/// Copies the fixture's folder. This process loaded the original, which Windows then keeps from being changed.
fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).expect("folder");
    for entry in std::fs::read_dir(from).expect("fixture folder").flatten() {
        let (from, to) = (entry.path(), to.join(entry.file_name()));
        if from.is_dir() {
            copy(&from, &to);
        } else {
            std::fs::copy(&from, &to).expect("copy the fixture");
        }
    }
}

/// Has what was kept of the tries look as if another build of the same version had made them.
fn another_builds_tries(cache: &Path) {
    let ours = format!("\"{} ", env!("CARGO_PKG_VERSION"));
    let mut changed = 0;
    for file in std::fs::read_dir(cache).expect("cache").flatten().map(|e| e.path()).filter(|p| p.is_file()) {
        let Ok(text) = std::fs::read_to_string(&file) else { continue };
        changed += text.matches(&ours).count();
        std::fs::write(&file, text.replace(&ours, &format!("{ours}1"))).expect("write the tries");
    }
    assert!(changed > 0, "no try was kept");
}

/// A folder of this test's own, gone with it, also when it fails.
struct Folder(PathBuf);

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Makes the plugin's one file look like a newer one.
fn touch(dir: &Path) {
    let entry = std::fs::read_dir(dir).expect("fixture folder").flatten().next().expect("fixture").path();
    if entry.is_dir() {
        return touch(&entry);
    }
    let later = std::time::SystemTime::now() + std::time::Duration::from_secs(60);
    std::fs::File::options().write(true).open(entry).and_then(|f| f.set_modified(later)).expect("touch the plugin");
}

fn main() {
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    if let Some(code) = host::isolated::worker_main(&args) {
        std::process::exit(code);
    }
    // nextest lists custom-harness tests with `--list`; each binary here is one test.
    if args.iter().any(|a| a == "--list") {
        println!("first_use: test");
        return;
    }
    match args.first().and_then(|a| a.to_str()) {
        Some("first-launch") => first_launch(),
        Some("next-launch") => next_launch(),
        Some("third-launch") => third_launch(),
        Some("another-build") => another_build(),
        Some("after-an-update") => after_an_update(),
        Some("a-window-goes-on") => a_window_goes_on(),
        Some("a-window-takes-turns") => a_window_takes_turns(),
        Some("a-plugin-hangs") => a_plugin_hangs(),
        Some("a-scan-hangs") => a_scan_hangs(),
        _ => {
            let folder = Folder(std::env::temp_dir().join(format!("soundcraft-vst3-first-use-{}", std::process::id())));
            let _ = std::fs::remove_dir_all(&folder.0);
            let cache = folder.0.clone();
            let dir = cache.join("plugins");
            copy(common::fixture_dir(), &dir);
            for case in ["first-launch", "next-launch", "third-launch"] {
                launch(case, &dir, &cache);
            }
            another_builds_tries(&cache);
            launch("another-build", &dir, &cache);
            touch(&dir);
            launch("after-an-update", &dir, &cache);
            launch("a-window-goes-on", &dir, &cache);
            launch("a-window-takes-turns", &dir, &cache);
            touch(&dir);
            a_killed_app_leaves_no_helper("a-plugin-hangs", "PLUGIN_FIXTURE_HANG", &dir, &cache);
            // Without the kept results, the next launch reads the file again.
            let _ = std::fs::remove_file(cache.join("scan.json"));
            a_killed_app_leaves_no_helper("a-scan-hangs", "PLUGIN_FIXTURE_LOAD_HANG", &dir, &cache);
            println!("first_use: ok");
        }
    }
    host::shutdown();
}
