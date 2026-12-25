//! Starts a built SoundCraft and checks that it works: its window draws the demo session, the demo
//! song bounces to a file that isn't silent, and the app quits cleanly with no panic in its log. It
//! drives the app over its control channel, with a settings folder of its own.
//!
//! ```sh
//! cargo build --release -p soundcraft
//! cargo run --release -p soundcraft --example smoke -- target/release/soundcraft target/smoke
//! ```
//!
//! The folder must be new or empty, or one an earlier run made: each run clears that folder's
//! `window.png`, `demo.wav` and `smoke-settings`, and a folder with other files in it is refused.
//! The window needs a display (`xvfb-run -a` gives it one on a Linux machine without). No audio
//! device is opened. The picture, the bounce and the app's log stay in `target/smoke`, to look at after a failure.
//! The picture is what the app rendered, so it can't tell whether a person would see the window.
//! A Nightly build can't be checked this way: it starts no control server.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, ExitCode, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use soundcraft_automation::{ControlTarget, Remote};

/// How long the app may take to open its window or to quit. A first start on a busy CI machine
/// is slow; only a hang should reach this.
const PATIENCE: Duration = Duration::from_secs(180);

/// How long the app may take to end when it gave no answer to being asked to quit.
const UNANSWERED: Duration = Duration::from_secs(20);

/// Below this peak the bounce counts as silent (-60 dBFS). The demo song peaks far above it.
const SILENCE: f32 = 0.001;

/// The file that marks the output folder as this check's own, so a folder of other files is left alone.
const OWNED: &str = ".soundcraft-smoke";

/// What the marker holds: a file of that name with anything else in it isn't ours.
const OWNED_TEXT: &str = "made by the smoke example; its files are cleared on each run\n";

/// The most of the picture one colour may cover. A window that never drew its content is one colour.
const MAX_ONE_COLOUR: f64 = 0.95;

fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1).map(PathBuf::from);
    let (Some(app), Some(out), None) = (args.next(), args.next(), args.next()) else {
        eprintln!("usage: smoke <soundcraft binary> <out-dir>");
        return ExitCode::from(2);
    };
    match smoke(&app, &out) {
        Ok(()) => {
            println!("smoke: ok");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("smoke: {e}");
            ExitCode::FAILURE
        }
    }
}

fn smoke(app: &Path, out: &Path) -> Result<(), String> {
    std::fs::create_dir_all(out).map_err(|e| format!("{}: {e}", out.display()))?;
    let out = std::path::absolute(out).map_err(|e| format!("{}: {e}", out.display()))?;
    if out.to_str().is_none() {
        return Err(format!("{}: the folder's name must be plain text, to send it to the app", out.display()));
    }
    // Only a folder that is empty or that an earlier run marked as its own is cleared below: a folder
    // with other files in it may hold a `window.png`, a `demo.wav` or a `smoke-settings` of somebody's.
    // The marker is never rewritten: a link or a file of somebody's under its name must not be written
    // through, or taken for ours.
    let marker = out.join(OWNED);
    let refused = || format!("{} isn't empty and wasn't made by this check; give it an empty or new folder", out.display());
    match std::fs::symlink_metadata(&marker) {
        Ok(found) => {
            if !found.is_file() || std::fs::read_to_string(&marker).ok().as_deref() != Some(OWNED_TEXT) {
                return Err(refused());
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if std::fs::read_dir(&out).map_err(|e| format!("{}: {e}", out.display()))?.next().is_some() {
                return Err(refused());
            }
            let mut file =
                std::fs::OpenOptions::new().write(true).create_new(true).open(&marker).map_err(|e| format!("{}: {e}", marker.display()))?;
            file.write_all(OWNED_TEXT.as_bytes()).map_err(|e| format!("{}: {e}", marker.display()))?;
        }
        Err(e) => return Err(format!("{}: {e}", marker.display())),
    }
    let (picture, song) = (out.join("window.png"), out.join("demo.wav"));
    // Files of an earlier run must not pass for this one's, and each run is a first start.
    let settings = out.join("smoke-settings");
    if settings.exists() {
        std::fs::remove_dir_all(&settings).map_err(|e| format!("{}: {e}", settings.display()))?;
    }
    for old in [&picture, &song] {
        if old.exists() {
            std::fs::remove_file(old).map_err(|e| format!("{}: {e}", old.display()))?;
        }
    }

    let mut app = App::start(app, &settings)?;
    println!("smoke: the window drew ({})", app.window_drawn(&picture)?);
    let bounced = app.request("engine.execute", json!({"command": "file.bounce_mix", "params": {"path": song}}))?;
    println!("smoke: the demo song bounced ({})", audible(&song, &bounced)?);
    app.quit()?;
    no_panic(&settings.join("logs").join("soundcraft.log"))
}

/// The running app, killed if a check fails before it quits.
struct App {
    process: Child,
    remote: Remote,
}

impl App {
    fn start(binary: &Path, settings: &Path) -> Result<Self, String> {
        let mut process = Command::new(binary)
            // The update check also reads what the last update came to and forgets it. That is kept outside the
            // settings folder, for the installed app to tell its user.
            .args(["--demo", "--no-audio", "--no-update-check", "--control", "0"])
            .env("SOUNDCRAFT_CONFIG_DIR", settings)
            // Either could keep a panic out of the log that `no_panic` reads.
            .env_remove("SOUNDCRAFT_NO_PREFS")
            .env_remove("RUST_LOG")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|e| format!("{}: {e}", binary.display()))?;
        let announced = process.stdout.take().ok_or_else(|| "the app has no output to read".to_owned()).and_then(control_channel);
        match announced {
            Ok((port, token)) => Ok(App { process, remote: Remote::control(&ControlTarget { host: None, port }, Some(token)) }),
            Err(e) => {
                let ended = process.try_wait().ok().flatten().map_or_else(String::new, |status| format!(" ({status})"));
                stop(&mut process);
                Err(format!("{e}{ended}"))
            }
        }
    }

    fn request(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.remote.request(method, params).map_err(|e| format!("{method}: {e}"))
    }

    /// Takes pictures of the window until one shows it drawn: the control channel can answer before
    /// the first frame is up.
    fn window_drawn(&mut self, picture: &Path) -> Result<String, String> {
        let started = Instant::now();
        loop {
            match self.request("ui.screenshot", json!({"path": picture})).and_then(|_| drawn(picture)) {
                Err(_) if started.elapsed() < PATIENCE && self.is_running() => std::thread::sleep(Duration::from_millis(500)),
                result => return result,
            }
        }
    }

    fn is_running(&mut self) -> bool {
        matches!(self.process.try_wait(), Ok(None))
    }

    /// Asks the app to quit and waits until it has, with success.
    fn quit(mut self) -> Result<(), String> {
        // The app may be gone before its answer is read: what counts is how it ends.
        let unanswered = self.request("app.quit", json!({})).err();
        let asked = Instant::now();
        while asked.elapsed() < PATIENCE {
            match self.process.try_wait().map_err(|e| e.to_string())? {
                Some(status) if status.success() => {
                    println!("smoke: the app quit");
                    return Ok(());
                }
                Some(status) => return Err(format!("the app quit with {status}")),
                None if unanswered.is_some() && asked.elapsed() > UNANSWERED => break,
                None => std::thread::sleep(Duration::from_millis(100)),
            }
        }
        Err(unanswered.unwrap_or_else(|| "the app didn't quit".into()))
    }
}

