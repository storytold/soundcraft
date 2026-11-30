//! Round-trip latency through a loopback cable (#1942): render and capture open together, a short
//! click plays on outputs 1/2 every 0.5 s, and each click is found again on the chosen input
//! channels. Reports the offset per input channel in samples and ms (median, min and max over the
//! clicks), and what glitched over the run.
//!
//! `cargo run --release -p soundcraft-wasapi-host --example wasapi_latency -- --device TEXT
//! [--mode exclusive|shared|raw] [--render-mode M] [--capture-mode M] [--buffer N]
//! [--render-buffer N] [--capture-buffer N] [--render-channels N] [--capture-channels N]
//! [--render-first] [--stagger-ms MS] [--render-format F] [--capture-format F]
//! [--render-drive D] [--capture-drive D] [--in-channel K[,K…]] [--rate HZ] [--clicks N]
//! [--seconds S] [--amp A]`
//!
//! - `--device TEXT`: the render and capture endpoints whose names contain TEXT ("Model 12").
//!   `--render TEXT` / `--capture TEXT` choose each side by itself.
//! - `--mode`: `exclusive` (as SoundCraft's Exclusive mode opens: the input with every channel
//!   the driver takes, the output with the fewest that hold stereo, the period for `--buffer`), `shared` (Windows' audio engine at its mix format, as cpal opens
//!   shared mode) or `raw` (shared with `AUDCLNT_STREAMOPTIONS_RAW`). Default exclusive.
//!   `--render-mode` / `--capture-mode` set one side (for example a shared output measured on an
//!   exclusive input, when the shared input has too few channels to reach the loop).
//! - `--buffer N`: the buffer in frames both sides ask for (default: the device default period).
//!   `--render-buffer N` / `--capture-buffer N` set one side (SoundCraft asks the input for the
//!   frames the output runs at: `--render-buffer 128 --capture-buffer 144` is its 128 → 144 case).
//! - `--render-channels N` / `--capture-channels N`: exclusive mode opens the fewest channels the
//!   driver takes that hold N (N itself when it takes N), instead of the default (render: 2,
//!   capture: the most).
//! - `--render-first`: open the render side first and the capture `--stagger-ms` later (default
//!   2000), as SoundCraft does (its output opens with the device, its input on the first record
//!   or monitor); the clicks then start a second after the capture opened. By default the
//!   capture opens first and the render right after it.
//! - `--render-format F` / `--capture-format F` (exclusive mode): open at this sample format
//!   only, `packed24`, `int24in32`, `int16`, `int32` or `float32`, instead of the first of the
//!   candidates the driver takes. Before opening, the probe prints what
//!   `IsFormatSupported(EXCLUSIVE)` answers for the first candidate of each of packed24,
//!   int24in32, int16 and float32 (the channels and rate the open would ask for), and stops with
//!   `format refused` when it refuses the one chosen.
//! - `--render-drive D` / `--capture-drive D` (exclusive mode): `event` (default, as SoundCraft:
//!   `AUDCLNT_STREAMFLAGS_EVENTCALLBACK`) or `poll` (timer-driven: no event flag, a buffer of one
//!   period, the thread sleeps half of it and moves what `GetCurrentPadding` /
//!   `GetNextPacketSize` allow; Microsoft's documented pattern, see
//!   `soundcraft_wasapi_host::drive`).
//! - `--in-channel K[,K…]`: the input channels (1-based) the click is looked for on (default 3).
//! - `--rate HZ` (default 48000), `--clicks N` (default 20), `--seconds S`: the run length
//!   (default: long enough for the clicks; give 30 for the glitch count), `--amp A`: the click's
//!   level, full scale 1.0 (default 0.5).
//!
//! The offset of a click is the time from when its render buffer was handed to WASAPI (the QPC
//! clock in the render callback, plus the click's place in the buffer) to the capture timestamp
//! of the sample where it arrives (`GetBuffer`'s QPC position for the packet, plus the sample's
//! place in it): output buffering, the converters and the cable, and the input side up to the
//! device. "to the app" adds the capture delivery (when the capture callback got the packet). The
//! arrival is the first sample at half the click's peak within 0.45 s.
//!
//! Each stream's line gives `GetStreamLatency` (what the driver reports) and the
//! `IAudioClock::GetFrequency`. The render queue is measured: once a second the render thread
//! reads `IAudioClock::GetPosition` (the sample now playing, with its QPC time) and takes
//! frames released to the render buffer (prefill included) less frames played; its median is
//! `render_queue_frames` in `SUMMARY`. It includes the endpoint buffer the stream itself fills
//! (up to two periods event-driven); the rest is what the driver holds below WASAPI, if its
//! position reports the sample really playing.
//!
//! Glitches: capture packets flagged `DATA_DISCONTINUITY`, gaps in the capture timestamps,
//! frames short of what the timestamps span, and callbacks that woke more than 1.5 periods after
//! the previous one (render and capture), plus any stream error. The last line, `SUMMARY {…}`,
//! is the same as JSON. Windows only; exclusive mode takes the endpoints away from other
//! applications while it runs.

