use super::clips::{ClipFx, Part, clip_fx_params, render_clip_part};
use super::pan::itu_stereo_fold;
use super::send_automation::SignalAge;
use super::strip::strip_channels;
use super::{AutoParam, BusId, ChannelFormat, MixEngine, Range, Route, Samples, Session, TrackId, main_channels};

/// Ceiling on one in-memory offline render (samples summed over channels): 2^29 f32 = 2 GiB, about
/// 93 minutes of stereo at 48 kHz. Longer requests are truncated rather than exhausting memory;
/// [`RangeRender`] streams any length.
pub const MAX_RENDER_SAMPLES: usize = 1 << 29;

/// Offline render of the main mix over `range` (planar, [`main_channels`] channels in SMPTE/WAV
/// order). The mix's delay-compensation latency is removed, so the result lines up with the
/// timeline.
pub fn render_range(s: &Session, range: Range, block: usize) -> Vec<Vec<f32>> {
    render_in_memory(s, None, range, block).0
}

/// Offline render of one bus over `range` (planar, the bus format's channel count).
/// The compensation delay written onto the bus is removed (track inserts, and the aux returns
/// when an aux returns onto it), so the bus lines up with the timeline. An unknown bus is silent.
pub fn render_bus(s: &Session, bus: BusId, range: Range, block: usize) -> Vec<Vec<f32>> {
    render_in_memory(s, Some(bus), range, block).0
}

/// The audio, and the plugins that dropped out of it ([`MixEngine::failed_plugins`]).
fn render_in_memory(s: &Session, bus: Option<BusId>, range: Range, block: usize) -> (Vec<Vec<f32>>, Vec<(TrackId, usize)>) {
    let nch = source_channels(s, bus);
    let len = usize::try_from(range.len().max(0)).unwrap_or(0).min(MAX_RENDER_SAMPLES / nch.max(1));
    let mut out: Vec<Vec<f32>> = (0..nch).map(|_| Vec::with_capacity(len)).collect();
    let mut render = RangeRender::new(s, bus, Range::new(range.start, range.start + len as i64), block);
    while let Some((chunk, n)) = render.next_block(s) {
        for (o, c) in out.iter_mut().zip(chunk) {
            o.extend_from_slice(c.get(..n).unwrap_or_default());
        }
    }
    (out, render.failed_plugins(s))
}

/// Channels of the main mix, or of `bus` (none for an unknown bus).
pub fn source_channels(s: &Session, bus: Option<BusId>) -> usize {
    match bus {
        Some(id) => s.bus(id).map_or(0, |b| b.format.channels()),
        None => main_channels(s),
    }
}

/// How many times [`RangeRender`] renders its first block again while a plugin's latency changes.
const FIRST_BLOCK_TRIES: usize = 4;

/// How long hosted instruments run on silence before a render, in seconds. An Ample Sound guitar
/// needs about 0.13 s before it plays at full level (#2958).
const INSTRUMENT_WARM_UP_SECONDS: f64 = 0.25;

/// How long a render then waits, in real time, for instruments that finish setting up in the
/// background once they run. MODO BASS 2 cuts off the notes that sound when it does, some tens of
/// milliseconds after its first block.
const INSTRUMENT_SETTLE: std::time::Duration = std::time::Duration::from_millis(250);

/// How long hosted inserts run on silence before a render, in seconds: long enough for a plugin that
/// glides to a new value to arrive.
const INSERT_SETTLE_SECONDS: f64 = 0.5;

/// [`render_range`] or [`render_bus`] of any length, a block at a time.
pub struct RangeRender {
    eng: MixEngine,
    bus: Option<BusId>,
    tmp: Vec<Vec<f32>>,
    start: Samples,
    done: usize,
    total: usize,
    latency: usize,
}

impl RangeRender {
    /// The timeline span rendered so far, the latency flush past the range's end included: every
    /// clip read so far overlaps it.
    pub fn rendered(&self) -> Range {
        Range::new(self.start, self.start.saturating_add(i64::try_from(self.done).unwrap_or(i64::MAX)))
    }

    /// The plugins that dropped out of the render so far ([`MixEngine::failed_plugins`]).
    pub fn failed_plugins(&self, s: &Session) -> Vec<(TrackId, usize)> {
        self.eng.failed_plugins(s, self.bus, self.rendered())
    }

