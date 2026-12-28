use super::clips::{ClipFx, clip_fx_params, render_clip};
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
    render_in_memory(s, None, range, block, |_, _| {}).0
}

/// Offline render of one bus over `range` (planar, the bus format's channel count).
/// The compensation delay written onto the bus is removed (track inserts, and the aux returns
/// when an aux returns onto it), so the bus lines up with the timeline. An unknown bus is silent.
pub fn render_bus(s: &Session, bus: BusId, range: Range, block: usize) -> Vec<Vec<f32>> {
    render_in_memory(s, Some(bus), range, block, |_, _| {}).0
}

/// The audio, and the plugins that dropped out of it ([`MixEngine::failed_plugins`]).
/// `after` is called behind each block, with the render and the number of samples rendered before the block.
fn render_in_memory(
    s: &Session,
    bus: Option<BusId>,
    range: Range,
    block: usize,
    mut after: impl FnMut(&RangeRender, usize),
) -> (Vec<Vec<f32>>, Vec<(TrackId, usize)>) {
    let nch = source_channels(s, bus);
    let len = usize::try_from(range.len().max(0)).unwrap_or(0).min(MAX_RENDER_SAMPLES / nch.max(1));
    let mut out: Vec<Vec<f32>> = (0..nch).map(|_| Vec::with_capacity(len)).collect();
    let mut render = RangeRender::new(s, bus, Range::new(range.start, range.start + len as i64), block);
    let mut before = 0;
    while let Some((chunk, n)) = render.next_block(s) {
        for (o, c) in out.iter_mut().zip(chunk) {
            o.extend_from_slice(c.get(..n).unwrap_or_default());
        }
        after(&render, before);
        before = render.done;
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
    layers: Vec<Layer>,
}

/// A bus rendered beside the mix ([`RangeRender::with_layers`]).
struct Layer {
    bus: BusId,
    block: Vec<Vec<f32>>,
    /// Rendered and not taken yet, in line with the timeline from its start on.
    ready: Vec<Vec<f32>>,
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
        RangeRender { eng, bus, tmp, start: range.start, done: 0, total: len, latency: 0, layers: Vec::new() }
    }

    /// Renders these busses as well, in the same pass: [`Self::layer`] has their audio. The blocks of the mix may then go on
    /// past the range's end, for a bus that is later than the mix.
    #[must_use]
    pub fn with_layers(mut self, s: &Session, busses: &[BusId]) -> Self {
        let empty = |n: usize| vec![Vec::new(); n];
        self.layers = busses
            .iter()
            .map(|b| (*b, source_channels(s, Some(*b))))
            .map(|(bus, n)| Layer { bus, block: vec![vec![0.0; self.eng.max_block()]; n], ready: empty(n), latency: 0 })
            .collect();
        self
    }

    /// The audio of layer `i` that is not taken yet: take from the front what is written.
    pub fn layer(&mut self, i: usize) -> Option<&mut Vec<Vec<f32>>> {
        self.layers.get_mut(i).map(|l| &mut l.ready)
    }

    /// Keeps the block just rendered, `n` samples of it, of every layer.
    fn keep_layers(&mut self, n: usize) {
        for l in &mut self.layers {
            self.eng.copy_bus(l.bus, n, &mut l.block);
            if self.done == 0 {
                l.latency = self.eng.bus_latency(l.bus);
            }
            let skip = l.latency.saturating_sub(self.done).min(n);
            for (ready, block) in l.ready.iter_mut().zip(&l.block) {
                ready.extend_from_slice(block.get(skip..n).unwrap_or_default());
            }
        }
        if self.done == 0 {
            let latest = self.layers.iter().map(|l| l.latency).max().unwrap_or(0);
            self.total = self.total.saturating_add(latest.saturating_sub(self.latency));
        }
    }

    /// Renders a stem: the tracks the solo mutes put nothing into the busses, not even by a pre-fader send, which would
    /// be heard through a shared return. A sidechain still hears them.
    pub fn set_stem(&mut self) {
        self.eng.stem = true;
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
        self.keep_layers(n);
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
    render_selected_clips(s, track, range, None)
}

/// [`render_clips`] for one clip alone, without the clips that overlap it on its track — Export Clips.
pub fn render_one_clip(s: &Session, track: TrackId, clip: soundcraft_model::ClipId, range: Range) -> Vec<Vec<f32>> {
    render_selected_clips(s, track, range, Some(clip))
}

fn render_selected_clips(s: &Session, track: TrackId, range: Range, only: Option<soundcraft_model::ClipId>) -> Vec<Vec<f32>> {
    let Some(t) = s.track(track) else { return Vec::new() };
    let len = usize::try_from(range.len().max(0)).unwrap_or(0).min(MAX_RENDER_SAMPLES / t.channels().max(1));
    let mut out = vec![vec![0.0f32; len]; t.channels().max(1)];
    let mut scratch = Vec::new();
    // One reusable block for every clip with effects.
    let mut block: Vec<Vec<f32>> = Vec::new();
    let max_tail = s.sample_rate.samples(MAX_CLIP_FX_TAIL_SECONDS).max(0);
    for c in t.clips().iter().filter(|c| only.is_none_or(|id| c.id == id) && !c.muted && c.range().overlaps(&range)) {
        match clip_fx_params(s, c.id.0) {
            None => render_clip(s, c, range.start, len, &mut out, &mut scratch),
            Some(params) => {
                if block.len() != out.len() {
                    block = vec![vec![0.0f32; CLIP_FX_BLOCK]; out.len()];
                }
                let mut fx = ClipFx::new(s.sample_rate.as_f64() as f32, out.len());
                fx.configure(params);
                // The effects start from silence, so nothing comes out before the clip starts:
                // process from there through the clip and a bounded tail, not the whole selection.
                let offset = |at: Samples| usize::try_from(at.saturating_sub(range.start).max(0)).unwrap_or(usize::MAX).min(len);
                let first = offset(c.start);
                let clip_end = offset(c.end());
                let tail_end = offset(c.end().saturating_add(max_tail));
                // Smoothed parameters start at their defaults; settle them on silence, as the
                // full-span render did, so the clip opens at the configured setting.
                // (the clip's own samples start inside the first chunk when `first` is not on the grid)
                let grid = first - first % CLIP_FX_CHUNK;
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
                let mut done = grid;
                while done < len {
                    let n = (len - done).min(CLIP_FX_BLOCK);
                    fx.render(s, c, range.start.saturating_add(done as i64), n, &mut block);
                    let mut peak = 0.0f32;
                    for (o, b) in out.iter_mut().zip(block.iter()) {
                        if let Some(dst) = o.get_mut(done..done + n) {
                            for (x, y) in dst.iter_mut().zip(b.iter()) {
                                *x += *y;
                                peak = peak.max(y.abs());
                            }
                        }
                    }
                    done += n;
                    if done >= clip_end && (done >= tail_end || peak < CLIP_FX_TAIL_FLOOR) {
                        break;
                    }
                }
            }
        }
    }
    out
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
    let mut late: Vec<(Samples, Samples)> = Vec::new();
    let (mut audio, failed) = render_in_memory(&pre_fader_session(s, track), None, range, 1024, |render, before| {
        // A block that ends inside the head that is taken off left nothing in the audio.
        if render.done <= render.latency {
            return;
        }
        let head = Samples::try_from(render.latency).unwrap_or(Samples::MAX);
        let age = match render.eng.strips.get(&track).map(|strip| strip.send_post_age) {
            Some(SignalAge::Known(age)) => Samples::try_from(age).unwrap_or(Samples::MAX),
            _ => 0,
        };
        let by = age.saturating_sub(head);
        if late.last().is_none_or(|&(_, last)| last != by) {
            late.push((Samples::try_from(before.saturating_sub(render.latency)).unwrap_or(Samples::MAX), by));
        }
    });
    // Mono strips: fold back to one channel (undo the centre pan law).
    if s.track(track).is_some_and(|t| strip_channels(t, 2) == 1)
        && let Some(l) = audio.first().cloned()
    {
        // (the engine's own centre gain: -3 dB is not quite 1/√2)
        let g = 1.0 / super::gains(0.0, super::PanLaw::Minus3).0;
        audio = vec![l.iter().map(|x| x * g).collect()];
    }
    PreFader { audio, late, failed }
}

/// The session in which only `track` plays, and only up to its fader.
fn pre_fader_session(s: &Session, track: TrackId) -> Session {
    let mut solo = s.clone();
    // What its sidechains listen to plays on, into those only.
    let needed = crate::key::needed_for(s, track);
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
        } else if let Some(busses) = needed.get(&t.id) {
            let on = |r: &Route| matches!(r, Route::Bus(b) if busses.contains(b));
            t.mixer.solo = false;
            if !on(&t.mixer.output) {
                t.mixer.output = Route::None;
            }
            t.mixer.sends.iter_mut().filter(|x| x.as_ref().is_some_and(|x| !on(&x.target))).for_each(|x| *x = None);
        } else {
            t.inactive = true;
        }
    }
    solo
}
