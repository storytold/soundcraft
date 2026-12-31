//! Block times of playback with tracks rendered ahead, against rendering on one thread. No sound is
//! played and no device is opened.
//!
//! `cargo run --release -p soundcraft-mix --example ahead_bench -- table [seconds]` measures both ways
//! with several track counts while other programs keep the computer busy, and prints a table: about 16
//! minutes with the 20 seconds a run it takes by itself.
//!
//! `... -- helpers [seconds]` measures big songs with 3 to 20 helpers, about 10 minutes with 10 seconds.
//!
//! A late block is "only started late" when it would have been in time had the system started it when it was due.
//! The timer that starts blocks here is coarser than a device's on some systems, so with very short blocks look at
//! the others.
//!
//! One run: `... --example ahead_bench -- <tracks> <block> <seconds> <helpers> <ahead> [rt|rt-audio|rt-helpers|-] [patience us|-] [folder|-] [jump|hold]`
//! `rt` gives the audio thread and the helpers audio priority, the others only one of them. With a
//! folder, every track plays its own ten-minute recording from there (made the first time). With
//! `jump`, playback jumps every two seconds; with `hold` it also waits for the tracks after a jump, as
//! the player does. 0 helpers renders everything on the audio thread, as today.

use craft_audio::AudioBuffer;
use soundcraft_mix::{
    AheadConfig, AheadStats, MixEngine, cue_streams, helper_priority, leave_priority, mark_audio_thread, open_streamed, raise_priority,
    registry_misses, streamed,
};
use soundcraft_model::{ChannelFormat, Clip, Insert, Session, SourceAudio, SourceId, TrackKind};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

const RATE: usize = 48_000;
/// Seconds each recording on disk lasts.
const RECORDED: usize = 600;

fn session(tracks: usize, secs: usize) -> Session {
    let mut s = Session::default();
    let frames = RATE * secs;
    let buf = AudioBuffer { sample_rate: 48_000, channels: vec![(0..frames).map(|i| ((i as f32) * 0.01).sin() * 0.1).collect()] };
    s.pool.insert(SourceId(1_000_000), Arc::new(SourceAudio::new(buf)));
    for _ in 0..tracks {
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let id = s.new_clip_id();
        let Some(tr) = s.track_mut(t) else { continue };
        if let Some(p) = tr.playlist_mut() {
            p.clips.push(Clip::audio(id, "c", SourceId(1_000_000), 0, 0, frames as i64));
        }
        for (slot, id) in ["eq_7band", "compressor", "plate_reverb"].into_iter().enumerate() {
            tr.mixer.inserts[slot] = Some(Insert::new(id));
        }
    }
    s
}

/// Every track plays its own recording from disk.
fn from_disk(s: &mut Session, dir: &Path) -> Result<(), String> {
    let frames = RECORDED * RATE;
    for (i, id) in s.tracks.iter().map(|t| t.id).collect::<Vec<_>>().into_iter().enumerate() {
        let path = dir.join(format!("{i}.wav"));
        if !path.exists() {
            let samples = (0..frames).map(|k| (k as f32 * 0.003 * (i + 1) as f32).sin() * 0.1).collect();
            let buf = AudioBuffer { sample_rate: 48_000, channels: vec![samples] };
            let wav = craft_audio::encode(&buf, &craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav)).map_err(|e| e.to_string())?;
            std::fs::write(&path, wav).map_err(|e| e.to_string())?;
        }
        let src = SourceId(2_000_000 + i as u64);
        s.pool.insert(src, open_streamed(&path, 48_000, 0)?.ok_or("not played from disk")?);
        let clip = s.new_clip_id();
        if let Some(p) = s.track_mut(id).and_then(|t| t.playlist_mut()) {
            p.clips = vec![Clip::audio(clip, "d", src, 0, 0, frames as i64)];
        }
    }
    Ok(())
}

/// Samples that played as silence because the disk was late.
fn unread(s: &Session) -> u64 {
    (2_000_000..).map_while(|i| s.pool.get(SourceId(i))).filter_map(|a| streamed(a)).map(|st| st.misses()).sum::<u64>() + registry_misses()
}

