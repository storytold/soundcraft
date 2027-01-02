//! Bounded path compensation for acyclic Aux/Folder graphs.
use super::routing::{can_play_bus, feeds_itself, processing_order, structure_fingerprint};
use super::send_automation::SignalAge;
use super::{BusId, ChannelFormat, Route, Session, TrackId, is_aux, is_live};
use std::collections::HashMap;

// Reserve in advance, including zero-delay edges; otherwise a later delay increase reads silence.
// Unsupported geometry keeps the existing renderer, rather than allocating in a callback.
const HISTORY: usize = 16_384;
const FLOAT_BUDGET: usize = 8 * 1024 * 1024;
const MAX_NODES: usize = 1024;

#[derive(Clone, PartialEq, Eq, Hash)]
struct Key {
    track: TrackId,
    slot: usize,
    dest: Route,
    format: ChannelFormat,
}

struct Ring {
    // Each page stores consecutive frames for all channels, one channel at a
    // time. Plans with different capacities can exchange the pages themselves.
    pages: Vec<Vec<f32>>,
    capacity: usize,
    next: usize,
    valid: usize,
    discard_input: bool,
    // All planes past L/R have only ever held zeros. Once a full layout
    // writes here, keep draining and overwriting every channel on later edits.
    front_only: bool,
}
impl Ring {
    const PAGE: usize = 1024;

    fn new(n: usize, capacity: usize) -> Self {
        // Capacities are powers of two, so only a single-page ring can be short.
        let pages = vec![vec![0.; n * capacity.min(Self::PAGE)]; capacity.div_ceil(Self::PAGE)];
        Self { pages, capacity, next: 0, valid: 0, discard_input: false, front_only: true }
    }

    fn inherit(&mut self, old: &mut Self) {
        if self.capacity == old.capacity {
            std::mem::swap(self, old);
            return;
        }
        // The exchanged pages can return to either ring on a later edit.
        self.front_only &= old.front_only;
        old.front_only = self.front_only;
        self.next = old.next % self.capacity;
        self.valid = old.valid.min(self.capacity - 1);
        self.discard_input = old.discard_input;
        // Keep the same position within a page. Swap complete pages, copying
        // only the boundary fragments where the two rings wrap differently.
        let src_width = old.capacity.min(Self::PAGE);
        let dst_width = self.capacity.min(Self::PAGE);
        let mut left = self.valid;
        let mut stop = 0;
        // On wrap, two different pages in the larger ring overlap one in the
        // smaller ring. Move the longer part with its page and copy the shorter
        // one. Split before swapping on growth, join after swapping on shrink.
        let recent = old.next % Self::PAGE;
        let smaller = old.capacity.min(self.capacity);
        if src_width == dst_width && recent > 0 && left > smaller - Self::PAGE + recent {
            let oldest = left - (smaller - Self::PAGE + recent);
            let end = (old.next / Self::PAGE, self.next / Self::PAGE);
            let start =
                ((old.next + old.capacity - left) % old.capacity / Self::PAGE, (self.next + self.capacity - left) % self.capacity / Self::PAGE);
            let (moved, copied, span) = if recent < oldest { (start, end, 0..recent) } else { (end, start, Self::PAGE - oldest..Self::PAGE) };
            let copy = |src: &[f32], dst: &mut [f32]| {
                for (from, to) in src.as_chunks::<{ Self::PAGE }>().0.iter().zip(dst.as_chunks_mut::<{ Self::PAGE }>().0) {
                    to[span.clone()].copy_from_slice(&from[span.clone()]);
                }
            };
            if old.capacity < self.capacity {
                copy(&old.pages[copied.0], &mut self.pages[copied.1]);
            }
            std::mem::swap(&mut old.pages[moved.0], &mut self.pages[moved.1]);
            if old.capacity > self.capacity {
                copy(&old.pages[copied.0], &mut self.pages[copied.1]);
            }
            left -= oldest;
            stop = recent;
        }
        while left > stop {
            let read = (old.next + old.capacity - left) % old.capacity;
            let write = (self.next + self.capacity - left) % self.capacity;
            let (r, w) = (read % Self::PAGE, write % Self::PAGE);
            let n = (left - stop).min(src_width - r).min(dst_width - w);
            let src = &mut old.pages[read / Self::PAGE];
            let dst = &mut self.pages[write / Self::PAGE];
            if src_width == dst_width {
                std::mem::swap(src, dst);
            } else {
                for (from, to) in src.chunks_exact(src_width).zip(dst.chunks_exact_mut(dst_width)) {
                    to[w..w + n].copy_from_slice(&from[r..r + n]);
                }
            }
            left -= n;
        }
    }

