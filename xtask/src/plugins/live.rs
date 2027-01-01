//! The part of the plugin check that needs the app itself: playing a plugin in real time, and
//! opening and closing its own window. Each plugin gets a SoundCraft of its own, driven through its
//! control channel by `soundcraft-cli app`. Nothing is armed or recorded, and the track's fader is
//! all the way down, so nothing is heard.

use super::{Ended, FAILED, Plugin, RATE, Runner, SETTINGS, problem, stop};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// SoundCraft's app, once it has shown that it runs here.
pub struct App {
    exe: PathBuf,
    /// Whether it found a sound device. Without one it plays on a clock of its own.
    pub device: bool,
}

/// What was seen of one plugin in the app.
#[derive(Debug, Default, PartialEq)]
pub struct Seen {
    pub plays: String,
    pub window: String,
}

impl Seen {
    /// The app plays on without a plugin it couldn't load, and only says so when asked for its window.
    fn not_loaded(&mut self) {
        let missing = [" is not loaded", " is not installed"].iter().any(|why| self.window.contains(why));
        if missing && self.plays.starts_with("yes") {
            self.plays = format!("{FAILED}the plugin is not loaded");
        }
    }
}

impl App {
    /// Starts `exe` once without a plugin. An error is why the steps in the app have to be skipped.
    pub fn try_out(r: &Runner, exe: PathBuf, timeout: Duration) -> Result<Self, String> {
        // The app keeps a plugin scan of its own. The command's is the same file, and saves loading every plugin again.
        let (scan, own) = (r.file(SETTINGS).join("cli-plugin-scan"), r.file(SETTINGS).join("plugin-scan"));
        let _ = std::fs::create_dir_all(&own);
        for entry in std::fs::read_dir(scan).into_iter().flatten().flatten() {
            let _ = std::fs::copy(entry.path(), own.join(entry.file_name()));
        }
        // Kept on the version it has, or every start would ask for a newer one.
        std::fs::write(r.file(VERSIONS), json!({"apps": {"soundcraft": {"Pinned": "this one"}}}).to_string()).map_err(|e| e.to_string())?;
        let said = |ended: Ended| match ended {
            Ended::Error(why, _) => why,
            Ended::Crashed(how) => format!("it ended by itself ({how}); it needs a screen to open its window on"),
            Ended::Fine(..) | Ended::TimedOut => "it didn't answer in time; it needs a screen to open its window on".into(),
        };
        let mut app = Running::start(r, &exe, "sound.scraft", timeout).map_err(said)?;
        let device = app.ask("audio.health", &json!({})).map_err(said)?["silent"] == false;
        app.quit().map_err(said)?;
        Ok(Self { exe, device })
    }

    /// Opens the saved `session`, plays it and shows the window of `p`, which is on its first track.
    pub fn check(&self, r: &Runner, p: &Plugin, session: &str) -> Seen {
        let mut seen = self.steps(r, p, session);
        seen.not_loaded();
        seen
    }

    fn steps(&self, r: &Runner, p: &Plugin, session: &str) -> Seen {
        let mut seen = Seen::default();
        let mut app = match Running::start(r, &self.exe, session, r.timeout) {
            Ok(app) => app,
            Err(bad) => {
                seen.plays = problem(&bad, p);
                return seen;
            }
        };
        seen.plays = match app.play() {
            Ok(plays) => plays,
            // It still answers, so the window can be tried.
            Err(bad @ Ended::Error(..)) => problem(&bad, p),
            Err(bad) => {
                seen.plays = problem(&bad, p);
                return seen;
            }
        };
        seen.window = match app.window(p) {
            Ok(window) => window,
            Err(bad) => {
                seen.window = problem(&bad, p);
                return seen;
            }
        };
        if let Err(bad) = app.quit() {
            seen.window = format!("{}; closing SoundCraft: {}", seen.window, problem(&bad, p));
        }
        seen
    }
}

/// The file that says which version the app is kept on, in the run's folder.
const VERSIONS: &str = "versions.json";
/// What the app says of a plugin it took out of the sound (`failed_plugin_status`).
const BROKEN: &str = "put out invalid audio";

/// How long the two seconds may take to play.
const LONGEST: Duration = Duration::from_secs(15);

/// An open SoundCraft, stopped when dropped.
struct Running<'a> {
    r: &'a Runner,
    child: Child,
    port: String,
    token: String,
    timeout: Duration,
    /// When the current step has taken too long.
    until: Instant,
}

impl Drop for Running<'_> {
    fn drop(&mut self) {
        if !matches!(self.child.try_wait(), Ok(Some(_))) {
            stop(&mut self.child);
            let _ = self.child.wait();
        }
    }
}

