use soundcraft_model::{Fade, FadeShape};

use super::{Bound, Clip, ClipContent, Plugin, Range, Samples, Session, db_to_gain};
use soundcraft_model::ClipId;

/// Clip Effects: an EQ and a compressor per clip, configured from `edit.values`
/// (`clip_fx.<clip>.eq.<param>`, `clip_fx.<clip>.comp.<param>`, `clip_fx.<clip>.gain`).
pub(crate) struct ClipFx {
    eq: Option<Box<dyn Plugin>>,
    comp: Option<Box<dyn Plugin>>,
    gain_db: f32,
    sr: f32,
    ch: usize,
    /// Whether it was set up or processed anything since it was made or reset: a value set up just before a Stop still
    /// glides, also when nothing was processed.
    played: bool,
    /// Most frames the effects may still sound for after the clip. 0: nothing rings.
    pub(crate) ringing: usize,
    /// Frames in a row since the clip that came out silent.
    quiet: usize,
    /// Played in this block.
    ran_in_block: bool,
    /// Where on the timeline the clip's audio goes on: up to here the modules have heard it. None
    /// after a reset.
    fed: Option<Samples>,
    /// Where the clip lay when it was read last.
    place: Option<Range>,
    /// Not used since it was made or reset.
    pub(crate) starting: bool,
}

/// The longest a clip's effects can read ahead ([`ClipFx::render`]), in seconds: the top of the
/// compressor's Lookahead.
const MAX_LOOKAHEAD_SECONDS: f64 = 0.010;

/// How much of the audio before a block the EQ hears again when it has heard past that block, in seconds.
const EQ_SETTLE_SECONDS: f64 = 0.1;

/// Clip-effect parameters of a clip, or None when it has none or they are bypassed.
pub(crate) fn clip_fx_params(s: &Session, clip: u64) -> Option<impl Iterator<Item = (&str, f32)> + Clone> {
    if s.edit.values.is_empty() || Key::new(format_args!("clip_fx.bypass.{clip}")).is_none_or(|k| s.edit.flag(k.as_str())) {
        return None;
    }
    stored_clip_fx_params(s, clip)
}

/// Whether the clip's own gain, its gain line included, is bypassed: kept, but not heard.
pub fn clip_gain_bypassed(s: &Session, clip: ClipId) -> bool {
    !s.edit.flags.is_empty() && Key::new(format_args!("clip_gain.bypass.{}", clip.0)).is_some_and(|k| s.edit.flag(k.as_str()))
}

/// What an audio clip whose gain is bypassed sounds and looks like: the clip without its gain, or None when its gain
/// counts. Allocates nothing, so the audio thread can use it.
pub fn without_bypassed_gain(s: &Session, clip: &Clip) -> Option<Clip> {
    let ClipContent::Audio { source, offset } = clip.content else { return None };
    if !clip_gain_bypassed(s, clip.id) {
        return None;
    }
    let mut plain = Clip::audio(clip.id, "", source, offset, clip.start, clip.length);
    (plain.fade_in, plain.fade_out, plain.stretch, plain.muted) = (clip.fade_in, clip.fade_out, clip.stretch, clip.muted);
    Some(plain)
}

/// Clip-effect parameters the session holds for a clip, bypassed or not. None when it has none.
pub(crate) fn stored_clip_fx_params(s: &Session, clip: u64) -> Option<impl Iterator<Item = (&str, f32)> + Clone> {
    let pre = Key::new(format_args!("clip_fx.{clip}."))?;
    let mut params = s
        .edit
        .values
        .range::<str, _>((Bound::Included(pre.as_str()), Bound::Unbounded))
        .take_while(move |(k, _)| k.starts_with(pre.as_str()))
        .map(move |(k, v)| (k.get(pre.len..).unwrap_or(""), *v as f32))
        .peekable();
    params.peek()?;
    Some(params)
}

/// Whether the session holds parameters of the EQ and of the compressor of a clip, bypassed or not.
pub(crate) fn clip_fx_modules(s: &Session, clip: u64) -> (bool, bool) {
    stored_clip_fx_params(s, clip).map_or((false, false), |params| {
        let has = |module: &str| params.clone().any(|(k, _)| k.starts_with(module));
        (has("eq."), has("comp."))
    })
}

