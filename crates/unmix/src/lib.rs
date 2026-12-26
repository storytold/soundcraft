//! Separates a mix into its instruments with HT-Demucs, a neural network, on this computer: nothing is sent anywhere.
//!
//! The network is an ONNX file of its own ([`Model`]) that the app downloads once. It hears 7.8 s of stereo at 44.1 kHz at a
//! time; [`separate`] gives it a sound of any length and rate in overlapping pieces.

use rten::{ModelOptions, RunOptions, ThreadPool};
use rten_tensor::prelude::*;
use rten_tensor::{NdTensor, Tensor};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// The rate and the number of frames the network works on.
const RATE: u32 = 44_100;
const PIECE: usize = 343_980;
/// How far apart pieces begin: they overlap by a quarter.
const STEP: usize = PIECE - PIECE / 4;
/// The longest sound taken, in seconds: every part of it is held in memory at once.
pub const LONGEST: f64 = 15.0 * 60.0;
/// A part this much weaker than the mix isn't there.
const NOTHING: f64 = 0.001;

/// An instrument, or what is left without the others.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Part {
    Vocals,
    Drums,
    Bass,
    Guitar,
    Piano,
    Other,
}

impl Part {
    /// In English; the app translates it.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Vocals => "Vocals",
            Self::Drums => "Drums",
            Self::Bass => "Bass",
            Self::Guitar => "Guitar",
            Self::Piano => "Piano",
            Self::Other => "Other",
        }
    }
}

/// A network, by the parts it finds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Model {
    #[default]
    Four,
    Six,
}

impl Model {
    pub const ALL: [Self; 2] = [Self::Four, Self::Six];

    pub fn with_parts(parts: u64) -> Option<Self> {
        Self::ALL.into_iter().find(|m| m.parts().len() as u64 == parts)
    }

    /// In the order they are shown.
    pub const fn parts(self) -> &'static [Part] {
        match self {
            Self::Four => &[Part::Vocals, Part::Drums, Part::Bass, Part::Other],
            Self::Six => &[Part::Vocals, Part::Drums, Part::Bass, Part::Guitar, Part::Piano, Part::Other],
        }
    }

    /// In the order the network gives them.
    const fn outputs(self) -> &'static [Part] {
        match self {
            Self::Four => &[Part::Drums, Part::Bass, Part::Other, Part::Vocals],
            Self::Six => &[Part::Drums, Part::Bass, Part::Other, Part::Vocals, Part::Guitar, Part::Piano],
        }
    }

    pub const fn file(self) -> &'static str {
        match self {
            Self::Four => "htdemucs_fp16weights.onnx",
            Self::Six => "htdemucs_6s_fp16weights.onnx",
        }
    }

    /// Where its makers publish it.
    pub const fn url(self) -> &'static str {
        match self {
            Self::Four => "https://huggingface.co/StemSplitio/htdemucs-onnx/resolve/main/htdemucs_fp16weights.onnx",
            Self::Six => "https://huggingface.co/StemSplitio/htdemucs-6s-onnx/resolve/main/htdemucs_6s_fp16weights.onnx",
        }
    }

    pub const fn bytes(self) -> u64 {
        match self {
            Self::Four => 165_612_636,
            Self::Six => 136_428_532,
        }
    }

    pub const fn sha256(self) -> &'static str {
        match self {
            Self::Four => "d05c269d0178d2a72ad484b10b11dd370193fc923201c3b27a99f848745db70a",
            Self::Six => "7ce55792e2231c93fbf92de95f5fd5b3a5e6c89f7db690dfd693e8f1dce56869",
        }
    }
}

/// How far it got, and whether it is to stop.
#[derive(Debug, Default)]
pub struct Progress {
    pub done: AtomicUsize,
    /// 0 until that is known.
    pub of: AtomicUsize,
    pub stop: AtomicBool,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("cancelled")]
    Stopped,
    #[error("there is no sound to unmix")]
    Silent,
    #[error("only mono and stereo sound can be unmixed")]
    Channels,
    #[error("the separation model can't be used: {0}")]
    Model(String),
}

