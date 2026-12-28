//! Speech to text: the words of a recording with their times, found by a Whisper network (OpenAI, MIT) on this computer.
//! Nothing here uses the Internet; the app downloads the network's files once.

mod mel;
mod tables;

use base64::Engine as _;
use rten::{ModelOptions, RunOptions, ThreadPool};
use rten_tensor::prelude::*;
use rten_tensor::{NdTensor, Tensor};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
pub use tables::LANGUAGES;

const RATE: u32 = 16_000;
/// The network hears 30 s at a time, in frames of 10 ms.
const FRAMES: usize = 3000;
const HOP: usize = 160;
const WINDOW: usize = FRAMES * HOP;
/// The longest sound transcribed at once, in seconds.
pub const LONGEST: f64 = 3.0 * 3600.0;

const END: u32 = 50_257;
const START: u32 = 50_258;
const FIRST_LANGUAGE: u32 = 50_259;
const TRANSCRIBE: u32 = 50_359;
const NO_SPEECH: u32 = 50_362;
/// The token of 0.00 s; each one after it is 0.02 s later.
const TIMES: u32 = 50_364;
const BLANK: u32 = 220;
const TICK: f64 = 0.02;
/// As many tokens as a window may hold.
const MOST_TOKENS: usize = 224;
/// The length of the network's memory of its own words.
const MEMORY: usize = 448;

/// A file of a network, as its makers publish it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct File {
    pub name: &'static str,
    pub url: &'static str,
    pub bytes: u64,
    pub sha256: &'static str,
}

/// Which network listens.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Model {
    /// Whisper base.
    Fast,
    /// Whisper small.
    #[default]
    Accurate,
}

impl Model {
    pub const ALL: [Self; 2] = [Self::Fast, Self::Accurate];

    /// The encoder, then the decoder.
    pub const fn files(self) -> [File; 2] {
        match self {
            Self::Fast => [
                File {
                    name: "base-encoder.int8.onnx",
                    url: "https://huggingface.co/csukuangfj/sherpa-onnx-whisper-base/resolve/main/base-encoder.int8.onnx",
                    bytes: 29_120_534,
                    sha256: "0b8fb1304b6109976038efff5ace81720e00386f3ff6b54ee8c75291ca0a1e11",
                },
                File {
                    name: "base-decoder.int8.onnx",
                    url: "https://huggingface.co/csukuangfj/sherpa-onnx-whisper-base/resolve/main/base-decoder.int8.onnx",
                    bytes: 130_672_026,
                    sha256: "9759d217388a01b3a4c7c15533201067b48ae819c4daafc8624e64b9409dc02d",
                },
            ],
            Self::Accurate => [
                File {
                    name: "small-encoder.int8.onnx",
                    url: "https://huggingface.co/csukuangfj/sherpa-onnx-whisper-small/resolve/main/small-encoder.int8.onnx",
                    bytes: 112_442_483,
                    sha256: "4cbe7b22fa9026b843b60a68640c747de05bafb1a11b57edc0e66c232d9f33a9",
                },
                File {
                    name: "small-decoder.int8.onnx",
                    url: "https://huggingface.co/csukuangfj/sherpa-onnx-whisper-small/resolve/main/small-decoder.int8.onnx",
                    bytes: 262_226_114,
                    sha256: "acad50b5c782696e91b55914cc5ab4f756f1532f76e22aa6fc615f39fb69a8ee",
                },
            ],
        }
    }

    pub fn bytes(self) -> u64 {
        self.files().iter().map(|f| f.bytes).sum()
    }

    /// Layers and width of the decoder.
    const fn shape(self) -> (usize, usize) {
        match self {
            Self::Fast => (6, 512),
            Self::Accurate => (12, 768),
        }
    }
}

/// How far it got, and whether it is to stop. In hundredths of a second.
#[derive(Debug, Default)]
pub struct Progress {
    pub done: AtomicUsize,
    pub of: AtomicUsize,
    pub stop: AtomicBool,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("the clip is silent")]
    Silent,
    #[error("the transcription was cancelled")]
    Stopped,
    #[error("that language is not known")]
    Language,
    #[error("the transcription model could not be used: {0}")]
    Model(String),
}