/// Whether `clip` starts so soon after `end` that its effects, if it has any, may have to read it
/// now ([`ClipFx::lookahead`] says how far they do).
pub(crate) fn within_lookahead(s: &Session, clip: &Clip, end: Samples) -> bool {
    let ahead = s.sample_rate.samples(MAX_LOOKAHEAD_SECONDS).saturating_add(1);
    clip.start >= end && clip.start.saturating_sub(end) <= ahead
}

/// A short key formatted on the stack: lookups made on the audio thread must not allocate.
#[derive(Clone, Copy)]
pub(crate) struct Key {
    buf: [u8; 64],
    len: usize,
}

impl Key {
    /// None when the key doesn't fit.
    pub(crate) fn new(args: std::fmt::Arguments<'_>) -> Option<Key> {
        let mut k = Key { buf: [0; 64], len: 0 };
        std::fmt::Write::write_fmt(&mut k, args).ok()?;
        Some(k)
    }

    pub(crate) fn as_str(&self) -> &str {
        self.buf.get(..self.len).and_then(|b| std::str::from_utf8(b).ok()).unwrap_or("")
    }
}

impl std::fmt::Write for Key {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        let end = self.len.checked_add(s.len()).ok_or(std::fmt::Error)?;
        self.buf.get_mut(self.len..end).ok_or(std::fmt::Error)?.copy_from_slice(s.as_bytes());
        self.len = end;
        Ok(())
    }
}

