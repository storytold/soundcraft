//! `cargo xtask plugins [options]`: runs every installed CLAP, VST3 and AU plugin through
//! `soundcraft-cli`, then through the app ([`live`]), and writes what happened as a table. See
//! `docs/plugin-matrix.md`.
//!
//! Each step on a plugin is a process of its own with a time limit, so a plugin that crashes, hangs
//! or waits for an answer in a window ends its own row and nothing else. The settings, the scan and
//! the sessions are the run's own: the check neither reads nor changes the user's. The plugins are
//! real code that runs with the user's permissions, though.

mod live;

use serde_json::{Value, json};
use std::ffi::{OsStr, OsString};
use std::fmt::Write as _;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

pub const USAGE: &str =
    "usage: cargo xtask plugins [--cli <soundcraft-cli>] [--app <soundcraft>|none] [--out <folder>] [--only <text>] [--timeout <seconds>]";
const RATE: u32 = 48_000;
/// Two seconds of sound and one of what rings on after it.
const FRAMES: usize = 3 * RATE as usize;
/// How far apart two renders may be, sample by sample, and still count as the same.
const SAME: f32 = 1e-4;
/// How far the sound may be moved before it is looked for no further.
const MAX_LAG: usize = 8_192;

struct Options {
    cli: Option<PathBuf>,
    /// The app, or `none` to leave out the steps that need it.
    app: Option<PathBuf>,
    out: PathBuf,
    only: Option<String>,
    timeout: Duration,
}

impl Options {
    fn parse(args: &[String]) -> Result<Self, String> {
        let mut o = Self { cli: None, app: None, out: super::root().join("target/plugin-matrix"), only: None, timeout: Duration::from_secs(60) };
        let mut args = args.iter();
        while let Some(flag) = args.next() {
            let value = args.next().ok_or_else(|| format!("{flag} needs a value\n{USAGE}"))?;
            match flag.as_str() {
                "--cli" => o.cli = Some(value.into()),
                "--app" => o.app = Some(value.into()),
                "--out" => o.out = value.into(),
                "--only" => o.only = Some(value.to_lowercase()),
                "--timeout" => {
                    o.timeout = Duration::from_secs(
                        value.parse::<u64>().ok().filter(|s| (1..=86_400).contains(s)).ok_or("--timeout is in whole seconds, a day at most")?,
                    )
                }
                _ => return Err(format!("unknown option {flag}\n{USAGE}")),
            }
        }
        Ok(o)
    }
}

/// How a `soundcraft-cli` process ended.
#[derive(Debug, PartialEq)]
pub(super) enum Ended {
    /// What it printed, a line for each command, and what it warned of.
    Fine(String, Vec<String>),
    /// Its own error message, and what it warned of.
    Error(String, Vec<String>),
    Crashed(String),
    TimedOut,
}

pub(super) struct Runner {
    pub(super) cli: PathBuf,
    /// The run's folder: settings, sessions and renders.
    pub(super) dir: PathBuf,
    pub(super) timeout: Duration,
}

