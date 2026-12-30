//! Outputs on further devices. Windows shows many interfaces as one stereo device per pair of
//! outputs, and a stream plays on one device. So each further pair gets a stream of its own: the
//! main output's callback writes the pair's channels into a [`Feed`], and that stream's callback
//! reads them with a [`Reader`]. Neither waits for the other and nothing allocates once open.
//!
//! The streams start at different moments, and separate interfaces have separate clocks. The reader
//! keeps a small reserve, so its outputs play some milliseconds after the main ones, and reads very
//! slightly faster or slower while the reserve is too large or too small. Outputs that share a clock
//! are read exactly as rendered.
#[cfg(not(target_arch = "wasm32"))]
use super::devices;
use super::{Arc, AtomicU32, AtomicU64, AudioConfig, Ordering};
use soundcraft_mix::MAX_HARDWARE_CHANNELS;
use std::sync::atomic::{AtomicU8, AtomicUsize};

#[cfg(not(target_arch = "wasm32"))]
mod reader;
#[cfg(not(target_arch = "wasm32"))]
use reader::Reader;

/// Another output device, and the hardware outputs of the mix that play on it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ExtraOutput {
    /// The device, by the name it is chosen and saved under.
    pub device: String,
    /// The first hardware output it plays, from 0. Kept with the choice, so a device that is missing
    /// never moves the others to different outputs.
    pub first: u16,
    /// How many it plays.
    pub channels: u16,
}

impl ExtraOutput {
    /// One past the last hardware output it plays.
    pub fn end(&self) -> usize {
        usize::from(self.first) + usize::from(self.channels)
    }
}

/// The most further devices that open.
pub const MAX_EXTRA_OUTPUTS: usize = 16;

/// Whether outputs of the audio system `host` (cpal's name) can be spread over several devices:
/// WASAPI, where one interface is often several devices. On Core Audio and ASIO one device has every
/// output of its interface.
pub fn supported(host: &str) -> bool {
    host.eq_ignore_ascii_case("WASAPI")
}

/// How a further output device is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ExtraState {
    /// The device has not asked for audio yet.
    Opening,
    Playing,
    /// The device is not there, or no stream starts on it.
    Unavailable,
    /// It played and went away, or stopped asking for audio.
    Lost,
    /// Another output already plays on this device, or plays these channels.
    Taken,
    /// It plays, but has fewer outputs than it was given: the last ones are silent.
    Narrow,
    /// The device has still not asked for audio after [`ANSWER_LIMIT`].
    NotAnswering,
}

impl ExtraState {
    /// Whether some of its outputs are silent.
    pub fn is_trouble(self) -> bool {
        self.silent() > 0
    }

    /// How much is silent: 0 for none of its outputs, 1 for some, 2 for all.
    fn silent(self) -> u8 {
        match self {
            ExtraState::Opening | ExtraState::Playing => 0,
            ExtraState::Narrow => 1,
            ExtraState::Unavailable | ExtraState::Lost | ExtraState::Taken | ExtraState::NotAnswering => 2,
        }
    }
}

const STATES: [ExtraState; 7] = [
    ExtraState::Opening,
    ExtraState::Playing,
    ExtraState::Unavailable,
    ExtraState::Lost,
    ExtraState::Taken,
    ExtraState::Narrow,
    ExtraState::NotAnswering,
];

/// How long a device may take to open and ask for audio before the user is told.
#[cfg(not(target_arch = "wasm32"))]
const ANSWER_LIMIT: std::time::Duration = std::time::Duration::from_secs(10);

/// How many opens may be running at once in the process. A stuck audio system never answers, and
/// each holds a thread until it does.
#[cfg(not(target_arch = "wasm32"))]
const MAX_OPENING: usize = 2 * MAX_EXTRA_OUTPUTS;

#[cfg(not(target_arch = "wasm32"))]
static OPENING: std::sync::LazyLock<Arc<()>> = std::sync::LazyLock::new(Arc::default);