impl ClipFx {
    pub(crate) fn new(sr: f32, ch: usize) -> ClipFx {
        ClipFx {
            eq: None,
            comp: None,
            gain_db: 0.0,
            sr,
            ch,
            played: false,
            ringing: 0,
            quiet: 0,
            ran_in_block: false,
            fed: None,
            place: None,
            starting: true,
        }
    }
    /// With the modules asked for made already.
    pub(crate) fn with_modules(sr: f32, ch: usize, (eq, comp): (bool, bool)) -> ClipFx {
        let mut fx = ClipFx::new(sr, ch);
        if eq {
            fx.eq = Some(fx.make_eq());
        }
        if comp {
            fx.comp = fx.make("compressor");
        }
        fx
    }
    /// The channels it is made for.
    pub(crate) fn channels(&self) -> usize {
        self.ch
    }
    /// Whether it lacks the EQ and the compressor.
    pub(crate) fn lacks(&self) -> (bool, bool) {
        (self.eq.is_none(), self.comp.is_none())
    }
    /// Swaps in the EQ and the compressor of `other`, where asked for, that it has for the same number of channels.
    /// Allocates and frees nothing.
    pub(crate) fn take_over(&mut self, other: &mut ClipFx, (eq, comp): (bool, bool)) {
        if other.ch != self.ch {
            return;
        }
        if eq && other.eq.is_some() {
            std::mem::swap(&mut self.eq, &mut other.eq);
        }
        if comp && other.comp.is_some() {
            std::mem::swap(&mut self.comp, &mut other.comp);
        }
        self.played |= other.played;
        if other.played {
            (self.fed, self.place, self.starting) = (other.fed, other.place, other.starting);
            (self.ringing, self.quiet, self.ran_in_block) = (other.ringing, other.quiet, other.ran_in_block);
        }
    }
    /// Clear filter, detector and lookahead history and end every glide (transport stop / locate, and once a
    /// clip that starts has its settings).
    pub(crate) fn reset(&mut self) {
        self.starting = true;
        self.ringing = 0;
        self.quiet = 0;
        if !std::mem::take(&mut self.played) {
            return;
        }
        (self.fed, self.place) = (None, None);
        for p in self.eq.iter_mut().chain(self.comp.iter_mut()) {
            p.reset();
        }
    }
    fn make(&self, id: &str) -> Option<Box<dyn Plugin>> {
        let plugin: Option<Box<dyn Plugin>> = match id {
            // A clip stores only what was changed, so its compressor starts with what it did when the song was made.
            "compressor" => Some(Box::new(soundcraft_dsp::Compressor::for_clips())),
            _ => soundcraft_dsp::create(id),
        };
        plugin.map(|p| self.prepared(p))
    }
    /// The settings of EQ 7-Band with the filters clips have always had.
    fn make_eq(&self) -> Box<dyn Plugin> {
        self.prepared(Box::new(soundcraft_dsp::PlainEq7::new()))
    }
    fn prepared(&self, mut p: Box<dyn Plugin>) -> Box<dyn Plugin> {
        p.prepare(self.sr, 16_384, self.ch.max(1));
        p
    }
    /// Modules exist only when one of their parameters is set. Returns how many it had to make or drop.
    pub(crate) fn configure<'a>(&mut self, params: impl Iterator<Item = (&'a str, f32)> + Clone) -> usize {
        self.played = true;
        let had = self.lacks();
        self.gain_db = 0.0;
        let has_eq = params.clone().any(|(k, _)| k.starts_with("eq."));
        let has_comp = params.clone().any(|(k, _)| k.starts_with("comp."));
        if has_eq && self.eq.is_none() {
            self.eq = Some(self.make_eq());
        } else if !has_eq {
            self.eq = None;
        }
        if has_comp && self.comp.is_none() {
            self.comp = self.make("compressor");
        } else if !has_comp {
            self.comp = None;
        }
        let has = self.lacks();
        let changed = usize::from(had.0 != has.0) + usize::from(had.1 != has.1);
        // The session holds only what was changed: a parameter that left it (Undo, Paste Clip
        // Effects) goes back to its default.
        for (module, prefix) in [(&mut self.eq, "eq."), (&mut self.comp, "comp.")] {
            let Some(module) = module else { continue };
            for p in module.info().params {
                if module.param(p.id) != Some(p.default) && !params.clone().any(|(k, _)| k.strip_prefix(prefix) == Some(p.id)) {
                    module.set_param(p.id, p.default);
                }
            }
        }
        for (k, v) in params {
            if let Some(p) = k.strip_prefix("eq.") {
                if let Some(eq) = &mut self.eq
                    && eq.param(p) != Some(v)
                {
                    eq.set_param(p, v);
                }
            } else if let Some(p) = k.strip_prefix("comp.") {
                if let Some(c) = &mut self.comp
                    && c.param(p) != Some(v)
                {
                    c.set_param(p, v);
                }
            } else if k == "gain" {
                self.gain_db = if v.is_nan() { 0.0 } else { v.clamp(soundcraft_dsp::MIN_DB, crate::CLIP_FX_MAX_GAIN_DB) };
            }
        }
        changed
    }
    /// How many samples ahead of what they put out the modules need the clip's audio.
    pub(crate) fn lookahead(&self) -> Samples {
        self.comp.as_ref().map_or(0, |c| c.latency() as Samples)
    }
    /// Put the `frames` of `clip` from `pos` into `buf` (replacing what it holds), through the
    /// effects. The clip is read ahead by the compressor's lookahead, so it is heard where it
    /// lies on the timeline, from its first sample to its last.
    pub(crate) fn render(&mut self, s: &Session, clip: &Clip, pos: Samples, frames: usize, buf: &mut [Vec<f32>]) {
        let ahead = pos.saturating_add(self.lookahead());
        // At a start, after a jump and when Lookahead was changed the modules haven't heard all that
        // comes before `ahead` yet.
        let mut at = self.fed.filter(|fed| (pos..=ahead).contains(fed)).unwrap_or(pos);
        // With a shorter Lookahead than before they have heard more, and of a clip that ends or starts elsewhere now
        // what isn't there any more. The EQ would carry that into what comes earlier, so it starts over a little
        // before `pos`. The compressor keeps its gain reduction.
        let read = Range { start: pos, end: self.fed.unwrap_or(pos) };
        let edited = self.place.replace(clip.range()).is_some_and(|before| before.intersect(&read) != clip.range().intersect(&read));
        let max = s.sample_rate.samples(MAX_LOOKAHEAD_SECONDS).saturating_add(1);
        if self.fed.is_some_and(|fed| fed > pos && fed.saturating_sub(pos) <= max && (edited || fed > ahead)) {
            at = pos;
            if let Some(eq) = &mut self.eq {
                eq.reset();
                at = pos.saturating_sub(s.sample_rate.samples(EQ_SETTLE_SECONDS));
            }
        }
        while at < ahead {
            let until = if at < pos { pos } else { ahead };
            let n = buf.first().map_or(0, Vec::len).min(usize::try_from(until - at).unwrap_or(0));
            if n == 0 {
                break;
            }
            if at < pos {
                render_silenced(s, clip, at, n, buf, false);
                if let Some(eq) = &mut self.eq {
                    eq.process(buf, n);
                }
            } else {
                self.feed(s, clip, at, n, buf, false);
            }
            at = at.saturating_add(n as i64);
        }
        // One read-ahead slot a block, and like a playing clip: also one about to start needs its audio now.
        self.feed(s, clip, ahead, frames, buf, true);
        self.fed = Some(ahead.saturating_add(frames as i64));
    }
    fn feed(&mut self, s: &Session, clip: &Clip, at: Samples, frames: usize, buf: &mut [Vec<f32>], hint: bool) {
        render_silenced(s, clip, at, frames, buf, hint);
        self.process(buf, frames);
    }
    /// After each block: forget what rings when the clip didn't play in it (muted, bypassed, deleted, or moved
    /// out of reach of the block). Otherwise it would come out whenever the clip is back.
    pub(crate) fn end_block(&mut self) {
        if !std::mem::take(&mut self.ran_in_block) && self.ringing > 0 {
            (self.ringing, self.quiet) = (0, 0);
            (self.fed, self.place) = (None, None);
            // As after an insert's bypass: the compressor keeps its gain, so it doesn't come back wide open in a clip.
            for p in self.eq.iter_mut().chain(self.comp.iter_mut()) {
                p.resume();
            }
        }
    }
    /// [`ClipFx::render`] in playback, where the effects ring on after the clip (`in_clip` is false for a block
    /// without it), as far as Consolidate renders them.
    pub(crate) fn play(&mut self, s: &Session, clip: &Clip, pos: Samples, frames: usize, io: &mut [Vec<f32>], in_clip: bool) {
        self.render(s, clip, pos, frames, io);
        self.ran_in_block = true;
        if in_clip {
            self.ringing = (f64::from(self.sr) * crate::offline::MAX_CLIP_FX_TAIL_SECONDS) as usize;
            self.quiet = 0;
            return;
        }
        if self.ringing == 0 {
            return;
        }
        let silent = io.iter().flat_map(|ch| ch.iter().take(frames)).all(|x| x.abs() < crate::offline::CLIP_FX_TAIL_FLOOR);
        self.quiet = if silent { self.quiet.saturating_add(frames) } else { 0 };
        // A short block can fall in a gap that a lookahead still holds sound behind.
        self.ringing = if self.quiet >= crate::offline::CLIP_FX_BLOCK { 0 } else { self.ringing.saturating_sub(frames) };
    }
    pub(crate) fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        self.played = true;
        if let Some(eq) = &mut self.eq {
            eq.process(io, frames);
        }
        if let Some(c) = &mut self.comp {
            c.process(io, frames);
        }
        if self.gain_db.abs() > 1e-6 {
            let g = db_to_gain(self.gain_db);
            for ch in io.iter_mut() {
                ch.iter_mut().take(frames).for_each(|x| *x *= g);
            }
        }
    }
}