impl Runner {
    pub(super) fn file(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    /// `soundcraft-cli` in the run's folder, with settings of its own.
    pub(super) fn command(&self) -> Result<Command, String> {
        self.command_for(&self.cli)
    }

    /// `soundcraft-cli run`, starting from the session `from` and saving to `save`.
    fn run(&self, from: Option<&str>, commands: &[(&str, Value)], save: Option<&str>, timeout: Duration) -> Result<Ended, String> {
        let mut c = self.command()?;
        c.arg("run");
        if let Some(from) = from {
            c.arg("--in").arg(self.file(from));
        }
        for (id, params) in commands {
            c.arg("--cmd").arg(format!("{id}={params}"));
        }
        if let Some(save) = save {
            c.arg("--save").arg(self.file(save));
        }
        self.wait(c, timeout)
    }

    /// `program` in the run's folder, with the run's settings.
    fn command_for(&self, program: &Path) -> Result<Command, String> {
        let mut c = Command::new(program);
        c.current_dir(&self.dir).env("SOUNDCRAFT_CONFIG_DIR", self.file(SETTINGS)).env("SOUNDCRAFT_NO_PREFS", "0");
        // The CLI runs in another folder: one named from here would be looked for there.
        for var in ["CLAP_PATH", "VST3_PATH"] {
            if let Some(folders) = std::env::var_os(var) {
                c.env(var, whole_paths(&folders).map_err(|e| format!("{var}: {e}"))?);
            }
        }
        Ok(c)
    }

    /// Runs `c` for at most `timeout`. Its output goes through files: a full pipe can't stop it.
    pub(super) fn wait(&self, mut c: Command, timeout: Duration) -> Result<Ended, String> {
        let (out, err) = (self.file("out.txt"), self.file("err.txt"));
        let create = |p: &Path| std::fs::File::create(p).map_err(|e| format!("{}: {e}", p.display()));
        let mut child =
            c.stdin(Stdio::null()).stdout(create(&out)?).stderr(create(&err)?).spawn().map_err(|e| format!("{}: {e}", self.cli.display()))?;
        let end = Instant::now() + timeout;
        let status = loop {
            if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
                break status;
            }
            if Instant::now() >= end {
                stop(&mut child);
                child.wait().map_err(|e| e.to_string())?;
                return Ok(Ended::TimedOut);
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        let read = |p: &Path| std::fs::read(p).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
        Ok(ended(status, read(&out), &replace_folder(&read(&err), &self.dir.to_string_lossy())))
    }
}

/// A list of folders, as `PATH` has them, with each written out from the root.
fn whole_paths(list: &OsStr) -> Result<OsString, std::env::JoinPathsError> {
    std::env::join_paths(std::env::split_paths(list).filter(|p| !p.as_os_str().is_empty()).map(|p| std::path::absolute(&p).unwrap_or(p)))
}

/// Ends `child` and what it started: a plugin is first loaded in a helper process, and that one can
/// be the one that hangs. Either may have ended by itself just now, so nothing here can fail.
/// They stay in the terminal's own process group, so Ctrl-C ends them with the run.
fn stop(child: &mut Child) {
    let id = child.id().to_string();
    let quietly = |program: &str, args: &[&str]| {
        let _ = Command::new(program).args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
    };
    if cfg!(windows) {
        quietly("taskkill", &["/T", "/F", "/PID", &id]);
    } else {
        // Held first, so it can't start another helper in between.
        quietly("kill", &["-STOP", &id]);
        quietly("pkill", &["-KILL", "-P", &id]);
    }
    let _ = child.kill();
}

/// `soundcraft-cli` exits with 0 or, having said why, 1 or 2. Anything else is a crash.
fn ended(status: ExitStatus, out: String, err: &str) -> Ended {
    // (a plugin's own messages come the same way)
    let said = err.lines().rev().filter_map(|l| l.strip_prefix("error: ")).find(|l| !l.starts_with("clap plugin: "));
    let warned = || err.lines().filter_map(|l| l.strip_prefix("warning: ")).map(str::to_owned).collect();
    match (status.code(), said) {
        (Some(0), _) => Ended::Fine(out, warned()),
        (Some(1 | 2), Some(why)) => Ended::Error(why.to_owned(), warned()),
        (Some(code), _) => Ended::Crashed(format!("exit code {code:#x}")),
        (None, _) => Ended::Crashed(status.to_string()),
    }
}

/// What the command `id` answered in the output of a run. A plugin loaded in the process can print
/// to the same stream, even without ending its line: the answer is the first `id: ` whose rest is
/// the JSON of one line, wherever in the line it starts.
pub(super) fn answer(out: &str, id: &str) -> Result<Value, String> {
    let marker = format!("{id}: ");
    let mut said = out.lines().filter_map(|l| l.find(&marker).map(|at| &l[at + marker.len()..]));
    let first = said.next().ok_or_else(|| format!("no answer from {id}"))?;
    std::iter::once(first)
        .chain(said)
        .find_map(|rest| serde_json::from_str(rest).ok())
        .map_or_else(|| serde_json::from_str(first).map_err(|e| format!("{id}: {e}")), Ok)
}

/// A plugin from the catalog.
struct Plugin {
    id: String,
    name: String,
    vendor: String,
    version: String,
    format: String,
    instrument: bool,
    /// Its file: taken out of what is reported.
    path: String,
}

impl Plugin {
    fn read(v: &Value) -> Option<Self> {
        let text = |key: &str| v[key].as_str().unwrap_or_default().to_owned();
        (v["format"].as_str()? != "builtin").then(|| Self {
            id: text("id"),
            name: text("name"),
            vendor: text("vendor"),
            version: text("version"),
            format: text("format"),
            instrument: v["kind"] == "instrument",
            path: text("path"),
        })
    }

    /// What SoundCraft warned of about this plugin. The rest is about other files, which every
    /// process that looks for plugins warns of again, is a plugin's own text, or is about something
    /// that didn't keep the plugin from being used: a slow scan, a delay that didn't settle, or a
    /// scan helper that ended badly after its answer.
    fn warning(&self, warned: &[String]) -> Option<String> {
        let id = self.id.split_once(':').map_or(self.id.as_str(), |(_, id)| id);
        let own = |w: &&String| {
            let text = !w.starts_with("clap plugin: ") && !w.ends_with(" to scan") && !w.ends_with("its answer is used") && !unsettled(w);
            text && (w.contains(id) || w.starts_with("a plugin's ") || (!self.path.is_empty() && w.contains(&self.path)))
        };
        warned.iter().find(own).map(|w| without_folders(w, self))
    }

    fn slot(&self) -> Value {
        if self.instrument { json!("instrument") } else { json!(0) }
    }
}

/// What was seen of one plugin; an empty column wasn't reached.
#[derive(Default, Debug, PartialEq)]
struct Row {
    loads: String,
    sound: String,
    repeats: String,
    setting: String,
    reopens: String,
    lag: String,
    plays: String,
    window: String,
}

impl Row {
    /// Something here deserves a look.
    fn suspect(&self, plugin: &Plugin) -> bool {
        self.loads != "yes"
            || (plugin.instrument && self.sound == "silent")
            || !matches!(self.sound.as_str(), "yes" | "silent" | "unchanged")
            || self.setting.starts_with(FAILED)
            || self.setting.starts_with("crashed")
            || self.setting.starts_with("stopped")
            || !matches!(self.reopens.as_str(), "same" | "can't tell")
            || self.lag.ends_with("late")
            || self.lag.ends_with("early")
            || self.lag == UNSETTLED
            || !(self.plays.is_empty() || self.plays.starts_with("yes"))
            || !matches!(self.window.as_str(), "" | "yes" | "none")
    }
}

/// The delay left of a plugin that kept reporting another one: it was rendered all the same.
const UNSETTLED: &str = "keeps changing";

/// Whether SoundCraft warned that a plugin's delay kept changing.
fn unsettled(warned: &str) -> bool {
    warned.starts_with("a plugin's latency kept changing")
}

/// How a step that didn't work starts.
const FAILED: &str = "no: ";

/// Runs `p` through each step. `dry` is the test sound as it is without a plugin.
fn check(r: &Runner, p: &Plugin, dry: &[Vec<f32>]) -> Result<Row, String> {
    let mut row = Row::default();
    let bounce = |name: &str| {
        let path = r.file(name).to_string_lossy().into_owned();
        ("file.bounce_mix", json!({"path": path, "start": 0, "end": FRAMES, "bit_depth": "32f", "dither": false}))
    };
    for f in ["first.wav", "again.wav", "before.wav", "changed.wav", "reopened.wav"] {
        let _ = std::fs::remove_file(r.file(f));
    }
    // 1: load it, and render twice.
    let (base, insert) = if p.instrument {
        ("notes.scraft", ("mix.instrument", json!({"track": 1, "plugin": p.id})))
    } else {
        ("sound.scraft", ("mix.insert", json!({"track": 1, "slot": 0, "plugin": p.id})))
    };
    let list = ("mix.plugin_params", json!({"track": 1, "slot": p.slot(), "limit": 1000}));
    let (out, warned) = match r.run(Some(base), &[insert, list, bounce("first.wav"), bounce("again.wav")], Some("one.scraft"), r.timeout)? {
        Ended::Fine(out, warned) => (out, warned),
        bad => {
            row.loads = problem(&bad, p);
            return Ok(row);
        }
    };
    if let Some(why) = p.warning(&warned) {
        row.loads = format!("{FAILED}{why}");
        return Ok(row);
    }
    row.loads = "yes".into();
    let (first, again) = (read_wav(&r.file("first.wav"))?, read_wav(&r.file("again.wav"))?);
    row.sound = sound(&first);
    if !p.instrument && far_apart(dry, &first) <= SAME {
        row.sound = "unchanged".into();
    } else if !p.instrument && row.sound == "yes" {
        row.lag = lag(dry, &first);
    }
    if warned.iter().any(|w| unsettled(w)) {
        row.lag = UNSETTLED.into();
    }
    let repeats = far_apart(&first, &again) <= SAME;
    row.repeats = if repeats { "yes" } else { "no" }.into();
    // 2: open the session again, change a setting, and render that.
    let Some((key, value)) = setting(&answer(&out, "mix.plugin_params")?) else {
        row.setting = "none".into();
        row.reopens = reopened(r, p, "one.scraft", repeats.then_some(&first))?;
        return Ok(row);
    };
    let change = ("mix.insert_params", json!({"track": 1, "slot": p.slot(), "params": {key: value}}));
    // (rendered before and after in one process: some plugins sound different in every process)
    let ended = r.run(Some("one.scraft"), &[bounce("before.wav"), change, bounce("changed.wav")], Some("two.scraft"), r.timeout)?;
    if let Some(bad) = trouble(&ended, p) {
        row.setting = bad;
        return Ok(row);
    }
    let (before, changed) = (read_wav(&r.file("before.wav"))?, read_wav(&r.file("changed.wav"))?);
    row.setting = match (repeats, far_apart(&before, &changed) > SAME) {
        (false, _) => "can't tell",
        (true, true) => "heard",
        (true, false) => "not heard",
    }
    .into();
    // 3: open that session once more: it has to sound as it did.
    row.reopens = reopened(r, p, "two.scraft", repeats.then_some(&changed))?;
    Ok(row)
}

/// Whether the saved `session` still sounds like `was` once it is opened again.
fn reopened(r: &Runner, p: &Plugin, session: &str, was: Option<&Vec<Vec<f32>>>) -> Result<String, String> {
    let path = r.file("reopened.wav");
    let bounce = json!({"path": path.to_string_lossy(), "start": 0, "end": FRAMES, "bit_depth": "32f", "dither": false, "replace": true});
    if let Some(bad) = trouble(&r.run(Some(session), &[("file.bounce_mix", bounce.clone())], None, r.timeout)?, p) {
        return Ok(bad);
    }
    let now = read_wav(&path)?;
    let Some(was) = was else { return Ok("can't tell".into()) };
    let far = far_apart(was, &now);
    if far <= SAME {
        return Ok("same".into());
    }
    // Some plugins only differ from one second, or one process, to the next. Where opening the same
    // session twice doesn't sound the same either, saving it isn't to blame.
    std::thread::sleep(Duration::from_millis(1_100));
    if let Some(bad) = trouble(&r.run(Some(session), &[("file.bounce_mix", bounce)], None, r.timeout)?, p) {
        return Ok(bad);
    }
    Ok(if far_apart(&now, &read_wav(&path)?) > SAME { "can't tell".into() } else { format!("different by up to {:.1} dB", 20.0 * far.log10()) })
}

/// The first setting that isn't a switch or a list, and a value for it well away from its default.
fn setting(list: &Value) -> Option<(String, f64)> {
    list["params"].as_array()?.iter().find_map(|p| {
        if matches!(p["unit"].as_str(), Some("Toggle" | "Choice")) || p["name"].as_str()?.to_lowercase().contains("bypass") {
            return None;
        }
        let (min, max, default) = (p["min"].as_f64()?, p["max"].as_f64()?, p["default"].as_f64()?);
        let steps = p["steps"].as_u64().unwrap_or(0);
        if max <= min || steps == 1 {
            return None;
        }
        let part = if (default - min) / (max - min) > 0.5 { 0.25 } else { 0.75 };
        Some((p["id"].as_str()?.to_owned(), min + part * (max - min)))
    })
}

/// What went wrong in a later step, if anything: the plugin can load once and not the next time.
fn trouble(ended: &Ended, p: &Plugin) -> Option<String> {
    match ended {
        Ended::Fine(_, warned) => p.warning(warned).map(|why| format!("{FAILED}{why}")),
        bad => Some(problem(bad, p)),
    }
}

/// How a process that didn't end well is reported: no folder of this computer is named. What was warned of about the
/// plugin says more than the error, which can be that nothing has its id.
fn problem(ended: &Ended, p: &Plugin) -> String {
    match ended {
        Ended::Fine(..) => "yes".into(),
        Ended::Error(why, warned) => format!("{FAILED}{}", p.warning(warned).unwrap_or_else(|| without_folders(why, p))),
        Ended::Crashed(how) => format!("crashed ({how})"),
        Ended::TimedOut => "stopped at the time limit".into(),
    }
}

/// `text` with the plugin's file by its name only, and the home folder left out.
fn without_folders(text: &str, p: &Plugin) -> String {
    let folder = Path::new(&p.path).parent().and_then(Path::to_str).map(str::to_owned);
    let homes = ["USERPROFILE", "HOME"].into_iter().filter_map(|home| std::env::var(home).ok());
    let text = folder.into_iter().chain(homes).filter(|f| f.len() > 3).fold(text.to_owned(), |text, folder| replace_folder(&text, &folder));
    // A folder that is still there is one nothing here knows: the text says too much.
    if text.contains(":\\") || text.contains("/Users/") || text.contains("/home/") { "(names a folder)".into() } else { text }
}

/// `text` with `…` for `folder`, however its letters and slashes are written.
fn replace_folder(text: &str, folder: &str) -> String {
    let same = |s: &str| s.replace('\\', "/").to_ascii_lowercase();
    let (low, folder) = (same(text), same(folder));
    let (mut out, mut from) = (String::new(), 0);
    // (neither change moves a byte, so what is found in `low` is there in `text`)
    while let Some(at) = low[from..].find(&folder) {
        out.push_str(&text[from..from + at]);
        out.push('…');
        from += at + folder.len();
    }
    out + &text[from..]
}

fn sound(channels: &[Vec<f32>]) -> String {
    let all = || channels.iter().flatten();
    if all().any(|s| !s.is_finite()) {
        return "not a number".into();
    }
    match all().fold(0.0f32, |a, s| a.max(s.abs())) {
        peak if peak < 1e-5 => "silent".into(),
        peak if peak > 8.0 => format!("very loud ({:+.0} dB)", 20.0 * peak.log10()),
        _ => "yes".into(),
    }
}

/// The largest difference between two renders; endless when one is longer or holds no number.
pub(super) fn far_apart(a: &[Vec<f32>], b: &[Vec<f32>]) -> f32 {
    if a.len() != b.len() || a.iter().zip(b).any(|(a, b)| a.len() != b.len()) {
        return f32::INFINITY;
    }
    a.iter().flatten().zip(b.iter().flatten()).fold(0.0f32, |far, (a, b)| {
        let d = (a - b).abs();
        if d.is_finite() { far.max(d) } else { f32::INFINITY }
    })
}

/// How many samples late (or early) the sound comes out, by where it matches `dry` best. The bounce
/// makes up for the delay a plugin reports, so anything left is a wrong report, or an effect that
/// lets nothing but a delayed sound through. The two or three samples a filter moves a sound by are none.
fn lag(dry: &[Vec<f32>], wet: &[Vec<f32>]) -> String {
    const WINDOW: usize = 2_048;
    let (Some(dry), Some(wet)) = (dry.first(), wet.first()) else { return "can't tell".into() };
    let start = MAX_LAG + 4_096;
    let Some(want) = dry.get(start..start + WINDOW) else { return "can't tell".into() };
    let energy = |s: &[f32]| s.iter().map(|x| f64::from(*x).powi(2)).sum::<f64>();
    let ours = energy(want);
    let best = (0..=2 * MAX_LAG)
        .filter_map(|k| {
            let at = start + k - MAX_LAG;
            let got = wet.get(at..at + WINDOW)?;
            let dot: f64 = want.iter().zip(got).map(|(a, b)| f64::from(*a) * f64::from(*b)).sum();
            let scale = (ours * energy(got)).sqrt();
            (scale > 0.0).then(|| (dot.abs() / scale, k))
        })
        .max_by(|a, b| a.0.total_cmp(&b.0));
    match best {
        Some((match_, k)) if match_ > 0.8 => match k.abs_diff(MAX_LAG) {
            0..=3 => "none".into(),
            n if k > MAX_LAG => format!("{n} samples late"),
            n => format!("{n} samples early"),
        },
        _ => "can't tell".into(),
    }
}

/// The channels of a 32-bit float WAV, as the bounce writes it.
pub(super) fn read_wav(path: &Path) -> Result<Vec<Vec<f32>>, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("the bounce can't be read: {e}"))?;
    parse_wav(&bytes).ok_or_else(|| "the bounce isn't a 32-bit float WAV".to_owned())
}