#[cfg(any(windows, test))]
mod detect {
    /// 100 ns units per second (the QPC unit WASAPI uses).
    pub const HNS: u64 = 10_000_000;

    /// The render frames the clicks start at: `first_s` in, then every `interval_s`.
    pub fn click_frames(rate: u32, clicks: usize, first_s: f64, interval_s: f64) -> Vec<u64> {
        let r = f64::from(rate);
        (0..clicks).map(|k| ((first_s + k as f64 * interval_s) * r).round() as u64).collect()
    }

    /// One input channel's capture: its samples, and per packet the index of its first sample and
    /// that sample's capture timestamp (100 ns).
    pub struct Capture<'a> {
        pub rate: u32,
        pub first: &'a [usize],
        pub stamp: &'a [u64],
        pub samples: &'a [f32],
    }

    impl Capture<'_> {
        /// The packet holding sample `i`.
        fn packet(&self, i: usize) -> Option<usize> {
            self.first.partition_point(|&f| f <= i).checked_sub(1)
        }

        /// The capture time of sample `i`.
        pub fn time_of(&self, i: usize) -> Option<u64> {
            let p = self.packet(i)?;
            let (f, s) = (*self.first.get(p)?, *self.stamp.get(p)?);
            Some(s + (i - f) as u64 * HNS / u64::from(self.rate.max(1)))
        }

        /// The first sample captured at or after `t`.
        pub fn index_at(&self, t: u64) -> usize {
            let (mut lo, mut hi) = (0, self.samples.len());
            while lo < hi {
                let mid = lo + (hi - lo) / 2;
                if self.time_of(mid).is_some_and(|x| x < t) {
                    lo = mid + 1;
                } else {
                    hi = mid;
                }
            }
            lo
        }
    }

    /// Where a click arrived.
    #[derive(Debug, Clone, Copy, PartialEq)]
    pub struct Arrival {
        pub index: usize,
        pub time: u64,
        pub peak: f32,
    }

    /// The click handed to WASAPI at `t_out`, found in `c`: the first sample at half the largest
    /// magnitude within 0.45 s after `t_out`, if that peak stands clear of the 50 ms before it
    /// (4 times its peak) and of the floor (−80 dBFS).
    pub fn detect(c: &Capture<'_>, t_out: u64) -> Option<Arrival> {
        let (from, to) = (c.index_at(t_out), c.index_at(t_out + HNS * 45 / 100));
        let before = c.index_at(t_out.saturating_sub(HNS / 20));
        let window = c.samples.get(from..to)?;
        let (at, peak) = window.iter().enumerate().fold((0, 0.0f32), |(bi, bp), (i, x)| if x.abs() > bp { (i, x.abs()) } else { (bi, bp) });
        let noise = c.samples.get(before..from).unwrap_or_default().iter().fold(0.0f32, |m, x| m.max(x.abs()));
        if peak < 1e-4 || peak < 4.0 * noise {
            return None;
        }
        let onset = window.get(..=at)?.iter().position(|x| x.abs() >= 0.5 * peak)?;
        let index = from + onset;
        Some(Arrival { index, time: c.time_of(index)?, peak })
    }

    /// Median, minimum and maximum (`None` for no values).
    pub fn stats(values: &[f64]) -> Option<(f64, f64, f64)> {
        let mut v: Vec<f64> = values.iter().copied().filter(|x| x.is_finite()).collect();
        if v.is_empty() {
            return None;
        }
        v.sort_by(f64::total_cmp);
        let n = v.len();
        let median = if n % 2 == 1 { v[n / 2] } else { (v[n / 2 - 1] + v[n / 2]) / 2.0 };
        Some((median, v[0], v[n - 1]))
    }
}

#[cfg(windows)]
fn main() {
    run::run();
}

#[cfg(not(windows))]
fn main() {
    eprintln!("wasapi_latency runs on Windows only");
}

#[cfg(windows)]
mod run {
    use crate::detect::{Capture, HNS, click_frames, detect, stats};
    use soundcraft_wasapi_host::format::WaveFormat;
    use soundcraft_wasapi_host::{
        CaptureBlock, Drive, Endpoint, Flow, Mode, Request, Sample, Stream, Width, endpoint_formats, endpoints, now_100ns, open_capture, open_render,
        supports_exclusive,
    };
    use std::sync::{Arc, Mutex, PoisonError};
    use std::time::Duration;

