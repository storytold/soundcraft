//! How big a session this computer can play: `cargo xtask bench`.
//!
//! - `tracks`: how many copies of the demo song's tracks mix in time for every buffer.
//! - `memory`: how much memory a session of long recordings takes to open and mix.
//! - `routing`: how much of each buffer's time a vocal mix with nested buses and returns takes (only when named).
//!
//! Close other programs first: they share the caches and cores, so a busy computer plays fewer tracks.

mod memory;
mod routing;

use serde_json::json;
use soundcraft_mix::MixEngine;
use soundcraft_model::{Session, TrackKind};
use std::path::Path;
use std::process::{Command, ExitCode};
use std::time::{Duration, Instant};

const USAGE: &str = "usage: cargo xtask bench [tracks|memory|routing] [--buffer 256] [--seconds 10] [--tracks 16] [--minutes 10]
  tracks   --buffer: samples per buffer, --seconds: length of the song played
  memory   --tracks: recordings in the session, --minutes: length of each (about 9 MB of disk a minute)
  routing  --seconds: length played at each of 32, 128 and 256 samples per buffer";

/// The longest block playback mixes at once: a longer device buffer is filled in several.
const MIX_BLOCK: usize = 512;
/// Copies of the song's tracks the search stops at.
const MAX_COPIES: usize = 256;
/// Passes a track count gets. Each buffer is the same work in every pass, so its fastest time is what
/// the mix takes: another program only ever adds to it.
const PASSES: usize = 3;
/// Mixed before the clock starts, so plugins and caches are warm.
const WARM_UP_SECONDS: usize = 1;
/// Bars into the demo song where every track plays.
const CHORUS_BAR: i64 = 13;
const MIB: f64 = 1024.0 * 1024.0;

struct Options {
    buffer: usize,
    seconds: usize,
    tracks: usize,
    minutes: usize,
}

