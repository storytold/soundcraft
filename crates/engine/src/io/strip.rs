#[cfg(test)]
use super::import::add_source;
use super::{Arc, AtomicBool, Clip, EngineError, Ordering, Range, Result, Samples, Session, TrackId};
use soundcraft_dsp::follow::part;

/// Limit a range used for rendering to the track's material (plus a second), so a huge
/// selection never renders hours of silence.
pub fn bounded_to_track(s: &Session, t: TrackId, r: Range) -> Range {
    let Some(tr) = s.track(t) else { return Range::point(r.start) };
    let end = tr.clips().iter().map(Clip::end).max().unwrap_or(0).saturating_add(s.sample_rate.samples(1.0));
    let start = r.start.max(0).min(end);
    Range::new(start, r.end.min(end).max(start))
}

/// Transient positions (absolute) in a track's clips within `r`. Refused when a streamed source
/// could not be read, so unreadable audio is not taken for silence.
pub fn transients_in(s: &Session, t: TrackId, r: Range, sens: f32) -> Result<Vec<Samples>> {
    let r = if r.is_empty() { Range::new(0, s.content_end()) } else { r };
    let r = bounded_to_track(s, t, r);
    let label = s.track(t).map_or("", |x| x.name.as_str());
    let audio = part(0.0, 0.4, || super::render_clips_whole(s, t, r, label))?;
    let hits = part(0.4, 1.0, || soundcraft_dsp::offline::detect_transients(&audio, s.sample_rate.as_f64() as f32, sens));
    super::go_on(1, 1)?;
    Ok(hits.into_iter().map(|i| r.start + i as i64).collect())
}

/// What Strip Silence does with the clips inside the selection once it has found the silence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StripMode {
    /// Remove the silent parts and keep the parts that hold audio.
    Strip,
    /// Remove the parts that hold audio and keep the silent parts.
    Extract,
    /// Separate the clips at the boundaries of the silent parts without removing any clip.
    Separate,
}

impl StripMode {
    pub fn from_id(id: &str) -> Option<Self> {
        match id {
            "strip" => Some(Self::Strip),
            "extract" => Some(Self::Extract),
            "separate" => Some(Self::Separate),
            _ => None,
        }
    }
}

/// The names Strip Silence gives the clips it leaves in the selection: `name`, then `zeros` zeros,
/// then a number that starts at `number` and counts up one clip at a time, then `suffix`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StripNames {
    pub name: String,
    pub number: u64,
    pub zeros: usize,
    pub suffix: String,
}

impl Default for StripNames {
    fn default() -> Self {
        Self { name: String::new(), number: 1, zeros: 0, suffix: String::new() }
    }
}

impl StripNames {
    /// The largest first number.
    pub const MAX_NUMBER: u64 = soundcraft_model::AutoName::MAX_NUMBER;
    /// The most zeros before the number.
    pub const MAX_ZEROS: usize = soundcraft_model::AutoName::MAX_ZEROS;

    /// The name of the clip `i` places after the first one.
    pub fn clip_name(&self, i: u64) -> String {
        format!("{}{}{}{}", self.name, "0".repeat(self.zeros), self.number.saturating_add(i), self.suffix)
    }
}

impl From<&soundcraft_model::AutoName> for StripNames {
    fn from(a: &soundcraft_model::AutoName) -> Self {
        Self { name: a.name.clone(), number: a.number, zeros: a.zeros, suffix: a.suffix.clone() }
    }
}

/// Names the audio clips that lie inside `r` on `t` with `names`, in time order, the first of them
/// `next` places after `names.number`. A locked clip, which Strip Silence leaves alone, keeps its
/// name and takes no number. Returns how many clips it named.
pub fn name_stripped_clips(s: &mut Session, t: TrackId, r: Range, names: &StripNames, next: u64) -> u64 {
    let r = bounded_to_track(s, t, r);
    let Some(pl) = s.track_mut(t).and_then(|x| x.playlist_mut()) else { return 0 };
    let mut inside: Vec<&mut Clip> = pl.clips.iter_mut().filter(|c| strippable(c) && c.start >= r.start && c.end() <= r.end).collect();
    inside.sort_by_key(|c| (c.start, c.id.0));
    let mut named = 0;
    for c in inside {
        c.name = names.clip_name(next.saturating_add(named));
        named += 1;
    }
    named
}

