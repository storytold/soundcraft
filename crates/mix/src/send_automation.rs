//! Local send playback: sample-exact mono-to-stereo pan and stepped ordinary-bus mute.
//! No document mutation, allocation, locks or persistent cursor survive a callback/seek.

use super::PANNED_CHANNELS;
use super::pan::Matrix;
use soundcraft_dsp::pan::{PanLaw, gains};
use soundcraft_model::{AutoParam, AutomationPoint, Session, Track};
use soundcraft_time::{Range, Samples};
use std::sync::Arc;

/// Source-sample age metadata only; it never changes routing or audio delay compensation.
/// A mixed-age sum has no single source clock, so new send readers retain their legacy clock.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(crate) enum SignalAge {
    #[default]
    Empty,
    Known(u64),
    Mixed,
}

impl SignalAge {
    /// The age of what an Aux gets from a bus of this age. When nothing goes into the bus, the Aux still plays what went
    /// in before, which is as late as in the `last` block.
    pub(crate) fn input(self, last: Self) -> Self {
        if self == Self::Empty { last } else { self }
    }

    /// As old as this, `frames` sooner (never below zero).
    pub(crate) fn sooner(self, frames: usize) -> Self {
        match self {
            Self::Known(age) => Self::Known(age.saturating_sub(u64::try_from(frames).unwrap_or(u64::MAX))),
            other => other,
        }
    }

    pub(crate) fn delayed(self, frames: usize) -> Self {
        match self {
            Self::Known(age) => u64::try_from(frames).ok().and_then(|frames| age.checked_add(frames)).map_or(Self::Mixed, Self::Known),
            other => other,
        }
    }

    pub(crate) fn include(&mut self, contribution: Self) {
        *self = match (*self, contribution) {
            (Self::Empty, age) | (age, Self::Empty) => age,
            (Self::Known(a), Self::Known(b)) if a == b => Self::Known(a),
            _ => Self::Mixed,
        };
    }

    pub(crate) fn clock(self, position: Samples) -> Clock {
        let age = match self {
            Self::Known(age) => age,
            Self::Empty | Self::Mixed => 0,
        };
        Clock::new(position, age)
    }
}

/// A bounded validity index bound to one immutable session. Preparing it reads only the send
/// pan/mute lanes, once, outside the render callback. The ordinary reader remains available
/// for mutable callers, and if admission or allocation fails we retain the same document.
#[derive(Clone)]
pub struct PreparedSendSession {
    source: Arc<Session>,
    pub(super) tracks: Option<Vec<TrackValidity>>,
}

impl std::ops::Deref for PreparedSendSession {
    type Target = Arc<Session>;

    fn deref(&self) -> &Self::Target {
        &self.source
    }
}

pub(super) const MAX_VALIDITY_BYTES: usize = 32 << 20;

#[derive(Clone, Default)]
pub(super) struct TrackValidity {
    pan: [u64; 4],
    mute: [u64; 4],
}

impl TrackValidity {
    fn prepare(track: &Track) -> Self {
        let mut valid = Self::default();
        let mut seen = Self::default();
        // Track::lane returns the first matching lane, even when it is empty or disabled.
        for lane in &track.automation {
            let (slot, mute) = match lane.param {
                AutoParam::SendPan(slot) => (slot, false),
                AutoParam::SendMute(slot) => (slot, true),
                _ => continue,
            };
            let (word, bit) = (usize::from(slot) / 64, 1u64 << (slot % 64));
            let (seen, out) = if mute { (&mut seen.mute, &mut valid.mute) } else { (&mut seen.pan, &mut valid.pan) };
            if let Some(seen) = seen.get_mut(word)
                && *seen & bit == 0
            {
                *seen |= bit;
                if usable(&lane.points)
                    && let Some(out) = out.get_mut(word)
                {
                    *out |= bit;
                }
            }
        }
        valid
    }