/// One measurement.
#[derive(Clone, Default)]
struct Setup {
    tracks: usize,
    block: usize,
    secs: usize,
    helpers: usize,
    blocks: usize,
    audio_priority: bool,
    helper_priority: bool,
    patience: Option<u64>,
    folder: Option<String>,
    jump: String,
}

/// What came of it, times in microseconds.
struct Outcome {
    late: usize,
    /// The late ones that only the system's late start made late.
    woken_late: usize,
    of: usize,
    avg: f64,
    slowest: f64,
    worst: f64,
    stats: AheadStats,
    unread: u64,
    /// Blocks waited after each jump, and the longest first callback.
    waits: Vec<u32>,
    first: f64,
}

/// Runs it on a thread of its own, as a device's callback does.
fn measure(setup: &Setup) -> Result<Outcome, String> {
    let setup = setup.clone();
    let audio = std::thread::Builder::new().name("audio".into()).spawn(move || play(&setup)).map_err(|e| e.to_string())?;
    audio.join().map_err(|_| "the audio thread failed".to_string())?
}

fn play(setup: &Setup) -> Result<Outcome, String> {
    let Setup { tracks, block, secs, helpers, blocks, .. } = *setup;
    let (folder, jump) = (&setup.folder, &setup.jump);
    mark_audio_thread();
    let mut s = session(tracks, secs + 2);
    if let Some(dir) = folder {
        from_disk(&mut s, Path::new(dir))?;
    }
    let s = Arc::new(s);
    let mut e = MixEngine::new(RATE as f32, 2048);
    let raise = if setup.helper_priority { helper_priority } else { leave_priority };
    e.start_ahead(AheadConfig { helpers, blocks }, raise).map_err(|e| format!("no audio priority for the helpers: {e}"))?;
    if let Some(us) = setup.patience {
        e.set_ahead_patience(Duration::from_micros(us));
    }
    cue_streams(&s, &[0]);
    std::thread::sleep(Duration::from_millis(50));
    let _raised = if setup.audio_priority { raise_priority(block as u32, RATE as u32) } else { leave_priority() }
        .map_err(|e| format!("no audio priority for the audio thread: {e}"))?;
    let mut out = vec![vec![0.0; 2048]; 2];
    let period = Duration::from_secs_f64(block as f64 / RATE as f64);
    // The first blocks make buffers and plug-ins.
    let warm = 50;
    let total = secs * RATE / block;
    let mut times = Vec::with_capacity(total);
    let mut due = Instant::now();
    let mut pos = 0i64;
    let us = |d: Duration| d.as_secs_f64() * 1e6;
    let (mut waits, mut firsts) = (Vec::new(), Vec::new());
    let (mut holding, mut first) = (false, false);
    let mut base = e.ahead_stats();
    let (mut late, mut woken_late) = (0, 0);
    for k in 0..total + warm {
        due += period;
        // A late block does not make the next ones late: a device starts again.
        let now = Instant::now();
        if due > now {
            std::thread::sleep(due - now);
        } else {
            due = now;
        }
        if k == warm {
            base = e.ahead_stats();
        }
        // A jump, cued a moment before as the player does.
        if !jump.is_empty() && k >= warm && (k - warm) % (2 * RATE / block) == 0 {
            pos = if folder.is_some() { (k * 7919 % (500 * RATE)) as i64 } else { (k * 7919 % RATE) as i64 };
            cue_streams(&s, &[pos]);
            std::thread::sleep(Duration::from_millis(50));
            due = Instant::now();
            waits.push(0u32);
            holding = jump == "hold";
            first = true;
        }
        let t = Instant::now();
        let missed = e.ahead_stats().missed;
        if first {
            e.reset();
        }
        holding = holding && !e.prepare_ahead(&s, pos, block, period / 2);
        if holding {
            waits.iter_mut().last().into_iter().for_each(|w| *w += 1);
        } else {
            e.render_shared(&s, pos, block, &mut out);
            pos += block as i64;
        }
        if std::mem::take(&mut first) {
            firsts.push(us(t.elapsed()));
        }
        if k >= warm {
            // From when it was due: the time before the system let the thread run counts too.
            let took = due.elapsed();
            // A track with a gap is as bad as a late block.
            let gap = e.ahead_stats().missed > missed;
            late += usize::from(took > period || gap);
            // Nothing else was wrong: it would have been in time if the system had let the thread run when it was due.
            woken_late += usize::from(took > period && t.elapsed() <= period && !gap);
            times.push(took);
        }
    }
    times.sort_unstable();
    let avg = times.iter().map(|d| us(*d)).sum::<f64>() / times.len().max(1) as f64;
    let at = |q: f64| times.get((times.len() as f64 * q) as usize).copied().map_or(0.0, us);
    let st = e.ahead_stats();
    Ok(Outcome {
        late,
        woken_late,
        of: times.len(),
        avg,
        slowest: at(0.99),
        worst: at(1.0 - 1e-9),
        stats: AheadStats {
            ready: st.ready - base.ready,
            fell_back: st.fell_back - base.fell_back,
            waited: st.waited - base.waited,
            missed: st.missed - base.missed,
        },
        unread: unread(&s),
        waits,
        first: firsts.iter().copied().fold(0.0, f64::max),
    })
}