    /// The tracks heard in the render so far ([`MixEngine::tracks_heard`]). The latency flush past the
    /// range's end is no part of what is delivered, so it doesn't count.
    pub fn tracks_heard(&self, s: &Session) -> std::collections::HashSet<TrackId> {
        let delivered = Range::new(
            self.start,
            self.start.saturating_add(i64::try_from(self.done.min(self.total.saturating_sub(self.latency))).unwrap_or(i64::MAX)),
        );
        self.eng.tracks_heard(s, self.bus, delivered)
    }

    /// Renders the main mix over `range`, or `bus` when one is named.
    pub fn new(s: &Session, bus: Option<BusId>, range: Range, block: usize) -> Self {
        let nch = source_channels(s, bus);
        let mut eng = MixEngine::new(s.sample_rate.as_f64() as f32, block);
        eng.set_offline(true);
        let tmp = vec![vec![0.0f32; eng.max_block()]; nch];
        let len = if nch == 0 { 0 } else { usize::try_from(range.len().max(0)).unwrap_or(0) };
        RangeRender { eng, bus, tmp, start: range.start, done: 0, total: len, latency: 0 }
    }

    /// The engine, for tests that hand it fake hosted plugins.
    #[cfg(test)]
    pub(crate) fn engine(&mut self) -> &mut MixEngine {
        &mut self.eng
    }

    fn render(&mut self, s: &Session, pos: Samples, n: usize) {
        match self.bus {
            Some(id) => {
                self.eng.render(s, pos, n, &mut []);
                self.eng.copy_bus(id, n, &mut self.tmp);
            }
            None => self.eng.render(s, pos, n, &mut self.tmp),
        }
    }

    /// Warms the instruments up and lets the inserts settle on their first values, then gives the
    /// plugins main-thread time, so what they queued while processing is delivered before the block
    /// that follows. True when that changed a latency.
    fn warm_up(&mut self, s: &Session) -> bool {
        let changed = self.eng.warm_up_instruments(s, self.start, INSTRUMENT_WARM_UP_SECONDS, INSTRUMENT_SETTLE);
        let range = Range::new(self.start, self.start.saturating_add(i64::try_from(self.total).unwrap_or(i64::MAX)));
        let settled = self.eng.settle_inserts(s, self.bus, range, INSERT_SETTLE_SECONDS);
        self.eng.idle_plugins() || changed || settled
    }

    /// Renders one more block of the mix of `s` (the session given to [`RangeRender::new`]) and
    /// returns it as `(channels, n)`: the next `n` samples of the range lead each channel (none
    /// while the mix's latency is still being skipped). `None` once the range is done.
    pub fn next_block(&mut self, s: &Session) -> Option<(&[Vec<f32>], usize)> {
        if self.done >= self.total {
            return None;
        }
        let n = (self.total - self.done).min(self.eng.max_block());
        // No UI idle loop reaches a bounce: before the warm-up or first block renders anything,
        // sync the fresh engine (its plugins only come into existence here) and flush each
        // plugin's UI-thread work, so a queued VST3 connection message is delivered first (#1358).
        // The warm-up processes instruments and inserts, so flush again before the first block. The
        // post-block `idle_plugins` below then carries every later block, the last included.
        // Drive the render on the host's registered UI thread, as the app's bounce slices and
        // the CLI do: anywhere else the delivery stays queued.
        let mut warm_up_changed_latency = false;
        if self.done == 0 {
            self.eng.ensure_synced(s);
            warm_up_changed_latency = self.eng.idle_plugins();
            warm_up_changed_latency |= self.warm_up(s);
        }
        self.render(s, self.start + self.done as i64, n);
        // Hosted plugins may only find their latency once they process, and apply it when they
        // are restarted. If one did on the first block, start over from a clean state, so that
        // block and the latency trimmed off it line up too. The head trim is the first block's:
        // a later change (an automated lookahead) moves the alignment from that block on, as in
        // playback, since the audio before it has already gone out.
        if (self.eng.idle_plugins() || warm_up_changed_latency) && self.done == 0 {
            // A plugin may settle in more than one step: start over until none changes, a few
            // times at most.
            let mut settled = false;
            for _ in 0..FIRST_BLOCK_TRIES {
                self.eng.reset_and_reprepare();
                let warm_up_changed_latency = self.warm_up(s);
                self.render(s, self.start, n);
                if !(self.eng.idle_plugins() || warm_up_changed_latency) {
                    settled = true;
                    break;
                }
            }
            if !settled {
                log::warn!("a plugin's latency kept changing on the first block; the render may not line up with the timeline");
            }
        }
        if self.done == 0 {
            // The first block tells the mix's latency: render that much more and drop the head.
            self.latency = match self.bus {
                Some(b) => self.eng.bus_latency(b),
                None => self.eng.latency,
            };
            self.total = self.total.saturating_add(self.latency);
        }
        let skip = self.latency.saturating_sub(self.done).min(n);
        self.done += n;
        if skip > 0 && skip < n {
            for c in &mut self.tmp {
                c.copy_within(skip..n, 0);
            }
        }
        Some((&self.tmp, n - skip))
    }
}