impl<'a> Running<'a> {
    fn start(r: &'a Runner, exe: &std::path::Path, session: &str, timeout: Duration) -> Result<Self, Ended> {
        let failed = |e: String| Ended::Error(e, vec![]);
        // What an app that was stopped left there would be offered for recovery.
        let _ = std::fs::remove_dir_all(r.file(SETTINGS).join("Autosave"));
        // And its notice about the plugin it was in, or the question after a crash during playback, would keep this
        // session from opening.
        let _ = std::fs::remove_dir_all(r.file(SETTINGS).join("plugin-activity"));
        let out = r.file("app-out.txt");
        let file = |path: &PathBuf| std::fs::File::create(path).map_err(|e| failed(e.to_string()));
        let mut c = r.command_for(exe).map_err(failed)?;
        c.args(["--control", "0"]).arg(r.file(session)).env("CRAFT_VERSIONS_FILE", r.file(VERSIONS));
        c.stdin(Stdio::null()).stdout(file(&out)?).stderr(file(&r.file("app-err.txt"))?);
        let child = c.spawn().map_err(|e| failed(format!("SoundCraft can't be started: {e}")))?;
        // Without a screen it can wait for one instead of ending (macOS), so this part never gets the time of a scan.
        let mut app = Self { r, child, port: String::new(), token: String::new(), timeout, until: Instant::now() + timeout.min(r.timeout) };
        // The app says where it listens, and then opens the session.
        while app.token.is_empty() {
            app.pause()?;
            let said = std::fs::read_to_string(&out).unwrap_or_default();
            if let Some((port, token)) = listens(&said) {
                (app.port, app.token) = (port, token);
            }
        }
        app.step();
        while app.ask("session.inspect", &json!({}))?["tracks"].as_array().is_none_or(Vec::is_empty) {
            app.pause()?;
        }
        Ok(app)
    }

    /// Waits a moment, unless the app is gone or the step has taken too long.
    fn pause(&mut self) -> Result<(), Ended> {
        self.alive()?;
        if Instant::now() >= self.until {
            return Err(Ended::TimedOut);
        }
        std::thread::sleep(Duration::from_millis(50));
        Ok(())
    }

    fn alive(&mut self) -> Result<(), Ended> {
        match self.child.try_wait() {
            Ok(None) => Ok(()),
            Ok(Some(status)) => Err(Ended::Crashed(status.to_string())),
            Err(e) => Err(Ended::Error(e.to_string(), vec![])),
        }
    }

    /// Gives the next step its own time.
    fn step(&mut self) {
        self.until = Instant::now() + self.timeout;
    }

    /// What the app answers to a control method or a command.
    fn ask(&mut self, method: &str, params: &Value) -> Result<Value, Ended> {
        let mut c = Command::new(&self.r.cli);
        c.args(["app", "--port", &self.port, "--token-file", &self.token, "--compact", method]).arg(params.to_string());
        let left = self.until.saturating_duration_since(Instant::now());
        let bad = match self.r.wait(c, left).unwrap_or_else(|e| Ended::Error(e, vec![])) {
            Ended::Fine(out, _) => return serde_json::from_str(&out).map_err(|e| Ended::Error(format!("{method}: {e}"), vec![])),
            bad => bad,
        };
        // An app that crashed is only seen to be gone a moment after its connection is.
        let soon = Instant::now() + Duration::from_secs(2);
        while Instant::now() < soon {
            self.alive()?;
            std::thread::sleep(Duration::from_millis(50));
        }
        Err(bad)
    }

    /// Plays two seconds: whether the playhead moves, the plugin stays in, and the device gets its sound in time.
    fn play(&mut self) -> Result<String, Ended> {
        self.step();
        self.ask("mix.volume", &json!({"tracks": [1], "db": -144}))?;
        self.ask("transport.play", &json!({"from": 0}))?;
        // The first blocks are when plugins get ready, so they don't count.
        self.reach(RATE / 4)?;
        self.ask("audio.health", &json!({"reset": true}))?;
        self.reach(2 * RATE)?;
        let health = self.ask("audio.health", &json!({}))?;
        let state = self.ask("ui.inspect", &json!({}))?;
        self.ask("transport.stop", &json!({}))?;
        Ok(played(&health, state["status"].as_str().unwrap_or_default()))
    }

    /// Waits until the playhead is at `sample`.
    fn reach(&mut self, sample: u32) -> Result<(), Ended> {
        let end = Instant::now() + LONGEST;
        loop {
            // (an answer shows that the app hasn't hung)
            self.step();
            let state = self.ask("ui.inspect", &json!({}))?;
            if state["position"].as_i64() >= Some(i64::from(sample)) {
                return Ok(());
            }
            if state["playing"] != true {
                return Err(Ended::Error("playback stopped by itself".into(), vec![]));
            }
            if Instant::now() >= end {
                return Err(Ended::Error("the playhead stands still, or nearly".into(), vec![]));
            }
            self.pause()?;
        }
    }

    /// Opens the plugin's own window and closes it again.
    fn window(&mut self, p: &Plugin) -> Result<String, Ended> {
        self.step();
        let slot = json!({"track": 1, "slot": p.slot()});
        let mut answer = self.show(&slot)?;
        if answer["editor"] == "open" {
            // Time for it to draw itself, and to be seen if it goes away again.
            std::thread::sleep(Duration::from_secs(1));
            answer = self.show(&slot)?;
        }
        let closed = self.ask("window.plugin_close", &slot)?["closed"] == true;
        std::thread::sleep(Duration::from_millis(500));
        self.ask("ui.inspect", &json!({}))?;
        Ok(if closed { shown(&answer) } else { format!("{FAILED}it doesn't close") })
    }