/// Words said from `start` to `end`, seconds.
#[derive(Debug, Clone, PartialEq)]
pub struct Phrase {
    pub start: f64,
    pub end: f64,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Transcript {
    /// A code of [`LANGUAGES`].
    pub language: &'static str,
    pub phrases: Vec<Phrase>,
}

/// The words of `sound`, any number of channels at `rate`. `folder` holds the files of `model`. `language` is a code of
/// [`LANGUAGES`]; none finds it out.
pub fn transcribe(
    folder: &Path,
    model: Model,
    sound: &[Vec<f32>],
    rate: u32,
    language: Option<&str>,
    progress: &Progress,
) -> Result<Transcript, Error> {
    let asked = match language {
        Some(l) => Some(LANGUAGES.iter().position(|x| *x == l).ok_or(Error::Language)?),
        None => None,
    };
    let sound = mono(sound, rate);
    if !sound.iter().any(|x| x.abs() > 1e-5) {
        return Err(Error::Silent);
    }
    progress.of.store(sound.len() / HOP, Ordering::Relaxed);
    let network = Network::load(folder, model)?;
    let mel = mel::Mel::new();
    let words = Words::load();
    let mut known = asked;
    let mut phrases: Vec<Phrase> = Vec::new();
    let mut at = 0;
    while let Some(begin) = next_sound(&sound, at) {
        at = begin;
        progress.done.store(at / HOP, Ordering::Relaxed);
        if progress.stop.load(Ordering::Relaxed) {
            return Err(Error::Stopped);
        }
        let piece = sound.get(at..(at + WINDOW).min(sound.len())).unwrap_or_default();
        let heard = network.hear(mel.of(piece, FRAMES))?;
        let language = match known {
            Some(l) => l,
            None => *known.insert(network.language(&heard)?),
        };
        let tokens = network.words(&heard, language, progress)?;
        let length = piece.len() as f64 / f64::from(RATE);
        let (found, next) = phrases_of(&tokens, &words, length);
        let offset = at as f64 / f64::from(RATE);
        for p in found.into_iter().filter(|p| !invented(&p.text)) {
            phrases.push(Phrase { start: p.start + offset, end: p.end + offset, text: p.text });
        }
        // Always onwards, whatever the network said.
        at += ((next.max(1.0) * f64::from(RATE)) as usize).max(HOP);
    }
    progress.done.store(sound.len() / HOP, Ordering::Relaxed);
    Ok(Transcript { language: known.and_then(|l| LANGUAGES.get(l)).copied().unwrap_or("en"), phrases })
}

fn mono(sound: &[Vec<f32>], rate: u32) -> Vec<f32> {
    let frames = sound.iter().map(Vec::len).max().unwrap_or(0);
    let mut one = vec![0.0f32; frames];
    for c in sound {
        one.iter_mut().zip(c).for_each(|(o, x)| *o += x / sound.len() as f32);
    }
    if rate == RATE { one } else { soundcraft_dsp::offline::resample(&[one], rate, RATE).pop().unwrap_or_default() }
}

/// From `at`, where the sound goes on: the network makes words up in long silences.
fn next_sound(sound: &[f32], at: usize) -> Option<usize> {
    let step = RATE as usize / 10;
    let loud = |i: usize| sound.get(i..(i + step).min(sound.len())).is_some_and(|s| s.iter().any(|x| x.abs() > 1e-3));
    let i = (at..sound.len()).step_by(step).find(|i| loud(*i))?;
    // What is left must be long enough to say something.
    (sound.len() - i >= step).then(|| i.saturating_sub(2 * step).max(at))
}

/// What the network learned from the ends of subtitle files and says over music where no one speaks.
fn invented(text: &str) -> bool {
    let t = text.to_lowercase();
    ["amara.org", "sous-titrage", "sous-titres réalisés", "merci d'avoir regardé", "thanks for watching", "thank you for watching"]
        .iter()
        .any(|x| t.contains(x))
}

/// The bytes each token stands for.
struct Words(Vec<Vec<u8>>);

impl Words {
    fn load() -> Self {
        let decode = |l: &str| {
            let word = l.split(' ').next().unwrap_or_default();
            base64::engine::general_purpose::STANDARD.decode(word).unwrap_or_default()
        };
        Self(include_str!("../assets/tokens.txt").lines().map(decode).collect())
    }