/// ITU-R BS.775 stereo fold-down of planar audio in `fmt` (C and surrounds at -3 dB, LFE dropped;
/// Ambisonics play their W channel). Mono/stereo input is returned unchanged.
pub fn fold_down_stereo(fmt: ChannelFormat, ch: &[Vec<f32>]) -> Vec<Vec<f32>> {
    if ch.len() <= 2 {
        return ch.to_vec();
    }
    let len = ch.iter().map(Vec::len).max().unwrap_or(0);
    let mut out = vec![vec![0.0f32; len]; 2];
    let sp = fmt.speakers();
    let h = std::f32::consts::FRAC_1_SQRT_2;
    for (c, src) in ch.iter().enumerate() {
        let (gl, gr) = match sp.get(c) {
            Some(x) if sp.len() == ch.len() => itu_stereo_fold(*x),
            _ if c == 0 => (h, h),
            _ => (0.0, 0.0),
        };
        for (g, dst) in [(gl, 0usize), (gr, 1)] {
            if g == 0.0 {
                continue;
            }
            if let Some(d) = out.get_mut(dst) {
                for (o, x) in d.iter_mut().zip(src.iter()) {
                    *o += x * g;
                }
            }
        }
    }
    out
}

/// Block size for clip effects in [`render_clips`].
const CLIP_FX_BLOCK: usize = 4096;
/// Most a clip effect keeps rendering past its clip's end in [`render_clips`], in seconds.
const MAX_CLIP_FX_TAIL_SECONDS: f64 = 10.0;
/// Silent lead-in run before a clip with effects so smoothed parameters (EQ) settle, in seconds
/// (the smoothers settle within ~0.3 s).
const CLIP_FX_SETTLE_SECONDS: f64 = 1.0;
/// Frames an effect advances its smoothed parameters by at a time (the EQ's chunk). Processing starts on a
/// multiple of it from the selection's start, as a render of the whole selection would, so the smoothers
/// step at the same samples.
const CLIP_FX_CHUNK: usize = 32;
/// A tail block whose peak is below this (-180 dBFS) ends a clip effect's tail.
const CLIP_FX_TAIL_FLOOR: f32 = 1e-9;

/// Render only one track's clips (no mixer processing) — Consolidate.
pub fn render_clips(s: &Session, track: TrackId, range: Range) -> Vec<Vec<f32>> {
    ClipsRender::new(s, track, range).whole()
}

/// [`render_clips`] for one clip alone, without the clips that overlap it on its track — Export Clips.
pub fn render_one_clip(s: &Session, track: TrackId, clip: soundcraft_model::ClipId, range: Range) -> Vec<Vec<f32>> {
    ClipsRender::of(s, track, range, Some(clip)).whole()
}

/// [`render_clips`] a block at a time, the same to the bit whatever the blocks' lengths.
pub struct ClipsRender<'a> {
    s: &'a Session,
    clips: Vec<ClipRender<'a>>,
    start: Samples,
    len: usize,
    done: usize,
    channels: usize,
    block: Vec<Vec<f32>>,
}

/// How far one clip is rendered.
struct ClipRender<'a> {
    clip: &'a super::Clip,
    how: ClipState,
}