    fn add(&mut self, offset: usize, src: &[Vec<f32>], dst: &mut [Vec<f32>], span: std::ops::Range<usize>, warmed_on_edit: bool) -> (bool, bool) {
        fn mix(out: &mut [f32], input: &[f32]) -> bool {
            let mut heard = false;
            for (y, &x) in out.iter_mut().zip(input) {
                *y += x;
                heard |= x != 0.;
            }
            heard
        }
        let frames = span.len();
        let start = span.start;
        let capacity = self.capacity;
        // Read the delayed prefix before overwriting the ring. The rest comes
        // from this block, including the entire block for a zero-delay edge.
        let prefix = offset.min(frames);
        let cold = offset.saturating_sub(self.valid).min(prefix);
        let mut read = (self.next + capacity - offset + cold) & (capacity - 1);
        let width = capacity.min(Self::PAGE);
        let mut shifted = false;
        let mut direct_warmup = false;
        let mut at = cold;
        while at < prefix {
            let r = read % Self::PAGE;
            let n = (prefix - at).min(width - r);
            for (ch, target) in self.pages[read / Self::PAGE].chunks_exact(width).zip(&mut *dst) {
                shifted |= mix(&mut target[start + at..start + at + n], &ch[r..r + n]);
            }
            at += n;
            read = (read + n) & (capacity - 1);
        }
        for (input, output) in src.iter().zip(dst) {
            if warmed_on_edit && !self.discard_input {
                direct_warmup |= mix(&mut output[start..start + cold], &input[start..]);
            }
            shifted |= mix(&mut output[start + prefix..span.end], &input[start..]);
        }
        self.store(src, span);
        (shifted, direct_warmup)
    }
    /// Keep the last ringful of `src` as the newest history, without reading anything back.
    fn store(&mut self, src: &[Vec<f32>], span: std::ops::Range<usize>) {
        let frames = span.len();
        let capacity = self.capacity;
        let width = capacity.min(Self::PAGE);
        let mut at = frames.saturating_sub(capacity);
        let mut write = (self.next + at) & (capacity - 1);
        while at < frames {
            let w = write % Self::PAGE;
            let n = (frames - at).min(width - w);
            for (ch, input) in self.pages[write / Self::PAGE].chunks_exact_mut(width).zip(src) {
                ch[w..w + n].copy_from_slice(&input[span.start + at..span.start + at + n]);
            }
            at += n;
            write = (write + n) & (capacity - 1);
        }
        self.next = write;
        self.valid = (self.valid + frames).min(capacity - 1);
        if self.valid == capacity - 1 {
            self.discard_input = false;
        }
    }
    /// Take the first `frames` of `src` in as the oldest history, before what the ring already
    /// holds. Only what fits below the capacity is kept, the newest of it.
    fn prepend(&mut self, src: &[Vec<f32>], frames: usize) {
        let capacity = self.capacity;
        let kept = frames.min(capacity - 1 - self.valid);
        let width = capacity.min(Self::PAGE);
        // Oldest held frame; the new ones end right before it.
        let oldest = (self.next + capacity - self.valid) & (capacity - 1);
        let mut write = (oldest + capacity - kept) & (capacity - 1);
        let mut at = frames - kept;
        while at < frames {
            let w = write % Self::PAGE;
            let n = (frames - at).min(width - w);
            for (ch, input) in self.pages[write / Self::PAGE].chunks_exact_mut(width).zip(src) {
                ch[w..w + n].copy_from_slice(&input[at..at + n]);
            }
            at += n;
            write = (write + n) & (capacity - 1);
        }
        self.valid += kept;
    }
    fn reset(&mut self) {
        // Invalidate history in constant time, but offline/explicit transport resets need real
        // zero preroll, not the edit-safe warm-up pass.
        self.next = 0;
        self.valid = 0;
        self.discard_input = false;
    }
}

struct Edge {
    key: Key,
    dest: usize,
    src: usize,
    delay: usize,
    warm_output: bool,
    ring: Ring,
}

struct Node {
    /// A return: an aux or folder, or an audio track while it hears its bus.
    aux: bool,
    track: TrackId,
    /// The bus that it plays.
    input: Option<usize>,
    /// The bus that is the input of an audio track, and whether what the track plays leads back into it.
    hearable: Option<(usize, bool)>,
    first: usize,
    end: usize,
    arrival: usize,
    intrinsic: usize,
    /// What a frozen track's plugins delayed it by when it was played live. The mix keeps waiting
    /// that long, so no other track moves when the plugins stop.
    held: usize,
}

impl Node {
    /// When the mix has all this track's sound.
    fn reach(&self) -> usize {
        self.arrival + self.held.saturating_sub(self.intrinsic)
    }
}

/// Measured offline timing, including the join clocks after common waits have been moved
/// before the returns. This is not a set of audio routes: omitted sends remain omitted.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct PathTiming {
    pub(crate) tracks: HashMap<TrackId, usize>,
    buses: HashMap<BusId, usize>,
    main: usize,
}

/// A control-side prepared graph and its callback-owned histories. Not a serialized document.
pub struct PreparedPathPdc {
    key: usize,
    rate: u32,
    block: usize,
    delay_capacity: usize,
    buses: HashMap<BusId, usize>,
    arrivals: Vec<usize>,
    /// When each bus has to be ready for its earliest reader.
    deadlines: Vec<usize>,
    feeds_main: bool,
    device_channels: usize,
    main_device_channels: usize,
    output_spans: Vec<(usize, usize, usize)>,
    nodes: Vec<Node>,
    tracks: HashMap<TrackId, usize>,
    edge_indices: HashMap<(TrackId, usize), usize>,
    histories: HashMap<Key, usize>,
    edges: Vec<Edge>,
    scratch: Vec<Vec<f32>>,
    bypassed: bool,
    pub(crate) main: usize,
}

impl PreparedPathPdc {
    /// Shape key shared between playback's control and callback sides.
    pub fn session_key(s: &Session) -> (usize, u32) {
        (structure_fingerprint(s), s.sample_rate.hz())
    }

