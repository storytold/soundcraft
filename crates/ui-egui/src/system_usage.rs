//! Memory and disk figures for Window › System Usage and `ui.system_usage`.

use soundcraft_mix::DiskTrouble;
use soundcraft_model::Session;
use std::sync::Arc;

/// What the session's audio holds in memory and how playback from disk keeps up.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct Usage {
    /// The whole process's resident memory in bytes, where the system says.
    pub process_bytes: Option<u64>,
    /// Decoded audio of the session's sources held in memory (sources not played from disk). Audio
    /// that only the undo history still holds, such as a removed file's, counts in `process_bytes`.
    pub audio_bytes: u64,
    /// What the files played from disk hold in memory now: their read-ahead caches and overviews.
    pub disk_cache_bytes: u64,
    /// Sources played from disk.
    pub streamed_files: usize,
    /// Samples the audio thread wanted from disk before they were read (each played as silence)
    /// since the session opened, those of files removed from it since included.
    pub late_samples: u64,
    /// Failed reads of files played from disk since the session opened, those of files removed
    /// from it since included: read-ahead for playback (a block it cannot read is counted once,
    /// not on each retry) and reads for exports.
    pub failed_reads: u64,
}

/// The figures for `session` now. Takes the streams' cache locks, so call it from the UI thread.
/// `at_open` is [`soundcraft_mix::disk_trouble`] when the session opened
/// (`Engine::disk_trouble_at_open`): the late samples and failed reads are what has been counted
/// since, not what the session's files hold now, so clearing a file takes none of them away.
/// Audio that several sources share (one file used by many sources) counts once.
pub fn usage(session: &Session, at_open: DiskTrouble) -> Usage {
    let now = soundcraft_mix::disk_trouble();
    let mut u = Usage {
        process_bytes: process_memory(),
        late_samples: now.late_samples.saturating_sub(at_open.late_samples),
        failed_reads: now.failed_reads.saturating_sub(at_open.failed_reads),
        ..Usage::default()
    };
    let mut seen = std::collections::HashSet::new();
    for id in session.pool.ids() {
        let Some(audio) = session.pool.get(id) else { continue };
        if !seen.insert(Arc::as_ptr(audio)) {
            continue;
        }
        match soundcraft_mix::streamed(audio) {
            Some(st) => {
                u.streamed_files += 1;
                u.disk_cache_bytes = u.disk_cache_bytes.saturating_add((st.cached_bytes() + st.overview_bytes()) as u64);
            }
            None => {
                let samples: usize = audio.buffer.channels.iter().map(Vec::capacity).sum();
                u.audio_bytes = u.audio_bytes.saturating_add((samples * size_of::<f32>()) as u64);
            }
        }
    }
    u
}

/// Bytes as mebibytes, for the window.
pub fn mib(bytes: u64) -> f64 {
    bytes as f64 / 1_048_576.0
}

/// The process's resident memory (working set) in bytes, as last sampled; `None` where the system
/// does not say (the web has no clock or tool to ask), before the first sample, after a failed one
/// (also one whose tool did not answer within [`TOOL_DEADLINE`]: it is stopped, and the sampler
/// asks again at its next turn), and when the last sample is older than [`STALE_AFTER_MS`]. After
/// the sampler has paused, the call that wakes it still gets the reading it left, however old, and
/// that reading counts as [`STALE_AFTER_MS`] old only from that call: a non-null figure can be
/// older than that for the moment the woken sampler takes to replace it. The first call starts a
/// background thread that asks the system at once and then every two seconds while this function is
/// being called; it pauses after [`PAUSE_AFTER_MS`] without a call and the next call wakes it. No
/// call waits for the system (this crate keeps to safe code, so it reads what the system's own
/// tools print rather than calling the system directly).
pub fn process_memory() -> Option<u64> {
    use std::sync::atomic::Ordering;
    static STARTED: std::sync::Once = std::sync::Once::new();
    static SAMPLER: std::sync::OnceLock<std::thread::Thread> = std::sync::OnceLock::new();
    // `std::time::Instant::now` panics on the web, where there is nothing to sample either.
    if cfg!(target_arch = "wasm32") {
        return None;
    }
    let now = now_ms();
    // Only a sampler that is parked leaves a sample behind on purpose. One that is blocked or slow
    // in the system's tool is not given more time by a gap between calls.
    if is_idle(now, LAST_ASKED_MS.load(Ordering::Relaxed)) && SAMPLER_PARKED.load(Ordering::Acquire) {
        WOKEN_MS.store(now, Ordering::Relaxed);
    }
    // Before waking the sampler, so it never sees this call as idle time.
    LAST_ASKED_MS.store(now, Ordering::Relaxed);
    STARTED.call_once(|| {
        let sampler = std::thread::Builder::new().name("memory usage".into()).spawn(|| {
            loop {
                store_sample(&PROCESS_BYTES, sample_process_memory());
                PROCESS_SAMPLED_MS.store(now_ms(), Ordering::Relaxed);
                std::thread::sleep(SAMPLE_EVERY);
                while is_idle(now_ms(), LAST_ASKED_MS.load(Ordering::Relaxed)) {
                    SAMPLER_PARKED.store(true, Ordering::Release);
                    std::thread::park();
                }
                SAMPLER_PARKED.store(false, Ordering::Release);
            }
        });
        if let Ok(sampler) = sampler {
            let _ = SAMPLER.set(sampler.thread().clone());
        }
    });
    if let Some(sampler) = SAMPLER.get() {
        sampler.unpark();
    }
    let fresh = is_fresh(now_ms(), PROCESS_SAMPLED_MS.load(Ordering::Relaxed), WOKEN_MS.load(Ordering::Relaxed));
    Some(PROCESS_BYTES.load(Ordering::Relaxed)).filter(|b| *b > 0 && fresh)
}