fn one_run(args: &[String]) -> Result<(), String> {
    let n = |i: usize, d: usize| args.get(i).and_then(|a| a.parse().ok()).unwrap_or(d);
    let priority = args.get(5).map_or("", String::as_str);
    let setup = Setup {
        tracks: n(0, 24),
        block: n(1, 128),
        secs: n(2, 6),
        helpers: n(3, 3),
        blocks: n(4, 4),
        audio_priority: matches!(priority, "rt" | "rt-audio"),
        helper_priority: matches!(priority, "rt" | "rt-helpers"),
        patience: args.get(6).and_then(|a| a.parse().ok()),
        folder: args.get(7).cloned().filter(|f| f != "-"),
        jump: args.get(8).cloned().unwrap_or_default(),
    };
    if !(1..=2048).contains(&setup.block) {
        return Err("a block has 1 to 2048 samples".into());
    }
    if setup.folder.is_some() && setup.secs + 2 > RECORDED {
        return Err(format!("the recordings on disk last {RECORDED} seconds: measure for less"));
    }
    let o = measure(&setup)?;
    let Setup { tracks, block, helpers, blocks, .. } = setup;
    println!(
        "tracks {tracks} block {block} helpers {helpers} ahead {blocks}: avg {:.0} us, slowest 1% {:.0}, worst {:.0}, late {} of {} ({} only because the system started them late); ready {}, fell back {}, came in time {}, silent {}; {} samples not read",
        o.avg, o.slowest, o.worst, o.late, o.of, o.woken_late, o.stats.ready, o.stats.fell_back, o.stats.waited, o.stats.missed, o.unread
    );
    if !o.waits.is_empty() {
        let ms = block as f64 / RATE as f64 * 1000.0;
        println!("  jumps: waited {:?} blocks of {ms:.1} ms; first callback at most {:.0} us", o.waits, o.first);
    }
    Ok(())
}

/// Other programs that keep the processor busy. Each ends by itself, also if this one is stopped.
struct Busy(Vec<std::process::Child>);