/// Frames a [`Feed`] holds: several of the longest device buffer (8192).
const FRAMES: usize = 1 << 16;

/// Rendered audio on its way from the main output's callback to one further device.
pub(crate) struct Feed {
    first: usize,
    channels: usize,
    /// [`FRAMES`] interleaved frames, used round and round.
    samples: Vec<AtomicU32>,
    /// Frames written since the start, and the first one still needed.
    written: AtomicU64,
    kept: AtomicU64,
    /// Frames of the longest write so far.
    block: AtomicU32,
    state: AtomicU8,
    /// How often the reader ran out of audio.
    gaps: AtomicU64,
    /// What the user was last told of this device ([`ExtraState::silent`]).
    told: AtomicU8,
    /// How many of its channels the device really opened: all of them until it says otherwise.
    opened: AtomicUsize,
}

impl Feed {
    pub(crate) fn new(first: usize, channels: usize) -> Feed {
        Feed::holding(FRAMES, first, channels.max(1))
    }

    /// For a device that is turned down. It gets no audio, so it keeps no room for any.
    fn taken(first: usize) -> Feed {
        let feed = Feed::holding(0, first, 1);
        feed.set_state(ExtraState::Taken);
        feed
    }

    fn holding(frames: usize, first: usize, channels: usize) -> Feed {
        Feed {
            first,
            channels,
            samples: (0..frames * channels).map(|_| AtomicU32::new(0)).collect(),
            written: AtomicU64::new(0),
            kept: AtomicU64::new(0),
            block: AtomicU32::new(0),
            state: AtomicU8::new(0),
            gaps: AtomicU64::new(0),
            told: AtomicU8::new(0),
            opened: AtomicUsize::new(channels),
        }
    }

    /// The hardware outputs the device plays right now: those it opened, once it has asked for
    /// audio and for as long as it does.
    pub(crate) fn playing_outputs(&self) -> Option<std::ops::Range<usize>> {
        let playing = matches!(self.state(), ExtraState::Playing | ExtraState::Narrow);
        playing.then(|| self.first..self.first + self.opened.load(Ordering::Relaxed))
    }

    /// Whether the device opened a channel for hardware output `c` (from 0).
    fn plays(&self, c: usize) -> bool {
        (self.first..self.first + self.opened.load(Ordering::Relaxed)).contains(&c)
    }

    fn frame(&self, at: u64) -> Option<&[AtomicU32]> {
        let i = (at % FRAMES as u64) as usize * self.channels;
        self.samples.get(i..i + self.channels)
    }

    /// Takes this feed's channels of `block`, interleaved frames of `width` channels. A block that
    /// does not fit is left out: the device stopped reading. On the main output's audio thread.
    pub(crate) fn write(&self, block: &[f32], width: usize) {
        let width = width.max(1);
        let frames = block.len() / width;
        let written = self.written.load(Ordering::Relaxed);
        let waiting = written.saturating_sub(self.kept.load(Ordering::Acquire)) as usize;
        if waiting + frames > FRAMES {
            return;
        }
        for (at, from) in (written..).zip(block.chunks_exact(width)) {
            let Some(to) = self.frame(at) else { return };
            for (c, to) in to.iter().enumerate() {
                to.store(from.get(self.first + c).copied().unwrap_or(0.0).to_bits(), Ordering::Relaxed);
            }
        }
        // A device may ask for its whole buffer at first, and for much less from then on.
        if written > 0 {
            self.block.fetch_max(frames as u32, Ordering::Relaxed);
        }
        self.written.store(written + frames as u64, Ordering::Release);
    }

    fn set_state(&self, state: ExtraState) {
        self.state.store(Feed::code(state), Ordering::Relaxed);
    }

    fn code(state: ExtraState) -> u8 {
        STATES.iter().position(|s| *s == state).unwrap_or(0) as u8
    }