    pub(crate) fn warm_on_edit(&mut self) {
        // Only newly routed outputs need a direct pass. A continuing output
        // with partial history may still be in the initial transport preroll.
        for edge in &mut self.edges {
            if edge.key.slot == 0 && edge.ring.valid == 0 {
                edge.warm_output = true;
            }
        }
    }

    /// Prepare graph indexes and reserve all sample storage outside the audio callback.
    pub fn prepare(s: &Session, block: usize) -> Option<Self> {
        Self::prepare_reusing(s, block, None)
    }

    /// Reuse only storage from a plan returned to the control thread. Signal
    /// history comes solely from the last rendered graph at adoption time.
    pub fn prepare_reusing(s: &Session, block: usize, retired: Option<Self>) -> Option<Self> {
        if s.tracks.len() > MAX_NODES || s.busses.len() > MAX_NODES || s.outputs.len() > MAX_NODES {
            return None;
        }
        let mut order = Vec::new();
        if !processing_order(s, &mut order) {
            return None;
        }
        let buses: HashMap<_, _> = s.busses.iter().enumerate().map(|(i, b)| (b.id, i + 1)).collect();
        if buses.len() != s.busses.len() {
            return None;
        }
        let mut nodes = Vec::with_capacity(order.len());
        let mut edge_meta = Vec::with_capacity(order.len());
        let mut total_channels = 0usize;
        let mut max_channels = 0;
        for index in order {
            let t = s.tracks.get(index)?;
            if !is_live(t) {
                continue;
            }
            let input = if is_aux(t) { if let Route::Bus(bus) = t.mixer.input { Some(*buses.get(&bus)?) } else { None } } else { None };
            let hearable = match t.mixer.input {
                Route::Bus(bus) if !is_aux(t) && can_play_bus(t) => buses.get(&bus).map(|&bus| (bus, feeds_itself(s, t))),
                _ => None,
            };
            let first = edge_meta.len();
            let routes = std::iter::once((0, &t.mixer.output))
                .chain(t.mixer.sends.iter().enumerate().filter_map(|(i, slot)| slot.as_ref().map(|slot| (i + 1, &slot.target))));
            for (slot, dest) in routes {
                let (target, fmt) = match dest {
                    Route::Main => (0, s.main_format()),
                    Route::Hardware(name) => {
                        let Some(i) = super::output_index(s, name) else { continue };
                        // The first named path is an alias for the pre-master Main mix.
                        if i == 0 { (0, s.main_format()) } else { (s.busses.len() + i, s.outputs[i].format) }
                    }
                    Route::Bus(id) => (*buses.get(id)?, s.bus(*id)?.format),
                    _ => continue,
                };
                let ch = fmt.channels();
                if ch == 0 || ch > super::MAX_CHANNELS {
                    return None;
                }
                total_channels = total_channels.checked_add(ch)?;
                max_channels = max_channels.max(ch);
                // Match destination()'s case-insensitive lookup. Selecting Main
                // by name must keep samples already in flight on the same send.
                let dest = match dest {
                    Route::Hardware(_) if target == 0 => Route::Main,
                    Route::Hardware(name) => Route::Hardware(name.to_ascii_lowercase()),
                    other => other.clone(),
                };
                edge_meta.push((Key { track: t.id, slot, dest, format: fmt }, target, nodes.len(), ch));
            }
            nodes.push(Node { aux: is_aux(t), track: t.id, input, hearable, first, end: edge_meta.len(), arrival: 0, intrinsic: 0, held: 0 });
        }
        // Prepare even without returns. Adding the first folder or restoring the
        // last one must not switch unrelated playback onto cold delay lines.
        let block = block.clamp(16, 16_384);
        let budget = FLOAT_BUDGET.checked_sub(max_channels.checked_mul(block)?)?;
        // Reserve less per edge in wide sessions, within the same fixed memory budget.
        // Delays longer than this per-session capacity still use the existing fallback.
        let per_channel = budget.checked_div(total_channels)?.min(HISTORY);
        if per_channel < 2 {
            return None;
        }
        let capacity = 1usize << (usize::BITS - 1 - per_channel.leading_zeros());
        // A routing edit can both enlarge the next plan and increase a return's
        // delay. Use only power-of-two rounding slack to retain strip-sized
        // history for feeds into live returns. Cover all such feeds together
        // so track order cannot decide which side of a join survives the edit.
        let mut returns = Vec::new();
        if capacity < super::strip::DELAY_ROOM {
            returns.resize(s.busses.len() + s.outputs.len().max(1), false);
            for bus in nodes.iter().filter_map(|n| n.input) {
                returns[bus] = true;
            }
            let channels: usize = edge_meta.iter().filter(|(_, dest, _, _)| returns[*dest]).map(|(_, _, _, ch)| ch).sum();
            let slack = budget - total_channels * capacity;
            if channels > slack / (super::strip::DELAY_ROOM - capacity) {
                returns.clear();
            }
        }
        let tracks: HashMap<_, _> = nodes.iter().enumerate().map(|(i, n)| (n.track, i)).collect();
        if tracks.len() != nodes.len() {
            return None;
        }
        let edge_indices = edge_meta.iter().enumerate().map(|(i, (k, _, _, _))| ((k.track, k.slot), i)).collect();
        let histories = edge_meta.iter().enumerate().map(|(i, (k, _, _, _))| (k.clone(), i)).collect();
        let mut spare = retired.into_iter().flat_map(|p| p.edges);
        let feeds_main = edge_meta.iter().any(|(_, dest, _, _)| *dest == 0);
        let edges = edge_meta
            .into_iter()
            .map(|(key, dest, src, ch)| {
                let capacity = if returns.get(dest) == Some(&true) { super::strip::DELAY_ROOM } else { capacity };
                let mut ring = match spare.next() {
                    Some(e) if e.ring.capacity == capacity && e.key.format.channels() == ch => e.ring,
                    _ => Ring::new(ch, capacity),
                };
                ring.reset();
                Edge { key, dest, src, delay: 0, warm_output: false, ring }
            })
            .collect();
        Some(Self {
            key: structure_fingerprint(s),
            rate: s.sample_rate.hz(),
            block,
            delay_capacity: capacity,
            tracks,
            edge_indices,
            histories,
            edges,
            nodes,
            buses,
            deadlines: vec![0; s.busses.len() + 1],
            arrivals: vec![0; s.busses.len() + s.outputs.len().max(1)],
            feeds_main,
            device_channels: 0,
            main_device_channels: 0,
            output_spans: Vec::with_capacity(s.outputs.len()),

            scratch: vec![vec![0.; block]; max_channels],
            bypassed: false,
            main: 0,
        })
    }

