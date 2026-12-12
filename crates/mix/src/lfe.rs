//! The session's LFE low-pass: with `surround.lfe_lowpass_hz` set, what a surround panner sends
//! to the LFE channel (`SurroundPan::lfe_db`) passes a 24 dB/octave low-pass first, so a
//! full-range track feeds the subwoofer channel its low end only. Off by default: the send is
//! the track as it is. Channels routed to the LFE one for one (a 5.1 track's own LFE) are never
//! filtered.

use super::pan::{Matrix, PanSpec, build_matrix};
use super::{ChannelFormat, MAX_CHANNELS, PanLaw, Session, Speaker, SurroundPan};
use soundcraft_dsp::biquad::{Biquad, FilterType};

/// The session value (`EditState::values`) holding the corner frequency in Hz; 0 or absent is off.
pub const LFE_LOWPASS_KEY: &str = "surround.lfe_lowpass_hz";
/// The corner frequencies the low-pass takes, Hz.
pub const LFE_LOWPASS_RANGE: (f32, f32) = (20.0, 500.0);

/// The Q of each second-order stage of a fourth-order Butterworth low-pass.
const BUTTERWORTH_4: [f32; 2] = [0.541_196_1, 1.306_563];

/// The session's LFE low-pass corner in Hz, 0 when off.
pub fn lfe_lowpass_hz(s: &Session) -> f32 {
    let hz = s.edit.value(LFE_LOWPASS_KEY, 0.0) as f32;
    if hz.is_finite() && hz > 0.0 { hz.clamp(LFE_LOWPASS_RANGE.0, LFE_LOWPASS_RANGE.1) } else { 0.0 }
}

/// A route's gains with the panner's LFE send taken out of them.
pub(crate) struct LfeSplit {
    /// Everything but the LFE send.
    pub(crate) rest: Matrix,
    /// The LFE send's gain from each source channel.
    pub(crate) gains: [f32; MAX_CHANNELS],
    /// The destination's LFE channel.
    pub(crate) channel: usize,
}

/// Split the surround panner's LFE send off the route `spec` describes. `None` when the route
/// has none (no surround pan, the send off, or no LFE in the destination).
pub(crate) fn split(src_fmt: ChannelFormat, ns: usize, dst_fmt: ChannelFormat, nd: usize, spec: &PanSpec<'_>, law: PanLaw) -> Option<LfeSplit> {
    let sp = spec.surround.filter(|sp| sp.lfe_db > -143.9)?;
    let channel = dst_fmt.speakers().iter().position(|x| *x == Speaker::Lfe).filter(|i| *i < nd)?;
    let full = build_matrix(src_fmt, ns, dst_fmt, nd, spec, law);
    let dry = SurroundPan { lfe_db: -144.0, ..*sp };
    let rest = build_matrix(src_fmt, ns, dst_fmt, nd, &PanSpec { stereo: spec.stereo, surround: Some(&dry) }, law);
    let mut gains = [0.0f32; MAX_CHANNELS];
    for (g, (with, without)) in gains.iter_mut().zip(full.iter().zip(rest.iter())) {
        *g = with.get(channel).copied().unwrap_or(0.0) - without.get(channel).copied().unwrap_or(0.0);
    }
    gains.iter().any(|g| *g != 0.0).then_some(LfeSplit { rest, gains, channel })
}

/// The gains that put a one-channel feed on destination `channel`.
pub(crate) fn onto(channel: usize) -> Matrix {
    let mut m = [[0.0f32; MAX_CHANNELS]; MAX_CHANNELS];
    if let Some(g) = m.first_mut().and_then(|row| row.get_mut(channel)) {
        *g = 1.0;
    }
    m
}

/// One LFE send's low-pass and the block of filtered audio it made.
pub(crate) struct LfeFeed {
    stages: [Biquad; 2],
    /// The corner and sample rate the stages are set for.
    set: (f32, f32),
    /// One channel: the filtered send, for the frames last given to [`LfeFeed::filter`].
    pub(crate) buf: Vec<Vec<f32>>,
    /// Whether [`LfeFeed::filter`] ran since the last [`LfeFeed::settle`].
    ran: bool,
}