impl Drop for App {
    fn drop(&mut self) {
        stop(&mut self.process);
    }
}

/// Ends the app if it still runs. Killing one that has quit fails, which is fine.
fn stop(process: &mut Child) {
    let _ = process.kill();
    let _ = process.wait();
}

/// The control port and token file the app prints as it starts. The rest of its output is
/// passed on, so the app never blocks on a full pipe.
fn control_channel(output: ChildStdout) -> Result<(u16, PathBuf), String> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(output).lines().map_while(Result::ok) {
            println!("app: {line}");
            // Nobody listens after the two lines.
            let _ = tx.send(line);
        }
    });
    let started = Instant::now();
    let mut port = None;
    loop {
        let line = rx.recv_timeout(PATIENCE.saturating_sub(started.elapsed())).map_err(|e| match e {
            mpsc::RecvTimeoutError::Timeout => "the app didn't start its control channel in time",
            mpsc::RecvTimeoutError::Disconnected => "the app ended before it started its control channel",
        })?;
        if let Some(value) = line.strip_prefix("SOUNDCRAFT_CONTROL_PORT=") {
            port = Some(value.trim().parse().map_err(|e| format!("control port `{value}`: {e}"))?);
        } else if let (Some(token), Some(port)) = (line.strip_prefix("SOUNDCRAFT_CONTROL_TOKEN_FILE="), port) {
            return Ok((port, token.into()));
        }
    }
}

/// Checks the app's log for a panic: the app catches one while it draws, says so in its status bar
/// and carries on, so nothing else here would notice.
fn no_panic(log: &Path) -> Result<(), String> {
    let text = std::fs::read_to_string(log).map_err(|e| format!("{}: {e}", log.display()))?;
    match text.lines().find(|line| line.contains("panic: ")) {
        Some(line) => Err(format!("the app panicked and carried on: {line}")),
        None => Ok(()),
    }
}

/// Checks that the window's picture isn't blank.
fn drawn(picture: &Path) -> Result<String, String> {
    let image = image::open(picture).map_err(|e| format!("{}: {e}", picture.display()))?.into_rgb8();
    let mut colours: HashMap<[u8; 3], u64> = HashMap::new();
    for pixel in image.pixels() {
        *colours.entry(pixel.0).or_default() += 1;
    }
    let pixels = u64::from(image.width()) * u64::from(image.height());
    let most = colours.values().max().copied().unwrap_or(0) as f64 / pixels.max(1) as f64;
    if pixels == 0 || most > MAX_ONE_COLOUR {
        return Err(format!("the window is blank: one colour covers {:.1}% of {}", most * 100.0, picture.display()));
    }
    Ok(format!("{}x{}, {} colours, the most common covers {:.0}%", image.width(), image.height(), colours.len(), most * 100.0))
}

/// Checks that the bounce is as long as the app says and has sound in it.
fn audible(song: &Path, reply: &Value) -> Result<String, String> {
    let bytes = std::fs::read(song).map_err(|e| format!("{}: {e}", song.display()))?;
    let (info, audio) = craft_audio::decode(&bytes, Some("wav")).map_err(|e| format!("{}: {e}", song.display()))?;
    if audio.frames() == 0 || reply["frames"].as_u64() != Some(info.frames) {
        return Err(format!("{} holds {} samples, and the app reported {}", song.display(), info.frames, reply["frames"]));
    }
    let samples = || audio.channels.iter().flatten();
    if samples().any(|s| !s.is_finite()) {
        return Err(format!("{} holds samples that aren't numbers", song.display()));
    }
    let peak = samples().fold(0.0_f32, |peak, s| peak.max(s.abs()));
    if peak < SILENCE {
        return Err(format!("{} is silent (peak {peak})", song.display()));
    }
    Ok(format!("{:.1} s, {} channels, peak {peak:.2}", info.frames as f64 / f64::from(info.sample_rate), info.channels))
}