fn parse_wav(bytes: &[u8]) -> Option<Vec<Vec<f32>>> {
    let u16_at = |b: &[u8], at: usize| Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?));
    let mut rest = bytes.strip_prefix(b"RIFF")?.get(4..)?.strip_prefix(b"WAVE")?;
    let mut channels = 0;
    while let Some((head, body)) = rest.split_at_checked(8) {
        let len = usize::try_from(u32::from_le_bytes(head[4..].try_into().ok()?)).ok()?;
        let chunk = body.get(..len)?;
        match &head[..4] {
            b"fmt " => {
                // 3 is float; 0xFFFE says that the real tag comes later.
                let tag = u16_at(chunk, if u16_at(chunk, 0)? == 0xFFFE { 24 } else { 0 })?;
                channels = (tag == 3 && u16_at(chunk, 14)? == 32).then(|| usize::from(u16_at(chunk, 2).unwrap_or(0)))?;
            }
            b"data" if channels > 0 => {
                let samples: Vec<f32> = chunk.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect();
                return Some((0..channels).map(|c| samples.iter().skip(c).step_by(channels).copied().collect()).collect());
            }
            _ => {}
        }
        rest = body.get(len + len % 2..)?;
    }
    None
}

/// Two seconds of noise, with a tone in the second one, as a 16-bit WAV. [`lag`] looks at the first:
/// a tone matches itself at every turn, and noise only where it is.
fn test_sound() -> Vec<u8> {
    let mut seed = 0x2545_f491u32;
    let mut noise = || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed as f32 / u32::MAX as f32 - 0.5
    };
    let mut data = Vec::new();
    for i in 0..2 * RATE {
        let t = i as f32 / RATE as f32;
        for hz in [220.0, 330.0] {
            let tone = if t < 1.0 { 0.0 } else { 0.2 * (std::f32::consts::TAU * hz * t).sin() };
            let s = tone + 0.3 * noise();
            data.extend_from_slice(&((s * 32_767.0) as i16).to_le_bytes());
        }
    }
    let len = data.len() as u32;
    let mut wav = Vec::with_capacity(data.len() + 44);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(len + 36).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    for half in [1u16, 2] {
        wav.extend_from_slice(&half.to_le_bytes());
    }
    wav.extend_from_slice(&RATE.to_le_bytes());
    wav.extend_from_slice(&(RATE * 4).to_le_bytes());
    for half in [4u16, 16] {
        wav.extend_from_slice(&half.to_le_bytes());
    }
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&len.to_le_bytes());
    wav.extend_from_slice(&data);
    wav
}

