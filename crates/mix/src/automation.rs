use super::pan::mono_instrument_pan;
use super::send_automation::Clock;
use super::{AutoParam, BusId, Range, Route, Samples, Session, TICKS_PER_QUARTER, Track, Transport, db_to_gain};
use soundcraft_dsp::MIN_DB;
use soundcraft_model::{AutomationLane, SurroundPan, TrackId};

pub(crate) fn transport_at(s: &Session, pos: Samples, playing: bool, recording: bool, cycle: Option<soundcraft_time::Range>) -> Transport {
    let sr = s.sample_rate;
    let ticks = Some(s.tempo.samples_to_ticks_f(pos, sr)).filter(|t| t.is_finite()).unwrap_or(0.0);
    let tick = ticks.floor() as i64;
    let meter = s.tempo.meter_at_tick(tick);
    let bar = s.tempo.bar_beat_at_tick(tick).bar;
    let q = TICKS_PER_QUARTER as f64;
    Transport {
        playing,
        recording,
        tempo: s.tempo.tempo_at_tick(tick),
        numerator: meter.numerator,
        denominator: meter.denominator,
        samples: pos,
        seconds: pos as f64 / sr.as_f64().max(1.0),
        quarters: ticks / q,
        bar_start: s.tempo.bar_start_tick(bar) as f64 / q,
        // A session file can number its first bar anything, up to the ends of the range.
        bar: bar.saturating_sub(1),
        cycle: cycle.filter(|r| r.end > r.start).map(|r| {
            let quarters = |at| Some(s.tempo.samples_to_ticks_f(at, sr) / q).filter(|t| t.is_finite()).unwrap_or(0.0);
            let seconds = |at| at as f64 / sr.as_f64().max(1.0);
            soundcraft_dsp::Cycle { quarters: (quarters(r.start), quarters(r.end)), seconds: (seconds(r.start), seconds(r.end)) }
        }),
    }
}

/// One term of a fader's level in dB: a fixed value, or an automation lane (with its default).
#[derive(Clone, Copy)]
pub(crate) enum Level<'a> {
    Fixed(f32),
    Lane(&'a AutomationLane, f32),
    /// A straight line in dB over the block, from `start` at its first frame to `end` at its frame `last`.
    Ramp {
        last: usize,
        start: f32,
        end: f32,
    },
}

impl Level<'_> {
    /// The level at the block's `frame`, which is at `pos`.
    fn at(&self, frame: usize, pos: Samples) -> f32 {
        match self {
            Level::Fixed(v) => *v,
            Level::Lane(l, default) => l.value_at(pos, *default),
            Level::Ramp { last, start, end } => {
                if frame == 0 {
                    *start
                } else if frame >= *last {
                    *end
                } else {
                    *start + (*end - *start) * (frame as f64 / *last as f64) as f32
                }
            }
        }
    }

    /// The first frame after `pos` where the level may stop being linear in time: the lane's next
    /// breakpoint. The lane holds its first value up to its first breakpoint's frame, and reads that
    /// value there even when a second breakpoint shares the timestamp, so the frame after the first
    /// breakpoint also starts a new stretch.
    fn next_point(&self, pos: Samples) -> Option<Samples> {
        match self {
            Level::Fixed(_) | Level::Ramp { .. } => None,
            Level::Lane(l, _) => {
                let first = l.points.first()?;
                if pos <= first.at {
                    // Nothing follows the last frame there is.
                    return first.at.checked_add(1);
                }
                l.points.get(l.points.partition_point(|p| p.at <= pos)).map(|p| p.at)
            }
        }
    }

    /// The level that holds from `pos` on until somebody moves it: that of a fader, or of a lane past its last point.
    fn held(&self, pos: Samples) -> Option<f32> {
        match self {
            Level::Fixed(db) => Some(*db),
            Level::Lane(l, _) => l.points.last().filter(|p| p.at <= pos).map(|p| p.value),
            Level::Ramp { .. } => None,
        }
    }
}

/// What the faders that act on a strip, its own and its VCA master's, left its level at when a block ended.
#[derive(Clone, Copy)]
pub(crate) struct FaderEnd {
    /// The level of each in dB. `None` where automation still moved it.
    set: [Option<f32>; 2],
    /// The level of both together on the frame after the block, had nobody moved them.
    next: f32,
}

