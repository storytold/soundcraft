//! Daft Mug's tools on whole samples, off the audio thread: cutting a sample into slices, variants
//! of a pad's sound, the tempo of a loop, another tempo at the same pitch, and names for pads.

use super::params::BANDS;

/// How a sample is cut.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Slicing {
    /// Where hits begin. Sensitivity 0 finds only the strongest, 1 the soft ones too. With `snap` a slice begins where the
    /// sound crosses zero, which makes no click.
    Hits { sensitivity: f32, min_ms: f32, snap: bool },
    /// Parts as long as each other.
    Even(usize),
}

/// Where the sound is nearest to silence around `frame`.
fn near_zero(mono: &impl Fn(usize) -> f32, frames: usize, frame: usize, radius: usize) -> usize {
    let mut best = (f32::MAX, frame.min(frames.saturating_sub(1)));
    for i in frame.saturating_sub(radius).max(1)..=(frame + radius).min(frames.saturating_sub(1)) {
        let (a, b) = (mono(i - 1), mono(i));
        if (a <= 0.0) == (b <= 0.0) {
            continue;
        }
        let score = a.abs().min(b.abs()) + 1.0e-6 * i.abs_diff(frame) as f32;
        if score < best.0 {
            best = (score, if a.abs() < b.abs() { i - 1 } else { i });
        }
    }
    best.1
}

/// Slice starts in order, none twice, `min` frames apart, `most` of them at most.
pub fn tidy_slices(mut points: Vec<usize>, frames: usize, min: usize, most: usize) -> Vec<usize> {
    points.sort_unstable();
    let mut out: Vec<usize> = Vec::new();
    for p in points {
        if out.len() >= most.max(1) {
            break;
        }
        if p < frames && out.last().is_none_or(|last| p - last >= min.max(1)) {
            out.push(p);
        }
    }
    if out.is_empty() {
        out.push(0);
    }
    out
}

/// Where each slice of a sample begins, `most` of them at most and never none. A slice ends where
/// the next one begins.
pub fn slices(l: &[f32], r: &[f32], rate: f64, how: Slicing, most: usize) -> Vec<usize> {
    let frames = l.len().min(r.len());
    let most = most.clamp(1, super::PADS);
    if frames < 2 || rate <= 0.0 {
        return vec![0];
    }
    let (sensitivity, min_ms, snap) = match how {
        Slicing::Even(parts) => {
            let parts = parts.clamp(1, most);
            return (0..parts).map(|i| frames * i / parts).collect();
        }
        Slicing::Hits { sensitivity, min_ms, snap } => (sensitivity.clamp(0.0, 1.0), f64::from(min_ms.max(1.0)), snap),
    };
    let mono = |i: usize| 0.5 * (l[i] + r[i]);
    // The level of what is sharp in the sound, every 5 ms.
    let hop = ((0.005 * rate) as usize).max(16);
    let count = frames / hop;
    if count < 3 {
        return vec![0];
    }
    let mut before = 0f32;
    let db: Vec<f32> = (0..count)
        .map(|k| {
            let mut e = 0f64;
            for i in k * hop..(k + 1) * hop {
                let x = mono(i);
                let d = f64::from(x - 0.95 * before);
                before = x;
                e += d * d;
            }
            10.0 * (e / hop as f64 + 1.0e-12).log10() as f32
        })
        .collect();
    let loudest = db.iter().copied().fold(-200.0, f32::max);
    let rise_over = 18.0 - 15.0 * sensitivity;
    let floor = loudest - (12.0 + 30.0 * sensitivity);
    let mut found: Vec<(usize, f32)> = (1..count)
        .filter_map(|k| {
            let quiet = db[k - 1].min(db[k.saturating_sub(2)]).min(db[k.saturating_sub(3)]);
            let rise = db[k] - quiet;
            let top = db[k] >= db[k - 1] && db.get(k + 1).is_none_or(|n| db[k] >= n - 6.0);
            (rise >= rise_over && db[k] >= floor && top).then_some((k, rise))
        })
        .collect();
    // The strongest first, and none too near a stronger one.
    found.sort_by(|a, b| b.1.total_cmp(&a.1));
    let apart = ((min_ms * 0.001 * rate / hop as f64) as usize).max(1);
    let mut kept: Vec<usize> = Vec::new();
    for (k, _) in found {
        if kept.len() < most && kept.iter().all(|o| o.abs_diff(k) >= apart) {
            kept.push(k);
        }
    }
    // A sample that begins with a hit has nothing before it to rise from: its first slice is from the very start.
    let early = db[..3].iter().copied().fold(-200.0, f32::max) >= floor;
    if early && kept.len() < most && kept.iter().all(|k| *k >= apart) {
        kept.push(0);
    }
    kept.sort_unstable();
    let radius = ((0.002 * rate) as usize).max(8);
    let points: Vec<usize> = kept
        .into_iter()
        .map(|k| {
            let at = (k * hop).saturating_sub((0.002 * rate) as usize);
            if k == 0 || !snap { at } else { near_zero(&mono, frames, at, radius) }
        })
        .collect();
    if points.is_empty() {
        return vec![0];
    }
    tidy_slices(points, frames, (min_ms * 0.001 * rate * 0.5) as usize, most)
}