/// How often the sampler asks the system.
pub const SAMPLE_EVERY: std::time::Duration = std::time::Duration::from_secs(2);
/// The sampler pauses when nobody has asked for the figure for longer than this.
const PAUSE_AFTER_MS: u64 = 10_000;
/// A sample older than this is not shown.
const STALE_AFTER_MS: u64 = 10_000;
/// The longest the system's tool (`ps`, `tasklist`) may take before it is stopped.
#[cfg(any(all(unix, not(any(target_os = "linux", target_os = "android"))), windows, test))]
const TOOL_DEADLINE: std::time::Duration = std::time::Duration::from_secs(5);

/// Milliseconds since the first call, plus one, so that 0 is "never".
fn now_ms() -> u64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    u64::try_from(START.get_or_init(std::time::Instant::now).elapsed().as_millis()).unwrap_or(u64::MAX - 1).saturating_add(1)
}

/// Nobody has asked for longer than [`PAUSE_AFTER_MS`] (exactly that long is not yet idle).
fn is_idle(now_ms: u64, last_asked_ms: u64) -> bool {
    now_ms.saturating_sub(last_asked_ms) > PAUSE_AFTER_MS
}

/// A sample was taken (`sampled_ms` is not 0) and is no older than [`STALE_AFTER_MS`], its age
/// counted from `woken_ms` (when a call last found the sampler paused) if that is later than the
/// sample: the sampler has not had the time to replace it yet.
fn is_fresh(now_ms: u64, sampled_ms: u64, woken_ms: u64) -> bool {
    sampled_ms != 0 && now_ms.saturating_sub(sampled_ms.max(woken_ms)) <= STALE_AFTER_MS
}

/// The last sampled resident memory in bytes; 0 means not reported.
static PROCESS_BYTES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// When [`PROCESS_BYTES`] was stored ([`now_ms`]); 0 before the first sample.
static PROCESS_SAMPLED_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// When [`process_memory`] was last called ([`now_ms`]).
static LAST_ASKED_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// The sampler is paused: it has found nobody asking and is parked or about to park.
static SAMPLER_PARKED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// When a call last found the sampler paused ([`now_ms`]); 0 if none has.
static WOKEN_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Keeps `sample` as the figure; a failed sample (`None`) clears it to "not reported".
fn store_sample(bytes: &std::sync::atomic::AtomicU64, sample: Option<u64>) {
    bytes.store(sample.unwrap_or(0), std::sync::atomic::Ordering::Relaxed);
}

/// Linux: `VmRSS` in `/proc/self/status` (kB).
#[cfg(any(target_os = "linux", target_os = "android"))]
fn sample_process_memory() -> Option<u64> {
    parse_vm_rss(&std::fs::read_to_string("/proc/self/status").ok()?)
}

/// macOS and the BSDs: `ps -o rss=` for this process (KiB).
#[cfg(all(unix, not(any(target_os = "linux", target_os = "android"))))]
fn sample_process_memory() -> Option<u64> {
    let mut ps = std::process::Command::new("ps");
    ps.args(["-o", "rss=", "-p", &std::process::id().to_string()]);
    tool_output(&mut ps, TOOL_DEADLINE)?.trim().parse::<u64>().ok().map(|kib| kib * 1024)
}

/// Windows: the "Mem Usage" column of `tasklist` for this process (K), without a console window.
#[cfg(windows)]
fn sample_process_memory() -> Option<u64> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut tasklist = std::process::Command::new("tasklist");
    tasklist.args(["/FI", &format!("PID eq {}", std::process::id()), "/FO", "CSV", "/NH"]).creation_flags(CREATE_NO_WINDOW);
    parse_tasklist_kib(&tool_output(&mut tasklist, TOOL_DEADLINE)?).map(|kib| kib * 1024)
}