    fn text(&self, tokens: &[u32]) -> String {
        let bytes: Vec<u8> = tokens.iter().filter_map(|t| self.0.get(*t as usize)).flatten().copied().collect();
        String::from_utf8_lossy(&bytes).replace('\u{fffd}', "").trim().to_owned()
    }
}

/// The phrases of a window `length` seconds long, and where the next window begins.
fn phrases_of(tokens: &[u32], words: &Words, length: f64) -> (Vec<Phrase>, f64) {
    let time = |t: u32| (f64::from(t - TIMES) * TICK).min(length);
    let mut out = Vec::new();
    let mut start = 0.0;
    let mut said: Vec<u32> = Vec::new();
    for t in tokens {
        if *t < END {
            said.push(*t);
        } else if *t >= TIMES {
            if !said.is_empty() {
                let text = words.text(&said);
                if !text.is_empty() && time(*t) > start {
                    out.push(Phrase { start, end: time(*t), text });
                }
                said.clear();
            }
            start = time(*t);
        }
    }
    if said.is_empty() {
        let paired = matches!(tokens, [.., a, b] if *a >= TIMES && *b >= TIMES);
        // Two times in a row: more was coming. One alone: nothing follows it in the window.
        return (out, if paired { start } else { length });
    }
    // Cut off in the middle of a phrase: the next window has it whole, unless it filled this one.
    if start > 1.0 {
        return (out, start);
    }
    let text = words.text(&said);
    if !text.is_empty() {
        out.push(Phrase { start, end: length, text });
    }
    (out, length)
}

/// Where a run of the same few tokens again and again begins, once it is plain that it won't end.
fn stuck(tokens: &[u32]) -> Option<usize> {
    (1..=12).find_map(|n| {
        let times = if n < 3 { 10 } else { 5 };
        let tail = tokens.get(tokens.len().checked_sub(n * times)?..)?;
        let unit = tail.get(..n)?;
        (unit.iter().any(|t| *t < END) && tail.chunks(n).all(|c| c == unit)).then(|| tokens.len() - n * (times - 1))
    })
}

struct Heard {
    keys: Tensor<f32>,
    values: Tensor<f32>,
}

struct Network {
    encoder: rten::Model,
    decoder: rten::Model,
    pool: Arc<ThreadPool>,
    layers: usize,
    width: usize,
}

fn failed(e: impl std::fmt::Display) -> Error {
    Error::Model(e.to_string())
}

/// The network's own words so far.
struct Memory {
    keys: Tensor<f32>,
    values: Tensor<f32>,
    length: usize,
}

impl Network {
    fn load(folder: &Path, model: Model) -> Result<Self, Error> {
        let [encoder, decoder] = model.files().map(|f| ModelOptions::with_all_ops().load_file(folder.join(f.name)).map_err(failed));
        // One processor stays free for the window and the sound.
        let threads = std::thread::available_parallelism().map_or(1, usize::from);
        let pool = Arc::new(ThreadPool::with_num_threads(if threads > 3 { threads - 1 } else { threads }));
        let (layers, width) = model.shape();
        Ok(Self { encoder: encoder?, decoder: decoder?, pool, layers, width })
    }

    fn options(&self) -> RunOptions {
        let mut o = RunOptions::default();
        o.thread_pool = Some(Arc::clone(&self.pool));
        o
    }

    fn hear(&self, mel: Vec<f32>) -> Result<Heard, Error> {
        let mel = NdTensor::from_data([1, mel::BANDS, FRAMES], mel);
        let Some(&input) = self.encoder.input_ids().first() else { return Err(failed("no input")) };
        let out = self.encoder.run(vec![(input, mel.view().into())], self.encoder.output_ids(), Some(self.options())).map_err(failed)?;
        let mut out = out.into_iter();
        let mut next =
            || -> Result<Tensor<f32>, Error> { out.next().ok_or_else(|| failed("no output"))?.try_into().map_err(|e| failed(format!("{e:?}"))) };
        Ok(Heard { keys: next()?, values: next()? })
    }

    fn memory(&self) -> Memory {
        let empty = || Tensor::zeros(&[self.layers, 1, MEMORY, self.width]);
        Memory { keys: empty(), values: empty(), length: 0 }
    }