/// A sound, channel by channel.
pub type Channels = Vec<Vec<f32>>;

/// The parts of `mix`, mono or stereo at `rate`, each as long and with as many channels. Parts that aren't in it are left
/// out. Together they are `mix` again, to the sample: what no other part took is in [`Part::Other`].
pub fn separate(file: &Path, model: Model, mix: &[Vec<f32>], rate: u32, progress: &Progress) -> Result<Vec<(Part, Channels)>, Error> {
    let frames = mix.iter().map(Vec::len).min().unwrap_or(0);
    let (left, right) = match mix {
        [one] => (one, one),
        [left, right] => (left, right),
        _ => return Err(Error::Channels),
    };
    let level = rms(mix);
    if frames == 0 || level < 1e-7 {
        return Err(Error::Silent);
    }
    let stereo = [left.clone(), right.clone()];
    let input = if rate == RATE { stereo.to_vec() } else { soundcraft_dsp::offline::resample(&stereo, rate, RATE) };
    drop(stereo);
    let found = run(file, model, &input, progress)?;
    drop(input);

    let mut left_over: Channels = mix.iter().map(|c| c.iter().take(frames).copied().collect()).collect();
    let mut parts = Vec::new();
    let mut found: Vec<_> = model.outputs().iter().copied().zip(found).collect();
    for part in model.parts().iter().copied().filter(|p| *p != Part::Other) {
        let Some(at) = found.iter().position(|(p, _)| *p == part) else { continue };
        let (_, sound) = found.swap_remove(at);
        let mut sound = if rate == RATE { sound } else { soundcraft_dsp::offline::resample(&sound, RATE, rate) };
        if mix.len() == 1 {
            sound = match sound.as_slice() {
                [l, r] => vec![l.iter().zip(r).map(|(l, r)| (l + r) * 0.5).collect()],
                _ => sound,
            };
        }
        sound.iter_mut().for_each(|c| c.resize(frames, 0.0));
        if rms(&sound) < level * NOTHING {
            continue;
        }
        for (rest, c) in left_over.iter_mut().zip(&sound) {
            rest.iter_mut().zip(c).for_each(|(r, x)| *r -= x);
        }
        parts.push((part, sound));
    }
    if rms(&left_over) >= level * NOTHING || parts.is_empty() {
        parts.push((Part::Other, left_over));
    }
    Ok(parts)
}

fn rms(sound: &[Vec<f32>]) -> f64 {
    let (sum, n) = sound.iter().flatten().fold((0.0, 0usize), |(sum, n), x| (sum + f64::from(*x) * f64::from(*x), n + 1));
    (sum / n.max(1) as f64).sqrt()
}

/// Where each piece of a sound of `frames` begins: the last one ends with the sound.
fn pieces(frames: usize) -> Vec<usize> {
    let last = frames.saturating_sub(PIECE);
    let mut at: Vec<usize> = (0..last).step_by(STEP).collect();
    at.push(last);
    at
}

