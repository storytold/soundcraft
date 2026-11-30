//! What a WASAPI endpoint does in exclusive mode (#1942): its device and mix formats and periods,
//! which formats `IsFormatSupported(EXCLUSIVE)` accepts (the channel ladder 12, 10, 8, 6, 4, 2 ch
//! × packed 24 / 24-in-32 / 16-bit / 32-bit float at the session rate, whatever Windows' default
//! format has), the format SoundCraft would open,
//! and a short exclusive capture of every channel with its peak per channel.
//!
//! `cargo run -p soundcraft-wasapi-host --example wasapi_probe -- [--device TEXT] [--seconds S]
//! [--rate HZ] [--buffer N] [--raw] [--no-capture]`
//!
//! - `--device TEXT`: capture endpoints whose name contains TEXT (default: every one).
//! - `--seconds S`: capture length (default 3).
//! - `--rate HZ`: the session rate tried first (default 48000).
//! - `--buffer N`: the buffer in frames the capture asks for (the Playback Engine's buffer size;
//!   default: the device's default period). The capture line says the buffer it runs at.
//! - `--raw`: also capture in shared mode with `AUDCLNT_STREAMOPTIONS_RAW` (plan B for a driver
//!   that refuses exclusive mode).
//! - `--no-capture`: formats only.
//!
//! Render endpoints whose name contains TEXT are listed with their formats and what exclusive
//! mode accepts; nothing is played. Windows only. Exclusive capture takes the endpoint away from
//! other applications while it runs.

#[cfg(windows)]
fn main() {
    probe::run();
}

#[cfg(not(windows))]
fn main() {
    eprintln!("wasapi_probe runs on Windows only");
}

#[cfg(windows)]
mod probe {
    use soundcraft_wasapi_host::format::{CHANNEL_LADDER, Sample, WaveFormat, Width, standard_mask};
    use soundcraft_wasapi_host::period::DevicePeriod;
    use soundcraft_wasapi_host::{CaptureBlock, Endpoint, Flow, Mode, Request, endpoint_formats, endpoints, open_capture, supports_exclusive};
    use std::sync::{Arc, Mutex, PoisonError};
    use std::time::Duration;

    struct Args {
        device: Option<String>,
        seconds: f64,
        rate: u32,
        buffer: Option<u32>,
        raw: bool,
        capture: bool,
    }

    fn args() -> Args {
        let mut a = Args { device: None, seconds: 3.0, rate: 48_000, buffer: None, raw: false, capture: true };
        let mut it = std::env::args().skip(1);
        while let Some(x) = it.next() {
            match x.as_str() {
                "--device" => a.device = it.next(),
                "--seconds" => a.seconds = it.next().and_then(|s| s.parse().ok()).unwrap_or(3.0),
                "--rate" => a.rate = it.next().and_then(|s| s.parse().ok()).unwrap_or(48_000),
                "--buffer" => a.buffer = it.next().and_then(|s| s.parse().ok()),
                "--raw" => a.raw = true,
                "--no-capture" => a.capture = false,
                other => eprintln!("ignoring unknown argument {other}"),
            }
        }
        a
    }

    /// Per-pass counts and per-channel peaks.
    #[derive(Default)]
    struct Stats {
        packets: u64,
        frames: u64,
        silent_packets: u64,
        discontinuities: u64,
        nonzero_samples: u64,
        peaks: Vec<f32>,
        first_qpc: Option<u64>,
        last_qpc: u64,
    }

    impl Stats {
        fn add(&mut self, b: &CaptureBlock<'_>) {
            self.packets += 1;
            self.frames += (b.data.len() / b.channels.max(1)) as u64;
            self.silent_packets += u64::from(b.silent);
            self.discontinuities += u64::from(b.discontinuity);
            self.first_qpc.get_or_insert(b.qpc_100ns);
            self.last_qpc = b.qpc_100ns;
            if self.peaks.len() < b.channels {
                self.peaks.resize(b.channels, 0.0);
            }
            for frame in b.data.chunks_exact(b.channels.max(1)) {
                for (p, x) in self.peaks.iter_mut().zip(frame) {
                    *p = p.max(x.abs());
                    self.nonzero_samples += u64::from(*x != 0.0);
                }
            }
        }
    }