/// Strip Silence: separate the clips inside `r` where silence starts and ends, then keep only the
/// non-silent ranges (`Strip`), only the silent ranges (`Extract`), or every piece (`Separate`).
/// `pad` is the clip start and end pad added around each non-silent range. Returns the number of
/// ranges kept: non-silent ranges for `Strip` and `Separate`, silent ranges that still hold a clip for
/// `Extract`. The new pieces that are kept take Auto Rename names in time order, and the removed
/// ones do not. When `named` is true the caller names the audio clips left inside `r` with
/// [`name_stripped_clips`], so those clips do not take Auto Rename names either. A clip that Strip
/// Silence doesn't work on (see [`strippable`]) is neither cut nor removed.
#[allow(clippy::too_many_arguments)]
pub fn strip_silence(
    s: &mut Session,
    t: TrackId,
    r: Range,
    thr: f32,
    min_len: Samples,
    pad: (Samples, Samples),
    mode: StripMode,
    named: bool,
) -> Result<usize> {
    let r = bounded_to_track(s, t, r);
    // Only here: the preview can still show where the other clips would be cut. A clip that is left alone may miss its file.
    let heard = |c: &&Clip| strippable(c) && !c.muted && c.range().overlaps(&r);
    s.track(t).into_iter().flat_map(|x| x.clips()).filter(heard).try_for_each(|c| super::refuse_missing_clip(s, "edit.strip_silence", c))?;
    let keep = non_silent(s, t, r, thr, min_len, pad, &AtomicBool::new(false))?;
    let mut cut_points = vec![r.start];
    for (a, b) in &keep {
        cut_points.push(*a);
        cut_points.push(*b);
    }
    cut_points.push(r.end);
    let old: std::collections::HashSet<_> = s.track(t).map(|x| x.clips().iter().map(|c| c.id).collect()).unwrap_or_default();
    crate::edit::separate_at_points(s, t, &cut_points);
    let ids = |s: &Session| s.track(t).map(|x| x.clips().iter().map(|c| c.id).collect::<std::collections::HashSet<_>>()).unwrap_or_default();
    let pieces = ids(s);
    let kept = strip_pieces(s, t, r, &keep, mode);
    // The tempo that a piece got when it was cut off goes with it.
    let left = ids(s);
    for id in pieces.iter().filter(|id| !left.contains(id) && !old.contains(id)) {
        s.edit.values.remove(&format!("clip.bpm.{}", id.0));
    }
    crate::edit::auto_name_new_clips(s, t, &old, |c| !(named && c.is_audio() && c.start >= r.start && c.end() <= r.end));
    Ok(kept)
}

/// Whether Strip Silence works on `c`. All of a MIDI clip would read as silence, as it has no audio, and a time- or
/// edit-locked clip stays whole.
fn strippable(c: &Clip) -> bool {
    c.is_audio() && !crate::edit::locked(c)
}

/// Removes the pieces that Strip Silence does not keep in `mode` and returns the number of ranges kept.
fn strip_pieces(s: &mut Session, t: TrackId, r: Range, keep: &[(Samples, Samples)], mode: StripMode) -> usize {
    if mode == StripMode::Separate {
        return keep.len();
    }
    let mut gaps = Vec::new();
    let mut prev = r.start;
    for (a, b) in keep {
        if *a > prev {
            gaps.push(Range::new(prev, *a));
        }
        prev = *b;
    }
    if prev < r.end {
        gaps.push(Range::new(prev, r.end));
    }
    let audio: Vec<Range> = keep.iter().map(|(a, b)| Range::new(*a, *b)).collect();
    let remove = if mode == StripMode::Extract { &audio } else { &gaps };
    let inside = |c: &Clip, g: &Range| c.start >= g.start && c.end() <= g.end;
    // The range of `rs` holding `c`: by binary search when `rs` is ascending and disjoint (the
    // usual case, checked once by the caller), by scan otherwise.
    let holder = |rs: &[Range], sorted: bool, c: &Clip| {
        if sorted {
            let i = rs.partition_point(|g| g.end < c.end());
            rs.get(i).filter(|g| inside(c, g)).map(|_| i)
        } else {
            rs.iter().position(|g| inside(c, g))
        }
    };
    let ordered = |rs: &[Range]| rs.windows(2).all(|w| w[0].end <= w[1].start);
    let Some(pl) = s.track_mut(t).and_then(|x| x.playlist_mut()) else { return if mode == StripMode::Extract { 0 } else { keep.len() } };
    let sorted = ordered(remove);
    pl.clips.retain(|c| !strippable(c) || holder(remove, sorted, c).is_none());
    if mode == StripMode::Extract {
        let sorted = ordered(&gaps);
        let held: std::collections::HashSet<usize> = pl.clips.iter().filter_map(|c| holder(&gaps, sorted, c)).collect();
        return held.len();
    }
    keep.len()
}

/// The ranges [`strip_silence`] finds on `t` inside `r` with the same settings: the non-silent ranges
/// with `pad` added, which Strip keeps, and the clips it leaves alone. The session is read and not
/// changed. Setting `stop` ends the scan with an error before the next window of audio is rendered.
pub fn strip_silence_ranges(
    s: &Session,
    t: TrackId,
    r: Range,
    thr: f32,
    min_len: Samples,
    pad: (Samples, Samples),
    stop: &AtomicBool,
) -> Result<Vec<Range>> {
    let r = bounded_to_track(s, t, r);
    let mut ranges: Vec<Range> = non_silent(s, t, r, thr, min_len, pad, stop)?.into_iter().map(|(a, b)| Range::new(a, b)).collect();
    ranges.extend(s.track(t).into_iter().flat_map(|x| x.clips()).filter(|c| !strippable(c)).filter_map(|c| c.range().intersect(&r)));
    ranges.sort_by_key(|x| x.start);
    Ok(ranges)
}

/// A Strip Silence scan of a session's tracks, which can run on another thread
/// (`cmd::strip_silence_scan` makes one from Strip Silence's params).
#[derive(Clone)]
pub struct StripScan {
    pub session: Arc<Session>,
    pub tracks: Vec<TrackId>,
    pub range: Range,
    pub threshold_db: f32,
    pub min_len: Samples,
    pub pad: (Samples, Samples),
    /// Set from another thread to end [`StripScan::run`] early, with an error.
    pub stop: Arc<AtomicBool>,
}