/// What `tool` prints (lossily as text), or `None` if it cannot start or has not finished within
/// `deadline`: it is then killed, so a tool that hangs cannot keep the sampler from asking again.
#[cfg(any(all(unix, not(any(target_os = "linux", target_os = "android"))), windows, test))]
fn tool_output(tool: &mut std::process::Command, deadline: std::time::Duration) -> Option<String> {
    use std::io::Read;
    use std::process::Stdio;
    use std::time::{Duration, Instant};
    let mut child = tool.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
    let mut stdout = child.stdout.take();
    let limit = Instant::now() + deadline;
    let finished = loop {
        match child.try_wait() {
            Ok(Some(_)) => break true,
            Ok(None) if Instant::now() < limit => std::thread::sleep(Duration::from_millis(10)),
            _ => break false,
        }
    };
    if !finished {
        let _ = child.kill();
        // Reaps it, but does not wait for one the system will not end.
        let reap = Instant::now() + Duration::from_secs(1);
        while child.try_wait().is_ok_and(|status| status.is_none()) && Instant::now() < reap {
            std::thread::sleep(Duration::from_millis(10));
        }
        return None;
    }
    // The output is a line or two, which the pipe holds while the tool runs to its end.
    let mut bytes = Vec::new();
    stdout.as_mut()?.read_to_end(&mut bytes).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

#[cfg(not(any(unix, windows)))]
fn sample_process_memory() -> Option<u64> {
    None
}

/// `VmRSS:   123456 kB` from a `/proc/<pid>/status` text, in bytes.
#[cfg(any(target_os = "linux", target_os = "android", test))]
fn parse_vm_rss(status: &str) -> Option<u64> {
    let line = status.lines().find(|l| l.starts_with("VmRSS:"))?;
    line.split_whitespace().nth(1)?.parse::<u64>().ok().map(|kb| kb * 1024)
}

/// The last field of a `tasklist /FO CSV /NH` line, `"123,456 K"`, in KiB (any digit grouping).
#[cfg(any(windows, test))]
fn parse_tasklist_kib(csv: &str) -> Option<u64> {
    let last = csv.lines().find(|l| !l.trim().is_empty())?.rsplit("\",\"").next()?;
    let digits: String = last.chars().filter(char::is_ascii_digit).collect();
    digits.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use soundcraft_model::{SourceAudio, SourceId};

    #[test]
    fn decoded_audio_counts_as_audio_in_memory() {
        let mut s = Session::default();
        let at_open = soundcraft_mix::disk_trouble();
        assert_eq!(usage(&s, at_open).audio_bytes, 0);
        let buffer = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; 48_000], vec![0.0; 48_000]] };
        s.pool.insert(SourceId(1), Arc::new(SourceAudio::new(buffer)));
        let u = usage(&s, at_open);
        assert!(u.audio_bytes >= 2 * 48_000 * 4, "{u:?}");
        assert_eq!((u.streamed_files, u.disk_cache_bytes, u.failed_reads), (0, 0, 0));
    }

    /// One file used by two sources is one piece of audio in memory, not two.
    #[test]
    fn audio_shared_by_two_sources_counts_once() {
        let buffer = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; 48_000]] };
        let audio = Arc::new(SourceAudio::new(buffer));
        let mut one = Session::default();
        one.pool.insert(SourceId(1), Arc::clone(&audio));
        let mut two = Session::default();
        two.pool.insert(SourceId(1), Arc::clone(&audio));
        two.pool.insert(SourceId(2), audio);
        let (one, two) = (usage(&one, DiskTrouble::default()), usage(&two, DiskTrouble::default()));
        assert!(one.audio_bytes > 0);
        assert_eq!((two.audio_bytes, two.streamed_files, two.disk_cache_bytes), (one.audio_bytes, 0, 0));
    }

    /// Late samples are counted from when the session opened.
    #[test]
    fn late_samples_count_from_the_session_opening() {
        let s = Session::default();
        let at_open = DiskTrouble { late_samples: u64::MAX, failed_reads: u64::MAX };
        let u = usage(&s, at_open);
        assert_eq!((u.late_samples, u.failed_reads), (0, 0), "what happened before the session opened is not shown");
    }

    #[test]
    fn the_sampler_pauses_when_nobody_asks_and_a_stale_sample_is_not_shown() {
        assert!(!is_idle(PAUSE_AFTER_MS + 1, 1), "exactly at the limit is not idle");
        assert!(is_idle(PAUSE_AFTER_MS + 2, 1));
        assert!(!is_idle(1, 5), "a clock that went back is not idle");
        assert!(!is_fresh(100, 0, 0), "no sample yet");
        assert!(is_fresh(STALE_AFTER_MS + 1, 1, 0));
        assert!(!is_fresh(STALE_AFTER_MS + 2, 1, 0));
        // The sampler paused after the sample, and a call woke it much later: the sample stays
        // until the woken sampler replaces it, then a hung tool lets it age out again.
        let woken = 5 * PAUSE_AFTER_MS;
        assert!(is_fresh(woken, 1, woken), "the call that wakes the sampler still gets the figure");
        assert!(is_fresh(woken + STALE_AFTER_MS, 1, woken));
        assert!(!is_fresh(woken + STALE_AFTER_MS + 1, 1, woken), "a tool that never answers clears it");
        assert!(is_fresh(woken + 1, woken, woken - 1), "a sample taken after the wake counts from itself");
    }

    #[cfg(any(target_os = "macos", target_os = "linux", windows))]
    #[test]
    fn the_process_memory_is_read() {
        let bytes = sample_process_memory().expect("the system reports this process's memory");
        assert!(bytes > 1_048_576, "at least a mebibyte: {bytes}");
        // The first call only starts the sampling thread; its first sample follows at once.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while process_memory().is_none() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(process_memory().is_some_and(|b| b > 1_048_576));
    }

    #[test]
    fn a_failed_sample_clears_the_last_figure() {
        let bytes = std::sync::atomic::AtomicU64::new(0);
        store_sample(&bytes, Some(4_096));
        assert_eq!(bytes.load(std::sync::atomic::Ordering::Relaxed), 4_096);
        store_sample(&bytes, None);
        assert_eq!(bytes.load(std::sync::atomic::Ordering::Relaxed), 0, "not reported, not the old figure");
    }

    /// A tool that hangs is stopped at the deadline, and one that answers is read.
    #[test]
    fn a_tool_that_does_not_answer_is_stopped() {
        assert_eq!(tool_output(&mut std::process::Command::new("no-such-tool-for-soundcraft"), TOOL_DEADLINE), None);
        // `sleep` and `echo` are the tools at hand on Unix.
        if cfg!(unix) {
            let started = std::time::Instant::now();
            let mut hung = std::process::Command::new("sleep");
            hung.arg("30");
            assert_eq!(tool_output(&mut hung, std::time::Duration::from_millis(200)), None);
            assert!(started.elapsed() < std::time::Duration::from_secs(10), "stopped, not waited for");
            let mut echo = std::process::Command::new("echo");
            echo.arg("42");
            assert_eq!(tool_output(&mut echo, TOOL_DEADLINE).as_deref(), Some("42\n"));
        }
    }

    #[test]
    fn the_system_tools_output_is_read() {
        assert_eq!(parse_vm_rss("Name:\tsoundcraft\nVmRSS:\t  204800 kB\nVmSwap:\t0 kB\n"), Some(204_800 * 1024));
        assert_eq!(parse_tasklist_kib("\"soundcraft.exe\",\"4242\",\"Console\",\"1\",\"312,448 K\"\r\n"), Some(312_448));
        assert_eq!(parse_tasklist_kib("\"soundcraft.exe\",\"4242\",\"Console\",\"1\",\"312.448 K\""), Some(312_448));
        assert_eq!(parse_tasklist_kib("INFO: No tasks are running which match the specified criteria."), None);
    }

    /// A file played from disk counts in the disk figures, not as decoded audio.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_file_played_from_disk_counts_as_disk_cache() {
        let dir = std::env::temp_dir().join(format!("soundcraft-usage-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("long.wav");
        let frames = 4 * soundcraft_mix::STREAM_BLOCK;
        let mut bytes = craft_audio::wav_float_header(48_000, 1, frames as u64).unwrap();
        bytes.extend((0..frames).flat_map(|i| ((i % 100) as f32 / 100.0).to_le_bytes()));
        std::fs::write(&path, bytes).unwrap();
        let mut s = Session::default();
        let audio = soundcraft_mix::open_streamed(&path, 48_000, 0).unwrap().expect("streamed");
        s.pool.insert(SourceId(1), Arc::clone(&audio));
        let u = usage(&s, DiskTrouble::default());
        assert_eq!(u.streamed_files, 1);
        assert_eq!(u.audio_bytes, 0, "nothing decoded in memory: {u:?}");
        assert!(u.disk_cache_bytes > 0, "its overview at least: {u:?}");
        s.pool.insert(SourceId(2), audio);
        assert_eq!(usage(&s, DiskTrouble::default()).streamed_files, 1, "a stream shared by two sources counts once");
        assert_eq!(usage(&s, DiskTrouble::default()).disk_cache_bytes, u.disk_cache_bytes);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