    fn dbfs(x: f32) -> String {
        if x == 0.0 { "exact 0".into() } else { format!("{:.1} dBFS", 20.0 * x.log10()) }
    }

    fn matches(e: &Endpoint, want: Option<&str>) -> bool {
        want.is_none_or(|w| e.name.to_lowercase().contains(&w.to_lowercase()))
    }

    fn answer(a: Result<(), String>) -> String {
        a.map_or_else(|e| e, |()| "S_OK".into())
    }

    fn show_formats(e: &Endpoint, rate: u32, buffer: Option<u32>, width: Width) {
        println!("  id: {}", e.id);
        let f = match endpoint_formats(&e.id) {
            Ok(f) => f,
            Err(err) => return println!("  formats: error: {err}"),
        };
        let show = |f: &Option<WaveFormat>| f.map_or_else(|| "(not readable)".into(), |f| format!("{} (mask 0x{:X})", f.describe(), f.channel_mask));
        println!("  device format (PKEY_AudioEngine_DeviceFormat): {}", show(&f.device));
        println!("  mix format (GetMixFormat): {}", show(&f.mix));
        let periods = DevicePeriod { default_hns: f.period_hns.0, min_hns: f.period_hns.1 };
        let (min, default) = periods.frames(rate);
        println!(
            "  device period: default {} × 100 ns ({default} frames at {rate} Hz), minimum {} × 100 ns ({min} frames)",
            f.period_hns.0, f.period_hns.1
        );
        let asked: Vec<String> =
            periods.candidates(buffer, rate).iter().map(|p| soundcraft_wasapi_host::format::hns_to_frames(*p, rate).to_string()).collect();
        println!(
            "  periods an exclusive open asks for, in order (buffer {}): {} frames",
            buffer.map_or("default".into(), |b| b.to_string()),
            asked.join(", ")
        );
        println!("  device format differs from the mix format in channels or rate: {}", f.mismatched());
        // The channel ladder at the session rate, independent of Windows' default format.
        let mut ladder = Vec::new();
        for ch in CHANNEL_LADDER {
            for sample in [Sample::I24, Sample::I24In32, Sample::I16, Sample::F32] {
                ladder.push(WaveFormat { channels: ch, rate, sample, channel_mask: standard_mask(ch) });
            }
        }
        match supports_exclusive(&e.id, &ladder) {
            Ok(answers) => {
                println!("  IsFormatSupported(EXCLUSIVE), channel ladder at {rate} Hz (standard masks, 0 above 8 ch):");
                for (f, a) in ladder.iter().zip(answers) {
                    println!("    {:<40} mask 0x{:<4X} {}", f.describe(), f.channel_mask, answer(a));
                }
            }
            Err(err) => println!("  IsFormatSupported(EXCLUSIVE), channel ladder: error: {err}"),
        }
        // What an open tries, in order, and the first the driver takes.
        let candidates = WaveFormat::exclusive_candidates(f.device.as_ref(), f.mix.as_ref(), Some(rate), width);
        let mut also = candidates.clone();
        for r in [44_100, 48_000, 96_000] {
            for c in &candidates {
                let x = WaveFormat { rate: r, ..*c };
                if !also.contains(&x) {
                    also.push(x);
                }
            }
        }
        match supports_exclusive(&e.id, &also) {
            Ok(answers) => {
                println!("  IsFormatSupported(EXCLUSIVE), in the order an exclusive open tries:");
                let mut chosen = None;
                for (f, a) in also.iter().zip(answers) {
                    let tried = candidates.contains(f);
                    if tried && chosen.is_none() && a.is_ok() {
                        chosen = Some(*f);
                    }
                    let tag = if tried { "" } else { "  (extra rate, not tried on open)" };
                    println!("    {:<40} mask 0x{:<4X} {}{tag}", f.describe(), f.channel_mask, answer(a));
                }
                match (chosen, f.device) {
                    (Some(c), Some(d)) if c.channels != d.channels => println!(
                        "  exclusive open would choose: {} (Windows' default format has {} ch; exclusive mode does not need it changed)",
                        c.describe(),
                        d.channels
                    ),
                    (Some(c), _) => println!("  exclusive open would choose: {}", c.describe()),
                    (None, _) => println!("  exclusive open would choose: none (no candidate is accepted)"),
                }
            }
            Err(err) => println!("  IsFormatSupported(EXCLUSIVE): error: {err}"),
        }
    }