fn main() -> ExitCode {
    match run(&std::env::args().skip(1).collect::<Vec<_>>()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("bench: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: &[String]) -> Result<(), String> {
    // `memory` starts this program again, as peak memory has to be measured in a fresh process.
    if let [cmd, session] = args
        && cmd == "measure-memory"
    {
        println!("{}", memory::growth(Path::new(session), 30)?);
        return Ok(());
    }
    let (what, rest) = match args.split_first() {
        Some((first, rest)) if !first.starts_with("--") => (first.as_str(), rest),
        _ => ("all", args),
    };
    let opts = options(rest)?;
    if !matches!(what, "all" | "tracks" | "memory" | "routing") {
        return Err(USAGE.into());
    }
    println!("{}", computer());
    if cfg!(debug_assertions) {
        println!("This is a debug build, so the numbers are far too low. Use `cargo xtask bench`.");
    }
    if what == "routing" {
        return routing::run(&opts);
    }
    if what != "memory" {
        track_count(&opts)?;
    }
    if what != "tracks" {
        memory_use(&opts)?;
    }
    Ok(())
}

fn options(args: &[String]) -> Result<Options, String> {
    let mut o = Options { buffer: 256, seconds: 10, tracks: 16, minutes: 10 };
    for pair in args.chunks(2) {
        let [name, value] = pair else { return Err(USAGE.into()) };
        let (field, range) = match name.as_str() {
            "--buffer" => (&mut o.buffer, 16..=8192),
            "--seconds" => (&mut o.seconds, 1..=20),
            "--tracks" => (&mut o.tracks, 1..=1024),
            "--minutes" => (&mut o.minutes, 3..=240),
            _ => return Err(USAGE.into()),
        };
        *field = value.parse().ok().filter(|n| range.contains(n)).ok_or_else(|| format!("{name} takes {} to {}", range.start(), range.end()))?;
    }
    Ok(o)
}

/// What the numbers were measured on.
fn computer() -> String {
    let cores = std::thread::available_parallelism().map_or(0, usize::from);
    format!("{} {}, {}, {cores} threads", std::env::consts::OS, std::env::consts::ARCH, processor().unwrap_or_else(|| "unknown processor".into()))
}

#[cfg(windows)]
fn processor() -> Option<String> {
    let key = r"HKLM\HARDWARE\DESCRIPTION\System\CentralProcessor\0";
    let out = Command::new("reg").args(["query", key, "/v", "ProcessorNameString"]).output().ok()?;
    Some(String::from_utf8_lossy(&out.stdout).split_once("REG_SZ")?.1.trim().to_string())
}

#[cfg(target_os = "macos")]
fn processor() -> Option<String> {
    let out = Command::new("sysctl").args(["-n", "machdep.cpu.brand_string"]).output().ok()?;
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string()).filter(|s| !s.is_empty())
}

#[cfg(not(any(windows, target_os = "macos")))]
fn processor() -> Option<String> {
    let info = std::fs::read_to_string("/proc/cpuinfo").ok()?;
    Some(info.lines().find(|l| l.starts_with("model name"))?.split_once(':')?.1.trim().to_string())
}

/// How long the buffers took to mix, as a share of the time each lasts.
struct Load {
    average: f64,
    slowest: f64,
}

/// Finds the most copies of the demo song that mix in time for every buffer.
fn track_count(o: &Options) -> Result<(), String> {
    let playable = |copies: usize| -> Result<Option<(usize, Load)>, String> {
        let session = demo_copies(copies)?;
        let mut fastest: Vec<Duration> = Vec::new();
        for _ in 0..PASSES {
            let times = play(&session, o, chorus(&session), true)?;
            fastest.iter_mut().zip(&times).for_each(|(f, t)| *f = (*f).min(*t));
            // A pass that gave up timed only the first buffers.
            fastest.extend(times.iter().skip(fastest.len()));
        }
        let share = |t: Duration| t.as_secs_f64() / buffer_length(o).as_secs_f64();
        let average = share(fastest.iter().sum()) / fastest.len() as f64;
        let slowest = share(fastest.iter().copied().max().unwrap_or_default());
        Ok((fastest.len() == buffers(o, o.seconds) && slowest <= 1.0).then_some((session.tracks.len(), Load { average, slowest })))
    };
    let (mut fits, mut best) = (0, None);
    let mut too_many = None;
    let mut next = 1;
    while next <= MAX_COPIES && too_many.is_none_or(|t| next < t) && next > fits {
        match playable(next)? {
            Some(found) => (fits, best) = (next, Some(found)),
            None => too_many = Some(next),
        }
        next = too_many.map_or(next * 2, |t| usize::midpoint(fits, t));
    }
    let length = o.buffer as f64 / 48.0;
    println!("\nTracks, with buffers of {} samples ({length:.1} ms) at 48 kHz:", o.buffer);
    match best {
        Some((tracks, load)) => {
            let limit = if too_many.is_none() { " or more" } else { "" };
            println!("  {tracks} tracks{limit} mix in time for every buffer ({fits} x the demo song)");
            println!("  a buffer takes {:.0} % of its time on average, the slowest {:.0} %", load.average * 100.0, load.slowest * 100.0);
        }
        None => println!("  the demo song alone is too much for this computer"),
    }
    Ok(())
}

/// The demo song with every track but the master there `copies` times.
fn demo_copies(copies: usize) -> Result<Session, String> {
    let mut e = soundcraft_engine::demo::demo_engine();
    let originals: Vec<u64> = e.session().tracks.iter().filter(|t| t.kind != TrackKind::Master).map(|t| t.id.0).collect();
    for _ in 1..copies {
        e.execute("track.duplicate", &json!({"tracks": originals})).map_err(|e| e.to_string())?;
    }
    Ok(e.session().clone())
}

/// How long a buffer lasts when played.
fn buffer_length(o: &Options) -> Duration {
    Duration::from_secs_f64(o.buffer as f64 / 48_000.0)
}

/// Buffers in `seconds` of sound.
fn buffers(o: &Options, seconds: usize) -> usize {
    (seconds * 48_000).div_ceil(o.buffer)
}

/// Where the chorus of the demo song starts.
fn chorus(session: &Session) -> i64 {
    session.tempo.samples_at_bar_beat(soundcraft_time::BarBeat { bar: CHORUS_BAR, beat: 1, tick: 0 }, session.sample_rate)
}

/// Mixes the song from `start`, a buffer at a time, and returns how long each buffer took. `live`: as
/// playback does, on one thread marked as the audio thread; otherwise with the workers a bounce uses. Gives up after twice the song's length: the
/// tracks are then far too many.
fn play(session: &Session, o: &Options, start: i64, live: bool) -> Result<Vec<Duration>, String> {
    let rate = session.sample_rate;
    let mix_all = || {
        if live {
            soundcraft_mix::mark_audio_thread();
        }
        let mut mix = MixEngine::new(rate.as_f64() as f32, MIX_BLOCK);
        mix.ensure_synced(session);
        let mut out = vec![vec![0.0; MIX_BLOCK]; mix.main_channels()];
        let (warm_up, timed) = (buffers(o, WARM_UP_SECONDS), buffers(o, o.seconds));
        let block = o.buffer.min(MIX_BLOCK);
        // Mixed but not played yet: a buffer that isn't a whole number of blocks leaves some over.
        let mut ready = 0;
        let mut pos = start;
        let mut times = Vec::with_capacity(timed);
        let mut give_up = Duration::MAX;
        let mut began = Instant::now();
        for buffer in 0..warm_up + timed {
            if buffer == warm_up {
                began = Instant::now();
                give_up = Duration::from_secs(o.seconds as u64 * 2);
            }
            let clock = Instant::now();
            while ready < o.buffer {
                mix.render(session, pos, block, &mut out);
                pos += block as i64;
                ready += block;
            }
            ready -= o.buffer;
            if buffer >= warm_up {
                times.push(clock.elapsed());
            }
            if began.elapsed() > give_up {
                break;
            }
        }
        times
    };
    std::thread::scope(|s| s.spawn(mix_all).join()).map_err(|_| "the mix stopped with an error".to_string())
}

fn memory_use(o: &Options) -> Result<(), String> {
    if !cfg!(any(windows, target_os = "linux", target_os = "macos")) {
        println!("\nMemory: not measured, as this system doesn't report peak memory");
        return Ok(());
    }
    let frames = o.minutes * 60 * 48_000;
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let session = memory::write_session(dir.path(), o.tracks, frames)?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let out = Command::new(exe).arg("measure-memory").arg(&session).output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        let error = String::from_utf8_lossy(&out.stderr);
        let error = error.trim().trim_start_matches("bench: ");
        return Err(if error.is_empty() { format!("measuring memory stopped: {}", out.status) } else { error.to_string() });
    }
    let grew: u64 = String::from_utf8_lossy(&out.stdout).trim().parse().map_err(|_| "no memory figure came back".to_string())?;
    println!("\nMemory, for {} mono recordings of {} minutes:", o.tracks, o.minutes);
    println!("  {:.0} MiB to open and mix them", grew as f64 / MIB);
    println!("  {:.0} MiB if they were loaded whole", memory::decoded(o.tracks, frames) as f64 / MIB);
    Ok(())
}