enum ClipState {
    /// No effects: where its next gain step starts ([`render_clip_part`]).
    Plain(usize),
    /// It has effects, and nothing of it is rendered yet.
    Waiting,
    Running(Box<ClipFxRender>),
    Done,
}

/// A clip going through its effects. They work in blocks counted from the clip's own start, which
/// the blocks asked for don't line up with, so the part of one not asked for yet is kept.
struct ClipFxRender {
    fx: ClipFx,
    block: Vec<Vec<f32>>,
    /// The samples of the range `block` holds.
    at: usize,
    end: usize,
    clip_end: usize,
    tail_end: usize,
    last: bool,
}

impl ClipFxRender {
    /// Its effects, settled and ready at the start of `c`.
    fn new(s: &Session, c: &super::Clip, start: Samples, len: usize, channels: usize) -> Self {
        let mut fx = ClipFx::new(s.sample_rate.as_f64() as f32, channels);
        if let Some(params) = clip_fx_params(s, c.id.0) {
            fx.configure(params);
        }
        let mut block = vec![vec![0.0f32; CLIP_FX_BLOCK]; channels];
        // The effects start from silence, so nothing comes out before the clip starts:
        // process from there through the clip and a bounded tail, not the whole selection.
        let grid = fx_start(c, start, len);
        // Smoothed parameters start at their defaults; settle them on silence, as the
        // full-span render did, so the clip opens at the configured setting.
        let mut lead = grid.min(usize::try_from(s.sample_rate.samples(CLIP_FX_SETTLE_SECONDS).max(0)).unwrap_or(0));
        lead -= lead % CLIP_FX_CHUNK;
        // a gain-only effect has no smoother to settle
        if !fx.has_smoothed_modules() {
            lead = 0;
        }
        while lead > 0 {
            let n = lead.min(CLIP_FX_BLOCK);
            for ch in &mut block {
                ch.fill(0.0);
            }
            fx.process(&mut block, n);
            lead -= n;
        }
        let max_tail = s.sample_rate.samples(MAX_CLIP_FX_TAIL_SECONDS).max(0);
        ClipFxRender {
            fx,
            block,
            at: grid,
            end: grid,
            clip_end: offset_in(c.end(), start, len),
            tail_end: offset_in(c.end().saturating_add(max_tail), start, len),
            last: false,
        }
    }

    /// Renders the next block. False once the clip and its tail are over.
    fn next(&mut self, s: &Session, c: &super::Clip, start: Samples, len: usize) -> bool {
        if self.last || self.end >= len {
            return false;
        }
        self.at = self.end;
        let n = (len - self.at).min(CLIP_FX_BLOCK);
        self.fx.render(s, c, start.saturating_add(self.at as i64), n, &mut self.block);
        self.end = self.at + n;
        let peak = self.block.iter().flat_map(|b| b.iter().take(n)).fold(0.0f32, |p, y| p.max(y.abs()));
        self.last = self.end >= self.clip_end && (self.end >= self.tail_end || peak < CLIP_FX_TAIL_FLOOR);
        true
    }
}

/// Where `at` is in the `len` samples from `start`.
fn offset_in(at: Samples, start: Samples, len: usize) -> usize {
    usize::try_from(at.saturating_sub(start).max(0)).unwrap_or(usize::MAX).min(len)
}

/// Where the effects of `c` start: the clip's own samples start inside the first chunk when it
/// isn't on the grid.
fn fx_start(c: &super::Clip, start: Samples, len: usize) -> usize {
    let first = offset_in(c.start, start, len);
    first - first % CLIP_FX_CHUNK
}

impl<'a> ClipsRender<'a> {
    pub fn new(s: &'a Session, track: TrackId, range: Range) -> Self {
        Self::of(s, track, range, None)
    }

    fn of(s: &'a Session, track: TrackId, range: Range, only: Option<soundcraft_model::ClipId>) -> Self {
        let t = s.track(track);
        let channels = t.map_or(0, |t| t.channels().max(1));
        let len = usize::try_from(range.len().max(0)).unwrap_or(0).min(MAX_RENDER_SAMPLES / channels.max(1));
        let clips = t.into_iter().flat_map(|t| t.clips()).filter(|c| only.is_none_or(|id| c.id == id) && !c.muted && c.range().overlaps(&range));
        let clips = clips.map(|clip| {
            let how = if clip_fx_params(s, clip.id.0).is_some() { ClipState::Waiting } else { ClipState::Plain(0) };
            ClipRender { clip, how }
        });
        ClipsRender { s, clips: clips.collect(), start: range.start, len, done: 0, channels, block: Vec::new() }
    }

