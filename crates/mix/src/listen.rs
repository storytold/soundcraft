//! AFL/PFL solo listening. In the AFL or PFL solo mode a solo no longer mutes the other tracks in
//! the main mix: each soloed track is heard on the session's AFL/PFL path instead, after its fader
//! (AFL) or before it (PFL), through a listen bus in that path's format.
//!
//! - **Mode.** The stored solo mode is `afl` or `pfl` (with `+xor` for X-OR), and the session names
//!   an existing output path as its AFL/PFL path ([`AFL_PFL_PATH_KEY`]). Without such a path the
//!   mixer plays Solo In Place, whatever mode is stored ([`listen_mode`]).
//! - **Taps.** AFL taps the strip after its fader, VCA and mute, panned into the path's format by
//!   the track's own pan: a muted track is silent. PFL taps the strip after its inserts and before
//!   its fader and mute, with a neutral pan (a mono track in the middle, a stereo track left and
//!   right, no surround panner), so the fader and pan are not heard. A track the interface monitors
//!   directly has no software signal and adds nothing.
//! - **Delay compensation.** The bus lines up as an output path that shares the main mix's
//!   channels: track taps wait for the slowest aux return, as tracks routed to the main mix do;
//!   aux returns and monitored inputs (and the input frames of a block a punch edge splits) go in
//!   at once; the whole bus then waits for the master faders' inserts.
//! - **Level.** AFL and PFL each have a level ([`AFL_LEVEL_KEY`], [`PFL_LEVEL_KEY`], 0 dB when
//!   absent), reached through a short glide. A solo switched on or off fades its track in or out
//!   over [`FADE`] samples.
//! - **Output.** The bus is added to its path's device channels. When those channels overlap the
//!   ones the main mix plays on, the main mix (and anything else on the path's channels) is muted
//!   while a track is listened, crossfading over [`FADE`] samples. When the path is the main path
//!   itself, the bus takes the main mix's place before playback places and folds it, so the main
//!   path's placement and its fold to a narrower device apply unchanged.
//! - **Offline.** A bounce has no device channels: the bus is never in it, and with SIP muting off
//!   the bounce is the full mix.
//!
//! Every buffer is made when the device's channels are set ([`super::MixEngine::set_hardware_channels`]),
//! off the audio thread; delay lines grow as the strips' do.

use super::{
    ChannelFormat, MAX_CHANNELS, PanLaw, PanSpec, Samples, Session, Strip, Track, TrackKind, apply_matrix_span, build_matrix, db_to_gain,
    main_channels, main_first_channel, pan_pair, pan_segment, strip::Block, strip::DelayLine, strip_format,
};
use std::ops::{Bound, Range};

/// The `edit.flags` text key of the AFL/PFL path's name (`io.afl_pfl_path=<name>`).
pub const AFL_PFL_PATH_KEY: &str = "io.afl_pfl_path";
/// The `edit.values` key of the AFL listen level in dB.
pub const AFL_LEVEL_KEY: &str = "solo.afl_level_db";
/// The `edit.values` key of the PFL listen level in dB.
pub const PFL_LEVEL_KEY: &str = "solo.pfl_level_db";
/// The range of a listen level, dB. The bottom is silence.
pub const LISTEN_LEVEL_RANGE_DB: (f32, f32) = (-144.0, 12.0);

/// Samples over which a solo switched on or off fades its track, and the main mix crossfades with
/// the bus on a path that shares its channels.
pub const FADE: usize = 256;

/// Seconds a level change glides over.
const GLIDE_SECS: f32 = 0.005;

/// The `flags` entry that holds the AFL/PFL path's name: the key and `=`.
const PATH_PREFIX: &str = "io.afl_pfl_path=";

/// What a listened track is tapped as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListenMode {
    /// After the fader, pan and mute.
    Afl,
    /// Before the fader and mute, pan ignored.
    Pfl,
}