/// The values of a pad that a variant can change. The sample stays as it is.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct MutateValues {
    pub pitch: f32,
    pub pan: f32,
    pub gain_db: f32,
    pub attack_ms: f32,
    /// 0 to 1. Only counts for a pad with a reverb.
    pub reverb: f32,
    pub eq_db: [f32; BANDS],
}

/// What variants change, and how far.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Mutation {
    pub pitch: bool,
    pub pan: bool,
    pub gain: bool,
    pub attack: bool,
    pub eq: bool,
    pub reverb: bool,
    /// 0 to 1: how far all of them go.
    pub amount: f32,
}

impl Default for Mutation {
    fn default() -> Self {
        Self { pitch: true, pan: true, gain: false, attack: true, eq: true, reverb: true, amount: 0.5 }
    }
}

struct Rng(u64);

impl Rng {
    fn new(seed: u32) -> Self {
        let mut r = Self(0x9E37_79B9_7F4A_7C15 ^ u64::from(seed).wrapping_mul(0xBF58_476D_1CE4_E5B9).wrapping_add(1));
        r.next();
        r.next();
        r
    }

    fn next(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 16) as u32
    }

    /// `m` values from -1 to 1, one from each of `m` equal parts of that, in any order.
    fn spread(&mut self, m: usize) -> Vec<f32> {
        let mut order: Vec<usize> = (0..m).collect();
        for n in (2..=m).rev() {
            let k = (self.next() % n as u32) as usize;
            order.swap(n - 1, k);
        }
        order.into_iter().map(|i| (i as f32 + (self.next() & 0xFF_FFFF) as f32 / 16_777_216.0) / m as f32 * 2.0 - 1.0).collect()
    }
}

/// `count` variants of a sound (1 to 16). The first is the sound as it is, to compare with; the
/// others are spread over the ranges, so no two are alike. The same seed gives the same ones.
pub fn variants(base: &MutateValues, how: &Mutation, count: usize, seed: u32) -> Vec<MutateValues> {
    let count = count.clamp(1, super::PADS);
    let mut out = vec![*base; count];
    let m = count - 1;
    let a = how.amount.clamp(0.0, 1.0);
    if m == 0 || a <= 0.0 {
        return out;
    }
    let mut rng = Rng::new(seed);
    let mut each = |on: bool, range: f32, apply: &dyn Fn(&mut MutateValues, f32)| {
        if on {
            for (v, u) in out.iter_mut().skip(1).zip(rng.spread(m)) {
                apply(v, u * range * a);
            }
        }
    };
    each(how.pitch, 1.0, &|v, d| v.pitch = (v.pitch + d).clamp(-24.0, 24.0));
    each(how.pan, 0.5, &|v, d| v.pan = (v.pan + d).clamp(-1.0, 1.0));
    each(how.gain, 3.0, &|v, d| v.gain_db = (v.gain_db + d).clamp(-60.0, 12.0));
    each(how.reverb, 0.3, &|v, d| v.reverb = (v.reverb + d).clamp(0.0, 1.0));
    // An attack only gets slower.
    each(how.attack, 20.0, &|v, d| v.attack_ms = (v.attack_ms + 20.0 * a + d).clamp(0.0, 2000.0));
    for band in 0..BANDS {
        each(how.eq, 4.0, &|v, d| v.eq_db[band] = (v.eq_db[band] + d).clamp(-18.0, 18.0));
    }
    out
}

