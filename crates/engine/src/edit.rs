//! Editing algorithms on playlists, independent of the command layer.
//!
//! Model rules: clips on a playlist are sorted and do not overlap, except where two clips
//! overlap exactly over a crossfade (the earlier clip fades out while the later fades in).
//! Placing a clip overwrites whatever is under it (like the incumbent's Slip mode); Shuffle
//! mode also ripples later clips.

use soundcraft_midi::Sequence;
use soundcraft_model::{
    AutoParam, AutomationLane, AutomationPoint, Clip, ClipContent, ClipId, Fade, FadeShape, Session, SourceId, Track, TrackId, TrackKind,
};
use soundcraft_time::{MAX_POSITION, Range, SampleRate, Samples, TICKS_PER_QUARTER, TempoMap};
use std::collections::{BTreeMap, HashMap, HashSet};

/// Edit-state flag: the Edit cursor and selections snap to the grid in Shuffle, Slip and Spot.
pub const SNAP_TO_GRID: &str = "edit.snap_to_grid";
/// Edit-state flag: Shuffle mode can't be chosen.
pub const SHUFFLE_LOCK: &str = "edit.shuffle_lock";
/// Edit-state flag: the Grid mode last used was Relative, so choosing Grid again picks it.
pub const RELATIVE_GRID: &str = "edit.relative_grid";

/// Context needed to split MIDI clips in musical time.
#[derive(Clone, Copy)]
pub struct TimeCtx<'a> {
    pub tempo: &'a TempoMap,
    pub sr: SampleRate,
}

impl<'a> TimeCtx<'a> {
    pub fn of(s: &'a Session) -> Self {
        TimeCtx { tempo: &s.tempo, sr: s.sample_rate }
    }
    fn ticks(&self, s: Samples) -> i64 {
        self.tempo.samples_to_ticks(s, self.sr)
    }
    /// The sample at `ticks`, which may lie between two ticks.
    fn sample_at(&self, ticks: f64) -> Samples {
        let tick = ticks.floor();
        let [from, to] = [tick, tick + 1.0].map(|t| self.tempo.tick_to_samples(t as i64, self.sr));
        from.saturating_add(((ticks - tick) * to.saturating_sub(from) as f64).round() as Samples)
    }
}

/// Where a clip lies in musical time: its start and end, counted from a point of the caller's, and its length, in ticks.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TickSpan {
    start: f64,
    end: f64,
    length: f64,
}

impl TickSpan {
    /// The place of a clip that covers `range`, counted from `origin`.
    pub fn of(s: &Session, range: Range, origin: Samples) -> TickSpan {
        TickSpan::from(TimeCtx::of(s), range, origin)
    }

    /// [`Self::of`] at the tempos of `t`.
    fn from(t: TimeCtx<'_>, range: Range, origin: Samples) -> TickSpan {
        let from_origin = |at| ticks_between(t, origin, at);
        TickSpan { start: from_origin(range.start), end: from_origin(range.end), length: ticks_between(t, range.start, range.end) }
    }

    /// The place of `range` at the tempos of `t`, counted from its start.
    pub(crate) fn between(t: TimeCtx<'_>, range: Range) -> TickSpan {
        TickSpan::from(t, range, range.start)
    }

    /// How long it is in samples from `at` on, or `length` where that is the same but for a sample of rounding.
    pub fn length_at(self, s: &Session, at: Samples, length: Samples) -> Samples {
        let t = TimeCtx::of(s);
        let new = t.sample_at(t.tempo.samples_to_ticks_f(at, t.sr) + self.length).min(MAX_POSITION).saturating_sub(at);
        if new.abs_diff(length) <= 1 { length } else { new }
    }

    /// Fits MIDI clip `c`, already moved in samples, to the tempo where it is now. Its notes are timed in ticks, so it
    /// keeps its length in ticks: at a slower tempo its last notes would lie past its end otherwise, and not play. On a
    /// track with a ticks timebase it also keeps its distance from `origin` in ticks, so clips that move together stay
    /// on their bars. Clips of audio and video, and MIDI where the tempo is the same, stay as they are.
    pub fn fit(self, s: &Session, track: TrackId, c: &mut Clip, origin: Samples) {
        if !matches!(c.content, ClipContent::Midi { .. }) {
            return;
        }
        let on_bars = s.track(track).is_some_and(|t| t.ticks_timebase);
        let there = self.land(TimeCtx::of(s), on_bars, c.range(), origin);
        c.start = there.start;
        if there.len() != c.length {
            c.length = there.len();
            // Outside the shorter clip it marks nothing any more, as after a trim.
            if c.sync_point >= c.length {
                c.sync_point = 0;
            }
            c.clamp_fades();
        }
    }

    /// Where [`Self::fit`] puts a MIDI clip that is at `moved` by now, on a track that counts in bars and beats
    /// (`on_bars`) or in samples.
    fn land(self, t: TimeCtx<'_>, on_bars: bool, moved: Range, origin: Samples) -> Range {
        let ticks = |at| t.tempo.samples_to_ticks_f(at, t.sr);
        // Not for a sample of rounding.
        let unless_same = |new: Samples, old: Samples| if new.abs_diff(old) <= 1 { old } else { new };
        // Both edges are placed the same way, so clips that touched each other still do.
        let (start, end) = if on_bars {
            (unless_same(t.sample_at(ticks(origin) + self.start), moved.start), ticks(origin) + self.end)
        } else {
            (moved.start, ticks(moved.start) + self.length)
        };
        let end = unless_same(t.sample_at(end), moved.end).min(MAX_POSITION);
        Range::new(start, start.saturating_add(end.saturating_sub(start).max(1)))
    }
}

/// The ticks from `from` to `at`, as a whole number when `at` is within a sample of one. The end of a clip that lands at a
/// faster tempo is rounded to a sample, which at a slower tempo is more than a sample: counted back from the rounded end, the
/// clip would come back longer, and cut the one that touched it. Edges are kept on whole ticks, so moving a clip there and
/// back gives the same clip.
fn ticks_between(t: TimeCtx<'_>, from: Samples, at: Samples) -> f64 {
    let ticks = |at| t.tempo.samples_to_ticks_f(at, t.sr);
    let exact = ticks(at) - ticks(from);
    let whole = exact.round();
    let samples_per_tick = at.saturating_sub(from) as f64 / exact;
    if whole != 0.0 && (exact - whole).abs() * samples_per_tick <= 1.0 { whole } else { exact }
}

/// A clip of several that move together, as [`landing`] needs it: its range, whether it is MIDI and whether the track it
/// goes to counts in bars and beats.
#[derive(Clone, Copy, Debug)]
pub struct Moving {
    pub range: Range,
    pub midi: bool,
    pub on_bars: bool,
}

/// Where a clip lands when the clips it moves with go `delta` further. The one that starts at `origin` lands exactly
/// there; MIDI clips fit the tempo and keep their distance from that one, as [`TickSpan::fit`] says.
pub fn landing(t: TimeCtx<'_>, c: Moving, origin: Samples, delta: Samples) -> Range {
    let moved = shifted(c.range, delta);
    if !c.midi || delta == 0 {
        return moved;
    }
    TickSpan::from(t, c.range, origin).land(t, c.on_bars, moved, origin.saturating_add(delta))
}

/// `delta` limited so that none of the `clips` lands before 0 (see [`landing`]). A `delta` of 0 changes no time.
pub fn limited_together(t: TimeCtx<'_>, clips: &[Moving], origin: Samples, delta: Samples) -> Samples {
    if delta == 0 {
        return 0;
    }
    let ticks = |at| t.tempo.samples_to_ticks_f(at, t.sr);
    let least = |c: &Moving| {
        if !c.midi || !c.on_bars {
            return c.range.start.saturating_neg();
        }
        let mut delta = t.sample_at(ticks(origin) - ticks(c.range.start)).saturating_sub(origin);
        // Rounding can leave it a few samples before 0.
        for _ in 0..16 {
            let short = landing(t, *c, origin, delta).start.saturating_neg();
            if short <= 0 {
                break;
            }
            delta = delta.saturating_add(short);
        }
        delta
    };
    clips.iter().map(least).fold(delta, Samples::max)
}

/// The start of clip `anchor`, or of the first of the clips `ids` that can move, and `delta` as [`limited_together`]
/// limits it for them.
pub fn limited_move(s: &Session, ids: &[ClipId], delta: Samples, dest: &[(TrackId, TrackId)], anchor: Option<ClipId>) -> (Samples, Samples) {
    let ids: HashSet<ClipId> = ids.iter().copied().collect();
    let mut clips = Vec::new();
    for t in &s.tracks {
        let on_bars = s.track(lands(dest, t.id)).is_some_and(|t| t.ticks_timebase);
        let moving = t.clips().iter().filter(|c| ids.contains(&c.id) && !locked(c));
        clips.extend(moving.map(|c| Moving { range: c.range(), midi: matches!(c.content, ClipContent::Midi { .. }), on_bars }));
    }
    let first = clips.iter().map(|c| c.range.start).min().unwrap_or(0);
    let origin = anchor.and_then(|id| s.find_clip(id)).map_or(first, |(_, c)| c.start);
    (origin, limited_together(TimeCtx::of(s), &clips, origin, delta))
}

/// The time `at` in samples at `from` Hz, in samples at `to` Hz, rounded as the length of converted audio is.
fn at_rate(at: Samples, from: u32, to: u32) -> Samples {
    let there = soundcraft_dsp::offline::converted_len(at.unsigned_abs(), from, to);
    Samples::try_from(there).unwrap_or(MAX_POSITION).min(MAX_POSITION) * at.signum()
}

/// [`at_rate`] for the points of a curve, `at` being the time of one. Two that fall on one sample at a lower rate, as the
/// two of a step can, stay a sample apart. A denser curve loses points, so that none is further than that from its place.
pub(crate) fn curve_at_rate<T>(points: &mut Vec<T>, at: impl Fn(&mut T) -> &mut Samples, from: u32, to: u32) {
    if from != to {
        place_points(points, at, |t| at_rate(t, from, to));
    }
}

/// Moves each point of a curve to `place` of its time, as [`curve_at_rate`] describes.
fn place_points<T>(points: &mut Vec<T>, at: impl Fn(&mut T) -> &mut Samples, place: impl Fn(Samples) -> Samples) {
    // Whether the last point so far is a sample after its place.
    let mut late = false;
    for mut point in std::mem::take(points) {
        let place = place(*at(&mut point));
        let taken = |points: &mut Vec<T>| points.last_mut().is_some_and(|last| *at(last) >= place);
        if late && taken(points) {
            points.pop();
        }
        late = taken(points);
        *at(&mut point) = place.saturating_add(Samples::from(late)).min(MAX_POSITION);
        points.push(point);
    }
}

/// Moves what is set on a place in the sound of a clip, its clip gain points and sync point, to its new `place`: for an
/// audio clip whose speed changed. Neither is cut to the clip's length, so one that lands past the end can come back.
/// A sync point at 0 is one nobody set, so it stays there, and one that is set never moves to 0.
pub(crate) fn move_marks(c: &mut Clip, place: impl Fn(Samples) -> Samples) {
    place_points(&mut c.gain_env, |(at, _)| at, &place);
    if c.sync_point > 0 {
        c.sync_point = place(c.sync_point).clamp(1, MAX_POSITION);
    }
}

