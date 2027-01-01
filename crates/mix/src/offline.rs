use super::PreparedSendSession;
use super::clips::{ClipFx, Part, clip_fx_params, render_clip_part};
use super::freeze::{QUIET, SILENT, is_over};
use super::pan::itu_stereo_fold;
use super::send_automation::{MAX_VALIDITY_BYTES, SignalAge, TrackValidity, prepare_validity};
use super::strip::strip_channels;
use super::{AutoParam, BusId, ChannelFormat, MAX_MAIN_CHANNELS, MixEngine, Range, Route, Samples, Session, TrackId, Wait, WarmUp, main_channels};

/// Ceiling on one in-memory offline render (samples summed over channels): 2^29 f32 = 2 GiB, about
/// 93 minutes of stereo at 48 kHz. Longer requests are truncated rather than exhausting memory;
/// [`RangeRender`] streams any length. A latency that goes up on the way adds its own few samples to that.
pub const MAX_RENDER_SAMPLES: usize = 1 << 29;

/// Offline render of the main mix over `range` (planar, [`main_channels`] channels in SMPTE/WAV
/// order). The mix's delay-compensation latency is removed, so the result lines up with the
/// timeline.
pub fn render_range(s: &Session, range: Range, block: usize) -> Vec<Vec<f32>> {
    render_in_memory(s, None, range, block)
}

/// Offline render of one bus over `range` (planar, the bus format's channel count).
/// The compensation delay written onto the bus is removed (track inserts, and the aux returns
/// when an aux returns onto it), so the bus lines up with the timeline. An unknown bus is silent.
pub fn render_bus(s: &Session, bus: BusId, range: Range, block: usize) -> Vec<Vec<f32>> {
    render_in_memory(s, Some(bus), range, block)
}

/// Renders the main mix, or `bus`, over `range` into memory (capped at [`MAX_RENDER_SAMPLES`]).
fn render_in_memory(s: &Session, bus: Option<BusId>, range: Range, block: usize) -> Vec<Vec<f32>> {
    let nch = source_channels(s, bus);
    let len = usize::try_from(range.len().max(0)).unwrap_or(0).min(MAX_RENDER_SAMPLES / nch.max(1));
    let mut out: Vec<Vec<f32>> = (0..nch).map(|_| Vec::with_capacity(len)).collect();
    let mut render = RangeRender::new(s, bus, Range::new(range.start, range.start + len as i64), block);
    let prepared = (len > block.clamp(16, 16_384)).then(|| prepare_validity(s, MAX_VALIDITY_BYTES)).flatten();
    while let Some((chunk, n)) = render.next_block_inner(s, prepared.as_deref()) {
        for (o, c) in out.iter_mut().zip(chunk) {
            o.extend_from_slice(c.get(..n).unwrap_or_default());
        }
    }
    out
}

/// Channels of the main mix, or of `bus` (none for an unknown bus).
pub fn source_channels(s: &Session, bus: Option<BusId>) -> usize {
    match bus {
        Some(id) => s.bus(id).map_or(0, |b| b.format.channels()),
        None => main_channels(s),
    }
}

/// Measured delay-compensation timing of a session before some of its plugins are omitted for a stem.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Alignment {
    pub(crate) tracks: usize,
    pub(crate) auxes: usize,
    // Only for an isolated Commit render. The difference between the wait on
    // the track's output and the wait at its earliest downstream consumer.
    pub(crate) commit_wait: usize,
    // The independent-path solver needs omitted strip latencies and solved join clocks.
    // Shared by the stems and by the measurement and render passes; never made on the audio thread.
    pub(crate) path: Option<std::sync::Arc<super::path_pdc::PathTiming>>,
}

impl Alignment {
    /// Of the main mix of `s` where `range` starts. Makes every plugin of `s` once and renders one block.
    pub fn of(s: &Session, range: Range) -> Self {
        let eng = Self::measure(s, range);
        let path = eng.path_pdc.as_ref().filter(|_| eng.path_pdc_active).map(|p| std::sync::Arc::new(p.timing()));
        Self { tracks: eng.track_latency, auxes: eng.aux_latency, path, commit_wait: 0 }
    }

    fn measure(s: &Session, range: Range) -> MixEngine {
        let mut render = RangeRender::new(s, None, range, 1024);
        // Nobody hears this block, so no instrument has to have its sounds.
        render.wait.for_files = false;
        while render.done == 0 && render.next_block(s).is_some() {}
        render.eng
    }

