//! Memory needed to open and mix a session of long recordings. Shared with
//! `tests/it/big_session_memory.rs`.

use serde_json::json;
use soundcraft_engine::Engine;
use soundcraft_mix::RangeRender;
use soundcraft_time::Range;
use std::path::{Path, PathBuf};

const RATE: u32 = 48_000;
const BLOCK: usize = 1 << 16;

/// Writes a session of `tracks` mono recordings of `frames` samples each into `dir`.
pub fn write_session(dir: &Path, tracks: usize, frames: usize) -> Result<PathBuf, String> {
    let opts = craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(craft_audio::BitDepth::Int24).with_dither(false);
    let mut e = Engine::default();
    e.execute("session.new", &json!({"name": "Long takes", "sample_rate": RATE})).map_err(|e| e.to_string())?;
    for track in 1..=tracks {
        let path = dir.join(format!("Take {track}.wav"));
        let file = std::fs::File::create(&path).map_err(|e| e.to_string())?;
        let mut enc = craft_audio::FileEncoder::new(std::io::BufWriter::new(file), &opts, RATE, 1).map_err(|e| e.to_string())?;
        for at in (0..frames).step_by(BLOCK) {
            let n = BLOCK.min(frames - at);
            let wave: Vec<f32> = (at..at + n).map(|i| ((i % 2_001 * (track + 2)) % 2_001) as f32 / 20_000.0 - 0.05).collect();
            enc.write(&[wave], n).map_err(|e| e.to_string())?;
        }
        enc.finish().map_err(|e| e.to_string())?;
        e.execute("file.import_audio", &json!({"path": path, "link": true})).map_err(|e| e.to_string())?;
    }
    let session = dir.join("Long takes.scraft");
    e.execute("session.save", &json!({"path": session})).map_err(|e| e.to_string())?;
    Ok(session)
}

/// Opens `session`, mixes its first `seconds`, and returns how far the process's peak memory rose
/// meanwhile, in bytes. The peak never falls, so call it first in a fresh process.
pub fn growth(session: &Path, seconds: i64) -> Result<u64, String> {
    let before = peak().ok_or("this system doesn't report peak memory")?;
    let mut e = Engine::default();
    e.execute("session.open", &json!({"path": session})).map_err(|e| e.to_string())?;
    let s = e.session();
    let mut render = RangeRender::new(s, None, Range::new(0, seconds * i64::from(RATE)), 512);
    let mut loudest = 0.0f32;
    while let Some((block, n)) = render.next_block(s) {
        loudest = block.iter().flat_map(|c| c.iter().take(n)).fold(loudest, |m, x| m.max(x.abs()));
    }
    if loudest == 0.0 {
        return Err("the session opened silent".into());
    }
    let after = peak().ok_or("this system doesn't report peak memory")?;
    // One loaded whole and dropped again before the next would hardly show in the peak.
    let from_disk = |id| s.pool.get(id).and_then(|a| soundcraft_mix::streamed(a)).is_some_and(|a| a.whole_reads() == 0);
    if !s.sources.iter().all(|source| from_disk(source.id)) {
        return Err("a recording was loaded whole".into());
    }
    Ok(after.saturating_sub(before))
}

/// Bytes the recordings of [`write_session`] take once decoded into memory.
pub fn decoded(tracks: usize, frames: usize) -> u64 {
    tracks as u64 * frames as u64 * size_of::<f32>() as u64
}

/// The most physical memory this process has used so far, in bytes.
#[cfg(windows)]
fn peak() -> Option<u64> {
    let counters = winsafe::HPROCESS::GetCurrentProcess().GetProcessMemoryInfo().ok()?;
    u64::try_from(counters.PeakWorkingSetSize).ok()
}

/// The most physical memory this process has used so far, in bytes. Not `getrusage`: on Linux that
/// starts from the peak of the process that started this one.
#[cfg(target_os = "linux")]
fn peak() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let kib = status.lines().find_map(|l| l.strip_prefix("VmHWM:"))?.trim().strip_suffix("kB")?.trim();
    kib.parse::<u64>().ok()?.checked_mul(1024)
}

/// The most physical memory this process has used so far, in bytes.
#[cfg(target_os = "macos")]
fn peak() -> Option<u64> {
    let usage = nix::sys::resource::getrusage(nix::sys::resource::UsageWho::RUSAGE_SELF).ok()?;
    u64::try_from(usage.max_rss()).ok()
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn peak() -> Option<u64> {
    None
}