impl ListenMode {
    /// The id the solo mode is stored as: `afl` or `pfl`.
    pub fn id(self) -> &'static str {
        match self {
            ListenMode::Afl => "afl",
            ListenMode::Pfl => "pfl",
        }
    }

    /// The `edit.values` key of this mode's level.
    pub fn level_key(self) -> &'static str {
        match self {
            ListenMode::Afl => AFL_LEVEL_KEY,
            ListenMode::Pfl => PFL_LEVEL_KEY,
        }
    }

    /// The mode a stored id names: `afl` or `pfl`.
    pub fn from_id(id: &str) -> Option<Self> {
        match id {
            "afl" => Some(ListenMode::Afl),
            "pfl" => Some(ListenMode::Pfl),
            _ => None,
        }
    }
}

/// The listen mode the session stores (`afl` or `pfl`, with or without `+xor`), whether or not it
/// has an AFL/PFL path.
pub fn stored_listen_mode(s: &Session) -> Option<ListenMode> {
    s.edit.solo_mode.split('+').next().and_then(ListenMode::from_id)
}

/// The name the session stores for its AFL/PFL path, as stored. Does not allocate.
pub fn afl_pfl_path(s: &Session) -> Option<&str> {
    let first = s.edit.flags.range::<str, _>((Bound::Included(PATH_PREFIX), Bound::Unbounded)).next()?;
    first.strip_prefix(PATH_PREFIX).filter(|name| !name.is_empty())
}

/// The index in `Session::outputs` of the AFL/PFL path: the output path its stored name names, in
/// any case. `None` with no path, or a name no output path has.
pub fn afl_pfl_path_index(s: &Session) -> Option<usize> {
    let name = afl_pfl_path(s)?;
    s.outputs.iter().position(|path| path.name.eq_ignore_ascii_case(name))
}

/// The listen mode in effect: the stored one when the AFL/PFL path names an output path. `None`:
/// Solo In Place.
pub fn listen_mode(s: &Session) -> Option<ListenMode> {
    stored_listen_mode(s).filter(|_| afl_pfl_path_index(s).is_some())
}

/// The level of `mode` in dB, within [`LISTEN_LEVEL_RANGE_DB`] (0 dB when not stored).
pub fn listen_level_db(s: &Session, mode: ListenMode) -> f32 {
    let (low, high) = LISTEN_LEVEL_RANGE_DB;
    (s.edit.value(mode.level_key(), 0.0) as f32).clamp(low, high)
}

/// Whether the solo silences `t` in the main mix, for displays such as the implied-mute shade of a
/// track's Mute key: never while the solos are listened on the AFL/PFL path.
pub fn solo_shades(s: &Session, t: &Track) -> bool {
    listen_mode(s).is_none() && super::solo_mutes(s, t)
}

/// The device channels the main mix plays on in a stream of `channels`, as playback places it: from
/// [`main_first_channel`] for its width, or folded onto the first one or two channels of a device
/// narrower than the main mix.
pub(crate) fn main_device_channels(s: &Session, channels: usize) -> Range<usize> {
    let first = main_first_channel(s, channels);
    let width = main_channels(s);
    if first + width <= channels { first..first + width } else { 0..channels.min(2) }
}

/// The listen bus and its state. See the module docs.
#[derive(Default)]
pub(crate) struct Listen {
    /// Track taps, which wait for the aux returns, in the path's format.
    wait: Vec<Vec<f32>>,
    /// Taps heard at once: aux returns and monitored inputs.
    now: Vec<Vec<f32>>,
    /// The aux returns' wait of the track taps.
    wait_line: DelayLine,
    /// The master inserts' wait of the whole bus.
    bus_line: DelayLine,
    /// How much the main mix is muted at each frame, waiting with the taps it goes with.
    mute_line: DelayLine,
    mute_env: Vec<Vec<f32>>,
    /// The buffers are made.
    ready: bool,
    sample_rate: f32,
    /// This block's mode, and the path (index into `Session::outputs`) it is heard on.
    mode: Option<ListenMode>,
    path: Option<usize>,
    fmt: ChannelFormat,
    channels: usize,
    /// A track is listened in this block.
    any: bool,
    /// The muting of the main mix as the last block left it (0: heard, 1: muted).
    mute: f32,
    /// The bus level as the last block left it, and the glide it is on.
    level: f32,
    glide_from: f32,
    glide_to: f32,
    glide_left: usize,
    /// The loudest sample of each channel of the bus in the last block.
    peaks: [f32; MAX_CHANNELS],
}

