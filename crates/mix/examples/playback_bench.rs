//! Does playback keep up? Renders block by block at the pace of a device and counts the blocks that
//! took longer than they last:
//! `cargo run --release -p soundcraft-mix --example playback_bench -- [tracks] [block] [seconds] [jump seconds] [folder]`
//!
//! Every track has an EQ, a compressor and a reverb. With jump seconds above 0, playback jumps that
//! often. With a folder, every track plays its own ten-minute recording from there (written the
//! first time, about 85 MB a track). There is no audio device, and the thread has the priority the
//! program was started with: on Linux, `chrt -f 10` in front gives it realtime priority.

use craft_audio::AudioBuffer;
use soundcraft_mix::{MixEngine, cue_streams, mark_audio_thread, open_streamed, registry_misses, streamed};
use soundcraft_model::{ChannelFormat, Clip, Insert, Session, SourceAudio, SourceId, TrackKind};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

const RATE: usize = 48_000;
const RECORDING: usize = 600 * RATE;
const FIRST_FILE: u64 = 2_000_000;

fn tone(track: usize, frames: usize) -> AudioBuffer {
    AudioBuffer { sample_rate: 48_000, channels: vec![(0..frames).map(|k| (k as f32 * 0.003 * (track + 1) as f32).sin() * 0.1).collect()] }
}

fn recording(dir: &Path, track: usize) -> Result<Arc<SourceAudio>, String> {
    let path = dir.join(format!("{track}.wav"));
    if !path.exists() {
        let wav = craft_audio::encode(&tone(track, RECORDING), &craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav));
        std::fs::write(&path, wav.map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    }
    open_streamed(&path, 48_000, 0)?.ok_or_else(|| format!("{} does not play from disk", path.display()))
}

fn session(tracks: usize, frames: usize, dir: Option<&Path>) -> Result<Session, String> {
    let mut s = Session::default();
    let shared = Arc::new(SourceAudio::new(tone(0, if dir.is_some() { 1 } else { frames })));
    for i in 0..tracks {
        let src = SourceId(FIRST_FILE + i as u64);
        s.pool.insert(src, dir.map_or_else(|| Ok(Arc::clone(&shared)), |d| recording(d, i))?);
        let track = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let clip = s.new_clip_id();
        let Some(t) = s.track_mut(track) else { continue };
        if let Some(p) = t.playlist_mut() {
            p.clips.push(Clip::audio(clip, "c", src, 0, 0, frames as i64));
        }
        for (slot, id) in t.mixer.inserts.iter_mut().zip(["eq_7band", "compressor", "plate_reverb"]) {
            *slot = Some(Insert::new(id));
        }
    }
    Ok(s)
}

/// Samples that played as silence because the disk was late.
fn unread(s: &Session, tracks: usize) -> u64 {
    let files = (0..tracks as u64).filter_map(|i| s.pool.get(SourceId(FIRST_FILE + i)));
    files.filter_map(|a| streamed(a)).map(|st| st.misses()).sum::<u64>() + registry_misses()
}

fn us(d: Duration) -> f64 {
    d.as_secs_f64() * 1e6
}

fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let n = |i: usize, d: usize| args.get(i).and_then(|a| a.parse().ok()).unwrap_or(d);
    let (tracks, block, secs, every) = (n(0, 24), n(1, 128).clamp(1, 2048), n(2, 10).max(1), n(3, 0));
    let dir = args.get(4).map(Path::new);
    let frames = if dir.is_some() { RECORDING } else { (secs + 2) * RATE };
    if (secs + 2) * RATE > frames {
        return Err(format!("the recordings on disk last {} seconds: measure for less", RECORDING / RATE));
    }
    let s = session(tracks, frames, dir)?;
    mark_audio_thread();
    let mut mix = MixEngine::new(RATE as f32, 2048);
    let mut out = vec![vec![0.0; 2048]; 2];
    let lasts = Duration::from_secs_f64(block as f64 / RATE as f64);
    // The first blocks make buffers and plugins, and are not counted.
    let warm = RATE / 8 / block + 1;
    let total = secs * RATE / block;
    let jump = every * RATE / block;
    let (mut times, mut after_jump) = (Vec::with_capacity(total), Vec::with_capacity(total));
    cue_streams(&s, &[0]);
    std::thread::sleep(Duration::from_millis(50));
    let mut pos = 0;
    let mut due = Instant::now();
    for k in 0..warm + total {
        let jumps = k > warm && jump > 0 && (k - warm).is_multiple_of(jump);
        if jumps {
            pos = k * 7919 % (frames - secs.min(frames / RATE - 1) * RATE).max(1);
            // As the player does: the disk hears of it a moment before.
            cue_streams(&s, &[pos as i64]);
            std::thread::sleep(Duration::from_millis(50));
            due = Instant::now();
        }
        due += lasts;
        // A late block does not make the next ones late: a device starts again.
        let now = Instant::now();
        if due > now {
            std::thread::sleep(due - now);
        } else {
            due = now;
        }
        let began = Instant::now();
        if jumps {
            mix.reset();
        }
        mix.render(&s, pos as i64, block, &mut out);
        let took = began.elapsed();
        pos += block;
        if k >= warm {
            times.push(took);
        }
        if jumps {
            after_jump.push(took);
        }
    }
    let late = times.iter().filter(|t| **t > lasts).count();
    let avg = times.iter().map(|t| us(*t)).sum::<f64>() / times.len().max(1) as f64;
    times.sort_unstable();
    let slow = times.get(times.len() * 99 / 100).copied().unwrap_or_default();
    let worst = times.last().copied().unwrap_or_default();
    println!("{tracks} tracks, {block} samples: a block lasts {:.0} us", us(lasts));
    println!("average {avg:.0} us, slowest 1% from {:.0} us, slowest {:.0} us", us(slow), us(worst));
    println!("late: {late} of {} blocks", times.len());
    if !after_jump.is_empty() {
        let worst = after_jump.iter().max().copied().unwrap_or_default();
        println!(
            "first block after a jump: at most {:.0} us, {} of {} late",
            us(worst),
            after_jump.iter().filter(|t| **t > lasts).count(),
            after_jump.len()
        );
    }
    if dir.is_some() {
        println!("not read from disk in time: {} samples", unread(&s, tracks));
    }
    Ok(())
}
