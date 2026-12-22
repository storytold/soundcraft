//! Optional local Hybrid Demucs backend. Neither executable nor code can be
//! supplied by a project or by a command parameter. No audio files are created.
use super::{AudioBuffer, EngineError, Result};
use std::io::{self, Read, Write};
use std::process::{Command, Stdio};
use std::time::Duration;

type Parts = [Vec<Vec<f32>>; 4];
const RATE: u32 = 44100;
fn fail(s: &str) -> EngineError {
    EngineError::Io(s.to_owned())
}

fn send(input: &[Vec<f32>], sink: &mut impl Write, stop: &std::sync::atomic::AtomicBool) -> io::Result<()> {
    let mut buf = vec![0u8; 65536];
    for ch in input {
        for block in ch.chunks(buf.len() / 4) {
            if stop.load(std::sync::atomic::Ordering::Relaxed) {
                return Err(io::ErrorKind::Interrupted.into());
            }
            for (bytes, sample) in buf.as_chunks_mut::<4>().0.iter_mut().zip(block) {
                bytes.copy_from_slice(&sample.to_le_bytes());
            }
            sink.write_all(&buf[..4 * block.len()])?;
        }
    }
    sink.flush()
}
fn receive(input: &[Vec<f32>], mut source: impl Read) -> io::Result<Parts> {
    let mut buf = vec![0u8; 65536];
    let mut parts = std::array::from_fn(|_| vec![vec![0.; input[0].len()]; input.len()]);
    for ch in parts.iter_mut().flatten() {
        read_samples(&mut source, std::slice::from_mut(ch))?;
    }
    if source.read(&mut buf[..1])? != 0 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(parts)
}

pub(crate) fn active_pack(base: std::path::PathBuf) -> std::path::PathBuf {
    #[cfg(windows)]
    if let Ok(bytes) = super::read_file_capped(base.join("active-pack"), 37)
        && let Ok(name) = std::str::from_utf8(&bytes)
        && name.strip_prefix("pack-").is_some_and(|id| id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return base.join(name);
    }
    base
}
/// A render keeps the same interpreter and weights even if setup switches
/// the active marker while a long clip is being processed.
pub(crate) struct ModelPack(std::path::PathBuf);

pub(crate) fn pin_pack() -> Result<ModelPack> {
    if crate::file_access::current().is_some_and(|r| !r.is_local()) {
        return Err(fail("Start the local processor outside automation"));
    }
    let unavailable = || fail("Install the local Hybrid Demucs environment first (docs/neural-stems.md)");
    let root = std::env::var_os(if cfg!(windows) { "LOCALAPPDATA" } else { "HOME" })
        .map(std::path::PathBuf::from)
        .filter(|p| p.is_absolute())
        .ok_or_else(unavailable)?;
    let dir = root.join(if cfg!(windows) { "SoundCraft/demucs" } else { ".local/share/soundcraft/demucs" });
    Ok(ModelPack(active_pack(dir)))
}

fn worker(pack: &ModelPack, needs_model: bool) -> Result<Command> {
    if crate::file_access::current().is_some_and(|r| !r.is_local()) {
        return Err(fail("Start the local processor outside automation"));
    }
    let dir = &pack.0;
    let python = dir.join(if cfg!(windows) { "Scripts/python.exe" } else { "bin/python" });
    if !super::file_found(&python) || (needs_model && !super::file_found(dir.join("hdemucs.pt"))) {
        return Err(fail("Install the local Hybrid Demucs environment first (docs/neural-stems.md)"));
    }
    let mut cmd = Command::new(python);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    cmd.current_dir(dir);
    Ok(cmd)
}
// A complete response does not imply process exit. Keep the watchdog pipe
// alive while polling, with the original cancellation token and deadline.
fn finish_worker(child: &mut std::process::Child, started: std::time::Instant, cancel: impl Fn() -> bool) -> Result<bool> {
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status.success() && !cancel() && started.elapsed() < Duration::from_secs(3600)),
            Ok(None) if !cancel() && started.elapsed() < Duration::from_secs(3600) => {
                std::thread::sleep(Duration::from_millis(50));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(fail("Processor cancelled or failed to exit"));
            }
        }
    }
}