/// The tempo of a loop and how sure it is (0 to 1): `None` for a sample too short to be one, or
/// with no beat. Between 75 and 165; half or double of it can be meant.
pub fn tempo(l: &[f32], r: &[f32], rate: f64) -> Option<(f64, f32)> {
    const WINDOW: usize = 1024;
    const HOP: usize = 256;
    let frames = l.len().min(r.len());
    if rate <= 0.0 || (frames as f64) < 1.5 * rate {
        return None;
    }
    let mono: Vec<f32> = l.iter().zip(r).map(|(a, b)| 0.5 * (a + b)).collect();
    let count = (frames - WINDOW) / HOP;
    if count < 64 {
        return None;
    }
    // How much each moment is louder than the one before, for the high part of the sound.
    let mut last = None;
    let mut onset: Vec<f64> = (0..count)
        .map(|f| {
            let e = mono[f * HOP..f * HOP + WINDOW].windows(2).map(|w| (f64::from(w[1]) - f64::from(w[0])).powi(2)).sum::<f64>() / WINDOW as f64;
            let level = (1.0 + 1.0e4 * e).ln();
            let rise = last.map_or(0.0, |was: f64| (level - was).max(0.0));
            last = Some(level);
            rise
        })
        .collect();
    let mean = onset.iter().sum::<f64>() / count as f64;
    onset.iter_mut().for_each(|v| *v -= mean);
    let fps = rate / HOP as f64;
    let shortest = ((fps * 60.0 / 200.0) as usize).max(2);
    let longest = (count / 2).min((fps * 60.0 / 55.0).ceil() as usize + 2);
    if longest <= shortest + 2 {
        return None;
    }
    let most = (count - 1).min(longest * 4 + 8);
    let power = onset.iter().map(|v| v * v).sum::<f64>();
    if power <= 1.0e-9 {
        return None;
    }
    let like: Vec<f64> = (0..=most)
        .map(|lag| {
            if lag == 0 {
                return 0.0;
            }
            onset.iter().zip(&onset[lag..]).map(|(a, b)| a * b).sum::<f64>() / power * (count as f64 / (count - lag) as f64)
        })
        .collect();
    // A tempo is also there at twice and four times its beat.
    let at = |lag: usize| if lag >= 1 && lag < most { like[lag] } else { 0.0 };
    let score = |lag: usize| at(lag) + 0.5 * at(2 * lag) + 0.25 * at(4 * lag);
    let scores: Vec<f64> = (shortest..=longest).map(score).collect();
    let (best, top) = scores.iter().copied().enumerate().max_by(|a, b| a.1.total_cmp(&b.1).then(b.0.cmp(&a.0)))?;
    let beat = finer(&like, best + shortest, most);
    let bpm = fold(60.0 * fps / beat);
    let usual = scores.iter().sum::<f64>() / scores.len() as f64;
    Some(((bpm * 10.0).round() / 10.0, ((top - usual) * 1.5).clamp(0.0, 1.0) as f32))
}

/// The beat measured at four times its length, or two, or one: the error is that much smaller.
fn finer(like: &[f64], beat: usize, most: usize) -> f64 {
    for m in [4, 2, 1] {
        let centre = beat * m;
        let (lo, hi) = (centre.saturating_sub(m + 1).max(2), (centre + m + 1).min(most - 1));
        if hi <= lo + 1 {
            continue;
        }
        let peak = (lo..=hi).fold(lo, |p, k| if like[k] > like[p] { k } else { p });
        if peak <= 1 || peak >= most {
            continue;
        }
        let (a, b, c) = (like[peak - 1], like[peak], like[peak + 1]);
        let den = a - 2.0 * b + c;
        let off = if den.abs() > 1.0e-12 { (0.5 * (a - c) / den).clamp(-1.0, 1.0) } else { 0.0 };
        return (peak as f64 + off) / m as f64;
    }
    beat as f64
}