    fn capture(e: &Endpoint, req: Request, seconds: f64) {
        let label = req.mode.name();
        let stats = Arc::new(Mutex::new(Stats::default()));
        let errors = Arc::new(Mutex::new(Vec::<String>::new()));
        let (s, er) = (Arc::clone(&stats), Arc::clone(&errors));
        let opened = open_capture(
            &e.id,
            req,
            move |_: &WaveFormat| move |b: &CaptureBlock<'_>| s.lock().unwrap_or_else(PoisonError::into_inner).add(b),
            move |err| er.lock().unwrap_or_else(PoisonError::into_inner).push(format!("{} (device gone: {})", err.message, err.gone)),
        );
        let stream = match opened {
            Ok(s) => s,
            Err(err) => return println!("  {label} capture: did not open: {err}"),
        };
        let f = stream.format();
        let asked = req.buffer_frames.map_or_else(|| "default".to_string(), |b| b.to_string());
        let (min, default) = stream.device_periods();
        println!(
            "  {label} capture: opened at {} (buffer {} frames = {:.2} ms; asked {asked}; device periods: minimum {min}, default {default} frames; GetStreamLatency {} × 100 ns); recording {seconds} s …",
            f.describe(),
            stream.buffer_frames(),
            f64::from(stream.buffer_frames()) * 1000.0 / f64::from(f.rate.max(1)),
            stream.stream_latency_hns()
        );
        std::thread::sleep(Duration::from_secs_f64(seconds));
        drop(stream);
        let st = stats.lock().unwrap_or_else(PoisonError::into_inner);
        let qpc_s = st.first_qpc.map_or(0.0, |q| st.last_qpc.saturating_sub(q) as f64 / 1e7);
        println!(
            "  {label} capture: {} packets, {} frames ({:.0} frames/s by QPC over {:.2} s), {} packets marked SILENT, {} discontinuities, {} non-zero samples",
            st.packets,
            st.frames,
            if qpc_s > 0.0 { st.frames as f64 / qpc_s } else { 0.0 },
            qpc_s,
            st.silent_packets,
            st.discontinuities,
            st.nonzero_samples
        );
        for (i, p) in st.peaks.iter().enumerate() {
            println!("    In {:>2}: peak {}", i + 1, dbfs(*p));
        }
        for err in errors.lock().unwrap_or_else(PoisonError::into_inner).iter() {
            println!("  {label} capture: stream error: {err}");
        }
    }

    pub fn run() {
        let a = args();
        println!("wasapi_probe {} (session rate {} Hz)", env!("CARGO_PKG_VERSION"), a.rate);
        for (flow, title) in [(Flow::Capture, "Capture"), (Flow::Render, "Render")] {
            let list = match endpoints(flow) {
                Ok(l) => l,
                Err(err) => {
                    println!("{title} endpoints: error: {err}");
                    continue;
                }
            };
            for e in list.iter().filter(|e| matches(e, a.device.as_deref())) {
                println!("{title}: {}", e.name);
                // As SoundCraft opens them: an input with every channel, an output as wide as stereo.
                show_formats(e, a.rate, a.buffer, if flow == Flow::Capture { Width::Most } else { Width::Fewest(2) });
                if flow == Flow::Capture && a.capture {
                    capture(e, Request::exclusive(Some(a.rate), a.buffer), a.seconds);
                    if a.raw {
                        capture(e, Request { mode: Mode::SharedRaw, ..Request::exclusive(Some(a.rate), a.buffer) }, a.seconds);
                    }
                }
            }
        }
    }
}