    /// All of the range at once.
    fn whole(mut self) -> Vec<Vec<f32>> {
        let mut out = vec![vec![0.0f32; self.len]; self.channels];
        self.add_next(&mut out, self.len);
        out
    }

    /// The next samples of the range, at most `most`, as `(channels, n)`. `None` once it is done.
    pub fn next_block(&mut self, most: usize) -> Option<(&[Vec<f32>], usize)> {
        let n = most.min(self.len - self.done);
        if n == 0 {
            return None;
        }
        let mut block = std::mem::take(&mut self.block);
        block.resize_with(self.channels, Vec::new);
        for ch in &mut block {
            ch.clear();
            ch.resize(n, 0.0);
        }
        self.add_next(&mut block, n);
        self.block = block;
        Some((&self.block, n))
    }

    /// Adds the next `n` samples to `out`, clip after clip: a sum of floats depends on its order.
    fn add_next(&mut self, out: &mut [Vec<f32>], n: usize) {
        let (from, to) = (self.done, self.done + n);
        for ClipRender { clip, how } in &mut self.clips {
            if let ClipState::Plain(step) = how {
                *step = render_clip_part(self.s, clip, self.start, self.len, Part { samples: from..to, step: *step, hint: true }, out);
                continue;
            }
            if matches!(how, ClipState::Waiting) && fx_start(clip, self.start, self.len) < to {
                *how = ClipState::Running(Box::new(ClipFxRender::new(self.s, clip, self.start, self.len, self.channels)));
            }
            let ClipState::Running(fx) = how else { continue };
            let mut over = false;
            loop {
                let (a, b) = (fx.at.max(from), fx.end.min(to));
                if a < b {
                    for (o, x) in out.iter_mut().zip(&fx.block) {
                        if let (Some(o), Some(x)) = (o.get_mut(a - from..b - from), x.get(a - fx.at..b - fx.at)) {
                            o.iter_mut().zip(x).for_each(|(o, x)| *o += *x);
                        }
                    }
                }
                if fx.end >= to {
                    break;
                }
                if !fx.next(self.s, clip, self.start, self.len) {
                    over = true;
                    break;
                }
            }
            if over {
                *how = ClipState::Done;
            }
        }
        self.done = to;
    }
}

/// The audio of [`render_track_pre_fader`], and how it lies against the timeline.
pub struct PreFader {
    /// Planar, in the format of the track's strip ([`super::strip_processing_format`]).
    pub audio: Vec<Vec<f32>>,
    /// `(from, by)`: from sample `from` of the audio on, it is `by` samples behind the timeline. The first is at 0 and
    /// each further one is a change of the delay of the instrument and inserts. With Delay Compensation off `by` is
    /// that delay; with it on, how far the delay is from that of the first block, which is taken off the head.
    pub late: Vec<(Samples, Samples)>,
    /// The plugins that dropped out of the render ([`MixEngine::failed_plugins`]).
    pub failed: Vec<(TrackId, usize)>,
}

/// Render one track through its inserts (pre-fader) — Commit / Freeze.
pub fn render_track_pre_fader(s: &Session, track: TrackId, range: Range) -> PreFader {
    let mut render = PreFaderRender::new(s, track, range);
    let mut audio = vec![Vec::with_capacity(render.len); render.channels()];
    while let Some((block, n)) = render.next_block() {
        for (o, c) in audio.iter_mut().zip(block) {
            o.extend_from_slice(c.get(..n).unwrap_or_default());
        }
    }
    let failed = render.failed_plugins();
    PreFader { audio, late: render.into_late(), failed }
}