pub(crate) fn render_clip(s: &Session, clip: &Clip, pos: Samples, frames: usize, buf: &mut [Vec<f32>], _scratch: &mut [f32]) {
    render_clip_hinted(s, clip, pos, frames, buf, true);
}

/// [`render_clip_hinted`] into the first `frames` of `buf`, in place of what they hold.
fn render_silenced(s: &Session, clip: &Clip, pos: Samples, frames: usize, buf: &mut [Vec<f32>], hint: bool) {
    for c in buf.iter_mut() {
        c.iter_mut().take(frames).for_each(|x| *x = 0.0);
    }
    render_clip_hinted(s, clip, pos, frames, buf, hint);
}

/// [`render_clip`], asking for read-ahead of a clip that plays from disk only with `hint`.
fn render_clip_hinted(s: &Session, clip: &Clip, pos: Samples, frames: usize, buf: &mut [Vec<f32>], hint: bool) {
    render_clip_part(s, clip, pos, frames, Part { samples: 0..frames, step: 0, hint }, buf);
}

/// Which samples of a clip's block to render ([`render_clip_part`]).
pub(crate) struct Part {
    pub(crate) samples: std::ops::Range<usize>,
    /// Where the gain step starts that the part before it ended in, 0 for the first.
    pub(crate) step: usize,
    /// Asks for read-ahead of a clip that plays from disk.
    pub(crate) hint: bool,
}

