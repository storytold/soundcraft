use super::strip::Strip;
use super::{Bound, Clip, ClipContent, HashMap, Plugin, Range, Samples, Session, TrackId, TrackKind, db_to_gain, main_channels, strip_channels};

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
    /// Which modules (EQ, compressor) these parameters need: one exists only when one of its
    /// parameters is set.
    fn modules<'a>(params: impl Iterator<Item = (&'a str, f32)> + Clone) -> (bool, bool) {
        (params.clone().any(|(k, _)| k.starts_with("eq.")), params.clone().any(|(k, _)| k.starts_with("comp.")))
    }
    /// Takes the modules of `made` (built for the same clip off the audio thread) that this one
    /// lacks, and gives up those `made` has no use for, keeping the state of the modules both have.
    /// What it gives up, and what `made` brought twice, goes to `retired`, to be dropped elsewhere.
    fn take_modules(&mut self, mut made: ClipFx, retired: &mut Vec<Box<dyn Plugin>>) {
        if made.ch != self.ch || (made.sr - self.sr).abs() > 0.5 {
            std::mem::swap(self, &mut made);
            made.retire(retired);
            return;
        }
        for (mine, theirs) in [(&mut self.eq, made.eq.take()), (&mut self.comp, made.comp.take())] {
            match (mine.is_some(), theirs) {
                (false, theirs) => *mine = theirs,
                (true, Some(extra)) => retired.push(extra),
                (true, None) => retired.extend(mine.take()),
            }
        }
    }
    /// Whether it has an EQ and a compressor.
    #[cfg(test)]
    pub(crate) fn modules_present(&self) -> (bool, bool) {
        (self.eq.is_some(), self.comp.is_some())
    }
    /// Hands the modules to `retired`, to be dropped elsewhere.
    fn retire(mut self, retired: &mut Vec<Box<dyn Plugin>>) {
        retired.extend(self.eq.take());
        retired.extend(self.comp.take());
    }
    /// Modules exist only when one of their parameters is set.
    pub(crate) fn configure<'a>(&mut self, params: impl Iterator<Item = (&'a str, f32)> + Clone) {
        self.gain_db = 0.0;
        let (has_eq, has_comp) = Self::modules(params.clone());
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
    let ClipContent::Audio { source, offset } = clip.content else { return };
    let block = Range { start: pos, end: pos.saturating_add(frames as i64) };
    let Some(isect) = clip.range().intersect(&block) else { return };
    let Some(audio) = s.pool.get(source) else { return };
    let nsrc = audio.buffer.channels.len();
    if nsrc == 0 {
        return;
    }
    let stretch = if clip.stretch.is_finite() && clip.stretch > 0.0 { clip.stretch } else { 1.0 };
    let i0 = usize::try_from(isect.start - pos).unwrap_or(0);
    let i1 = usize::try_from(isect.end - pos).unwrap_or(0).min(frames);
    // Gain is evaluated every 32 samples and interpolated (fades and envelopes stay smooth).
    const STEP: usize = 32;
    for (ch, dst) in buf.iter_mut().enumerate() {
        let src = audio.buffer.channels.get(ch % nsrc).map(Vec::as_slice).unwrap_or(&[]);
        let mut i = i0;
        while i < i1 {
            let seg_end = (i + STEP).min(i1);
            let rel0 = pos.saturating_add(i as i64).saturating_sub(clip.start);
            // The last sample of this step, not the first sample of the next one, so a breakpoint
            // on the boundary does not ramp the audio before it.
            let rel1 = pos.saturating_add(seg_end.saturating_sub(1) as i64).saturating_sub(clip.start);
            let g0 = clip.gain_at(rel0);
            let g1 = clip.gain_at(rel1.min(clip.length));
            let n = (seg_end - i).saturating_sub(1).max(1) as f32;
            for k in i..seg_end {
                let rel = pos.saturating_add(k as i64).saturating_sub(clip.start);
                let v = if (stretch - 1.0).abs() < 1e-9 {
                    usize::try_from(offset.saturating_add(rel)).ok().and_then(|x| src.get(x)).copied().unwrap_or(0.0)
                } else {
                    let f = offset as f64 + rel as f64 / stretch;
                    let x0 = f.floor();
                    let fr = (f - x0) as f32;
                    let a = if x0 >= 0.0 { src.get(x0 as usize).copied().unwrap_or(0.0) } else { 0.0 };
                    let b = if x0 + 1.0 >= 0.0 { src.get((x0 + 1.0) as usize).copied().unwrap_or(0.0) } else { 0.0 };
                    a + (b - a) * fr
                };
                let t = (k - i) as f32 / n;
                if let Some(d) = dst.get_mut(k) {
                    *d += v * (g0 + (g1 - g0) * t);
                }
            }
            i = seg_end;
        }
    }
}