    fn usable(&self, param: &AutoParam) -> bool {
        let (slot, words) = match *param {
            AutoParam::SendPan(slot) => (slot, &self.pan),
            AutoParam::SendMute(slot) => (slot, &self.mute),
            _ => return false,
        };
        words.get(usize::from(slot) / 64).is_some_and(|word| word & (1u64 << (slot % 64)) != 0)
    }
}

// Indexed by the same session track ordinal the mixer uses for both strips and auxes.
pub(super) fn prepare_validity(source: &Session, budget: usize) -> Option<Vec<TrackValidity>> {
    if budget == 0 || source.tracks.len().checked_mul(size_of::<TrackValidity>())? > budget.min(MAX_VALIDITY_BYTES) {
        return None;
    }
    // An ordinary document without send pan or mute lanes needs no index.
    if !source.tracks.iter().any(|t| t.automation.iter().any(|l| matches!(l.param, AutoParam::SendPan(_) | AutoParam::SendMute(_)))) {
        return None;
    }
    let mut tracks = Vec::new();
    tracks.try_reserve_exact(source.tracks.len()).ok()?;
    tracks.extend(source.tracks.iter().map(TrackValidity::prepare));
    Some(tracks)
}

impl PreparedSendSession {
    /// Construct on the publishing control thread. The index travels with its exact snapshot.
    pub fn owned(source: Arc<Session>) -> Self {
        Self::owned_with_budget(source, MAX_VALIDITY_BYTES)
    }

    pub fn owned_with_budget(source: Arc<Session>, bytes: usize) -> Self {
        let tracks = prepare_validity(&source, bytes);
        Self { source, tracks }
    }

    pub fn source(&self) -> &Session {
        &self.source
    }

    pub fn into_source(self) -> Arc<Session> {
        self.source
    }

    pub fn is_prepared(&self) -> bool {
        self.tracks.is_some()
    }
}

fn usable(points: &[AutomationPoint]) -> bool {
    !points.is_empty() && points.iter().all(|p| p.value.is_finite()) && points.windows(2).all(|p| p[0].at <= p[1].at)
}

/// A forward cursor rebuilt at each callback's absolute position. Like the existing mixer
/// readers, this deliberately ignores lane.enabled; global suspension/migration is separate.
/// Nonfinite or decreasing-time lanes fall back to the static control for the whole callback.
/// Finite values clamp to the control range; duplicate times deterministically use the last knot.
#[derive(Clone)]
pub(super) struct Reader<'a> {
    points: &'a [AutomationPoint],
    next: usize,
    mute: bool,
}

impl<'a> Reader<'a> {
    pub(super) fn for_send(t: &'a Track, param: fn(u8) -> AutoParam, slot: usize, pos: Samples) -> Option<Self> {
        Self::for_send_prepared(t, param, slot, pos, None)
    }

    pub(super) fn for_send_prepared(
        t: &'a Track,
        param: fn(u8) -> AutoParam,
        slot: usize,
        pos: Samples,
        validity: Option<&TrackValidity>,
    ) -> Option<Self> {
        if !t.mixer.automation_mode.reads() {
            return None;
        }
        let param = param(u8::try_from(slot).ok()?);
        let points = &t.lane(&param)?.points;
        if !validity.map_or_else(|| usable(points), |v| v.usable(&param)) {
            return None;
        }
        Some(Self { points, next: points.partition_point(|p| p.at <= pos), mute: matches!(param, AutoParam::SendMute(_)) })
    }

    /// Whether this mute lane lets any frame of `span`, as `clock` reads it, through. A clone does the reading, so this
    /// reader stays where it is.
    pub(super) fn opens(&self, clock: Clock, mut span: std::ops::Range<usize>) -> bool {
        let mut mute = self.clone();
        span.any(|i| mute.value(clock.at(i)) < 0.5)
    }

