use super::strip::Strip;
use super::{Bound, Clip, ClipContent, HashMap, Plugin, Range, Samples, Session, TrackId, TrackKind, db_to_gain, main_channels, strip_channels};

/// Clip Effects: an EQ and a compressor per clip, configured from `edit.values`
/// (`clip_fx.<clip>.eq.<param>`, `clip_fx.<clip>.comp.<param>`, `clip_fx.<clip>.gain`).
pub(crate) struct ClipFx {
    eq: Option<Box<dyn Plugin>>,
    comp: Option<Box<dyn Plugin>>,
    gain_db: f32,
    pub(crate) sr: f32,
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
    /// Where its compressor lives, to tell whether it is still the same one.
    #[cfg(test)]
    pub(crate) fn comp_ptr(&self) -> Option<*const u8> {
        self.comp.as_deref().map(|c| (c as *const dyn Plugin).cast::<u8>())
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

/// Clip effects built off the audio thread ([`ClipEffectsShadow::prepare`]) for
/// [`crate::MixEngine::adopt_clip_effects`], with room made beforehand for all the engine does
/// with them. Once adopted it holds what the engine gave up (its old maps and the modules nobody
/// uses), to be dropped where it was built: taking it allocates and frees nothing.
#[derive(Default)]
pub struct ClipEffects {
    pub(crate) tracks: Vec<TrackClipEffects>,
    /// Room for every module the engine may give up; filled when adopted.
    pub(crate) spent: Vec<Box<dyn Plugin>>,
}

/// One track whose clip effects changed.
pub(crate) struct TrackClipEffects {
    track: TrackId,
    /// The track's new map, with room for every clip that keeps effects and holding those built
    /// for it. Once adopted: the engine's old map, emptied.
    pub(crate) map: HashMap<u64, ClipFx>,
    /// The clips that keep effects, sorted.
    keep: Vec<u64>,
    /// The buffer the track's clips render into before their effects, for a strip that lacks
    /// one the right size; built here so the callback does not. Once adopted: whichever buffer
    /// the strip did not keep.
    clipbuf: Vec<Vec<f32>>,
    /// Put in place.
    done: bool,
}

impl ClipEffects {
    /// Nothing to hand over, and no room for anything to give back.
    pub fn is_empty(&self) -> bool {
        self.tracks.is_empty() && self.spent.capacity() == 0
    }

    /// How many modules the engine gave up into it.
    pub fn spent_modules(&self) -> usize {
        self.spent.len()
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
    /// For each track whose clip effects changed since the last call: the effects `s` needs that
    /// the engine lacks, built and prepared here, and the clips that keep theirs. A session with
    /// nothing new gives nothing. A new sample rate means a new engine: everything is built again.
    ///
    /// A new rate also makes room for the replaced engine's clip effects
    /// ([`crate::MixEngine::give_clip_effects`]). `max_block` is the engine's.
    pub fn prepare(&mut self, s: &Session, max_block: usize) -> ClipEffects {
        let sr = s.sample_rate.as_f64() as f32;
        // Each clip the engine has gives up at most its two modules.
        let mut room = 0;
        if (sr - self.rate).abs() > 0.5 {
            room += 2 * self.have.len();
            self.have.clear();
            self.rate = sr;
        }
        let main_ch = main_channels(s);
        let mut want: HashMap<(TrackId, u64), (bool, bool, usize)> = HashMap::new();
        for t in s.tracks.iter().filter(|t| t.kind == TrackKind::Audio) {
            let ch = strip_channels(t, main_ch);
            for clip in t.clips().iter().filter(|c| c.is_audio()) {
                if let Some(params) = clip_fx_params(s, clip.id.0) {
                    let (eq, comp) = ClipFx::modules(params);
                    want.insert((t.id, clip.id.0), (eq, comp, ch));
                }
            }
        }
        // Per track: the clips that keep effects, whether any changed, and how many the engine had.
        let mut per_track: std::collections::BTreeMap<TrackId, (Vec<u64>, bool, usize)> = std::collections::BTreeMap::new();
        for (k, v) in &want {
            let e = per_track.entry(k.0).or_default();
            e.0.push(k.1);
            e.1 |= self.have.get(k) != Some(v);
        }
        for k in self.have.keys() {
            let e = per_track.entry(k.0).or_default();
            e.1 |= !want.contains_key(k);
            e.2 += 1;
        }
        let mut out = ClipEffects::default();
        let mb = max_block.clamp(16, 16_384);
        for (track, (mut keep, changed, had)) in per_track {
            if !changed {
                continue;
            }
            keep.sort_unstable();
            let mut map = HashMap::with_capacity(keep.len());
            for &clip in &keep {
                let key = (track, clip);
                let Some(&(eq, comp, ch)) = want.get(&key) else { continue };
                if self.have.get(&key) == Some(&(eq, comp, ch)) {
                    continue;
                }
                if let Some(params) = clip_fx_params(s, clip) {
                    let mut fx = ClipFx::new(sr, ch);
                    fx.configure(params);
                    map.insert(clip, fx);
                }
            }
            room += 2 * (had + map.len());
            let ch = keep.first().and_then(|&c| want.get(&(track, c))).map_or(0, |w| w.2);
            let clipbuf = vec![vec![0.0; mb]; ch];
            out.tracks.push(TrackClipEffects { track, map, keep, clipbuf, done: false });
        }
        out.spent = Vec::with_capacity(room);
        self.have = want;
        out
    }
}

/// Puts the clip effects of the tracks that have a strip in place
/// ([`crate::MixEngine::adopt_clip_effects`]). With `last`, those of a track that has none are
/// given up. False when a track still waits for its strip. Allocates and frees nothing: the maps
/// and the room for what is given up come built.
pub(crate) fn adopt(strips: &mut HashMap<TrackId, Strip>, fx: &mut ClipEffects, last: bool) -> bool {
    let ClipEffects { tracks, spent } = fx;
    let mut placed = true;
    for tf in tracks.iter_mut().filter(|tf| !tf.done) {
        let Some(strip) = strips.get_mut(&tf.track) else {
            if last {
                for (_, made) in tf.map.drain() {
                    made.retire(spent);
                }
                tf.done = true;
            } else {
                placed = false;
            }
            continue;
        };
        let fits = |b: &[Vec<f32>]| b.len() == tf.clipbuf.len() && b.first().map_or(0, Vec::len) >= tf.clipbuf.first().map_or(0, Vec::len);
        if !tf.clipbuf.is_empty() && !fits(&strip.clipbuf) {
            std::mem::swap(&mut strip.clipbuf, &mut tf.clipbuf);
        }
        // The strip takes the new map; the old one comes back here, its effects moved across.
        std::mem::swap(&mut strip.clip_fx, &mut tf.map);
        for (clip, mut old) in tf.map.drain() {
            if let Some(live) = strip.clip_fx.get_mut(&clip) {
                // The engine's effects stay (with their state) and take the modules they lack.
                std::mem::swap(live, &mut old);
                live.take_modules(old, spent);
            } else if tf.keep.binary_search(&clip).is_ok() {
                strip.clip_fx.insert(clip, old);
            } else {
                old.retire(spent);
            }
        }
        tf.done = true;
    }
    placed
}

/// Gives up every clip effect of `strip` into `out`.
pub(crate) fn retire_all(strip: &mut Strip, out: &mut Vec<Box<dyn Plugin>>) {
    for (_, fx) in strip.clip_fx.drain() {
        fx.retire(out);
    }
}