    /// The device asked for audio, so an opening one is now `playing`. What an error said first stays.
    /// On the further device's audio thread.
    #[cfg(not(target_arch = "wasm32"))]
    fn confirm(&self, playing: ExtraState) {
        // Released after the reader let go of what had waited, so that is not taken for a stop.
        let _ = self.state.compare_exchange(Feed::code(ExtraState::Opening), Feed::code(playing), Ordering::Release, Ordering::Relaxed);
    }

    pub(crate) fn state(&self) -> ExtraState {
        let state = STATES.get(usize::from(self.state.load(Ordering::Acquire))).copied().unwrap_or(ExtraState::Opening);
        let waiting = self.written.load(Ordering::Relaxed).saturating_sub(self.kept.load(Ordering::Relaxed)) as usize;
        // Nobody reads it any more, though the device reported nothing.
        let stopped = waiting + self.block.load(Ordering::Relaxed) as usize > FRAMES;
        if matches!(state, ExtraState::Playing | ExtraState::Narrow) && stopped { ExtraState::Lost } else { state }
    }
}

/// One further output device as the player reports it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ExtraStatus {
    #[serde(flatten)]
    pub output: ExtraOutput,
    pub state: ExtraState,
    /// How often it ran out of audio since it opened, each a short dropout on these outputs only.
    pub gaps: u64,
}

/// The further output devices of an open player.
#[derive(Default)]
pub(crate) struct Extras {
    lines: Vec<(ExtraOutput, Arc<Feed>)>,
    /// When the devices were asked for.
    #[cfg(not(target_arch = "wasm32"))]
    asked: Option<std::time::Instant>,
    /// Their streams, once open. The opening thread holds it weakly, so what answers after the
    /// player is gone closes again.
    #[cfg(not(target_arch = "wasm32"))]
    streams: Arc<std::sync::Mutex<Vec<cpal::Stream>>>,
}

impl Extras {
    /// The further devices `cfg` asks for beside a main device of `main_channels` on `host`.
    pub(crate) fn new(host: &str, cfg: &AudioConfig, main_channels: usize) -> Extras {
        if !supported(host) {
            return Extras::default();
        }
        let mut extras = Extras::default();
        for wanted in cfg.extra_outputs.iter().take(MAX_EXTRA_OUTPUTS) {
            if wanted.channels == 0 || wanted.end() > MAX_HARDWARE_CHANNELS {
                continue;
            }
            let first = usize::from(wanted.first);
            // One that is turned down keeps no outputs from those after it.
            let free = first >= main_channels && extras.playing().all(|(o, _)| wanted.end() <= usize::from(o.first) || first >= o.end());
            let feed = if free { Feed::new(first, usize::from(wanted.channels)) } else { Feed::taken(first) };
            extras.lines.push((wanted.clone(), Arc::new(feed)));
        }
        extras
    }

    /// The devices that were given their outputs.
    fn playing(&self) -> impl Iterator<Item = &(ExtraOutput, Arc<Feed>)> {
        self.lines.iter().filter(|(_, f)| f.state() != ExtraState::Taken)
    }

    /// The feeds the main output writes.
    pub(crate) fn feeds(&self) -> Vec<Arc<Feed>> {
        self.playing().map(|(_, f)| Arc::clone(f)).collect()
    }

    /// Whether each hardware output of `outputs` has a device that can play it, beside a main one of
    /// `main_channels`. Removing one of several devices leaves a hole in the numbering, and a device
    /// that is missing, stopped or not answering plays none of its outputs; one with fewer outputs
    /// than it was given plays only those it opened.
    pub(crate) fn have(&self, main_channels: usize, mut outputs: std::ops::Range<usize>) -> bool {
        outputs.all(|c| c < main_channels || self.lines.iter().any(|(_, f)| self.state(f).silent() < 2 && f.plays(c)))
    }