    pub(crate) fn matches(&self, key: usize, rate: u32, block: usize) -> bool {
        self.key == key && self.rate == rate && self.block == block
    }
    /// Snapshot the solved timing of the full mix, before any stem drops sends or plugins.
    pub(crate) fn timing(&self) -> PathTiming {
        PathTiming {
            tracks: self.nodes.iter().map(|n| (n.track, n.intrinsic)).collect(),
            buses: self.buses.iter().map(|(&id, &i)| (id, self.arrivals[i])).collect(),
            main: self.main,
        }
    }

    /// When `id`'s strip has its output in this block: its own latency after that of what feeds it.
    pub(crate) fn arrival(&self, id: TrackId) -> Option<usize> {
        self.tracks.get(&id).and_then(|&i| self.nodes.get(i)).map(|n| n.arrival)
    }

    pub(crate) fn set_latency(&mut self, id: TrackId, latency: usize) {
        if let Some(&i) = self.tracks.get(&id) {
            self.nodes[i].intrinsic = latency;
        }
    }

    pub(crate) fn set_held(&mut self, id: TrackId, held: usize) {
        if let Some(&i) = self.tracks.get(&id) {
            self.nodes[i].held = held;
        }
    }

    /// An audio track is a return while it hears the bus that is its input. False if it then hears itself: feedback
    /// has no exact delay.
    pub(crate) fn set_hears_bus(&mut self, id: TrackId, hears: bool) -> bool {
        let Some(&i) = self.tracks.get(&id) else { return true };
        let node = &mut self.nodes[i];
        let heard = node.hearable.filter(|_| hears);
        (node.aux, node.input) = (hears, heard.map(|(bus, _)| bus));
        !heard.is_some_and(|(_, feedback)| feedback)
    }

    pub(crate) fn bypassed(&self) -> bool {
        self.bypassed
    }

    pub(crate) fn bypass(&mut self) {
        self.bypassed = true;
        self.main = 0;
        self.arrivals.fill(0);
        for edge in &mut self.edges {
            edge.delay = 0;
        }
    }

    /// Move the common part of a return's wait to its inputs. There the live
    /// span alone can skip it, without advancing playback mixed into the bus.
    /// Use the earliest deadline across all consumers of a shared bus. It is so for every return,
    /// whatever feeds it: a wait that moved behind it, once a feed is switched off or routed
    /// elsewhere, would play the last of that feed again, and move the clips beside it.
    fn wait_before_returns(&mut self) {
        self.deadlines.fill(usize::MAX);
        for n in self.nodes.iter().rev() {
            let Some(i) = n.input else { continue };
            let latest = self.edges[n.first..n.end].iter().map(|e| self.arrivals[e.dest] - n.intrinsic).min().unwrap_or(self.arrivals[i]);
            self.arrivals[i] = self.deadlines[i].min(latest);
            self.deadlines[i] = self.arrivals[i];
        }
        for n in &mut self.nodes {
            if let Some(i) = n.input {
                n.arrival = self.arrivals[i] + n.intrinsic;
            }
        }
    }

    /// Fixed-size propagation of measured insert latencies through the prepared graph.
    pub(crate) fn propagate(&mut self, least: Option<&PathTiming>) -> bool {
        self.bypassed = false;
        self.arrivals.fill(0);
        // Seed the joins with the full mix's solved times. A remaining return starts
        // no earlier than in the mix, even when the omitted tracks' sends no longer
        // appear in the graph. Forward propagation can still move any join later
        // if an active plugin now has a greater latency.
        if let Some(least) = least {
            self.arrivals[0] = least.main;
            for (&id, &i) in &self.buses {
                self.arrivals[i] = least.buses.get(&id).copied().unwrap_or(0);
            }
        }
        for n in &mut self.nodes {
            let start = n.input.map_or(0, |i| self.arrivals[i]);
            let Some(end) = start.checked_add(n.intrinsic) else { return false };
            n.arrival = end;
            let reach = n.reach();
            for e in &self.edges[n.first..n.end] {
                self.arrivals[e.dest] = self.arrivals[e.dest].max(reach);
            }
        }
        self.main = self.arrivals[0];
        self.main <= super::strip::MAX_LATENCY
    }