    /// Clicks start after this warm-up, so both streams have settled.
    const FIRST_S: f64 = 1.0;
    const INTERVAL_S: f64 = 0.5;

    struct Args {
        render: Option<String>,
        capture: Option<String>,
        render_mode: Mode,
        capture_mode: Mode,
        render_buffer: Option<u32>,
        capture_buffer: Option<u32>,
        render_width: Width,
        capture_width: Width,
        render_first: bool,
        stagger_ms: u64,
        render_sample: Option<Sample>,
        capture_sample: Option<Sample>,
        render_drive: Drive,
        capture_drive: Drive,
        inputs: Vec<usize>,
        rate: u32,
        clicks: usize,
        seconds: Option<f64>,
        amp: f32,
    }

    fn mode(s: &str) -> Mode {
        match s {
            "shared" => Mode::Shared,
            "raw" => Mode::SharedRaw,
            "exclusive" => Mode::Exclusive,
            other => {
                eprintln!("unknown mode {other}; using exclusive");
                Mode::Exclusive
            }
        }
    }

    fn sample(s: &str) -> Result<Option<Sample>, String> {
        Sample::from_name(s).map(Some).ok_or_else(|| format!("unknown sample format “{s}” (packed24, int24in32, int16, int32, float32)"))
    }

    fn drive(s: &str) -> Result<Drive, String> {
        Drive::from_name(s).ok_or_else(|| format!("unknown drive “{s}” (event, poll)"))
    }

    fn args() -> Result<Args, String> {
        let mut a = Args {
            render: None,
            capture: None,
            render_mode: Mode::Exclusive,
            capture_mode: Mode::Exclusive,
            render_buffer: None,
            capture_buffer: None,
            render_width: Width::Fewest(2),
            capture_width: Width::Most,
            render_first: false,
            stagger_ms: 2000,
            render_sample: None,
            capture_sample: None,
            render_drive: Drive::Event,
            capture_drive: Drive::Event,
            inputs: vec![3],
            rate: 48_000,
            clicks: 20,
            seconds: None,
            amp: 0.5,
        };
        let mut it = std::env::args().skip(1);
        while let Some(x) = it.next() {
            let mut val = || it.next().unwrap_or_default();
            match x.as_str() {
                "--device" => {
                    let d = val();
                    (a.render, a.capture) = (Some(d.clone()), Some(d));
                }
                "--render" => a.render = Some(val()),
                "--capture" => a.capture = Some(val()),
                "--mode" => {
                    let m = mode(&val());
                    (a.render_mode, a.capture_mode) = (m, m);
                }
                "--render-mode" => a.render_mode = mode(&val()),
                "--capture-mode" => a.capture_mode = mode(&val()),
                "--buffer" => {
                    let b = val().parse().ok();
                    (a.render_buffer, a.capture_buffer) = (b, b);
                }
                "--render-buffer" => a.render_buffer = val().parse().ok(),
                "--capture-buffer" => a.capture_buffer = val().parse().ok(),
                "--render-channels" => a.render_width = val().parse().map_or(a.render_width, Width::Fewest),
                "--capture-channels" => a.capture_width = val().parse().map_or(a.capture_width, Width::Fewest),
                "--render-first" => a.render_first = true,
                "--stagger-ms" => a.stagger_ms = val().parse().unwrap_or(2000),
                "--render-format" => a.render_sample = sample(&val())?,
                "--capture-format" => a.capture_sample = sample(&val())?,
                "--render-drive" => a.render_drive = drive(&val())?,
                "--capture-drive" => a.capture_drive = drive(&val())?,
                "--in-channel" => a.inputs = val().split(',').filter_map(|k| k.trim().parse().ok()).filter(|&k| k > 0).collect(),
                "--rate" => a.rate = val().parse().unwrap_or(48_000),
                "--clicks" => a.clicks = val().parse().unwrap_or(20),
                "--seconds" => a.seconds = val().parse().ok(),
                "--amp" => a.amp = val().parse().unwrap_or(0.5),
                other => eprintln!("ignoring unknown argument {other}"),
            }
        }
        Ok(a)
    }

    /// What the render side did.
    #[derive(Default)]
    struct RenderLog {
        rate: u32,
        /// Per click: its number and when it was handed to WASAPI (100 ns).
        clicks: Vec<(usize, u64)>,
        frames: u64,
        late: u64,
        last: Option<(u64, u64)>,
    }

    /// What the capture side got: the measured channels, and per packet its first sample and
    /// capture timestamp.
    #[derive(Default)]
    struct CaptureLog {
        rate: u32,
        channels: usize,
        samples: Vec<Vec<f32>>,
        first: Vec<usize>,
        stamp: Vec<u64>,
        /// Per packet: when the callback got it minus its capture timestamp (100 ns).
        delivery: Vec<u64>,
        discontinuities: u64,
        gaps: u64,
        late: u64,
        last: Option<(u64, u64, u64)>,
    }