    /// Says `tokens` after what `memory` holds; for each, how likely every next token is.
    fn say(&self, heard: &Heard, memory: &mut Memory, tokens: &[u32]) -> Result<Vec<Vec<f32>>, Error> {
        let said = NdTensor::from_data([1, tokens.len()], tokens.iter().map(|t| *t as i32).collect::<Vec<_>>());
        let offset = NdTensor::from_data([1], vec![memory.length as i32]);
        let &[a, b, c, d, e, f] = self.decoder.input_ids() else { return Err(failed("unexpected inputs")) };
        let inputs = vec![
            (a, said.view().into()),
            (b, memory.keys.view().into()),
            (c, memory.values.view().into()),
            (d, heard.keys.view().into()),
            (e, heard.values.view().into()),
            (f, offset.view().into()),
        ];
        let out = self.decoder.run(inputs, self.decoder.output_ids(), Some(self.options())).map_err(failed)?;
        let mut out = out.into_iter();
        let mut next =
            || -> Result<Tensor<f32>, Error> { out.next().ok_or_else(|| failed("no output"))?.try_into().map_err(|e| failed(format!("{e:?}"))) };
        let likely = next()?;
        (memory.keys, memory.values) = (next()?, next()?);
        memory.length += tokens.len();
        let all = likely.to_vec();
        let one = all.len() / tokens.len().max(1);
        if one <= TIMES as usize {
            return Err(failed("too few words"));
        }
        Ok(all.chunks(one).map(<[f32]>::to_vec).collect())
    }

    /// The likeliest language, by its place in [`LANGUAGES`].
    fn language(&self, heard: &Heard) -> Result<usize, Error> {
        let likely = self.say(heard, &mut self.memory(), &[START])?.pop().unwrap_or_default();
        let of = likely.get(FIRST_LANGUAGE as usize..FIRST_LANGUAGE as usize + LANGUAGES.len()).unwrap_or_default();
        Ok(best(of).0)
    }