    /// Main passes through the master inserts. Other outputs bypass them, but
    /// paths sharing device channels must arrive together after those inserts.
    pub(crate) fn solve(&mut self, s: &Session, channels: usize, main_device: usize, master: usize) -> bool {
        if channels != self.device_channels || main_device != self.main_device_channels {
            self.device_channels = channels;
            self.main_device_channels = main_device;
            self.output_spans.clear();
            if channels > 0 && s.outputs.len() > 1 {
                let first = super::main_first_channel(s, main_device);
                let main = first..(first + super::main_channels(s)).min(main_device);
                for i in 0..s.outputs.len() {
                    if let Some(span) = super::path_channels(s, i, &main, channels) {
                        let dest = if i == 0 { 0 } else { self.buses.len() + i };
                        self.output_spans.push((span.start, span.end, dest));
                    }
                }
                self.output_spans.sort_unstable();
            }
        }
        self.arrivals[0] += master;
        if !self.output_spans.is_empty() {
            self.align_stems();
        }
        super::overlap_groups(&self.output_spans, |group| {
            let latest = group.iter().map(|&(_, _, dest)| self.arrivals[dest]).max().unwrap_or(0);
            for &(_, _, dest) in group {
                self.arrivals[dest] = latest;
            }
        });
        if self.arrivals.iter().any(|&n| n > super::strip::MAX_LATENCY) {
            return false;
        }
        // Take placement uses Main's clock even when only named outputs play.
        // Read the fitted paths after overlap alignment so this cannot add
        // a delay to the audio or count an output the device cannot play.
        if !self.feeds_main {
            for &(_, _, dest) in &self.output_spans {
                self.arrivals[0] = self.arrivals[0].max(self.arrivals[dest]);
            }
        }
        self.arrivals[0] -= master;
        self.main = self.arrivals[0];
        self.wait_before_returns();
        for e in &mut self.edges {
            e.delay = self.arrivals[e.dest] - self.nodes[e.src].arrival;
            // Extra retention is for future plans only. Keep the existing fallback boundary.
            if e.delay >= self.delay_capacity {
                return false;
            }
        }
        true
    }

    /// Separate stem outputs share a track clock. As in the fallback mixer,
    /// outputs fed by returns also share the latest return clock. Master-only
    /// latency is shared through overlapping channels in solve().
    fn align_stems(&mut self) {
        let output = |i: usize| i == 0 || i > self.buses.len();
        let mut track = 0;
        let mut returned = 0;
        for node in &self.nodes {
            if !node.aux {
                track = track.max(node.reach());
            } else if self.edges[node.first..node.end].iter().any(|e| output(e.dest)) {
                returned = returned.max(node.reach());
            }
        }
        for edge in self.edges.iter().filter(|e| output(e.dest)) {
            let wait = if self.nodes[edge.src].aux { track.max(returned) } else { track };
            self.arrivals[edge.dest] = self.arrivals[edge.dest].max(wait);
        }
    }

    /// What a route that waits is short of: the history its ring holds and the history its delay
    /// asks for, within what the ring keeps. A route with none yet, or with part of it (a ring that
    /// came over from a smaller plan, or a delay that grew), can take the rest from the strip's own
    /// delay lines. `None` for an edge that has all it needs (or no delay), and for one whose input
    /// was dropped on purpose.
    pub(crate) fn cold_delay(&self, edge: usize) -> Option<(usize, usize)> {
        let e = &self.edges[edge];
        let wanted = e.delay.min(e.ring.capacity - 1);
        (!e.ring.discard_input && e.ring.valid < wanted).then_some((e.ring.valid, wanted))
    }
    /// A route whose history the strip cannot fully give has frames that nothing can fill. They
    /// stay silent: playing the incoming frames meanwhile would play them again when the delay is
    /// over.
    pub(crate) fn leave_gap(&mut self, edge: usize) {
        self.edges[edge].warm_output = false;
    }
    pub(crate) fn format(&self, edge: usize) -> ChannelFormat {
        self.edges[edge].key.format
    }
    /// Take the first `frames` of the edge's scratch as the oldest history it holds, before what
    /// it has.
    pub(crate) fn prime(&mut self, edge: usize, frames: usize) {
        let e = &mut self.edges[edge];
        let channels = if e.ring.front_only { 2 } else { e.key.format.channels() };
        e.ring.prepend(&self.scratch[..channels], frames);
    }