    fn find(flow: Flow, want: Option<&str>) -> Option<Endpoint> {
        let want = want?.to_lowercase();
        endpoints(flow).ok()?.into_iter().find(|e| e.name.to_lowercase().contains(&want))
    }

    fn describe(label: &str, e: &Endpoint, req: Request, s: &Stream) {
        let f = s.format();
        let (min, default) = s.device_periods();
        println!(
            "{label}: “{}” opened {} at {} (buffer {} frames = {:.2} ms; asked {}; {}-driven; device periods: minimum {min}, default {default} frames; GetStreamLatency {} × 100 ns = {:.0} frames; IAudioClock frequency {} Hz)",
            e.name,
            req.mode.name(),
            f.describe(),
            s.buffer_frames(),
            f64::from(s.buffer_frames()) * 1000.0 / f64::from(f.rate.max(1)),
            req.buffer_frames.map_or_else(|| "default".to_string(), |b| b.to_string()),
            s.drive().name(),
            s.stream_latency_hns(),
            s.stream_latency_hns() as f64 * f64::from(f.rate) / 1e7,
            s.clock_hz()
        );
    }

    /// The sample formats `--render-format` / `--capture-format` are compared over.
    const COMPARED: [Sample; 4] = [Sample::I24, Sample::I24In32, Sample::I16, Sample::F32];

    /// In exclusive mode: print what `IsFormatSupported(EXCLUSIVE)` answers for the first
    /// candidate of each compared sample format (the one an open forced to it asks for first),
    /// and whether the forced one (`req.sample`) is accepted. `Err` with the reason when it is
    /// refused or can't be checked.
    fn check_formats(label: &str, e: &Endpoint, req: Request) -> Result<(), String> {
        if req.mode != Mode::Exclusive {
            return Ok(());
        }
        let f = endpoint_formats(&e.id).map_err(|err| format!("{label}: formats not readable: {err}"))?;
        let all = WaveFormat::exclusive_candidates(f.device.as_ref(), f.mix.as_ref(), req.rate, req.width);
        let mut first: Vec<WaveFormat> = COMPARED.iter().filter_map(|&s| WaveFormat::with_sample(all.clone(), Some(s)).first().copied()).collect();
        if let Some(c) = req.sample.and_then(|s| WaveFormat::with_sample(all.clone(), Some(s)).first().copied()).filter(|c| !first.contains(c)) {
            first.push(c);
        }
        let answers = supports_exclusive(&e.id, &first).map_err(|err| format!("{label}: IsFormatSupported failed: {err}"))?;
        let shown: Vec<String> = first
            .iter()
            .zip(&answers)
            .map(|(c, a)| format!("{} = {}: {}", c.sample.name(), c.describe(), a.clone().err().unwrap_or_else(|| "S_OK".into())))
            .collect();
        println!("{label} formats, IsFormatSupported(EXCLUSIVE) on the first candidate of each: {}", shown.join("; "));
        let Some(want) = req.sample else { return Ok(()) };
        match first.iter().zip(&answers).find(|(c, _)| c.sample == want) {
            None => Err(format!("{label}: --{label}-format {}: no candidate has that sample format", want.name())),
            Some((c, Err(hr))) => Err(format!("{label}: --{label}-format {} refused: {} answers {hr}", want.name(), c.describe())),
            Some((_, Ok(()))) => Ok(()),
        }
    }