    /// Like [`Extras::have`], but a device that has not yet asked for audio does not count: whether
    /// each output is played by a device that has shown it plays, not only by one that was asked for.
    pub(crate) fn confirmed(&self, main_channels: usize, mut outputs: std::ops::Range<usize>) -> bool {
        outputs.all(|c| {
            c < main_channels
                || self.lines.iter().any(|(_, f)| {
                    let state = self.state(f);
                    state != ExtraState::Opening && state.silent() < 2 && f.plays(c)
                })
        })
    }

    /// The hardware outputs there are with a main device of `main_channels`.
    pub(crate) fn width(&self, main_channels: usize) -> usize {
        self.lines.iter().map(|(o, _)| o.end()).fold(main_channels, usize::max)
    }

    pub(crate) fn status(&self) -> Vec<ExtraStatus> {
        self.lines
            .iter()
            .map(|(output, feed)| ExtraStatus { output: output.clone(), state: self.state(feed), gaps: feed.gaps.load(Ordering::Relaxed) })
            .collect()
    }

    fn state(&self, feed: &Feed) -> ExtraState {
        let state = feed.state();
        #[cfg(not(target_arch = "wasm32"))]
        if state == ExtraState::Opening && self.asked.is_some_and(|asked| asked.elapsed() > ANSWER_LIMIT) {
            return ExtraState::NotAnswering;
        }
        state
    }

    /// The devices that leave outputs silent, each once until it plays again or more of it is silent.
    pub(crate) fn trouble(&self) -> Vec<ExtraStatus> {
        let news = |(_, feed): &(ExtraOutput, Arc<Feed>)| {
            let silent = self.state(feed).silent();
            silent > feed.told.swap(silent, Ordering::Relaxed)
        };
        self.lines
            .iter()
            .filter(|line| news(line))
            .map(|(output, feed)| ExtraStatus { output: output.clone(), state: self.state(feed), gaps: feed.gaps.load(Ordering::Relaxed) })
            .collect()
    }

    /// Open the devices at `rate`, the main one's, each on a thread of its own: one that does not
    /// answer holds up neither the main output, nor the caller, nor another device. `main` is the
    /// main device's id.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn open(&mut self, cfg: &AudioConfig, rate: u32, main: String) {
        self.asked = Some(std::time::Instant::now());
        let used = Arc::new(std::sync::Mutex::new(vec![main]));
        for (output, feed) in self.playing() {
            if Arc::strong_count(&OPENING) > MAX_OPENING {
                log::warn!("earlier audio devices have not answered; `{}` is not asked", output.device);
                feed.set_state(ExtraState::NotAnswering);
                continue;
            }
            let (cfg, used, streams) = (cfg.clone(), Arc::clone(&used), Arc::downgrade(&self.streams));
            let (output, opens, running) = (output.clone(), Arc::clone(feed), Arc::clone(&OPENING));
            let opening = std::thread::Builder::new().name("soundcraft-extra-out".into()).spawn(move || {
                let _running = running;
                match open_one(&devices::host(&cfg), &cfg, rate, &output, &opens, &used) {
                    // Without a player to hold it, the stream closes here.
                    Ok(stream) => {
                        if let Some(streams) = streams.upgrade() {
                            streams.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(stream);
                        }
                    }
                    Err(state) => opens.set_state(state),
                }
            });
            if let Err(e) = opening {
                log::warn!("no further audio output: {e}");
                feed.set_state(ExtraState::Unavailable);
            }
        }
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn open(&mut self, _cfg: &AudioConfig, _rate: u32, _main: String) {}
}

/// The configuration for `channels` outputs at `rate`: that many, else the nearest number the device
/// has. It may have changed since it was chosen.
#[cfg(not(target_arch = "wasm32"))]
fn pick_config(
    configs: &[cpal::SupportedStreamConfigRange],
    rate: u32,
    channels: u16,
) -> Option<(cpal::StreamConfig, cpal::SupportedBufferSize, cpal::SampleFormat)> {
    let config = devices::supported_format_config(configs, rate, channels)?;
    Some((config.config(), *config.buffer_size(), config.sample_format()))
}