/// Moves the points of a curve with the notes under them, `at` being the time of one from the start of the notes: those
/// started at `old` at the tempos of `from`, and start at `new` at the tempos of `to`. Each point keeps its distance from
/// there in ticks, as [`TickSpan::fit`] does for a clip. Where the tempo is the same they stay as they are.
pub(crate) fn curve_with_notes<T>(
    points: &mut Vec<T>,
    at: impl Fn(&mut T) -> &mut Samples,
    (from, old): (TimeCtx<'_>, Samples),
    (to, new): (TimeCtx<'_>, Samples),
) {
    place_points(points, at, note_place((from, old), (to, new)));
}

/// Where a point goes that is `p` from the start of notes started at `old` at the tempos of `from`, once they start at
/// `new` at the tempos of `to` (see [`curve_with_notes`]).
fn note_place((from, old): (TimeCtx<'_>, Samples), (to, new): (TimeCtx<'_>, Samples)) -> impl Fn(Samples) -> Samples {
    let shift = to.tempo.samples_to_ticks_f(new, to.sr) - from.tempo.samples_to_ticks_f(old, from.sr);
    move |p| {
        let there = to.sample_at(from.tempo.samples_to_ticks_f(old.saturating_add(p), from.sr) + shift).saturating_sub(new);
        // Not for a sample of rounding, as in `TickSpan::fit`.
        if there.abs_diff(p) <= 1 { p } else { there }
    }
}

/// The ticks at which `tempo` changes, between `lo` and `hi`.
fn tempo_changes(tempo: &TempoMap, lo: f64, hi: f64) -> impl Iterator<Item = f64> {
    let events = tempo.tempos();
    let first = events.partition_point(|e| (e.tick as f64) <= lo);
    events.get(first..).unwrap_or_default().iter().map(|e| e.tick as f64).take_while(move |tick| *tick < hi).filter(|tick| *tick > 0.0)
}

/// `curve` of lane `param`, timed from the start of notes (see [`curve_with_notes`]), with a point added wherever the pace of
/// time changes between two of its points: at a tempo change before the move, and at the time that is one after it. Linear
/// in samples, a ramp over such a place would give the notes in the middle other values than they had. Each added point has
/// the value the curve has there, so [`curve_with_notes`] can then move the points with the notes. Nothing is added where
/// the notes keep their time, or for a lane that steps.
pub(crate) fn with_tempo_points(
    curve: &[AutomationPoint],
    param: &AutoParam,
    (from, old): (TimeCtx<'_>, Samples),
    (to, new): (TimeCtx<'_>, Samples),
) -> Vec<AutomationPoint> {
    if curve.len() < 2 || matches!(param, AutoParam::Mute | AutoParam::SendMute(_)) {
        return curve.to_vec();
    }
    let ticks = |at| from.tempo.samples_to_ticks_f(at, from.sr);
    let shift = to.tempo.samples_to_ticks_f(new, to.sr) - ticks(old);
    let place = note_place((from, old), (to, new));
    let mut lane = AutomationLane::new(param.clone());
    lane.points = curve.to_vec();
    let (_, _, def) = param.range();
    let mut out = Vec::with_capacity(curve.len());
    for pair in curve.windows(2) {
        let [a, b] = [pair[0], pair[1]];
        out.push(a);
        if b.at <= a.at {
            continue;
        }
        let [lo, hi] = [a.at, b.at].map(|p| ticks(old.saturating_add(p)));
        // Where the tempo changes, as the notes see it before the move and, from where they are after it, then.
        let there = tempo_changes(to.tempo, lo + shift, hi + shift).map(|tick| tick - shift);
        let mut cuts: Vec<Samples> = tempo_changes(from.tempo, lo, hi).chain(there).map(|tick| from.sample_at(tick).saturating_sub(old)).collect();
        cuts.retain(|p| *p > a.at && *p < b.at);
        cuts.sort_unstable();
        cuts.dedup();
        if [a.at, b.at].iter().chain(&cuts).all(|p| place(*p) == *p) {
            continue;
        }
        out.extend(cuts.into_iter().map(|at| AutomationPoint { at, value: lane.value_at(at, def) }));
    }
    out.extend(curve.last().copied());
    out
}

/// [`curve_with_notes`] for a whole curve of `param` over a MIDI clip ([`curve_over`]), which is as long as `new` afterwards.
pub(crate) fn curve_for_clip(
    s: &Session,
    param: &AutoParam,
    curve: &[AutomationPoint],
    from: (TimeCtx<'_>, Samples),
    new: Range,
) -> Vec<AutomationPoint> {
    let mut out = with_tempo_points(curve, param, from, (TimeCtx::of(s), new.start));
    curve_with_notes(&mut out, |p| &mut p.at, from, (TimeCtx::of(s), new.start));
    let last = new.len().saturating_sub(1).max(0);
    let end = out.last().map(|p| p.value);
    out.retain(|p| p.at < last);
    out.extend(end.map(|value| AutomationPoint { at: last, value }));
    out
}

/// The place in `to` of the bar and beat that is at `at` in `from`, wherever between two ticks it is. What is on the sample
/// of a tick there is on the sample of that tick here: a sample off a bar line is several at a slower tempo.
fn at_same_beat(at: Samples, from: TimeCtx<'_>, to: TimeCtx<'_>) -> Samples {
    let whole = from.ticks(at);
    if from.tempo.tick_to_samples(whole, from.sr) == at {
        return to.tempo.tick_to_samples(whole, to.sr).clamp(-MAX_POSITION, MAX_POSITION);
    }
    let ticks = from.tempo.samples_to_ticks_f(at, from.sr);
    let tick = ticks.floor();
    let [before, after] = [0, 1].map(|n| to.tempo.tick_to_samples((tick as i64).saturating_add(n), to.sr));
    let place = before as f64 + (ticks - tick) * after.saturating_sub(before) as f64;
    soundcraft_time::to_samples(place).clamp(-MAX_POSITION, MAX_POSITION)
}

/// Puts a MIDI track from a session with the time of `from` on the bars and beats it has there: its clips, with their
/// length and fades, and its automation. Its notes count ticks, so they play at the tempo of `to` in any case, and a clip
/// that kept its length in samples would end before its last notes at a slower tempo.
pub(crate) fn midi_track_at_same_beats(tr: &mut soundcraft_model::Track, from: TimeCtx<'_>, to: TimeCtx<'_>) {
    let place = |at: Samples| at_same_beat(at, from, to);
    for lane in &mut tr.automation {
        // A ramp over a tempo change gets a point there, or the notes in it would play at other levels.
        lane.points = with_tempo_points(&lane.points, &lane.param, (from, 0), (to, 0));
        place_points(&mut lane.points, |p| &mut p.at, place);
    }
    tr.playlists.iter_mut().for_each(|pl| drop_collapsed(&mut pl.clips, place));
    for c in tr.playlists.iter_mut().flat_map(|pl| &mut pl.clips) {
        let (start, end) = (c.start, c.end());
        c.start = place(start);
        let into_clip = |at: Samples| place(start.saturating_add(at)).saturating_sub(place(start));
        c.fade_out.len = place(end).saturating_sub(place(end.saturating_sub(c.fade_out.len)));
        c.fade_in.len = into_clip(c.fade_in.len);
        c.sync_point = into_clip(c.sync_point);
        place_points(&mut c.gain_env, |(at, _)| at, into_clip);
        c.length = place(end).saturating_sub(c.start).max(1);
        c.clamp_fades();
        c.sync_point = c.sync_point.clamp(0, c.length);
    }
}

/// Drops the clips of one playlist or lane, at `from` Hz, that [`clip_at_rate`] could not give a place at `to` Hz: one
/// shorter than a sample there, followed by a clip that begins on its sample or before it. The one sample that
/// [`clip_at_rate`] gives such a clip would lie under the next clip, which the model does not allow. Clips that overlapped
/// before, as over a crossfade, are not counted as followers. Call it before the clips are converted.
pub(crate) fn drop_collapsed_at_rate(clips: &mut Vec<Clip>, from: u32, to: u32) {
    if from != to {
        drop_collapsed(clips, |at| at_rate(at, from, to));
    }
}

/// [`drop_collapsed_at_rate`] for clips whose times go where `place` puts them.
fn drop_collapsed(clips: &mut Vec<Clip>, place: impl Fn(Samples) -> Samples) {
    let mut order: Vec<usize> = (0..clips.len()).collect();
    order.sort_by_key(|&i| clips[i].start);
    let mut dropped = HashSet::new();
    for (n, &i) in order.iter().enumerate() {
        let c = &clips[i];
        let start = place(c.start);
        if place(c.end()) > start {
            continue;
        }
        let next = order[n + 1..].iter().map(|&j| &clips[j]).find(|d| d.start >= c.end());
        if next.is_some_and(|d| place(d.start) <= start) {
            dropped.insert(i);
        }
    }
    let mut i = 0;
    clips.retain(|_| {
        i += 1;
        !dropped.contains(&(i - 1))
    });
}

/// A missing file retains its own rate on session import. Its clips already use timeline samples.
pub fn audio_frames_at(src: &soundcraft_model::Source, rate: u32) -> u64 {
    if src.sample_rate == 0 || src.sample_rate == rate {
        src.frames
    } else {
        soundcraft_dsp::offline::converted_len(src.frames, src.sample_rate, rate)
    }
}

/// The length of the whole recording in the clip's timeline samples. Session import can round
/// a whole clip to either side of the scaled file length. Only that clip, file and stretch share the result.
pub fn whole_audio_length(s: &Session, c: &Clip, frames: u64) -> Samples {
    let frames = Samples::try_from(frames).unwrap_or(Samples::MAX);
    let stretch = c.stretch;
    let whole =
        if stretch.is_finite() && stretch > 0.0 && (stretch - 1.0).abs() >= 1e-9 { (frames as f64 * stretch).round() as Samples } else { frames };
    if c.length <= whole
        && !s.edit.values.is_empty()
        && let Some(key) = imported_span(c)
        && let Some(&length) = s.edit.values.get(&key)
        && length > 0.0
    {
        return length as Samples;
    }
    whole
}

pub(crate) const IMPORT_SPAN: &str = "import_span.";

fn imported_span(c: &Clip) -> Option<String> {
    let ClipContent::Audio { source, .. } = c.content else { return None };
    Some(format!("{IMPORT_SPAN}{}.{}.{}", c.id.0, source.0, c.stretch.to_bits()))
}

/// Keep the converted span for the Clip List without moving either endpoint or changing playback.
pub(crate) fn remember_whole(s: &mut Session, c: &Clip) {
    if let Some(key) = imported_span(c) {
        s.edit.values.insert(key, c.length as f64);
    }
}

/// Gives a clip from a session at `from` Hz the same place, length and fades in `s`, which has its file already. Clips
/// that touch still do, unless the converted file of the first ends a sample too early for that, or the first is shorter
/// than a sample at the new rate (see [`drop_collapsed_at_rate`], to call first). Returns where the clip ends if its file
/// is long enough.
pub(crate) fn clip_at_rate(c: &mut Clip, from: u32, s: &Session) -> Samples {
    let to = s.sample_rate.hz();
    if from == to {
        return c.end();
    }
    // The mixer plays a stretch this near to 1 as 1.
    let stretched = c.stretch.is_finite() && c.stretch > 0.0 && (c.stretch - 1.0).abs() >= 1e-9;
    let stretch = if stretched { c.stretch } else { 1.0 };
    // How far into its file the clip plays, as the mixer reads it.
    let plays_to = |c: &Clip| ((c.source_offset() as f64 + c.length.saturating_sub(1) as f64 / stretch) as Samples).saturating_add(1);
    let played_to = at_rate(plays_to(c), from, to);
    // The length of its file, which it keeps to unless it ran past the end before.
    let file = c.source().and_then(|id| s.source(id));
    let frames = file.map(|file| at_rate(Samples::try_from(file.frames).unwrap_or(MAX_POSITION), file.sample_rate, to));
    let frames = frames.filter(|frames| played_to <= *frames).unwrap_or(MAX_POSITION);
    let end = at_rate(c.end(), from, to);
    // A sync point past the end stays there, as clip gain points do.
    let sync_past_end = c.sync_point > c.length;
    // Where the file would begin on the timeline. It is one place for all pieces of a clip, so each goes on in the file
    // where the one before it stops.
    let file_start = at_rate(c.start.saturating_sub(c.source_offset()), from, to);
    c.start = at_rate(c.start, from, to);
    c.length = end.saturating_sub(c.start).max(1);
    // Rounding can put the place where the clip begins in its file at the file's end and, as both ends of the clip are
    // rounded, make the clip a sample too long for the file.
    if let ClipContent::Audio { offset, .. } | ClipContent::Video { offset, .. } = &mut c.content {
        let begins = if stretched { at_rate(*offset, from, to) } else { c.start.saturating_sub(file_start) };
        *offset = begins.min(frames.saturating_sub(1).max(0));
    }
    if plays_to(c) > frames {
        // The longest that fits: a clip that is stretched can still have a part of a sample left.
        let whole = (frames.saturating_sub(c.source_offset()) as f64 * stretch) as Samples;
        c.length = whole.saturating_add(1);
        if plays_to(c) > frames {
            c.length = whole.max(1);
        }
    }
    for at in [&mut c.fade_in.len, &mut c.fade_out.len, &mut c.sync_point] {
        *at = at_rate(*at, from, to);
    }
    c.clamp_fades();
    c.sync_point = c.sync_point.clamp(0, if sync_past_end { MAX_POSITION } else { c.length });
    curve_at_rate(&mut c.gain_env, |(at, _)| at, from, to);
    end
}

/// Move the start edge of `c` to `at`, as [`Clip::trim_start_to`] does, but keep the clip gain points that this leaves
/// before the clip, as an end trim keeps those past its end: pulling the edge back out brings them back.
pub(crate) fn trim_start(c: &mut Clip, at: Samples) {
    let was = c.start;
    let points = std::mem::take(&mut c.gain_env);
    c.trim_start_to(at);
    let by = c.start.saturating_sub(was);
    c.gain_env = points.into_iter().map(|(at, db)| (at.saturating_sub(by), db)).collect();
}

/// Split `clip` at absolute position `at` (strictly inside). Returns (left, right) where right gets `new_id`.
pub fn split_clip(clip: &Clip, at: Samples, new_id: ClipId, t: TimeCtx<'_>) -> Option<(Clip, Clip)> {
    if at <= clip.start || at >= clip.end() {
        return None;
    }
    let mut left = clip.clone();
    let mut right = clip.clone();
    right.id = new_id;
    left.trim_end_to(at);
    trim_start(&mut right, at);
    left.fade_out = Fade::default();
    right.fade_in = Fade::default();
    if let (ClipContent::Midi { sequence: ls }, ClipContent::Midi { sequence: rs }) = (&mut left.content, &mut right.content) {
        let boundary = t.ticks(at) - t.ticks(clip.start);
        ls.notes.retain(|n| n.start < boundary);
        ls.ctrls.retain(|c| c.tick < boundary);
        ls.sysex.retain(|e| e.tick < boundary);
        rs.notes.retain(|n| n.start >= boundary);
        rs.ctrls.retain(|c| c.tick >= boundary);
        rs.sysex.retain(|e| e.tick >= boundary);
        for n in &mut rs.notes {
            n.start -= boundary;
        }
        for c in &mut rs.ctrls {
            c.tick -= boundary;
        }
        for e in &mut rs.sysex {
            e.tick -= boundary;
        }
    }
    Some((left, right))
}

/// Trim a MIDI clip's start: drop notes before the new start and re-anchor the rest. Returns the ticks the notes moved
/// earlier by (0 for a clip without notes), for what the session keeps by their ticks: the swing state of the clip, which
/// [`crate::clip_effects::cut_step_start`] counts from the new start.
pub(crate) fn rebase_midi_start(clip: &mut Clip, old_start: Samples, t: TimeCtx<'_>) -> i64 {
    let delta = t.ticks(clip.start) - t.ticks(old_start);
    if let ClipContent::Midi { sequence } = &mut clip.content {
        if delta == 0 {
            return 0;
        }
        sequence.notes.retain(|n| n.start >= delta);
        sequence.ctrls.retain(|c| c.tick >= delta);
        sequence.sysex.retain(|e| e.tick >= delta);
        for n in &mut sequence.notes {
            n.start -= delta;
        }
        for c in &mut sequence.ctrls {
            c.tick -= delta;
        }
        for e in &mut sequence.sysex {
            e.tick -= delta;
        }
        return delta;
    }
    0
}

/// Kept performances (`Session::midi_originals`), by clip id. Ticks count from the clip's start. What a start trim
/// cut off stays in, before tick 0: it comes back when the start is dragged out again, and Restore Performance
/// leaves it out until then (see [`performance_in_clip`]).
type Performances = BTreeMap<u64, Sequence>;

/// The furthest a played note is looked for from the note it is shown as: two thirds of a 4/4 bar, which is as
/// far as the coarsest named grid, a bar with full swing, moves one.
const MAX_QUANTIZE: i64 = TICKS_PER_QUARTER * 8 / 3;

/// Where each note of `played`, the kept performance of a clip that now shows `shown`, is shown: the start
/// of the note it was quantized to. Notes of one pitch and channel pair up one to one and in order, as
/// quantizing leaves them (see [`pair_in_order`]). A note left without a partner, because the clip was edited
/// since, counts as shown when it was played, and so does one a start trim cut off. So does one too far from
/// every tick in `cuts` for the difference to put it on the other side, which keeps many cuts of a long clip cheap.
pub(crate) fn shown_starts(played: &Sequence, shown: &Sequence, cuts: &[i64]) -> Vec<i64> {
    // Notes a little further out than matters also pair up, so the ones that matter find their own partners.
    let by_cut = |at: i64, reach: i64| cuts.iter().any(|cut| cut.abs_diff(at) <= (MAX_QUANTIZE * reach).unsigned_abs());
    type Side = Vec<(i64, usize)>;
    let mut keys: HashMap<(u8, u8), (Side, Side)> = HashMap::new();
    for (i, n) in played.notes.iter().enumerate().filter(|(_, n)| n.start >= 0 && by_cut(n.start, 2)) {
        keys.entry((n.pitch, n.channel)).or_default().0.push((n.start, i));
    }
    for (i, n) in shown.notes.iter().enumerate().filter(|(_, n)| by_cut(n.start, 3)) {
        if let Some((_, places)) = keys.get_mut(&(n.pitch, n.channel)) {
            places.push((n.start, i));
        }
    }
    let mut starts: Vec<i64> = played.notes.iter().map(|n| n.start).collect();
    for (mut notes, mut places) in keys.into_values() {
        notes.sort_unstable();
        places.sort_unstable();
        for (note, place) in pair_in_order(&notes, &places) {
            if let Some(start) = starts.get_mut(note).filter(|start| by_cut(**start, 1)) {
                *start = place;
            }
        }
    }
    starts
}

/// Pair played `notes` with the `places` they are shown at, both as sorted (start, index), without crossing any
/// pairs. Of all such pairings this is the one with the least distance in total, where a pair further apart than
/// [`MAX_QUANTIZE`] is worse than leaving both sides alone. Returns (note index, place) pairs. Only places that near
/// a note are looked at, so a long run of one key costs little. None pair up when one key has more notes at once
/// than anyone plays, which would take too long.
fn pair_in_order(notes: &[(i64, usize)], places: &[(i64, usize)]) -> Vec<(usize, i64)> {
    const MOST_CELLS: usize = 1 << 21;
    const ALONE: u64 = MAX_QUANTIZE.unsigned_abs() / 2;
    /// The best way to have handled a note and the first so many places: whether the note got the last of those,
    /// and how many places were handled before the note.
    #[derive(Clone, Copy)]
    struct Step {
        paired: bool,
        before: usize,
    }
    // The places `low..high` are near enough for a note: earlier ones are handled before it, later ones after.
    let (mut low, mut high) = (0, 0);
    let mut cells = 0usize;
    let mut bands = Vec::with_capacity(notes.len());
    for &(note, _) in notes {
        while places.get(low).is_some_and(|p| p.0 < note.saturating_sub(MAX_QUANTIZE)) {
            low += 1;
        }
        high = high.max(low);
        while places.get(high).is_some_and(|p| p.0 <= note.saturating_add(MAX_QUANTIZE)) {
            high += 1;
        }
        cells = cells.saturating_add(high - low + 1);
        if cells > MOST_CELLS {
            return Vec::new();
        }
        bands.push((low, high));
    }
    // `above[k]` is the least cost of the notes so far with the first `from + k` places.
    let (mut from, mut above) = (0, vec![0u64]);
    let mut rows: Vec<(usize, Vec<Step>)> = Vec::with_capacity(notes.len());
    for (&(note, _), &(low, high)) in notes.iter().zip(&bands) {
        let mut row = Vec::with_capacity(high - low + 1);
        let mut steps = Vec::with_capacity(high - low + 1);
        // The least cost of having handled `j` places when the note comes, and how many the notes before it took part in.
        let mut ready = (u64::MAX, from);
        for j in from..=high {
            let last = ready;
            ready.0 = ready.0.saturating_add(ALONE);
            if let Some(&cost) = j.checked_sub(from).and_then(|k| above.get(k))
                && cost <= ready.0
            {
                ready = (cost, j);
            }
            if j < low {
                continue;
            }
            let alone = (ready.0.saturating_add(ALONE), Step { paired: false, before: ready.1 });
            let place = j.checked_sub(1).filter(|&at| at >= low).and_then(|at| places.get(at));
            let pair = place.map(|&(place, _)| (last.0.saturating_add(note.abs_diff(place)), Step { paired: true, before: last.1 }));
            let (cost, step) = pair.filter(|pair| pair.0 <= alone.0).unwrap_or(alone);
            row.push(cost);
            steps.push(step);
        }
        rows.push((low, steps));
        (from, above) = (low, row);
    }
    let left = |j: usize| ((places.len() - j) as u64).saturating_mul(ALONE);
    // At the same cost a pair wins, as it does for each note above.
    let best = above.iter().zip(from..).min_by_key(|&(cost, j)| (cost.saturating_add(left(j)), std::cmp::Reverse(j)));
    let mut j = best.map_or(0, |(_, j)| j);
    let mut pairs = Vec::new();
    for (&(_, note), (low, steps)) in notes.iter().zip(&rows).rev() {
        let Some(step) = j.checked_sub(*low).and_then(|k| steps.get(k)) else { break };
        if step.paired
            && let Some(&(place, _)) = j.checked_sub(1).and_then(|at| places.get(at))
        {
            pairs.push((note, place));
        }
        j = step.before;
    }
    pairs
}

/// The length of a note that a cut leaves at `start`, which is negative when it was played before the cut. A short
/// one stays long enough to hear.
fn length_after_cut(n: &soundcraft_midi::Note, start: i64) -> i64 {
    n.length.saturating_add(start.min(0)).max(n.length.min(TICKS_PER_QUARTER / 16))
}

/// The part of the kept performance `played` that belongs to a piece of its clip: the events `keep`
/// accepts, timed from `base`. A note goes where it is shown (`shown`, from [`shown_starts`]), so one
/// played just before a cut on the grid stays with the piece after the cut, from that piece's start.
/// `latest` gives, for the tick a note was played at, the last tick it may start at in the piece.
/// What a start trim cut off stays cut off.
pub(crate) fn performance_piece(played: &Sequence, shown: &[i64], keep: impl Fn(i64) -> bool, base: i64, latest: impl Fn(i64) -> i64) -> Sequence {
    let mut out = Sequence::default();
    let place = |tick: i64| if tick < 0 { tick } else { tick.saturating_sub(base).max(0) };
    out.notes.extend(played.notes.iter().zip(shown).filter(|&(_, &at)| keep(at)).map(|(n, _)| {
        if n.start < 0 {
            return *n;
        }
        let start = n.start.saturating_sub(base);
        soundcraft_midi::Note { start: start.min(latest(n.start)).max(0), length: length_after_cut(n, start), ..*n }
    }));
    out.ctrls.extend(played.ctrls.iter().filter(|c| keep(c.tick)).cloned());
    out.ctrls.iter_mut().for_each(|c| c.tick = place(c.tick));
    out.sysex.extend(played.sysex.iter().filter(|e| keep(e.tick)).cloned());
    out.sysex.iter_mut().for_each(|e| e.tick = place(e.tick));
    out.sort();
    out
}

/// The part of a kept performance that its clip has now: without what a start trim cut off.
pub(crate) fn performance_in_clip(played: &Sequence) -> Sequence {
    let mut out = played.clone();
    out.notes.retain(|n| n.start >= 0);
    out.ctrls.retain(|c| c.tick >= 0);
    out.sysex.retain(|e| e.tick >= 0);
    out
}

/// Split the kept performance of `clip`, if it has one, as [`split_clip`] splits its notes.
fn split_performance(performances: &mut Performances, clip: &Clip, at: Samples, new_id: ClipId, t: TimeCtx<'_>) {
    let ClipContent::Midi { sequence } = &clip.content else { return };
    let Some(played) = performances.remove(&clip.id.0) else { return };
    let boundary = t.ticks(at) - t.ticks(clip.start);
    let shown = shown_starts(&played, sequence, &[boundary]);
    // One played just after the cut stays before it.
    let latest = |_| boundary.saturating_sub(1);
    performances.insert(clip.id.0, performance_piece(&played, &shown, |tick| tick < boundary, 0, latest));
    performances.insert(new_id.0, performance_piece(&played, &shown, |tick| tick >= boundary, boundary, |_| i64::MAX));
}

/// Trim the kept performance of `clip`, if it has one, as [`rebase_midi_start`] trims its notes once the
/// clip starts at `start`, but keep what that cuts off, before the clip's start. Takes the clip as it was
/// before the trim.
fn trim_performance(performances: &mut Performances, clip: &Clip, start: Samples, t: TimeCtx<'_>) {
    let ClipContent::Midi { sequence } = &clip.content else { return };
    let delta = t.ticks(start) - t.ticks(clip.start);
    if delta != 0
        && let Some(played) = performances.get_mut(&clip.id.0)
    {
        let shown = shown_starts(played, sequence, &[delta]);
        for (n, &at) in played.notes.iter_mut().zip(&shown) {
            let start = n.start.saturating_sub(delta);
            if at < delta {
                // One played after the new start but shown before it is cut off too.
                n.start = start.min(-1);
            } else {
                n.length = length_after_cut(n, start);
                n.start = start.max(0);
            }
        }
        played.ctrls.iter_mut().for_each(|c| c.tick = c.tick.saturating_sub(delta));
        played.sysex.iter_mut().for_each(|e| e.tick = e.tick.saturating_sub(delta));
        played.sort();
    }
}

/// [`crate::clip_effects::cut_step_start`] for MIDI clip `id` of the session and a trim that cuts its start at `cut`,
/// before that trim is put in place.
pub(crate) fn trim_kept_swing(s: &mut Session, id: ClipId, cut: Samples) {
    let t = TimeCtx::of(s);
    let Some(delta) = s.find_clip(id).filter(|(_, c)| matches!(c.content, ClipContent::Midi { .. })).map(|(_, c)| t.ticks(cut) - t.ticks(c.start))
    else {
        return;
    };
    crate::clip_effects::cut_step_start(s, id, delta);
}

/// [`trim_performance`] for clip `id` of the session, before the trim that cuts its start at `cut` is put in place.
pub(crate) fn trim_kept_performance(s: &mut Session, id: ClipId, cut: Samples) {
    let Some((_, old)) = s.find_clip(id).filter(|_| s.midi_originals.contains_key(&id.0)) else { return };
    let old = old.clone();
    let mut performances = std::mem::take(&mut s.midi_originals);
    trim_performance(&mut performances, &old, cut, TimeCtx::of(s));
    s.midi_originals = performances;
}

/// Split every clip on a track's active playlist that spans `at`, except time- or edit-locked ones.
/// The piece before `at` keeps the clip's name. The piece after it is a new clip, and takes the next
/// name of the clip's Auto Rename scheme when it has one.
pub fn separate_at(s: &mut Session, track: TrackId, at: Samples) -> usize {
    separate_at_if(s, track, at, |_| true)
}

/// [`separate_at`], giving the piece after `at` the next Auto Rename name only when `auto_name`
/// returns true for it. Any other piece keeps the clip's name, and its scheme does not count up.
pub fn separate_at_if(s: &mut Session, track: TrackId, at: Samples, auto_name: impl Fn(&Clip) -> bool) -> usize {
    split_at(s, track, at, auto_name, |c| !locked(c))
}

/// [`separate_at`], splitting time- and edit-locked clips too. For the Event time operations, which
/// move the whole timeline, locked clips included.
pub fn separate_all_at(s: &mut Session, track: TrackId, at: Samples) -> usize {
    split_at(s, track, at, |_| true, |_| true)
}

fn split_at(s: &mut Session, track: TrackId, at: Samples, auto_name: impl Fn(&Clip) -> bool, which: impl Fn(&Clip) -> bool) -> usize {
    let tc_tempo = s.tempo.clone();
    let sr = s.sample_rate;
    let t = TimeCtx { tempo: &tc_tempo, sr };
    let mut ids = Vec::new();
    let n_split = s.track(track).map_or(0, |tr| tr.clips().iter().filter(|c| at > c.start && at < c.end() && which(c)).count());
    for _ in 0..n_split {
        ids.push(s.new_clip_id());
    }
    let mut schemes = std::mem::take(&mut s.auto_names);
    let mut performances = std::mem::take(&mut s.midi_originals);
    let mut swing_updates: Vec<(ClipId, crate::clip_effects::SwingState)> = Vec::new();
    let Some(pl) = s.track_mut(track).and_then(|t| t.playlist_mut()) else {
        s.auto_names = schemes;
        s.midi_originals = performances;
        return 0;
    };
    let mut out = Vec::with_capacity(pl.clips.len() + ids.len());
    let mut pieces = Vec::with_capacity(ids.len());
    let mut split_clips = Vec::with_capacity(ids.len());
    for c in pl.clips.drain(..) {
        if at > c.start
            && at < c.end()
            && which(&c)
            && let Some(id) = ids.pop()
            && let Some((l, mut r)) = split_clip(&c, at, id, t)
        {
            split_performance(&mut performances, &c, at, id, t);
            if matches!(c.content, ClipContent::Midi { .. }) {
                split_clips.push((l.id, r.id, t.ticks(at) - t.ticks(c.start)));
            }
            if auto_name(&r) {
                take_auto_name(&mut schemes, &mut r);
            }
            pieces.push((l.id, r.id));
            out.push(l);
            out.push(r);
            continue;
        }
        out.push(c);
    }
    pl.clips = out;
    pl.sort();
    s.auto_names = schemes;
    s.midi_originals = performances;
    for (left, right, boundary) in split_clips {
        if let Some(state) = crate::clip_effects::swing_state(s, left) {
            swing_updates.push((left, state.slice(|tick| (tick < boundary).then_some(tick), 0)));
            swing_updates.push((right, state.slice(|tick| (tick >= boundary).then_some(tick - boundary), boundary)));
        }
    }
    let count = pieces.len();
    share_with_pieces(s, pieces);
    for (clip, state) in swing_updates {
        crate::clip_effects::set_swing_state(s, clip, &state);
    }
    count
}

/// Gives each new piece of a split the Clip Effects and swing of its clip. It starts mid-clip, so no step rows.
fn share_with_pieces(s: &mut Session, pieces: Vec<(ClipId, ClipId)>) {
    crate::clip_effects::share(s, pieces.iter().copied());
    for (_, piece) in pieces {
        crate::clip_effects::drop_step_rows(s, piece);
    }
}

/// Split every audio clip on a track's active playlist at each of `points`, except time- or
/// edit-locked ones, in one pass over the playlist: [`separate_at_if`] once per point with
/// `|_| false` (no piece takes an Auto Rename name here), without rebuilding the playlist per
/// point. Returns the number of splits.
/// `points` are sorted and deduplicated first, so the source offsets of stretched audio can differ
/// from per-point calls given in another order (each trim rounds its own adjustment).
pub fn separate_at_points(s: &mut Session, track: TrackId, points: &[Samples]) -> usize {
    split_at_points(s, track, points, |c| !c.is_audio() || locked(c))
}

/// [`separate_at`] at each of `points`, in one pass over the playlist: the new pieces take their Auto
/// Rename names in time order.
pub fn separate_at_each(s: &mut Session, track: TrackId, points: &[Samples]) -> usize {
    let old = s.track(track).map(|t| t.clips().iter().map(|c| c.id).collect()).unwrap_or_default();
    let n = split_at_points(s, track, points, locked);
    auto_name_new_clips(s, track, &old, |_| true);
    n
}

/// [`separate_at_points`], leaving the clips `skip` returns true for whole.
fn split_at_points(s: &mut Session, track: TrackId, points: &[Samples], skip: impl Fn(&Clip) -> bool) -> usize {
    let mut pts = points.to_vec();
    pts.sort_unstable();
    pts.dedup();
    let tc_tempo = s.tempo.clone();
    let t = TimeCtx { tempo: &tc_tempo, sr: s.sample_rate };
    // The points strictly inside a clip that may be cut.
    let within = |c: &Clip| {
        let (lo, hi) = (pts.partition_point(|p| *p <= c.start), pts.partition_point(|p| *p < c.end()));
        if skip(c) { lo..lo } else { lo..hi.max(lo) }
    };
    let n_split: usize = s.track(track).map_or(0, |tr| tr.clips().iter().map(|c| within(c).len()).sum());
    // Pieces that start together sort by id: in playlist order, the clip on top stays on top.
    let mut ids = (0..n_split).map(|_| s.new_clip_id()).collect::<Vec<_>>().into_iter();
    let mut performances = std::mem::take(&mut s.midi_originals);
    let mut swing_states: std::collections::BTreeMap<ClipId, crate::clip_effects::SwingState> = s
        .track(track)
        .into_iter()
        .flat_map(|tr| tr.clips())
        .filter(|c| matches!(c.content, ClipContent::Midi { .. }) && !within(c).is_empty())
        .filter_map(|c| Some((c.id, crate::clip_effects::swing_state(s, c.id)?)))
        .collect();
    let Some(pl) = s.track_mut(track).and_then(|t| t.playlist_mut()) else {
        s.midi_originals = performances;
        return 0;
    };
    let mut out = Vec::with_capacity(pl.clips.len() + n_split);
    let mut pieces = Vec::with_capacity(n_split);
    for c in pl.clips.drain(..) {
        let mut rest = c;
        for p in &pts[within(&rest)] {
            let Some(id) = ids.next() else { break };
            match split_clip(&rest, *p, id, t) {
                Some((l, r)) => {
                    split_performance(&mut performances, &rest, *p, id, t);
                    if matches!(rest.content, ClipContent::Midi { .. })
                        && let Some(state) = swing_states.remove(&l.id)
                    {
                        let boundary = t.ticks(*p) - t.ticks(rest.start);
                        swing_states.insert(l.id, state.slice(|tick| (tick < boundary).then_some(tick), 0));
                        swing_states.insert(r.id, state.slice(|tick| (tick >= boundary).then_some(tick - boundary), boundary));
                    }
                    pieces.push((l.id, r.id));
                    out.push(l);
                    rest = r;
                }
                None => break,
            }
        }
        out.push(rest);
    }
    pl.clips = out;
    pl.sort();
    s.midi_originals = performances;
    share_with_pieces(s, pieces);
    for (clip, state) in swing_states {
        crate::clip_effects::set_swing_state(s, clip, &state);
    }
    n_split
}

thread_local! {
    static PREVIEW_VISITS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// How many clips [`separate_preview`] has looked at on this thread, for tests that bound its work.
#[doc(hidden)]
pub fn separate_preview_visits() -> u64 {
    PREVIEW_VISITS.with(std::cell::Cell::get)
}

/// What [`separate_at_each`], or [`separate_at`] at each point, would do on `track` at `points`,
/// without changing anything: the time- or edit-locked clips it leaves whole although a point falls
/// strictly inside them, and whether it cuts any clip. Like [`split_at_points`], it sorts the points
/// once (not at all when they are already in order, as grid lines are) and visits each clip once.
pub fn separate_preview(s: &Session, track: TrackId, points: &[Samples]) -> (Vec<ClipId>, bool) {
    let clips = s.track(track).map_or(&[][..], |t| t.clips());
    let pts: std::borrow::Cow<[Samples]> = if points.is_sorted_by(|a, b| a < b) {
        points.into()
    } else {
        let mut v = points.to_vec();
        v.sort_unstable();
        v.dedup();
        v.into()
    };
    let (mut left, mut cuts) = (Vec::new(), false);
    for c in clips {
        PREVIEW_VISITS.with(|v| v.set(v.get() + 1));
        let (lo, hi) = (pts.partition_point(|p| *p <= c.start), pts.partition_point(|p| *p < c.end()));
        if hi > lo {
            if locked(c) {
                left.push(c.id);
            } else {
                cuts = true;
            }
        }
    }
    (left, cuts)
}

/// Gives `c` the next name of its Auto Rename scheme, when it has one, and counts the scheme up.
fn take_auto_name(schemes: &mut std::collections::BTreeMap<u64, soundcraft_model::AutoName>, c: &mut Clip) {
    if let Some(scheme) = c.auto_name.and_then(|k| schemes.get_mut(&k)) {
        c.name = crate::io::StripNames::from(&*scheme).clip_name(0);
        scheme.number = scheme.number.saturating_add(1);
    }
}

/// Gives each clip on a track's active playlist whose id is not in `old`, and for which `auto_name`
/// returns true, the next name of its Auto Rename scheme, in time order. Pieces cut with
/// [`separate_at_if`] and `|_| false` take their names here once the caller has removed the ones it
/// does not keep.
pub fn auto_name_new_clips(s: &mut Session, track: TrackId, old: &HashSet<ClipId>, auto_name: impl Fn(&Clip) -> bool) {
    let mut schemes = std::mem::take(&mut s.auto_names);
    if let Some(pl) = s.track_mut(track).and_then(|t| t.playlist_mut()) {
        let mut new: Vec<&mut Clip> = pl.clips.iter_mut().filter(|c| !old.contains(&c.id) && auto_name(c)).collect();
        new.sort_by_key(|c| (c.start, c.id.0));
        for c in new {
            take_auto_name(&mut schemes, c);
        }
    }
    s.auto_names = schemes;
}

/// Remove material inside `range` on a track. Time- and edit-locked clips stay whole: they are
/// neither split at the range's edges nor removed, so placing a clip over one overlaps it. In
/// Shuffle mode later clips move left, up to the first locked clip (see [`ripple`]); a locked clip
/// left inside the range holds everything after it in place. Returns the removed material as clips
/// positioned relative to `range.start`.
pub fn clear_range(s: &mut Session, track: TrackId, range: Range, shuffle: bool) -> Vec<Clip> {
    remove_range(s, track, range, shuffle, true)
}

/// [`clear_range`], splitting and removing time- and edit-locked clips too. For the Event time
/// operations, which cut the whole timeline, locked clips included.
pub fn clear_all_range(s: &mut Session, track: TrackId, range: Range, shuffle: bool) -> Vec<Clip> {
    remove_range(s, track, range, shuffle, false)
}

/// Whether a time- or edit-locked clip on `track` covers any of `range`.
pub fn holds_locked(s: &Session, track: TrackId, range: Range) -> bool {
    s.track(track).is_some_and(|t| t.clips().iter().any(|c| locked(c) && c.start < range.end && c.end() > range.start))
}

/// Why a consolidate is refused: it would replace a locked clip, whose material it has already
/// rendered, so keeping the clip whole would play it twice.
pub const LOCKED_IN_RANGE: &str = "the range holds a time- or edit-locked clip; unlock it first";

/// [`clear_range`] (`keep_locked`) or [`clear_all_range`].
fn remove_range(s: &mut Session, track: TrackId, range: Range, shuffle: bool, keep_locked: bool) -> Vec<Clip> {
    if range.is_empty() {
        return Vec::new();
    }
    // What comes after the range moves up to its start.
    if shuffle && !holds_locked(s, track, range) {
        end_held_notes(s, track, range.start, keep_locked);
    }
    let separate = if keep_locked { separate_at } else { separate_all_at };
    separate(s, track, range.start);
    separate(s, track, range.end);
    let Some(pl) = s.track_mut(track).and_then(|t| t.playlist_mut()) else { return Vec::new() };
    let mut removed = Vec::new();
    pl.clips.retain(|c| {
        if c.start >= range.start && c.end() <= range.end && !(keep_locked && locked(c)) {
            let mut r = c.clone();
            r.start -= range.start;
            removed.push(r);
            false
        } else {
            true
        }
    });
    // A clip or piece that goes takes its part of the kept performance with it.
    for c in &removed {
        s.midi_originals.remove(&c.id.0);
    }
    // Like Shuffle's ripple, a locked clip still in the range keeps the clips after it where they are.
    if shuffle && !holds_locked(s, track, range) {
        let moved = ripple(s, track, range.end, -range.len());
        close_up_automation(s, track, range.end, moved);
    }
    removed
}

/// Remove the clips `ids`, or the part of each inside `range`, and nothing that overlaps them. Time- and
/// edit-locked ones stay whole, as in [`clear_range`]; Shuffle closes the holes as [`remove_clips`] does.
/// Outside Shuffle the automation keeps a line between its values at the edges of what went, except under
/// a clip that stays: that one keeps the curve it hears. Returns how many clips went.
pub fn clear_clips(s: &mut Session, ids: &[ClipId], range: Option<Range>, shuffle: bool) -> usize {
    let fresh = s.next_id;
    let mut going = Vec::new();
    for &id in ids {
        let Some((track, span)) = s.find_clip(id).filter(|(_, c)| !locked(c)).map(|(t, c)| (t, c.range())) else { continue };
        let Some(part) = range.map_or(Some(span), |r| span.intersect(&r)).filter(|p| !p.is_empty()) else { continue };
        let mut piece = id;
        if part.start > span.start {
            piece = ClipId(s.next_id);
            split_at(s, track, part.start, |_| true, |c| c.id == id);
        }
        if part.end < span.end {
            split_at(s, track, part.end, |_| true, |c| c.id == piece);
        }
        going.push(piece);
    }
    if !shuffle {
        let gone: HashSet<ClipId> = going.iter().copied().collect();
        for track in s.tracks.iter().map(|t| t.id).collect::<Vec<_>>() {
            let clips = s.track(track).map_or(&[][..], |t| t.clips());
            let stays: Vec<Range> = clips.iter().filter(|c| !gone.contains(&c.id)).map(Clip::range).collect();
            let spans =
                clips.iter().filter(|c| gone.contains(&c.id)).flat_map(|c| uncovered(c.range(), stays.clone())).map(|r| (r.start, r.end)).collect();
            flatten_spans(s, track, spans, &gone, &HashSet::new());
        }
    }
    let removed = take_out_clips(s, &going, shuffle);
    // A piece cut off only to be removed takes its part of the kept performance with it.
    for id in going.iter().filter(|id| id.0 >= fresh) {
        s.midi_originals.remove(&id.0);
    }
    removed
}

/// `ranges` in order, those that overlap or touch as one.
pub(crate) fn joined(mut ranges: Vec<Range>) -> Vec<Range> {
    ranges.sort_by_key(|r| r.start);
    let mut out: Vec<Range> = Vec::new();
    for r in ranges {
        match out.last_mut() {
            Some(last) if r.start <= last.end => last.end = last.end.max(r.end),
            _ => out.push(r),
        }
    }
    out
}

/// The parts of `r` that none of `covers` reaches.
pub fn uncovered(r: Range, mut covers: Vec<Range>) -> Vec<Range> {
    covers.sort_by_key(|c| c.start);
    let mut out = Vec::new();
    let mut from = r.start;
    for c in covers {
        if from < c.start.min(r.end) {
            out.push(Range::new(from, c.start.min(r.end)));
        }
        from = from.max(c.end);
    }
    if from < r.end {
        out.push(Range::new(from, r.end));
    }
    out
}

/// Remove the clips `ids` from every track. In Shuffle the later clips on each track close the holes the movable
/// ones leave, as a Shuffle move lifts them (see [`lift_plan`]), so a crossfade partner keeps its material. Returns
/// how many clips went.
pub fn remove_clips(s: &mut Session, ids: &[ClipId], shuffle: bool) -> usize {
    // Locked clips don't lift; they go without closing up, as everything does outside Shuffle.
    if !shuffle {
        let gone: HashSet<ClipId> = ids.iter().copied().collect();
        for track in s.tracks.iter().map(|t| t.id).collect::<Vec<_>>() {
            let spans: Vec<(Samples, Samples)> =
                s.track(track).map(|t| t.clips().iter().filter(|c| gone.contains(&c.id)).map(|c| (c.start, c.end())).collect()).unwrap_or_default();
            flatten_spans(s, track, spans, &gone, &HashSet::new());
        }
    }
    take_out_clips(s, ids, shuffle)
}

/// [`remove_clips`] without its line in the automation.
fn take_out_clips(s: &mut Session, ids: &[ClipId], shuffle: bool) -> usize {
    let ids: HashSet<ClipId> = ids.iter().copied().collect();
    let mut gone = Vec::new();
    for track in s.tracks.iter().map(|t| t.id).collect::<Vec<_>>() {
        if shuffle {
            // What comes after a clip that lifts moves up to its start.
            let lifted = s.track(track).map(|t| t.clips().iter().filter(|c| ids.contains(&c.id) && !locked(c)).map(|c| c.start).collect::<Vec<_>>());
            for at in lifted.unwrap_or_default() {
                end_held_notes(s, track, at, true);
            }
            gone.extend(lift_all(s, track, &ids, Lifted::Deleted).iter().map(|(c, _)| c.id));
        }
        if let Some(pl) = s.track_mut(track).and_then(|t| t.playlist_mut()) {
            gone.extend(pl.clips.extract_if(.., |c| ids.contains(&c.id)).map(|c| c.id));
        }
    }
    forget_performances(s, &gone);
    gone.len()
}

/// Drops the kept performances of the clips `gone`, which were removed from the session.
pub(crate) fn forget_performances<'a>(s: &mut Session, gone: impl IntoIterator<Item = &'a ClipId>) {
    for id in gone {
        s.midi_originals.remove(&id.0);
    }
}

/// `c` with each crossfade fade that an edge of `range` cuts turned into points on its clip gain line, to be
/// trimmed to the range; None when the range cuts none. `clips` are the clips of the playlist it comes from.
///
/// A [`Fade`] always runs from silence to full level over its own length, so it can't say "the rest of a longer
/// fade": trimmed, one side of the crossfade would start or stop at full level on top of the other. A fade no
/// other clip overlaps is left as it is, and so is one of a clip whose gain is bypassed: its line would not be heard.
pub(crate) fn keep_cut_crossfades(s: &Session, c: &Clip, clips: &[Clip], range: Range) -> Option<Clip> {
    if !c.is_audio() || soundcraft_mix::clip_gain_bypassed(s, c.id) {
        return None;
    }
    let cut = |span: Range| {
        [range.start, range.end].iter().any(|at| span.start < *at && *at < span.end)
            && clips.iter().any(|o| o.id != c.id && o.is_audio() && o.range().overlaps(&span))
    };
    let rises = cut(Range::new(c.start, c.start.saturating_add(c.fade_in.len)));
    let falls = cut(Range::new(c.end().saturating_sub(c.fade_out.len), c.end()));
    if !rises && !falls {
        return None;
    }
    let mut part = c.clone();
    if rises {
        let fade = std::mem::take(&mut part.fade_in);
        let len = fade.len;
        fade_to_gain_line(&mut part, 0, len, |at| fade.gain(at as f32 / len as f32));
    }
    if falls {
        let fade = std::mem::take(&mut part.fade_out);
        let (len, end) = (fade.len, part.length);
        fade_to_gain_line(&mut part, end.saturating_sub(len), end, |at| fade.gain(end.saturating_sub(at) as f32 / len as f32));
    }
    Some(part)
}

/// Add `gain` (linear, by offset from the clip start) over `from..=to` to the clip gain line of `c`, which plays
/// straight lines in dB between its points. It gets as many points as keep it within half a percent of full level.
fn fade_to_gain_line(c: &mut Clip, from: Samples, to: Samples, gain: impl Fn(Samples) -> f32) {
    const PARTS: Samples = 8;
    const NEAR: f32 = 0.005;
    const SILENT_DB: f32 = -144.0;
    let db = |at: Samples| {
        let g = gain(at);
        if g > 0.0 { (20.0 * g.log10()).max(SILENT_DB) } else { SILENT_DB }
    };
    let len = to.saturating_sub(from);
    let mut at: Vec<Samples> = (0..=PARTS).map(|i| from.saturating_add(len / PARTS * i + len % PARTS * i / PARTS)).collect();
    let mut open: Vec<(Samples, Samples)> = at.windows(2).filter_map(|w| Some((*w.first()?, *w.get(1)?))).collect();
    while let Some((a, b)) = open.pop() {
        let mid = a.saturating_add(b.saturating_sub(a) / 2);
        if mid <= a {
            continue;
        }
        let line = db(a) + (db(b) - db(a)) * (mid.saturating_sub(a) as f32 / b.saturating_sub(a) as f32);
        if (10f32.powf(line / 20.0) - gain(mid)).abs() > NEAR {
            at.push(mid);
            open.extend([(a, mid), (mid, b)]);
        }
    }
    // The line the clip has already keeps its own points.
    at.extend(c.gain_env.iter().map(|&(t, _)| t).filter(|t| (from..=to).contains(t)));
    at.sort_unstable();
    at.dedup();
    let points: Vec<(Samples, f32)> = {
        let env_at = env_lookup(c);
        at.into_iter().map(|t| (t, (env_at(t) + db(t)).max(SILENT_DB))).collect()
    };
    c.gain_env.retain(|(t, _)| !(from..=to).contains(t));
    c.gain_env.extend(points);
    c.gain_env.sort_by_key(|&(t, _)| t);
}

/// The value in dB of the gain line `env` at an offset, as [`Clip::env_db_at`] gives it. A line in time order is
/// searched, so a line of many points costs one pass here and a logarithmic search per offset, not a pass per
/// offset; any other line is read the way `env_db_at` reads it.
fn env_lookup(c: &Clip) -> impl Fn(Samples) -> f32 + '_ {
    let env = c.gain_env.as_slice();
    let sorted = env.windows(2).all(|w| matches!((w.first(), w.get(1)), (Some(a), Some(b)) if a.0 <= b.0));
    move |at| {
        if !sorted {
            return c.env_db_at(at);
        }
        let next = env.partition_point(|p| p.0 < at);
        match (next.checked_sub(1).and_then(|i| env.get(i)), env.get(next)) {
            (Some(&(pt, pv)), Some(&(t, v))) if t > pt => {
                let elapsed = i128::from(at).saturating_sub(i128::from(pt));
                let span = i128::from(t).saturating_sub(i128::from(pt));
                pv + (v - pv) * (elapsed as f32 / span as f32)
            }
            (_, Some(&(_, v))) => v,
            (prev, None) => prev.map_or(0.0, |p| p.1),
        }
    }
}

/// Copy the material inside `range` (clips trimmed to the range), relative to `range.start`. A crossfade that an
/// edge of the range cuts keeps its level.
pub fn copy_range(s: &Session, track: TrackId, range: Range) -> Vec<Clip> {
    let t = TimeCtx::of(s);
    let Some(tr) = s.track(track) else { return Vec::new() };
    tr.clips()
        .iter()
        .filter_map(|c| {
            c.range().intersect(&range)?;
            let cut = keep_cut_crossfades(s, c, tr.clips(), range);
            part_of(cut.as_ref().unwrap_or(c), range, t)
        })
        .collect()
}

/// What `c` holds within `range`: the clip trimmed to the range, relative to `range.start`.
fn part_of(c: &Clip, range: Range, t: TimeCtx<'_>) -> Option<Clip> {
    let isect = c.range().intersect(&range)?;
    let mut part = c.clone();
    if isect.start > part.start {
        let old = part.start;
        trim_start(&mut part, isect.start);
        rebase_midi_start(&mut part, old, t);
        part.fade_in = Fade::default();
    }
    if isect.end < part.end() {
        part.trim_end_to(isect.end);
        part.fade_out = Fade::default();
    }
    part.start -= range.start;
    Some(part)
}

/// Give each clip a new id, for a copy of its whole playlist, along with a copy of its Clip Effects and its kept performance.
pub(crate) fn renew_ids(s: &mut Session, clips: &mut [Clip]) {
    for c in clips {
        let copy = crate::clip_effects::id_for_copy(s, c.id);
        let old = std::mem::replace(&mut c.id, copy);
        if let Some(played) = s.midi_originals.get(&old.0).cloned() {
            s.midi_originals.insert(c.id.0, played);
        }
    }
}

/// The kept performance for each of `parts`, which [`copy_range`] took from `range` of the track's active
/// playlist: the clip's own, cut where the part is cut. Notes past the part's end stay, as the part keeps its
/// own. Give them to the pasted copies with [`keep_performances`].
pub(crate) fn copied_performances(s: &Session, track: TrackId, range: Range, parts: &[Clip]) -> Vec<Option<Sequence>> {
    let t = TimeCtx::of(s);
    let clips = s.track(track).map_or(&[][..], |tr| tr.clips());
    let performance = |part: &Clip| {
        let mut own = Performances::from([(part.id.0, s.midi_originals.get(&part.id.0)?.clone())]);
        let clip = clips.iter().find(|c| c.id == part.id)?;
        let (start, end) = (range.start.saturating_add(part.start), range.start.saturating_add(part.end()));
        trim_performance(&mut own, clip, start, t);
        let mut played = own.remove(&part.id.0)?;
        if end < clip.end()
            && let ClipContent::Midi { sequence } = &part.content
        {
            let from = t.ticks(start);
            let mut cut = t.ticks(end).saturating_sub(from);
            // The tick the part ends in still plays when it starts before the end.
            if t.tempo.tick_to_samples(from.saturating_add(cut), t.sr) < end {
                cut = cut.saturating_add(1);
            }
            let shown = shown_starts(&played, sequence, &[cut]);
            for (n, &at) in played.notes.iter_mut().zip(&shown).filter(|(n, _)| n.start >= 0) {
                if at < cut {
                    // One played just after the cut stays before it.
                    n.start = n.start.min(cut.saturating_sub(1)).max(0);
                } else if n.start < cut {
                    // One played just before the cut belongs after it, where it is shown.
                    n.length = length_after_cut(n, n.start.saturating_sub(at));
                    n.start = at;
                }
            }
            played.sort();
        }
        Some(played)
    };
    parts.iter().map(performance).collect()
}

/// Keep `performances` (from [`copied_performances`]) for the copies `ids`, in the same order.
pub(crate) fn keep_performances(s: &mut Session, ids: &[ClipId], performances: Vec<Option<Sequence>>) {
    s.midi_originals.extend(ids.iter().zip(performances).filter_map(|(id, played)| Some((id.0, played?))));
}

/// The material [`clear_range`] removes from `range`: [`copy_range`] without the time- and edit-locked
/// clips, which it keeps whole. Cut and the Move Selection commands carry this, so a move never leaves a
/// locked clip in place and also puts a copy of it elsewhere.
pub fn take_range(s: &Session, track: TrackId, range: Range) -> Vec<Clip> {
    copy_range(s, track, range).into_iter().filter(|c| !locked(c)).collect()
}

/// A note on its way into one sequence with the notes of other clips.
pub(crate) struct ClipNote {
    pub note: soundcraft_midi::Note,
    pub clip: ClipId,
    /// The tick its clip ends at, on the same time line as the note.
    pub clip_end: i64,
    /// Its clip is muted: the note is kept, but it doesn't end another one.
    pub muted: bool,
}

/// End the notes that are longer than their clip where they stop sounding once clips are put together
/// in one sequence: at the next note of the same pitch and channel from another clip. One that starts together with
/// that note ends with it, so its end doesn't cut the note that sounds. The next note of its own clip takes
/// it over: the two end together. Notes that end inside their clip overlap as they always did.
pub(crate) fn end_overlong_notes(notes: &mut [ClipNote]) {
    notes.sort_by_key(|n| n.note.start);
    // Going backwards, for each channel and pitch: the start, clip and length of the nearest later note.
    let mut later: std::collections::HashMap<(u8, u8), (i64, ClipId, i64)> = std::collections::HashMap::new();
    for ClipNote { note: n, clip, clip_end, muted } in notes.iter_mut().rev() {
        let end = n.start.saturating_add(n.length);
        if end > *clip_end
            && let Some((next, next_clip, length)) =
                later.get(&(n.channel, n.pitch)).filter(|(next, c, _)| *next < if c == clip { *clip_end } else { end })
        {
            let apart = next.saturating_sub(n.start);
            n.length = if apart == 0 || next_clip == clip { apart.saturating_add(*length) } else { apart };
        }
        if !*muted {
            later.insert((n.channel, n.pitch), (n.start, *clip, n.length));
        }
    }
}

/// Merge the MIDI inside `range` into one clip covering the whole range, gaps included, as it
/// sounds (muted clips stay silent, and a note longer than its clip rings on). Returns false for tracks that aren't MIDI or instrument tracks.
pub fn consolidate_midi(s: &mut Session, track: TrackId, range: Range) -> bool {
    let Some(name) = s.track(track).filter(|t| t.kind.is_midi()).map(|t| t.name.clone()) else { return false };
    let mut merged = soundcraft_midi::Sequence::default();
    let mut notes = Vec::new();
    {
        let t = TimeCtx::of(s);
        for c in s.track(track).into_iter().flat_map(|tr| tr.clips()).filter(|c| !c.muted) {
            let from = merged.notes.len();
            let Some(clip_end) = add_whole_notes(&mut merged, c, range, t) else { continue };
            notes.extend(merged.notes.drain(from..).map(|note| ClipNote { note, clip: c.id, clip_end, muted: false }));
        }
    }
    end_overlong_notes(&mut notes);
    merged.notes = notes.into_iter().map(|n| n.note).collect();
    // Not `Sequence::sort`: notes that start together on one pitch keep their order, as in `cmd::midi::sort_tracked`.
    merged.notes.sort_by_key(|n| (n.start, n.pitch));
    merged.ctrls.sort_by_key(|c| c.tick);
    merged.sysex.sort_by_key(|e| e.tick);
    let id = s.new_clip_id();
    place_clip(s, track, Clip::midi(id, name, range.start, range.len(), merged));
    true
}

/// Add to `into`, a sequence that starts where `range` does, what the MIDI clip `c` holds within
/// `range`. The caller sorts it.
pub(crate) fn add_midi_part(into: &mut soundcraft_midi::Sequence, c: &Clip, range: Range, t: TimeCtx<'_>) {
    let from = into.notes.len();
    if let Some(end) = add_whole_notes(into, c, range, t) {
        for n in into.notes.iter_mut().skip(from) {
            n.length = n.length.min(end - n.start);
        }
    }
}

/// [`add_midi_part`], but a note that is longer than the part keeps its length. Returns the tick where
/// the part ends in `into`.
fn add_whole_notes(into: &mut soundcraft_midi::Sequence, c: &Clip, range: Range, t: TimeCtx<'_>) -> Option<i64> {
    let part = part_of(c, range, t)?;
    let base = t.ticks(range.start);
    let at = t.ticks(range.start.saturating_add(part.start)).saturating_sub(base);
    let len = t.ticks(range.start.saturating_add(part.end())).saturating_sub(base).saturating_sub(at);
    let ClipContent::Midi { sequence } = part.content else { return None };
    for mut n in sequence.notes.into_iter().filter(|n| (0..len).contains(&n.start)) {
        n.start += at;
        into.notes.push(n);
    }
    for mut c in sequence.ctrls.into_iter().filter(|c| (0..len).contains(&c.tick)) {
        c.tick += at;
        into.ctrls.push(c);
    }
    for mut e in sequence.sysex.into_iter().filter(|e| (0..len).contains(&e.tick)) {
        e.tick += at;
        into.sysex.push(e);
    }
    Some(at.saturating_add(len))
}

/// Insert `clips` (positions relative to 0) at `at`. Overwrites what's underneath, from the first
/// clip to the last with the gaps between them, unless `shuffle`, which first makes room for
/// `length` (see [`make_room`], whose refusal it returns).
/// Returns the ids of the new clips, in the order of `clips`: what `clips` have by their ids, such
/// as Clip Effects, is for the caller to give them.
pub fn paste(s: &mut Session, track: TrackId, at: Samples, clips: &[Clip], length: Samples, shuffle: bool) -> Result<Vec<ClipId>, &'static str> {
    let length = length.max(clips.iter().map(Clip::end).max().unwrap_or(0));
    if shuffle {
        make_room(s, track, at, length)?;
    } else if let (Some(first), Some(last)) = (clips.iter().map(|c| c.start).min(), clips.iter().map(Clip::end).max()) {
        clear_range(s, track, Range::new(at + first, at + last), false);
    }
    Ok(paste_each(s, track, at, clips))
}

/// Insert `clips` (positions relative to 0) at `at`, overwriting only what each of them covers.
/// Returns the ids of the new clips, in the order of `clips`.
pub fn paste_each(s: &mut Session, track: TrackId, at: Samples, clips: &[Clip]) -> Vec<ClipId> {
    let mut ids = Vec::new();
    let mut placed = Vec::new();
    for c in clips {
        let mut nc = c.clone();
        nc.id = s.new_clip_id();
        nc.start += at;
        ids.push(nc.id);
        placed.push((track, nc));
    }
    // Clear every destination first, so pasted clips that overlap (crossfades) keep each other.
    put_clips(s, placed);
    ids
}

/// Place one clip, overwriting whatever it covers except time- and edit-locked clips, which it
/// overlaps (see [`clear_range`]). A recorded take is placed with [`place_take`] instead.
pub fn place_clip(s: &mut Session, track: TrackId, clip: Clip) {
    clear_range(s, track, clip.range(), false);
    if let Some(pl) = s.track_mut(track).and_then(|t| t.playlist_mut()) {
        pl.clips.push(clip);
        pl.sort();
    }
}

/// Place a recorded take, overwriting whatever it covers, time- and edit-locked clips included: a
/// locked clip is cut at the take's edges ([`clear_all_range`]) and the covered part goes, so the
/// two never play together. The pieces left keep their lock and their positions. Returns whether
/// the take cut into a locked clip. Whether an audio take may change an edit-locked clip is the
/// caller's decision: see [`crate::io::OverEditLocked`]; a MIDI take is recorded into an edit-locked
/// MIDI clip instead ([`record_midi_take`]).
pub fn place_take(s: &mut Session, track: TrackId, clip: Clip) -> bool {
    let cut = holds_locked(s, track, clip.range());
    clear_all_range(s, track, clip.range(), false);
    if let Some(pl) = s.track_mut(track).and_then(|t| t.playlist_mut()) {
        pl.clips.push(clip);
        pl.sort();
    }
    cut
}

/// Record a MIDI take into the edit-locked MIDI clips it covers. An edit lock keeps a clip from being
/// cut, moved or trimmed, but recording into it is allowed: inside such a clip the take replaces the
/// clip's notes, controller and SysEx events over the recorded range, and the clip keeps its id, place,
/// name and lock. A note of the clip that starts before the take and still sounds when it begins is
/// ended there. Any other clip over the recorded range (one laid over the locked clip) is cut around
/// the take, as [`place_take`] cuts it. The take is cut where an edit-locked clip starts or ends inside
/// it; a note of the take that sounds across such an edge goes on from there in the next piece. The
/// parts of the take outside every edit-locked clip are placed as [`place_take`] places a take.
/// A muted edit-locked MIDI clip does not play, so the two never sound together: it is left whole,
/// neither recorded into nor cut, and the take goes over it.
/// Returns the ids of the clips that received the take (the edit-locked clips recorded into, then the
/// new clips), and how many pieces of the take cut a time-locked clip.
pub fn record_midi_take(s: &mut Session, track: TrackId, take: Clip) -> (Vec<ClipId>, usize) {
    let range = take.range();
    // Set the muted edit-locked MIDI clips aside while the take is placed: nothing here touches them.
    let is_midi = matches!(take.content, ClipContent::Midi { .. });
    let muted = take_out(s, track, |c| {
        is_midi && c.muted && c.edit_locked && matches!(c.content, ClipContent::Midi { .. }) && c.start < range.end && c.end() > range.start
    });
    let recorded = record_into_locked(s, track, take);
    put_back(s, track, muted);
    recorded
}

/// Remove the clips `pick` names from `track`'s active playlist and return them.
fn take_out(s: &mut Session, track: TrackId, pick: impl Fn(&Clip) -> bool) -> Vec<Clip> {
    let mut out = Vec::new();
    if let Some(pl) = s.track_mut(track).and_then(|t| t.playlist_mut()) {
        pl.clips.retain(|c| {
            let picked = pick(c);
            if picked {
                out.push(c.clone());
            }
            !picked
        });
    }
    out
}

/// Return clips [`take_out`] removed to `track`'s active playlist.
fn put_back(s: &mut Session, track: TrackId, clips: Vec<Clip>) {
    if !clips.is_empty()
        && let Some(pl) = s.track_mut(track).and_then(|t| t.playlist_mut())
    {
        pl.clips.extend(clips);
        pl.sort();
    }
}

/// [`record_midi_take`] with the muted edit-locked clips out of the way.
fn record_into_locked(s: &mut Session, track: TrackId, take: Clip) -> (Vec<ClipId>, usize) {
    let range = take.range();
    let hosts: Vec<(ClipId, Samples, Samples)> = s.track(track).map_or_else(Vec::new, |t| {
        t.clips()
            .iter()
            .filter(|c| c.edit_locked && matches!(c.content, ClipContent::Midi { .. }) && c.start < range.end && c.end() > range.start)
            .map(|c| (c.id, c.start, c.end()))
            .collect()
    });
    if hosts.is_empty() || !matches!(take.content, ClipContent::Midi { .. }) {
        let id = take.id;
        let cut = usize::from(place_take(s, track, take));
        return (vec![id], cut);
    }
    // Cut the take where an edit-locked clip starts or ends inside it.
    let mut cuts: Vec<Samples> = hosts.iter().flat_map(|h| [h.1, h.2]).filter(|at| *at > range.start && *at < range.end).collect();
    cuts.sort_unstable();
    cuts.dedup();
    let ids: Vec<ClipId> = cuts.iter().map(|_| s.new_clip_id()).collect();
    let tempo = s.tempo.clone();
    let t = TimeCtx { tempo: &tempo, sr: s.sample_rate };
    let mut pieces = Vec::with_capacity(cuts.len() + 1);
    let mut rest = take;
    for (at, id) in cuts.iter().zip(ids) {
        let Some((left, right)) = split_take(&rest, *at, id, t) else { continue };
        split_performance(&mut s.midi_originals, &rest, *at, id, t);
        pieces.push(left);
        rest = right;
    }
    pieces.push(rest);
    let (mut into, mut placed, mut cut) = (Vec::new(), Vec::new(), 0);
    for piece in pieces {
        let (from, to) = (piece.start, piece.end());
        let inside: Vec<ClipId> = hosts.iter().filter(|h| h.1 <= from && h.2 >= to).map(|h| h.0).collect();
        let Some(first) = inside.first().copied() else {
            placed.push(piece.id);
            cut += usize::from(place_take(s, track, piece));
            continue;
        };
        // Every other clip over the piece (pieces end at each edit-locked clip's edges, so these
        // hold none) is cut around it, as `place_take` would: set the hosts aside meanwhile.
        let set_aside = take_out(s, track, |c| inside.contains(&c.id));
        cut += usize::from(holds_locked(s, track, piece.range()));
        clear_all_range(s, track, piece.range(), false);
        put_back(s, track, set_aside);
        let ClipContent::Midi { sequence: new } = &piece.content else { continue };
        let played = s.midi_originals.remove(&piece.id.0);
        let mut performances = std::mem::take(&mut s.midi_originals);
        let Some(pl) = s.track_mut(track).and_then(|tr| tr.playlist_mut()) else {
            s.midi_originals = performances;
            continue;
        };
        // Clips overlapping one another can both hold the range: each gives way, the first takes the notes.
        for id in &inside {
            let Some(host) = pl.clip_mut(*id) else { continue };
            let origin = t.ticks(host.start);
            let (a, b) = (t.ticks(from) - origin, t.ticks(to) - origin);
            let ClipContent::Midi { sequence } = &mut host.content else { continue };
            let takes_notes = (*id == first).then_some(new);
            // A kept performance gives way with the notes, so Restore Performance brings back what was recorded.
            if performances.contains_key(&id.0) || (takes_notes.is_some() && played.is_some()) {
                let kept = performances.entry(id.0).or_insert_with(|| sequence.clone());
                record_over(kept, takes_notes.map(|new| played.as_ref().unwrap_or(new)), a, b);
            }
            record_over(sequence, takes_notes, a, b);
        }
        s.midi_originals = performances;
        if !into.contains(&first) {
            into.push(first);
        }
    }
    into.extend(placed);
    (into, cut)
}

/// Replace what a clip's `sequence` holds from tick `a` to tick `b` of the clip with `new`, a take that starts at `a`,
/// or with nothing. A note that starts before `a` and still sounds there is ended there.
fn record_over(sequence: &mut Sequence, new: Option<&Sequence>, a: i64, b: i64) {
    sequence.notes.retain(|n| n.start < a || n.start >= b);
    for n in sequence.notes.iter_mut().filter(|n| n.start < a && n.end() > a) {
        n.length = a - n.start;
    }
    sequence.ctrls.retain(|c| c.tick < a || c.tick >= b);
    sequence.sysex.retain(|e| e.tick < a || e.tick >= b);
    let Some(new) = new else { return };
    sequence.notes.extend(new.notes.iter().map(|n| {
        let mut n = *n;
        n.start += a;
        n.length = n.length.min(b - n.start).max(1);
        n
    }));
    sequence.ctrls.extend(new.ctrls.iter().map(|c| {
        let mut c = *c;
        c.tick += a;
        c
    }));
    sequence.sysex.extend(new.sysex.iter().map(|e| {
        let mut e = e.clone();
        e.tick += a;
        e
    }));
    sequence.sort();
}

/// [`split_clip`] for a MIDI take: a note sounding across `at` ends there in the left piece and goes
/// on from `at` to its end in the right one, so what was played is kept on both sides of the cut.
fn split_take(take: &Clip, at: Samples, new_id: ClipId, t: TimeCtx<'_>) -> Option<(Clip, Clip)> {
    let (mut left, mut right) = split_clip(take, at, new_id, t)?;
    if let (ClipContent::Midi { sequence: whole }, ClipContent::Midi { sequence: ls }, ClipContent::Midi { sequence: rs }) =
        (&take.content, &mut left.content, &mut right.content)
    {
        let cut = t.ticks(at) - t.ticks(take.start);
        for n in ls.notes.iter_mut().filter(|n| n.end() > cut) {
            n.length = cut - n.start;
        }
        rs.notes.extend(whole.notes.iter().filter(|n| n.start < cut && n.end() > cut).map(|n| {
            let mut tail = *n;
            tail.length = n.end() - cut;
            tail.start = 0;
            tail
        }));
        rs.sort();
    }
    Some((left, right))
}

/// End the notes that are still held at `at` there, for an edit that puts other material after it:
/// they would ring over it. Both a note whose clip goes on past `at` and one that rings on after
/// its clip. With `keep_locked`, time- and edit-locked clips stay as they are. The notes kept for
/// Restore Performance end there too, or restoring would bring a held one back.
pub(crate) fn end_held_notes(s: &mut Session, track: TrackId, at: Samples, keep_locked: bool) {
    let Some(tr) = s.track(track) else { return };
    let ended = held_notes_ended(s, tr, at, keep_locked);
    let mut performed = tr.clone();
    let mut any = false;
    for c in performed.playlist_mut().into_iter().flat_map(|pl| &mut pl.clips) {
        if let (Some(played), ClipContent::Midi { sequence }) = (s.midi_originals.get(&c.id.0), &mut c.content) {
            sequence.clone_from(played);
            any = true;
        }
    }
    let performed = if any { held_notes_ended(s, &performed, at, keep_locked) } else { Vec::new() };
    for (id, i, note) in ended {
        if let Some(ClipContent::Midi { sequence }) = s.find_clip_mut(id).map(|c| &mut c.content)
            && let Some(n) = sequence.notes.get_mut(i)
        {
            *n = note;
        }
    }
    for (id, i, note) in performed {
        if let Some(n) = s.midi_originals.get_mut(&id.0).and_then(|played| played.notes.get_mut(i)) {
            *n = note;
        }
    }
}

/// The notes of `tr` that are still held at `at`, as they are when they end there: each one's clip and
/// its place in the clip's sequence. Also one that a note starting right at `at` takes over from: the edit may
/// take that one away. See [`end_held_notes`].
fn held_notes_ended(s: &Session, tr: &Track, at: Samples, keep_locked: bool) -> Vec<(ClipId, usize, soundcraft_midi::Note)> {
    let mut ended = Vec::new();
    let t = TimeCtx::of(s);
    let ringing = soundcraft_mix::notes_ringing_up_to(s, tr, at);
    for c in tr.clips().iter().filter(|c| !(keep_locked && locked(c)) && c.start < at) {
        let ClipContent::Midi { sequence } = &c.content else { continue };
        let end = t.ticks(at).saturating_sub(t.ticks(c.start));
        let cut = at < c.end();
        for (i, n) in sequence.notes.iter().enumerate().filter(|(i, n)| n.start < end && (cut || ringing.contains(&(c.id, *i)))) {
            let mut short = *n;
            soundcraft_mix::end_note_at(s, tr, &mut short, end);
            if short.length != n.length {
                ended.push((c.id, i, short));
            }
        }
    }
    ended
}

/// Place a recorded MIDI take. A note that is still held where the take begins ends there, rather
/// than ringing over what was just played, whether the take cuts into its clip or comes after it.
/// Locked clips stay as they are.
pub fn place_midi_take(s: &mut Session, track: TrackId, take: Clip) {
    end_held_notes(s, track, take.start, true);
    place_clip(s, track, take);
}

/// Place `clip`, a copy of what `from` holds on the same track, as [`place_clip`] does. With
/// Automation Follows Edit the automation under `from` is copied with it, as [`copy_clips`] does.
/// Where the tempo differs, each point keeps its musical place in the copy, as its notes do.
/// Returns whether automation that was already there was replaced.
pub fn place_copy(s: &mut Session, track: TrackId, from: Range, clip: Clip) -> bool {
    let mut points = copy_automation(s, track, from);
    let samples = |tick| s.tempo.tick_to_samples(tick, s.sample_rate);
    let tick = |at| s.tempo.samples_to_ticks(at, s.sample_rate);
    let moved = tick(clip.start).saturating_sub(tick(from.start));
    let last = clip.length.saturating_sub(1).max(0);
    for (_, p) in &mut points {
        let to = tick(from.start.saturating_add(p.at)).saturating_add(moved);
        let at = samples(to).saturating_sub(clip.start);
        // Up to two ticks away is only the rounding to ticks: at the same tempo a point stays put.
        if at.saturating_sub(p.at).abs() > samples(to.saturating_add(2)).saturating_sub(samples(to)) {
            p.at = at;
        }
        p.at = p.at.clamp(0, last);
    }
    let mut replaced = false;
    if let Some(t) = s.track_mut(track) {
        let params: HashSet<&AutoParam> = points.iter().map(|(param, _)| param).collect();
        for param in params {
            let lane = t.lane_mut(param);
            replaced |= lane.points.iter().any(|p| clip.range().contains(p.at));
            lane.clear_range(clip.start, clip.end());
        }
    }
    put_automation(s, track, clip.start, &points);
    place_clip(s, track, clip);
    replaced
}
/// Insert silence: shift material at/after `range.start` right by the range length (Insert Time;
/// Shuffle mode edits use [`make_room`]).
pub fn insert_silence(s: &mut Session, track: TrackId, range: Range) {
    if range.is_empty() {
        return;
    }
    separate_at(s, track, range.start);
    shift_from(s, track, range.start, range.len());
}

/// Move every clip that starts at or after `from` by `by`, locked or not.
pub fn shift_from(s: &mut Session, track: TrackId, from: Samples, by: Samples) {
    if let Some(pl) = s.track_mut(track).and_then(|t| t.playlist_mut()) {
        for c in pl.clips.iter_mut().filter(|c| c.start >= from) {
            c.start = c.start.saturating_add(by);
        }
    }
}

/// Takes the time `range` out of a lane, as Cut Time does with the clips: what comes after it moves up to its start,
/// and what is heard on either side keeps its values. The points inside go.
pub fn cut_time_from_lane(l: &mut AutomationLane, range: Range) {
    let edges = (!steady_over(l, range)).then(|| (l.value_at(range.start.saturating_sub(1), 0.0), l.value_at(range.end, 0.0)));
    l.clear_range(range.start, range.end);
    l.shift_from(range.end, -range.len());
    if let Some((before, after)) = edges {
        if range.start > 0 {
            l.set_point(range.start - 1, before);
        }
        l.set_point(range.start, after);
    }
}

/// [`cut_time_from_lane`] for a Shuffle ripple: what comes after `range` moves up only as far as `lock`, and from there
/// on the lane stays as it was.
fn close_up_lane(l: &mut AutomationLane, range: Range, lock: Samples) {
    let behind = l.points.split_off(l.points.partition_point(|p| p.at < lock));
    if let (Some(next), Some(last)) = (behind.first().copied(), l.points.last().copied())
        && next.value != last.value
    {
        // Read off the whole lane, as the point after the lock shapes the curve before it.
        l.points.push(next);
        let edge = lock.saturating_sub(1).max(range.end);
        let (before, after) = (l.value_at(edge, 0.0), l.value_at(lock, 0.0));
        l.points.pop();
        l.set_point(edge, before);
        cut_time_from_lane(l, range);
        l.set_point(lock, after);
    } else {
        cut_time_from_lane(l, range);
    }
    let end = l.points.last().map_or(Samples::MIN, |p| p.at);
    l.points.extend(behind.into_iter().filter(|p| p.at > end));
}

/// Puts the time `range` into a lane, as Insert Time does with the clips: what was at its start or later moves to its
/// end, and what is heard on either side keeps its values. The new time has the value there was at its start.
pub fn insert_time_in_lane(l: &mut AutomationLane, range: Range) {
    let held = (!steady_over(l, Range::new(range.start, range.start))).then(|| l.value_at(range.start, 0.0));
    l.shift_from(range.start, range.len());
    if let Some(held) = held {
        l.set_point(range.start, held);
        l.set_point(range.end, held);
    }
}

/// Whether a lane has no points in `range` and keeps one value from the point before it to the one after it.
fn steady_over(l: &AutomationLane, range: Range) -> bool {
    let before = l.points.iter().rev().find(|p| p.at < range.start);
    let after = l.points.iter().find(|p| p.at >= range.start);
    match (before, after) {
        (_, Some(after)) if after.at < range.end => false,
        (Some(before), Some(after)) => before.value == after.value,
        _ => true,
    }
}

/// Time- or edit-locked: the clip doesn't move, and Shuffle stops at it.
pub fn locked(c: &Clip) -> bool {
    c.time_locked || c.edit_locked
}

/// A clip's place on its track, for working out Shuffle layouts without touching the clips.
#[derive(Clone, Copy)]
struct Span {
    id: ClipId,
    start: Samples,
    end: Samples,
    locked: bool,
}

fn spans(clips: &[Clip]) -> Vec<Span> {
    clips.iter().map(|c| Span { id: c.id, start: c.start, end: c.end(), locked: locked(c) }).collect()
}

/// Shuffle mode's ripple: the spans from `from` on move by `by`, up to the first locked one, which
/// stays put with everything after it. A move left stops at the session start, keeping their
/// spacing. Returns how far they moved and where the lock is (`Samples::MAX` when none).
fn ripple_spans(spans: &mut [Span], from: Samples, by: Samples) -> (Samples, Samples) {
    let lock = spans.iter().filter(|c| c.locked && c.start >= from).map(|c| c.start).min().unwrap_or(Samples::MAX);
    let moves = |c: &Span| c.start >= from && c.start < lock;
    let floor = spans.iter().filter(|c| moves(c)).map(|c| c.start).min().unwrap_or(0).max(0);
    let by = by.max(-floor);
    for c in spans.iter_mut().filter(|c| moves(c)) {
        c.start = c.start.saturating_add(by);
        c.end = c.end.saturating_add(by);
    }
    (by, lock)
}

/// [`ripple_spans`] on a track's clips.
fn ripple(s: &mut Session, track: TrackId, from: Samples, by: Samples) -> (Samples, Samples) {
    let Some(pl) = s.track_mut(track).and_then(|t| t.playlist_mut()) else { return (0, Samples::MAX) };
    let mut sp = spans(&pl.clips);
    let moved = ripple_spans(&mut sp, from, by);
    for (c, n) in pl.clips.iter_mut().zip(&sp) {
        c.start = n.start;
    }
    pl.sort();
    moved
}

/// Automation Follows Edit for a Shuffle ripple (`moved` from [`ripple`]): the points from `from`
/// up to the lock move with the clips, and the points in the span that goes away go: before
/// `from` when material closes up, or just before the lock when it moves towards one, so no point
/// crosses into the locked clip. `clips` is where the clips that move were; what is heard at their
/// edges stays (see [`move_automation`]). `prepare` can take the departing clip's points after those
/// levels are read. It also runs when nothing closes up.
fn follow_automation(
    s: &mut Session,
    track: TrackId,
    from: Samples,
    (by, lock): (Samples, Samples),
    clips: &[Range],
    mut prepare: impl FnMut(&mut AutomationLane),
) {
    if by == 0 {
        if s.edit.automation_follows_edit
            && let Some(t) = s.track_mut(track)
        {
            for l in &mut t.automation {
                prepare(l);
            }
        }
        return;
    }
    let moving = clips.iter().filter(|c| c.start >= from && c.start < lock);
    let edges: Vec<Samples> = moving.flat_map(|c| [c.start, c.end.saturating_sub(1)]).collect();
    move_automation(s, track, (from, lock), &edges, prepare, |at| Some(at.saturating_add(by)));
}

/// [`follow_automation`] for the clips of one run of a Shuffle nudge, `moved` by start, each as where it was, where it is
/// now and whether it is MIDI. The points under a clip move with it, under a MIDI clip with its notes (see
/// [`curve_with_notes`]), and those between clips and behind the last one with the clip before them. Those the next clip
/// or the lock closes over go.
pub fn follow_nudge_automation(s: &mut Session, track: TrackId, (from, lock): (Samples, Samples), moved: &[(Range, Range, bool)]) {
    let tempo = s.tempo.clone();
    let t = TimeCtx { tempo: &tempo, sr: s.sample_rate };
    // For each clip, the one that ends last among it and those before it.
    let last: Vec<usize> = moved
        .iter()
        .enumerate()
        .scan((0, Samples::MIN), |far, (i, m)| {
            if m.0.end >= far.1 {
                *far = (i, m.0.end);
            }
            Some(far.0)
        })
        .collect();
    let place = |at: Samples| {
        let i = moved.partition_point(|m| m.0.start <= at);
        let Some(&furthest) = i.checked_sub(1).and_then(|i| last.get(i)) else {
            return moved.first().map(|(was, now, _)| at.saturating_add(now.start.saturating_sub(was.start)));
        };
        // The latest clip over `at`; none starts its search before the one that ends last.
        let ends_past = |j: &usize| last.get(*j).and_then(|&k| moved.get(k)).is_some_and(|m| m.0.end > at);
        let under = (0..i).rev().take_while(ends_past).filter_map(|j| moved.get(j)).find(|m| m.0.end > at);
        if let Some(&(was, now, midi)) = under {
            if !midi {
                return Some(at.saturating_add(now.start.saturating_sub(was.start)));
            }
            // The last sample stays the last one.
            let last = now.len().saturating_sub(1);
            let there = note_place((t, was.start), (t, now.start))(at.saturating_sub(was.start));
            return Some(now.start.saturating_add(if at >= was.end.saturating_sub(1) { last } else { there.min(last) }));
        }
        let (was, now, _) = moved.get(furthest)?;
        let there = at.saturating_add(now.end.saturating_sub(was.end));
        moved.get(i).is_none_or(|next| there < next.1.start).then_some(there)
    };
    // Of a clip that starts under a locked one only the part past it moves.
    let reaching = moved.iter().filter(|(was, ..)| was.end > from);
    let edges: Vec<Samples> = reaching.flat_map(|(was, ..)| [was.start.max(from), was.end.saturating_sub(1)]).collect();
    // A ramp under a MIDI clip that crosses a tempo change needs a point there to stay with the notes.
    let with_notes = |l: &mut AutomationLane| {
        if l.points.windows(2).all(|p| matches!(p, [a, b] if a.value == b.value)) {
            return;
        }
        for (was, now, _) in moved.iter().filter(|m| m.2) {
            let curve = curve_over(l, was.start, was.end);
            for p in with_tempo_points(&curve, &l.param, (t, was.start), (t, now.start)) {
                let at = was.start.saturating_add(p.at);
                if p.at > 0 && p.at < was.len().saturating_sub(1) && at < lock {
                    l.set_point(at, p.value);
                }
            }
        }
    };
    move_automation(s, track, (from, lock), &edges, with_notes, place);
}

/// Automation Follows Edit for material that moves on `track`, from `from` up to `lock` (`Samples::MAX` when none): each
/// point there goes to `place` of its time, and goes where that is `None` or reaches the lock, as do the points that the
/// material closes over before `from`. `prepare` runs after the original levels are read. What is heard stays:
/// just before what moves or closes up, at the lock, and at the `edges` of the material, times before the move, each where
/// `place` puts it.
fn move_automation(
    s: &mut Session,
    track: TrackId,
    (from, lock): (Samples, Samples),
    edges: &[Samples],
    mut prepare: impl FnMut(&mut AutomationLane),
    place: impl Fn(Samples) -> Option<Samples>,
) {
    if !s.edit.automation_follows_edit {
        return;
    }
    let Some(t) = s.track_mut(track) else { return };
    let to = |at| place(at).filter(|there| lock == Samples::MAX || *there < lock);
    // Where what moves or closes up begins.
    let start = from.min(place(from).unwrap_or(from));
    for l in t.automation.iter_mut().filter(|l| !l.points.is_empty()) {
        let mut heard = Vec::new();
        if start > 0 {
            heard.push((start - 1, l.value_at(start - 1, 0.0)));
        }
        heard.extend(edges.iter().filter_map(|&at| to(at).map(|there| (there, l.value_at(at, 0.0)))));
        if lock != Samples::MAX {
            heard.push((lock, l.value_at(lock, 0.0)));
        }
        heard.retain(|h| h.0 >= 0);
        prepare(l);
        let (mut moving, mut points): (Vec<_>, Vec<_>) = std::mem::take(&mut l.points).into_iter().partition(|p| p.at >= from && p.at < lock);
        points.retain(|p| p.at < start || p.at >= from);
        moving.retain(|p| to(p.at).is_some());
        // Two that fall on one sample, as under a MIDI clip that got shorter, stay a sample apart.
        place_points(&mut moving, |p| &mut p.at, |at| to(at).unwrap_or(at));
        moving.retain(|p| lock == Samples::MAX || p.at < lock);
        points.extend(moving);
        points.sort_by_key(|p| p.at);
        points.dedup_by_key(|p| p.at);
        l.points = points;
        keep_levels(l, &heard);
    }
}

/// Adds a point at each of `heard` (a time and the level there) where the lane would be heard at another level: one at a
/// time, as each can change the others.
fn keep_levels(l: &mut AutomationLane, heard: &[(Samples, f32)]) {
    if let (true, Some(&(at, v))) = (l.points.is_empty(), heard.first()) {
        l.set_point(at, v);
    }
    for _ in 0..heard.len() {
        let Some(&(at, v)) = heard.iter().find(|&&(at, v)| (l.value_at(at, 0.0) - v).abs() > 1e-4) else { break };
        l.set_point(at, v);
    }
}

/// [`follow_automation`] for material that is deleted: what closes up keeps its values, and so does what stays.
fn close_up_automation(s: &mut Session, track: TrackId, from: Samples, (by, lock): (Samples, Samples)) {
    if !s.edit.automation_follows_edit || by >= 0 {
        return;
    }
    let Some(t) = s.track_mut(track) else { return };
    for l in &mut t.automation {
        close_up_lane(l, Range::new(from.saturating_add(by), from), lock);
    }
}

/// [`follow_automation`] for a Shuffle trim: the points from `from` (the cut, or the clip's start when it comes out)
/// up to the clip's old end move by `head` with its audio, and those from there up to the lock by `by`, each by where it
/// was before the trim. The points under a trimmed head or the last `-tail` of the clip go, but where only the end is
/// trimmed and nothing after it moves the lane stays as it is. Each stretch that moves by its own amount (before the clip,
/// its kept audio, what was after it up to the lock, and the lock on) keeps the values heard at its edges, as for
/// [`cut_time_from_lane`], so every sample that stays is heard at the level it had. The new audio of an edge pulled out
/// has the clip's level at that edge.
fn follow_trim_automation(
    s: &mut Session,
    track: TrackId,
    (from, end): (Samples, Samples),
    (head, tail, by, lock): (Samples, Samples, Samples, Samples),
) {
    if !s.edit.automation_follows_edit || (head == 0 && by == 0) {
        return;
    }
    // The clip starts here.
    let start = from.saturating_add(head.min(0));
    // What was after the clip moving right goes up to the lock and no further: the rest of it is silence, as a clip
    // there could not move, and it would land on the locked clip.
    let reach = if by > 0 && lock != Samples::MAX { lock.saturating_sub(by).max(end) } else { lock };
    // The stretches of the old timeline that stay, each with how far it moves.
    let kept = [(Samples::MIN, start, 0), (from, end.saturating_add(tail.min(0)).max(from), head), (end, reach, by), (lock, Samples::MAX, 0)];
    let Some(t) = s.track_mut(track) else { return };
    for l in t.automation.iter_mut().filter(|l| !l.points.is_empty()) {
        // What is heard at the edges of each stretch, and where that is after the trim.
        let mut edges = Vec::new();
        for &(a, b, by) in kept.iter().filter(|k| k.0 < k.1) {
            if a != Samples::MIN {
                edges.push((a.saturating_add(by), l.value_at(a, 0.0)));
            }
            if b != Samples::MAX {
                edges.push((b.saturating_sub(1).saturating_add(by), l.value_at(b.saturating_sub(1), 0.0)));
            }
        }
        if head > 0 {
            edges.push((start, l.value_at(from, 0.0)));
        }
        if tail > 0 {
            let last = end.saturating_sub(1);
            edges.push((last.saturating_add(head).saturating_add(tail), l.value_at(last, 0.0)));
        }
        edges.retain(|e| e.0 >= 0);
        if head < 0 {
            l.clear_range(from.saturating_add(head), from);
        }
        if tail < 0 {
            l.clear_range(end.saturating_add(tail).max(from), end);
        }
        l.clear_range(reach, lock);
        for p in l.points.iter_mut().filter(|p| p.at >= from && p.at < lock) {
            p.at = p.at.saturating_add(if p.at < end { head } else { by });
        }
        l.points.sort_by_key(|p| p.at);
        l.points.dedup_by_key(|p| p.at);
        keep_levels(l, &edges);
    }
}

/// [`move_clips`] to other tracks at the same time. No clip changes its time, so there is nothing for Shuffle to ripple,
/// and with Automation Follows Edit the curves go along the same way in every Edit mode: the clips' automation replaces
/// what the destination had there, except under a locked clip, which stays with its curve on either track. A lane that the
/// destination can't take (see `refused_lanes`) stays on the track the clip leaves, and the destination keeps what it has
/// of that lane. Returns how many clips moved, and how many automation lanes didn't come along.
pub fn move_clips_across(s: &mut Session, ids: &[ClipId], dest: &[(TrackId, TrackId)]) -> (usize, usize) {
    let follow = s.edit.automation_follows_edit;
    move_clips_with(s, ids, 0, (dest, None), follow)
}

/// Breakpoints copied with clip `c` from `was`, counted from its start, stay with its notes when it is a MIDI clip.
fn automation_with_notes(s: &Session, c: &Clip, was: Samples, points: &mut Vec<(AutoParam, AutomationPoint)>) {
    if !matches!(c.content, ClipContent::Midi { .. }) {
        return;
    }
    let mut lanes: Vec<Vec<_>> = points.chunk_by(|a, b| a.0 == b.0).map(<[_]>::to_vec).collect();
    for lane in &mut lanes {
        let Some(param) = lane.first().map(|(param, _)| param.clone()) else { continue };
        let curve: Vec<AutomationPoint> = lane.iter().map(|(_, p)| *p).collect();
        let curve = with_tempo_points(&curve, &param, (TimeCtx::of(s), was), (TimeCtx::of(s), c.start));
        *lane = curve.into_iter().map(|p| (param.clone(), p)).collect();
        curve_with_notes(lane, |(_, p)| &mut p.at, (TimeCtx::of(s), was), (TimeCtx::of(s), c.start));
        // A point on the last samples of the clip can be rounded past its end. It still sets the value there.
        for (_, p) in lane.iter_mut() {
            p.at = p.at.min(c.length.saturating_sub(1));
        }
        lane.dedup_by(|later, p| {
            later.1.at == p.1.at && {
                p.1.value = later.1.value;
                true
            }
        });
    }
    *points = lanes.concat();
}

fn put_automation(s: &mut Session, track: TrackId, origin: Samples, points: &[(AutoParam, AutomationPoint)]) {
    let Some(t) = s.track_mut(track) else { return };
    for (param, p) in points {
        t.lane_mut(param).set_point(origin.saturating_add(p.at), p.value);
    }
}

/// Automation that doesn't come along with its clip: the lanes, each with the track it is on.
type LeftOut = HashSet<(TrackId, AutoParam)>;

/// The lanes of track `from` that track `to` can't take (see `leave_out`).
fn refused_lanes(s: &Session, (from, to): (TrackId, TrackId)) -> HashSet<AutoParam> {
    let (Some(f), Some(t)) = (s.track(from), s.track(to)) else { return HashSet::new() };
    let used = f.automation.iter().filter(|l| !l.points.is_empty());
    used.map(|l| &l.param).filter(|param| crate::cmd::takes_no_automation(t, param)).cloned().collect()
}

/// Takes out of the `points` of a clip that goes from one track to another those that can't come along. The plug-in there
/// can have another parameter under the same id: none go on one that it marks as not automatable, or on an empty lane while
/// it is switched off after a crash.
fn leave_out(s: &Session, (from, to): (TrackId, TrackId), points: &mut Vec<(AutoParam, AutomationPoint)>, left_out: &mut LeftOut) {
    let Some(t) = s.track(to) else { return };
    let params: HashSet<&AutoParam> = points.iter().map(|(param, _)| param).collect();
    let refused: HashSet<AutoParam> = params.into_iter().filter(|param| crate::cmd::takes_no_automation(t, param)).cloned().collect();
    points.retain(|(param, _)| !refused.contains(param));
    left_out.extend(refused.into_iter().map(|param| (from, param)));
}

/// A lane's curve over `[start, end)`, timed from `start`: its value at `start`, the points inside
/// and its value on the last sample, so writing it elsewhere plays back the same values.
pub fn curve_over(l: &AutomationLane, start: Samples, end: Samples) -> Vec<AutomationPoint> {
    let (_, _, def) = l.param.range();
    let last = end.saturating_sub(1);
    let mut out = vec![AutomationPoint { at: 0, value: l.value_at(start, def) }];
    out.extend(l.points.iter().filter(|p| p.at > start && p.at < last).map(|p| AutomationPoint { at: p.at.saturating_sub(start), value: p.value }));
    if last > start {
        out.push(AutomationPoint { at: last.saturating_sub(start), value: l.value_at(last, def) });
    }
    out
}

/// Automation Follows Edit outside Shuffle, for material that leaves `[start, end)` on `track`:
/// each lane with points inside loses them and keeps its values at the two edges, so the span
/// becomes a straight line between them and the curve outside stays as it was. The lanes in `stay`
/// keep theirs.
pub fn flatten_automation(s: &mut Session, track: TrackId, start: Samples, end: Samples, stay: &HashSet<AutoParam>) {
    if !s.edit.automation_follows_edit || end <= start {
        return;
    }
    let Some(t) = s.track_mut(track) else { return };
    for l in &mut t.automation {
        if stay.contains(&l.param) || !l.points.iter().any(|p| p.at >= start && p.at < end) {
            continue;
        }
        let (_, _, def) = l.param.range();
        let (first, last) = (l.value_at(start, def), l.value_at(end, def));
        l.clear_range(start, end);
        l.set_point(start, first);
        if l.points.binary_search_by(|p| p.at.cmp(&end)).is_err() {
            l.set_point(end, last);
        }
    }
}

/// The parts of `[start, end)` on `track` that no time- or edit-locked clip covers, in order.
/// [`clear_range`] leaves those clips whole where they are, so their automation stays with them.
pub fn unlocked_spans(s: &Session, track: TrackId, start: Samples, end: Samples) -> Vec<(Samples, Samples)> {
    spans_clear_of_locks(s, track, start, end, &HashSet::new())
}

/// [`unlocked_spans`] for an edit that also removes the clips `gone`: a locked clip among them
/// does not stay, so it does not keep its automation.
fn spans_clear_of_locks(s: &Session, track: TrackId, start: Samples, end: Samples, gone: &HashSet<ClipId>) -> Vec<(Samples, Samples)> {
    let mut locks: Vec<(Samples, Samples)> = s
        .track(track)
        .map(|t| {
            t.clips().iter().filter(|c| locked(c) && !gone.contains(&c.id) && c.start < end && c.end() > start).map(|c| (c.start, c.end())).collect()
        })
        .unwrap_or_default();
    locks.sort_unstable();
    let mut out = Vec::new();
    let mut at = start;
    for (lock_start, lock_end) in locks {
        if lock_start > at {
            out.push((at, lock_start));
        }
        at = at.max(lock_end);
    }
    if at < end {
        out.push((at, end));
    }
    out
}

/// [`flatten_automation`] for a range that [`clear_range`] clears: the parts a locked clip covers
/// keep their curve, since the clip stays.
pub fn flatten_unlocked(s: &mut Session, track: TrackId, start: Samples, end: Samples) {
    for (from, to) in unlocked_spans(s, track, start, end) {
        flatten_automation(s, track, from, to, &HashSet::new());
    }
}

/// [`flatten_automation`] over the spans that clips leave on `track`. Overlapping spans, as a
/// crossfaded pair leaves, merge first and become one straight line over the place they cover, so
/// every edge value comes from the curve before the edit and the result does not depend on order.
/// A time- or edit-locked clip that stays (one not in `gone`) keeps the automation under it, as in
/// [`flatten_unlocked`]: only the parts of a span that no such clip covers become a line. The lanes in
/// `stay` keep all of theirs.
fn flatten_spans(s: &mut Session, track: TrackId, mut spans: Vec<(Samples, Samples)>, gone: &HashSet<ClipId>, stay: &HashSet<AutoParam>) {
    spans.sort_unstable();
    let mut merged: Vec<(Samples, Samples)> = Vec::with_capacity(spans.len());
    for (start, end) in spans {
        match merged.last_mut() {
            Some(last) if start < last.1 => last.1 = last.1.max(end),
            _ => merged.push((start, end)),
        }
    }
    for (start, end) in merged {
        for (from, to) in spans_clear_of_locks(s, track, start, end, gone) {
            flatten_automation(s, track, from, to, stay);
        }
    }
}

/// [`write_curve`] over the parts of `[at, at + len)` on `track` that no time- or edit-locked clip
/// covers: a clip a move or paste lands over stays whole, so it keeps the automation it had. Each
/// part gets the curve's values over it. The clips `placed` are the ones that just landed (a paste
/// of a locked clip lands a locked copy): they hold nothing back.
pub fn write_curve_unlocked(
    s: &mut Session,
    track: TrackId,
    param: &AutoParam,
    at: Samples,
    len: Samples,
    curve: &[AutomationPoint],
    placed: &HashSet<ClipId>,
) {
    let end = at.saturating_add(len);
    let parts = spans_clear_of_locks(s, track, at, end, placed);
    let Some(tr) = s.track_mut(track) else { return };
    if parts.as_slice() == [(at, end)] {
        write_curve(tr, param, at, len, curve);
        return;
    }
    let mut whole = AutomationLane::new(param.clone());
    whole.points = curve.to_vec();
    for (from, to) in parts {
        write_curve(tr, param, from, to - from, &curve_over(&whole, from - at, to - at));
    }
}

/// Replace the curve of `param` on track `t` over `[at, at + len)` with `curve` (timed from `at`).
/// The curve just outside the span is pinned first, one sample before it and at its end, so it
/// plays as it did; a lane with no points yet is pinned at the parameter's static value.
pub fn write_curve(t: &mut Track, param: &AutoParam, at: Samples, len: Samples, curve: &[AutomationPoint]) {
    if len <= 0 || curve.is_empty() {
        return;
    }
    let still = crate::cmd::current_value(t, param);
    let end = at.saturating_add(len);
    let lane = t.lane_mut(param);
    let (before, after) = (lane.value_at(at.saturating_sub(1), still), lane.value_at(end, still));
    let pinned_end = lane.points.binary_search_by(|p| p.at.cmp(&end)).is_ok();
    lane.clear_range(at, end);
    if at > 0 {
        lane.set_point(at - 1, before);
    }
    for p in curve.iter().filter(|p| (0..len).contains(&p.at)) {
        lane.set_point(at.saturating_add(p.at), p.value);
    }
    if !pinned_end {
        lane.set_point(end, after);
    }
}

/// Automation Follows Edit for clips that move outside Shuffle: for each clip, its track, the span
/// it leaves and the curves of that track's lanes over it.
type MovedCurves = Vec<(TrackId, ClipId, Range, Vec<(AutoParam, Vec<AutomationPoint>)>)>;

/// How far Shuffle mode can push the material from `at` on before it runs into a locked clip
/// (`Samples::MAX` when none follows).
pub fn shuffle_room(s: &Session, track: TrackId, at: Samples) -> Samples {
    let clips = s.track(track).map(|t| t.clips()).unwrap_or_default();
    let Some(lock) = clips.iter().filter(|c| locked(c) && c.end() > at).map(|c| c.start).min() else { return Samples::MAX };
    let end = clips.iter().filter(|c| c.end() > at && c.start < lock).map(Clip::end).fold(at, Samples::max);
    lock.saturating_sub(end)
}

/// Why Shuffle can't make room: a locked clip follows too closely.
pub const NO_ROOM: &str = "not enough room before a locked clip";
/// Why Shuffle can't make room: the point is inside a crossfade, which can't be pulled apart.
pub const IN_CROSSFADE: &str = "can't make room inside a crossfade";

/// Shuffle mode's room for `len` at `at`: later clips (and with Automation Follows Edit their
/// automation) move right. Refused, with nothing changed, when a locked clip is in the way or
/// `at` is inside a crossfade.
pub fn make_room(s: &mut Session, track: TrackId, at: Samples, len: Samples) -> Result<(), &'static str> {
    if len <= 0 {
        return Ok(());
    }
    let clips = s.track(track).map(|t| t.clips()).unwrap_or_default();
    if clips.iter().filter(|c| c.start <= at && at < c.end()).count() > 1 {
        return Err(IN_CROSSFADE);
    }
    if shuffle_room(s, track, at) < len {
        return Err(NO_ROOM);
    }
    separate_at(s, track, at);
    let clips: Vec<Range> = s.track(track).map(|t| t.clips().iter().map(Clip::range).collect()).unwrap_or_default();
    let moved = ripple(s, track, at, len);
    follow_automation(s, track, at, moved, &clips, |_| {});
    Ok(())
}

/// Write the incoming automation after making Shuffle room. Its points can pull the curve away from the
/// levels that the ripple kept, so keep the edges of the neighbouring clips through this write as well. On a
/// lane that had no points those levels are the track's static value, and there the incoming material also
/// keeps what the write alone gave the edges of `room`.
pub(crate) fn keep_shuffle_insert_levels(s: &mut Session, track: TrackId, room: Range, write: impl FnOnce(&mut Session)) {
    let (mut neighbours, mut heard) = (Vec::new(), Vec::new());
    if s.edit.automation_follows_edit
        && !room.is_empty()
        && let Some(t) = s.track(track)
    {
        let clips = t.clips();
        let before = clips.iter().map(Clip::end).filter(|&end| end > 0 && end <= room.start).max().map(|end| end - 1);
        let after = clips.iter().map(|c| c.start).filter(|&start| start >= room.end).min();
        neighbours.extend([before, after].into_iter().flatten());
        if !neighbours.is_empty() {
            for lane in t.automation.iter().filter(|l| !l.points.is_empty()) {
                let edges: Vec<_> = neighbours.iter().map(|&at| (at, lane.value_at(at, 0.0))).collect();
                heard.push((lane.param.clone(), edges));
            }
        }
    }
    write(s);
    let Some(t) = s.track_mut(track) else { return };
    if !neighbours.is_empty() {
        let started: Vec<_> = t
            .automation
            .iter()
            .filter(|l| !l.points.is_empty() && !heard.iter().any(|(param, _)| *param == l.param))
            .map(|l| {
                let (lo, hi, _) = l.param.range();
                let still = crate::cmd::current_value(t, &l.param).clamp(lo, hi);
                let mut edges: Vec<_> = neighbours.iter().map(|&at| (at, still)).collect();
                edges.extend([room.start, room.end.saturating_sub(1)].map(|at| (at, l.value_at(at, still))));
                (l.param.clone(), edges)
            })
            .collect();
        heard.extend(started);
    }
    for (param, edges) in heard {
        keep_levels(t.lane_mut(&param), &edges);
    }
}

/// Trim clips to keep only material inside `range`. Shuffle closes the gaps, as in [`trim_start_to`] and [`trim_end_to`].
pub fn trim_to(s: &mut Session, track: TrackId, range: Range, shuffle: bool) -> usize {
    if shuffle {
        if range.is_empty() {
            return 0;
        }
        let partly = |c: &&Clip| !locked(c) && c.range().intersect(&range).is_some_and(|i| i != c.range());
        let n = s.track(track).map_or(0, |t| t.clips().iter().filter(partly).count());
        // Looked up before the end trim: behind a long crossfade that moves the next clip under the start.
        let under: Vec<ClipId> = clips_across(s, track, range.start).map(|c| c.id).collect();
        // The end first: the start moves what comes after it.
        trim_end_to(s, track, range.end, true);
        trim_starts(s, track, range.start, &under, true);
        return n;
    }
    let tempo = s.tempo.clone();
    let tc = TimeCtx { tempo: &tempo, sr: s.sample_rate };
    let mut performances = std::mem::take(&mut s.midi_originals);
    let Some(pl) = s.track_mut(track).and_then(|t| t.playlist_mut()) else {
        s.midi_originals = performances;
        return 0;
    };
    let mut n = 0;
    let mut cut = Vec::new();
    for c in &mut pl.clips {
        // Locked clips keep their extent, like they don't move for nudge.
        if locked(c) {
            continue;
        }
        if let Some(i) = c.range().intersect(&range)
            && i != c.range()
        {
            let old = c.start;
            trim_performance(&mut performances, c, i.start, tc);
            trim_start(c, i.start);
            cut.push((c.id, rebase_midi_start(c, old, tc)));
            c.trim_end_to(i.end);
            n += 1;
        }
    }
    pl.sort();
    s.midi_originals = performances;
    for (id, delta) in cut {
        crate::clip_effects::cut_step_start(s, id, delta);
    }
    n
}

/// The unlocked clips on `track` that `at` cuts in two.
fn clips_across(s: &Session, track: TrackId, at: Samples) -> impl Iterator<Item = &Clip> {
    s.track(track).map_or(&[][..], |t| t.clips()).iter().filter(move |c| !locked(c) && c.start < at && at < c.end())
}

/// Trim the start of clips under `at` to `at` (Trim Start to Insertion). In Shuffle the earliest of them keeps its
/// place and what comes after moves up, as in [`trim_clip`].
pub fn trim_start_to(s: &mut Session, track: TrackId, at: Samples, shuffle: bool) -> usize {
    let under: Vec<ClipId> = clips_across(s, track, at).map(|c| c.id).collect();
    trim_starts(s, track, at, &under, shuffle)
}

/// [`trim_start_to`] for the clips `under` alone.
fn trim_starts(s: &mut Session, track: TrackId, at: Samples, under: &[ClipId], shuffle: bool) -> usize {
    // One clip closes the gap for all: two that crossfade under `at` would close it twice.
    let first = clips_across(s, track, at).filter(|c| under.contains(&c.id)).min_by_key(|c| c.start);
    let closes = first.filter(|_| shuffle).map(|c| c.id);
    let tempo = s.tempo.clone();
    let tc = TimeCtx { tempo: &tempo, sr: s.sample_rate };
    let mut performances = std::mem::take(&mut s.midi_originals);
    let Some(pl) = s.track_mut(track).and_then(|t| t.playlist_mut()) else {
        s.midi_originals = performances;
        return 0;
    };
    let mut n = 0;
    let mut cut = Vec::new();
    for c in &mut pl.clips {
        if !under.contains(&c.id) || closes == Some(c.id) {
            continue;
        }
        if c.range().contains(at) && at > c.start {
            let old = c.start;
            trim_performance(&mut performances, c, at, tc);
            trim_start(c, at);
            cut.push((c.id, rebase_midi_start(c, old, tc)));
            n += 1;
        }
    }
    s.midi_originals = performances;
    for (id, delta) in cut {
        crate::clip_effects::cut_step_start(s, id, delta);
    }
    if let Some(id) = closes
        && trim_clip(s, id, Some(at), None, true).is_some()
    {
        n += 1;
    }
    n
}

/// Trim the end of clips after `at` to `at` (Trim End to Insertion). In Shuffle what comes after them moves up, as in
/// [`trim_clip`].
pub fn trim_end_to(s: &mut Session, track: TrackId, at: Samples, shuffle: bool) -> usize {
    // As in `trim_start_to`, one clip closes the gap for all.
    let closes = if shuffle { clips_across(s, track, at).max_by_key(|c| c.end()).map(|c| c.id) } else { None };
    let Some(pl) = s.track_mut(track).and_then(|t| t.playlist_mut()) else { return 0 };
    let mut n = 0;
    for c in &mut pl.clips {
        if locked(c) || closes == Some(c.id) {
            continue;
        }
        if at > c.start && at < c.end() {
            c.trim_end_to(at);
            n += 1;
        }
    }
    if let Some(id) = closes
        && trim_clip(s, id, None, Some(at), true).is_some()
    {
        n += 1;
    }
    n
}

/// Timeline samples that `n` file samples of a clip with the given `stretch` play for, rounded down
/// so a clip extended by them never reads past its file.
fn timeline_len(n: Samples, stretch: f64) -> Samples {
    if stretch.is_finite() && stretch > 0.0 && (stretch - 1.0).abs() >= 1e-9 { (n as f64 * stretch).floor() as Samples } else { n }
}

/// Timeline samples a clip with the given `stretch` can play from `n` file samples: every sample
/// whose first frame (`rel / stretch`, rounded down) is inside them, so the last one counts when
/// the file ends part-way through its span. [`timeline_len`] rounds that down instead.
fn playable_len(n: Samples, stretch: f64) -> Samples {
    if stretch.is_finite() && stretch > 0.0 && (stretch - 1.0).abs() >= 1e-9 { (n as f64 * stretch).ceil() as Samples } else { n }
}

/// The last file frame a clip plays from: the mixer reads `offset + rel / stretch`.
fn last_frame(c: &Clip) -> Samples {
    let rel = c.length.saturating_sub(1);
    if c.stretch.is_finite() && c.stretch > 0.0 && (c.stretch - 1.0).abs() >= 1e-9 {
        (c.source_offset() as f64 + rel as f64 / c.stretch).floor() as Samples
    } else {
        c.source_offset().saturating_add(rel)
    }
}

/// Which piece of `spine` a piece starting at `start` and reading from `offset` was split from,
/// or None if no split could have made it. A split gives the right piece its parent's offset plus
/// the parent-relative distance, rounded to a whole source sample when the clip is stretched, and
/// the parent keeps its start and offset. So, walking the pieces left to right, a piece's parent is
/// always the piece before it or one of that piece's own ancestors: `spine` is that line of pieces,
/// and the caller drops every piece above the parent before pushing this one. Taking the nearest
/// match keeps the most pieces for later ones, so if any one split history explains the whole
/// chain, this finds one; a piece that only matches a piece another split history needed is refused.
/// The outer None is arithmetic overflow.
fn split_parent(spine: &[(Samples, Samples)], start: Samples, offset: Samples, stretch: f64) -> Option<Option<usize>> {
    for (i, &(at, from)) in spine.iter().enumerate().rev() {
        if from.checked_add(source_len(start.checked_sub(at)?, stretch)?)? == offset {
            return Some(Some(i));
        }
    }
    Some(None)
}

/// Source samples covered by `length` timeline samples of a clip with the given `stretch`.
fn source_len(length: Samples, stretch: f64) -> Option<Samples> {
    if (stretch - 1.0).abs() < 1e-9 {
        return Some(length);
    }
    let samples = (length as f64 / stretch).round();
    // i64::MAX rounds up to 2^63 as f64; reject that boundary rather than saturating it.
    (samples.is_finite() && samples >= 0.0 && samples < i64::MAX as f64).then_some(samples as Samples)
}

/// A selected neighbouring pair that cannot be healed without losing clip semantics.
#[derive(Debug, serde::Serialize)]
pub struct HealSkip {
    pub track: TrackId,
    pub left: ClipId,
    pub right: ClipId,
    pub reason: &'static str,
}

#[derive(Debug, Default, serde::Serialize)]
pub struct HealReport {
    pub healed: usize,
    pub skipped: Vec<HealSkip>,
}

/// Immutable preflight. The command obtains mutable document access only if this plan heals
/// at least one seam, so refused/no-candidate operations preserve revision, history and Arc.
pub struct HealPlan {
    pub report: HealReport,
    playlists: Vec<(TrackId, Vec<Clip>)>,
    survivors: std::collections::BTreeMap<ClipId, ClipId>,
}

impl HealPlan {
    pub fn apply(self, s: &mut Session) {
        for (track, clips) in self.playlists {
            if let Some(pl) = s.track_mut(track).and_then(|t| t.playlist_mut()) {
                pl.clips = clips;
            }
        }
        if !self.survivors.is_empty() {
            let mut seen = std::collections::BTreeSet::new();
            s.edit.selected_clips =
                s.edit.selected_clips.iter().map(|id| self.survivors.get(id).copied().unwrap_or(*id)).filter(|id| seen.insert(*id)).collect();
        }
    }
}

/// Plan audio merges on the active playlists. Preserve upstream's source-contiguous cut-gap,
/// matching-stretch and envelope joins, playlist order and the left identity/presentation.
pub fn plan_heal(s: &Session, tracks: &[TrackId], range: Range) -> HealPlan {
    let mut plan = HealPlan { report: HealReport::default(), playlists: Vec::new(), survivors: std::collections::BTreeMap::new() };
    let mut ids = std::collections::BTreeSet::new();
    let duplicates: std::collections::BTreeSet<_> = s.all_clips().filter_map(|c| (!ids.insert(c.id)).then_some(c.id)).collect();
    let mut seen_tracks = std::collections::BTreeSet::new();
    for &track in tracks {
        if !seen_tracks.insert(track) {
            continue;
        }
        let Some(pl) = s.track(track).and_then(|t| t.playlist()) else { continue };
        let before = plan.report.healed;
        // Walk the clips in time order (as `Playlist::sort` orders them) without sorting the
        // stored playlist, so a heal that changes nothing leaves it as it was.
        let mut order: Vec<&Clip> = pl.clips.iter().collect();
        order.sort_by_key(|c| (c.start, c.id.0));
        // Borrow the clips and copy only the ones a join changes, so a heal that joins nothing
        // copies nothing.
        let mut out: Vec<std::borrow::Cow<Clip>> = Vec::with_capacity(pl.clips.len());
        // The start and source offset of the pieces joined into `out.last()` that a later piece
        // could still have been split from (see `split_parent`).
        let mut chain: Vec<(Samples, Samples)> = Vec::new();
        for c in order {
            if let Some(prev) = out.last_mut()
                && prev.end() >= range.start
                && c.start <= range.end
            {
                match heal_pair(s, prev, &chain, c, &duplicates) {
                    Ok((length, parent)) => {
                        let prev = prev.to_mut();
                        if !prev.gain_env.is_empty() || !c.gain_env.is_empty() {
                            join_gain_env(prev, c);
                        }
                        prev.length = length;
                        prev.fade_out = c.fade_out;
                        plan.survivors.insert(c.id, prev.id);
                        plan.report.healed += 1;
                        chain.truncate(parent + 1);
                        chain.push((c.start, c.source_offset()));
                        continue;
                    }
                    Err(reason) => plan.report.skipped.push(HealSkip { track, left: prev.id, right: c.id, reason }),
                }
            }
            chain.clear();
            chain.push((c.start, c.source_offset()));
            out.push(std::borrow::Cow::Borrowed(c));
        }
        if plan.report.healed > before {
            plan.playlists.push((track, out.into_iter().map(std::borrow::Cow::into_owned).collect()));
        }
    }
    plan
}

fn heal_pair(
    s: &Session,
    a: &Clip,
    chain: &[(Samples, Samples)],
    b: &Clip,
    duplicates: &std::collections::BTreeSet<ClipId>,
) -> Result<(Samples, usize), &'static str> {
    let (sa, oa, sb, ob) = match (&a.content, &b.content) {
        (ClipContent::Audio { source: sa, offset: oa }, ClipContent::Audio { source: sb, offset: ob }) => (sa, oa, sb, ob),
        _ => return Err("unsupported_content"),
    };
    if a.length <= 0 || b.length <= 0 || a.start < 0 || b.start < 0 || *oa < 0 || *ob < 0 {
        return Err("invalid_clip");
    }
    if duplicates.contains(&a.id) || duplicates.contains(&b.id) {
        return Err("duplicate_id");
    }
    let a_end = a.start.checked_add(a.length).ok_or("arithmetic_overflow")?;
    let b_end = b.start.checked_add(b.length).ok_or("arithmetic_overflow")?;
    let seam = b.start.checked_sub(a.start).ok_or("arithmetic_overflow")?;
    let length = b_end.checked_sub(a.start).ok_or("arithmetic_overflow")?;
    if b.start < a_end {
        return Err("not_contiguous");
    }
    if sa != sb {
        return Err("different_source");
    }
    // Nudging a clip's gain up and back leaves an f32 rounding remainder; treat that as equal.
    if !a.gain_db.is_finite() || !b.gain_db.is_finite() || (a.gain_db - b.gain_db).abs() >= 1e-6 {
        return Err("gain_mismatch");
    }
    if a.muted != b.muted {
        return Err("mute_mismatch");
    }
    if !a.stretch.is_finite() || !b.stretch.is_finite() || a.stretch <= 0.0 || b.stretch <= 0.0 || (a.stretch - b.stretch).abs() >= 1e-9 {
        return Err("unsupported_stretch");
    }
    oa.checked_add(source_len(seam, a.stretch).ok_or("arithmetic_overflow")?).ok_or("arithmetic_overflow")?;
    ob.checked_add(source_len(b.length, b.stretch).ok_or("arithmetic_overflow")?).ok_or("arithmetic_overflow")?;
    oa.checked_add(source_len(length, a.stretch).ok_or("arithmetic_overflow")?).ok_or("arithmetic_overflow")?;
    let Some(parent) = split_parent(chain, b.start, *ob, a.stretch).ok_or("arithmetic_overflow")? else {
        return Err("not_contiguous");
    };
    // A fade at the seam would be lost by joining; the outer fades stay on the joined clip.
    if a.fade_out.len != 0 || b.fade_in.len != 0 || a.fade_in.len < 0 || b.fade_out.len < 0 {
        return Err("unsupported_fade");
    }
    // A split inside a fade clamps it to the piece, so a fade that fills its piece may be
    // shorter than the one the clip had; joining would make the whole clip reach full gain early.
    if a.fade_in.len >= a.length || b.fade_out.len >= b.length {
        return Err("unsupported_fade");
    }
    for clip in [a, b] {
        if clip.gain_env.iter().any(|&(_, db)| !db.is_finite())
            || clip.gain_env.windows(2).any(|pair| pair[0].0 >= pair[1].0 || !(pair[1].1 - pair[0].1).is_finite())
        {
            return Err("unsupported_envelope");
        }
    }
    for &(at, _) in b.gain_env.iter().filter(|&&(at, _)| at >= 0) {
        at.checked_add(seam).ok_or("arithmetic_overflow")?;
    }
    if !(a.env_db_at(a.length - 1) - b.env_db_at(0)).is_finite() {
        return Err("unsupported_envelope");
    }
    if a.edit_locked || a.time_locked || b.edit_locked || b.time_locked {
        return Err("locked");
    }
    if a.group.is_some() || b.group.is_some() {
        return Err("grouped");
    }
    if a.loop_id.is_some() || b.loop_id.is_some() {
        return Err("looped");
    }
    // Pieces of one clip have the same Clip Effects, and so does the clip they are joined to.
    // The same goes for the tempo that Conform to Tempo recorded, which `ClipEffects` holds too.
    if crate::ClipEffects::of(s, a.id) != crate::ClipEffects::of(s, b.id) || has_heal_metadata(s, a.id) || has_heal_metadata(s, b.id) {
        return Err("clip_metadata");
    }
    Ok((length, parent))
}

fn has_heal_metadata(s: &Session, id: ClipId) -> bool {
    let has_prefix = |prefix: String| s.edit.values.range(prefix.clone()..).next().is_some_and(|(key, _)| key.starts_with(&prefix));
    has_prefix(format!("elastic.{}.", id.0)) || s.edit.values.contains_key(&format!("clip.pitch.{}", id.0)) || s.midi_originals.contains_key(&id.0)
}

/// Heal source-contiguous audio splits and cut gaps; refused pairs remain unchanged.
pub fn heal(s: &mut Session, track: TrackId, range: Range) -> usize {
    let plan = plan_heal(s, &[track], range);
    let healed = plan.report.healed;
    if healed > 0 {
        plan.apply(s);
    }
    healed
}

/// Whether Heal Separation would join any clips of `tracks` inside `range`, without changing the
/// session: the plan the command makes, so the clip menu and the command can't disagree.
pub fn can_heal(s: &Session, tracks: &[TrackId], range: Range) -> bool {
    plan_heal(s, tracks, range).report.healed > 0
}

/// The range Heal Separation acts on for an edit selection: an insertion point widens to cover a
/// seam that sits exactly on it.
pub fn heal_range(r: Range) -> Range {
    if r.is_empty() { Range::new(r.start.saturating_sub(1), r.start.saturating_add(1)) } else { r }
}

/// Give `l` the gain envelope of `l` followed by `r`, which starts at or after where `l` ends, so
/// every sample keeps its gain. Call it before `l.length` grows to cover `r`.
fn join_gain_env(l: &mut Clip, r: &Clip) {
    let cut = l.length;
    let seam = r.start.saturating_sub(l.start);
    let last = cut.saturating_sub(1);
    let (end_db, start_db) = (l.env_db_at(last), r.env_db_at(0));
    l.gain_env.retain(|&(at, _)| at < cut);
    l.gain_env.extend(r.gain_env.iter().filter(|&&(at, _)| at >= 0).map(|&(at, db)| (at.saturating_add(seam), db)));
    // Pin both sides of the seam where the joined points would interpolate across it. A point on one side can change
    // the level on the other, so the first side is looked at again.
    for (at, db) in [(last, end_db), (seam, start_db), (last, end_db)] {
        if (l.env_db_at(at) - db).abs() > 1e-4 {
            let i = l.gain_env.partition_point(|&(t, _)| t < at);
            l.gain_env.insert(i, (at, db));
        }
    }
}

/// How far to move clip `c` of `track` for it to end at `end` and not past it, with the length [`move_clips`] gives it there.
pub fn delta_to_end_at(s: &Session, track: TrackId, c: &Clip, end: Samples) -> Samples {
    let mut delta = end.saturating_sub(c.end());
    if !matches!(c.content, ClipContent::Midi { .. }) {
        return delta;
    }
    let (t, place) = (TimeCtx::of(s), TickSpan::of(s, c.range(), c.start));
    let lands_at = |delta: Samples| {
        let mut there = c.clone();
        there.start = c.start.saturating_add(delta);
        place.fit(s, track, &mut there, c.start.saturating_add(delta));
        there.end()
    };
    delta = t.sample_at(t.tempo.samples_to_ticks_f(end, t.sr) - place.length).saturating_sub(c.start);
    // Rounding may leave it a sample past `end`, or short of it.
    for _ in 0..4 {
        let past = lands_at(delta).saturating_sub(end);
        if past <= 0 {
            break;
        }
        delta = delta.saturating_sub(past);
    }
    for _ in 0..4 {
        if lands_at(delta) >= end || lands_at(delta.saturating_add(1)) > end {
            break;
        }
        delta = delta.saturating_add(1);
    }
    delta
}

/// How far [`move_clips_counted`] has to move clips `ids`, with `dest` and `anchor`, for the earliest of them that can move to
/// end at `end` and not past it, with the length it gets there: a MIDI clip fits the tempo where it lands, so its end is not
/// the start plus the length it has now. None when no clip can move.
pub fn delta_for_end_at(s: &Session, ids: &[ClipId], dest: &[(TrackId, TrackId)], anchor: Option<ClipId>, end: Samples) -> Option<Samples> {
    let c = first_movable(s, ids)?;
    let on_bars = s.find_clip(c.id).and_then(|(t, _)| s.track(lands(dest, t))).is_some_and(|t| t.ticks_timebase);
    let (origin, _) = limited_move(s, ids, 0, dest, anchor);
    let moving = Moving { range: c.range(), midi: matches!(c.content, ClipContent::Midi { .. }), on_bars };
    Some(delta_to_end(TimeCtx::of(s), moving, origin, end))
}

/// How far [`move_clips`] has to move clips `ids`, on their own tracks, for the last of them to end at `end` and none past
/// it, with the lengths they get there (see [`delta_for_end_at`]). None when no clip can move.
pub fn delta_for_last_end_at(s: &Session, ids: &[ClipId], end: Samples) -> Option<Samples> {
    let (origin, _) = limited_move(s, ids, 0, &[], None);
    let mut least: Option<Samples> = None;
    for t in &s.tracks {
        for c in t.clips().iter().filter(|c| ids.contains(&c.id) && !locked(c)) {
            let moving = Moving { range: c.range(), midi: matches!(c.content, ClipContent::Midi { .. }), on_bars: t.ticks_timebase };
            let delta = delta_to_end(TimeCtx::of(s), moving, origin, end);
            // Which clip ends last can change with the tempo: the one that gets to `end` first is the last there.
            least = Some(least.map_or(delta, |l| l.min(delta)));
        }
    }
    least
}

/// How far the clips that move with `c` have to go for it to end at `end` and not past it, the one that starts at `origin`
/// going exactly that far (see [`landing`]).
fn delta_to_end(t: TimeCtx<'_>, c: Moving, origin: Samples, end: Samples) -> Samples {
    if !c.midi {
        return end.saturating_sub(c.range.end);
    }
    let ticks = |at| t.tempo.samples_to_ticks_f(at, t.sr);
    // Where the clip begins in ticks, or on bars and beats the one at `origin`, for it to keep its length and end at `end`.
    let place = TickSpan::from(t, c.range, origin);
    let mut delta = if c.on_bars {
        t.sample_at(ticks(end) - place.end).saturating_sub(origin)
    } else {
        t.sample_at(ticks(end) - place.length).saturating_sub(c.range.start)
    };
    // Rounding may leave it a sample past `end`, or short of it.
    for _ in 0..4 {
        let past = landing(t, c, origin, delta).end.saturating_sub(end);
        if past <= 0 {
            break;
        }
        delta = delta.saturating_sub(past);
    }
    for _ in 0..4 {
        if landing(t, c, origin, delta).end >= end || landing(t, c, origin, delta.saturating_add(1)).end > end {
            break;
        }
        delta = delta.saturating_add(1);
    }
    delta
}

/// From the first start to the last end of those of clips `ids` that [`move_clips`] moves.
pub fn movable_span(s: &Session, ids: &[ClipId]) -> Option<Range> {
    let ids: HashSet<ClipId> = ids.iter().copied().collect();
    let clips = s.tracks.iter().flat_map(|t| t.clips()).filter(|c| ids.contains(&c.id) && !locked(c));
    clips.map(Clip::range).reduce(|a, b| Range::new(a.start.min(b.start), a.end.max(b.end)))
}

/// Move clips by `delta`, overwriting what they land on; `dest` sends whole tracks of them
/// elsewhere (see [`destinations`]). MIDI clips fit the tempo where they land (see [`TickSpan::fit`]). Same-track moves clamped to zero leave all material intact. A `delta` of 0
/// changes no time, not even of a clip that starts before 0.
pub fn move_clips(s: &mut Session, ids: &[ClipId], delta: Samples, dest: &[(TrackId, TrackId)]) -> usize {
    move_clips_counted(s, ids, delta, dest, None).0
}

/// [`move_clips`], also returning how many automation lanes stayed behind because the plug-in on the
/// other track doesn't let their parameter be automated. The clip `anchor` goes exactly `delta` further, by default the
/// first one, and the others keep their distance from it: in ticks where they count in bars and beats.
pub fn move_clips_counted(s: &mut Session, ids: &[ClipId], delta: Samples, dest: &[(TrackId, TrackId)], anchor: Option<ClipId>) -> (usize, usize) {
    let follow = follows_moves(s);
    move_clips_with(s, ids, delta, (dest, anchor), follow)
}

/// Whether a move outside Shuffle carries automation: Shuffle leaves it where it is when Nudge or
/// Shift moves clips without rippling.
fn follows_moves(s: &Session) -> bool {
    s.edit.automation_follows_edit && s.edit.edit_mode != soundcraft_model::EditMode::Shuffle
}

/// The curves of `track`'s lanes with points over a clip's place, as [`move_clips`] reads them.
fn curves_under(t: &Track, c: &Clip) -> Vec<(AutoParam, Vec<AutomationPoint>)> {
    t.automation.iter().filter(|l| !l.points.is_empty()).map(|l| (l.param.clone(), curve_over(l, c.start, c.end()))).collect()
}

/// Writes a copied curve where its clips were pasted at `at`: `clips` as they were copied and as they lie now, both from the
/// start of the range. Under MIDI clips it stays with the notes. On a track that counts in bars and beats the whole range
/// does; on one that counts in samples the rests between the clips keep their time, and so does the curve there.
pub(crate) fn paste_curve(
    s: &mut Session,
    track: TrackId,
    lane: &AutomationLane,
    at: Samples,
    cb: &crate::Clipboard,
    (copied, pasted): (&[Clip], &[Clip]),
    placed: &HashSet<ClipId>,
) {
    let param = &lane.param;
    let midi = |c: &Clip| matches!(c.content, ClipContent::Midi { .. });
    let Some((tempo, sr, origin)) = cb.copied_at.as_ref().filter(|_| copied.iter().any(midi)) else {
        return write_curve_unlocked(s, track, param, at, cb.length, &lane.points, placed);
    };
    let from = TimeCtx { tempo, sr: *sr };
    if s.track(track).is_some_and(|t| t.ticks_timebase) {
        let now = Range::new(at, at.saturating_add(cb.range_at(s, at)));
        let curve = curve_for_clip(s, param, &lane.points, (from, *origin), now);
        return write_curve_unlocked(s, track, param, at, now.len(), &curve, placed);
    }
    // The clips as they lie now, and right after the last one the rest behind it with its own curve. Past that the lane
    // keeps its curve.
    let end = |clips: &[Clip]| clips.iter().map(Clip::end).max().unwrap_or(0);
    let (was_end, now_end) = (end(copied), end(pasted));
    write_curve_unlocked(s, track, param, at, now_end, &curve_over(lane, 0, now_end), placed);
    let rest = curve_over(lane, was_end, cb.length);
    write_curve_unlocked(s, track, param, at.saturating_add(now_end), cb.length.saturating_sub(was_end), &rest, placed);
    for (was, now) in copied.iter().zip(pasted).filter(|(c, _)| midi(c)) {
        let there = shifted(now.range(), at);
        let old = curve_over(lane, was.start, was.end());
        let mut curve = curve_for_clip(s, param, &old, (from, origin.saturating_add(was.start)), there);
        if curve == old {
            continue;
        }
        // A clip that got shorter leaves none of its old curve behind it.
        let len = there.len().max(was.length.min(now_end - now.start));
        if let Some(value) = curve.last().map(|p| p.value).filter(|_| len > there.len()) {
            curve.push(AutomationPoint { at: len - 1, value });
        }
        write_curve_unlocked(s, track, param, there.start, len, &curve, placed);
    }
}

/// Writes the part of a copied curve that lies in `span`, which clips cut by id left, under those clips where they were
/// pasted at `at`: `clips` as they were copied and as they lie now, both from the start of the range.
pub(crate) fn paste_curve_under(
    s: &mut Session,
    track: TrackId,
    lane: &AutomationLane,
    at: Samples,
    span: Range,
    (copied, pasted): (&[Clip], &[Clip]),
    placed: &HashSet<ClipId>,
) {
    let clips = || copied.iter().zip(pasted).filter(|(was, _)| was.range().overlaps(&span));
    let Some((first, last)) = clips().min_by_key(|(was, _)| was.start).zip(clips().max_by_key(|(was, _)| was.end())) else { return };
    let start = span.start + first.1.start - first.0.start;
    let end = span.end + last.1.end() - last.0.end();
    let under = lane.points.iter().filter(|p| span.contains(p.at));
    let curve: Vec<_> = under.map(|p| AutomationPoint { at: p.at - span.start, value: p.value }).collect();
    write_curve_unlocked(s, track, &lane.param, at.saturating_add(start), end - start, &curve, placed);
}

/// The copied breakpoints of `lane` for a Shuffle paste at `at`, which made `room`: those of a MIDI clip in `copied` stay
/// with its notes, which are in the same place of `pasted` now, and on a track in bars and beats all others keep their beat.
/// On a track in samples the rest behind the last clip stays behind it, and a rest between two clips keeps its place, but
/// for the part that a longer clip covers now.
pub(crate) fn shuffled_points(
    s: &Session,
    track: TrackId,
    lane: &AutomationLane,
    (at, room): (Samples, Samples),
    cb: &crate::Clipboard,
    (copied, pasted): (&[Clip], &[Clip]),
) -> Vec<AutomationPoint> {
    let midi = |c: &Clip| matches!(c.content, ClipContent::Midi { .. });
    let Some((tempo, sr, origin)) = cb.copied_at.as_ref().filter(|_| copied.iter().any(midi)) else { return lane.points.clone() };
    let from = TimeCtx { tempo, sr: *sr };
    let fitted = |points: &[AutomationPoint], was: Samples, there: Range| {
        let (was, now) = ((from, origin.saturating_add(was)), (TimeCtx::of(s), at.saturating_add(there.start)));
        let mut points = with_tempo_points(points, &lane.param, was, now);
        curve_with_notes(&mut points, |p| &mut p.at, was, now);
        // A point on the last sample can be rounded past the end. It still sets the value there.
        points.iter_mut().for_each(|p| p.at = p.at.min(there.len().saturating_sub(1)));
        points
    };
    let mut out = if s.track(track).is_some_and(|t| t.ticks_timebase) {
        fitted(&lane.points, 0, Range::new(0, room))
    } else {
        let clips: Vec<_> = copied.iter().zip(pasted).filter(|(c, _)| midi(c)).collect();
        let end = |clips: &[Clip]| clips.iter().map(Clip::end).max().unwrap_or(0);
        let (was_end, now_end) = (end(copied), end(pasted));
        let covered = |at| clips.iter().any(|(_, now)| now.range().contains(at));
        let mut out = Vec::new();
        for p in lane.points.iter().filter(|p| !clips.iter().any(|(was, _)| was.range().contains(p.at))) {
            if p.at >= was_end {
                out.push(AutomationPoint { at: p.at - was_end + now_end, value: p.value });
            } else if !covered(p.at) {
                out.push(*p);
            }
        }
        // What is left of a rest starts at the level it had there.
        for (was, now) in &clips {
            let at = now.end();
            let gone = |p: &AutomationPoint| (was.end()..at).contains(&p.at);
            if at < was_end && !covered(at) && lane.points.iter().any(gone) && !out.iter().any(|p| p.at == at) {
                out.push(AutomationPoint { at, value: lane.value_at(at, 0.0) });
            }
        }
        for (was, now) in clips {
            let inside = lane.points.iter().filter(|p| was.range().contains(p.at));
            let inside: Vec<_> = inside.map(|p| AutomationPoint { at: p.at - was.start, value: p.value }).collect();
            out.extend(fitted(&inside, was.start, now.range()).into_iter().map(|p| AutomationPoint { at: p.at + now.start, value: p.value }));
        }
        out.sort_by_key(|p| p.at);
        out
    };
    // What is behind the room belongs to the clips that were pushed along.
    out.retain(|p| p.at < room);
    out
}

/// `r` moved by `delta`.
fn shifted(r: Range, delta: Samples) -> Range {
    Range::new(r.start.saturating_add(delta), r.end.saturating_add(delta))
}

/// The curve that clip `id` had at `was`, for its place at `now`: under a MIDI clip it stays with the notes.
fn moved_curve<'a>(
    s: &Session,
    id: ClipId,
    param: &AutoParam,
    curve: &'a [AutomationPoint],
    was: Range,
    now: Range,
) -> std::borrow::Cow<'a, [AutomationPoint]> {
    if s.find_clip(id).is_some_and(|(_, c)| matches!(c.content, ClipContent::Midi { .. })) {
        curve_for_clip(s, param, curve, (TimeCtx::of(s), was.start), now).into()
    } else {
        curve.into()
    }
}