    fn open_capture_side(
        e: &Endpoint,
        req: Request,
        inputs: &[usize],
        log: &Arc<Mutex<CaptureLog>>,
        errors: &Arc<Mutex<Vec<String>>>,
    ) -> Option<Stream> {
        let (lg, er) = (Arc::clone(log), Arc::clone(errors));
        let inputs = inputs.to_vec();
        let make = move |f: &WaveFormat| {
            {
                let mut l = lg.lock().unwrap_or_else(PoisonError::into_inner);
                (l.rate, l.channels) = (f.rate, usize::from(f.channels));
                l.samples = inputs.iter().map(|_| Vec::with_capacity(f.rate as usize * 40)).collect();
            }
            let inputs = inputs.clone();
            move |b: &CaptureBlock<'_>| {
                let recv = now_100ns();
                let mut l = lg.lock().unwrap_or_else(PoisonError::into_inner);
                let ch = b.channels.max(1);
                let n = (b.data.len() / ch) as u64;
                let rate = u64::from(l.rate.max(1));
                if let Some((stamp, frames, at)) = l.last {
                    let expected = stamp + frames * HNS / rate;
                    if b.qpc_100ns > expected + frames * HNS / rate / 2 {
                        l.gaps += 1;
                    }
                    if recv.saturating_sub(at) > frames * HNS * 3 / rate / 2 {
                        l.late += 1;
                    }
                }
                l.last = Some((b.qpc_100ns, n, recv));
                l.discontinuities += u64::from(b.discontinuity);
                let first = l.samples.first().map_or(0, Vec::len);
                l.first.push(first);
                l.stamp.push(b.qpc_100ns);
                l.delivery.push(recv.saturating_sub(b.qpc_100ns));
                for (slot, &k) in inputs.iter().enumerate() {
                    let column = b.data.iter().skip(k - 1).step_by(ch).copied();
                    if let Some(v) = l.samples.get_mut(slot) {
                        if k <= ch {
                            v.extend(column);
                        } else {
                            v.extend(std::iter::repeat_n(0.0, n as usize));
                        }
                    }
                }
            }
        };
        let on_error = move |e: soundcraft_wasapi_host::StreamError| {
            er.lock().unwrap_or_else(PoisonError::into_inner).push(format!("capture: {} (device gone: {})", e.message, e.gone));
        };
        match open_capture(&e.id, req, make, on_error) {
            Ok(s) => Some(s),
            Err(err) => {
                println!("capture: “{}” did not open {}: {err}", e.name, req.mode.name());
                None
            }
        }
    }

    fn open_render_side(
        e: &Endpoint,
        req: Request,
        (clicks, amp, first_s): (usize, f32, f64),
        log: &Arc<Mutex<RenderLog>>,
        errors: &Arc<Mutex<Vec<String>>>,
    ) -> Option<Stream> {
        let (lg, er) = (Arc::clone(log), Arc::clone(errors));
        let make = move |f: &WaveFormat| {
            let rate = f.rate;
            let at = click_frames(rate, clicks, first_s, INTERVAL_S);
            lg.lock().unwrap_or_else(PoisonError::into_inner).rate = rate;
            let mut written = 0u64;
            move |out: &mut [f32], channels: usize| {
                let now = now_100ns();
                out.fill(0.0);
                let ch = channels.max(1);
                let n = (out.len() / ch) as u64;
                let mut l = lg.lock().unwrap_or_else(PoisonError::into_inner);
                for (k, &c) in at.iter().enumerate().filter(|(_, c)| (written..written + n).contains(*c)) {
                    let i = (c - written) as usize * ch;
                    // Outputs 1 and 2 (or 1 alone on a mono endpoint).
                    for s in out.iter_mut().skip(i).take(ch.min(2)) {
                        *s = amp;
                    }
                    l.clicks.push((k, now + (c - written) * HNS / u64::from(rate.max(1))));
                }
                if let Some((t, frames)) = l.last
                    && now.saturating_sub(t) > frames * HNS * 3 / u64::from(rate.max(1)) / 2
                {
                    l.late += 1;
                }
                l.last = Some((now, n));
                l.frames += n;
                written += n;
            }
        };
        let on_error = move |e: soundcraft_wasapi_host::StreamError| {
            er.lock().unwrap_or_else(PoisonError::into_inner).push(format!("render: {} (device gone: {})", e.message, e.gone));
        };
        match open_render(&e.id, req, make, on_error) {
            Ok(s) => Some(s),
            Err(err) => {
                println!("render: “{}” did not open {}: {err}", e.name, req.mode.name());
                None
            }
        }
    }

    fn ms(samples: f64, rate: u32) -> f64 {
        samples * 1000.0 / f64::from(rate.max(1))
    }

    /// Measure every input channel; one JSON object per channel.
    fn report(r: &RenderLog, c: &CaptureLog, inputs: &[usize]) -> Vec<serde_like::Obj> {
        let mut out = Vec::new();
        for (slot, &k) in inputs.iter().enumerate() {
            let mut o = serde_like::Obj::default();
            o.num("in_channel", k as f64);
            if k > c.channels {
                println!("In {k}: not open (the capture has {} channels)", c.channels);
                o.str("result", "not open");
                out.push(o);
                continue;
            }
            let samples = c.samples.get(slot).map_or(&[][..], Vec::as_slice);
            let cap = Capture { rate: c.rate, first: &c.first, stamp: &c.stamp, samples };
            let (mut offsets, mut to_app, mut peaks) = (Vec::new(), Vec::new(), Vec::new());
            for &(_, t_out) in &r.clicks {
                if let Some(a) = detect(&cap, t_out) {
                    let off = (a.time.saturating_sub(t_out)) as f64 * f64::from(c.rate) / HNS as f64;
                    offsets.push(off);
                    let p = c.first.partition_point(|&f| f <= a.index).saturating_sub(1);
                    to_app.push(off + c.delivery.get(p).copied().unwrap_or(0) as f64 * f64::from(c.rate) / HNS as f64);
                    peaks.push(f64::from(a.peak));
                }
            }
            o.num("clicks_sent", r.clicks.len() as f64);
            o.num("clicks_found", offsets.len() as f64);
            match (stats(&offsets), stats(&to_app)) {
                (Some((med, min, max)), Some((amed, _, _))) => {
                    let peak = stats(&peaks).map_or(0.0, |p| p.0);
                    println!(
                        "In {k}: {}/{} clicks; offset median {med:.1} samples ({:.3} ms), min {min:.1}, max {max:.1} (spread {:.1}); to the app median {amed:.1} samples ({:.3} ms); peak {:.1} dBFS",
                        offsets.len(),
                        r.clicks.len(),
                        ms(med, c.rate),
                        max - min,
                        ms(amed, c.rate),
                        20.0 * peak.max(1e-12).log10()
                    );
                    o.num("median", med);
                    o.num("min", min);
                    o.num("max", max);
                    o.num("median_ms", ms(med, c.rate));
                    o.num("to_app_median", amed);
                    o.num("peak_dbfs", 20.0 * peak.max(1e-12).log10());
                    o.str("result", "measured");
                }
                _ => {
                    println!("In {k}: no click found ({} sent): is the loop cabled and routed?", r.clicks.len());
                    o.str("result", "no click found");
                }
            }
            out.push(o);
        }
        out
    }

    /// A small JSON writer, so the example needs no extra dependency.
    mod serde_like {
        #[derive(Default)]
        pub struct Obj(Vec<(String, String)>);

        impl Obj {
            pub fn num(&mut self, k: &str, v: f64) {
                self.0.push((k.into(), if v.is_finite() { format!("{v}") } else { "null".into() }));
            }
            pub fn str(&mut self, k: &str, v: &str) {
                self.0.push((k.into(), format!("\"{}\"", v.replace('\\', "\\\\").replace('"', "\\\""))));
            }
            pub fn raw(&mut self, k: &str, v: String) {
                self.0.push((k.into(), v));
            }
            pub fn json(&self) -> String {
                format!("{{{}}}", self.0.iter().map(|(k, v)| format!("\"{k}\":{v}")).collect::<Vec<_>>().join(","))
            }
        }
    }

    pub fn run() {
        let a = match args() {
            Ok(a) => a,
            Err(e) => {
                println!("{e}");
                println!("SUMMARY {{\"result\":\"bad argument\"}}");
                return;
            }
        };
        let fmt = |s: Option<Sample>| s.map_or("first accepted", Sample::name);
        println!(
            "wasapi_latency {}: render {} ({:?}, buffer {}, format {}, {}-driven), capture {} ({:?}, buffer {}, format {}, {}-driven), {}, rate {} Hz, {} clicks at {:.0}% full scale",
            env!("CARGO_PKG_VERSION"),
            a.render_mode.name(),
            a.render_width,
            a.render_buffer.map_or_else(|| "default".to_string(), |b| b.to_string()),
            fmt(a.render_sample),
            a.render_drive.name(),
            a.capture_mode.name(),
            a.capture_width,
            a.capture_buffer.map_or_else(|| "default".to_string(), |b| b.to_string()),
            fmt(a.capture_sample),
            a.capture_drive.name(),
            if a.render_first { format!("render first, capture {} ms later", a.stagger_ms) } else { "capture first".to_string() },
            a.rate,
            a.clicks,
            a.amp * 100.0
        );
        let (Some(re), Some(ce)) = (find(Flow::Render, a.render.as_deref()), find(Flow::Capture, a.capture.as_deref())) else {
            println!("no render or capture endpoint matches: give --device TEXT (or --render / --capture)");
            println!("SUMMARY {{\"result\":\"no endpoint\"}}");
            return;
        };
        let errors = Arc::new(Mutex::new(Vec::<String>::new()));
        let (rlog, clog) = (Arc::new(Mutex::new(RenderLog::default())), Arc::new(Mutex::new(CaptureLog::default())));
        let creq = Request {
            rate: Some(a.rate),
            buffer_frames: a.capture_buffer,
            mode: a.capture_mode,
            width: a.capture_width,
            sample: a.capture_sample,
            drive: a.capture_drive,
            measure_clock: true,
        };
        let rreq = Request {
            rate: Some(a.rate),
            buffer_frames: a.render_buffer,
            mode: a.render_mode,
            width: a.render_width,
            sample: a.render_sample,
            drive: a.render_drive,
            measure_clock: true,
        };
        let checked = check_formats("render", &re, rreq).and_then(|()| check_formats("capture", &ce, creq));
        if let Err(e) = checked {
            println!("{e}; not opening");
            let mut o = serde_like::Obj::default();
            o.str("result", "format refused");
            o.str("reason", &e);
            println!("SUMMARY {}", o.json());
            return;
        }
        // By default the capture first, so it runs when the first click comes; with
        // --render-first the render first, the capture later, and the clicks a second after it.
        let (capture, render, first_s) = if a.render_first {
            let first_s = a.stagger_ms as f64 / 1000.0 + FIRST_S;
            let render = open_render_side(&re, rreq, (a.clicks, a.amp, first_s), &rlog, &errors);
            std::thread::sleep(Duration::from_millis(a.stagger_ms));
            let capture = render.as_ref().and_then(|_| open_capture_side(&ce, creq, &a.inputs, &clog, &errors));
            (capture, render, first_s)
        } else {
            let capture = open_capture_side(&ce, creq, &a.inputs, &clog, &errors);
            let render = capture.as_ref().and_then(|_| open_render_side(&re, rreq, (a.clicks, a.amp, FIRST_S), &rlog, &errors));
            (capture, render, FIRST_S)
        };
        let mut summary = serde_like::Obj::default();
        summary.str("render_mode", a.render_mode.name());
        summary.str("capture_mode", a.capture_mode.name());
        summary.num("buffer_asked", a.render_buffer.map_or(f64::NAN, f64::from));
        summary.num("render_buffer_asked", a.render_buffer.map_or(f64::NAN, f64::from));
        summary.num("capture_buffer_asked", a.capture_buffer.map_or(f64::NAN, f64::from));
        summary.str("order", if a.render_first { "render first" } else { "capture first" });
        summary.str("render_format_asked", fmt(a.render_sample));
        summary.str("capture_format_asked", fmt(a.capture_sample));
        summary.str("render_drive", rreq.effective_drive().name());
        summary.str("capture_drive", creq.effective_drive().name());
        let (Some(capture), Some(render)) = (capture, render) else {
            summary.str("result", "did not open");
            println!("SUMMARY {}", summary.json());
            return;
        };
        describe("render", &re, rreq, &render);
        describe("capture", &ce, creq, &capture);
        for (k, s) in [("render", &render), ("capture", &capture)] {
            let f = s.format();
            summary.raw(
                k,
                format!(
                    "{{\"format\":\"{}\",\"sample\":\"{}\",\"channels\":{},\"buffer\":{},\"min_period\":{},\"default_period\":{},\"stream_latency_hns\":{},\"drive\":\"{}\",\"clock_hz\":{}}}",
                    f.describe(),
                    f.sample.name(),
                    f.channels,
                    s.buffer_frames(),
                    s.device_periods().0,
                    s.device_periods().1,
                    s.stream_latency_hns(),
                    s.drive().name(),
                    s.clock_hz()
                ),
            );
        }
        let needed = first_s + a.clicks as f64 * INTERVAL_S + 1.0;
        let seconds = a.seconds.unwrap_or(needed).max(needed);
        std::thread::sleep(Duration::from_secs_f64(seconds));
        let queue: Vec<f64> = render.render_queue_frames().into_iter().map(|q| q as f64).collect();
        let render_rate = render.format().rate;
        let render_buffer = render.buffer_frames();
        drop(render);
        drop(capture);
        let r = rlog.lock().unwrap_or_else(PoisonError::into_inner);
        let c = clog.lock().unwrap_or_else(PoisonError::into_inner);
        let rows = report(&r, &c, &a.inputs);
        // Frames short of what the capture timestamps span.
        let spanned = match (c.stamp.first(), c.stamp.last(), c.last) {
            (Some(&s0), Some(_), Some((last, n, _))) => {
                (last + n * HNS / u64::from(c.rate.max(1))).saturating_sub(s0) as f64 * f64::from(c.rate) / HNS as f64
            }
            _ => 0.0,
        };
        let got = c.samples.first().map_or(0, Vec::len) as f64;
        let short = (spanned - got).max(0.0).round();
        let errs = errors.lock().unwrap_or_else(PoisonError::into_inner).clone();
        println!(
            "glitches over {seconds:.1} s: render late wakes {}, capture late wakes {}, capture gaps {}, capture discontinuities {}, capture frames short of the timestamps {short}, stream errors: {}",
            r.late,
            c.late,
            c.gaps,
            c.discontinuities,
            if errs.is_empty() { "none".to_string() } else { errs.join("; ") }
        );
        match stats(&queue) {
            Some((med, min, max)) => {
                println!(
                    "render queue (frames released − frames played by IAudioClock, once a second): median {med:.0} frames ({:.2} ms), min {min:.0}, max {max:.0}, {} readings; less the render buffer ({render_buffer}): {:.0} frames",
                    ms(med, render_rate),
                    queue.len(),
                    med - f64::from(render_buffer)
                );
                summary.num("render_queue_frames", med);
                summary.num("render_queue_min", min);
                summary.num("render_queue_max", max);
            }
            None => {
                println!("render queue: not measured (the render stream gave no IAudioClock position)");
                summary.num("render_queue_frames", f64::NAN);
            }
        }
        summary.num("render_queue_readings", queue.len() as f64);
        summary.num("seconds", seconds);
        summary.num("render_late", r.late as f64);
        summary.num("capture_late", c.late as f64);
        summary.num("capture_gaps", c.gaps as f64);
        summary.num("discontinuities", c.discontinuities as f64);
        summary.num("frames_short", short);
        summary.num("stream_errors", errs.len() as f64);
        summary.raw("inputs", format!("[{}]", rows.iter().map(serde_like::Obj::json).collect::<Vec<_>>().join(",")));
        summary.str("result", "ran");
        println!("SUMMARY {}", summary.json());
    }
}