/// Adds the samples of `part` of what [`render_clip`] gives for `frames` from `pos` to the start of
/// `buf`. Rendered part after part they are the same to the bit as all at once: the gain moves in
/// steps, so each part goes on in the step the one before it ended in ([`Part::step`]).
/// Returns where the next part's step starts.
pub(crate) fn render_clip_part(s: &Session, clip: &Clip, pos: Samples, frames: usize, part: Part, buf: &mut [Vec<f32>]) -> usize {
    let Part { samples: part, step, hint } = part;
    let ClipContent::Audio { source, offset } = clip.content else { return step };
    let block = Range { start: pos, end: pos.saturating_add(frames as i64) };
    let Some(isect) = clip.range().intersect(&block) else { return step };
    let Some(audio) = s.pool.get(source) else { return step };
    let nsrc = audio.buffer.channels.len();
    if nsrc == 0 {
        return step;
    }
    let stretch = if clip.stretch.is_finite() && clip.stretch > 0.0 { clip.stretch } else { 1.0 };
    let i0 = usize::try_from(isect.start - pos).unwrap_or(0);
    let i1 = usize::try_from(isect.end - pos).unwrap_or(0).min(frames);
    if i0.max(part.start) >= i1.min(part.end) {
        return step;
    }
    let plain = without_bypassed_gain(s, clip);
    let clip = plain.as_ref().unwrap_or(clip);
    let span = Span { clip, pos, step: step.max(i0), i1, part, offset, stretch };
    let mut next = step;
    let first = (offset as f64 + isect.start.saturating_sub(clip.start) as f64 / stretch).floor() as i64;
    let streamed = crate::stream::render_streamed(
        audio,
        |at| {
            for (ch, dst) in buf.iter_mut().enumerate() {
                next = span.mix(dst, |x| at(ch % nsrc, x));
            }
        },
        hint.then_some(first),
    );
    if streamed {
        return next;
    }
    for (ch, dst) in buf.iter_mut().enumerate() {
        let src = audio.buffer.channels.get(ch % nsrc).map(Vec::as_slice).unwrap_or(&[]);
        next = span.mix(dst, |x| usize::try_from(x).ok().and_then(|x| src.get(x)).copied().unwrap_or(0.0));
    }
    next
}

/// Curved fades and stretches between gain points shorter than this many samples are read at every
/// sample: a straight line over a gain step would flatten their curve or miss the points inside it.
/// From this length on, the straight lines follow a fade that is not bent to within 0.3 % of
/// full level.
const SHORT: Samples = 512;

/// Whether the curve of `fade` is too tight for the straight lines. A bend makes it up to 16 times as
/// steep ([`Fade::gain`]), so [`SHORT`] grows with it. The longer ones stay within 0.7 % of full level.
fn tight_curve(fade: Fade) -> bool {
    let bend = if fade.curvature.is_finite() { fade.curvature.clamp(-1.0, 1.0) } else { 0.0 };
    fade.len > 0 && (fade.shape != FadeShape::Linear || bend != 0.0) && (fade.len as f32) < SHORT as f32 * (bend.abs() * 4.0).exp2()
}

/// The gain points that set the envelope from `first` to `last`: those between them and the nearest
/// one on either side.
fn points_around(env: &[(Samples, f32)], first: Samples, last: Samples) -> &[(Samples, f32)] {
    let from = env.partition_point(|p| p.0 < first).saturating_sub(1);
    let to = env.partition_point(|p| p.0 <= last).saturating_add(1).min(env.len());
    env.get(from..to).unwrap_or(&[])
}

/// [`Clip::gain_at`] from the gain points around `rel` ([`points_around`]) only: a clip can hold
/// thousands, too many to go through for every sample.
fn gain_from(clip: &Clip, points: &[(Samples, f32)], rel: Samples) -> f32 {
    let next = points.partition_point(|p| p.0 < rel);
    let env = match (next.checked_sub(1).and_then(|i| points.get(i)), points.get(next)) {
        (Some(&(t0, v0)), Some(&(t1, v1))) => v0 + (v1 - v0) * (rel.saturating_sub(t0) as f32 / t1.saturating_sub(t0) as f32),
        (Some(&(_, v)), None) | (None, Some(&(_, v))) => v,
        (None, None) => 0.0,
    };
    let from_end = clip.length.saturating_sub(rel);
    let fade_in = if rel < clip.fade_in.len { clip.fade_in.gain(rel as f32 / clip.fade_in.len as f32) } else { 1.0 };
    let fade_out =
        if clip.fade_out.len > 0 && from_end <= clip.fade_out.len { clip.fade_out.gain(from_end as f32 / clip.fade_out.len as f32) } else { 1.0 };
    // `Clip::gain_at` goes no higher than 48 dB. Not `min`: that makes 48 dB of a NaN, which is silence.
    db_to_gain((clip.gain_db + env).clamp(soundcraft_dsp::MIN_DB, 48.0)) * fade_in * fade_out
}