/// Moves the clips `order` one at a time, each by what `delta` gives once the ones before it have
/// moved (`None` or 0 leaves it where it is), as Snap to Next and Previous do. Automation follows as
/// in [`move_clips`], but for all of them at once: every curve is read before any clip moves, every
/// place they leave becomes a line, and each curve is then written where its clip landed, so no
/// clip picks up a curve another one has already moved or flattened. A clip that another one landed
/// on gets its curve only over what is left of it: what is before that clip, and what is after it,
/// which is a clip of its own from then on. Returns how many clips moved.
pub fn move_clips_in_turn(s: &mut Session, order: &[ClipId], mut delta: impl FnMut(&Session, ClipId) -> Option<Samples>) -> usize {
    let follow = follows_moves(s);
    let mut before: MovedCurves = Vec::new();
    // Every clip that is all or part of one of those, with its place in `before` and, once it has moved, from where to where.
    let mut pieces: Vec<(ClipId, usize, Option<(Range, Range)>)> = Vec::new();
    if follow {
        for t in &s.tracks {
            for c in t.clips().iter().filter(|c| order.contains(&c.id) && !locked(c)) {
                pieces.push((c.id, before.len(), None));
                before.push((t.id, c.id, c.range(), curves_under(t, c)));
            }
        }
    }
    let mut moved = 0;
    for id in order {
        let Some(d) = delta(s, *id).filter(|d| *d != 0) else { continue };
        let Some((track, was)) = s.find_clip(*id).map(|(t, c)| (t, c.range())) else { continue };
        let ends = |s: &Session| -> Vec<(ClipId, Samples)> {
            if follow { s.track(track).map(|t| t.clips().iter().map(|c| (c.id, c.end())).collect()).unwrap_or_default() } else { Vec::new() }
        };
        let old = ends(s);
        moved += move_clips_with(s, &[*id], d, (&[], None), false).0;
        if let (Some(piece), Some(now)) = (pieces.iter_mut().find(|p| p.0 == *id), s.find_clip(*id).map(|(_, c)| c.range())) {
            piece.2 = (now.start != was.start).then_some((was, now));
        }
        // Landing inside a clip splits it: the part after goes on to the same end under a new id.
        let known: HashSet<ClipId> = old.iter().map(|(c, _)| *c).collect();
        for (new, end) in ends(s).into_iter().filter(|(c, _)| !known.contains(c)) {
            let whole = pieces.iter().find(|p| p.0 != *id && old.contains(&(p.0, end))).copied();
            pieces.extend(whole.map(|(_, of, by)| (new, of, by)));
        }
    }
    let went: HashSet<usize> = pieces.iter().filter(|p| p.2.is_some()).map(|p| p.1).collect();
    let mut left: Vec<TrackId> = went.iter().filter_map(|i| before.get(*i)).map(|b| b.0).collect();
    left.sort_unstable_by_key(|t| t.0);
    left.dedup();
    for t in left {
        let mut spans: Vec<(Samples, Samples)> =
            went.iter().filter_map(|i| before.get(*i)).filter(|b| b.0 == t).map(|b| (b.2.start, b.2.end)).collect();
        // A piece that was cut off before the rest of its clip moved is still there, so its automation is too.
        for (id, ..) in pieces.iter().filter(|p| p.2.is_none() && went.contains(&p.1)) {
            if let Some((from, until)) = s.find_clip(*id).filter(|(on, _)| *on == t).map(|(_, c)| (c.start, c.end())) {
                spans = spans.into_iter().flat_map(|(a, b)| [(a, b.min(from)), (a.max(until), b)]).filter(|(a, b)| a < b).collect();
            }
        }
        flatten_spans(s, t, spans, &HashSet::new(), &HashSet::new());
    }
    for (id, of, went) in pieces {
        let (Some((was, now)), Some((t, _, all, lanes))) = (went, before.get(of)) else { continue };
        let Some((from, until)) = s.find_clip(id).map(|(_, c)| (c.start.max(now.start), c.end().min(now.end))).filter(|(from, until)| from < until)
        else {
            continue;
        };
        // Part of a curve over `r`, from `a` to `b`.
        let part = |curve: &[AutomationPoint], param: &AutoParam, r: Range, (a, b): (Samples, Samples)| {
            if (a, b) == (r.start, r.end) {
                return curve.to_vec();
            }
            let mut whole = AutomationLane::new(param.clone());
            whole.points = curve.to_vec();
            curve_over(&whole, a.saturating_sub(r.start), b.saturating_sub(r.start))
        };
        for (param, curve) in lanes {
            let curve = part(curve, param, *all, (was.start, was.end));
            let curve = part(&moved_curve(s, id, param, &curve, was, now), param, now, (from, until));
            write_curve_unlocked(s, *t, param, from, until - from, &curve, &HashSet::new());
        }
    }
    moved
}