/// Makes the two sessions every plugin starts from, and returns the test sound as they render it.
fn prepare(r: &Runner) -> Result<Vec<Vec<f32>>, String> {
    let fine = |ended| match ended {
        Ended::Fine(out, _) => Ok(out),
        bad => Err(format!("soundcraft-cli couldn't make the test session: {bad:?}")),
    };
    std::fs::write(r.file("sound.wav"), test_sound()).map_err(|e| e.to_string())?;
    let new = || ("session.new", json!({"sample_rate": RATE}));
    let track = |kind: &str| ("track.new", json!({"kind": kind, "format": "stereo"}));
    let sound = r.file("sound.wav").to_string_lossy().into_owned();
    let dry = r.file("dry.wav").to_string_lossy().into_owned();
    let import = ("file.import_audio", json!({"path": sound, "track": 1, "new_tracks": false}));
    let bounce = ("file.bounce_mix", json!({"path": dry, "start": 0, "end": FRAMES, "bit_depth": "32f", "dither": false}));
    fine(r.run(None, &[new(), track("audio"), import, bounce], Some("sound.scraft"), r.timeout)?)?;
    let clip = ("midi.new_clip", json!({"track": 1, "start": 0, "length": 2 * RATE}));
    let out = fine(r.run(None, &[new(), track("instrument"), clip], Some("clip.scraft"), r.timeout)?)?;
    let clip = answer(&out, "midi.new_clip")?["clip"].clone();
    let note = |pitch: u8| ("midi.note_add", json!({"clip": clip, "pitch": pitch, "start_ticks": 0, "length_ticks": 1_440}));
    fine(r.run(Some("clip.scraft"), &[note(48), note(60), note(64)], Some("notes.scraft"), r.timeout)?)?;
    read_wav(&r.file("dry.wav"))
}

/// One line of the table; a bar or a line break in a name can't break it.
fn line(p: &Plugin, row: &Row) -> String {
    let plugin = [&p.name, &p.vendor, &p.version, &p.format];
    let seen = [&row.loads, &row.sound, &row.repeats, &row.setting, &row.reopens, &row.lag, &row.plays, &row.window];
    let cells = plugin.into_iter().chain(seen);
    cells.fold(String::from("|"), |mut line, cell| {
        let cell = cell.split_whitespace().collect::<Vec<_>>().join(" ").replace('|', "\\|");
        let _ = write!(line, " {} |", if cell.is_empty() { "–" } else { &cell });
        line
    })
}

const HEADER: &str = concat!(
    "| Plugin | Maker | Version | Format | Loads | Sound | Repeats | Setting | Reopens | Delay left | Plays | Window |\n",
    "|---|---|---|---|---|---|---|---|---|---|---|---|\n"
);

/// `soundcraft-cli` from an optimized build, built first when none was named.
pub(super) fn cli(named: Option<PathBuf>) -> Result<PathBuf, String> {
    match named {
        Some(cli) => std::path::absolute(cli).map_err(|e| e.to_string()),
        None => build("soundcraft-cli"),
    }
}

/// Where `soundcraft-cli` is, and the app or why there is none. What wasn't named is built first,
/// except the app of a named `soundcraft-cli`: that is the one beside it.
fn programs(o: &Options) -> Result<(PathBuf, Result<PathBuf, String>), String> {
    let whole = |path: &Path| std::path::absolute(path).map_err(|e| e.to_string());
    let cli = cli(o.cli.clone())?;
    let app = match (&o.app, &o.cli) {
        (Some(app), _) if app == Path::new("none") => Err("--app none was given".into()),
        (Some(app), _) => Ok(program_of(whole(app)?)),
        (None, None) => Ok(build("soundcraft")?),
        (None, Some(_)) => ["soundcraft", "SoundCraft"]
            .iter()
            .map(|name| cli.with_file_name(format!("{name}{}", std::env::consts::EXE_SUFFIX)))
            .find(|app| app.is_file())
            .ok_or_else(|| "there is no SoundCraft beside the named soundcraft-cli; name one with --app".into()),
    };
    Ok((cli, app))
}