struct Span<'a> {
    clip: &'a Clip,
    pos: Samples,
    /// Where the first gain step starts.
    step: usize,
    i1: usize,
    /// The samples wanted; the first goes to the start of the buffer.
    part: std::ops::Range<usize>,
    offset: Samples,
    stretch: f64,
}

impl Span<'_> {
    /// Returns the start of the gain step the part ends in, or of the one after it.
    fn mix(&self, dst: &mut [f32], mut at: impl FnMut(i64) -> f32) -> usize {
        let Span { clip, pos, step, i1, ref part, offset, stretch } = *self;
        // Gain is evaluated every 32 samples and interpolated (fades and envelopes stay smooth),
        // except where it moves too fast for that ([`SHORT`]).
        const STEP: usize = 32;
        // A step also ends after the first full-gain sample of the fade-in and before the fade-out
        // starts, so a fade shorter than a step keeps its set length instead of stretching to the step.
        let fade_in_end = (clip.fade_in.len > 0).then(|| clip.fade_in.len.saturating_add(1));
        let fade_out_start = (clip.fade_out.len > 0).then(|| clip.length.saturating_sub(clip.fade_out.len));
        // Looking up the points around a sample only gives what `Clip::gain_at` gives on a list sorted
        // by time. A song file can hold them out of order (the editing commands never write that): then
        // the gain follows `Clip::gain_at` itself, as it did before.
        let sorted = clip.gain_env.is_sorted_by_key(|p| p.0);
        let mut i = step;
        while i < i1.min(part.end) {
            let mut seg_end = (i + STEP).min(i1);
            for rel in [fade_in_end, fade_out_start].into_iter().flatten() {
                let at_index = rel.saturating_add(clip.start).saturating_sub(pos);
                if let Ok(b) = usize::try_from(at_index)
                    && b > i
                    && b < seg_end
                {
                    seg_end = b;
                }
            }
            let rel0 = pos.saturating_add(i as i64).saturating_sub(clip.start);
            // The last sample of this step, not the first sample of the next one, so a breakpoint
            // on the boundary does not ramp the audio before it.
            let rel1 = pos.saturating_add(seg_end.saturating_sub(1) as i64).saturating_sub(clip.start);
            let g0 = clip.gain_at(rel0);
            let g1 = clip.gain_at(rel1.min(clip.length));
            let n = (seg_end - i).saturating_sub(1).max(1) as f32;
            let points = if sorted { points_around(&clip.gain_env, rel0, rel1) } else { &[] };
            let every_sample = (tight_curve(clip.fade_in) && rel0 < clip.fade_in.len)
                || (tight_curve(clip.fade_out) && clip.length.saturating_sub(rel1) <= clip.fade_out.len)
                || points.windows(2).any(|w| matches!(w, [a, b] if b.0.saturating_sub(a.0) < SHORT));
            for k in i.max(part.start)..seg_end.min(part.end) {
                let rel = pos.saturating_add(k as i64).saturating_sub(clip.start);
                let v = if (stretch - 1.0).abs() < 1e-9 {
                    at(offset.saturating_add(rel))
                } else {
                    let f = offset as f64 + rel as f64 / stretch;
                    let x0 = f.floor();
                    let fr = (f - x0) as f32;
                    let a = if x0 >= 0.0 { at(x0 as i64) } else { 0.0 };
                    let b = if x0 + 1.0 >= 0.0 { at((x0 + 1.0) as i64) } else { 0.0 };
                    a + (b - a) * fr
                };
                let t = (k - i) as f32 / n;
                let g = match (every_sample, sorted) {
                    (true, true) => gain_from(clip, points, rel),
                    (true, false) => clip.gain_at(rel),
                    (false, _) => g0 + (g1 - g0) * t,
                };
                if let Some(d) = dst.get_mut(k - part.start) {
                    *d += v * g;
                }
            }
            if seg_end > part.end {
                break;
            }
            i = seg_end;
        }
        i
    }
}