/// [`move_clips_counted`], carrying automation only when `follow`.
fn move_clips_with(
    s: &mut Session,
    ids: &[ClipId],
    delta: Samples,
    (dest, anchor): (&[(TrackId, TrackId)], Option<ClipId>),
    follow: bool,
) -> (usize, usize) {
    // Limit the shift before removing any clips, so a stationary edit cannot overwrite overlaps.
    let (origin, delta) = limited_move(s, ids, delta, dest, anchor);
    let ids: HashSet<ClipId> = ids.iter().copied().collect();
    if delta == 0 && dest.iter().all(|(from, to)| from == to) {
        return (0, 0);
    }
    let mut curves: MovedCurves = Vec::new();
    let mut moving: Vec<(TrackId, Clip)> = Vec::new();
    for t in &mut s.tracks {
        if follow {
            for c in t.clips().iter().filter(|c| ids.contains(&c.id) && !locked(c)) {
                curves.push((t.id, c.id, c.range(), curves_under(t, c)));
            }
        }
        let tid = t.id;
        if let Some(pl) = t.playlist_mut() {
            pl.clips.retain(|c| {
                if ids.contains(&c.id) && !locked(c) {
                    moving.push((tid, c.clone()));
                    false
                } else {
                    true
                }
            });
        }
    }
    let n = moving.len();
    let placed = moving.into_iter().map(|(tid, mut c)| {
        let (place, to) = (TickSpan::of(s, c.range(), origin), lands(dest, tid));
        c.start = c.start.saturating_add(delta);
        place.fit(s, to, &mut c, origin.saturating_add(delta));
        (to, c)
    });
    put_clips(s, placed.collect());
    // Every span is left before any is written, so a move that overlaps its old place keeps its curve.
    let mut left: Vec<TrackId> = curves.iter().map(|(t, ..)| *t).collect();
    left.dedup();
    // What the other track can't take stays on this one, whole; on its own track a clip keeps every curve.
    // Only a lane with a point inside a span that leaves counts as left out: the others had nothing to carry.
    let mut stays: HashSet<(TrackId, AutoParam)> = HashSet::new();
    let mut left_out = LeftOut::new();
    for t in left {
        let to = lands(dest, t);
        let stay = if to != t { refused_lanes(s, (t, to)) } else { HashSet::new() };
        let spans: Vec<(Samples, Samples)> = curves.iter().filter(|(c, ..)| *c == t).map(|(_, _, was, _)| (was.start, was.end)).collect();
        if let Some(track) = s.track(t) {
            let carried = track.automation.iter().filter(|l| stay.contains(&l.param));
            let carried = carried.filter(|l| l.points.iter().any(|p| spans.iter().any(|(a, b)| p.at >= *a && p.at < *b)));
            left_out.extend(carried.map(|l| (t, l.param.clone())));
        }
        flatten_spans(s, t, spans, &HashSet::new(), &stay);
        stays.extend(stay.into_iter().map(|param| (t, param)));
    }
    for (t, id, was, lanes) in &curves {
        let now = s.find_clip(*id).map_or(shifted(*was, delta), |(_, c)| c.range());
        for (param, curve) in lanes.iter().filter(|(param, _)| !stays.contains(&(*t, param.clone()))) {
            let curve = moved_curve(s, *id, param, curve, *was, now);
            write_curve_unlocked(s, lands(dest, *t), param, now.start, now.len(), &curve, &HashSet::new());
        }
    }
    (n, left_out.len())
}

