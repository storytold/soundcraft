//! Steps 5 and 6 of the Phase 1 finish lines (#2497, #2880), for a tester at a machine with a screen
//! and an audio device. Steps 1 to 4 run in CI (`apps/soundcraft-cli/tests/it/typical_project.rs`).
//! The runner starts the desktop app itself, drives it over the control channel and prints `PASS`
//! or `FAIL` for the step; the exit status is 0 only for `PASS`.
//!
//! ```sh
//! cargo build --release -p soundcraft
//! cargo run --release -p soundcraft-cli --example phase1-runner -- --app target/release/soundcraft crash
//! cargo run --release -p soundcraft-cli --example phase1-runner -- --app target/release/soundcraft dropouts
//! ```
//!
//! `crash` edits a session, kills the app it started (never another process), starts it again on the
//! same settings folder and asks you to click Recover: what `session.inspect` reports, with each MIDI
//! note, must be the same as before the kill (what it leaves out, such as folders and fade shapes, is
//! not compared). `dropouts` opens the output at 256 samples and 48 kHz, plays the session, and reads
//! `audio.health` (`docs/control-protocol.md`): `xruns` and `late_callbacks` must both be 0.
//! Both run on the typical test project, which the runner builds and gives a Master fader;
//! `--tracks 100` builds the big one, with the load of a real mix, and `--session` takes a session of
//! your own. The app runs on a scratch settings folder, so your own settings, presets and autosaves
//! are not touched.

use clap::{Parser, Subcommand};
use serde_json::{Value, json};
use soundcraft_automation::{ControlTarget, Remote};
use soundcraft_engine::autosave::create_unique_folder;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

#[path = "../tests/it/typical_session.rs"]
mod typical_session;

/// Playback time left out of the reading: the first blocks create plugins and may read late.
const WARM_UP: u64 = 5;
/// How long the app may take to read the session it was started with.
const OPEN_TIMEOUT: Duration = Duration::from_secs(60);
/// Disk space per track of the test project, its audio as generated and as saved: 100 tracks took 4.1 GB,
/// rounded up.
const BYTES_PER_TRACK: u64 = 50 << 20;

/// Why a step stopped: the runner could not do its part, the app refused a call, or the reading failed.
#[derive(Debug, thiserror::Error)]
enum Fail {
    #[error("{0}")]
    Setup(String),
    #[error("{0}")]
    Call(String),
    #[error("{0}")]
    Reading(String),
}

type Step5or6 = Result<String, Fail>;

#[derive(Parser)]
struct Args {
    /// The desktop app's executable (`target/release/soundcraft`)
    #[arg(long)]
    app: PathBuf,
    /// A session file to run on instead of the typical test project
    #[arg(long)]
    session: Option<PathBuf>,
    /// Tracks of the typical test project (not counting the Master fader), 100 for the big one
    #[arg(long, default_value_t = 10, conflicts_with = "session", value_parser = clap::builder::RangedU64ValueParser::<usize>::new().range(6..=1000))]
    tracks: usize,
    #[command(subcommand)]
    step: Step,
}

#[derive(Subcommand)]
enum Step {
    /// Step 5: edit, kill the app, start it again, recover: the session view is as before
    Crash,
    /// Step 6: play at 256 samples and 48 kHz, then read `xruns`, `late_callbacks` and `worst_load`
    Dropouts {
        /// How long to read, in seconds, after a warm-up of 5 (default: to the end of the session)
        #[arg(long, value_parser = clap::value_parser!(u64).range(1..))]
        seconds: Option<u64>,
    },
}

/// The scratch settings folder; removed when dropped, so also after a failed step. Declared before
/// the `App` that uses it, so the app is gone (and its files closed) before the folder is removed.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Result<Self, Fail> {
        create_unique_folder(&std::env::temp_dir(), "soundcraft-phase1").map(Self).map_err(|e| Fail::Setup(format!("scratch folder: {e}")))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A running app and its control channel. Dropping it kills the process the runner started.
struct App {
    child: Child,
    remote: Remote,
}

impl Drop for App {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl App {
    fn call(&mut self, method: &str, params: Value) -> Result<Value, Fail> {
        self.remote.request(method, params).map_err(|e| Fail::Call(format!("{method}: {e}")))
    }

    fn run(&mut self, command: &str, params: Value) -> Result<Value, Fail> {
        self.call("engine.execute", json!({"command": command, "params": params}))
    }

    /// Where the playhead is, in samples; an error when the transport stands still.
    fn require_playing(&mut self, hint: &str) -> Result<f64, Fail> {
        let ui = self.call("ui.inspect", json!({}))?;
        let at = ui["position"].as_f64().filter(|_| ui["playing"] == true);
        at.ok_or_else(|| Fail::Reading(format!("the transport is not playing ({hint})")))
    }