impl Listen {
    /// Makes the buffers for blocks of `max_block` frames at `sample_rate`. Allocates: off the audio
    /// thread.
    pub(crate) fn prepare(&mut self, max_block: usize, sample_rate: f32) {
        self.sample_rate = sample_rate;
        if self.ready && self.wait.first().map_or(0, Vec::len) == max_block {
            return;
        }
        self.wait = vec![vec![0.0; max_block]; MAX_CHANNELS];
        self.now = vec![vec![0.0; max_block]; MAX_CHANNELS];
        self.mute_env = vec![vec![0.0; max_block]; 1];
        self.wait_line.reserve(MAX_CHANNELS);
        self.bus_line.reserve(MAX_CHANNELS);
        self.mute_line.reserve(1);
        self.ready = true;
    }

    /// Forget what the delay lines hold (a stop, a seek, or monitoring that stops), and start the
    /// next block at the levels it asks for. No allocation.
    pub(crate) fn reset(&mut self) {
        self.wait_line.clear();
        self.bus_line.clear();
        self.mute_line.clear();
        self.mute = 0.0;
        self.level = self.glide_to;
        self.glide_left = 0;
        self.peaks = [0.0; MAX_CHANNELS];
    }

    /// The loudest sample of each channel of the bus in the last block.
    pub(crate) fn peaks(&self) -> [f32; MAX_CHANNELS] {
        self.peaks
    }

    /// Start a block of `frames` on a device of `device_channels` outputs: find the mode and the
    /// path, and empty the taps. Offline (no device channels) nothing is listened.
    pub(crate) fn begin(&mut self, s: &Session, frames: usize, device_channels: usize) {
        let mode = if self.ready && device_channels > 0 { listen_mode(s) } else { None };
        if mode.is_none() && self.mode.is_some() {
            // Back to Solo In Place, or the path is gone: nothing listened plays on.
            self.reset();
        }
        self.mode = mode;
        self.path = mode.and_then(|_| afl_pfl_path_index(s));
        self.any = false;
        let Some(path) = self.path else { return };
        let fmt = if path == 0 { s.main_format() } else { s.outputs.get(path).map_or(ChannelFormat::Stereo, |p| p.format) };
        self.fmt = fmt;
        self.channels = if path == 0 { main_channels(s) } else { fmt.channels().clamp(1, MAX_CHANNELS) };
        for c in self.wait.iter_mut().chain(self.now.iter_mut()).take(2 * MAX_CHANNELS) {
            c.iter_mut().take(frames).for_each(|x| *x = 0.0);
        }
    }

    /// The mode of the block being rendered, if a track can be listened in it.
    pub(crate) fn mode(&self) -> Option<ListenMode> {
        self.mode.filter(|_| self.path.is_some())
    }