/// The movable clips of `ids` (see [`first_movable`]), each with the track its copy goes to.
fn copy_sources(s: &Session, ids: &[ClipId], dest: &[(TrackId, TrackId)]) -> Vec<(TrackId, TrackId, Clip)> {
    let ids: HashSet<ClipId> = ids.iter().copied().collect();
    s.tracks
        .iter()
        .flat_map(|t| t.clips().iter().filter(|c| ids.contains(&c.id) && !locked(c)).map(move |c| (t.id, lands(dest, t.id), c.clone())))
        .collect()
}

/// Copy clips to where [`move_clips`] would move them, leaving the originals in place: each copy
/// keeps its clip's gain, fades and other settings and plays the same material, and overwrites
/// what it lands on (an original included) but not the other copies. With Automation Follows
/// Edit the curves over each clip are copied too, replacing what was under the copy and nothing
/// around it, as a paste does. Returns the copies' ids, none when they would land on the originals,
/// and how many automation lanes didn't come along (see `leave_out`).
pub fn copy_clips(s: &mut Session, ids: &[ClipId], delta: Samples, dest: &[(TrackId, TrackId)], anchor: Option<ClipId>) -> (Vec<ClipId>, usize) {
    let mut placed = copy_sources(s, ids, dest);
    let (origin, delta) = limited_move(s, ids, delta, dest, anchor);
    if delta == 0 && dest.iter().all(|(from, to)| from == to) {
        return (Vec::new(), 0);
    }
    // Read every curve before any lands, so one copy's automation never picks up another's.
    let mut curves: Vec<Vec<(AutoParam, AutomationPoint)>> = placed.iter().map(|(t, _, c)| copy_curves(s, *t, c.range())).collect();
    let mut out = Vec::with_capacity(placed.len());
    // Only a lane with a point under its clip counts as left out, as in a move: the others had nothing to carry.
    let mut carried: HashSet<(TrackId, AutoParam)> = HashSet::new();
    for ((t, d, c), curve) in placed.iter_mut().zip(&mut curves) {
        carried.extend(copy_automation(s, *t, c.range()).into_iter().map(|(param, _)| (*t, param)));
        c.id = crate::clip_effects::id_for_copy(s, c.id);
        let place = TickSpan::of(s, c.range(), origin);
        let was = c.start;
        c.start = c.start.saturating_add(delta);
        place.fit(s, *d, c, origin.saturating_add(delta));
        automation_with_notes(s, c, was, curve);
        out.push(c.id);
    }
    let mut left_out = LeftOut::new();
    for ((t, d, c), lanes) in placed.iter().zip(&mut curves) {
        leave_out(s, (*t, *d), lanes, &mut left_out);
        // Each curve with its edges, as after a move: what is around the copy plays as it did, a locked clip included.
        for lane in lanes.chunk_by(|a, b| a.0 == b.0) {
            let curve: Vec<_> = lane.iter().map(|(_, p)| *p).collect();
            write_curve_unlocked(s, *d, &lane[0].0, c.start, c.length, &curve, &HashSet::new());
        }
    }
    left_out.retain(|lane| carried.contains(lane));
    put_clips(s, placed.into_iter().map(|(_, d, c)| (d, c)).collect());
    (out, left_out.len())
}