    /// Only for the isolated Commit render. Prefer Main when the track can be
    /// heard there. With a separate cue, a return on Main may have a longer
    /// wait than any route that actually plays the committed clip.
    pub(crate) fn commit_wait(&mut self, s: &Session, track: &soundcraft_model::Track) -> (usize, usize) {
        let main = self.main;
        let mut waits = vec![None; self.arrivals.len()];
        waits[0] = Some(main);
        self.trace_returns(&mut waits);
        let muted = track.mixer.mute || super::active_vca(s, track).is_some_and(|vca| vca.mixer.mute);
        // Reuse the measured latencies to solve named paths and overlaps, as if
        // all configured outputs fit. No device or second plugin render is needed.
        let channels = super::MAX_HARDWARE_CHANNELS;
        if s.outputs.len() > 1
            && !super::audible_routes(s, track, muted).any(|(r, _)| self.commit_deadline(s, r, &waits).is_some())
            && self.propagate(None)
            && self.solve(s, channels, channels, 0)
        {
            // An output fed only by the omitted track still shares the track clock.
            let floor = self.nodes.iter().filter(|n| !n.aux).map(Node::reach).max().unwrap_or(0);
            for &(_, _, dest) in &self.output_spans {
                if dest != 0 {
                    waits[dest] = Some(self.arrivals[dest].max(floor));
                }
            }
            self.trace_returns(&mut waits);
        }
        let deadline = |route| self.commit_deadline(s, route, &waits);
        // Every connected path sets the clock, even one muted now. If only
        // sends play, use the least delayed return as the reference, regardless
        // of slot order. This is the dry output when one goes straight to Main.
        let output = deadline(&track.mixer.output);
        let first = track.mixer.sends.iter().flatten().filter_map(|send| deadline(&send.target)).chain(output).min().unwrap_or(main);
        let sends = || super::audible_routes(s, track, muted).filter_map(|(r, _)| deadline(r)).max();
        let primary = output.filter(|_| !muted).or_else(sends).or(output).unwrap_or(first);
        (primary, primary - first)
    }

    /// Trace only paths that lead to an output. An unused bus cannot set a wait.
    fn trace_returns(&self, waits: &mut [Option<usize>]) {
        for n in self.nodes.iter().rev() {
            let Some(i) = n.input else { continue };
            let downstream = self.edges[n.first..n.end].iter().filter_map(|e| waits.get(e.dest).copied().flatten()).min();
            if let Some(wait) = downstream {
                let by = wait.saturating_sub(n.intrinsic);
                waits[i] = Some(waits[i].map_or(by, |old| old.min(by)));
            }
        }
    }

    fn commit_deadline(&self, s: &Session, route: &Route, waits: &[Option<usize>]) -> Option<usize> {
        match route {
            Route::Main => waits[0],
            Route::Hardware(name) => {
                let i = super::output_index(s, name)?;
                waits[if i == 0 { 0 } else { self.buses.len() + i }]
            }
            Route::Bus(id) => waits[*self.buses.get(id)?],
            _ => None,
        }
    }

    pub(crate) fn bus(&self, id: BusId) -> Option<usize> {
        self.buses.get(&id).map(|&i| self.arrivals[i])
    }
    pub(crate) fn edge(&self, id: TrackId, slot: usize) -> Option<usize> {
        self.edge_indices.get(&(id, slot)).copied()
    }
    #[cfg(test)]
    pub(crate) fn send_waits(&self, id: TrackId, slot: usize) -> bool {
        self.edge(id, slot + 1).is_some_and(|i| self.edges[i].delay > 0)
    }

    pub(crate) fn scratch(&mut self, edge: usize, frames: usize, front_only: bool) -> &mut [Vec<f32>] {
        let e = &mut self.edges[edge];
        e.ring.front_only &= front_only;
        let ch = if e.ring.front_only { 2 } else { e.key.format.channels() };
        let buf = &mut self.scratch[..ch];
        for b in buf.iter_mut() {
            b[..frames].fill(0.);
        }
        buf
    }
    pub(crate) fn add(
        &mut self,
        edge: usize,
        dst: &mut [Vec<f32>],
        frames: usize,
        source_age: SignalAge,
        feeding: bool,
        heard: std::ops::Range<usize>,
    ) -> SignalAge {
        let e = &mut self.edges[edge];
        // Offline/reset must output silence during true preroll; the backing storage is
        // zeroed when allocated and invalidated in-place on explicit transport resets.
        // A new send has no earlier contribution. Passing it through now and
        // reading it again from the ring would play its first transient twice.
        let channels = if e.ring.front_only { 2 } else { e.key.format.channels() };
        let src = &self.scratch[..channels];
        let dst = &mut dst[..channels];
        if !heard.is_empty() {
            // As in DelayLine::process_around, monitor only the punched span
            // directly. Never feed live samples back into playback history.
            e.ring.add(e.delay, src, dst, 0..heard.start, e.warm_output);
            for (input, output) in src.iter().zip(&mut *dst) {
                for (y, x) in output[heard.clone()].iter_mut().zip(&input[heard.clone()]) {
                    *y += *x;
                }
            }
            e.ring.reset();
            e.ring.discard_input = true;
            e.warm_output = false;
            e.ring.add(e.delay, src, dst, heard.end..frames, false);
            return source_age.delayed(e.delay);
        }
        let (shifted, warmup) = e.ring.add(e.delay, src, dst, 0..frames, e.warm_output);
        e.warm_output &= e.ring.valid < e.delay;
        // While bypassed, keep the strip clock even on a silent block.
        if self.bypassed {
            return source_age;
        }
        match (shifted, warmup) {
            (true, false) => source_age.delayed(e.delay),
            (false, true) => source_age,
            (true, true) => SignalAge::Mixed,
            // A running route still has a clock during silent preroll.
            // A closed tap only contributes while its queued audio drains.
            (false, false) if feeding => source_age.delayed(e.delay),
            (false, false) => SignalAge::Empty,
        }
    }
    /// Flush only the outgoing histories of a track leaving live input monitoring.
    pub(crate) fn forget_track(&mut self, id: TrackId) {
        if let Some(&i) = self.tracks.get(&id) {
            let node = &self.nodes[i];
            for edge in &mut self.edges[node.first..node.end] {
                edge.ring.reset();
                edge.ring.discard_input = true;
            }
        }
    }