    fn show(&mut self, slot: &Value) -> Result<Value, Ended> {
        loop {
            let answer = self.ask("window.plugin", slot)?;
            if answer["editor"] != "pending" {
                return Ok(answer);
            }
            self.pause()?;
        }
    }

    /// Closes the app, which takes the plugin down in the same process.
    fn quit(mut self) -> Result<(), Ended> {
        self.step();
        self.ask("app.quit", &json!({}))?;
        loop {
            match self.child.try_wait() {
                Ok(Some(status)) if status.success() => return Ok(()),
                _ => self.pause()?,
            }
        }
    }
}

/// The port and the token file the app prints once it listens, each on a whole line.
fn listens(said: &str) -> Option<(String, String)> {
    let line = |name: &str| said.split_inclusive('\n').filter_map(|l| l.strip_suffix('\n')?.trim_end().strip_prefix(name)).next().map(str::to_owned);
    Some((line("SOUNDCRAFT_CONTROL_PORT=")?, line("SOUNDCRAFT_CONTROL_TOKEN_FILE=")?))
}

/// How playing went, from `audio.health` and what the app's status line says.
fn played(health: &Value, status: &str) -> String {
    if status.contains(BROKEN) {
        return format!("{FAILED}it {BROKEN}");
    }
    if health["silent"] != false {
        return "yes, without a device".into();
    }
    let count = |key: &str| health["health"][key].as_u64().unwrap_or(0);
    let (blocks, late) = (count("callbacks"), count("late_callbacks").max(count("xruns")).min(count("callbacks")));
    // One in a hundred is what a busy computer does by itself, and one alone where long blocks make fewer than that.
    if late > 1 && late * 100 > blocks { format!("late: {late} of {blocks} blocks") } else { "yes".into() }
}

/// What became of the plugin's own window, from the answer of `window.plugin`.
fn shown(answer: &Value) -> String {
    let why = answer["editor_reason"].as_str();
    match answer["editor"].as_str().unwrap_or_default() {
        // (some only say so once they are asked for one)
        "failed" if why.is_some_and(|why| why.contains("has no editor")) => "none".into(),
        "open" => "yes".into(),
        "none" => "none".into(),
        "closed" => format!("{FAILED}it closed by itself"),
        other => format!("{FAILED}{}", why.unwrap_or(other)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_app_is_found_once_both_lines_are_whole() {
        let whole = "a plugin's text\r\nSOUNDCRAFT_CONTROL_PORT=5\r\nSOUNDCRAFT_CONTROL_TOKEN_FILE=C:\\a b\\t\r\n";
        assert_eq!(listens(whole), Some(("5".into(), "C:\\a b\\t".into())));
        assert_eq!(listens(&whole[..whole.len() - 3]), None, "half a path");
    }

    #[test]
    fn playing_tells_a_missing_device_and_a_late_plugin_apart() {
        let health = |silent: bool, callbacks: u32, late: u32| json!({"silent": silent, "health": {"callbacks": callbacks, "late_callbacks": late, "xruns": 0}});
        assert_eq!(played(&health(false, 400, 1), "Opened one"), "yes");
        assert_eq!(played(&health(false, 400, 90), ""), "late: 90 of 400 blocks");
        assert_eq!(played(&health(false, 40, 1), ""), "yes", "one hiccup in long blocks");
        assert_eq!(played(&health(false, 40, 2), ""), "late: 2 of 40 blocks");
        assert_eq!(played(&health(false, 164, 351), ""), "late: 164 of 164 blocks", "never more than there were");
        assert_eq!(played(&health(true, 0, 0), ""), "yes, without a device");
        let broken = "Us on Audio 1 put out invalid audio, so it is bypassed until playback stops or starts again.";
        assert!(played(&health(true, 0, 0), broken).starts_with(FAILED));
    }

    /// The app plays on without a plugin it can't load.
    #[test]
    fn a_plugin_the_app_didnt_load_didnt_play() {
        let after = |window: &str| {
            let mut seen = Seen { plays: "yes".into(), window: window.into() };
            seen.not_loaded();
            seen.plays
        };
        assert_eq!(after("no: the plugin is not loaded"), "no: the plugin is not loaded");
        assert_eq!(after("no: window.plugin: `clap:a.b` is not installed, so it has no window to show"), "no: the plugin is not loaded");
        assert_eq!(after("no: it closed by itself"), "yes");
    }

    #[test]
    fn a_window_that_isnt_there_says_why() {
        assert_eq!(shown(&json!({"editor": "open"})), "yes");
        assert_eq!(shown(&json!({"editor": "none", "editor_reason": "the plugin has no editor of its own"})), "none");
        assert_eq!(shown(&json!({"editor": "failed", "editor_reason": "this plugin has no editor"})), "none");
        assert_eq!(shown(&json!({"editor": "failed", "editor_reason": "no view"})), "no: no view");
        assert_eq!(shown(&json!({"editor": "closed", "editor_reason": null})), "no: it closed by itself");
    }
}