/// With Automation Follows Edit, the curves of a track's lanes with points over `range`, timed from its start, as
/// [`move_clips`] takes them along.
fn copy_curves(s: &Session, track: TrackId, range: Range) -> Vec<(AutoParam, AutomationPoint)> {
    if !s.edit.automation_follows_edit || range.is_empty() {
        return Vec::new();
    }
    let lanes = s.track(track).map(|t| t.automation.as_slice()).unwrap_or_default();
    let curves = lanes.iter().filter(|l| !l.points.is_empty());
    curves.flat_map(|l| curve_over(l, range.start, range.end).into_iter().map(|p| (l.param.clone(), p))).collect()
}

/// With Automation Follows Edit, the points under `range` on a track, timed from its start, left
/// where they are.
fn copy_automation(s: &Session, track: TrackId, range: Range) -> Vec<(AutoParam, AutomationPoint)> {
    if !s.edit.automation_follows_edit || range.is_empty() {
        return Vec::new();
    }
    let Some(t) = s.track(track) else { return Vec::new() };
    t.automation
        .iter()
        .flat_map(|l| {
            l.points
                .iter()
                .filter(|p| range.contains(p.at))
                .map(|p| (l.param.clone(), AutomationPoint { at: p.at.saturating_sub(range.start), value: p.value }))
        })
        .collect()
}