/// Clip effects built off the audio thread ([`ClipEffectsShadow::prepare`]), and the clips whose
/// effects went, for [`crate::MixEngine::adopt_clip_effects`].
#[derive(Default)]
pub struct ClipEffects {
    made: Vec<(TrackId, u64, ClipFx)>,
    gone: Vec<(TrackId, u64)>,
}

impl ClipEffects {
    /// Nothing to hand over.
    pub fn is_empty(&self) -> bool {
        self.made.is_empty() && self.gone.is_empty()
    }
}

/// What the audio thread's engine holds of clip effects, as last handed over: for each clip,
/// whether it has an EQ and a compressor, and its channels. Kept where sessions are sent from.
#[derive(Default)]
pub struct ClipEffectsShadow {
    rate: f32,
    have: HashMap<(TrackId, u64), (bool, bool, usize)>,
}

impl ClipEffectsShadow {
    /// The clip effects `s` needs that the engine lacks, built and prepared here, and the clips
    /// whose effects it no longer needs. A session with nothing new gives nothing. A new sample
    /// rate means a new engine: everything is built again.
    pub fn prepare(&mut self, s: &Session) -> ClipEffects {
        let sr = s.sample_rate.as_f64() as f32;
        if (sr - self.rate).abs() > 0.5 {
            self.have.clear();
            self.rate = sr;
        }
        let main_ch = main_channels(s);
        let mut want = HashMap::new();
        let mut out = ClipEffects::default();
        for t in s.tracks.iter().filter(|t| t.kind == TrackKind::Audio) {
            let ch = strip_channels(t, main_ch);
            for clip in t.clips().iter().filter(|c| c.is_audio()) {
                let Some(params) = clip_fx_params(s, clip.id.0) else { continue };
                let (eq, comp) = ClipFx::modules(params.clone());
                let key = (t.id, clip.id.0);
                if self.have.get(&key) != Some(&(eq, comp, ch)) {
                    let mut fx = ClipFx::new(sr, ch);
                    fx.configure(params);
                    out.made.push((t.id, clip.id.0, fx));
                }
                want.insert(key, (eq, comp, ch));
            }
        }
        out.gone = self.have.keys().filter(|k| !want.contains_key(k)).copied().collect();
        self.have = want;
        out
    }
}

/// Puts clip effects built off the audio thread in place ([`crate::MixEngine::adopt_clip_effects`]).
pub(crate) fn adopt(strips: &mut HashMap<TrackId, Strip>, fx: ClipEffects, retired: &mut Vec<Box<dyn Plugin>>) {
    let ClipEffects { made, gone } = fx;
    for (t, clip) in gone {
        if let Some(old) = strips.get_mut(&t).and_then(|st| st.clip_fx.remove(&clip)) {
            old.retire(retired);
        }
    }
    for (t, clip, new) in made {
        let Some(st) = strips.get_mut(&t) else {
            new.retire(retired);
            continue;
        };
        match st.clip_fx.get_mut(&clip) {
            Some(have) => have.take_modules(new, retired),
            None => {
                st.clip_fx.insert(clip, new);
            }
        }
    }
}