fn infer(input: &[Vec<f32>], cancel: impl Fn() -> bool) -> Result<Parts> {
    let unavailable = || fail("Hybrid Demucs unavailable");
    let mut cmd = worker(&pin_pack()?, true)?;
    cmd.args(["-I", "-B", "-c", include_str!("demucs.py")]).arg(input.len().to_string()).arg(input[0].len().to_string());
    if cancel() {
        return Err(fail("Separation cancelled"));
    }
    let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().map_err(|_| unavailable())?;
    let mut sink = child.stdin.take().ok_or_else(unavailable)?;
    let source = child.stdout.take().ok_or_else(unavailable)?;
    let failure = || fail("Hybrid Demucs failed. Check the model checksum, runtime and available memory.");
    let stopped = std::sync::atomic::AtomicBool::new(false);
    let stop = &stopped;
    std::thread::scope(|scope| {
        let (hold, pipe) = std::sync::mpsc::channel();
        let task = std::thread::Builder::new()
            .spawn_scoped(scope, move || {
                send(input, &mut sink, stop)?;
                hold.send(sink).map_err(|_| io::ErrorKind::BrokenPipe)?;
                receive(input, source)
            })
            .map_err(|_| {
                let _ = child.kill();
                let _ = child.wait();
                failure()
            })?;
        let now = std::time::Instant::now();
        while !task.is_finished() {
            if cancel() || now.elapsed() > Duration::from_secs(3600) {
                stop.store(true, std::sync::atomic::Ordering::Relaxed);
                drop(pipe);
                let _ = child.kill();
                let _ = child.wait();
                return Err(fail("Hybrid Demucs cancelled or timed out"));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let result = task.join().map_err(|_| {
            let _ = child.kill();
            let _ = child.wait();
            failure()
        })?;
        if result.is_err() {
            let _ = child.kill();
        }
        if !finish_worker(&mut child, now, cancel)? {
            return Err(failure());
        }
        result.map_err(|_| failure())
    })
}

pub(crate) fn separate(data: &AudioBuffer, cancel: impl Fn() -> bool) -> Result<Parts> {
    use soundcraft_dsp::offline::resample_cancellable;
    let frames = data.channels[0].len();
    if data.sample_rate < 8000
        || (frames as u128 * RATE as u128 + data.sample_rate as u128 / 2) / data.sample_rate as u128 > (1u128 << 23)
        || frames < 2
    {
        return Err(fail("Select a shorter interval (at most 190 seconds) with at least two samples at 8 kHz or higher"));
    }
    if cancel() {
        return Err(fail("Separation cancelled"));
    }
    let input = resample_cancellable(&data.channels, data.sample_rate, RATE, &cancel).ok_or_else(|| fail("Separation cancelled"))?;
    if input[0].is_empty() || cancel() {
        return Err(fail("Empty or cancelled selection"));
    }
    let mut parts = infer(&input, &cancel)?;
    for part in &mut parts {
        if cancel() {
            return Err(fail("Separation cancelled"));
        }
        *part = resample_cancellable(part, RATE, data.sample_rate, &cancel).ok_or_else(|| fail("Separation cancelled"))?;
        for ch in part {
            ch.resize(frames, 0.);
        }
    }
    // Preserve the sum even through sample-rate conversion. Assign the model
    // residual to accompaniment, keeping the three isolated estimates intact.
    for (c, ch) in data.channels.iter().enumerate() {
        for (i, &sample) in ch.iter().enumerate() {
            if i % 16384 == 0 && cancel() {
                return Err(fail("Separation cancelled"));
            }
            let residual = sample - parts.iter().map(|p| p[c][i]).sum::<f32>();
            parts[3][c][i] += residual;
        }
    }
    if !parts.iter().flatten().flatten().all(|v| v.is_finite()) {
        return Err(fail("Invalid separated signal"));
    }
    if cancel() {
        return Err(fail("Separation cancelled"));
    }
    Ok(parts)
}

fn read_samples(source: &mut impl Read, channels: &mut [Vec<f32>]) -> io::Result<()> {
    let mut buf = vec![0u8; 65536];
    for ch in channels {
        for block in ch.chunks_mut(buf.len() / 4) {
            source.read_exact(&mut buf[..block.len() * 4])?;
            for (sample, bytes) in block.iter_mut().zip(buf.as_chunks::<4>().0) {
                *sample = f32::from_le_bytes(*bytes);
                if !sample.is_finite() {
                    return Err(io::ErrorKind::InvalidData.into());
                }
            }
        }
    }
    Ok(())
}
fn studio_voice_needs_model(p: &serde_json::Value) -> Result<bool> {
    let enabled = match p.get("ai") {
        None => true,
        Some(v) => v.as_bool().ok_or_else(|| fail("Expected boolean ai"))?,
    };
    Ok(enabled && p["amount"].as_f64() != Some(0.))
}

pub(crate) fn render(
    data: &AudioBuffer,
    p: &serde_json::Value,
    script: &str,
    cancel: impl Fn() -> bool,
) -> Result<(serde_json::Value, Vec<Vec<f32>>)> {
    render_in_pack(&pin_pack()?, data, p, script, cancel)
}

pub(crate) fn render_in_pack(
    pack: &ModelPack,
    data: &AudioBuffer,
    p: &serde_json::Value,
    script: &str,
    cancel: impl Fn() -> bool,
) -> Result<(serde_json::Value, Vec<Vec<f32>>)> {
    let input = &data.channels;
    let config = serde_json::to_vec(p).map_err(|_| fail("Invalid settings"))?;
    if config.len() > 8 * 1024 * 1024 {
        return Err(fail("Settings too large"));
    }
    let needs_model = match p["tool"].as_str() {
        Some("studio_voice") => studio_voice_needs_model(p)?,
        Some("essential") => p["role"].as_str().unwrap_or("Auto") == "Auto",
        Some("arrange") => p["protect"] == true && p["order"].as_str().is_none_or(|v| v.trim().is_empty()),
        _ => false,
    };
    let mut cmd = worker(pack, needs_model)?;
    let code = format!("{}\n{}\nrun()\n", include_str!("processor.py"), script);
    cmd.args(["-I", "-B", "-c", &code]).arg(input.len().to_string()).arg(input[0].len().to_string()).arg(data.sample_rate.to_string());
    if cancel() {
        return Err(fail("Processor cancelled"));
    }
    let mut child =
        cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().map_err(|_| fail("Cannot start the local processor"))?;
    let mut sink = child.stdin.take().ok_or_else(|| fail("Missing input pipe"))?;
    let mut source = child.stdout.take().ok_or_else(|| fail("Missing output pipe"))?;
    let stopped = std::sync::atomic::AtomicBool::new(false);
    let stop = &stopped;
    std::thread::scope(|scope| {
        let (hold, pipe) = std::sync::mpsc::channel();
        let task = std::thread::Builder::new()
            .spawn_scoped(scope, move || -> Result<_> {
                let broken = || fail("Processor stopped. Check docs/audio-tools.md and model installation.");
                sink.write_all(&(config.len() as u32).to_le_bytes())
                    .and_then(|_| sink.write_all(&config))
                    .and_then(|_| send(input, &mut sink, stop))
                    .map_err(|_| broken())?;
                hold.send(sink).map_err(|_| broken())?;
                let mut header = [0; 8];
                source.read_exact(&mut header).map_err(|_| broken())?;
                let [a, b, c, d, e, f, g, h] = header;
                let (a, b) = ([a, b, c, d], [e, f, g, h]);
                let bytes = u32::from_le_bytes(a) as usize;
                let frames = u32::from_le_bytes(b) as usize;
                if bytes > 40 * 1024 * 1024 || frames > 16777216 / input.len() {
                    return Err(fail("Invalid processor response"));
                }
                let mut buf = vec![0; bytes];
                source.read_exact(&mut buf).map_err(|_| broken())?;
                let report: serde_json::Value = serde_json::from_slice(&buf).map_err(|_| broken())?;
                if let Some(error) = report["error"].as_str() {
                    return Err(fail(error));
                }
                if frames == 0 {
                    return Err(fail("Empty result"));
                }
                let mut out = vec![vec![0f32; frames]; input.len()];
                read_samples(&mut source, &mut out).map_err(|_| broken())?;
                // The protocol is one response per child. Keep the EOF check inside
                // the supervised task so cancellation and the deadline still apply.
                if source.read(&mut [0u8; 1]).map_err(|_| broken())? != 0 {
                    return Err(fail("Unexpected trailing processor data"));
                }
                Ok((report, out))
            })
            .map_err(|_| {
                let _ = child.kill();
                let _ = child.wait();
                fail("Cannot start processor thread")
            })?;
        let now = std::time::Instant::now();
        while !task.is_finished() {
            if cancel() || now.elapsed() > Duration::from_secs(3600) {
                stop.store(true, std::sync::atomic::Ordering::Relaxed);
                drop(pipe);
                let _ = child.kill();
                let _ = child.wait();
                return Err(fail("Processing cancelled"));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let result = task.join().map_err(|_| {
            let _ = child.kill();
            let _ = child.wait();
            fail("Processor interrupted")
        })?;
        if result.is_err() {
            let _ = child.kill();
        }
        let status = finish_worker(&mut child, now, cancel);
        let output = result?;
        if !status? {
            return Err(fail("Processing failed"));
        }
        Ok(output)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waveform_voice_validates_ai_before_requesting_isolation_weights() {
        use serde_json::json;
        for invalid in [json!("false"), json!(0), json!(null)] {
            assert!(studio_voice_needs_model(&json!({"ai": invalid})).is_err());
            assert!(studio_voice_needs_model(&json!({"ai": invalid, "amount": 0})).is_err());
        }
        assert!(studio_voice_needs_model(&json!({})).unwrap());
        assert!(studio_voice_needs_model(&json!({"ai":true,"amount":0.5})).unwrap());
        assert!(!studio_voice_needs_model(&json!({"ai":false})).unwrap());
        assert!(!studio_voice_needs_model(&json!({"ai":true,"amount":0})).unwrap());
    }

    #[cfg(windows)]
    #[test]
    fn waveform_segment_workers_keep_the_pack_chosen_at_admission() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("active-pack");
        let first = format!("pack-{}", "a".repeat(32));
        let second = format!("pack-{}", "b".repeat(32));
        for id in [&first, &second] {
            std::fs::create_dir_all(dir.path().join(id).join("Scripts")).unwrap();
            std::fs::write(dir.path().join(id).join("Scripts/python.exe"), []).unwrap();
        }
        std::fs::write(&marker, &first).unwrap();
        let pack = ModelPack(active_pack(dir.path().to_path_buf()));
        let before = worker(&pack, false).unwrap();
        std::fs::write(&marker, &second).unwrap();
        let after = worker(&pack, false).unwrap();
        let next = worker(&ModelPack(active_pack(dir.path().to_path_buf())), false).unwrap();
        assert_eq!(before.get_program(), after.get_program());
        assert_eq!(before.get_current_dir(), after.get_current_dir());
        assert_ne!(before.get_program(), next.get_program());
    }
    #[test]
    fn waveform_worker_is_reaped_on_cancel_during_exit() {
        const CHILD: &str = "SOUNDCRAFT_TEST_WAIT_FOR_EXIT";
        if std::env::var_os(CHILD).is_some() {
            std::thread::sleep(Duration::from_secs(20));
            return;
        }
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["waveform_worker_is_reaped_on_cancel_during_exit", "--test-threads=1"])
            .env(CHILD, "1")
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let start = std::time::Instant::now();
        assert!(finish_worker(&mut child, start, || true).is_err());
        assert!(child.try_wait().unwrap().is_some());
        assert!(start.elapsed() < Duration::from_secs(10));
    }
    #[test]
    fn waveform_neural_protocol_checks_shape_order_and_finiteness() {
        let x = vec![vec![0.25], vec![-0.5]];
        let mut sent = Vec::new();
        let mut bytes: Vec<_> = (0..8).flat_map(|i| (i as f32).to_le_bytes()).collect();
        send(&x, &mut sent, &std::sync::atomic::AtomicBool::new(false)).unwrap();
        let parts = receive(&x, &bytes[..]).unwrap();
        assert_eq!(sent, [0.25f32.to_le_bytes(), (-0.5f32).to_le_bytes()].concat());
        assert_eq!(parts[2][1], vec![5.]);
        assert!(receive(&x, &bytes[..31]).is_err());
        bytes.extend([0]);
        assert!(receive(&x, &bytes[..]).is_err());
        bytes[..4].copy_from_slice(&f32::NAN.to_le_bytes());
        assert!(receive(&x, &bytes[..32]).is_err());
    }
}