/// Clip `c` on `track`, moved with others so that what was at `from` is at `to`; MIDI fits the tempo there.
fn landed(s: &Session, track: TrackId, c: &Clip, from: Samples, to: Samples) -> Clip {
    let mut there = c.clone();
    there.start = to.saturating_add(c.start.saturating_sub(from));
    TickSpan::of(s, c.range(), from).fit(s, track, &mut there, to);
    there
}

/// Copy clips in Shuffle mode, leaving the originals in place: the copies bound for each track
/// land together, the earliest on the [`shuffle_slot`] nearest `delta` away (the originals stay,
/// so they keep their slots), pushing later clips right. A track whose copies would land back on
/// their own clips gets none, so its originals stay where they are. With Automation Follows Edit
/// the automation under each clip is copied with it. Refused, with the reason, where a move would
/// be: a locked clip or a crossfade leaves no room. Returns the copies' ids, and how many
/// automation lanes didn't come along (see `leave_out`).
pub fn shuffle_copy(s: &mut Session, ids: &[ClipId], delta: Samples, dest: &[(TrackId, TrackId)]) -> Result<(Vec<ClipId>, usize), &'static str> {
    let groups: Vec<(TrackId, Samples, Samples)> =
        shuffle_groups(s, ids, dest).into_iter().map(|(d, first)| (d, first, shuffle_slot(s, d, first.saturating_add(delta), &[]))).collect();
    // Each copy with the track its clip is on and the one it lands on.
    type Copy = (TrackId, TrackId, Clip, Vec<(AutoParam, AutomationPoint)>);
    let mut copies: Vec<Copy> = copy_sources(s, ids, dest).into_iter().map(|(t, d, c)| (t, d, c.clone(), copy_automation(s, t, c.range()))).collect();
    let mut out = Vec::with_capacity(copies.len());
    let mut left_out = LeftOut::new();
    for (d, first, at) in groups {
        let block: Vec<&mut Copy> = copies.iter_mut().filter(|l| l.1 == d).collect();
        // Copies landing on their own clips, on their own track, would only push them right.
        if at == first && block.iter().all(|l| l.0 == d) {
            continue;
        }
        let clips: Vec<Clip> = block.iter().map(|l| landed(s, d, &l.2, first, at)).collect();
        let len = clips.iter().map(Clip::end).max().unwrap_or(at).saturating_sub(at);
        make_room(s, d, at, len)?;
        let mut placed = Vec::with_capacity(block.len());
        let room = Range::new(at, at.saturating_add(len));
        keep_shuffle_insert_levels(s, d, room, |s| {
            for ((t, _, from, points), mut c) in block.into_iter().zip(clips) {
                c.id = crate::clip_effects::id_for_copy(s, c.id);
                leave_out(s, (*t, d), points, &mut left_out);
                automation_with_notes(s, &c, from.start, points);
                put_automation(s, d, c.start, points);
                out.push(c.id);
                placed.push(c);
            }
        });
        if let Some(pl) = s.track_mut(d).and_then(|t| t.playlist_mut()) {
            pl.clips.extend(placed);
            pl.sort();
        }
    }
    Ok((out, left_out.len()))
}

/// Place moved clips, overwriting what they cover but not each other, so a crossfaded pair
/// moved together stays a crossfade.
fn put_clips(s: &mut Session, placed: Vec<(TrackId, Clip)>) {
    for (t, c) in &placed {
        clear_range(s, *t, c.range(), false);
    }
    for (t, c) in placed {
        if let Some(pl) = s.track_mut(t).and_then(|t| t.playlist_mut()) {
            pl.clips.push(c);
            pl.sort();
        }
    }
}

/// Whether the Edit window shows track `t`: not hidden, and not inside a closed folder at any level.
pub fn shown(s: &Session, t: &Track) -> bool {
    s.track_shown(t)
}

/// Where the tracks of clips `ids` go when track `from` goes to `to`: each keeps its distance
/// from it among the tracks the Edit window shows, or among all tracks when a hidden one is
/// involved. None when one would land past either end, or on a track that can't hold its clips.
pub fn destinations(s: &Session, ids: &[ClipId], from: TrackId, to: TrackId) -> Option<Vec<(TrackId, TrackId)>> {
    let ids: HashSet<ClipId> = ids.iter().copied().collect();
    let holds = |t: &Track| t.clips().iter().any(|c| ids.contains(&c.id));
    let visible = s.tracks.iter().filter(|t| t.id == from || t.id == to || holds(t)).all(|t| shown(s, t));
    let rows: Vec<&Track> = s.tracks.iter().filter(|t| !visible || shown(s, t)).collect();
    let row = |id: TrackId| rows.iter().position(|t| t.id == id).and_then(|i| isize::try_from(i).ok());
    let shift = row(to)? - row(from)?;
    s.tracks
        .iter()
        .filter(|t| holds(t))
        .map(|t| {
            let d = rows.get(usize::try_from(row(t.id)? + shift).ok()?)?;
            (d.kind.has_playlist() && (d.kind == t.kind || d.kind.is_midi() && t.kind.is_midi())).then_some((t.id, d.id))
        })
        .collect()
}

/// How many channels an audio file has: as loaded, which is what plays, or as the session notes it
/// while the file is missing.
fn source_channels(s: &Session, id: SourceId) -> usize {
    let loaded = s.pool.get(id).map_or(0, |a| a.buffer.channels.len());
    if loaded > 0 { loaded } else { s.source(id).map_or(0, |x| usize::from(x.channels)) }
}

/// Why audio `name` with this many channels would not all play on track `t`, which plays one of them
/// per channel of its own. None when it would.
fn too_narrow(name: &str, channels: usize, t: &Track) -> Option<String> {
    let width = t.channels();
    (width < channels).then(|| format!("{name}: {channels} channels on the {width}-channel track {} — not all of them would play", t.name))
}

/// Why audio file `source` can't be placed on track `to`; None when it can.
pub fn source_refusal(s: &Session, source: SourceId, to: TrackId) -> Option<String> {
    let Some(t) = s.track(to).filter(|t| t.kind == TrackKind::Audio) else { return Some("audio files go on audio tracks".into()) };
    too_narrow(&s.source(source)?.name, source_channels(s, source), t)
}

/// Why clips `ids` can't go where `dest` sends their tracks (see [`destinations`]): one of them would
/// play fewer of its channels there than it does now. None when they all can. A clip that already is
/// on a track too narrow for it can go to one as wide, and a locked clip stays, so it doesn't count.
pub fn move_refusal(s: &Session, ids: &[ClipId], dest: &[(TrackId, TrackId)]) -> Option<String> {
    let ids: HashSet<ClipId> = ids.iter().copied().collect();
    dest.iter().find_map(|(from, to)| {
        let (from, to) = (s.track(*from)?, s.track(*to)?);
        if to.channels() >= from.channels() {
            return None;
        }
        let mut moving = from.clips().iter().filter(|c| ids.contains(&c.id) && !locked(c));
        moving.find_map(|c| too_narrow(&c.name, source_channels(s, c.source()?), to))
    })
}

/// Where clips `ids` go when moved to the nearest shown track above, or `down`, that can hold them
/// all (see [`destinations`] and [`move_refusal`]), or why there is none.
pub fn next_destinations(s: &Session, ids: &[ClipId], down: bool) -> Result<Vec<(TrackId, TrackId)>, String> {
    let none = "no track that way can hold the clips";
    let (from, _) = ids.first().and_then(|id| s.find_clip(*id)).ok_or(none)?;
    let at = s.track_index(from).ok_or(none)?;
    // With a hidden source track, `destinations` counts hidden rows too, so check every target.
    let all_shown = |dest: &Vec<(TrackId, TrackId)>| dest.iter().all(|(_, d)| s.track(*d).is_some_and(|d| shown(s, d)));
    let mut nearest_refusal = None;
    let to = |t: &Track| {
        let dest = destinations(s, ids, from, t.id).filter(all_shown)?;
        let refusal = move_refusal(s, ids, &dest);
        if refusal.is_none() {
            return Some(dest);
        }
        nearest_refusal = nearest_refusal.take().or(refusal);
        None
    };
    let dest = if down { s.tracks.iter().skip(at + 1).find_map(to) } else { s.tracks.iter().take(at).rev().find_map(to) };
    dest.ok_or_else(|| nearest_refusal.unwrap_or_else(|| none.into()))
}

/// The track that clips on `t` land on under a [`destinations`] map.
pub fn lands(dest: &[(TrackId, TrackId)], t: TrackId) -> TrackId {
    dest.iter().find(|(from, _)| *from == t).map_or(t, |(_, d)| *d)
}

/// The earliest of clips `ids` that can move (neither time- nor edit-locked).
pub fn first_movable<'a>(s: &'a Session, ids: &[ClipId]) -> Option<&'a Clip> {
    ids.iter().filter_map(|id| s.find_clip(*id)).map(|(_, c)| c).filter(|c| !locked(c)).min_by_key(|c| c.start)
}

/// One Shuffle lift: where the hole the clip leaves starts and how long it is, how far the clips
/// after it actually close up (none past a lock, none before the session start) and where the
/// first locked clip after it is.
#[derive(Clone, Copy)]
struct Lift {
    id: ClipId,
    start: Samples,
    from: Samples,
    shift: Samples,
    by: Samples,
    lock: Samples,
}

/// Lifting the movable `moving` clips off a track's `spans` the Shuffle way, right to left, in
/// one pass: the lifts in that order, and the spans that stay at the starts they close up to.
/// A hole starts where the clips before it end (a crossfade partner keeps its material) and
/// closes up to the next clip, so silence after the lifted clip stays. Clips are ordered by
/// start, then id, so of two stacked clips the later one counts as after the other.
fn lift_plan(mut sp: Vec<Span>, moving: &HashSet<ClipId>) -> (Vec<Lift>, Vec<Span>) {
    sp.sort_by_key(|c| (c.start, c.id));
    let lifted = |c: &Span| !c.locked && moving.contains(&c.id);
    let reach: Vec<Samples> = std::iter::once(Samples::MIN)
        .chain(sp.iter().scan(Samples::MIN, |far, c| {
            *far = (*far).max(c.end);
            Some(*far)
        }))
        .collect();
    let mut lifts = Vec::new();
    let (mut next, mut next_moves, mut lock) = (None, false, Samples::MAX);
    for (i, c) in sp.iter().enumerate().rev() {
        if !lifted(c) {
            (next, next_moves) = (Some(c.start), !c.locked);
            if c.locked {
                lock = c.start;
            }
            continue;
        }
        let from = reach.get(i).map_or(c.start, |far| c.start.max(*far));
        let shift = next.unwrap_or(c.end).min(c.end).saturating_sub(from).max(0);
        let by = if next_moves { -shift.min(next.unwrap_or(0).max(0)) } else { 0 };
        next = next.map(|n| n.saturating_add(by));
        lifts.push(Lift { id: c.id, start: c.start, from, shift, by, lock });
    }
    let (mut by, mut pending) = (0, lifts.iter().rev());
    let mut staying = Vec::with_capacity(sp.len() - lifts.len());
    for c in sp {
        if lifted(&c) {
            by += pending.next().map_or(0, |l| l.by);
        } else if c.locked {
            by = 0;
            staying.push(c);
        } else {
            staying.push(Span { start: c.start.saturating_add(by), end: c.end.saturating_add(by), ..c });
        }
    }
    (lifts, staying)
}

/// Where Shuffle can land material on `track` once the movable `moving` clips have left it (later
/// clips close each gap): the clip boundaries, never inside a clip or a crossfade, sorted. Empty
/// for an empty track.
pub fn shuffle_slots(s: &Session, track: TrackId, moving: &[ClipId]) -> Vec<Samples> {
    let clips = s.track(track).map(|t| t.clips()).unwrap_or_default();
    let (_, mut sp) = lift_plan(spans(clips), &moving.iter().copied().collect());
    sp.sort_by_key(|c| c.start);
    let reach: Vec<Samples> = sp
        .iter()
        .scan(Samples::MIN, |far, c| {
            *far = (*far).max(c.end);
            Some(*far)
        })
        .collect();
    let inside = |b: Samples| reach.get(sp.partition_point(|c| c.start < b).wrapping_sub(1)).is_some_and(|far| *far > b);
    let mut slots: Vec<Samples> = sp.iter().flat_map(|c| [c.start, c.end]).filter(|b| !inside(*b)).collect();
    slots.sort_unstable();
    slots.dedup();
    slots
}

/// The slot nearest `at` (the earlier one on a tie), or the session start when there are none.
pub fn nearest_slot(slots: &[Samples], at: Samples) -> Samples {
    let i = slots.partition_point(|b| *b < at);
    [i.checked_sub(1), Some(i)].into_iter().flatten().filter_map(|i| slots.get(i)).copied().min_by_key(|b| b.abs_diff(at)).unwrap_or(0)
}

/// Where Shuffle mode lands material dropped at `at` on `track` (see [`shuffle_slots`]).
pub fn shuffle_slot(s: &Session, track: TrackId, at: Samples, moving: &[ClipId]) -> Samples {
    nearest_slot(&shuffle_slots(s, track, moving), at)
}

/// Why [`lift_all`] takes clips off their track.
#[derive(Clone, Copy)]
enum Lifted<'a> {
    /// To put them down elsewhere. The lanes named here keep their automation.
    Moved(&'a HashSet<AutoParam>),
    /// For good: what closes up plays at the levels it had.
    Deleted,
}