impl LfeFeed {
    pub(crate) fn new() -> Self {
        LfeFeed {
            stages: [Biquad::design(FilterType::LowPass, 120.0, BUTTERWORTH_4[0], 0.0, 48_000.0); 2],
            set: (0.0, 0.0),
            buf: vec![Vec::new()],
            ran: false,
        }
    }

    /// Room for blocks of `max_block` frames. Allocates the first time.
    pub(crate) fn prepare(&mut self, max_block: usize) {
        if let Some(b) = self.buf.first_mut()
            && b.len() < max_block
        {
            b.resize(max_block, 0.0);
        }
    }

    /// Forget the audio that went through (a stop or a locate).
    pub(crate) fn reset(&mut self) {
        self.stages.iter_mut().for_each(Biquad::reset);
    }

    /// End a block: a feed the block left out (the low-pass off, a send muted, no LFE send)
    /// forgets the audio that went through, so none of it rings on when the feed comes back.
    pub(crate) fn settle(&mut self) {
        if !std::mem::take(&mut self.ran) {
            self.reset();
        }
    }

    /// Silence the frames of `span` that `muted` names. The stages keep what went through.
    pub(crate) fn gate(&mut self, span: std::ops::Range<usize>, muted: impl Fn(usize) -> bool) {
        let first = span.start;
        let Some(out) = self.buf.first_mut().and_then(|b| b.get_mut(span)) else { return };
        for (i, x) in out.iter_mut().enumerate() {
            if muted(first + i) {
                *x = 0.0;
            }
        }
    }

    /// Mix `src` with `gains` and low-pass it at `hz` into [`LfeFeed::buf`], for the frames of
    /// `span`. Never allocates.
    pub(crate) fn filter(&mut self, hz: f32, sample_rate: f32, src: &[Vec<f32>], span: std::ops::Range<usize>, gains: &[f32; MAX_CHANNELS]) {
        if self.set != (hz, sample_rate) {
            for (stage, q) in self.stages.iter_mut().zip(BUTTERWORTH_4) {
                stage.set(FilterType::LowPass, hz, q, 0.0, sample_rate);
            }
            self.set = (hz, sample_rate);
        }
        self.ran = true;
        let Some(out) = self.buf.first_mut().and_then(|b| b.get_mut(span.clone())) else { return };
        out.fill(0.0);
        for (ch, g) in src.iter().zip(gains).filter(|(_, g)| **g != 0.0) {
            for (o, x) in out.iter_mut().zip(ch.get(span.clone()).unwrap_or(&[])) {
                *o += x * g;
            }
        }
        for stage in &mut self.stages {
            stage.process_block(out);
        }
    }
}

/// A strip's LFE feeds: its output's and each send's.
pub(crate) struct LfeFeeds {
    pub(crate) out: LfeFeed,
    pub(crate) sends: Vec<LfeFeed>,
    /// The frames the strip has been muted for (its Mute key, a solo elsewhere, its VCA), up to
    /// the block being routed; 0 while it plays.
    pub(crate) muted_for: usize,
}

impl LfeFeeds {
    pub(crate) fn new() -> Self {
        LfeFeeds { out: LfeFeed::new(), sends: Vec::new(), muted_for: 0 }
    }

    /// Room for `sends` sends and blocks of `max_block` frames. Allocates only when either grew.
    pub(crate) fn prepare(&mut self, sends: usize, max_block: usize) {
        if self.sends.len() < sends {
            self.sends.resize_with(sends, LfeFeed::new);
        }
        self.out.prepare(max_block);
        self.sends.iter_mut().for_each(|f| f.prepare(max_block));
    }

    /// End a block (see [`LfeFeed::settle`]), of `muted` frames when the strip was muted for it.
    pub(crate) fn settle(&mut self, muted: Option<usize>) {
        self.muted_for = muted.map_or(0, |frames| self.muted_for.saturating_add(frames));
        self.out.settle();
        self.sends.iter_mut().for_each(LfeFeed::settle);
    }

    pub(crate) fn reset(&mut self) {
        self.out.reset();
        self.sends.iter_mut().for_each(LfeFeed::reset);
    }
}