    /// A stem keeps soloed-out strips in its graph, with their plugins and sends removed. Their
    /// (silent) routes still contribute the measured latency so the waits on audible joins stay
    /// the same. The active strips always report their own actual measured latency.
    pub(crate) fn path_latency(&self, t: &soundcraft_model::Track, soloed_out: bool, measured: usize) -> usize {
        if let Some(path) = &self.path
            && soloed_out
            && t.instrument.is_none()
            && t.mixer.inserts.iter().all(Option::is_none)
            && t.mixer.sends.iter().all(Option::is_none)
        {
            measured.max(path.tracks.get(&t.id).copied().unwrap_or(0))
        } else {
            measured
        }
    }
}

/// How many times [`RangeRender`] renders its first block again while a plugin's latency changes.
const FIRST_BLOCK_TRIES: usize = 4;

/// What a [`RangeRender`] takes from the mix.
#[derive(Clone, Copy)]
pub(crate) enum Tap {
    Main,
    Bus(BusId),
    /// What a track plays before its fader. The track needs a pre-fader send.
    PreFader(TrackId),
}

/// How long hosted instruments run on silence before a render, in seconds. An Ample Sound guitar
/// needs about 0.13 s before it plays at full level (#2958).
const INSTRUMENT_WARM_UP_SECONDS: f64 = 0.25;

/// How long a render then waits, in real time, for instruments that finish setting up in the
/// background once they run. MODO BASS 2 cuts off the notes that sound when it does, some tens of
/// milliseconds after its first block.
const INSTRUMENT_SETTLE: std::time::Duration = std::time::Duration::from_millis(250);

/// How long it waits instead without another sign of loading once the process has read a file, and always on macOS: loading pauses for
/// longer than [`INSTRUMENT_SETTLE`] on a busy machine, and a render that starts then lacks sounds.
const INSTRUMENT_QUIET: std::time::Duration = std::time::Duration::from_secs(1);

/// The longest a render waits for its hosted instruments, all its waits together: they are longer while
/// files are still being read. EZdrummer reads 1.8 GB for a kit, 4.4 s from a fast SSD. A plugin that
/// never stops reading costs every render this long.
const INSTRUMENT_WAIT_LIMIT: std::time::Duration = std::time::Duration::from_secs(20);

/// How long hosted inserts run on silence before a render, in seconds: long enough for a plugin that
/// glides to a new value to arrive.
const INSERT_SETTLE_SECONDS: f64 = 0.5;

/// [`render_range`] or [`render_bus`] of any length, a block at a time.
pub struct RangeRender {
    pub(crate) eng: MixEngine,
    tap: Tap,
    tmp: Vec<Vec<f32>>,
    start: Samples,
    done: usize,
    /// The range, and the flush of the latency as it is now.
    total: usize,
    /// The first block's latency, which is trimmed off the head.
    latency: usize,
    /// The most each track was late in a block of what is delivered, past what is made up for.
    over_limit: std::collections::HashMap<TrackId, usize>,
    /// How much longer than that the latency is now, or what went out past the range and that already.
    grown: usize,
    /// The start of the render while it goes on, see [`RangeRender::render_first`].
    starting: Option<Starting>,
    wait: Wait,
}

/// One try to render the first block of a [`RangeRender`].
struct Starting {
    /// The hosted instruments that warm up for it, if there are any.
    instruments: Option<WarmUp>,
    /// Whether a latency changed since it began.
    changed: bool,
    /// How many tries there were before.
    before: usize,
}

impl RangeRender {
    /// The timeline span rendered so far, the latency flush past the range's end included: every
    /// clip read so far overlaps it.
    pub fn rendered(&self) -> Range {
        Range::new(self.start, self.start.saturating_add(i64::try_from(self.done).unwrap_or(i64::MAX)))
    }

    /// The plugins that dropped out of the render so far ([`MixEngine::failed_plugins`]).
    pub fn failed_plugins(&self, s: &Session) -> Vec<(TrackId, usize)> {
        self.eng.failed_plugins(s, self.bus(), self.rendered())
    }