    /// The tokens of a window: words between times.
    fn words(&self, heard: &Heard, language: usize, progress: &Progress) -> Result<Vec<u32>, Error> {
        let mut memory = self.memory();
        let first = self.say(heard, &mut memory, &[START, FIRST_LANGUAGE + language as u32, TRANSCRIBE])?;
        let silence = first.first().map_or(0.0, |l| likelihood(l, NO_SPEECH));
        let mut likely = first.into_iter().next_back().unwrap_or_default();
        let (mut out, mut sure) = (Vec::new(), 0.0f64);
        while out.len() < MOST_TOKENS {
            if progress.stop.load(Ordering::Relaxed) {
                return Err(Error::Stopped);
            }
            let (token, p) = choose(&mut likely, &out);
            sure += f64::from(p.max(1e-10)).ln();
            if token == END {
                break;
            }
            out.push(token);
            if let Some(cut) = stuck(&out) {
                out.truncate(cut);
                break;
            }
            likely = self.say(heard, &mut memory, &[token])?.pop().unwrap_or_default();
        }
        let nothing = silence > 0.6 && sure / (out.len() + 1) as f64 <= -1.0;
        Ok(if nothing { Vec::new() } else { out })
    }
}

fn best(of: &[f32]) -> (usize, f32) {
    of.iter().copied().enumerate().fold((0, f32::NEG_INFINITY), |a, b| if b.1 > a.1 { b } else { a })
}

fn likelihood(likely: &[f32], token: u32) -> f32 {
    let top = best(likely).1;
    let sum: f32 = likely.iter().map(|x| (x - top).exp()).sum();
    likely.get(token as usize).map_or(0.0, |x| (x - top).exp() / sum)
}

/// The next token after `out` and how likely it is, by the rules Whisper was trained with: times come in pairs around words
/// and never go back, and a window begins with one.
fn choose(likely: &mut [f32], out: &[u32]) -> (u32, f32) {
    const NEVER: f32 = f32::NEG_INFINITY;
    let is_time = |t: Option<&u32>| t.is_some_and(|t| *t >= TIMES);
    let mut ban = |from: u32, to: u32| {
        let to = (to as usize).min(likely.len());
        if let Some(l) = likely.get_mut((from as usize).min(to)..to) {
            l.fill(NEVER);
        }
    };
    ban(END + 1, TIMES);
    tables::NOT_SPEECH.iter().for_each(|t| ban(*t, *t + 1));
    if out.is_empty() {
        // The first words begin within a second, or further windows would drift.
        ban(0, TIMES);
        ban(TIMES + 51, u32::MAX);
    } else {
        if out.len() == 1 {
            ban(BLANK, BLANK + 1);
            ban(END, END + 1);
        }
        let (last, before) = (is_time(out.last()), out.len() < 2 || is_time(out.get(out.len() - 2)));
        if last && before {
            ban(TIMES, u32::MAX);
        } else if last {
            ban(0, END);
        }
        if let Some(latest) = out.iter().rev().find(|t| **t >= TIMES) {
            ban(TIMES, if last && !before { *latest } else { *latest + 1 });
        }
    }
    let top = best(likely).1;
    likely.iter_mut().for_each(|x| *x = (*x - top).exp());
    let (words, times) = likely.split_at(TIMES as usize);
    let sum: f32 = likely.iter().sum();
    let (word, time) = (best(words), best(times));
    // A time, when all of them together are likelier than any one word.
    let (token, p) = if times.iter().sum::<f32>() > word.1 { (time.0 as u32 + TIMES, time.1) } else { (word.0 as u32, word.1) };
    (token, p / sum)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_come_in_pairs_around_words() {
        let words = Words::load();
        let hello = (0..50_257).find(|t| words.0[*t as usize] == b" Hello").unwrap();
        let t = |s: f64| TIMES + (s / TICK).round() as u32;
        // Two whole phrases and the beginning of a third.
        let tokens = [t(0.0), hello, t(2.0), t(2.5), hello, hello, t(4.0), t(4.0), hello];
        let (found, next) = phrases_of(&tokens, &words, 30.0);
        assert_eq!(found.iter().map(|p| (p.start, p.end, p.text.as_str())).collect::<Vec<_>>(), [(0.0, 2.0, "Hello"), (2.5, 4.0, "Hello Hello")]);
        assert_eq!(next, 4.0);
        assert_eq!(phrases_of(&tokens[..7], &words, 30.0).1, 30.0, "nothing more in the window");
        assert_eq!(phrases_of(&tokens[..8], &words, 30.0).1, 4.0, "more was coming");
        let (whole, next) = phrases_of(&[t(0.0), hello], &words, 12.0);
        assert_eq!((whole[0].end, next), (12.0, 12.0));
    }

    #[test]
    fn the_rules_forbid_what_the_network_must_not_say() {
        let likely = |of: &[(u32, f32)]| {
            let mut l = vec![-20.0; 51_865];
            of.iter().for_each(|(t, v)| l[*t as usize] = *v);
            l
        };
        // First a time, and not a late one.
        assert_eq!(choose(&mut likely(&[(400, 9.0), (TIMES + 900, 8.0), (TIMES + 3, 1.0)]), &[]).0, TIMES + 3);
        // Then words, never blank, a note or the end.
        let after = [TIMES];
        assert_eq!(choose(&mut likely(&[(BLANK, 9.0), (END, 9.0), (tables::NOT_SPEECH[0], 9.0), (TIMES + 9, 9.0), (400, 1.0)]), &after).0, 400);
        // A time that ends words is followed by one that isn't earlier, or by the end.
        let ended = [TIMES, 400, TIMES + 50];
        assert_eq!(choose(&mut likely(&[(400, 9.0), (TIMES + 20, 9.0), (TIMES + 50, 1.0)]), &ended).0, TIMES + 50);
        assert_eq!(choose(&mut likely(&[(400, 9.0), (END, 8.0)]), &ended).0, END);
    }

    #[test]
    fn a_run_of_the_same_words_is_cut() {
        let mut said = vec![TIMES, 1000];
        said.extend([7, 8, 9].repeat(5));
        assert_eq!(stuck(&said), Some(5));
        assert_eq!(stuck(&said[..said.len() - 1]), None);
        assert!(invented(" Sous-titrage ST' 501") && !invented("Merci"));
    }

    #[test]
    fn silence_and_unknown_languages_are_refused_before_the_model_is_read() {
        let p = Progress::default();
        let none = Path::new("nowhere");
        assert!(matches!(transcribe(none, Model::Fast, &[vec![0.0; 100]], 48_000, None, &p), Err(Error::Silent)));
        assert!(matches!(transcribe(none, Model::Fast, &[vec![0.1; 9000]], 48_000, Some("xx"), &p), Err(Error::Language)));
        assert!(matches!(transcribe(none, Model::Fast, &[vec![0.1; 9000]], 48_000, Some("fr"), &p), Err(Error::Model(_))));
    }
}