impl StripScan {
    /// The ranges Strip keeps on each track ([`strip_silence_ranges`]).
    pub fn run(&self) -> Result<Vec<(TrackId, Vec<Range>)>> {
        let s = &self.session;
        self.tracks
            .iter()
            .map(|t| Ok((*t, strip_silence_ranges(s, *t, self.range, self.threshold_db, self.min_len, self.pad, &self.stop)?)))
            .collect()
    }
}

/// Most samples (over all channels) Strip Silence renders at once.
const STRIP_WINDOW_SAMPLES: usize = 1 << 24;

/// The non-silent ranges of `t`'s [`strippable`] clips in `r`. The audio is rendered a window at a time where
/// they play, so all of `r` is scanned however long it is (one render stops at
/// `MAX_RENDER_SAMPLES`); at most a day of clips, Pro Tools' longest session. `pad` is the clip start
/// and end pad. Setting `stop` ends the scan with an error before the next window is rendered.
fn non_silent(
    s: &Session,
    t: TrackId,
    r: Range,
    thr: f32,
    min_len: Samples,
    (pre, post): (Samples, Samples),
    stop: &AtomicBool,
) -> Result<Vec<(Samples, Samples)>> {
    let Some(tr) = s.track(t) else { return Ok(Vec::new()) };
    // Muted clips are scanned too: the render leaves them out, so their region scans as silence
    // and a muted stretch shorter than the minimum stays, as it did when one scan covered the
    // whole selection (#4103).
    let mut clips: Vec<Range> = tr.clips().iter().filter(|c| strippable(c)).filter_map(|c| c.range().intersect(&r)).collect();
    clips.sort_by_key(|x| x.start);
    let mut spans: Vec<Range> = Vec::new();
    for x in clips {
        match spans.last_mut() {
            Some(last) if x.start <= last.end => last.end = last.end.max(x.end),
            _ => spans.push(x),
        }
    }
    if spans.iter().map(Range::len).fold(0, i64::saturating_add) > s.sample_rate.samples(86_400.0) {
        return Err(EngineError::BadParams("edit.strip_silence".into(), format!("`{}` has more than a day of clips to scan", tr.name)));
    }
    // A clip dropped over a locked one lies on top of it, and the sound from below isn't its own.
    let mut alone = None;
    if !spans.is_empty() && !tr.clips().iter().all(strippable) {
        let s = alone.insert(s.clone());
        if let Some(pl) = s.track_mut(t).and_then(|x| x.playlist_mut()) {
            pl.clips.retain(strippable);
        }
    }
    let s = alone.as_ref().unwrap_or(s);
    let window = i64::try_from(STRIP_WINDOW_SAMPLES / tr.channels().max(1)).unwrap_or(i64::MAX);
    let len = |n: Samples| u64::try_from(n).unwrap_or(0);
    let mut ranges: Vec<(Samples, Samples)> = Vec::new();
    for x in spans {
        // A gap with no clip has no audio to strip, and must not lengthen the quiet at
        // a clip's edge. Adjacent or overlapping clips are rendered together as before.
        let mut scan = soundcraft_dsp::offline::SilenceScan::new(thr, len(min_len));
        let mut at = x.start;
        while at < x.end {
            if stop.load(Ordering::Relaxed) {
                return Err(EngineError::Disabled("edit.strip_silence_preview".into(), "the scan was stopped".into()));
            }
            let end = at.saturating_add(window).min(x.end);
            // An unreadable streamed source would scan as silence and have its audio stripped.
            let place = |at: Samples| (at - r.start) as f32 / r.len() as f32;
            scan.push(&part(place(at), place(end), || super::render_clips_whole(s, t, Range::new(at, end), &tr.name))?);
            at = end;
        }
        // Unpadded: the pad is added below, over the whole selection.
        ranges.extend(scan.finish(0, 0).into_iter().map(|(a, b)| (x.start.saturating_add_unsigned(a), x.start.saturating_add_unsigned(b))));
    }
    // The pad reaches past a span's edge into the next clip, as when one scan covered the selection.
    let mut out: Vec<(Samples, Samples)> = Vec::with_capacity(ranges.len());
    for (a, b) in ranges {
        let (a, b) = (a.saturating_sub(pre.max(0)).max(r.start), b.saturating_add(post.max(0)).min(r.end));
        match out.last_mut() {
            Some(last) if a <= last.1 => last.1 = last.1.max(b),
            _ => out.push((a, b)),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod strip_tests {
    use super::super::{AudioBuffer, Engine, FileFormat, Value};
    use super::*;
    use serde_json::json;

    /// A stereo track with `length`-long clips at `starts`, each playing a second of steady tone.
    fn tones(starts: &[Samples], length: Samples) -> (Engine, TrackId) {
        let mut e = Engine::default();
        e.execute("track.new", &json!({"format": "stereo"})).unwrap();
        let t = e.session().tracks[0].id;
        let s = e.session_mut();
        let tone = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.5; 48_000]; 2] };
        let src = add_source(s, "tone", tone, None, FileFormat::Wav);
        for at in starts {
            let id = s.new_clip_id();
            crate::edit::place_clip(s, t, Clip::audio(id, "tone", src, 0, *at, length));
        }
        (e, t)
    }

    #[test]
    fn clips_past_what_one_render_holds_are_kept() {
        // 100 minutes in: a stereo render stops at 2^28 frames, about 93 minutes.
        let far = 48_000 * 6000;
        let (mut e, t) = tones(&[0, far], 48_000);
        let r = e.execute("edit.strip_silence", &json!({"track": t.0, "start": 0, "end": far + 96_000})).unwrap();
        assert_eq!(r["clips"], 2);
        assert!(e.session().track(t).unwrap().clips().iter().any(|c| c.start >= far));
    }

    /// A stereo track with one three-second clip: a second of tone, a second of silence, a second of tone.
    fn tone_gap_tone() -> (Engine, TrackId) {
        let mut e = Engine::default();
        e.execute("track.new", &json!({"format": "stereo"})).unwrap();
        let t = e.session().tracks[0].id;
        let s = e.session_mut();
        let mut ch = vec![0.5; 144_000];
        ch[48_000..96_000].fill(0.0);
        let src = add_source(s, "tone gap tone", AudioBuffer { sample_rate: 48_000, channels: vec![ch.clone(), ch] }, None, FileFormat::Wav);
        let id = s.new_clip_id();
        crate::edit::place_clip(s, t, Clip::audio(id, "tone gap tone", src, 0, 0, 144_000));
        (e, t)
    }

    /// Separate At Transients leaves a time- or edit-locked clip whole and counts it once, however
    /// many transients fall inside it.
    #[test]
    fn separate_at_transients_reports_a_locked_clip_it_leaves_whole() {
        for lock in [None, Some("clip.time_lock"), Some("clip.edit_lock")] {
            let (mut e, t) = tone_gap_tone();
            let clip = e.session().track(t).unwrap().clips()[0].id.0;
            if let Some(lock) = lock {
                e.execute(lock, &json!({"clips": [clip]})).unwrap();
            }
            let r = e.execute("edit.separate_at_transients", &json!({"tracks": [t.0], "start": 0, "end": 144_000})).unwrap();
            let n = e.session().track(t).unwrap().clips().len();
            if lock.is_some() {
                assert_eq!((r["separated"].as_u64(), r["skipped_locked"].as_u64(), n), (Some(0), Some(1), 1), "{lock:?}: {r}");
            } else {
                assert!(r["separated"].as_u64().unwrap() >= 1 && n > 1, "unlocked control: {r}");
                assert_eq!(r["skipped_locked"].as_u64(), Some(0), "{r}");
            }
        }
    }

    fn strip_mode(mode: &str) -> (Value, Vec<(Samples, Samples)>) {
        let (mut e, t) = tone_gap_tone();
        let p = json!({"track": t.0, "start": 0, "end": 144_000, "pad_before_ms": 0, "pad_after_ms": 0, "mode": mode});
        let r = e.execute("edit.strip_silence", &p).unwrap();
        (r, e.session().track(t).unwrap().clips().iter().map(|c| (c.start, c.end())).collect())
    }

    fn edge_tones(starts: &[Samples]) -> (Engine, TrackId) {
        let mut e = Engine::default();
        e.execute("track.new", &json!({"format": "mono"})).unwrap();
        let t = e.session().tracks[0].id;
        let s = e.session_mut();
        let mut samples = vec![0.0; 288_000];
        samples[48_000..240_000].fill(0.5);
        let src = add_source(s, "quiet edges", AudioBuffer { sample_rate: 48_000, channels: vec![samples] }, None, FileFormat::Wav);
        for at in starts {
            let id = s.new_clip_id();
            crate::edit::place_clip(s, t, Clip::audio(id, "quiet edges", src, 0, *at, 288_000));
        }
        (e, t)
    }

    #[test]
    fn strip_minimum_applies_at_the_edges_of_separated_clip_spans() {
        for (min, inset) in [(1_000, 48_000), (2_000, 0)] {
            let (mut e, t) = edge_tones(&[0, 480_000]);
            let p = json!({"track": t.0, "start": 0, "end": 900_000, "min_length_ms": min, "pad_before_ms": 0, "pad_after_ms": 0});
            let expected = [(inset, 288_000 - inset), (480_000 + inset, 768_000 - inset)];
            let preview = e.execute("edit.strip_silence_preview", &p).unwrap();
            assert_eq!(preview["tracks"][0]["ranges"], json!(expected), "minimum {min}");
            e.execute("edit.strip_silence", &p).unwrap();
            let kept: Vec<_> = e.session().track(t).unwrap().clips().iter().map(|c| (c.start, c.end())).collect();
            assert_eq!(kept, expected, "minimum {min}");
        }
    }

    /// A muted clip shorter than the minimum, between two audible clips, is silence that stays:
    /// its region is scanned with the clips around it rather than skipped as a gap (#4103).
    #[test]
    fn strip_keeps_a_short_muted_clip_between_audible_ones() {
        let mut e = Engine::default();
        e.execute("track.new", &json!({"format": "mono"})).unwrap();
        let t = e.session().tracks[0].id;
        let s = e.session_mut();
        let tone = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.5; 48_000]] };
        let src = add_source(s, "tone", tone, None, FileFormat::Wav);
        let (loud, muted) = (9_600, 4_800);
        let starts = [0, loud, loud + muted];
        let lens = [loud, muted, loud];
        let ids: Vec<_> = starts
            .iter()
            .zip(lens)
            .map(|(at, len)| {
                let id = s.new_clip_id();
                crate::edit::place_clip(s, t, Clip::audio(id, "tone", src, 0, *at, len));
                id
            })
            .collect();
        s.find_clip_mut(ids[1]).unwrap().muted = true;
        let end = loud + muted + loud;
        let p = json!({"track": t.0, "start": 0, "end": end, "min_length_ms": 200, "pad_before_ms": 0, "pad_after_ms": 0});
        e.execute("edit.strip_silence", &p).unwrap();
        let kept: Vec<_> = e.session().track(t).unwrap().clips().iter().map(|c| (c.start, c.end())).collect();
        assert_eq!(
            kept,
            vec![(0, loud), (loud, loud + muted), (loud + muted, end)],
            "the muted 100 ms is shorter than the 200 ms minimum, so all three clips stay"
        );
    }

    /// A mono track with a loud clip and a silent one, each 9 600 or 24 000 samples long, with `gap` empty
    /// samples between them: the loud one first, or the silent one first.
    fn loud_and_quiet(loud_first: bool, gap: Samples) -> (Engine, TrackId) {
        let mut e = Engine::default();
        e.execute("track.new", &json!({"format": "mono"})).unwrap();
        let t = e.session().tracks[0].id;
        let s = e.session_mut();
        let loud = add_source(s, "loud", AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.5; 48_000]] }, None, FileFormat::Wav);
        let quiet = add_source(s, "quiet", AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; 48_000]] }, None, FileFormat::Wav);
        let (loud_len, quiet_len) = (9_600, 24_000);
        let (loud_at, quiet_at) = if loud_first { (0, loud_len + gap) } else { (quiet_len + gap, 0) };
        for (name, src, at, len) in [("loud", loud, loud_at, loud_len), ("quiet", quiet, quiet_at, quiet_len)] {
            let id = s.new_clip_id();
            crate::edit::place_clip(s, t, Clip::audio(id, name, src, 0, at, len));
        }
        (e, t)
    }

    #[test]
    fn padding_reaches_across_a_gap_into_the_next_clip() {
        for gap in [1, 480] {
            // 300 ms of padding after the loud clip's end (9 600) reaches into the quiet clip after the gap.
            let (mut e, t) = loud_and_quiet(true, gap);
            let end = 9_600 + gap + 24_000;
            let p = json!({"track": t.0, "start": 0, "end": end, "min_length_ms": 200, "pad_before_ms": 0, "pad_after_ms": 300});
            let preview = e.execute("edit.strip_silence_preview", &p).unwrap();
            assert_eq!(preview["tracks"][0]["ranges"], json!([[0, 9_600 + 14_400]]), "end padding, gap {gap}");
            e.execute("edit.strip_silence", &p).unwrap();
            let kept: Vec<_> = e.session().track(t).unwrap().clips().iter().map(|c| (c.start, c.end())).collect();
            assert_eq!(kept, [(0, 9_600), (9_600 + gap, 9_600 + 14_400)], "end padding, gap {gap}");

            // 300 ms of padding before the loud clip's start reaches back into the quiet clip before the gap.
            let (mut e, t) = loud_and_quiet(false, gap);
            let loud_at = 24_000 + gap;
            let p = json!({"track": t.0, "start": 0, "end": loud_at + 9_600, "min_length_ms": 200, "pad_before_ms": 300, "pad_after_ms": 0});
            let preview = e.execute("edit.strip_silence_preview", &p).unwrap();
            assert_eq!(preview["tracks"][0]["ranges"], json!([[loud_at - 14_400, loud_at + 9_600]]), "start padding, gap {gap}");
        }
    }

    #[test]
    fn strip_minimum_measures_only_the_selected_part() {
        let (mut e, t) = edge_tones(&[0]);
        // Inside the selection each edge has half a second of silence, shorter than the minimum.
        let p = json!({"track": t.0, "start": 24_000, "end": 264_000, "min_length_ms": 750, "pad_before_ms": 0, "pad_after_ms": 0});
        let preview = e.execute("edit.strip_silence_preview", &p).unwrap();
        assert_eq!(preview["tracks"][0]["ranges"], json!([[24_000, 264_000]]));
        e.execute("edit.strip_silence", &p).unwrap();
        let kept: Vec<_> = e.session().track(t).unwrap().clips().iter().map(|c| (c.start, c.end())).collect();
        assert_eq!(kept, [(0, 24_000), (24_000, 264_000), (264_000, 288_000)]);
    }

    #[test]
    fn strip_minimum_still_measures_one_run_across_touching_clips() {
        let (mut e, t) = edge_tones(&[0, 288_000]);
        let p = json!({"track": t.0, "start": 0, "end": 576_000, "min_length_ms": 2_200, "pad_before_ms": 0, "pad_after_ms": 0});
        let preview = e.execute("edit.strip_silence_preview", &p).unwrap();
        assert_eq!(preview["tracks"][0]["ranges"], json!([[0, 576_000]]));
    }

    #[test]
    fn cutting_at_many_points_in_one_pass_equals_cutting_at_each() {
        let spans = |e: &Engine, t: TrackId| {
            let mut v: Vec<_> = e.session().track(t).unwrap().clips().iter().map(|c| (c.start, c.end())).collect();
            v.sort_unstable();
            v
        };
        let points = [30_000, 10, 5_000, 30_000, 120_000, 0, 20_000, 1_000_000];
        let (mut one, t) = tones(&[0, 20_000, 100_000], 40_000);
        let (mut each, _) = tones(&[0, 20_000, 100_000], 40_000);
        crate::edit::separate_at_points(one.session_mut(), t, &points);
        for p in points {
            crate::edit::separate_at_if(each.session_mut(), t, p, |_| false);
        }
        assert_eq!(spans(&one, t), spans(&each, t));
        assert!(spans(&one, t).len() > 3);
        let ids: std::collections::HashSet<_> = one.session().track(t).unwrap().clips().iter().map(|c| c.id).collect();
        assert_eq!(ids.len(), spans(&one, t).len(), "new pieces have distinct ids");
    }

    #[test]
    fn cutting_stretched_audio_at_ascending_points_matches_cutting_at_each() {
        let pieces = |e: &Engine, t: TrackId| {
            let mut v: Vec<_> = e
                .session()
                .track(t)
                .unwrap()
                .clips()
                .iter()
                .map(|c| (c.start, c.end(), if let soundcraft_model::ClipContent::Audio { offset, .. } = c.content { offset } else { -1 }))
                .collect();
            v.sort_unstable();
            v
        };
        let stretched = || {
            let (mut e, t) = tones(&[0], 40_000);
            for c in &mut e.session_mut().track_mut(t).unwrap().playlist_mut().unwrap().clips {
                c.stretch = 2.0;
            }
            (e, t)
        };
        let points = [1, 2, 3_001, 12_345];
        let ((mut one, t), (mut each, _)) = (stretched(), stretched());
        crate::edit::separate_at_points(one.session_mut(), t, &points);
        for p in points {
            crate::edit::separate_at_if(each.session_mut(), t, p, |_| false);
        }
        assert_eq!(pieces(&one, t), pieces(&each, t));
        assert_eq!(pieces(&one, t).len(), points.len() + 1);
    }

    #[test]
    fn strip_keeps_the_audio_and_removes_the_silence() {
        let (r, clips) = strip_mode("strip");
        assert_eq!(r["clips"], 2);
        assert_eq!(clips, vec![(0, 48_000), (96_000, 144_000)]);
    }

    #[test]
    fn extract_keeps_the_silence_and_removes_the_audio() {
        let (r, clips) = strip_mode("extract");
        assert_eq!(r["clips"], 1);
        assert_eq!(clips, vec![(48_000, 96_000)]);
    }

    #[test]
    fn separate_cuts_at_the_silence_and_removes_nothing() {
        let (r, clips) = strip_mode("separate");
        assert_eq!(r["clips"], 2);
        assert_eq!(clips, vec![(0, 48_000), (48_000, 96_000), (96_000, 144_000)]);
    }

    #[test]
    fn the_rectangles_are_what_strip_keeps_and_change_nothing() {
        let (mut e, t) = tone_gap_tone();
        let p = json!({"track": t.0, "start": 0, "end": 144_000, "pad_before_ms": 10, "pad_after_ms": 20});
        let rev = e.revision;
        let r = e.execute("edit.strip_silence_preview", &p).unwrap();
        assert_eq!(e.revision, rev, "the preview changed the session");
        assert_eq!(e.session().track(t).unwrap().clips().len(), 1);
        assert_eq!(r["tracks"][0]["track"], t.0);
        let ranges: Vec<(Samples, Samples)> =
            r["tracks"][0]["ranges"].as_array().unwrap().iter().map(|x| (x[0].as_i64().unwrap(), x[1].as_i64().unwrap())).collect();
        assert_eq!(ranges, vec![(0, 48_960), (95_520, 144_000)]);
        e.execute("edit.strip_silence", &p).unwrap();
        let kept: Vec<(Samples, Samples)> = e.session().track(t).unwrap().clips().iter().map(|c| (c.start, c.end())).collect();
        assert_eq!(kept, ranges);
    }

    #[test]
    fn a_stopped_scan_ends_with_an_error() {
        let (e, t) = tone_gap_tone();
        let scan = crate::cmd::strip_silence_scan(&e, &json!({"track": t.0, "start": 0, "end": 144_000})).unwrap();
        assert_eq!(scan.run().unwrap()[0].1.len(), 2);
        scan.stop.store(true, Ordering::Relaxed);
        assert!(scan.run().is_err());
    }

    #[test]
    fn the_rectangles_follow_the_threshold() {
        let (mut e, t) = tone_gap_tone();
        // The tone plays at -6 dB.
        let r = e.execute("edit.strip_silence_preview", &json!({"track": t.0, "start": 0, "end": 144_000, "threshold_db": -3})).unwrap();
        assert_eq!(r["tracks"][0]["ranges"], json!([]));
        let r = e.execute("edit.strip_silence_preview", &json!({"track": t.0, "start": 0, "end": 144_000, "threshold_db": -12})).unwrap();
        assert_eq!(r["tracks"][0]["ranges"].as_array().map(Vec::len), Some(2));
    }

    /// As Separate leaves a time- or edit-locked clip whole, so does Strip Silence: it doesn't cut one, nor take one
    /// away that is silent. The rectangles show such a clip as kept from end to end.
    #[test]
    fn a_locked_clip_is_neither_cut_nor_removed() {
        let locks: [fn(&mut Clip); 2] = [|c| c.edit_locked = true, |c| c.time_locked = true];
        for (lock, mode) in locks.into_iter().flat_map(|lock| ["strip", "extract", "separate"].map(|mode| (lock, mode))) {
            let (mut e, t) = tone_gap_tone();
            let s = e.session_mut();
            let (silent, free) = (s.new_clip_id(), s.new_clip_id());
            let clips = &mut s.track_mut(t).unwrap().playlist_mut().unwrap().clips;
            let first = clips[0].clone();
            clips.push(Clip::audio(silent, "silence", first.source().unwrap(), 48_000, 200_000, 48_000));
            clips.iter_mut().for_each(lock);
            clips.push(Clip { id: free, start: 300_000, ..first });

            // From inside the first clip on, so it would be cut there too.
            let r = e.execute("edit.strip_silence_preview", &json!({"track": t.0, "start": 1_000, "end": 500_000})).unwrap();
            assert_eq!(r["tracks"][0]["ranges"].as_array().unwrap()[..2], [json!([1_000, 144_000]), json!([200_000, 248_000])]);
            let params = json!({"track": t.0, "start": 1_000, "end": 500_000, "mode": mode, "name": "Hit "});
            let named = e.execute("edit.strip_silence", &params).unwrap()["named"].clone();
            let clips = e.session().track(t).unwrap().clips();
            let after: Vec<_> = clips.iter().map(|c| (c.start, c.end())).collect();
            assert_eq!(after[..2], [(0, 144_000), (200_000, 248_000)], "{mode}");
            assert!(after.len() > 2 && !after.contains(&(300_000, 444_000)), "{mode}: the free clip beside them is stripped: {after:?}");
            let names: Vec<_> = clips[1..].iter().map(|c| c.name.clone()).collect();
            let numbered = (1..names.len()).map(|n| format!("Hit {n}"));
            assert_eq!(names, std::iter::once("silence".to_string()).chain(numbered).collect::<Vec<_>>(), "{mode}: only its pieces take the name");
            assert_eq!(named, names.len() - 1, "{mode}");
        }
    }

    /// A clip dropped over a locked one lies on top of it. The silence in the upper clip goes, also where the lower one
    /// sounds.
    #[test]
    fn the_sound_of_a_locked_clip_is_not_taken_for_that_of_a_clip_over_it() {
        let (mut e, t) = tone_gap_tone();
        let s = e.session_mut();
        let id = s.new_clip_id();
        let clips = &mut s.track_mut(t).unwrap().playlist_mut().unwrap().clips;
        let below = Clip::audio(id, "below", clips[0].source().unwrap(), 0, 48_000, 48_000);
        clips.push(Clip { time_locked: true, ..below });
        let p = json!({"track": t.0, "start": 0, "end": 144_000, "pad_before_ms": 0, "pad_after_ms": 0});
        e.execute("edit.strip_silence", &p).unwrap();
        let mut after: Vec<_> = e.session().track(t).unwrap().clips().iter().map(|c| (c.start, c.end(), c.time_locked)).collect();
        after.sort_unstable();
        assert_eq!(after, [(0, 48_000, false), (48_000, 96_000, true), (96_000, 144_000, false)]);
    }

    /// A MIDI clip has no audio, so all of it reads as silence.
    #[test]
    fn a_midi_clip_is_left_as_it_is() {
        // The whole clip, and from inside it on, so it would be cut there too.
        for (mode, from) in ["strip", "extract", "separate"].into_iter().flat_map(|mode| [(mode, 0), (mode, 48_000)]) {
            let mut e = crate::demo::demo_engine();
            let keys = e.session().track_by_name("Keys").unwrap().clone();
            let clip = &keys.clips()[0];
            assert!(!clip.is_audio());
            let p = json!({"track": keys.id.0, "start": clip.start + from, "end": clip.end(), "mode": mode});
            e.execute("edit.strip_silence", &p).unwrap();
            assert_eq!(e.session().track(keys.id).unwrap().clips(), keys.clips(), "{mode} from {from}");
        }
    }

    #[test]
    fn an_unknown_strip_mode_is_refused() {
        let (mut e, t) = tone_gap_tone();
        for mode in [json!("remove"), json!(null), json!(true), json!(1)] {
            assert!(e.execute("edit.strip_silence", &json!({"track": t.0, "start": 0, "end": 144_000, "mode": mode})).is_err());
            assert_eq!(e.session().track(t).unwrap().clips().len(), 1);
        }
    }

    fn names(e: &Engine, t: TrackId) -> Vec<String> {
        e.session().track(t).unwrap().clips().iter().map(|c| c.name.clone()).collect()
    }

    #[test]
    fn strip_names_follow_the_guide_example() {
        let n = StripNames { name: "SFX".into(), number: 23, zeros: 1, suffix: ".Reel1".into() };
        assert_eq!((0..4).map(|i| n.clip_name(i)).collect::<Vec<_>>(), ["SFX023.Reel1", "SFX024.Reel1", "SFX025.Reel1", "SFX026.Reel1"]);
    }

    #[test]
    fn strip_names_the_clips_it_keeps() {
        let (mut e, t) = tone_gap_tone();
        let p = json!({"track": t.0, "start": 0, "end": 144_000, "pad_before_ms": 0, "pad_after_ms": 0, "name": "SFX", "number": 23, "zeros": 1, "suffix": ".Reel1"});
        let r = e.execute("edit.strip_silence", &p).unwrap();
        assert_eq!(r["named"], 2);
        assert_eq!(names(&e, t), ["SFX023.Reel1", "SFX024.Reel1"]);
    }

    #[test]
    fn separate_names_every_piece_in_time_order() {
        let (mut e, t) = tone_gap_tone();
        let p = json!({"track": t.0, "start": 0, "end": 144_000, "pad_before_ms": 0, "pad_after_ms": 0, "mode": "separate", "name": "Take "});
        e.execute("edit.strip_silence", &p).unwrap();
        assert_eq!(names(&e, t), ["Take 1", "Take 2", "Take 3"]);
    }

    #[test]
    fn strip_numbers_run_on_from_one_track_to_the_next() {
        let (mut e, a) = tone_gap_tone();
        e.execute("track.new", &json!({"format": "stereo"})).unwrap();
        let b = e.session().tracks[1].id;
        let s = e.session_mut();
        let src = s.sources[0].id;
        let id = s.new_clip_id();
        crate::edit::place_clip(s, b, Clip::audio(id, "copy", src, 0, 0, 144_000));
        let p = json!({"tracks": [a.0, b.0], "start": 0, "end": 144_000, "pad_before_ms": 0, "pad_after_ms": 0, "name": "Hit", "zeros": 2});
        let r = e.execute("edit.strip_silence", &p).unwrap();
        assert_eq!(r["named"], 4);
        assert_eq!(names(&e, a), ["Hit001", "Hit002"]);
        assert_eq!(names(&e, b), ["Hit003", "Hit004"]);
    }

    #[test]
    fn strip_without_a_name_keeps_the_clip_names() {
        let (mut e, t) = tone_gap_tone();
        let r = e.execute("edit.strip_silence", &json!({"track": t.0, "start": 0, "end": 144_000, "name": " "})).unwrap();
        assert_eq!(r["named"], 0);
        assert_eq!(names(&e, t), ["tone gap tone", "tone gap tone"]);
    }

    #[test]
    fn strip_names_leave_the_auto_rename_sequence_unbroken() {
        let (mut e, t) = tone_gap_tone();
        let id = e.session().track(t).unwrap().clips()[0].id;
        e.execute("clip.auto_rename", &json!({"clips": [id], "name": "Take"})).unwrap();
        let p = json!({"track": t.0, "start": 0, "end": 120_000, "pad_before_ms": 0, "pad_after_ms": 0, "mode": "separate", "name": "SFX"});
        assert_eq!(e.execute("edit.strip_silence", &p).unwrap()["named"], 3);
        // Strip Silence does not name the piece after the range, so that piece takes the first Auto Rename name.
        assert_eq!(names(&e, t), ["SFX1", "SFX2", "SFX3", "Take1"]);
        e.execute("edit.separate", &json!({"tracks": [t], "at": 132_000})).unwrap();
        assert_eq!(names(&e, t)[4], "Take2");
    }

    #[test]
    fn only_the_pieces_strip_silence_keeps_take_auto_rename_numbers() {
        for (mode, kept) in [("strip", ["tone gap tone", "Take1", "Take2"].as_slice()), ("extract", ["Take1", "Take2"].as_slice())] {
            let (mut e, t) = tone_gap_tone();
            let id = e.session().track(t).unwrap().clips()[0].id;
            e.execute("clip.auto_rename", &json!({"clips": [id], "name": "Take"})).unwrap();
            let p = json!({"track": t.0, "start": 0, "end": 120_000, "pad_before_ms": 0, "pad_after_ms": 0, "mode": mode});
            e.execute("edit.strip_silence", &p).unwrap();
            assert_eq!(names(&e, t), kept, "{mode}");
        }
    }

    #[test]
    fn bad_naming_params_are_refused() {
        for bad in [
            json!({"suffix": ".Reel1"}),
            json!({"name": "", "number": 2}),
            json!({"name": 7}),
            json!({"name": "SFX", "number": -1}),
            json!({"name": "SFX", "number": StripNames::MAX_NUMBER + 1}),
            json!({"name": "SFX", "zeros": StripNames::MAX_ZEROS + 1}),
            json!({"name": "SFX", "suffix": null}),
            json!({"name": "S".repeat(300)}),
        ] {
            let (mut e, t) = tone_gap_tone();
            let mut p = json!({"track": t.0, "start": 0, "end": 144_000});
            p.as_object_mut().unwrap().extend(bad.as_object().unwrap().clone());
            assert!(e.execute("edit.strip_silence", &p).is_err(), "{bad} was taken");
            assert_eq!(names(&e, t), ["tone gap tone"], "{bad} changed the track");
        }
    }

    #[test]
    fn more_than_a_day_of_clips_is_refused() {
        let (mut e, t) = tones(&[0], 48_000 * 86_401);
        assert!(e.execute("edit.strip_silence", &json!({"track": t.0, "start": 0, "end": 48_000i64 * 86_402})).is_err());
        assert_eq!(e.session().track(t).unwrap().clips().len(), 1);
    }
}