#[cfg(test)]
mod tests {
    use super::detect::{Capture, HNS, click_frames, detect, stats};

    const RATE: u32 = 48_000;

    /// A capture of `len` samples in packets of 480 starting at `t0`, with a click (and a short
    /// ring, as a converter gives) `delay` samples after the time `t_out`.
    fn capture(len: usize, t0: u64, t_out: u64, delay: usize, noise: f32) -> (Vec<usize>, Vec<u64>, Vec<f32>) {
        let first: Vec<usize> = (0..len).step_by(480).collect();
        let stamp: Vec<u64> = first.iter().map(|&f| t0 + f as u64 * HNS / u64::from(RATE)).collect();
        let at = ((t_out - t0) * u64::from(RATE) / HNS) as usize + delay;
        let samples = (0..len)
            .map(|i| match i.checked_sub(at) {
                Some(0) => 0.2,
                Some(1) => 0.3,
                Some(2) => -0.1,
                _ => noise * if i % 2 == 0 { 1.0 } else { -1.0 },
            })
            .collect();
        (first, stamp, samples)
    }

    /// A click delayed by D samples is found D samples late (its half-peak onset), with converter
    /// noise around it.
    #[test]
    fn a_delayed_click_is_found_at_its_delay() {
        for delay in [0usize, 37, 300, 1303] {
            let t_out = 5 * HNS / 10;
            let (first, stamp, samples) = capture(RATE as usize, 0, t_out, delay, 2e-5);
            let c = Capture { rate: RATE, first: &first, stamp: &stamp, samples: &samples };
            let a = detect(&c, t_out).unwrap_or_else(|| panic!("{delay}: not found"));
            let off = (a.time - t_out) as f64 * f64::from(RATE) / HNS as f64;
            assert!((off - delay as f64).abs() <= 1.0, "{delay}: found at {off}");
        }
    }