    /// The tracks heard in the render so far ([`RangeRender::tracks_heard`]) whose plugins delayed them by more than delay
    /// compensation handles at some point of it, each with the most samples late that left it, in track order. None with
    /// Delay Compensation off: nothing is made up for then.
    pub fn late_tracks(&self, s: &Session) -> Vec<(TrackId, usize)> {
        if !s.edit.delay_compensation || self.over_limit.is_empty() {
            return Vec::new();
        }
        let heard = self.tracks_heard(s);
        s.tracks.iter().filter(|t| heard.contains(&t.id)).filter_map(|t| Some((t.id, *self.over_limit.get(&t.id)?))).collect()
    }

    fn bus(&self) -> Option<BusId> {
        match self.tap {
            Tap::Bus(id) => Some(id),
            Tap::Main | Tap::PreFader(_) => None,
        }
    }

    /// The tracks heard in the render so far ([`MixEngine::tracks_heard`]). The latency flush past the
    /// range's end is no part of what is delivered, so it doesn't count.
    pub fn tracks_heard(&self, s: &Session) -> std::collections::HashSet<TrackId> {
        let delivered = Range::new(
            self.start,
            self.start.saturating_add(i64::try_from(self.done.min(self.total.saturating_sub(self.latency + self.grown))).unwrap_or(i64::MAX)),
        );
        self.eng.tracks_heard(s, self.bus(), delivered)
    }

    /// Renders the main mix over `range`, or `bus` when one is named.
    pub fn new(s: &Session, bus: Option<BusId>, range: Range, block: usize) -> Self {
        Self::tapped(s, bus.map_or(Tap::Main, Tap::Bus), range, block)
    }

    pub(crate) fn tapped(s: &Session, tap: Tap, range: Range, block: usize) -> Self {
        let nch = match tap {
            Tap::Main => source_channels(s, None),
            Tap::Bus(bus) => source_channels(s, Some(bus)),
            Tap::PreFader(t) => s.track(t).map_or(0, |t| strip_channels(t, main_channels(s))),
        };
        let mut eng = MixEngine::new(s.sample_rate.as_f64() as f32, block);
        eng.set_offline(true);
        let tmp = vec![vec![0.0f32; eng.max_block()]; nch];
        let len = if nch == 0 { 0 } else { usize::try_from(range.len().max(0)).unwrap_or(0) };
        RangeRender {
            eng,
            tap,
            tmp,
            start: range.start,
            done: 0,
            total: len,
            latency: 0,
            over_limit: std::collections::HashMap::new(),
            grown: 0,
            starting: None,
            wait: Wait::new(INSTRUMENT_SETTLE, INSTRUMENT_QUIET, INSTRUMENT_WAIT_LIMIT),
        }
    }

    /// Delay compensation waits at least as long as `a` says, so a session with some tracks left out plays the
    /// rest exactly as the whole session `a` was taken from does.
    pub fn set_alignment(&mut self, a: Alignment) {
        self.eng.least = a;
    }

    /// The hosted plugins that could not be made, so that the render is without them (see
    /// [`MixEngine::missing_plugins`]). Known after the first block.
    pub fn missing_plugins(&self, s: &Session) -> Vec<(TrackId, usize)> {
        self.eng.missing_plugins(s, self.bus(), self.rendered())
    }

    /// How many samples the render delivers past the range's length, so far: what tracks held back for a latency that
    /// went up on the way still have to play.
    pub fn grown(&self) -> usize {
        self.grown
    }

    /// The engine, for tests that hand it fake hosted plugins.
    #[cfg(test)]
    pub(crate) fn engine(&mut self) -> &mut MixEngine {
        &mut self.eng
    }

    /// Another longest wait than [`INSTRUMENT_WAIT_LIMIT`], so a test needn't take as long.
    #[cfg(test)]
    pub(crate) fn set_wait_limit(&mut self, limit: std::time::Duration) {
        self.wait = Wait::new(INSTRUMENT_SETTLE, INSTRUMENT_QUIET, limit);
    }

    /// How late what `track` played before its fader in the last block still is in the render.
    pub(crate) fn left_in(&self, track: TrackId) -> SignalAge {
        match self.eng.strips.get(&track).map_or(SignalAge::Empty, |st| st.send_pre_age) {
            SignalAge::Known(age) => SignalAge::Known(age.saturating_sub(self.latency as u64)),
            age => age,
        }
    }

    fn render(&mut self, s: &Session, pos: Samples, n: usize, prepared: Option<&[TrackValidity]>) {
        match self.tap {
            Tap::Bus(id) => {
                self.eng.render_inner(s, pos, n, &mut [], prepared);
                self.eng.copy_bus(id, n, &mut self.tmp);
            }
            Tap::PreFader(t) => {
                self.eng.render_inner(s, pos, n, &mut [], prepared);
                self.eng.copy_pre_fader(t, n, &mut self.tmp);
            }
            Tap::Main => self.eng.render_inner(s, pos, n, &mut self.tmp, prepared),
        }
    }