/// The session in which only `track` plays, and only up to its fader.
fn pre_fader_session(s: &Session, track: TrackId) -> Session {
    let mut solo = s.clone();
    // Multichannel tracks render into a main mix of their own format (straight through).
    let fmt = s.track(track).map_or(ChannelFormat::Stereo, |t| if t.channels() > 2 { t.format } else { ChannelFormat::Stereo });
    solo.outputs = vec![soundcraft_model::OutputPath { name: "Out".into(), first_channel: 0, format: fmt }];
    for t in &mut solo.tracks {
        if t.id == track {
            t.mixer.volume_db = 0.0;
            t.mixer.mute = false;
            t.mixer.solo = false;
            t.mixer.output = Route::Main;
            t.mixer.pan = match t.channels() {
                1 => vec![0.0],
                _ => vec![-1.0, 1.0],
            };
            // (the trim lane has a slot of its own and belongs to the fader)
            t.automation.retain(|l| matches!(l.param, AutoParam::Plugin { slot, .. } if slot != u8::MAX));
            t.mixer.sends.iter_mut().for_each(|x| *x = None);
            t.mixer.surround = None;
            t.mixer.vca = None;
        } else {
            t.inactive = true;
            // Not heard, so its plugins needn't be made either: a hosted one takes long to load, and may only be
            // made on the main thread.
            t.mixer.inserts.iter_mut().for_each(|i| *i = None);
            t.instrument = None;
        }
    }
    solo
}

/// [`render_track_pre_fader`] a block at a time.
pub struct PreFaderRender {
    solo: Session,
    render: RangeRender,
    track: TrackId,
    mono: bool,
    len: usize,
    block: Vec<Vec<f32>>,
    /// See [`PreFader::late`].
    late: Vec<(Samples, Samples)>,
}

impl PreFaderRender {
    pub fn new(s: &Session, track: TrackId, range: Range) -> Self {
        let solo = pre_fader_session(s, track);
        let nch = main_channels(&solo);
        let len = usize::try_from(range.len().max(0)).unwrap_or(0).min(MAX_RENDER_SAMPLES / nch.max(1));
        let render = RangeRender::new(&solo, None, Range::new(range.start, range.start + len as i64), 1024);
        let mono = s.track(track).is_some_and(|t| strip_channels(t, 2) == 1);
        PreFaderRender { solo, render, track, mono, len, block: vec![Vec::new()], late: Vec::new() }
    }

    /// See [`PreFader::failed`], of the render so far.
    pub fn failed_plugins(&self) -> Vec<(TrackId, usize)> {
        self.render.failed_plugins(&self.solo)
    }

    fn channels(&self) -> usize {
        if self.mono { 1 } else { main_channels(&self.solo) }
    }

    /// How many plugins it made.
    #[cfg(test)]
    pub(crate) fn plugin_count(&self) -> usize {
        self.render.eng.strips.values().map(|s| s.plugins.iter().flatten().count() + usize::from(s.instrument.is_some())).sum()
    }

    /// The next samples of the range, as [`RangeRender::next_block`] gives them.
    pub fn next_block(&mut self) -> Option<(&[Vec<f32>], usize)> {
        let before = self.render.done;
        let (_, n) = self.render.next_block(&self.solo)?;
        self.note_delay(before);
        let block = &self.render.tmp;
        if !self.mono {
            return Some((block, n));
        }
        // Mono strips: fold back to one channel (undo the centre pan law).
        let g = std::f32::consts::SQRT_2;
        if let (Some(out), Some(l)) = (self.block.first_mut(), block.first()) {
            out.clear();
            out.extend(l.iter().take(n).map(|x| x * g));
        }
        Some((&self.block, n))
    }

    /// How the audio lies against the timeline, once every block is out: see [`PreFader::late`].
    pub fn into_late(self) -> Vec<(Samples, Samples)> {
        self.late
    }

    /// Notes how far behind the timeline the block that began `before` samples into the render is.
    fn note_delay(&mut self, before: usize) {
        let render = &self.render;
        // A block that ends inside the head that is taken off left nothing in the audio.
        if render.done <= render.latency {
            return;
        }
        let head = Samples::try_from(render.latency).unwrap_or(Samples::MAX);
        let age = match render.eng.strips.get(&self.track).map(|strip| strip.send_post_age) {
            Some(SignalAge::Known(age)) => Samples::try_from(age).unwrap_or(Samples::MAX),
            _ => 0,
        };
        let by = age.saturating_sub(head);
        if self.late.last().is_none_or(|&(_, last)| last != by) {
            self.late.push((Samples::try_from(before.saturating_sub(render.latency)).unwrap_or(Samples::MAX), by));
        }
    }
}