    /// A strip starts to play its frozen audio: what its routes hold is its live audio, from before
    /// the plugins' latency was gone. They start empty, to be filled again from the strip's own
    /// delay lines. Returns the longest wait of the routes after the fader, and of those before it
    /// (`pre_fader` says which sends are), within what the rings keep.
    pub(crate) fn rejoin_track(&mut self, id: TrackId, pre_fader: impl Fn(usize) -> bool) -> (usize, usize) {
        let (mut post, mut pre) = (0, 0);
        if let Some(&i) = self.tracks.get(&id) {
            let node = &self.nodes[i];
            for edge in &mut self.edges[node.first..node.end] {
                edge.ring.reset();
                let wanted = edge.delay.min(edge.ring.capacity - 1);
                if edge.key.slot > 0 && pre_fader(edge.key.slot - 1) {
                    pre = pre.max(wanted);
                } else {
                    post = post.max(wanted);
                }
            }
        }
        (post, pre)
    }

    pub(crate) fn reset(&mut self) {
        for e in &mut self.edges {
            e.warm_output = false;
            e.ring.reset();
        }
    }
    // Only infer a slot move for one unambiguous send on both sides.
    // Copies and parallel sends must never borrow another edge's history.
    fn sole_send(&self, key: &Key) -> Option<usize> {
        let node = &self.nodes[*self.tracks.get(&key.track)?];
        let mut matching = (node.first..node.end).filter(|&i| {
            let k = &self.edges[i].key;
            k.slot != 0 && k.dest == key.dest && k.format == key.format
        });
        let index = matching.next()?;
        matching.next().is_none().then_some(index)
    }