/// Open and start the stream of one further device.
#[cfg(not(target_arch = "wasm32"))]
fn open_one(
    host: &cpal::Host,
    cfg: &AudioConfig,
    rate: u32,
    output: &ExtraOutput,
    feed: &Arc<Feed>,
    used: &std::sync::Mutex<Vec<String>>,
) -> Result<cpal::Stream, ExtraState> {
    use super::stream::{first_started, start_stream};
    use cpal::traits::DeviceTrait;
    // Only the device that was chosen: the default one plays other outputs.
    let Some(device) = devices::saved_output(host, &output.device) else {
        log::warn!("audio device `{}` is not available; outputs {}-{} are silent", output.device, output.first + 1, output.end());
        return Err(ExtraState::Unavailable);
    };
    let id = devices::device_id(&device);
    {
        let mut used = used.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if !id.is_empty() && used.contains(&id) {
            log::warn!("audio device `{}` already plays other outputs", output.device);
            return Err(ExtraState::Taken);
        }
        used.push(id);
    }
    let configs: Vec<_> = device.supported_output_configs().map(Iterator::collect).unwrap_or_default();
    let Some((mut config, buffers, format)) = pick_config(&configs, rate, output.channels) else {
        log::warn!("audio device `{}` does not run at {rate} Hz", output.device);
        return Err(ExtraState::Unavailable);
    };
    let playing = if config.channels < output.channels { ExtraState::Narrow } else { ExtraState::Playing };
    feed.opened.store(usize::from(config.channels).min(usize::from(output.channels)), Ordering::Relaxed);
    config.buffer_size = devices::buffer_size(devices::runnable_buffer(&device, cfg.buffer_size, rate), &buffers);
    let mut attempts = vec![config];
    if config.buffer_size != cpal::BufferSize::Default {
        attempts.push(cpal::StreamConfig { buffer_size: cpal::BufferSize::Default, ..config });
    }
    let opened = first_started(
        attempts,
        |config: &cpal::StreamConfig| match format {
            cpal::SampleFormat::I32 => build::<i32>(&device, *config, feed, playing),
            cpal::SampleFormat::I16 => build::<i16>(&device, *config, feed, playing),
            _ => build::<f32>(&device, *config, feed, playing),
        },
        |stream| {
            // Starting only asks: its first callback says it plays. An error of an earlier
            // attempt does not count for this one.
            feed.set_state(ExtraState::Opening);
            start_stream(stream)
        },
    );
    let (config, stream) = opened.ok_or(ExtraState::Unavailable)?;
    log::info!("outputs {}-{}: {} @ {rate} Hz, {} ch, {format}", output.first + 1, output.end(), output.device, config.channels);
    Ok(stream)
}

#[cfg(not(target_arch = "wasm32"))]
fn build<T>(device: &cpal::Device, config: cpal::StreamConfig, feed: &Arc<Feed>, playing: ExtraState) -> Result<cpal::Stream, cpal::Error>
where
    T: cpal::SizedSample + cpal::FromSample<f32>,
{
    use cpal::traits::DeviceTrait;
    let width = usize::from(config.channels).max(1);
    let mut reader = Reader::new(Arc::clone(feed));
    let mut scratch = vec![0.0f32; 8192 * width];
    let chunk = scratch.len();
    let (asking, lost) = (Arc::clone(feed), Arc::clone(feed));
    device.build_output_stream(
        config,
        move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
            super::mark_audio_thread();
            for out in data.chunks_mut(chunk) {
                let Some(s) = scratch.get_mut(..out.len()) else { return };
                reader.fill(s, width);
                for (o, x) in out.iter_mut().zip(s.iter()) {
                    *o = T::from_sample(*x);
                }
            }
            asking.confirm(playing);
        },
        move |e: cpal::Error| {
            super::mark_audio_thread();
            if devices::stream_lost(&e) {
                lost.set_state(ExtraState::Lost);
            }
            log::warn!("audio stream error on a further output: {e}");
        },
        None,
    )
}

#[cfg(test)]
mod tests;