/// The program of `app`, which is a folder on macOS when it is named as Finder shows it.
fn program_of(app: PathBuf) -> PathBuf {
    let inside = app.join("Contents/MacOS/SoundCraft");
    if inside.is_file() { inside } else { app }
}

/// `program` from an optimized build.
fn build(program: &str) -> Result<PathBuf, String> {
    let out = Command::new(super::cargo_bin())
        .args(["build", "--release", "-p", program, "--message-format=json-render-diagnostics"])
        .current_dir(super::root())
        .stderr(Stdio::inherit())
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(format!("{program} couldn't be built"));
    }
    built(&String::from_utf8_lossy(&out.stdout), program).ok_or_else(|| format!("cargo names no {program} it built"))
}

/// Where cargo says it put `program`: its settings can name another folder or target.
fn built(messages: &str, program: &str) -> Option<PathBuf> {
    messages.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()).find_map(|m| {
        let ours = m["reason"] == "compiler-artifact" && m["target"]["name"] == program;
        ours.then(|| m["executable"].as_str().map(PathBuf::from))?
    })
}

pub fn run(args: &[String]) -> Result<(), String> {
    let o = Options::parse(args)?;
    let dir = std::path::absolute(&o.out).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let (cli, app) = programs(&o)?;
    remove_stopped_runs(&dir);
    let (work, running) = work_folder(&dir)?;
    if let Some(user) = user_settings_dir(|name| std::env::var_os(name)) {
        match add_user_folders(&work.join(SETTINGS), &user) {
            Ok(0) => {}
            Ok(n) => println!("searching {n} plugin folder(s) added in SoundCraft"),
            Err(e) => eprintln!("couldn't take the plugin folders added in SoundCraft: {e}"),
        }
    }
    let r = Runner { cli, dir: work, timeout: o.timeout };
    let done = check_all(&r, &o, app, &dir.join("results.md"));
    drop(running);
    remove_run(&r.dir);
    done
}

/// The folder the app and `soundcraft-cli` keep the user's settings in, where the folders added in
/// the app are saved (`plugins.json`), found as the CLI finds it. `None` when the platform's
/// variable is not set.
fn user_settings_dir(env: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    if let Some(dir) = env("SOUNDCRAFT_CONFIG_DIR") {
        return (!dir.is_empty()).then(|| PathBuf::from(dir));
    }
    if cfg!(target_os = "macos") {
        env("HOME").map(|h| PathBuf::from(h).join("Library/Application Support/SoundCraft"))
    } else if cfg!(windows) {
        env("APPDATA").map(|a| PathBuf::from(a).join("SoundCraft"))
    } else {
        env("XDG_CONFIG_HOME").map(PathBuf::from).or_else(|| env("HOME").map(|h| PathBuf::from(h).join(".config"))).map(|c| c.join("soundcraft"))
    }
}

/// Gives the run the plugin folders the user added in the app: a `plugins.json` in its own settings
/// folder `settings` holding the `folders` of the user's (`user/plugins.json`), which the scan's
/// `soundcraft-cli` searches as the app does. The user's other marks (hidden plugins, formats
/// switched off) stay out, so every plugin they added is still checked. Returns how many folders
/// were taken.
fn add_user_folders(settings: &Path, user: &Path) -> Result<usize, String> {
    let source = user.join("plugins.json");
    let text = match std::fs::read_to_string(&source) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(format!("{}: {e}", source.display())),
    };
    let marks: Value = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", source.display()))?;
    let Some(folders) = marks.get("folders").and_then(Value::as_array).filter(|f| !f.is_empty()) else { return Ok(0) };
    let target = settings.join("plugins.json");
    std::fs::write(&target, json!({"folders": folders}).to_string()).map_err(|e| format!("{}: {e}", target.display()))?;
    Ok(folders.len())
}

/// The file in a run's folder that the run keeps locked: the system lets go of it however the run ends.
const RUNNING: &str = "running";
/// What is in it, which tells a run's folder from somebody's own.
const OURS: &str = "SoundCraft's plugin check made this folder and deletes it with everything in it.\n";
/// The folder for the run's settings, in the run's folder.
pub(super) const SETTINGS: &str = "settings";

/// Removes the folders in `dir` of runs that were stopped (Ctrl-C, a closed terminal) and couldn't
/// do it themselves. One whose file is locked belongs to a run still going, and one whose file doesn't
/// say it is ours is somebody's own, or a run's that is just starting: it writes that once it has the lock.
pub(super) fn remove_stopped_runs(dir: &Path) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let work = entry.path();
        if !entry.file_name().to_string_lossy().starts_with("run-") || !entry.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let mut running = match std::fs::OpenOptions::new().read(true).write(true).open(work.join(RUNNING)) {
            Ok(running) => running,
            Err(e) => {
                if e.kind() != std::io::ErrorKind::NotFound {
                    eprintln!("couldn't look at {}, so it stays: {e}", work.display());
                }
                continue;
            }
        };
        let mut said = vec![0; OURS.len()];
        let ours = running.try_lock().is_ok() && running.read_exact(&mut said).is_ok() && said == OURS.as_bytes();
        drop(running);
        if ours {
            remove_run(&work);
        }
    }
}

/// Removes a run's folder, or says why it can't. What marks it as a run's goes last, so the next run tries again.
pub(super) fn remove_run(work: &Path) {
    let remove = || -> std::io::Result<()> {
        for entry in std::fs::read_dir(work)? {
            let entry = entry?;
            if entry.file_name() == RUNNING {
                continue;
            }
            if entry.file_type()?.is_dir() { std::fs::remove_dir_all(entry.path())? } else { std::fs::remove_file(entry.path())? }
        }
        std::fs::remove_file(work.join(RUNNING))?;
        std::fs::remove_dir(work)
    };
    if let Err(e) = remove() {
        eprintln!("couldn't remove {}: {e}", work.display());
    }
}

/// A new folder in `dir` for the run's own files. Never one that is there: that may be somebody's,
/// or of a run still going, and an old scan would leave out a plugin that couldn't load then.
/// The file that comes with it is its [`RUNNING`], locked until it is dropped.
pub(super) fn work_folder(dir: &Path) -> Result<(PathBuf, std::fs::File), String> {
    for n in 1..1_000 {
        let work = dir.join(format!("run-{}-{n}", std::process::id()));
        match std::fs::create_dir(&work) {
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(format!("{}: {e}", work.display())),
            Ok(()) => {
                let start = || -> std::io::Result<std::fs::File> {
                    let mut running = std::fs::File::create(work.join(RUNNING))?;
                    // Where files can't be locked, the folder of a stopped run stays.
                    let _ = running.lock();
                    running.write_all(OURS.as_bytes())?;
                    std::fs::create_dir(work.join(SETTINGS))?;
                    Ok(running)
                };
                return match start() {
                    Ok(running) => Ok((work, running)),
                    Err(e) => {
                        let _ = std::fs::remove_dir_all(&work);
                        Err(format!("{}: {e}", work.display()))
                    }
                };
            }
        }
    }
    Err(format!("{} is full of old runs", dir.display()))
}