impl Busy {
    fn start(programs: usize, secs: usize) -> Result<Busy, String> {
        let me = std::env::current_exe().map_err(|e| e.to_string())?;
        let mut busy = Busy(Vec::new());
        for _ in 0..programs {
            busy.0.push(std::process::Command::new(&me).args(["busy", &secs.to_string()]).spawn().map_err(|e| e.to_string())?);
        }
        Ok(busy)
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        for c in &mut self.0 {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

fn keep_busy(secs: usize) {
    let end = Instant::now() + Duration::from_secs(secs as u64);
    let mut x = 1.0f64;
    while Instant::now() < end {
        for i in 0..10_000 {
            x = (x + f64::from(i)).sqrt();
        }
        std::hint::black_box(x);
    }
}

/// Late blocks with one core and with helpers, two rounds each, on a quiet and on a busy computer.
fn table(secs: usize) -> Result<(), String> {
    const ROUNDS: usize = 2;
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
    // As many as the player starts on a computer with eight cores or more, or on a Mac with efficiency cores.
    let all_but_two = || soundcraft_mix::physical_cores().unwrap_or(cores / 2).saturating_sub(2);
    let helpers = soundcraft_mix::cores_beside_efficiency().map_or_else(all_but_two, |c| c.saturating_sub(1)).clamp(1, 20);
    println!("{} {}, {cores} cores; {helpers} helpers, 4 blocks ahead; {ROUNDS} runs of {secs} s each", std::env::consts::OS, std::env::consts::ARCH);
    println!();
    println!(
        "| Tracks | Samples a block | Busy programs | Blocks | One core: late | of these only started late | slowest 1% | worst | Helpers: late | of these only started late | slowest 1% | worst | silent track blocks |"
    );
    println!("|---|---|---|---|---|---|---|---|---|---|---|---|---|");
    for busy in [0, cores, 4 * cores] {
        for (tracks, block) in [(24, 32), (24, 128), (60, 128), (80, 128)] {
            let _others = Busy::start(busy, (secs + 30) * 2 * ROUNDS)?;
            let (mut late, mut started, mut slowest, mut worst, mut of, mut silent) = ([0; 2], [0; 2], [0.0f64; 2], [0.0f64; 2], 0, 0);
            for _ in 0..ROUNDS {
                for (i, helpers) in [0, helpers].into_iter().enumerate() {
                    eprintln!("{busy} busy programs, {tracks} tracks, {block} samples, {helpers} helpers");
                    let setup = Setup { tracks, block, secs, helpers, blocks: 4, audio_priority: true, helper_priority: true, ..Setup::default() };
                    let o = measure(&setup)?;
                    late[i] += o.late;
                    started[i] += o.woken_late;
                    slowest[i] = slowest[i].max(o.slowest);
                    worst[i] = worst[i].max(o.worst);
                    silent += o.stats.missed;
                    of += o.of * (1 - i);
                }
            }
            let ms = |us: f64| us / 1000.0;
            println!(
                "| {tracks} | {block} ({:.2} ms) | {busy} | {of} | {} | {} | {:.2} ms | {:.2} ms | {} | {} | {:.2} ms | {:.2} ms | {silent} |",
                block as f64 / RATE as f64 * 1000.0,
                late[0],
                started[0],
                ms(slowest[0]),
                ms(worst[0]),
                late[1],
                started[1],
                ms(slowest[1]),
                ms(worst[1])
            );
        }
    }
    Ok(())
}

/// Late blocks of a big song on a busy computer with more and more helpers, to see how many are enough.
fn helpers_table(secs: usize) -> Result<(), String> {
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
    println!("{} {}, {cores} cores, 4 blocks ahead, 2 runs of {secs} s each", std::env::consts::OS, std::env::consts::ARCH);
    println!();
    println!(
        "| Tracks | Samples a block | Busy programs | Helpers | Blocks | Late | of these only started late | slowest 1% | silent track blocks |"
    );
    println!("|---|---|---|---|---|---|---|---|---|");
    for (tracks, block, busy) in [(24, 32, 0), (100, 128, cores), (160, 128, 4), (160, 128, cores)] {
        for helpers in [3, 6, 9, 14, 20].into_iter().filter(|h| *h < cores) {
            let _others = Busy::start(busy, 2 * (secs + 30))?;
            let (mut late, mut started, mut of, mut slowest, mut silent) = (0, 0, 0, 0.0f64, 0);
            for _ in 0..2 {
                eprintln!("{busy} busy programs, {tracks} tracks, {block} samples, {helpers} helpers");
                let o = measure(&Setup { tracks, block, secs, helpers, blocks: 4, audio_priority: true, helper_priority: true, ..Setup::default() })?;
                late += o.late;
                started += o.woken_late;
                of += o.of;
                slowest = slowest.max(o.slowest);
                silent += o.stats.missed;
            }
            println!("| {tracks} | {block} | {busy} | {helpers} | {of} | {late} | {started} | {:.2} ms | {silent} |", slowest / 1000.0);
        }
    }
    Ok(())
}

fn main() -> std::process::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let secs = args.get(1).and_then(|a| a.parse().ok()).unwrap_or(20);
    let done = match args.first().map(String::as_str) {
        Some("table") => table(secs),
        Some("helpers") => helpers_table(secs),
        Some("busy") => {
            keep_busy(secs);
            Ok(())
        }
        _ => one_run(&args),
    };
    match done {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            std::process::ExitCode::FAILURE
        }
    }
}