/// What goes on top of `faders` in the block of `frames` that `clock` reads. When a static fader moved since the
/// previous block (a fader drag during playback), or the level that a lane ends on (a drag that is written as
/// automation), the level doesn't step at the block boundary: it goes on from what the faders stood at before the move,
/// or from where the lane would have gone on before its rest was cut off by a drag, linearly in dB, and is back at the
/// faders at the end of this one. A fresh strip (every offline bounce) has no previous level and renders as before.
pub(crate) fn fader_ramp(before: &mut Option<FaderEnd>, faders: [Level<'_>; 2], clock: Clock, frames: usize) -> Level<'static> {
    // An empty block renders nothing, so it must not consume a pending ramp.
    let Some(last) = frames.checked_sub(1) else { return Level::Fixed(0.0) };
    let db = |frame: usize| faders.iter().map(|l| l.at(frame, clock.at(frame))).sum::<f32>();
    let set = faders.map(|l| l.held(clock.at(0)));
    let Some(end) = before.replace(FaderEnd { set, next: db(frames) }) else { return Level::Fixed(0.0) };
    let moved = end.set.iter().zip(&set).any(|(was, is)| is.is_some() && was != is);
    // 0 where a lane has only come to its last point.
    let start = end.next - db(0);
    // A one-frame block has no room for a ramp, so the new level applies at once.
    if moved && start != 0.0 && last > 0 && start.is_finite() { Level::Ramp { last, start, end: 0.0 } } else { Level::Fixed(0.0) }
}

/// A track's volume: its automation lane when the mode reads it, else the fader.
pub(crate) fn volume_level(t: &Track) -> Level<'_> {
    if t.mixer.automation_mode.reads()
        && t.mixer.automation_mode != soundcraft_model::AutomationMode::Write
        && let Some(l) = t.lane(&AutoParam::Volume)
        && !l.points.is_empty()
    {
        return Level::Lane(l, t.mixer.volume_db);
    }
    Level::Fixed(t.mixer.volume_db)
}

/// A track's trim automation: an offset on top of its volume.
pub(crate) fn trim_level(t: &Track) -> Level<'_> {
    t.automation
        .iter()
        .find(|l| matches!(&l.param, AutoParam::Plugin { slot: u8::MAX, param } if param == "trim"))
        .filter(|l| !l.points.is_empty())
        .map_or(Level::Fixed(0.0), |l| Level::Lane(l, 0.0))
}