    /// Goes on with the start of the render: warms the instruments up, lets the inserts settle on their
    /// first values, and renders the first block, of `n` samples. False while that needs more time, so
    /// the app can draw in between or drop the render: call it again.
    ///
    /// No UI idle loop reaches a bounce: before the warm-up or first block renders anything, this syncs
    /// the fresh engine (its plugins only come into existence here) and flushes each plugin's UI-thread
    /// work, so a queued VST3 connection message is delivered first (#1358). The warm-up processes
    /// instruments and inserts, so it flushes again before the first block. Drive the render on the
    /// host's registered UI thread, as the app's bounce slices and the CLI do: anywhere else the delivery
    /// stays queued.
    fn render_first(&mut self, s: &Session, n: usize, prepared: Option<&[TrackValidity]>) -> bool {
        let mut now = match self.starting.take() {
            Some(begun) => begun,
            None => {
                // An instrument may start to load as soon as it is made.
                self.wait.watch_files();
                self.eng.ensure_synced(s);
                // The plugins of a track that plays its frozen audio get none of this.
                self.eng.pick_frozen(s, super::any_solo(s), self.start);
                let changed = self.eng.idle_plugins();
                let instruments = self.eng.start_warm_up(s, self.start, INSTRUMENT_WARM_UP_SECONDS);
                Starting { instruments, changed, before: 0 }
            }
        };
        if let Some(w) = &mut now.instruments {
            let Some(changed) = self.eng.continue_warm_up(s, w, &mut self.wait) else {
                self.starting = Some(now);
                return false;
            };
            now.changed |= changed;
        }
        let range = Range::new(self.start, self.start.saturating_add(i64::try_from(self.total).unwrap_or(i64::MAX)));
        let heard = match self.tap {
            // It feeds nothing, so nothing of it is heard in the mix.
            Tap::PreFader(t) => crate::freeze::feeds(s, t).into_iter().chain([t]).collect(),
            Tap::Main | Tap::Bus(_) => self.eng.tracks_heard(s, self.bus(), range),
        };
        now.changed |= self.eng.settle_inserts(s, &heard, self.start, INSERT_SETTLE_SECONDS);
        now.changed |= self.eng.idle_plugins();
        self.render(s, self.start, n, prepared);
        // Hosted plugins may only find their latency once they process, and apply it when they
        // are restarted. If one did by the end of the first block, start over from a clean state, so that
        // block and the latency trimmed off it line up too. The head trim is the first block's:
        // a later change (an automated lookahead) moves the alignment from that block on, as in
        // playback, since the audio before it has already gone out.
        now.changed |= self.eng.idle_plugins();
        if !now.changed {
            return true;
        }
        // A plugin may settle in more than one step: start over until none changes, a few
        // times at most.
        if now.before == FIRST_BLOCK_TRIES {
            log::warn!("a plugin's latency kept changing on the first block; the render may not line up with the timeline");
            return true;
        }
        self.eng.reset_and_reprepare();
        let instruments = self.eng.start_warm_up(s, self.start, INSTRUMENT_WARM_UP_SECONDS);
        self.starting = Some(Starting { instruments, changed: false, before: now.before + 1 });
        false
    }

    /// Renders one more block of the mix of `s` (the session given to [`RangeRender::new`]) and
    /// returns it as `(channels, n)`: the next `n` samples of the range lead each channel (none
    /// while the mix's latency is still being skipped, or the start takes longer). `None` once the
    /// range is done.
    pub fn next_block(&mut self, s: &Session) -> Option<(&[Vec<f32>], usize)> {
        self.next_block_inner(s, None)
    }

    /// The same range render with send-lane validity prepared once for its immutable session.
    pub fn next_block_prepared(&mut self, prepared: &PreparedSendSession) -> Option<(&[Vec<f32>], usize)> {
        self.next_block_inner(prepared.source(), prepared.tracks.as_deref())
    }