    pub(super) fn value(&mut self, pos: Samples) -> f32 {
        while self.points.get(self.next).is_some_and(|p| p.at <= pos) {
            self.next = self.next.saturating_add(1);
        }
        let Some(a) = self.points.get(self.next.saturating_sub(1)) else { return 0.0 };
        let lo = if self.mute { 0.0 } else { -1.0 };
        let av = a.value.clamp(lo, 1.0);
        if self.next == 0 || self.mute {
            return av;
        }
        let Some(b) = self.points.get(self.next) else { return av };
        // Valid timestamps may span i64::MIN..MAX. Widen before subtraction, and interpolate
        // bounded values in f64 so neither timestamp nor value arithmetic can overflow.
        let width = i128::from(b.at) - i128::from(a.at);
        if width <= 0 {
            return av;
        }
        let fraction = ((i128::from(pos) - i128::from(a.at)) as f64 / width as f64).clamp(0.0, 1.0);
        (f64::from(av) + (f64::from(b.value.clamp(lo, 1.0)) - f64::from(av)) * fraction) as f32
    }

    /// Whether a mute lane is on all through `range`. It holds each value up to the next point.
    pub(super) fn stays_muted(mut self, range: Range) -> bool {
        let points = self.points.iter().filter(|p| range.start < p.at && p.at < range.end);
        points.map(|p| p.value).chain([self.value(range.start)]).all(|value| value >= 0.5)
    }
}

/// Timeline position represented by a delayed source tap. Widen the entire expression before
/// clamping, so advancing a frame near MIN/MAX does not lose an earlier delay subtraction.
#[derive(Clone, Copy)]
pub(crate) struct Clock {
    position: Samples,
    age: u64,
    /// The first position it reads: see [`Self::not_before`].
    pub(crate) start: Samples,
    stopped: bool,
}

impl Clock {
    pub(super) fn new(position: Samples, age: u64) -> Self {
        Self { position, age, start: Samples::MIN, stopped: false }
    }

    /// Not before `start`, where the transport was last moved to: what a plugin still holds then is from elsewhere, not
    /// from the time before `start`.
    pub(crate) fn not_before(self, start: Samples) -> Self {
        Self { start, ..self }
    }

    /// At `position` for the whole block: the transport is stopped there, and what sounds is live.
    pub(crate) fn stopped(self) -> Self {
        Self { stopped: true, ..self }
    }

    /// The same sound `frames` later.
    pub(crate) fn delayed(self, frames: usize) -> Self {
        Self { age: self.age.saturating_add(u64::try_from(frames).unwrap_or(u64::MAX)), ..self }
    }

    /// How far behind the playhead the sound is.
    pub(crate) fn late(self) -> Samples {
        Samples::try_from(self.age).unwrap_or(Samples::MAX)
    }

    pub(crate) fn at(self, frame: usize) -> Samples {
        if self.stopped {
            return self.position;
        }
        let frame = i128::try_from(frame).unwrap_or(i128::MAX);
        let at = i128::from(self.position).saturating_add(frame).saturating_sub(i128::from(self.age));
        at.clamp(i128::from(self.start), i128::from(Samples::MAX)) as Samples
    }

    /// The frame that is at `position` ([`Self::at`]), or the first one after it. A stopped clock never gets there.
    pub(crate) fn frame(self, position: Samples) -> usize {
        if self.stopped {
            return usize::MAX;
        }
        let frame = i128::from(position.max(self.start)).saturating_add(i128::from(self.age)).saturating_sub(i128::from(self.position));
        usize::try_from(frame.max(0)).unwrap_or(usize::MAX)
    }
}

impl From<Samples> for Clock {
    fn from(position: Samples) -> Self {
        Self::new(position, 0)
    }
}

