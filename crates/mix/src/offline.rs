use super::PreparedSendSession;
use super::clips::{ClipFx, clip_fx_params, render_clip};
use super::pan::itu_stereo_fold;
use super::send_automation::{MAX_VALIDITY_BYTES, SignalAge, TrackValidity, prepare_validity};
use super::strip::strip_channels;
use super::{AutoParam, BusId, ChannelFormat, MAX_MAIN_CHANNELS, MixEngine, Range, Route, Samples, Session, TrackId, Wait, WarmUp, main_channels};

/// Ceiling on one in-memory offline render (samples summed over channels): 2^29 f32 = 2 GiB, about
/// 93 minutes of stereo at 48 kHz. Longer requests are truncated rather than exhausting memory;
/// [`RangeRender`] streams any length.
pub const MAX_RENDER_SAMPLES: usize = 1 << 29;

/// Offline render of the main mix over `range` (planar, [`main_channels`] channels in SMPTE/WAV
/// order). The mix's delay-compensation latency is removed, so the result lines up with the
/// timeline.
pub fn render_range(s: &Session, range: Range, block: usize) -> Vec<Vec<f32>> {
    render_in_memory(s, None, range, block, Alignment::default(), |_, _| {}).0
}

/// Offline render of one bus over `range` (planar, the bus format's channel count).
/// The compensation delay written onto the bus is removed (track inserts, and the aux returns
/// when an aux returns onto it), so the bus lines up with the timeline. An unknown bus is silent.
pub fn render_bus(s: &Session, bus: BusId, range: Range, block: usize) -> Vec<Vec<f32>> {
    render_in_memory(s, Some(bus), range, block, Alignment::default(), |_, _| {}).0
}

/// The audio, and the finished render, which knows the plugins that are missing from it.
/// `after` is called behind each block, with the render and the number of samples rendered before the block.
fn render_in_memory(
    s: &Session,
    bus: Option<BusId>,
    range: Range,
    block: usize,
    alignment: Alignment,
    mut after: impl FnMut(&RangeRender, usize),
) -> (Vec<Vec<f32>>, RangeRender) {
    let nch = source_channels(s, bus);
    let len = usize::try_from(range.len().max(0)).unwrap_or(0).min(MAX_RENDER_SAMPLES / nch.max(1));
    let mut out: Vec<Vec<f32>> = (0..nch).map(|_| Vec::with_capacity(len)).collect();
    let mut render = RangeRender::new(s, bus, Range::new(range.start, range.start + len as i64), block);
    render.set_alignment(alignment);
    let mut before = 0;
    let prepared = (len > block.clamp(16, 16_384)).then(|| prepare_validity(s, MAX_VALIDITY_BYTES)).flatten();
    while let Some((chunk, n)) = render.next_block_inner(s, prepared.as_deref()) {
        for (o, c) in out.iter_mut().zip(chunk) {
            o.extend_from_slice(c.get(..n).unwrap_or_default());
        }
        after(&render, before);
        before = render.done;
    }
    (out, render)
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

/// How long it waits instead without another read once the process has read a file: loading pauses for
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
    total: usize,
    latency: usize,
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
            self.start.saturating_add(i64::try_from(self.done.min(self.total.saturating_sub(self.latency))).unwrap_or(i64::MAX)),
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
        if self.done == 0 {
            // The first block tells the mix's latency: render that much more and drop the head.
            self.latency = match self.tap {
                Tap::Bus(b) => self.eng.bus_latency(b),
                Tap::PreFader(t) => self.eng.pre_fader_latency(s, t),
                Tap::Main => self.eng.latency,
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
/// Frames an effect works on at a time (the EQ's chunk). Processing starts on a multiple of it from the
/// selection's start, as a render of the whole selection would, so whatever goes by chunk lines up with it.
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
                fx.reset();
                // The effects start from silence, so nothing comes out before the clip starts:
                // process from there through the clip and a bounded tail, not the whole selection.
                let offset = |at: Samples| usize::try_from(at.saturating_sub(range.start).max(0)).unwrap_or(usize::MAX).min(len);
                let first = offset(c.start);
                let clip_end = offset(c.end());
                let tail_end = offset(c.end().saturating_add(max_tail));
                // (the clip's own samples start inside the first chunk when `first` is not on the grid)
                let grid = first - first % CLIP_FX_CHUNK;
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
    /// The plugins missing from the audio ([`RangeRender::missing_plugins`]).
    pub missing: Vec<(TrackId, usize)>,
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

/// Render one track through its inserts (pre-fader) — Commit / Freeze.
pub fn render_track_pre_fader(s: &Session, track: TrackId, range: Range) -> PreFader {
    let mut late: Vec<(Samples, Samples)> = Vec::new();
    let alignment = commit_alignment(s, track, range);
    let (solo, bus) = pre_fader_session(s, track);
    let (mut audio, render) = render_in_memory(&solo, bus, range, 1024, alignment, |render, before| {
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
        let g = std::f32::consts::SQRT_2;
        audio = vec![l.iter().map(|x| x * g).collect()];
    }
    PreFader { audio, late, failed: render.failed_plugins(&solo), missing: render.missing_plugins(&solo) }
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
        }
    }
    (solo, bus)
}