/// The network's own outputs for two channels at its rate.
fn run(file: &Path, model: Model, input: &[Vec<f32>], progress: &Progress) -> Result<Vec<Channels>, Error> {
    let failed = |e: &dyn std::fmt::Display| Error::Model(e.to_string());
    let [left, right] = input else { return Err(Error::Channels) };
    let frames = left.len().min(right.len());
    let network = ModelOptions::with_all_ops().load_file(file).map_err(|e| failed(&e))?;
    let (Some(&mix), outputs) = (network.input_ids().first(), network.output_ids()) else { return Err(Error::Model("no input".into())) };
    // One processor stays free for the window and the sound.
    let threads = std::thread::available_parallelism().map_or(1, usize::from);
    let pool = Arc::new(ThreadPool::with_num_threads(if threads > 3 { threads - 1 } else { threads }));

    // As the network was trained: around zero, and as loud as any other piece.
    let mono = || left.iter().zip(right).map(|(l, r)| f64::from(l + r) * 0.5);
    let mean = mono().sum::<f64>() / frames.max(1) as f64;
    let spread = (mono().map(|x| (x - mean).powi(2)).sum::<f64>() / frames.max(1) as f64).sqrt().max(1e-5);
    let (mean, spread) = (mean as f32, spread as f32);

    let n = model.outputs().len();
    let mut out = vec![vec![vec![0.0f32; frames]; 2]; n];
    let mut weight = vec![0.0f32; frames];
    let starts = pieces(frames);
    progress.of.store(starts.len(), Ordering::Relaxed);
    for start in starts {
        if progress.stop.load(Ordering::Relaxed) {
            return Err(Error::Stopped);
        }
        let end = (start + PIECE).min(frames);
        // A sound shorter than a piece lies in the middle of it.
        let lead = (PIECE - (end - start)) / 2;
        let mut data = vec![0.0f32; PIECE * 2];
        let mut silent = true;
        for (to, from) in data.chunks_mut(PIECE).zip([left, right]) {
            for (x, y) in to.iter_mut().skip(lead).zip(from.get(start..end).unwrap_or_default()) {
                silent &= y.abs() < 1e-6;
                *x = (y - mean) / spread;
            }
        }
        // Loudest in the middle, where the network hears both what came before and what comes after.
        let fade = |i: usize| (i + 1).min(PIECE - i) as f32 / (PIECE / 2) as f32;
        if let Some(w) = weight.get_mut(start..end) {
            w.iter_mut().enumerate().for_each(|(i, w)| *w += fade(i + lead));
        }
        if !silent {
            let piece = NdTensor::from_data([1, 2, PIECE], data);
            let mut options = RunOptions::default();
            options.thread_pool = Some(Arc::clone(&pool));
            let result = network.run(vec![(mix, piece.view().into())], outputs, Some(options)).map_err(|e| failed(&e))?;
            let result: Tensor<f32> =
                result.into_iter().next().ok_or_else(|| failed(&"no output"))?.try_into().map_err(|e| failed(&format!("{e:?}")))?;
            if result.shape() != [1, n, 2, PIECE] {
                return Err(failed(&format!("it gives {:?}", result.shape())));
            }
            let values = result.to_vec();
            for (from, to) in values.chunks(PIECE).zip(out.iter_mut().flatten()) {
                let from = from.iter().enumerate().skip(lead);
                for (x, (i, y)) in to.get_mut(start..end).unwrap_or_default().iter_mut().zip(from) {
                    *x += y * fade(i);
                }
            }
        }
        progress.done.fetch_add(1, Ordering::Relaxed);
    }
    for channel in out.iter_mut().flatten() {
        // The mean belongs to no part.
        channel.iter_mut().zip(&weight).for_each(|(x, w)| *x = *x / w * spread);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pieces_cover_the_whole_sound() {
        for frames in [1, PIECE - 1, PIECE, PIECE + 1, STEP + PIECE, 5 * PIECE + 17] {
            let at = pieces(frames);
            assert_eq!(at.first(), Some(&0));
            assert!(at.last().is_some_and(|l| l + PIECE >= frames));
            assert!(at.windows(2).all(|w| w[0] < w[1] && w[1] - w[0] <= STEP), "{frames}: {at:?}");
        }
    }

    #[test]
    fn both_models_give_the_parts_they_show() {
        for m in Model::ALL {
            assert_eq!(m.parts().len(), m.outputs().len());
            assert!(m.parts().iter().all(|p| m.outputs().contains(p)));
            assert_eq!((m.sha256().len(), m.url().rsplit('/').next()), (64, Some(m.file())));
            assert_eq!(Model::with_parts(m.parts().len() as u64), Some(m));
        }
    }

    #[test]
    fn silence_and_surround_are_refused_before_the_model_is_read() {
        let p = Progress::default();
        let none = Path::new("nowhere");
        assert!(matches!(separate(none, Model::Four, &[vec![0.0; 100]], 48_000, &p), Err(Error::Silent)));
        assert!(matches!(separate(none, Model::Four, &vec![vec![0.1; 100]; 6], 48_000, &p), Err(Error::Channels)));
        assert!(matches!(separate(none, Model::Four, &[vec![0.1; 100]], 48_000, &p), Err(Error::Model(_))));
    }
}