/// Whether the sum of `levels` is above silence anywhere in `range`. Lanes are linear between their
/// points and flat outside them, so the sum is highest at a point of one of them or an end of the range.
pub(crate) fn ever_opens(levels: &[Level<'_>], range: Range) -> bool {
    let points = levels.iter().flat_map(|l| if let Level::Lane(l, _) = l { l.points.as_slice() } else { &[] });
    let open = |at: Samples| soundcraft_dsp::db_to_gain(levels.iter().map(|l| l.at(0, at)).sum()) > 0.0;
    let last = range.end.saturating_sub(1).max(range.start);
    open(range.start) || open(last) || points.map(|p| p.at).filter(|at| range.start < *at && *at < last).any(open)
}

/// Calls `f(i, j, d0, d1)` for each stretch `i..=j` of the block that `clock` reads over which the sum of
/// `levels` is linear in dB, with its values at `i` and `j`. Lanes are linear between breakpoints,
/// so a stretch ends at the frame before the next breakpoint (see [`Level::next_point`]), or at the
/// block's last frame. The breakpoint's frame starts the next stretch: two breakpoints at one
/// timestamp make the lane jump there, and the frames before it hold the earlier value instead of
/// ramping to the later one. That holds at the lane's first timestamp too. Only the frames in
/// `span` are visited.
fn for_each_segment(levels: &[Level<'_>], clock: Clock, span: std::ops::Range<usize>, mut f: impl FnMut(usize, usize, f32, f32)) {
    let db = |i: usize| levels.iter().map(|l| l.at(i, clock.at(i))).sum::<f32>();
    let frames = span.end;
    let last = frames.saturating_sub(1);
    // Up to this frame the clock stands still.
    let start = clock.frame(Samples::MIN);
    let mut i = span.start;
    while i < frames {
        let next = if i < start { Some(start) } else { levels.iter().filter_map(|l| l.next_point(clock.at(i))).min().map(|k| clock.frame(k)) };
        let j = next.map_or(last, |next| next.saturating_sub(1).clamp(i, last));
        f(i, j, db(i), db(j));
        i = j + 1;
    }
}

/// Multiplies `x` by a gain that goes from `d0` dB at its first sample to `d1` dB at its last,
/// linearly in dB, capped at `max_db` and silent at or below [`MIN_DB`] (or NaN), as `db_to_gain`
/// would give it sample by sample. Linear in dB is geometric in gain, so the ramp steps by one ratio
/// instead of converting every sample; the ends are converted exactly.
pub(crate) fn scale(x: &mut [f32], d0: f32, d1: f32, max_db: f32) {
    let Some(n) = x.len().checked_sub(1) else { return };
    // Match db_to_gain's ceiling even when the caller requests no fader cap.
    let max_db = max_db.min(200.0);
    if d0.is_nan() || d1.is_nan() {
        x.fill(0.0);
        return;
    }
    if d0 == d1 || n == 0 {
        let g = gain(d0, max_db);
        x.iter_mut().for_each(|v| *v *= g);
        return;
    }
    // Extreme finite trim values can underflow or overflow the geometric recurrence.
    // Convert those rare ramps directly so an inaudible prefix can recover normally.
    if !(-1000.0..=1000.0).contains(&d0) || !(-1000.0..=1000.0).contains(&d1) {
        for (i, v) in x.iter_mut().enumerate() {
            let t = i as f64 / n as f64;
            let db = if i == 0 {
                f64::from(d0)
            } else if i == n {
                f64::from(d1)
            } else {
                f64::from(d0) * (1.0 - t) + f64::from(d1) * t
            };
            *v *= gain(db as f32, max_db);
        }
        return;
    }
    let step = (f64::from(d1) - f64::from(d0)) / n as f64;
    let ratio = 10f64.powf(step / 20.0);
    let (floor, cap) = (f64::from(MIN_DB), f64::from(max_db));
    let gcap = f64::from(db_to_gain(max_db));
    let (mut d, mut g) = (f64::from(d0), 10f64.powf(f64::from(d0) / 20.0));
    if let Some((first, rest)) = x.split_first_mut() {
        *first *= gain(d0, max_db);
        if let Some((last, mid)) = rest.split_last_mut() {
            for v in mid {
                d += step;
                g *= ratio;
                let gd = if d.is_nan() || d <= floor {
                    0.0
                } else if d >= cap {
                    gcap
                } else {
                    g
                };
                *v *= gd as f32;
            }
            *last *= gain(d1, max_db);
        }
    }
}

/// The gain of `db`, at most `max_db`.
fn gain(db: f32, max_db: f32) -> f32 {
    if db.is_nan() { 0.0 } else { db_to_gain(db.min(max_db)) }
}

/// Fader gain over the block that `clock` reads, at every frame: multiplies `buf`'s channels by the
/// gain of the sum of `levels` (dB, at most `max_db`).
pub(crate) fn apply_gain(levels: &[Level<'_>], clock: Clock, frames: usize, max_db: f32, buf: &mut [Vec<f32>]) {
    apply_gain_span(levels, clock, 0..frames, max_db, buf);
}

/// [`apply_gain`] over the frames in `span` only.
pub(crate) fn apply_gain_span(levels: &[Level<'_>], clock: Clock, span: std::ops::Range<usize>, max_db: f32, buf: &mut [Vec<f32>]) {
    if levels.is_empty() {
        return;
    }
    for_each_segment(levels, clock, span, |i, j, d0, d1| {
        for c in buf.iter_mut() {
            if let Some(x) = c.get_mut(i..=j) {
                scale(x, d0, d1, max_db);
            }
        }
    });
}

/// [`apply_gain_span`] from `src` into `dst`.
pub(crate) fn copy_with_gain(levels: &[Level<'_>], clock: Clock, span: std::ops::Range<usize>, max_db: f32, src: &[Vec<f32>], dst: &mut [Vec<f32>]) {
    for_each_segment(levels, clock, span, |i, j, d0, d1| {
        for (d, s) in dst.iter_mut().zip(src) {
            if let (Some(d), Some(s)) = (d.get_mut(i..=j), s.get(i..=j)) {
                d.copy_from_slice(s);
                scale(d, d0, d1, max_db);
            }
        }
    });
}

fn pan_at(t: &Track, idx: usize, pos: Samples) -> f32 {
    let base = t.mixer.pan.get(idx).copied().unwrap_or(if idx == 0 { 0.0 } else { 1.0 });
    if t.mixer.automation_mode.reads()
        && let Some(l) = t.lane(&AutoParam::Pan(u8::try_from(idx).unwrap_or(0)))
        && !l.points.is_empty()
    {
        return l.value_at(pos, base);
    }
    base
}

/// Where the two channels of the track's strip go at `pos`.
pub(crate) fn pan_pair(t: &Track, guide: Option<&Track>, strip_channels: usize, pos: Samples) -> [f32; 2] {
    let shift = guide.map_or(0.0, |g| guide_shift(g, pos)[0]);
    let moved = |pan: f32| if shift == 0.0 { pan } else { (pan + shift).clamp(-1.0, 1.0) };
    let pan = moved(pan_at(t, 0, pos));
    if strip_channels == 2 && t.channels() == 1 {
        return mono_instrument_pan(pan);
    }
    [pan, moved(pan_at(t, 1, pos))]
}

/// How far pan guide `guide` takes the tracks that follow it at `pos`: to the right, to the front and up.
pub fn guide_shift(guide: &Track, pos: Samples) -> [f32; 3] {
    if let Some(sp) = &guide.mixer.surround {
        return [sp.x, sp.y - 1.0, sp.z];
    }
    let first = pan_at(guide, 0, pos);
    let x = if guide.mixer.pan.len() < 2 { first } else { (first + pan_at(guide, 1, pos)) * 0.5 };
    [x, 0.0, 0.0]
}

/// The surround panner of `t` where its pan guide has it at `pos`.
pub(crate) fn guided_surround(t: &Track, guide: Option<&Track>, pos: Samples) -> Option<SurroundPan> {
    let own = t.mixer.surround?;
    let Some(guide) = guide else { return Some(own) };
    let [x, y, z] = guide_shift(guide, pos);
    Some(SurroundPan { x: (own.x + x).clamp(-1.0, 1.0), y: (own.y + y).clamp(-1.0, 1.0), z: (own.z + z).clamp(0.0, 1.0), ..own })
}

/// The [`EditState`](soundcraft_model::EditState) value with the track whose pan `track` follows.
pub fn pan_guide_key(track: TrackId) -> String {
    format!("pan_guide.{}", track.0)
}

/// The track whose pan `t` follows, added to its own. One step only: what that one follows itself doesn't count.
pub fn pan_guide<'a>(s: &'a Session, t: &Track) -> Option<&'a Track> {
    let key = crate::clips::Key::new(format_args!("pan_guide.{}", t.id.0))?;
    let guide = *s.edit.values.get(key.as_str())?;
    s.tracks.iter().find(|g| g.id.0 as f64 == guide && g.id != t.id && !g.inactive && crate::has_pan_and_sends(g.kind))
}

/// Pan automation is read on a grid of [`PAN_STEP`] timeline samples rather than once per block,
/// so playback (callback-sized blocks) and bounces (1024-frame blocks) pan identically.
const PAN_STEP: Samples = 64;

/// The position to read the pan at for the frames from `start` of the block that `clock` reads, and the end
/// of the frames that share it. Without pan automation the whole block shares one pan.
pub(crate) fn pan_segment(t: &Track, guide: Option<&Track>, clock: Clock, start: usize, frames: usize) -> (Samples, usize) {
    let moves =
        |t: &Track| t.mixer.automation_mode.reads() && t.automation.iter().any(|l| matches!(l.param, AutoParam::Pan(_)) && !l.points.is_empty());
    let automated = moves(t) || guide.is_some_and(moves);
    let here = clock.at(start);
    if !automated {
        return (here, frames);
    }
    // Up to this frame the clock stands still, so all of them share the pan.
    let still = clock.frame(Samples::MIN);
    if start < still {
        return (here, still.min(frames));
    }
    let at = here.div_euclid(PAN_STEP).saturating_mul(PAN_STEP);
    let left = usize::try_from(at.saturating_add(PAN_STEP).saturating_sub(here)).unwrap_or(1).max(1);
    // Playback need not start on the grid.
    (at.max(clock.start), start.saturating_add(left).min(frames))
}

/// What a send to a bus has in a block, and what it left its level at when the block ended.
#[derive(Clone, Copy)]
pub(crate) struct SendEnd {
    bus: BusId,
    /// The level in dB of its fader, or of its automation past the last point, where a ride that is being written has it.
    /// `None` where automation still moves it.
    set: Option<f32>,
    /// The level on the frame after the block, had nobody moved it.
    next: f32,
}

/// The [`SendEnd`] of the send in slot `i` for the block of `frames` that `clock` reads, if it goes to a bus.
pub(crate) fn send_fader(t: &Track, i: usize, clock: Clock, frames: usize) -> Option<SendEnd> {
    let send = t.mixer.sends.get(i)?.as_ref()?;
    let Route::Bus(bus) = send.target else { return None };
    let level = send_lane(t, i).map_or(Level::Fixed(send.level_db), |lane| Level::Lane(lane, send.level_db));
    let at = |frame: usize| send_level(t, i, send.level_db, clock.at(frame));
    Some(SendEnd { bus, set: level.held(clock.at(0)).map(|_| at(0)), next: at(frames) })
}

/// What goes on top of the level of a send whose fader moved to `now` since the previous block, which it ended at `before`
/// ([`send_fader`]): as on a track ([`fader_ramp`]), the level goes from there to the new one over this block. A send that
/// wasn't in its slot then, or that went to another bus, starts at its own level.
pub(crate) fn send_ramp(before: &mut Option<SendEnd>, now: Option<SendEnd>, frames: usize) -> Option<Level<'static>> {
    // An empty block renders nothing, so it must not consume a pending ramp.
    let last = frames.checked_sub(1)?;
    let (was, now) = std::mem::replace(before, now).zip(now)?;
    let start = was.next - now.set?;
    // A one-frame block has no room for a ramp, so the new level applies at once.
    (was.bus == now.bus && start != 0.0 && start.is_finite() && last > 0).then_some(Level::Ramp { last, start, end: 0.0 })
}

/// The gain of a send for the frames `span` of the block that `clock` reads. A level that moves within them, by automation or
/// by the `ramp` of its fader, comes along instead, for [`with_level`]: the gain is 1 then.
pub(crate) fn send_gain<'a>(
    t: &'a Track,
    i: usize,
    base: f32,
    ramp: Option<Level<'a>>,
    clock: Clock,
    span: std::ops::Range<usize>,
) -> (f32, Option<[Level<'a>; 2]>) {
    let first = span.start;
    let held = send_level(t, i, base, clock.at(first));
    let moving = ramp.map(|ramp| [Level::Fixed(held), ramp]).or_else(|| Some([send_level_ramp(t, i, clock, span)?, Level::Fixed(0.0)]));
    if moving.is_some() { (1.0, moving) } else { (db_to_gain(held), None) }
}

/// What a send taps, with a level that moves within the frames `span` on a copy of them in `buf`.
pub(crate) fn with_level<'a>(
    level: Option<[Level<'_>; 2]>,
    clock: Clock,
    span: std::ops::Range<usize>,
    tap: &'a [Vec<f32>],
    buf: &'a mut [Vec<f32>],
) -> &'a [Vec<f32>] {
    let Some(level) = level else { return tap };
    copy_with_gain(&level, clock, span, crate::SEND_LEVEL_MAX_DB, tap, buf);
    buf.get(..tap.len()).unwrap_or_default()
}

/// The automation that sets the level of the send in slot `i`, when the track reads it and there is some.
fn send_lane(t: &Track, i: usize) -> Option<&AutomationLane> {
    t.lane(&AutoParam::SendLevel(u8::try_from(i).unwrap_or(0))).filter(|lane| t.mixer.automation_mode.reads() && !lane.points.is_empty())
}

/// The automation of a send's level, when it moves within the frames `span` of the block that `clock` reads. Otherwise
/// [`send_level`] holds for all of them.
fn send_level_ramp(t: &Track, i: usize, clock: Clock, span: std::ops::Range<usize>) -> Option<Level<'_>> {
    let lane = send_lane(t, i)?;
    let level = Level::Lane(lane, 0.0);
    let (first, last) = (clock.at(span.start), clock.at(span.end.saturating_sub(1).max(span.start)));
    let (from, to) = (lane.points.partition_point(|p| p.at <= first), lane.points.partition_point(|p| p.at <= last));
    // The level as [`send_level`] holds it: a lane below the silent floor or above the fader's top
    // is one gain, wherever it goes there.
    let held_at = |db: f32| db.clamp(soundcraft_dsp::MIN_DB, crate::SEND_LEVEL_MAX_DB);
    let start = held_at(level.at(0, first));
    // A recorded fader leaves many breakpoints on one value.
    let held = lane.points.get(from..to).unwrap_or_default().iter().all(|p| held_at(p.value) == start);
    (!held || held_at(level.at(0, last)) != start).then_some(level)
}

pub(crate) fn send_level(t: &Track, i: usize, base: f32, pos: Samples) -> f32 {
    send_lane(t, i).map_or(base, |l| l.value_at(pos, base).clamp(soundcraft_dsp::MIN_DB, crate::SEND_LEVEL_MAX_DB))
}