/// Lift the movable `moving` clips off a track the Shuffle way (see [`lift_plan`]) and return them. With
/// [`Lifted::Moved`] and Automation Follows Edit their automation leaves with them, but for the lanes that stay (where
/// later clips close up over that time, it goes with the time, as on any lane), and each clip comes with the automation
/// that was under it, timed from its start. The levels around the gap come from before the points are taken, even if
/// the gap stays open. With [`Lifted::Deleted`] the automation stays on the lane and the clips come back without points.
/// With Automation Follows Edit the lane closes up, and a gap that stays open keeps a line between its edge values.
fn lift_all(s: &mut Session, track: TrackId, moving: &HashSet<ClipId>, why: Lifted<'_>) -> Vec<(Clip, Vec<(AutoParam, AutomationPoint)>)> {
    let Some(clips) = s.track(track).map(|t| spans(t.clips())) else { return Vec::new() };
    // Where the clips that stay are on the lanes so far: each lift moves those behind it.
    let mut behind: Vec<Range> = clips.iter().filter(|c| c.locked || !moving.contains(&c.id)).map(|c| Range::new(c.start, c.end)).collect();
    let (lifts, staying) = lift_plan(clips, moving);
    let mut points: HashMap<ClipId, Vec<(AutoParam, AutomationPoint)>> = HashMap::new();
    for l in &lifts {
        let end = l.from.saturating_add(l.shift);
        let taken = match why {
            Lifted::Moved(stay) => {
                let mut taken = Vec::new();
                // A gap that stays open still has neighbouring material whose level can depend on the removed points.
                let mut edges = Vec::new();
                if l.by == 0 && l.from < end {
                    if l.from > 0 && behind.iter().any(|c| c.start < l.from) {
                        edges.push(l.from - 1);
                    }
                    if behind.iter().any(|c| c.end > end) {
                        edges.push(end);
                    }
                }
                follow_automation(s, track, end, (l.by, l.lock), &behind, |lane| {
                    let points = lane.points.iter().filter(|p| (l.from..end).contains(&p.at));
                    let before = taken.len();
                    taken.extend(points.map(|p| (lane.param.clone(), AutomationPoint { at: p.at.saturating_sub(l.start), value: p.value })));
                    if taken.len() != before && !stay.contains(&lane.param) {
                        let heard: Vec<_> = edges.iter().map(|&at| (at, lane.value_at(at, 0.0))).collect();
                        lane.clear_range(l.from, end);
                        keep_levels(lane, &heard);
                    }
                });
                for c in behind.iter_mut().filter(|c| c.start >= end && c.start < l.lock) {
                    *c = shifted(*c, l.by);
                }
                taken
            }
            Lifted::Deleted => {
                // Time that doesn't close up stays, without its points.
                flatten_automation(s, track, l.from, end.saturating_add(l.by), &HashSet::new());
                close_up_automation(s, track, end, (l.by, l.lock));
                Vec::new()
            }
        };
        points.insert(l.id, taken);
    }
    let Some(pl) = s.track_mut(track).and_then(|t| t.playlist_mut()) else { return Vec::new() };
    let starts: HashMap<ClipId, Samples> = staying.iter().map(|c| (c.id, c.start)).collect();
    let (out, kept): (Vec<Clip>, Vec<Clip>) = std::mem::take(&mut pl.clips).into_iter().partition(|c| points.contains_key(&c.id));
    pl.clips = kept;
    for c in &mut pl.clips {
        if let Some(start) = starts.get(&c.id) {
            c.start = *start;
        }
    }
    pl.sort();
    out.into_iter()
        .map(|c| {
            let p = points.remove(&c.id).unwrap_or_default();
            (c, p)
        })
        .collect()
}

/// Which clips a track has, and from where to where.
fn places(t: &Track) -> HashSet<(ClipId, Samples, Samples)> {
    t.clips().iter().map(|c| (c.id, c.start, c.end())).collect()
}

/// Past the last clip that changed its place since `was`, nothing on the track moved: from there on the lanes get back
/// what they had, `automation`. Taking a clip out of a gap that stays open and putting one in again clears points there.
fn put_back_unmoved_automation(t: &mut Track, was: &HashSet<(ClipId, Samples, Samples)>, automation: Vec<AutomationLane>) {
    let Some(still) = was.symmetric_difference(&places(t)).map(|c| c.2).max() else {
        t.automation = automation;
        return;
    };
    for old in automation.into_iter().filter(|l| !l.points.is_empty()) {
        let lane = t.lane_mut(&old.param);
        if lane.points.is_empty() {
            *lane = old;
            continue;
        }
        let heard = [(still - 1, lane.value_at(still - 1, 0.0)), (still, old.value_at(still, 0.0))];
        lane.clear_range(still, Samples::MAX);
        for p in old.points.iter().filter(|p| p.at >= still) {
            lane.set_point(p.at, p.value);
        }
        keep_levels(lane, &heard);
    }
}

/// The movable clips `ids` grouped by the track they land on (per `dest`): each destination and
/// the start of its earliest clip, which Shuffle lands on a slot; the others keep their distance.
pub fn shuffle_groups(s: &Session, ids: &[ClipId], dest: &[(TrackId, TrackId)]) -> Vec<(TrackId, Samples)> {
    let ids: HashSet<ClipId> = ids.iter().copied().collect();
    let mut groups: Vec<(TrackId, Samples)> = Vec::new();
    for t in &s.tracks {
        for c in t.clips().iter().filter(|c| ids.contains(&c.id) && !locked(c)) {
            let d = lands(dest, t.id);
            match groups.iter_mut().find(|g| g.0 == d) {
                Some(g) => g.1 = g.1.min(c.start),
                None => groups.push((d, c.start)),
            }
        }
    }
    groups
}

/// Move clips in Shuffle mode: each leaves its track (later clips close the gap, see
/// [`lift_plan`]), and the clips bound for each track land together, the earliest on the
/// [`shuffle_slot`] nearest `delta` away, pushing later clips right. With Automation Follows Edit
/// their automation travels with them. Refused, with the reason, when a locked clip or a
/// crossfade leaves no room. Returns how many clips moved, and how many automation lanes didn't
/// come along to another track (see `leave_out`; [`lift_all`] says what stays on the old one).
pub fn shuffle_clips(s: &mut Session, ids: &[ClipId], delta: Samples, dest: &[(TrackId, TrackId)]) -> Result<(usize, usize), &'static str> {
    let groups: Vec<(TrackId, Samples, Samples)> =
        shuffle_groups(s, ids, dest).into_iter().map(|(d, first)| (d, first, shuffle_slot(s, d, first.saturating_add(delta), ids))).collect();
    let moving: HashSet<ClipId> = ids.iter().copied().collect();
    let sources: Vec<TrackId> = s.tracks.iter().filter(|t| t.clips().iter().any(|c| moving.contains(&c.id) && !locked(c))).map(|t| t.id).collect();
    let before: Vec<_> = sources
        .iter()
        .filter(|t| s.edit.automation_follows_edit && lands(dest, **t) == **t)
        .filter_map(|t| s.track(*t))
        .map(|t| (t.id, places(t), t.automation.clone()))
        .collect();
    let mut lifted = Vec::new();
    let mut left_out = LeftOut::new();
    for t in sources {
        let d = lands(dest, t);
        // What the other track can't take isn't lifted off this one. Nothing is looked up unless automation follows.
        // Settled here for the landing too: the other track's own clips may take its automation away in between.
        let stay = if d != t && s.edit.automation_follows_edit { refused_lanes(s, (t, d)) } else { HashSet::new() };
        for (c, mut points) in lift_all(s, t, &moving, Lifted::Moved(&stay)) {
            points.retain(|(param, _)| {
                let comes = !stay.contains(param);
                if !comes {
                    left_out.insert((t, param.clone()));
                }
                comes
            });
            lifted.push((t, d, c, points));
        }
    }
    for (d, first, at) in groups {
        let block: Vec<&mut (TrackId, TrackId, Clip, Vec<(AutoParam, AutomationPoint)>)> = lifted.iter_mut().filter(|l| l.1 == d).collect();
        let clips: Vec<Clip> = block.iter().map(|l| landed(s, d, &l.2, first, at)).collect();
        let len = clips.iter().map(Clip::end).max().unwrap_or(at).saturating_sub(at);
        make_room(s, d, at, len)?;
        let mut placed = Vec::new();
        let room = Range::new(at, at.saturating_add(len));
        keep_shuffle_insert_levels(s, d, room, |s| {
            for ((_, _, from, points), c) in block.into_iter().zip(clips) {
                automation_with_notes(s, &c, from.start, points);
                put_automation(s, d, c.start, points);
                placed.push(c);
            }
        });
        if let Some(pl) = s.track_mut(d).and_then(|t| t.playlist_mut()) {
            pl.clips.extend(placed);
            pl.sort();
        }
    }
    for (t, was, automation) in before {
        if let Some(t) = s.track_mut(t) {
            put_back_unmoved_automation(t, &was, automation);
        }
    }
    Ok((lifted.len(), left_out.len()))
}

/// How far a Grabber drag by `raw` moves `clip` in Grid mode: Absolute puts its sync point (its
/// start when it has none inside the clip) on the nearest grid line; Relative moves it by whole
/// grid steps, keeping its offset from the grid.
pub fn grid_delta(s: &Session, clip: &Clip, raw: Samples, relative: bool, moving: &[ClipId]) -> Samples {
    let sync = if (0..clip.length).contains(&clip.sync_point) { clip.sync_point } else { 0 };
    let anchor = clip.start.saturating_add(sync);
    let from = if relative { s.grid_line_at_or_before_excluding(anchor, moving) } else { anchor };
    s.snap_to_grid_excluding(from.saturating_add(raw), moving).saturating_sub(from)
}

/// Timeline bounds used by the Trim tool for the clip's source, including the current clip extent.
pub fn trim_source_bounds(s: &Session, clip: &Clip) -> Option<(Samples, Samples)> {
    // The mixer reads from offset + rel / stretch, so the source spans stretch times as many timeline samples.
    let stretch = if clip.stretch.is_finite() && clip.stretch > 0.0 { clip.stretch } else { 1.0 };
    let scale = |n: Samples| if (stretch - 1.0).abs() >= 1e-9 { (n as f64 * stretch).round() as Samples } else { n };
    let start = clip.start.saturating_sub(scale(clip.source_offset()));
    material_len(s, clip).map(|n| (start.min(clip.start), start.saturating_add(scale(n)).max(clip.end())))
}

/// Trim a clip's edges to `start` and/or `end` like the Trim tool, never past its file. In
/// Shuffle mode the start stays put (the material slides under it) and later clips follow the
/// change, up to a locked clip; otherwise a trim stops at the neighbouring clips.
pub fn trim_clip(s: &mut Session, id: ClipId, start: Option<Samples>, end: Option<Samples>, shuffle: bool) -> Option<Clip> {
    let (track, old_start, old_end) = s.find_clip(id).map(|(t, c)| (t, c.start, c.end()))?;
    let (c, cut) = trimmed_with(s, id, start, end, shuffle, &[])?;
    trim_kept_performance(s, id, cut);
    trim_kept_swing(s, id, cut);
    let pl = s.track_mut(track).and_then(|t| t.playlist_mut())?;
    *pl.clip_mut(id)? = c.clone();
    pl.sort();
    if shuffle {
        let (by, lock) = ripple(s, track, old_start.saturating_add(1), c.end().saturating_sub(old_end));
        // The audio from the cut on now plays from the clip's start, as after a Shuffle cut of the head; what
        // was after the clip's end moves by the rest. The trimmed end is worked out from the clip, as the ripple can
        // stop short of it.
        let head = old_start.saturating_sub(cut);
        let tail = c.end().saturating_sub(old_end).saturating_sub(head);
        follow_trim_automation(s, track, (cut.max(old_start), old_end), (head, tail, by, lock));
    }
    Some(c)
}

fn trim_timeline_bounds(s: &Session, track: TrackId, old: &Clip, shuffle: bool, together: &[ClipId]) -> (Samples, Samples) {
    let (mut lo, mut hi) = (Samples::MIN, Samples::MAX);
    if shuffle {
        let room = shuffle_room(s, track, old.end()).max(0);
        lo = old.start.saturating_sub(room);
        hi = old.end().saturating_add(room);
    } else {
        let others = s.track(track).map(|t| t.clips()).unwrap_or_default().iter().filter(|c| c.id != old.id && !together.contains(&c.id));
        if let Some(prev) = others.clone().filter(|c| c.start < old.start).map(Clip::end).max() {
            lo = lo.max(prev.min(old.start));
        }
        if let Some(next) = others.filter(|c| c.start > old.start).map(|c| c.start).min() {
            hi = hi.min(next.max(old.end()));
        }
        lo = lo.max(0);
    }
    (lo, hi)
}

/// How far the Trim tool can extend either edge of an unlocked clip.
pub fn trim_extension_bounds(s: &Session, id: ClipId, shuffle: bool) -> Option<(Samples, Samples)> {
    let (track, clip) = s.find_clip(id).filter(|(_, c)| !c.edit_locked)?;
    let (lo, hi) = trim_timeline_bounds(s, track, clip, shuffle, &[]);
    Some(trim_source_bounds(s, clip).map_or((lo, hi), |(start, end)| (lo.max(start), hi.min(end))))
}

/// The clip [`trim_clip`] would leave, without changing the session, so a trim drag can draw it
/// before release. None for a missing or edit-locked clip.
pub fn trimmed_clip(s: &Session, id: ClipId, start: Option<Samples>, end: Option<Samples>, shuffle: bool) -> Option<Clip> {
    trimmed_with(s, id, start, end, shuffle, &[]).map(|(c, _)| c)
}

/// [`trimmed_clip`] for one of the clips `together`, which are trimmed to the same place: they don't stop one another.
/// Also gives where the clip's start was cut, which Shuffle then moves back to where it was.
pub(crate) fn trimmed_with(
    s: &Session,
    id: ClipId,
    start: Option<Samples>,
    end: Option<Samples>,
    shuffle: bool,
    together: &[ClipId],
) -> Option<(Clip, Samples)> {
    let (track, old) = s.find_clip(id).filter(|(_, c)| !c.edit_locked)?;
    let (lo, hi) = trim_timeline_bounds(s, track, old, shuffle, together);
    let t = TimeCtx::of(s);
    let mut c = old.clone();
    let mut cut = old.start;
    if let Some(at) = start {
        let at = at.max(trim_source_bounds(s, &c).map_or(lo, |(f, _)| lo.max(f)));
        trim_start(&mut c, at);
        rebase_midi_start(&mut c, old.start, t);
        cut = c.start;
        if shuffle {
            c.start = old.start;
        }
    }
    if let Some(at) = end {
        c.trim_end_to(at.min(trim_source_bounds(s, &c).map_or(hi, |(_, f)| hi.min(f))));
    }
    Some((c, cut))
}

/// Length of the file or movie under a clip; None for MIDI, which has no end.
fn material_len(s: &Session, c: &Clip) -> Option<Samples> {
    match c.content {
        ClipContent::Audio { source, .. } => s.source(source).map(|src| i64::try_from(src.frames).unwrap_or(i64::MAX)),
        ClipContent::Video { source, .. } => s.video(source).map(|v| s.sample_rate.samples(v.duration.clamp(0.0, 1e7))),
        ClipContent::Midi { .. } => None,
    }
}

/// Why a crossfade can't be made at a boundary: neither clip has audio in its file past it.
pub const NO_CROSSFADE_AUDIO: &str = "can't create a crossfade here: neither clip has audio past the boundary to overlap";

/// What [`create_fades`] did on a track.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FadesMade {
    /// Fades and crossfades created.
    pub made: usize,
    /// Crossfades made shorter than the selection asked, because a clip has too little audio past
    /// the boundary.
    pub shortened: usize,
    /// Boundaries left as they were because neither clip has audio past them to overlap.
    pub skipped: usize,
}

/// How far each clip of a pair reaches past the boundary between them in a crossfade, and how far was asked for.
struct CrossfadeReach {
    /// Samples the earlier clip is extended by after the boundary.
    ext_a: Samples,
    /// Samples the later clip is extended by before the boundary.
    ext_b: Samples,
    before: Samples,
    after: Samples,
}

/// The crossfade over `range` at the boundary between `a` and the clip `b` that starts where it ends, held to the
/// audio in their files (`frames`: their lengths, if they have one).
fn crossfade_reach(a: &Clip, b: &Clip, range: Range, frames: (Option<Samples>, Option<Samples>), crossed: bool) -> CrossfadeReach {
    // Whether `c`, extended from `was`, still plays every sample from inside its file. Extending
    // a stretched clip's start rounds its offset, so a whole handle can shift the end past the
    // file by a frame; a clip that already read past it may not read further.
    let inside = |c: &Clip, was: &Clip, frames: Option<Samples>| {
        frames.is_none_or(|n| c.source_offset() >= was.source_offset().min(0) && last_frame(c) <= last_frame(was).max(n - 1))
    };
    // `b` keeps starting after `a`: clips with the same start have no order between them, and
    // the crossfade could then be taken for its reverse.
    let before = if crossed && range.start <= a.start { 0 } else { b.start - range.start.max(a.start + 1) };
    let after = if crossed && range.end >= b.end() { 0 } else { range.end.min(b.end()) - a.end() };
    // Handles in timeline samples: the mixer plays a stretched clip from `offset + rel / stretch`,
    // so each file sample spans `stretch` timeline samples.
    let a_handle = frames.0.map_or(0, |n| playable_len(n.saturating_sub(a.source_offset()), a.stretch).saturating_sub(a.length)).max(0);
    let b_handle = timeline_len(b.source_offset(), b.stretch).max(0);
    // Extend each clip into the other's territory using its handles, as far as it stays
    // inside its file.
    let ext_a = (0..=after.min(a_handle).max(0))
        .rev()
        .find(|&e| {
            let mut t = a.clone();
            t.length += e;
            inside(&t, a, frames.0)
        })
        .unwrap_or(0);
    let ext_b = (0..=before.min(b_handle).max(0))
        .rev()
        .find(|&e| {
            let mut t = b.clone();
            trim_start(&mut t, b.start - e);
            inside(&t, b, frames.1)
        })
        .unwrap_or(0);
    CrossfadeReach { ext_a, ext_b, before, after }
}

/// The overlap [`create_fades`] over `range` leaves at the boundary between `a` and `b`, or `None` when it makes no
/// crossfade there.
pub fn crossfade_span(s: &Session, a: &Clip, b: &Clip, range: Range) -> Option<Range> {
    let boundary = a.end();
    if b.start != boundary || range.start >= boundary || range.end <= boundary {
        return None;
    }
    let reach = crossfade_reach(a, b, range, (material_len(s, a), material_len(s, b)), false);
    let span = Range::new(boundary - reach.ext_b, boundary + reach.ext_a);
    (!span.is_empty()).then_some(span)
}

/// Create fades from a selection (the incumbent's Edit › Fades › Create semantics):
/// a range across a clip boundary makes a crossfade; at a clip start a fade-in; at its end a fade-out.
///
/// A crossfade needs each clip to play on past the boundary, which only the audio in its file
/// beyond the clip edge (its handle) allows. The crossfade covers the part of the selection both
/// clips can play: it is shortened on a side whose clip has too little audio, and both clips fade
/// over that one span. A boundary where neither clip has any is skipped and left as it is.
/// Two clips that overlap already, as after a first run, keep their overlap when the selection covers it, and it
/// grows towards an end of the selection that lies inside a clip, as far as the handles allow. A selection of whole
/// clips changes only the shape.
pub fn create_fades(s: &mut Session, track: TrackId, range: Range, shape: FadeShape) -> FadesMade {
    let mut out = FadesMade::default();
    if range.is_empty() {
        return out;
    }
    // File lengths under each clip; the handles are worked out from the clip as it is when its
    // boundary comes up, since extending a stretched clip's start rounds its offset.
    let material: Vec<(ClipId, Option<Samples>)> = {
        let Some(tr) = s.track(track) else { return out };
        tr.clips().iter().map(|c| (c.id, material_len(s, c))).collect()
    };
    let frames = |c: &Clip| material.iter().find(|m| m.0 == c.id).and_then(|m| m.1);
    let Some(pl) = s.track_mut(track).and_then(|t| t.playlist_mut()) else { return out };
    pl.sort();
    let mut xfaded: Vec<ClipId> = Vec::new();
    let n = pl.clips.len();
    // Crossfades between adjacent clips whose boundary is inside the range.
    for i in 0..n.saturating_sub(1) {
        let (Some(a), Some(b)) = (pl.clips.get(i).cloned(), pl.clips.get(i + 1).cloned()) else { continue };
        let butted = b.start == a.end() && range.start < b.start && range.end > b.start;
        // A clip that lies inside the other is no neighbour. One that ends with it can be, which the fades tell: both
        // span the overlap, give or take the rounding of another sample rate.
        let overlap = a.end() - b.start;
        let shorter = a.fade_out.len.min(b.fade_in.len);
        let neighbours = a.start < b.start && (a.end() < b.end() || a.end() == b.end() && shorter > 0 && shorter + 2 >= overlap);
        let crossed = overlap > 0 && neighbours && range.start <= b.start && range.end >= a.end();
        if butted || crossed {
            let CrossfadeReach { ext_a, ext_b, before, after } = crossfade_reach(&a, &b, range, (frames(&a), frames(&b)), crossed);
            // Neither clip gets a plain fade at this boundary either: that would dip there.
            xfaded.push(a.id);
            xfaded.push(b.id);
            let len = overlap + ext_a + ext_b;
            if len == 0 {
                out.skipped += 1;
                continue;
            }
            if ext_a < after || ext_b < before {
                out.shortened += 1;
            }
            if let Some(ca) = pl.clips.get_mut(i) {
                ca.length += ext_a;
                ca.fade_out = Fade { len: len.min(ca.length), shape, curvature: 0.0 };
            }
            if let Some(cb) = pl.clips.get_mut(i + 1) {
                let old = cb.start;
                trim_start(cb, old - ext_b);
                cb.fade_in = Fade { len: len.min(cb.length), shape, curvature: 0.0 };
            }
            out.made += 1;
        }
    }
    out.made += fade_edges(&mut pl.clips, range, shape, &xfaded);
    out
}

/// A fade-in on each clip whose start is in `range`, a fade-out on each whose end is, but none on a clip that lies
/// inside it or is in `except`. The number of fades made.
pub(crate) fn fade_edges(clips: &mut [Clip], range: Range, shape: FadeShape, except: &[ClipId]) -> usize {
    let mut made = 0;
    for c in clips.iter_mut().filter(|c| !except.contains(&c.id)) {
        if range.start <= c.start && range.end > c.start && range.end < c.end() {
            c.fade_in = Fade { len: range.end - c.start, shape, curvature: 0.0 };
            made += 1;
        } else if range.end >= c.end() && range.start > c.start && range.start < c.end() {
            c.fade_out = Fade { len: c.end() - range.start, shape, curvature: 0.0 };
            made += 1;
        }
    }
    made
}

/// Remove fades on clips touching `range`.
pub fn delete_fades(s: &mut Session, track: TrackId, range: Range) -> usize {
    let tempo = s.tempo.clone();
    let tc = TimeCtx { tempo: &tempo, sr: s.sample_rate };
    let mut performances = std::mem::take(&mut s.midi_originals);
    let Some(pl) = s.track_mut(track).and_then(|t| t.playlist_mut()) else {
        s.midi_originals = performances;
        return 0;
    };
    // Of two that start together, the one that ends first is the earlier one.
    pl.clips.sort_by_key(|c| (c.start, c.end(), c.id.0));
    let before: Vec<_> = pl.clips.iter().map(|c| (c.range(), c.fade_in.len, c.fade_out.len)).collect();
    let mut n = 0;
    let mut touched: HashSet<ClipId> = HashSet::new();
    for c in &mut pl.clips {
        if c.range().overlaps(&range) || (range.is_empty() && c.range().contains(range.start)) {
            touched.insert(c.id);
            if c.fade_in.len > 0 || c.fade_out.len > 0 {
                n += 1;
            }
            c.fade_in = Fade::default();
            c.fade_out = Fade::default();
        }
    }
    // Overlapping (crossfaded) neighbours in the range are trimmed back to the midpoint; other overlaps stay as they are.
    // A clip that lies inside another is no neighbour: both keep their length, and the outer one meets the next clip.
    // Two that share a start or an end can still be a crossfade, which its fades tell: both span the overlap, give or take
    // the rounding of another sample rate.
    let crossfaded = |a: usize, b: usize| {
        let (Some((a, _, fade_out)), Some((b, fade_in, _))) = (before.get(a), before.get(b)) else { return false };
        *fade_out > 0 && *fade_in > 0 && fade_out.min(fade_in) + 2 >= a.end - b.start
    };
    let mut row: Vec<(usize, ClipId, Range)> = Vec::new();
    for (i, clip) in pl.clips.iter().enumerate() {
        let range = clip.range();
        while row.pop_if(|(a, _, r)| r.start == range.start && r.end < range.end && !crossfaded(*a, i)).is_some() {}
        if row.last().is_none_or(|(a, _, r)| range.end > r.end || (range.end == r.end && crossfaded(*a, i))) {
            row.push((i, clip.id, range));
        }
    }
    let mut cut = Vec::new();
    for pair in row.windows(2) {
        let [(i, a_id, a), (next, b_id, b)] = pair else { continue };
        if a.end > b.start && (touched.contains(a_id) || touched.contains(b_id)) {
            let mid = b.start + (a.end - b.start) / 2;
            if let Some(a) = pl.clips.get_mut(*i) {
                a.trim_end_to(mid);
            }
            if let Some(b) = pl.clips.get_mut(*next) {
                let old = b.start;
                trim_performance(&mut performances, b, mid, tc);
                trim_start(b, mid);
                cut.push((b.id, rebase_midi_start(b, old, tc)));
            }
        }
    }
    // Trimming can move a start past a later clip's start when one clip overlapped several.
    pl.sort();
    s.midi_originals = performances;
    for (id, delta) in cut {
        crate::clip_effects::cut_step_start(s, id, delta);
    }
    n
}

#[cfg(test)]
mod tests;