fn fold(mut bpm: f64) -> f64 {
    while bpm > 0.0 && bpm < 75.0 {
        bpm *= 2.0;
    }
    while bpm >= 165.0 {
        bpm *= 0.5;
    }
    bpm
}

/// The sample `ratio` times as long (0.5 to 2) at the same pitch: pieces laid over each other
/// where they are most alike (WSOLA). All channels take the same pieces.
pub fn stretch(channels: &[Vec<f32>], rate: f64, ratio: f64) -> Option<Vec<Vec<f32>>> {
    let frames = channels.iter().map(Vec::len).min()?;
    if frames < 64 || !(0.5..=2.0).contains(&ratio) || rate <= 0.0 {
        return None;
    }
    let out_frames = ((frames as f64 * ratio).round() as usize).max(1);
    let window = ((0.046 * rate).ceil() as usize).next_power_of_two().max(512);
    let half = window / 2;
    let mono: Vec<f32> = (0..frames).map(|i| channels.iter().map(|c| c[i]).sum::<f32>() / channels.len() as f32).collect();
    let pieces = pieces(&mono, window, ratio, out_frames.div_ceil(half));
    let shape: Vec<f32> = (0..window).map(|n| (0.5 - 0.5 * (std::f64::consts::TAU * n as f64 / window as f64).cos()) as f32).collect();
    let lay = |c: &Vec<f32>| {
        let mut out = vec![0f32; out_frames + window];
        for (k, from) in pieces.iter().enumerate() {
            for (n, (o, w)) in out[k * half..].iter_mut().zip(&shape).enumerate() {
                // The very start keeps its attack.
                let w = if k == 0 && n < half { 1.0 } else { *w };
                *o += w * c.get(from + n).copied().unwrap_or(0.0);
            }
        }
        out.truncate(out_frames);
        out
    };
    Some(channels.iter().map(lay).collect())
}

/// Where in the sample each piece comes from: near its place, where it best goes on from the one before.
fn pieces(mono: &[f32], window: usize, ratio: f64, count: usize) -> Vec<usize> {
    const COARSE: usize = 4;
    let frames = mono.len();
    let (half, reach) = (window / 2, window / 4);
    let coarse: Vec<f32> = mono.chunks(COARSE).map(|c| c.iter().sum::<f32>() / COARSE as f32).collect();
    // How alike what follows naturally and what starts at a place are.
    let alike = |v: &[f32], natural: usize, at: usize, len: usize, step: usize| {
        let (mut xy, mut yy) = (0f64, 1.0e-9f64);
        for i in (0..len).step_by(step) {
            let a = f64::from(v.get(natural + i).copied().unwrap_or(0.0));
            let b = f64::from(v.get(at + i).copied().unwrap_or(0.0));
            xy += a * b;
            yy += b * b;
        }
        xy / yy.sqrt()
    };
    let best = |places: &mut dyn Iterator<Item = usize>, score: &dyn Fn(usize) -> f64| {
        let mut top = (f64::MIN, None);
        for p in places {
            let s = score(p);
            if s > top.0 {
                top = (s, Some(p));
            }
        }
        top.1
    };
    let mut out = vec![0usize; count];
    for k in 1..count {
        let natural = out[k - 1] + half;
        let nominal = (k as f64 * half as f64 / ratio).round() as usize;
        let (lo, hi) = (nominal.saturating_sub(reach), (nominal + reach).min(frames - 1));
        if hi < lo {
            out[k] = nominal.min(frames - 1);
            continue;
        }
        let near = best(&mut (lo..=hi).step_by(COARSE), &|p| alike(&coarse, natural / COARSE, p / COARSE, window / COARSE, 1)).unwrap_or(lo);
        let fine = lo.max(near.saturating_sub(COARSE))..=hi.min(near + COARSE);
        out[k] = best(&mut fine.into_iter(), &|p| alike(mono, natural, p, window, 4)).unwrap_or(near);
    }
    out
}

/// A name to show for a file name without its ending: `kick_heavy-01` is `Kick heavy 01`.
pub fn pad_name(raw: &str) -> String {
    let name = raw.split(['_', '-', ' ', '\t']).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ");
    let mut chars = name.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => "Sample".to_string(),
    }
}