    /// The document as `session.inspect` reports it, without what recovering changes on purpose
    /// (the session's path, its unsaved state, the undo labels, and where unsaved sources now live).
    fn document(&mut self) -> Result<Value, Fail> {
        let mut v = self.call("session.inspect", json!({"detail": "full"}))?;
        for key in ["path", "dirty", "undo", "redo"] {
            v.as_object_mut().map(|o| o.remove(key));
        }
        for source in v["sources"].as_array_mut().into_iter().flatten() {
            source.as_object_mut().map(|o| o.remove("path"));
        }
        // The session view only counts a MIDI clip's notes; the clip's own view lists them.
        for clip in v["tracks"].as_array_mut().into_iter().flatten().filter_map(|t| t["clips"].as_array_mut()).flatten() {
            if clip.get("notes").is_some() {
                *clip = self.run("clip.inspect", json!({"clip": clip["id"]}))?;
            }
        }
        Ok(v)
    }
}

/// Forwards each line a stream prints, also one that isn't UTF-8.
fn forward(stream: impl std::io::Read + Send + 'static, lines: std::sync::mpsc::Sender<String>) {
    std::thread::spawn(move || {
        BufReader::new(stream).split(b'\n').map_while(Result::ok).for_each(|l| drop(lines.send(String::from_utf8_lossy(&l).into_owned())));
    });
}

/// The two lines the app prints once its control channel is up. If the app ends first, its own
/// output so far is the error.
fn control_lines(lines: &Receiver<String>) -> Result<(u16, PathBuf), Fail> {
    let (mut port, mut token) = (None, None);
    let mut seen = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(90);
    while port.is_none() || token.is_none() {
        let left = deadline.saturating_duration_since(Instant::now());
        let line = lines.recv_timeout(left).map_err(|e| match e {
            RecvTimeoutError::Timeout => Fail::Setup("the app did not announce its control port within 90 s".into()),
            RecvTimeoutError::Disconnected => {
                Fail::Setup(format!("the app ended before it announced its control port; it printed: {}", seen.join(" | ")))
            }
        })?;
        port = port.or_else(|| line.strip_prefix("SOUNDCRAFT_CONTROL_PORT=").and_then(|p| p.trim().parse().ok()));
        token = token.or_else(|| line.strip_prefix("SOUNDCRAFT_CONTROL_TOKEN_FILE=").map(|t| PathBuf::from(t.trim())));
        seen.push(line);
    }
    port.zip(token).ok_or_else(|| Fail::Setup("no control port".into()))
}

/// Free space on the disk that holds `folder`, if the system says.
fn free_space(folder: &Path) -> Option<u64> {
    let disks = sysinfo::Disks::new_with_refreshed_list().ok()?;
    let holds = disks.iter().filter(|d| folder.starts_with(d.mount_point()));
    holds.max_by_key(|d| d.mount_point().as_os_str().len()).map(sysinfo::Disk::available_space)
}

/// The processor, its cores, the memory and the system, for the report.
fn computer() -> String {
    use sysinfo::{CpuRefreshKind, MemoryRefreshKind, RefreshKind, System};
    let what = RefreshKind::nothing().with_cpu(CpuRefreshKind::nothing()).with_memory(MemoryRefreshKind::nothing().with_ram());
    let unknown = || "unknown".to_string();
    let os = System::long_os_version().unwrap_or_else(|_| unknown());
    let Ok(system) = System::new_with_specifics(what) else { return os };
    let brand = system.cpus().first().map_or_else(unknown, |c| c.brand().trim().to_string());
    let cores = System::physical_core_count().map_or_else(|_| unknown(), |n| n.to_string());
    let (threads, memory) = (system.cpus().len(), system.total_memory() as f64 / f64::from(1 << 30));
    format!("{brand}, {cores} cores ({threads} threads), {memory:.0} GB memory, {os}")
}

/// The session to run on: `--session`, else the typical test project, built and saved in `scratch`.
fn session_file(args: &Args, scratch: &Path) -> Result<PathBuf, Fail> {
    if let Some(file) = &args.session {
        return if file.is_file() { Ok(file.clone()) } else { Err(Fail::Setup(format!("--session {}: not a file", file.display()))) };
    }
    println!("Building the typical test project with {} tracks and a Master fader.", args.tracks);
    let need = args.tracks as u64 * BYTES_PER_TRACK;
    if let Some(free) = free_space(scratch).filter(|&free| free < need) {
        let (need, free) = (need.div_ceil(1 << 20), free >> 20);
        return Err(Fail::Setup(format!("it needs up to {need} MB in {}, which has {free} MB free", scratch.display())));
    }
    let sources = scratch.join("sources");
    std::fs::create_dir(&sources).map_err(|e| Fail::Setup(format!("{}: {e}", sources.display())))?;
    let mut engine = typical_session::build(&sources, args.tracks);
    // Many tracks of the same tones add up to far over full scale: played quietly, at the same load (the Master comes last).
    let master = engine.execute("track.new", &json!({"kind": "master"})).map_err(|e| Fail::Setup(format!("track.new: {e}")))?["tracks"][0].clone();
    engine.execute("mix.volume", &json!({"tracks": [master], "db": -40})).map_err(|e| Fail::Setup(format!("mix.volume: {e}")))?;
    let file = scratch.join("project").join("typical.scraft");
    std::fs::create_dir(scratch.join("project")).map_err(|e| Fail::Setup(format!("{}: {e}", file.display())))?;
    engine.execute("session.save", &json!({"path": file})).map_err(|e| Fail::Setup(format!("session.save: {e}")))?;
    Ok(file)
}

/// Starts the app with its settings in `config`, a control channel, and `session` open.
fn launch(args: &Args, config: &Path, no_audio: bool, session: Option<&Path>) -> Result<App, Fail> {
    let mut cmd = Command::new(&args.app);
    cmd.env("SOUNDCRAFT_CONFIG_DIR", config).args(["--control", "0", "--no-update-check"]);
    if no_audio {
        cmd.arg("--no-audio");
    }
    if let Some(file) = session {
        cmd.arg("--").arg(file);
    }
    let mut child = cmd.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| Fail::Setup(format!("{}: {e}", args.app.display())))?;
    let (tx, lines) = channel();
    forward(child.stdout.take().ok_or_else(|| Fail::Setup("no stdout".into()))?, tx.clone());
    forward(child.stderr.take().ok_or_else(|| Fail::Setup("no stderr".into()))?, tx);
    // Until `App` owns the child, a failure kills it here.
    let found = control_lines(&lines);
    let (port, token) = match found {
        Ok(found) => found,
        Err(e) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(e);
        }
    };
    let remote = Remote::control(&ControlTarget { host: None, port }, Some(token));
    let mut app = App { child, remote };
    // The app reads it in the background, with an empty session meanwhile, and only logs one it can't read.
    if let Some(file) = session {
        let started = Instant::now();
        while app.call("session.inspect", json!({}))?["path"].is_null() {
            if started.elapsed() > OPEN_TIMEOUT {
                return Err(Fail::Setup(format!("the app did not open {}", file.display())));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    Ok(app)
}

/// Waits until the autosave folder holds the edits (the writer runs at most once a second).
fn wait_for_autosave(config: &Path, marker: &str) -> Result<(), Fail> {
    // The whole name as the file holds it, so a longer one that starts the same doesn't count.
    let quoted = format!("\"{marker}\"");
    let found = || {
        let mut folders = std::fs::read_dir(config.join("Autosave")).into_iter().flatten().flatten();
        folders.any(|d| std::fs::read_to_string(d.path().join("session.scraft")).is_ok_and(|s| s.contains(&quoted)))
    };
    for _ in 0..100 {
        if found() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Err(Fail::Reading(format!("no autosave with `{marker}` appeared in {} within 10 s", config.join("Autosave").display())))
}

fn crash(args: &Args) -> Step5or6 {
    let scratch = Scratch::new()?;
    let file = session_file(args, &scratch.0)?;
    let mut app = launch(args, &scratch.0, true, Some(&file))?;
    for (name, db) in [("Crash test A", -6), ("Crash test B", -9)] {
        let track = app.run("track.new", json!({"name": name}))?["tracks"][0].clone();
        app.run("mix.volume", json!({"tracks": [track], "db": db}))?;
    }
    // Its own name, so a session that was used here before doesn't already hold it.
    let marker = format!("Crash test marker {}", std::process::id());
    app.run("markers.add", json!({"name": marker, "at": {"seconds": 5}}))?;
    let before = app.document()?;
    // The last edit, so the autosave on disk is complete (the writer may hold earlier edits back for a second).
    wait_for_autosave(&scratch.0, &marker)?;
    drop(app); // kills the process the runner started, as a crash would
    let mut app = launch(args, &scratch.0, true, None)?;
    println!("The app asks to recover unsaved work. Click Recover in its window, then press Enter here.");
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line).map_err(|e| Fail::Setup(e.to_string()))?;
    if !line.ends_with('\n') {
        return Err(Fail::Setup("the input ended before Enter, so nobody confirmed the recovery: run this step in a terminal".into()));
    }
    let after = app.document()?;
    if before != after {
        return Err(Fail::Reading(diff(&before, &after)));
    }
    Ok("the recovered session reads as before the kill (`session.inspect` and each MIDI note; folders, fade shapes and some other settings are not compared)".into())
}

/// The first place where the two documents differ, with both values (the start of long ones).
fn diff(before: &Value, after: &Value) -> String {
    fn first(path: &str, a: &Value, b: &Value) -> Option<String> {
        match (a, b) {
            (Value::Object(x), Value::Object(y)) if x.keys().eq(y.keys()) => {
                x.iter().find_map(|(k, v)| first(&format!("{path}/{k}"), v, &y[k.as_str()]))
            }
            (Value::Array(x), Value::Array(y)) if x.len() == y.len() => {
                x.iter().zip(y).enumerate().find_map(|(i, (v, w))| first(&format!("{path}/{i}"), v, w))
            }
            _ => (a != b).then(|| format!("`{path}` differs: before {:.200} after {:.200}", a.to_string(), b.to_string())),
        }
    }
    first("", before, after).unwrap_or_else(|| "the documents differ".into())
}

fn dropouts(args: &Args, seconds: Option<u64>) -> Step5or6 {
    let scratch = Scratch::new()?;
    let file = session_file(args, &scratch.0)?;
    let mut app = launch(args, &scratch.0, false, Some(&file))?;
    let session = app.call("session.inspect", json!({}))?;
    let (length, rate) = (session["length_samples"].as_u64().unwrap_or(0), session["sample_rate"].as_u64().unwrap_or(0));
    let have = length.checked_div(rate).unwrap_or(0);
    // A second short of the end, so playback still runs when the reading is taken.
    let most = have.saturating_sub(WARM_UP + 1);
    let seconds = seconds.unwrap_or(most);
    if seconds == 0 || seconds > most {
        return Err(Fail::Reading(format!("the session is {have} s long, which leaves {most} s to read after the warm-up")));
    }
    app.run("transport.rtz", json!({}))?;
    let device = app.run("ui.audio_device", json!({"sample_rate": 48000, "buffer_size": 256}))?;
    app.run("transport.play", json!({}))?;
    std::thread::sleep(Duration::from_secs(WARM_UP));
    let from = app.require_playing("is the session empty, or the output closed?")?;
    app.call("audio.health", json!({"reset": true}))?;
    let started = Instant::now();
    std::thread::sleep(Duration::from_secs(seconds));
    let to = app.require_playing("playback ended before the run did: use a longer session or a shorter --seconds")?;
    // Taken before the reading is asked for: the counters cover at least this long, however late a reply is.
    let ran = started.elapsed().as_secs_f64();
    let h = app.call("audio.health", json!({}))?;
    app.run("transport.stop", json!({}))?;
    let _ = app.call("app.quit", json!({}));
    let (xruns, late, callbacks) = (h["health"]["xruns"].as_u64(), h["health"]["late_callbacks"].as_u64(), h["health"]["callbacks"].as_u64());
    let summary = format!(
        "{seconds} s, device {}, {} Hz, {} frames, callbacks {callbacks:?}, xruns {xruns:?}, late_callbacks {late:?}, worst_load {}",
        h["device"], h["sample_rate"], h["buffer_frames"], h["health"]["worst_load"]
    );
    if h["silent"] == true || h["buffer_frames"] != 256 || h["sample_rate"] != 48000 {
        return Err(Fail::Reading(format!(
            "the output (silent clock or not 256 frames at 48000 Hz) did not open as asked, so this run does not count: {summary}; open reply: {device}"
        )));
    }
    if callbacks.unwrap_or(0) == 0 {
        return Err(Fail::Reading(format!("the output ran no callbacks, so this run does not count: {summary}")));
    }
    // The counters start again when the output is opened again, and run on while the transport stands still.
    let (played, heard) = ((to - from) / rate as f64, callbacks.unwrap_or(0) as f64 * 256.0 / 48_000.0);
    if played < ran - 1.0 || heard < ran * 0.98 {
        return Err(Fail::Reading(format!(
            "in {ran:.1} s the playhead moved {played:.1} s and the output asked for {heard:.1} s of audio (was playback stopped, looped, or the output opened again?), so this run does not count: {summary}"
        )));
    }
    if (xruns, late) == (Some(0), Some(0)) { Ok(summary) } else { Err(Fail::Reading(summary)) }
}

fn main() -> ExitCode {
    let args = Args::parse();
    println!("Computer: {}", computer());
    let (name, result) = match args.step {
        Step::Crash => ("step 5 crash recovery", crash(&args)),
        Step::Dropouts { seconds } => ("step 6 dropouts", dropouts(&args, seconds)),
    };
    match result {
        Ok(note) => println!("PASS {name}: {note}"),
        Err(e) => {
            println!("FAIL {name}: {e}");
            return ExitCode::FAILURE;
        }
    }
    ExitCode::SUCCESS
}