    pub(crate) fn inherit(&mut self, old: &mut Self) {
        if self.rate != old.rate {
            return;
        }
        for j in 0..self.edges.len() {
            let key = &self.edges[j].key;
            let source =
                old.histories.get(key).copied().or_else(|| if key.slot != 0 && self.sole_send(key) == Some(j) { old.sole_send(key) } else { None });
            if let Some(i) = source {
                self.edges[j].warm_output = old.edges[i].warm_output;
                self.edges[j].ring.inherit(&mut old.edges[i].ring);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{FLOAT_BUDGET, PreparedPathPdc, Ring};
    use soundcraft_model::{ChannelFormat, Route, SendSlot, Session, TrackKind};

    #[test]
    fn offline_join_timing_is_a_floor_not_a_limit() {
        let mut s = Session::default();
        let bus = s.add_bus("Return", ChannelFormat::Stereo);
        let slow = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let fast = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        for track in [slow, fast] {
            s.track_mut(track).unwrap().mixer.sends[0] = Some(SendSlot::new(Route::Bus(bus)));
        }
        let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
        s.track_mut(aux).unwrap().mixer.input = Route::Bus(bus);
        let mut full = PreparedPathPdc::prepare(&s, 64).unwrap();
        full.set_latency(slow, 240);
        full.set_latency(aux, 240);
        assert!(full.propagate(None) && full.solve(&s, 0, 0, 0));
        let timing = full.timing();
        assert_eq!((full.bus(bus), full.main), (Some(240), 480));

        s.track_mut(slow).unwrap().mixer.sends[0] = None;
        let mut stem = PreparedPathPdc::prepare(&s, 64).unwrap();
        stem.set_latency(slow, 240);
        stem.set_latency(aux, 240);
        assert!(stem.propagate(Some(&timing)) && stem.solve(&s, 0, 0, 0));
        assert_eq!((stem.bus(bus), stem.main), (Some(240), 480));
        assert!(stem.edge(slow, 1).is_none(), "the absent send is not restored");

        stem.set_latency(fast, 360);
        assert!(stem.propagate(Some(&timing)) && stem.solve(&s, 0, 0, 0));
        assert_eq!((stem.bus(bus), stem.main), (Some(360), 600));
    }

    #[test]
    fn extra_return_history_respects_the_plan_budget_and_delay_limit() {
        let mut s = Session::default();
        let bus = s.add_bus("Return", ChannelFormat::Stereo);
        for _ in 0..128 {
            let id = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
            let mixer = &mut s.track_mut(id).unwrap().mixer;
            mixer.output = Route::Bus(bus);
            for slot in &mut mixer.sends[..7] {
                *slot = Some(SendSlot::new(Route::Bus(bus)));
            }
        }
        let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
        s.track_mut(aux).unwrap().mixer.input = Route::Bus(bus);
        // At 2,050 channels, doubling every bus feed would leave no room
        // for Main and scratch. Moving two stereo outputs frees enough space.
        let mut retired = None;
        for expected in [2048, 4096] {
            let mut plan = PreparedPathPdc::prepare_reusing(&s, 64, retired).unwrap();
            let mut floats = plan.scratch.iter().map(Vec::len).sum::<usize>();
            for edge in &plan.edges {
                assert_eq!(edge.ring.capacity, if edge.dest == 0 { 2048 } else { expected });
                floats += edge.ring.pages.iter().map(Vec::len).sum::<usize>();
            }
            assert!(floats <= FLOAT_BUDGET);
            let late = s.tracks[2].id;
            plan.set_latency(late, 2047);
            assert!(plan.propagate(None) && plan.solve(&s, 0, 0, 0));
            plan.set_latency(late, 2048);
            assert!(plan.propagate(None) && !plan.solve(&s, 0, 0, 0));
            retired = Some(plan);
            for t in &mut s.tracks[..2] {
                t.mixer.output = Route::Main;
            }
        }
    }

    #[test]
    fn resized_history_keeps_wrapped_channels_and_monitor_resets() {
        for (from, to) in [(4096, 2048), (2048, 4096), (512, 2048), (2048, 512)] {
            let delay = from.min(to) - 1;
            for gap in [0, 64] {
                let n = from + 53;
                let input: Vec<Vec<f32>> = [1., -1.].map(|sign| (1..=n + gap).map(|i| sign * i as f32).collect()).into();
                let mut old = Ring::new(2, from);
                old.add(0, &input, &mut vec![vec![0.; n]; 2], 0..n, false);
                let mut resized = Ring::new(2, to);
                // Raise latency at adoption or after another undelayed block.
                resized.inherit(&mut old);
                if gap != 0 {
                    let next: Vec<_> = input.iter().map(|ch| ch[n..].to_vec()).collect();
                    resized.add(0, &next, &mut vec![vec![0.; gap]; 2], 0..gap, true);
                    let mut replacement = Ring::new(2, to);
                    replacement.inherit(&mut resized);
                    resized = replacement;
                }
                let mut out = vec![vec![0.; delay]; 2];
                resized.add(delay, &input, &mut out, 0..delay, true);
                for (actual, sent) in out.iter().zip(&input) {
                    assert_eq!(actual, &sent[n + gap - delay..]);
                }

                resized.reset();
                resized.discard_input = true;
                let mut restored = Ring::new(2, from);
                restored.inherit(&mut resized);
                let mut out = vec![vec![0.; delay]; 2];
                restored.add(delay, &input, &mut out, 0..delay, true);
                assert!(out.iter().flatten().all(|&x| x == 0.));
            }
        }
    }

    #[test]
    fn growing_a_send_cannot_expose_unavailable_or_recycled_history() {
        let mut old = Ring::new(1, 2048);
        let mut spare = Ring::new(1, 4096);
        let mut out = vec![vec![0.; 4096]];
        spare.add(0, &[vec![-1.; 4096]], &mut out, 0..4096, false);
        spare.reset();
        let input: Vec<_> = (1..=4096).map(|i| i as f32).collect();
        old.add(0, std::slice::from_ref(&input), &mut out, 0..4096, false);
        spare.inherit(&mut old);
        let delay = 2400;
        let mut heard = vec![vec![0.; delay]];
        spare.add(delay, &[vec![1.; delay]], &mut heard, 0..delay, false);
        let retained = 2048 - 1;
        let (missing, actual) = heard[0].split_at(delay - retained);
        assert!(missing.iter().all(|&x| x == 0.));
        assert_eq!(actual, &input[input.len() - retained..]);
    }

    #[test]
    fn older_history_goes_in_before_what_the_ring_holds_across_pages_and_wraps() {
        for (capacity, held, older) in [(8, 3, 4), (8, 3, 9), (2048, 1500, 400), (4096, 2047, 353), (4096, 1000, 3000)] {
            // The newest `held` frames of a signal that has run on and wrapped the ring.
            let signal: Vec<f32> = (1..=capacity * 2 + 77).map(|i| i as f32).collect();
            let mut ring = Ring::new(1, capacity);
            let mut sink = vec![vec![0.; signal.len()]];
            ring.add(0, std::slice::from_ref(&signal), &mut sink, 0..signal.len(), false);
            ring.valid = held;
            let end = signal.len();
            let take = older.min(capacity - 1 - held);
            ring.prepend(&[signal[end - held - older..end - held].to_vec()], older);
            assert_eq!(ring.valid, held + take);
            let delay = held + take;
            let mut out = vec![vec![0.; delay]];
            ring.add(delay, &[vec![0.; delay]], &mut out, 0..delay, false);
            assert_eq!(out[0], signal[end - delay..]);
        }
    }

    #[test]
    fn delayed_slices_keep_history_across_wraps_and_oversized_blocks() {
        for warm in [false, true] {
            let mut ring = Ring::new(1, 8);
            let mut history = Vec::new();
            for (frames, delay) in [(2, 7), (5, 3), (11, 7), (17, 0), (3, 7), (20, 6)] {
                let start = history.len();
                let input: Vec<_> = (start..start + frames).map(|i| (i + 1) as f32).collect();
                history.extend_from_slice(&input);
                let mut out = [vec![1.; frames]];
                let flags = ring.add(delay, &[input], &mut out, 0..frames, warm);
                assert_eq!(flags, (start + frames > delay, warm && start < delay));
                for (at, &sample) in (start..).zip(&out[0]) {
                    let expected = if at >= delay {
                        history[at - delay]
                    } else if warm {
                        history[at]
                    } else {
                        0.
                    };
                    assert_eq!(sample, 1. + expected);
                }
            }
        }
    }
}
