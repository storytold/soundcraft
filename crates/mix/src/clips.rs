use super::{Bound, Clip, ClipContent, Plugin, Range, Samples, Session, db_to_gain};

/// Clip Effects: an EQ and a compressor per clip, configured from `edit.values`
/// (`clip_fx.<clip>.eq.<param>`, `clip_fx.<clip>.comp.<param>`, `clip_fx.<clip>.gain`).
pub(crate) struct ClipFx {
    eq: Option<Box<dyn Plugin>>,
    comp: Option<Box<dyn Plugin>>,
    gain_db: f32,
    sr: f32,
    ch: usize,
}

/// Clip-effect parameters of a clip, or None when it has none or they are bypassed.
pub(crate) fn clip_fx_params(s: &Session, clip: u64) -> Option<impl Iterator<Item = (&str, f32)> + Clone> {
    if s.edit.values.is_empty() || Key::new(format_args!("clip_fx.bypass.{clip}")).is_none_or(|k| s.edit.flag(k.as_str())) {
        return None;
    }
    stored_clip_fx_params(s, clip)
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
        ClipFx { eq: None, comp: None, gain_db: 0.0, sr, ch }
    }
    /// Clear filter, detector and lookahead history (transport stop / locate).
    pub(crate) fn reset(&mut self) {
        for p in self.eq.iter_mut().chain(self.comp.iter_mut()) {
            p.reset();
        }
    }
    fn make(&self, id: &str) -> Option<Box<dyn Plugin>> {
        soundcraft_dsp::create(id).map(|mut p| {
            p.prepare(self.sr, 16_384, self.ch.max(1));
            p
        })
    }
    /// Modules exist only when one of their parameters is set.
    pub(crate) fn configure<'a>(&mut self, params: impl Iterator<Item = (&'a str, f32)> + Clone) {
        self.gain_db = 0.0;
        let has_eq = params.clone().any(|(k, _)| k.starts_with("eq."));
        let has_comp = params.clone().any(|(k, _)| k.starts_with("comp."));
        if has_eq && self.eq.is_none() {
            self.eq = self.make("eq_7band");
        } else if !has_eq {
            self.eq = None;
        }
        if has_comp && self.comp.is_none() {
            self.comp = self.make("compressor");
        } else if !has_comp {
            self.comp = None;
        }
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
    }
    /// Whether the EQ or compressor is on: only they carry parameters that settle (a gain does not).
    pub(crate) fn has_smoothed_modules(&self) -> bool {
        self.eq.is_some() || self.comp.is_some()
    }
    pub(crate) fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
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
    render_clip_part(s, clip, pos, frames, 0..frames, 0, buf);
}

/// Adds the samples `part` of what [`render_clip`] gives for `frames` from `pos` to the start of
/// `buf`. Rendered part after part they are the same to the bit as all at once: the gain moves in
/// steps, so each part goes on in the step the one before it ended in (`step`, 0 for the first).
/// Returns where the next part's step starts.
pub(crate) fn render_clip_part(
    s: &Session,
    clip: &Clip,
    pos: Samples,
    frames: usize,
    part: std::ops::Range<usize>,
    step: usize,
    buf: &mut [Vec<f32>],
) -> usize {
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
        first,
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
        // Gain is evaluated every 32 samples and interpolated (fades and envelopes stay smooth).
        const STEP: usize = 32;
        // A step also ends after the first full-gain sample of the fade-in and before the fade-out
        // starts, so a fade shorter than a step keeps its set length instead of stretching to the step.
        let fade_in_end = (clip.fade_in.len > 0).then(|| clip.fade_in.len.saturating_add(1));
        let fade_out_start = (clip.fade_out.len > 0).then(|| clip.length.saturating_sub(clip.fade_out.len));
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
                if let Some(d) = dst.get_mut(k - part.start) {
                    *d += v * (g0 + (g1 - g0) * t);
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