/// Puts `text` at `table` in one step: the file is made in the run's folder and moved over what is
/// there, so a reader or a run stopped halfway never sees half a table, and a link in its place is
/// replaced, not written through.
fn publish(r: &Runner, table: &Path, text: &str) -> Result<(), String> {
    let new = r.file("results.md");
    std::fs::write(&new, text).and_then(|()| std::fs::rename(&new, table)).map_err(|e| format!("{}: {e}", table.display()))
}

/// Finds the plugins, runs each through its steps and writes `table`.
fn check_all(r: &Runner, o: &Options, app: Result<PathBuf, String>, table: &Path) -> Result<(), String> {
    let dry = prepare(r)?;
    // The first scan loads every plugin file; its result is kept for the processes that follow.
    println!("scanning");
    let long = o.timeout.max(Duration::from_secs(3_600));
    let scan = r.run(None, &[("plugins.list", json!({"all": true, "scan": true}))], None, long)?;
    let Ended::Fine(out, _) = scan else {
        return Err(format!("the scan didn't finish: {scan:?}"));
    };
    let list = answer(&out, "plugins.list")?;
    let mut plugins: Vec<Plugin> = list["plugins"].as_array().into_iter().flatten().filter_map(Plugin::read).collect();
    if let Some(only) = &o.only {
        plugins.retain(|p| [&p.name, &p.vendor, &p.id].iter().any(|t| t.to_lowercase().contains(only.as_str())));
        if plugins.is_empty() {
            return Err(format!("no installed plugin has \"{only}\" in its name, maker or id"));
        }
    }
    plugins.sort_by(|a, b| (&a.vendor, &a.name, &a.format).cmp(&(&b.vendor, &b.name, &b.format)));
    let app = app.and_then(|exe| live::App::try_out(r, exe, long));
    let note = match &app {
        Ok(app) if app.device => "Plays and Window: tried in the app, through this computer's sound device.".to_owned(),
        Ok(_) => "Plays and Window: tried in the app. It found no sound device, so whether a plugin keeps up with one was skipped.".to_owned(),
        Err(why) => {
            let why = replace_folder(why, &r.dir.to_string_lossy());
            format!("Plays and Window were skipped, because the app can't be used: {}", why.split_whitespace().collect::<Vec<_>>().join(" "))
        }
    };
    println!("{note}");
    let mut text = format!("{} {}\n\n{note}\n\n{HEADER}", std::env::consts::OS, std::env::consts::ARCH);
    let mut suspects = Vec::new();
    let count = plugins.len();
    for (i, p) in plugins.iter().enumerate() {
        let mut row = check(r, p, &dry).unwrap_or_else(|e| Row {
            loads: format!("couldn't be checked: {}", without_folders(&replace_folder(&e, &r.dir.to_string_lossy()), p)),
            ..Row::default()
        });
        if row.loads == "yes"
            && let Ok(app) = &app
        {
            let seen = app.check(r, p, "one.scraft");
            (row.plays, row.window) = (seen.plays, seen.window);
        }
        let line = line(p, &row);
        println!("{}/{count} {line}", i + 1);
        let _ = writeln!(text, "{line}");
        if row.suspect(p) {
            suspects.push(line);
        }
        // Written as it goes: a run stopped halfway keeps what it has.
        publish(r, table, &text)?;
    }
    let failures: Vec<&Value> = list["failures"].as_array().into_iter().flatten().collect();
    let _ = write!(text, "\n{count} plugins, {} to look at, {} files that didn't load in the scan.\n", suspects.len(), failures.len());
    if !suspects.is_empty() {
        let _ = write!(text, "\n## To look at\n\n{HEADER}{}\n", suspects.join("\n"));
    }
    for f in failures {
        let name = f["path"].as_str().map(Path::new).and_then(Path::file_name).map(|n| n.to_string_lossy()).unwrap_or_default();
        let _ = write!(text, "\n- {} `{name}` didn't load.", f["format"].as_str().unwrap_or_default());
    }
    publish(r, table, &text)?;
    println!("{count} plugins, {} to look at: {}", suspects.len(), table.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plugin() -> Plugin {
        let v = json!({"id": "vst3:1", "name": "A | B", "vendor": "Us", "version": "1", "format": "vst3", "kind": "effect", "path": "/plugins/ours/a.vst3"});
        Plugin::read(&v).unwrap()
    }

    /// The test sound with `late` samples of silence before it, as two channels.
    fn delayed(late: usize) -> Vec<Vec<f32>> {
        let wav = test_sound();
        let samples: Vec<f32> = wav[44..].as_chunks::<2>().0.iter().map(|b| f32::from(i16::from_le_bytes(*b)) / 32_768.0).collect();
        (0..2)
            .map(|c| {
                let mut out = vec![0.0; late];
                out.extend(samples.iter().skip(c).step_by(2));
                out.resize(FRAMES, 0.0);
                out
            })
            .collect()
    }

    #[test]
    fn a_delay_left_over_is_measured() {
        let dry = delayed(0);
        assert_eq!(lag(&dry, &dry), "none");
        assert_eq!(lag(&dry, &delayed(2)), "none", "a filter may move it that much");
        assert_eq!(lag(&dry, &delayed(480)), "480 samples late");
        assert_eq!(lag(&delayed(64), &dry), "64 samples early");
        let upside_down: Vec<Vec<f32>> = dry.iter().map(|c| c.iter().map(|s| -0.5 * s).collect()).collect();
        assert_eq!(lag(&dry, &upside_down), "none");
        assert_eq!(lag(&dry, &vec![vec![0.0; FRAMES]; 2]), "can't tell");
    }

    #[test]
    fn an_answer_is_found_among_a_plugins_own_output() {
        assert_eq!(answer("a: {\"x\":1}\n", "a").unwrap()["x"], 1);
        assert_eq!(answer("loading...\nnoise a: x\nb: {}\nmore noise a: {\"x\":2}\n", "a").unwrap()["x"], 2);
        assert!(answer("b: {}\n", "a").unwrap_err().contains("no answer"));
        assert!(answer("a: nope\n", "a").unwrap_err().starts_with("a: "));
    }

    #[test]
    fn a_table_replaces_what_is_there() {
        let dir = std::env::temp_dir().join(format!("xtask-table-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let r = Runner { cli: PathBuf::new(), dir: dir.clone(), timeout: Duration::from_secs(1) };
        let (table, other) = (dir.join("table.md"), dir.join("other.md"));
        std::fs::write(&other, "mine").unwrap();
        publish(&r, &table, "one").unwrap();
        publish(&r, &table, "two").unwrap();
        assert_eq!(std::fs::read_to_string(&table).unwrap(), "two");
        assert!(!r.file("results.md").exists(), "nothing is left of the file it was made in");
        assert_eq!(std::fs::read_to_string(&other).unwrap(), "mine");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn renders_are_compared_whole() {
        let a = vec![vec![0.0, 0.5], vec![0.0, 0.5]];
        let mut b = a.clone();
        b[1][1] = 0.25;
        assert_eq!(far_apart(&a, &a), 0.0);
        assert_eq!(far_apart(&a, &b), 0.25);
        assert_eq!(far_apart(&a, &a[..1]), f32::INFINITY);
        b[1][1] = f32::NAN;
        assert_eq!(far_apart(&a, &b), f32::INFINITY);
        assert_eq!(sound(&b), "not a number");
        assert_eq!(sound(&a), "yes");
        assert_eq!(sound(&[vec![0.0; 9]]), "silent");
        assert_eq!(sound(&[vec![100.0]]), "very loud (+40 dB)");
    }

    #[test]
    fn a_float_wav_is_read_and_a_damaged_one_refused() {
        let mut wav = b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x03\0\x02\0".to_vec();
        wav.extend_from_slice(&[0; 10]);
        wav.extend_from_slice(&32u16.to_le_bytes());
        wav.extend_from_slice(b"junk\x01\0\0\0!\0data\x10\0\0\0");
        for s in [0.1f32, 0.2, 0.3, 0.4] {
            wav.extend_from_slice(&s.to_le_bytes());
        }
        assert_eq!(parse_wav(&wav), Some(vec![vec![0.1, 0.3], vec![0.2, 0.4]]));
        for end in 0..wav.len() {
            assert_eq!(parse_wav(&wav[..end]), None, "{end} bytes");
        }
        assert_eq!(parse_wav(&test_sound()), None, "16-bit");
        wav[20] = 1;
        assert_eq!(parse_wav(&wav), None, "32-bit whole numbers");
    }

    #[test]
    fn the_setting_changed_is_a_plain_one_well_off_its_default() {
        let list = json!({"params": [
            {"id": "0", "name": "Bypass", "unit": "None", "min": 0.0, "max": 1.0, "default": 0.0, "steps": null},
            {"id": "1", "name": "On", "unit": "Toggle", "min": 0.0, "max": 1.0, "default": 0.0, "steps": 1},
            {"id": "2", "name": "Broken", "unit": "None", "min": null, "max": 1.0, "default": 0.0, "steps": null},
            {"id": "3", "name": "Mix", "unit": "Percent", "min": 0.0, "max": 100.0, "default": 100.0, "steps": null},
        ]});
        assert_eq!(setting(&list), Some(("3".into(), 25.0)));
        assert_eq!(setting(&json!({"params": []})), None);
    }

    #[test]
    fn a_silent_instrument_needs_a_listen_even_when_the_bounces_match() {
        let mut row = Row { loads: "yes".into(), sound: sound(&[vec![0.0; 64]]), repeats: "yes".into(), reopens: "same".into(), ..Row::default() };
        let instrument = Plugin::read(&json!({"format":"au","kind":"instrument"})).unwrap();
        let effect = Plugin::read(&json!({"format":"au","kind":"effect"})).unwrap();
        assert!(!row.suspect(&effect));
        assert!(row.suspect(&instrument));
        row.sound = sound(&[vec![0.0002; 64]]);
        assert!(!row.suspect(&instrument));
    }

    #[test]
    fn a_row_names_no_folder_and_keeps_its_columns() {
        let p = plugin();
        let why = Ended::Error("mix.insert: /plugins/ours/a.vst3 can't be loaded\nsee above".into(), vec![]);
        let row = Row { loads: problem(&why, &p), ..Row::default() };
        assert!(row.suspect(&p));
        assert_eq!(line(&p, &row), "| A \\| B | Us | 1 | vst3 | no: mix.insert: …/a.vst3 can't be loaded see above | – | – | – | – | – | – | – |");
        assert!(HEADER.lines().all(|l| l.matches('|').count() == 13));
        assert_eq!(problem(&Ended::TimedOut, &p), "stopped at the time limit");
    }

    #[test]
    fn only_a_warning_about_the_plugin_itself_counts() {
        let p = plugin();
        let about = |w: &str| p.warning(&["cannot load VST3 plugin /plugins/ours/other.vst3: bad file".into(), w.into()]);
        assert_eq!(about("VST3 plugin /elsewhere/b.vst3 took 5.0 s to scan"), None);
        assert_eq!(about("clap plugin: vst3:1 licensed to somebody"), None);
        // The hosts' two messages for a scan helper that answered and then ended badly.
        let file = "plugin /plugins/ours/a.vst3 answered the scan";
        assert_eq!(about(&format!("VST3 {file}, then ended abnormally (exit code 3); its answer is used")), None);
        assert_eq!(about(&format!("CLAP {file} but did not exit within 10 s; stopped, its answer is used")), None);
        assert_eq!(about("vst3:1: it can't start").as_deref(), Some("vst3:1: it can't start"));
        assert_eq!(about("cannot load VST3 plugin /plugins/ours/a.vst3: bad file").as_deref(), Some("cannot load VST3 plugin …/a.vst3: bad file"));
        let ended = Ended::Fine(String::new(), vec!["vst3:1: it can't start".into()]);
        assert_eq!(trouble(&ended, &p).as_deref(), Some("no: vst3:1: it can't start"));
        assert_eq!(trouble(&Ended::Fine(String::new(), vec![]), &p), None);
        let unknown = |warned: &str| problem(&Ended::Error("mix.insert: unknown plugin `vst3:1`".into(), vec![warned.into()]), &p);
        assert_eq!(unknown("vst3:1: cannot read plugin info (x)"), "no: vst3:1: cannot read plugin info (x)");
        assert_eq!(unknown("vst3:2: cannot read plugin info (x)"), "no: mix.insert: unknown plugin `vst3:1`");
        let settling = "a plugin's latency kept changing on the first block; the render may not line up with the timeline";
        assert_eq!(about(settling), None, "it loaded and was rendered");
        assert!(unsettled(settling));
        assert!(Row { loads: "yes".into(), sound: "yes".into(), reopens: "same".into(), setting: "no: x".into(), ..Row::default() }.suspect(&p));
    }

    #[test]
    fn folders_are_left_out_however_they_are_written() {
        assert_eq!(replace_folder(r"é C:\Plug Ins\Us\a.vst3, c:/plug ins/us/b", r"C:\Plug Ins\us"), r"é …\a.vst3, …/b");
        assert_eq!(without_folders(r"no D:\Elsewhere\x.dll", &plugin()), "(names a folder)");
    }

    #[test]
    fn the_reason_is_the_clis_own_and_the_built_one_is_cargos() {
        #[cfg(unix)]
        let one: ExitStatus = std::os::unix::process::ExitStatusExt::from_raw(1 << 8);
        #[cfg(windows)]
        let one: ExitStatus = std::os::windows::process::ExitStatusExt::from_raw(1);
        let err = "warning: x\nerror: no such plugin\nerror: clap plugin: bye\n";
        assert_eq!(ended(one, String::new(), err), Ended::Error("no such plugin".into(), vec!["x".into()]));
        assert_eq!(ended(one, String::new(), "error: clap plugin: bye\n"), Ended::Crashed("exit code 0x1".into()));
        let messages = r#"{"reason":"compiler-artifact","target":{"name":"serde"},"executable":null}
{"reason":"compiler-artifact","target":{"name":"soundcraft-cli"},"executable":null}
{"reason":"compiler-artifact","target":{"name":"soundcraft-cli"},"executable":"/t/x/release/soundcraft-cli"}
{"reason":"build-finished","success":true}"#;
        assert_eq!(built(messages, "soundcraft-cli"), Some("/t/x/release/soundcraft-cli".into()));
        assert_eq!(built(messages, "soundcraft"), None);
    }

    /// What a run does with a process that hangs and its helper, using this test program as both.
    #[test]
    fn a_process_that_hangs_is_stopped() {
        const TEST: [&str; 2] = ["--exact", "plugins::tests::a_process_that_hangs_is_stopped"];
        match std::env::var("XTASK_TEST_HANG").as_deref() {
            Ok("helper") => {
                for i in 0..600 {
                    std::fs::write("beat.txt", i.to_string()).unwrap();
                    std::thread::sleep(Duration::from_millis(100));
                }
                return;
            }
            Ok(_) => {
                Command::new(std::env::current_exe().unwrap()).args(TEST).env("XTASK_TEST_HANG", "helper").status().unwrap();
                return;
            }
            Err(_) => {}
        }
        let dir = std::env::temp_dir().join(format!("xtask-plugins-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let r = Runner { cli: std::env::current_exe().unwrap(), dir: dir.clone(), timeout: Duration::ZERO };
        let mut c = Command::new(&r.cli);
        c.args(TEST).env("XTASK_TEST_HANG", "1").current_dir(&dir);
        let began = Instant::now();
        assert_eq!(r.wait(c, Duration::from_secs(3)).unwrap(), Ended::TimedOut);
        assert!(began.elapsed() < Duration::from_secs(30));
        let beat = || std::fs::read(dir.join("beat.txt")).expect("the helper ran");
        let last = beat();
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(beat(), last, "the helper still runs");
        let mut c = Command::new(&r.cli);
        c.arg("--no-such-option");
        assert!(matches!(r.wait(c, Duration::from_secs(30)).unwrap(), Ended::Crashed(_) | Ended::Error(..)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_run_has_a_folder_of_its_own_and_plugin_folders_are_whole() {
        let dir = std::env::temp_dir().join(format!("xtask-plugins-work-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let ((a, stopped), (b, _going)) = (work_folder(&dir).unwrap(), work_folder(&dir).unwrap());
        assert_ne!(a, b, "one that is there is left alone");
        assert!(a.join("settings").is_dir() && b.join("settings").is_dir());
        let theirs = dir.join("run-1");
        std::fs::create_dir_all(theirs.join("settings")).unwrap();
        std::fs::write(theirs.join("running"), "5 km\n").unwrap();
        // One that an earlier try couldn't take away whole, and one that has just been made.
        let (left, new) = (dir.join("run-2"), dir.join("run-3"));
        for (folder, said) in [(&left, OURS), (&new, "")] {
            std::fs::create_dir(folder).unwrap();
            std::fs::write(folder.join("running"), said).unwrap();
        }
        // (a program another test starts right now holds a copy of the open file for a moment, and the lock with it)
        stopped.unlock().unwrap();
        drop(stopped);
        remove_stopped_runs(&dir);
        assert!(!a.exists() && !left.exists(), "a stopped run's folder goes, also what is left of one");
        assert!(new.is_dir(), "a run may be starting there");
        assert!(b.is_dir() && theirs.is_dir(), "a run still going and a folder that isn't ours stay");
        let _ = std::fs::remove_dir_all(&dir);
        let here = std::env::current_dir().unwrap();
        let list = std::env::join_paths([Path::new("ours"), &dir]).unwrap();
        assert_eq!(std::env::split_paths(&whole_paths(&list).unwrap()).collect::<Vec<_>>(), [here.join("ours"), dir]);
    }

    /// The folders the user added in the app reach the run's scan, and their other marks don't.
    #[test]
    fn the_folders_a_user_added_in_the_app_are_searched_by_a_run() {
        let root = std::env::temp_dir().join(format!("xtask-plugins-folders-{}", std::process::id()));
        let (user, run) = (root.join("user"), root.join("run").join(SETTINGS));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&user).unwrap();
        std::fs::create_dir_all(&run).unwrap();
        assert_eq!(add_user_folders(&run, &user), Ok(0), "nothing added: no file is made");
        assert!(!run.join("plugins.json").exists());
        let folders = json!(["clap:/opt/plugins/clap", "vst3:/opt/plugins/vst3"]);
        std::fs::write(user.join("plugins.json"), json!({"folders": folders, "hidden": ["vst3:x"], "formats_off": ["au"]}).to_string()).unwrap();
        assert_eq!(add_user_folders(&run, &user), Ok(2));
        let written: Value = serde_json::from_str(&std::fs::read_to_string(run.join("plugins.json")).unwrap()).unwrap();
        assert_eq!(written["folders"], folders);
        assert!(written.get("hidden").is_none() && written.get("formats_off").is_none(), "the user's marks stay out of the check: {written}");
        let _ = std::fs::remove_dir_all(root);
    }

    /// The folder the app keeps its settings in follows `SOUNDCRAFT_CONFIG_DIR`, else the
    /// platform's own place; with neither there is no folder to read.
    #[test]
    fn the_user_settings_folder_is_found_as_the_cli_finds_it() {
        let named = |value: &'static str| user_settings_dir(move |name| (name == "SOUNDCRAFT_CONFIG_DIR").then(|| OsString::from(value)));
        assert_eq!(named("/tmp/soundcraft-settings").as_deref(), Some(Path::new("/tmp/soundcraft-settings")));
        assert_eq!(user_settings_dir(|_| None), None);
    }

    #[test]
    fn options_are_read() {
        let args = |a: &[&str]| Options::parse(&a.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>());
        let o = args(&["--only", "Reverb", "--timeout", "5"]).unwrap();
        assert_eq!((o.only.as_deref(), o.timeout), (Some("reverb"), Duration::from_secs(5)));
        for bad in [&["--timeout", "0"][..], &["--timeout", "18446744073709551615"], &["--timeout"], &["--wat", "1"]] {
            assert!(args(bad).is_err(), "{bad:?}");
        }
    }
}