#[cfg(test)]
fn frame_position(pos: Samples, frame: usize) -> Samples {
    Clock::from(pos).at(frame)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn apply_mono_stereo(
    src: &[Vec<f32>],
    span: std::ops::Range<usize>,
    dst: &mut [Vec<f32>],
    gain: f32,
    law: PanLaw,
    pos: impl Into<Clock>,
    mut pan: Reader<'_>,
    mut mute: Option<Reader<'_>>,
) {
    let clock = pos.into();
    let Some(src) = src.first() else { return };
    for (i, sample) in src.iter().enumerate().take(span.end).skip(span.start) {
        let at = clock.at(i);
        if mute.as_mut().is_some_and(|m| m.value(at) >= 0.5) {
            continue;
        }
        let (left, right) = gains(pan.value(at), law);
        for (channel, factor) in [(0, left), (1, right)] {
            if let Some(out) = dst.get_mut(channel).and_then(|c| c.get_mut(i)) {
                *out += sample * gain * factor;
            }
        }
    }
}

/// Keep the existing static routing matrix (including mono folds and surround positions),
/// applying only the exact mute gate. Sparse taps are prepared on the stack once per block.
pub(super) fn apply_gated(
    src: &[Vec<f32>],
    span: std::ops::Range<usize>,
    dst: &mut [Vec<f32>],
    matrix: &Matrix,
    gain: f32,
    pos: impl Into<Clock>,
    mut mute: Reader<'_>,
) {
    let clock = pos.into();
    let mut taps = [[(0usize, 0.0f32); PANNED_CHANNELS]; PANNED_CHANNELS];
    let mut counts = [0usize; PANNED_CHANNELS];
    for (d, (taps, count)) in taps.iter_mut().zip(counts.iter_mut()).enumerate().take(dst.len()) {
        for (s, row) in matrix.iter().enumerate().take(src.len().min(PANNED_CHANNELS)) {
            let g = row.get(d).copied().unwrap_or(0.0);
            if g != 0.0
                && let Some(tap) = taps.get_mut(*count)
            {
                *tap = (s, g);
                *count += 1;
            }
        }
    }
    for i in span {
        if mute.value(clock.at(i)) >= 0.5 {
            continue;
        }
        for (d, channel) in dst.iter_mut().enumerate().take(PANNED_CHANNELS) {
            let Some(out) = channel.get_mut(i) else { continue };
            let mut acc = 0.0;
            for &(s, g) in taps.get(d).and_then(|t| counts.get(d).and_then(|n| t.get(..*n))).unwrap_or(&[]) {
                acc += src.get(s).and_then(|c| c.get(i)).copied().unwrap_or(0.0) * gain * g;
            }
            *out += acc;
        }
        for c in matrix.straight() {
            let (Some(from), Some(to)) = (src.get(c), dst.get_mut(c)) else { break };
            if let (Some(from), Some(to)) = (from.get(i), to.get_mut(i)) {
                *to += from * gain;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use soundcraft_model::{AutomationLane, ChannelFormat, Session, TrackKind};

    fn track(points: &[(i64, f32)], mute: bool) -> Track {
        let mut s = Session::default();
        let id = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let t = s.track_mut(id).unwrap();
        let mut lane = AutomationLane::new(if mute { AutoParam::SendMute(0) } else { AutoParam::SendPan(0) });
        lane.points = points.iter().map(|&(at, value)| AutomationPoint { at, value }).collect();
        t.automation.push(lane);
        t.clone()
    }
    #[test]
    fn wide_interpolation_does_not_overflow() {
        let t = track(&[(i64::MIN, -1.0), (i64::MAX, 1.0)], false);
        let mut r = Reader::for_send(&t, AutoParam::SendPan, 0, i64::MIN).unwrap();
        assert_eq!(r.value(i64::MIN), -1.0);
        assert!(r.value(0).abs() < 1e-7);
        assert_eq!(r.value(i64::MAX), 1.0);
        assert_eq!(frame_position(i64::MAX - 1, 3), i64::MAX);
    }
    #[test]
    fn endpoints_duplicates_and_finite_extremes_are_deterministic() {
        let t = track(&[(3, -f32::MAX), (3, 0.25), (7, f32::MAX)], false);
        let mut r = Reader::for_send(&t, AutoParam::SendPan, 0, 0).unwrap();
        assert_eq!(r.value(0), -1.0);
        assert_eq!(r.value(3), 0.25);
        assert_eq!(r.value(5), 0.625);
        assert_eq!(r.value(9), 1.0);
        let t = track(&[(i64::MIN, -f32::MAX), (i64::MAX, f32::MAX)], true);
        let mut r = Reader::for_send(&t, AutoParam::SendMute, 0, i64::MIN).unwrap();
        assert_eq!(r.value(0), 0.0);
        assert_eq!(r.value(i64::MAX), 1.0);
    }
    #[test]
    fn short_buffers_and_saturating_positions_do_not_panic() {
        let t = track(&[(i64::MIN, 0.0), (i64::MAX, 1.0)], true);
        let r = Reader::for_send(&t, AutoParam::SendMute, 0, i64::MAX - 1).unwrap();
        let mut dst = vec![vec![0.0; 1]];
        let mut matrix = Matrix::SILENT;
        matrix[0][0] = 1.0;
        apply_gated(&[vec![0.25; 2]], 0..4, &mut dst, &matrix, 1.0, i64::MAX - 1, r);
        assert_eq!(dst, vec![vec![0.25]]);
        let t = track(&[(i64::MIN, -1.0), (i64::MAX, 1.0)], false);
        let r = Reader::for_send(&t, AutoParam::SendPan, 0, i64::MAX - 1).unwrap();
        apply_mono_stereo(&[vec![0.25; 2]], 0..4, &mut [], 1.0, PanLaw::Minus3, i64::MAX - 1, r, None);
    }

    #[test]
    fn source_clock_clamps_after_the_composite_delay_expression() {
        assert_eq!(Clock::new(i64::MIN + 5, 10).at(8), i64::MIN + 3);
        assert_eq!(Clock::new(i64::MAX, 10).at(3), i64::MAX - 7);
        assert_eq!(Clock::new(i64::MAX, 10).at(20), i64::MAX);
        assert_eq!(Clock::new(-5, 10).at(3), -12);
        assert_eq!(Clock::new(i64::MAX, u64::MAX).at(0), i64::MIN);
        assert_eq!(Clock::new(i64::MIN, u64::MAX).at(0), i64::MIN);
    }

    #[test]
    fn delayed_reader_seed_and_gate_advancement_use_the_same_clock() {
        let t = track(&[(0, 0.0), (30, 1.0), (40, 0.0)], true);
        let clock = Clock::new(45, 25);
        let reader = Reader::for_send(&t, AutoParam::SendMute, 0, clock.at(0)).unwrap();
        let mut matrix = Matrix::SILENT;
        matrix[0][0] = 1.0;
        let mut destination = vec![vec![0.0; 25]];
        apply_gated(&[vec![0.25; 25]], 0..25, &mut destination, &matrix, 1.0, clock, reader);
        assert_eq!(destination[0], (0..25).map(|frame| if (10..20).contains(&frame) { 0.0 } else { 0.25 }).collect::<Vec<_>>());
    }

    #[test]
    fn the_gate_reaches_the_channels_past_the_panned_ones() {
        let t = track(&[(0, 0.0), (10, 1.0)], true);
        let clock = Clock::new(0, 0);
        let reader = Reader::for_send(&t, AutoParam::SendMute, 0, 0).unwrap();
        let mut out = vec![vec![0.0; 20]; 25];
        apply_gated(&vec![vec![0.25; 20]; 25], 0..20, &mut out, &crate::pan::identity_matrix(25), 1.0, clock, reader);
        for (c, channel) in out.iter().enumerate() {
            assert!(channel[..10].iter().all(|x| *x == 0.25) && channel[10..].iter().all(|x| *x == 0.0), "channel {}: {channel:?}", c + 1);
        }
    }
}