    /// Adds `t`'s strip to the bus when it is listened (or still fading out), after the strip's
    /// alignment. `law` is the session's pan law.
    pub(crate) fn tap(&mut self, s: &Session, t: &Track, strip: &mut Strip, blk: Block, law: PanLaw) {
        let Some(mode) = self.mode() else {
            strip.listen_gain = 0.0;
            return;
        };
        let target = if !strip.direct_monitor && super::routing::solo_source(s, t) { 1.0 } else { 0.0 };
        self.any |= target > 0.0;
        let start = strip.listen_gain;
        let frames = blk.frames;
        strip.listen_gain = ramp_end(start, target, frames);
        let aux = matches!(t.kind, TrackKind::Aux | TrackKind::Folder);
        if start == 0.0 && target == 0.0 {
            // What it held is no longer the audio just before the next solo.
            strip.listen_align.clear();
            return;
        }
        let src: &[Vec<f32>] = match mode {
            ListenMode::Afl => &strip.buf,
            // Filled in every block of PFL mode; a block where it is not has nothing to fade.
            ListenMode::Pfl if strip.pre.len() != strip.buf.len() || strip.pre.first().is_none_or(|c| c.len() < frames) => return,
            // A track's pre-fader signal is lined up already. An aux's is not (its pre-fader sends
            // leave it as it is): it waits here as long as the aux's output does.
            ListenMode::Pfl if aux => {
                super::fill_from(&mut strip.outbuf, &strip.pre, frames);
                strip.listen_align.set(strip.align.len, strip.outbuf.len());
                strip.listen_align.process(&mut strip.outbuf, frames);
                &strip.outbuf
            }
            ListenMode::Pfl => &strip.pre,
        };
        let ns = src.len().min(MAX_CHANNELS);
        let src_fmt = strip_format(t, ns);
        let (fmt, nd) = (self.fmt, self.channels);
        let whole = strip.heard_whole_block();
        // A block a punch edge splits: its input frames were heard without a wait.
        let heard = if whole { 0..0 } else { strip.heard.start.min(frames)..strip.heard.end.min(frames) };
        let lined_up = blk.clock(strip.send_post_age);
        let heard_clock = blk.clock(strip.send_post_age.sooner(strip.align.len));
        for (span, live) in [(0..heard.start, false), (heard.clone(), true), (heard.end..frames, false)] {
            if span.is_empty() {
                continue;
            }
            let dst = if live || aux || whole { &mut self.now } else { &mut self.wait };
            let Some(dst) = dst.get_mut(..nd) else { continue };
            match mode {
                ListenMode::Pfl => {
                    let stereo = if ns == 1 { [0.0, 0.0] } else { [-1.0, 1.0] };
                    let m = build_matrix(src_fmt, ns, fmt, nd, &PanSpec { stereo, surround: None }, law);
                    add_faded(src, span, dst, &m, start, target);
                }
                ListenMode::Afl => {
                    let clock = if live { heard_clock } else { lined_up };
                    let mut at = span.start;
                    while at < span.end {
                        let (pos, end): (Samples, usize) = pan_segment(t, clock, at, span.end);
                        let end = end.clamp(at + 1, span.end);
                        let spec = PanSpec { stereo: pan_pair(t, ns, pos), surround: t.mixer.surround.as_ref() };
                        let m = build_matrix(src_fmt, ns, fmt, nd, &spec, law);
                        add_faded(src, at..end, dst, &m, start, target);
                        at = end;
                    }
                }
            }
        }
    }