    fn next_block_inner(&mut self, s: &Session, prepared: Option<&[TrackValidity]>) -> Option<(&[Vec<f32>], usize)> {
        if self.done >= self.total {
            return None;
        }
        let n = (self.total - self.done).min(self.eng.max_block());
        if self.done > 0 {
            self.render(s, self.start + self.done as i64, n, prepared);
            // Main-thread time after every block, the last included, see `render_first`.
            self.eng.idle_plugins();
        } else if !self.render_first(s, n, prepared) {
            return Some((&self.tmp, 0));
        }
        let latency = match self.tap {
            Tap::Bus(b) => self.eng.bus_latency(b),
            Tap::PreFader(t) => self.eng.pre_fader_latency(s, t),
            Tap::Main => self.eng.latency,
        };
        if self.done == 0 {
            // The first block tells the mix's latency: render that much more and drop the head.
            self.latency = latency;
            self.total = self.total.saturating_add(latency);
        } else {
            // Every track is held back that much further than at the start: go on until the end of the range is through,
            // and no longer, as what comes after the range would be heard. The latency counts until then: one that goes
            // up holds that end back further, and one that goes down has let it through. What went out stays.
            let more = latency.saturating_sub(self.latency);
            let range = self.total - self.latency - self.grown;
            self.grown = more.max(self.done.saturating_sub(range + self.latency));
            self.total = range.saturating_add(self.latency).saturating_add(self.grown);
        }
        // The latency can have gone down in a block that reaches past the range.
        let n = n.min(self.total.saturating_sub(self.done));
        let skip = self.latency.saturating_sub(self.done).min(n);
        self.done += n;
        // Of a block that ends inside the head that is dropped, nothing is delivered.
        if self.done > self.latency {
            for (track, over) in self.eng.over_limit() {
                let most = self.over_limit.entry(track).or_default();
                *most = over.max(*most);
            }
        }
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

/// Block size for clip effects in [`render_clips`]. That much silence in a row ends their tail.
pub(crate) const CLIP_FX_BLOCK: usize = 4096;
/// Most a clip effect keeps rendering past its clip's end, in seconds.
pub(crate) const MAX_CLIP_FX_TAIL_SECONDS: f64 = 10.0;
/// Frames an effect works on at a time (the EQ's chunk). Processing starts on a multiple of it from the
/// selection's start, as a render of the whole selection would, so whatever goes by chunk lines up with it.
const CLIP_FX_CHUNK: usize = 32;
/// A tail block whose peak is below this (-180 dBFS) ends a clip effect's tail.
pub(crate) const CLIP_FX_TAIL_FLOOR: f32 = 1e-9;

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
    /// Its effects, ready at the start of `c`.
    fn new(s: &Session, c: &super::Clip, start: Samples, len: usize, channels: usize) -> Self {
        let mut fx = ClipFx::new(s.sample_rate.as_f64() as f32, channels);
        if let Some(params) = clip_fx_params(s, c.id.0) {
            fx.configure(params);
        }
        fx.reset();
        let block = vec![vec![0.0f32; CLIP_FX_BLOCK]; channels];
        // The effects start from silence, so nothing comes out before the clip starts:
        // process from there through the clip and a bounded tail, not the whole selection.
        let grid = fx_start(c, start, len);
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
        if !super::on_audio_thread() {
            // What each clip reads from disk stays for the next block, as in the mixer.
            super::stream::next_render_round();
        }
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
    /// The track, when its plugins delay it by more than is made up for ([`RangeRender::late_tracks`]).
    pub over_limit: Vec<(TrackId, usize)>,
    /// The plugins missing from the audio ([`RangeRender::missing_plugins`]).
    pub missing: Vec<(TrackId, usize)>,
    /// The track had rung out before the end of the range, or only a steady sound was left of it.
    pub rung_out: bool,
}

/// A slower parallel path still sets the wait after Commit. The track can use only
/// the part of that wait left after its returns. Measure their delays at the start,
/// then let the isolated track's own inserts change delay as it renders.
fn commit_alignment(s: &Session, track: TrackId, range: Range) -> Alignment {
    let mut alignment = Alignment::default();
    use soundcraft_model::TrackPlugins;
    let changes_delay = |t: &soundcraft_model::Track| {
        t.automation.iter().any(|lane| {
            let AutoParam::Plugin { slot, param } = &lane.param else { return false };
            if !lane.points.windows(2).any(|p| p[0].value != p[1].value) {
                return false;
            }
            t.plugin_at(*slot).is_some_and(|i| {
                i.active
                    && !i.bypass
                    && (super::is_third_party(&i.plugin)
                        || soundcraft_dsp::create(&i.plugin).is_some_and(|p| p.latency_params().contains(&param.as_str())))
            })
        })
    };
    if s.edit.delay_compensation
        && let Some(source) = s.track(track)
        && source.mixer.automation_mode.reads()
        && changes_delay(source)
    {
        let has_plugins = |t: &soundcraft_model::Track| t.instrument.is_some() || t.mixer.inserts.iter().any(Option::is_some);
        let mut others = s.clone();
        for t in &mut others.tracks {
            // An empty return or an audio track monitoring its bus can carry another strip's delay.
            t.inactive |= t.id == track || t.kind == soundcraft_model::TrackKind::Master || (!super::plays_its_bus(t) && !has_plugins(t));
        }
        if others.tracks.iter().any(|t| !t.inactive && has_plugins(t)) {
            let mut eng = Alignment::measure(&others, range);
            if let Some(plan) = &mut eng.path_pdc
                && eng.path_pdc_active
            {
                (alignment.tracks, alignment.commit_wait) = plan.commit_wait(s, source);
            } else {
                alignment.tracks = eng.track_latency;
            }
        }
    }
    alignment
}

/// How much more power a tail has than the steady sound it ends in, or than itself ten seconds later. The Mod Delay's
/// slowest echo, 99 % of itself every five seconds, comes to 1.041; white noise stays below 1.02.
const LOUDER: f64 = 1.03;

/// Where a tail that starts at `from` ends in a steady sound, such as the noise of a plugin, if it does so twenty seconds
/// before the end of `audio`. The loudest second of a tail gets quieter from one ten seconds to the next, that of a steady
/// sound doesn't. The whole power would not tell them apart: of a slow echo, more repeats can fall in the later part.
fn steady_from(audio: &[Vec<f32>], from: usize, second: usize) -> Option<usize> {
    let len = audio.first().map_or(0, Vec::len);
    let power = |start: usize, end: usize| {
        let samples = audio.iter().filter_map(|c| c.get(start..end)).flatten();
        samples.map(|x| f64::from(*x).powi(2)).sum::<f64>() / (end - start).max(1) as f64
    };
    // In steps of half a second, so that a short echo is whole in one of them.
    let loudest = |start: usize, end: usize| {
        let seconds = (start..=end.saturating_sub(second)).step_by((second / 2).max(1));
        seconds.map(|at| power(at, at + second)).fold(0.0, f64::max)
    };
    let last = len.checked_sub(second.saturating_mul(10))?;
    let before = last.checked_sub(second.saturating_mul(10)).filter(|before| *before >= from)?;
    let steady = LOUDER * loudest(last, len);
    if loudest(before, last) > steady {
        return None;
    }
    // Back to the last second that is louder.
    let mut at = before;
    while at >= from + second {
        if power(at - second, at) > steady {
            return Some(at);
        }
        at -= second;
    }
    Some(from)
}

/// Render one track through its inserts (pre-fader) — Commit. It is as long as `least`, and longer while the track still
/// rings (a reverb, a delay, a synth's release), up to the end of `range`. A steady sound is no tail and makes it no longer.
pub fn render_track_pre_fader(s: &Session, track: TrackId, range: Range, least: Samples) -> PreFader {
    let mut render = PreFaderRender::new(s, track, range, least);
    let mut audio = vec![Vec::with_capacity(render.least); render.channels()];
    while let Some((block, n)) = render.next_block() {
        for (o, c) in audio.iter_mut().zip(block) {
            o.extend_from_slice(c.get(..n).unwrap_or_default());
        }
    }
    let failed = render.failed_plugins();
    let missing = render.missing_plugins();
    let over_limit = render.over_limit();
    let rung_out = render.rung_out();
    PreFader { audio, late: render.into_late(), failed, over_limit, missing, rung_out }
}

/// The session in which only `track` plays, and only up to its fader, with the bus it comes out on when it is too
/// wide for a main mix.
fn pre_fader_session(s: &Session, track: TrackId) -> (Session, Option<BusId>) {
    let mut solo = s.clone();
    // Multichannel tracks render straight through: into a main mix of their own format, or a bus of it when they
    // are wider than a main mix.
    let fmt = s.track(track).map_or(ChannelFormat::Stereo, |t| if t.channels() > 2 { t.format } else { ChannelFormat::Stereo });
    let wide = fmt.channels() > MAX_MAIN_CHANNELS;
    let main = if wide { ChannelFormat::Stereo } else { fmt };
    solo.outputs = vec![soundcraft_model::OutputPath { name: "Out".into(), first_channel: 0, format: main }];
    let bus = wide.then(|| {
        // Nothing else plays, so the session's own busses are silent.
        solo.busses.clear();
        solo.add_bus("Out", fmt)
    });
    for t in &mut solo.tracks {
        if t.id == track {
            t.mixer.volume_db = 0.0;
            t.mixer.mute = false;
            t.mixer.solo = false;
            // Its clips are committed, not the bus that it may hear as its input.
            t.mixer.input_monitor = false;
            t.mixer.output = bus.map_or(Route::Main, Route::Bus);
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
    (solo, bus)
}

/// [`render_track_pre_fader`] a block at a time.
pub struct PreFaderRender {
    solo: Session,
    bus: Option<BusId>,
    prepared: Option<Vec<TrackValidity>>,
    render: RangeRender,
    track: TrackId,
    mono: bool,
    len: usize,
    block: Vec<Vec<f32>>,
    /// See [`PreFader::late`].
    late: Vec<(Samples, Samples)>,
    /// The samples that are part of the audio in any case.
    least: usize,
    /// Samples rendered, and up to and including the last one heard.
    made: usize,
    heard: usize,
    /// What was rendered behind `least`: it waits here until it is known where the tail ends.
    tail: Vec<Vec<f32>>,
    /// How much of the tail is handed over, once the render is over.
    given: Option<usize>,
    rung_out: bool,
}

impl PreFaderRender {
    /// `least` and `range` are those of [`render_track_pre_fader`].
    pub fn new(s: &Session, track: TrackId, range: Range, least: Samples) -> Self {
        let alignment = commit_alignment(s, track, range);
        let (solo, bus) = pre_fader_session(s, track);
        let nch = source_channels(&solo, bus);
        let len = usize::try_from(range.len().max(0)).unwrap_or(0).min(MAX_RENDER_SAMPLES / nch.max(1));
        let mut render = RangeRender::new(&solo, bus, Range::new(range.start, range.start + len as i64), 1024);
        render.set_alignment(alignment);
        let prepared = (len > 1024).then(|| prepare_validity(&solo, MAX_VALIDITY_BYTES)).flatten();
        let mono = s.track(track).is_some_and(|t| strip_channels(t, 2) == 1);
        let least = usize::try_from(least).unwrap_or(0).min(len);
        let empty = vec![Vec::new(); if mono { 1 } else { nch }];
        PreFaderRender {
            solo,
            bus,
            prepared,
            render,
            track,
            mono,
            len,
            block: empty.clone(),
            late: Vec::new(),
            least,
            made: 0,
            heard: 0,
            tail: empty,
            given: None,
            rung_out: false,
        }
    }

    /// See [`PreFader::failed`], of the render so far.
    pub fn failed_plugins(&self) -> Vec<(TrackId, usize)> {
        self.render.failed_plugins(&self.solo)
    }

    /// See [`PreFader::missing`], of the render so far.
    pub fn missing_plugins(&self) -> Vec<(TrackId, usize)> {
        self.render.missing_plugins(&self.solo)
    }

    /// See [`PreFader::over_limit`], of the render so far.
    pub fn over_limit(&self) -> Vec<(TrackId, usize)> {
        self.render.late_tracks(&self.solo)
    }

    /// See [`PreFader::rung_out`], once every block is out.
    pub fn rung_out(&self) -> bool {
        self.rung_out
    }

    fn channels(&self) -> usize {
        if self.mono { 1 } else { source_channels(&self.solo, self.bus) }
    }

    /// How many plugins it made.
    #[cfg(test)]
    pub(crate) fn plugin_count(&self) -> usize {
        self.render.eng.strips.values().map(|s| s.plugins.iter().flatten().count() + usize::from(s.instrument.is_some())).sum()
    }

    /// The next samples of the audio, as [`RangeRender::next_block`] gives them. While a tail is rendered there are none:
    /// they come once it is known where it ends.
    pub fn next_block(&mut self) -> Option<(&[Vec<f32>], usize)> {
        if self.given.is_some() {
            return self.next_of_tail();
        }
        let before = self.render.done;
        // Not past the range: a latency that went up on the way makes the render longer than what was asked for.
        if self.made >= self.len {
            self.end_tail();
            return self.next_of_tail();
        }
        let Some(n) = self.render.next_block_inner(&self.solo, self.prepared.as_deref()).map(|(_, n)| n) else {
            self.end_tail();
            return self.next_of_tail();
        };
        let n = n.min(self.len - self.made);
        self.note_delay(before);
        let last = self.render.tmp.iter().filter_map(|c| c.iter().take(n).rposition(|x| x.abs() > QUIET)).max();
        self.heard = last.map_or(self.heard, |last| self.made + last + 1);
        // Mono strips: fold back to one channel (undo the centre pan law).
        let g = std::f32::consts::SQRT_2;
        if self.mono
            && let (Some(out), Some(l)) = (self.block.first_mut(), self.render.tmp.first())
        {
            out.clear();
            out.extend(l.iter().take(n).map(|x| x * g));
        }
        let block = if self.mono { &self.block } else { &self.render.tmp };
        let now = n.min(self.least.saturating_sub(self.made));
        for (tail, c) in self.tail.iter_mut().zip(block) {
            tail.extend_from_slice(c.get(now..n).unwrap_or_default());
        }
        self.made += n;
        self.rung_out = self.made >= self.least && is_over(&self.solo, &self.render.eng, self.made - self.heard);
        if self.rung_out {
            self.end_tail();
        }
        Some((if self.mono { &self.block } else { &self.render.tmp }, now))
    }

    /// The render is over, so it is known how much of the tail is kept.
    fn end_tail(&mut self) {
        // As with Freeze, more is kept than what counts as heard.
        let mut kept = self.tail.iter().filter_map(|c| c.iter().rposition(|x| x.abs() > SILENT)).max().map_or(0, |last| last + 1);
        let second = usize::try_from(self.solo.sample_rate.samples(1.0)).map_or(1, |second| second.max(1));
        if !self.rung_out
            && let Some(steady) = steady_from(&self.tail, 0, second)
        {
            (kept, self.rung_out) = (steady, true);
        }
        self.tail.iter_mut().for_each(|c| c.truncate(kept));
        self.given = Some(0);
    }

    fn next_of_tail(&mut self) -> Option<(&[Vec<f32>], usize)> {
        let given = self.given?;
        let n = self.tail.first().map_or(0, Vec::len).saturating_sub(given).min(self.render.eng.max_block());
        if n == 0 {
            return None;
        }
        for (out, c) in self.block.iter_mut().zip(&self.tail) {
            out.clear();
            out.extend_from_slice(c.get(given..given + n).unwrap_or_default());
        }
        self.given = Some(given + n);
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

#[cfg(test)]
mod steady_tests {
    use super::steady_from;

    /// 32 seconds of 100 samples each: a tail that gets 60 dB quieter in `fall` seconds, and noise.
    fn sound(fall: f32, noise: f32) -> Vec<Vec<f32>> {
        let tail = |i: usize| 0.1 * 10f32.powf(-3.0 * i as f32 / 100.0 / fall);
        vec![(0..3_200).map(|i| (tail(i) + noise * ((i * 7) % 11) as f32 / 10.0) * if i % 2 == 0 { 1.0 } else { -1.0 }).collect()]
    }

    #[test]
    fn a_tail_ends_where_it_sinks_into_a_steady_sound() {
        // What only gets quieter doesn't end in one.
        assert_eq!(steady_from(&sound(20.0, 0.0), 200, 100), None);
        // After six seconds this tail is as quiet as the noise.
        let end = steady_from(&sound(6.0, 1e-4), 200, 100).unwrap();
        assert!((600..1_400).contains(&end), "{end}");
        // A tail that is over by then leaves the shortest length.
        assert_eq!(steady_from(&sound(0.1, 1e-4), 200, 100), Some(200));
    }

    #[test]
    fn a_slow_echo_is_a_tail_wherever_its_repeats_fall() {
        for feedback in [0.8_f32, 0.9, 0.95, 0.98, 0.99] {
            for delay in [25, 70, 100, 130, 170, 200, 250, 300, 400, 500] {
                for first in (0..delay).step_by(13) {
                    let mut echo = vec![0.0_f32; 3_200];
                    for (n, at) in (first..3_200).step_by(delay).enumerate() {
                        let end = (at + 20).min(echo.len());
                        echo[at..end].fill(feedback.powi(n as i32));
                    }
                    assert_eq!(steady_from(&[echo], 200, 100), None, "{feedback} every {delay}, from {first}");
                }
            }
        }
    }
}
