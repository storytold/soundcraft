//! Memory and disk figures for Window › System Usage and `ui.system_usage`.

use soundcraft_model::Session;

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
    /// Samples the audio thread wanted from disk before they were read (each played as silence).
    pub late_samples: u64,
    /// Failed reads of files played from disk: read-ahead for playback and reads for exports.
    pub failed_reads: u64,
}

/// The figures for `session` now. Takes the streams' cache locks, so call it from the UI thread.
pub fn usage(session: &Session) -> Usage {
    let mut u = Usage { process_bytes: process_memory(), late_samples: soundcraft_mix::registry_misses(), ..Usage::default() };
    for id in session.pool.ids() {
        let Some(audio) = session.pool.get(id) else { continue };
        match soundcraft_mix::streamed(audio) {
            Some(st) => {
                u.streamed_files += 1;
                u.disk_cache_bytes = u.disk_cache_bytes.saturating_add((st.cached_bytes() + st.overview_bytes()) as u64);
                u.late_samples = u.late_samples.saturating_add(st.misses());
                u.failed_reads = u.failed_reads.saturating_add(st.read_failures()).saturating_add(st.background_failures());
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
/// does not say, before the first sample and after a failed one. The first call starts a
/// background thread that asks the system at once and then every two seconds, so no call waits
/// for the system (this crate keeps to safe code, so it reads what the system's own tools print
/// rather than calling the system directly).
pub fn process_memory() -> Option<u64> {
    use std::sync::atomic::Ordering;
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        let _ = std::thread::Builder::new().name("memory usage".into()).spawn(|| {
            loop {
                store_sample(&PROCESS_BYTES, sample_process_memory());
                std::thread::sleep(std::time::Duration::from_secs(2));
            }
        });
    });
    Some(PROCESS_BYTES.load(Ordering::Relaxed)).filter(|b| *b > 0)
}

/// The last sampled resident memory in bytes; 0 means not reported.
static PROCESS_BYTES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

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
    let out = std::process::Command::new("ps").args(["-o", "rss=", "-p", &std::process::id().to_string()]).output().ok()?;
    String::from_utf8_lossy(&out.stdout).trim().parse::<u64>().ok().map(|kib| kib * 1024)
}

/// Windows: the "Mem Usage" column of `tasklist` for this process (K), without a console window.
#[cfg(windows)]
fn sample_process_memory() -> Option<u64> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let out = std::process::Command::new("tasklist")
        .args(["/FI", &format!("PID eq {}", std::process::id()), "/FO", "CSV", "/NH"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    parse_tasklist_kib(&String::from_utf8_lossy(&out.stdout)).map(|kib| kib * 1024)
}

#[cfg(not(any(unix, windows)))]
fn sample_process_memory() -> Option<u64> {
    None
}

/// `VmRSS:   123456 kB` from a `/proc/<pid>/status` text, in bytes.
#[cfg_attr(not(any(target_os = "linux", target_os = "android", test)), allow(dead_code))]
fn parse_vm_rss(status: &str) -> Option<u64> {
    let line = status.lines().find(|l| l.starts_with("VmRSS:"))?;
    line.split_whitespace().nth(1)?.parse::<u64>().ok().map(|kb| kb * 1024)
}

/// The last field of a `tasklist /FO CSV /NH` line, `"123,456 K"`, in KiB (any digit grouping).
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
fn parse_tasklist_kib(csv: &str) -> Option<u64> {
    let last = csv.lines().find(|l| !l.trim().is_empty())?.rsplit("\",\"").next()?;
    let digits: String = last.chars().filter(char::is_ascii_digit).collect();
    digits.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use soundcraft_model::{SourceAudio, SourceId};
    use std::sync::Arc;

    #[test]
    fn decoded_audio_counts_as_audio_in_memory() {
        let mut s = Session::default();
        assert_eq!(usage(&s).audio_bytes, 0);
        let buffer = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; 48_000], vec![0.0; 48_000]] };
        s.pool.insert(SourceId(1), Arc::new(SourceAudio::new(buffer)));
        let u = usage(&s);
        assert!(u.audio_bytes >= 2 * 48_000 * 4, "{u:?}");
        assert_eq!((u.streamed_files, u.disk_cache_bytes, u.failed_reads), (0, 0, 0));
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
        s.pool.insert(SourceId(1), audio);
        let u = usage(&s);
        assert_eq!(u.streamed_files, 1);
        assert_eq!(u.audio_bytes, 0, "nothing decoded in memory: {u:?}");
        assert!(u.disk_cache_bytes > 0, "its overview at least: {u:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