    /// Ends the block of `frames`: delays and levels the bus and plays it on its path. `out` is the
    /// main mix as it goes to playback, `physical` the device's channels, `aux` and
    /// `master` the waits of [`super::MixEngine`]'s delay compensation, `main` the device channels
    /// the main mix plays on ([`main_device_channels`]).
    pub(crate) fn finish(
        &mut self,
        s: &Session,
        frames: usize,
        (aux, master): (usize, usize),
        main: Range<usize>,
        out: &mut [Vec<f32>],
        physical: &mut [Vec<f32>],
    ) {
        let (Some(mode), Some(path)) = (self.mode, self.path) else { return };
        let nd = self.channels;
        let Some(wait) = self.wait.get_mut(..nd) else { return };
        self.wait_line.set(aux, MAX_CHANNELS);
        self.wait_line.process(wait, frames);
        for (w, n) in wait.iter_mut().zip(&self.now) {
            for (x, y) in w.iter_mut().zip(n).take(frames) {
                *x += *y;
            }
        }
        self.bus_line.set(master, MAX_CHANNELS);
        self.bus_line.process(wait, frames);
        // The level, gliding to a new one.
        let to = db_to_gain(listen_level_db(s, mode));
        if to != self.glide_to {
            (self.glide_from, self.glide_to) = (self.level, to);
            self.glide_left = ((self.sample_rate * GLIDE_SECS) as usize).max(1);
        }
        let glide = ((self.sample_rate * GLIDE_SECS) as usize).max(1) as f32;
        let mut level = self.level;
        let mut left = self.glide_left;
        for i in 0..frames {
            if left > 0 {
                left -= 1;
                level = if left == 0 { self.glide_to } else { level + (self.glide_to - self.glide_from) / glide };
            }
            for c in wait.iter_mut() {
                if let Some(x) = c.get_mut(i) {
                    *x *= level;
                }
            }
        }
        (self.level, self.glide_left) = (level, left);
        self.peaks = [0.0; MAX_CHANNELS];
        for (p, c) in self.peaks.iter_mut().zip(wait.iter()) {
            *p = c.iter().take(frames).fold(0.0f32, |m, x| m.max(x.abs()));
        }
        // Where the bus plays, and whether that takes the main mix's place.
        let lanes = if path == 0 {
            (!main.is_empty()).then(|| main.clone())
        } else {
            s.outputs.get(path).and_then(|p| super::fitted_channels(p, physical.len()))
        };
        let overlap = lanes.as_ref().is_some_and(|l| l.start < main.end && main.start < l.end);
        let target = if overlap && self.any { 1.0 } else { 0.0 };
        let start = self.mute;
        self.mute = ramp_end(start, target, frames);
        let Some(env) = self.mute_env.first_mut() else { return };
        for (i, e) in env.iter_mut().take(frames).enumerate() {
            *e = ramp_at(start, target, i);
        }
        // The mute goes with the taps that made it, so the main mix and the bus cross in step.
        self.mute_line.set(aux + master, 1);
        self.mute_line.process(&mut self.mute_env, frames);
        let Some(lanes) = lanes else { return };
        let env = self.mute_env.first().map_or(&[][..], Vec::as_slice);
        if overlap {
            let channels = physical.get_mut(lanes.clone()).into_iter().flatten();
            for c in out.iter_mut().chain(channels) {
                for (x, m) in c.iter_mut().zip(env).take(frames) {
                    *x *= 1.0 - m;
                }
            }
        }
        let dst = if path == 0 { Some(out) } else { physical.get_mut(lanes) };
        for (d, c) in dst.into_iter().flatten().zip(wait.iter()) {
            for (x, y) in d.iter_mut().zip(c).take(frames) {
                *x += *y;
            }
        }
    }
}

/// The fade gain at frame `i` of a block that starts at `start` and heads for `target` (0 or 1),
/// moving `1 / FADE` a frame.
fn ramp_at(start: f32, target: f32, i: usize) -> f32 {
    let moved = (i + 1) as f32 / FADE as f32;
    if start < target { (start + moved).min(target) } else { (start - moved).max(target) }
}

/// Where [`ramp_at`] ends a block of `frames`.
fn ramp_end(start: f32, target: f32, frames: usize) -> f32 {
    if frames == 0 { start } else { ramp_at(start, target, frames - 1) }
}

/// `dst[d] += src[s] × m[s][d] × g` over `span`, where `g` fades from `start` towards `target` along
/// the block ([`ramp_at`]). No allocation.
fn add_faded(src: &[Vec<f32>], span: Range<usize>, dst: &mut [Vec<f32>], m: &super::pan::Matrix, start: f32, target: f32) {
    if start == target {
        apply_matrix_span(src, span, dst, m, target);
        return;
    }
    for (s, row) in m.iter().enumerate().take(src.len().min(MAX_CHANNELS)) {
        let Some(input) = src.get(s) else { continue };
        for (d, g) in row.iter().enumerate().take(dst.len()) {
            if *g == 0.0 {
                continue;
            }
            let Some(out) = dst.get_mut(d) else { continue };
            for i in span.clone() {
                if let (Some(o), Some(x)) = (out.get_mut(i), input.get(i)) {
                    *o += x * g * ramp_at(start, target, i);
                }
            }
        }
    }
}