    /// Noise alone is no click, and a click more than 0.45 s late is not taken for this one.
    #[test]
    fn noise_is_no_click() {
        let (first, stamp, samples) = capture(RATE as usize, 0, 0, RATE as usize, 1e-3);
        let c = Capture { rate: RATE, first: &first, stamp: &stamp, samples: &samples };
        assert_eq!(detect(&c, HNS / 10), None);
        let (first, stamp, samples) = capture(RATE as usize, 0, HNS / 10, 23_000, 0.0);
        let c = Capture { rate: RATE, first: &first, stamp: &stamp, samples: &samples };
        assert_eq!(detect(&c, HNS / 10), None, "0.48 s late is outside the window");
    }

    /// Packets that don't start at zero time map their samples by their own timestamps.
    #[test]
    fn samples_take_their_packets_timestamps() {
        let (first, mut stamp, samples) = capture(4_800, 1_000_000, 1_000_000, 0, 0.0);
        stamp[5] += 1_000; // a later packet, 0.1 ms off
        let c = Capture { rate: RATE, first: &first, stamp: &stamp, samples: &samples };
        assert_eq!(c.time_of(0), Some(1_000_000));
        assert_eq!(c.time_of(2_400), Some(stamp[5]));
        assert!(c.time_of(2_401) > c.time_of(2_400));
        assert_eq!(c.index_at(stamp[5]), 2_400);
    }

    #[test]
    fn clicks_are_half_a_second_apart_after_the_warm_up() {
        let f = click_frames(RATE, 20, 1.0, 0.5);
        assert_eq!(f.len(), 20);
        assert_eq!(f[0], 48_000);
        assert!(f.windows(2).all(|w| w[1] - w[0] == 24_000));
    }

    #[test]
    fn stats_give_the_median_and_the_range() {
        assert_eq!(stats(&[3.0, 1.0, 2.0]), Some((2.0, 1.0, 3.0)));
        assert_eq!(stats(&[4.0, 1.0, 2.0, 3.0]), Some((2.5, 1.0, 4.0)));
        assert_eq!(stats(&[]), None);
    }
}
