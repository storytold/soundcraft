//! Bounded path compensation for acyclic Aux/Folder graphs.
use super::routing::{acyclic_aux_depths, processing_order, structure_fingerprint};
use super::send_automation::SignalAge;
use super::{BusId, ChannelFormat, Route, Session, TrackId, TrackKind, is_aux, is_live};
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
    pre_fader: bool,
    dest: Route,
    format: ChannelFormat,
}

struct Ring {
    channels: Vec<Vec<f32>>,
    next: usize,
    valid: usize,
    discard_input: bool,
}
impl Ring {
    fn new(n: usize, capacity: usize) -> Self {
        Self { channels: vec![vec![0.; capacity]; n], next: 0, valid: 0, discard_input: false }
    }
    fn capacity(&self) -> usize {
        self.channels[0].len()
    }
    fn add(&mut self, offset: usize, src: &[Vec<f32>], dst: &mut [Vec<f32>], frames: usize, warmed_on_edit: bool) -> (bool, bool) {
        fn mix(out: &mut [f32], input: &[f32]) -> bool {
            let mut heard = false;
            for (y, &x) in out.iter_mut().zip(input) {
                *y += x;
                heard |= x != 0.;
            }
            heard
        }
        let capacity = self.capacity();
        // Read the delayed prefix before overwriting the ring. The rest comes
        // from this block, including the entire block for a zero-delay edge.
        let prefix = offset.min(frames);
        let cold = offset.saturating_sub(self.valid).min(prefix);
        let read = (self.next + capacity - offset + cold) % capacity;
        let tail = (prefix - cold).min(capacity - read);
        let next = (self.next + frames) % capacity;
        let saved = frames.min(capacity);
        let write = if frames >= capacity { next } else { self.next };
        let first = saved.min(capacity - write);
        let mut shifted = false;
        let mut direct_warmup = false;
        for ((ring, source), target) in self.channels.iter_mut().zip(src).zip(dst) {
            let input = &source[..frames];
            let output = &mut target[..frames];
            if warmed_on_edit && !self.discard_input {
                direct_warmup |= mix(&mut output[..cold], input);
            }
            shifted |= mix(&mut output[cold..cold + tail], &ring[read..]);
            shifted |= mix(&mut output[cold + tail..prefix], ring);
            shifted |= mix(&mut output[prefix..], input);
            let (a, b) = input[frames - saved..].split_at(first);
            ring[write..write + first].copy_from_slice(a);
            ring[..b.len()].copy_from_slice(b);
        }
        self.next = next;
        self.valid = (self.valid + frames).min(capacity - 1);
        if self.valid == capacity - 1 {
            self.discard_input = false;
        }
        (shifted, direct_warmup)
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
    ring: Ring,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Lineage {
    Empty,
    One(TrackId),
    Mixed,
}

impl Lineage {
    fn join(self, next: Self) -> Self {
        match (self, next) {
            (Self::Empty, x) | (x, Self::Empty) => x,
            (a, b) if a == b => a,
            _ => Self::Mixed,
        }
    }
}

struct Node {
    track: TrackId,
    input: Option<usize>,
    first: usize,
    end: usize,
    arrival: usize,
    intrinsic: usize,
}

/// A control-side prepared graph and its callback-owned histories. Not a serialized document.
pub struct PreparedPathPdc {
    key: usize,
    rate: u32,
    block: usize,
    buses: HashMap<BusId, usize>,
    arrivals: Vec<usize>,
    nodes: Vec<Node>,
    tracks: HashMap<TrackId, usize>,
    edge_indices: HashMap<(TrackId, usize), usize>,
    histories: HashMap<Key, usize>,
    edges: Vec<Edge>,
    scratch: Vec<Vec<f32>>,
    warmed_on_edit: bool,
    pub(crate) main: usize,
}

impl PreparedPathPdc {
    /// Shape key shared between playback's control and callback sides.
    pub fn session_key(s: &Session) -> (usize, u32) {
        (structure_fingerprint(s), s.sample_rate.hz())
    }

    pub(crate) fn warm_on_edit(&mut self) {
        self.warmed_on_edit = true;
    }

    /// Prepare graph indexes and reserve all sample storage outside the audio callback.
    pub fn prepare(s: &Session, block: usize) -> Option<Self> {
        if s.tracks.len() > MAX_NODES || s.busses.len() > MAX_NODES {
            return None;
        }
        let auxes: Vec<_> = s.tracks.iter().enumerate().filter(|(_, t)| is_aux(t)).map(|(i, _)| i).collect();
        // Refuse feedback before the forward pass. The depth below counts actual processed
        // Aux/Folder strips on a contribution, not zero-based Aux-to-Aux dependency depth.
        acyclic_aux_depths(s, &auxes)?;
        let buses: HashMap<_, _> = s.busses.iter().enumerate().map(|(i, b)| (b.id, i + 1)).collect();
        if buses.len() != s.busses.len() {
            return None;
        }
        let mut nodes = Vec::new();
        let mut edge_meta = Vec::new();
        let mut total_channels = 0usize;
        let mut max_channels = 0;
        let mut lineages = vec![Lineage::Empty; buses.len() + 1];
        let mut depth = vec![0u16; buses.len() + 1];
        let mut direct = vec![false; buses.len() + 1];
        for index in processing_order(s) {
            let t = s.tracks.get(index)?;
            if !is_live(t) {
                continue;
            }
            let input = if is_aux(t) { if let Route::Bus(bus) = t.mixer.input { Some(*buses.get(&bus)?) } else { None } } else { None };
            let lineage = if is_aux(t) { input.map_or(Lineage::Empty, |i| lineages[i]) } else { Lineage::One(t.id) };
            let hops = input.map_or(0, |i| depth[i]) + u16::from(is_aux(t));
            let first = edge_meta.len();
            let routes = std::iter::once((0, &t.mixer.output))
                .chain(t.mixer.sends.iter().enumerate().filter_map(|(i, slot)| slot.as_ref().map(|slot| (i + 1, &slot.target))));
            for (slot, dest) in routes {
                let (target, fmt) = match dest {
                    Route::Main if slot == 0 => (0, s.main_format()),
                    Route::Bus(id) => (*buses.get(id)?, s.bus(*id)?.format),
                    // Match route_strip_feeds: only bus sends and bus/main outputs contribute.
                    _ => continue,
                };
                // A folder's send can return alongside its own output even with one
                // source. Give the send a distinct lineage until the paths meet.
                let branch =
                    if slot != 0 && t.kind == TrackKind::Folder && matches!(lineage, Lineage::One(_)) { Lineage::One(t.id) } else { lineage };
                direct[target] |= slot == 0;
                lineages[target] = lineages[target].join(branch);
                if lineage != Lineage::Empty {
                    depth[target] = depth[target].max(hops);
                }
                let ch = fmt.channels();
                if ch == 0 || ch > super::MAX_CHANNELS {
                    return None;
                }
                total_channels = total_channels.checked_add(ch)?;
                max_channels = max_channels.max(ch);
                let pre_fader = slot != 0 && t.mixer.sends[slot - 1].as_ref().is_some_and(|s| s.pre_fader);
                edge_meta.push((Key { track: t.id, slot, pre_fader, dest: dest.clone(), format: fmt }, target, nodes.len(), ch));
            }
            nodes.push(Node { track: t.id, input, first, end: edge_meta.len(), arrival: 0, intrinsic: 0 });
        }
        // Keep a directly routed chain prepared even while its input is empty or
        // inactive. Moving the last source must not switch unrelated playing tracks
        // to cold strip delays. Send-only taps keep their existing pre/post clocks.
        let mut main_return = false;
        let mut return_inputs = vec![false; buses.len() + 1];
        for &i in &auxes {
            let m = &s.tracks[i].mixer;
            if matches!(m.output, Route::Main | Route::Bus(_))
                && let Route::Bus(id) = m.input
                && let Some(&input) = buses.get(&id)
            {
                return_inputs[input] = true;
                // Keep history on either side of wrapping a direct return in
                // another folder, or deleting the last source from its input.
                main_return |= !s.tracks[i].inactive && m.output == Route::Main && (direct[input] || lineages[input] == Lineage::Empty);
            }
        }
        let feeds_return = |route: &Route| matches!(route, Route::Bus(id) if buses.get(id).is_some_and(|&i| return_inputs[i]));
        let chain = auxes.iter().any(|&i| {
            let m = &s.tracks[i].mixer;
            feeds_return(&m.output)
                || (matches!(m.output, Route::Main | Route::Bus(_)) && m.sends.iter().flatten().any(|send| feeds_return(&send.target)))
        });
        if !chain && !main_return && !lineages.iter().zip(depth).any(|(lineage, hops)| *lineage == Lineage::Mixed && hops >= 2) {
            return None;
        }
        let block = block.clamp(16, 16_384);
        let budget = FLOAT_BUDGET.checked_sub(max_channels.checked_mul(block)?)?;
        // Reserve less per edge in wide sessions, within the same fixed memory budget.
        // Delays longer than this per-session capacity still use the existing fallback.
        let per_channel = budget.checked_div(total_channels)?.min(HISTORY);
        if per_channel < 2 {
            return None;
        }
        let capacity = 1usize << (usize::BITS - 1 - per_channel.leading_zeros());
        let tracks: HashMap<_, _> = nodes.iter().enumerate().map(|(i, n)| (n.track, i)).collect();
        if tracks.len() != nodes.len() {
            return None;
        }
        let edge_indices = edge_meta.iter().enumerate().map(|(i, (k, _, _, _))| ((k.track, k.slot), i)).collect();
        let histories = edge_meta.iter().enumerate().map(|(i, (k, _, _, _))| (k.clone(), i)).collect();
        let edges = edge_meta.into_iter().map(|(key, dest, src, ch)| Edge { key, dest, src, delay: 0, ring: Ring::new(ch, capacity) }).collect();
        Some(Self {
            key: structure_fingerprint(s),
            rate: s.sample_rate.hz(),
            block,
            tracks,
            edge_indices,
            histories,
            edges,
            nodes,
            buses,
            arrivals: vec![0; s.busses.len() + 1],

            scratch: vec![vec![0.; block]; max_channels],
            warmed_on_edit: false,
            main: 0,
        })
    }

    pub(crate) fn matches(&self, key: usize, rate: u32, block: usize) -> bool {
        self.key == key && self.rate == rate && self.block == block
    }
    pub(crate) fn set_latency(&mut self, id: TrackId, latency: usize) {
        if let Some(&i) = self.tracks.get(&id) {
            self.nodes[i].intrinsic = latency;
        }
    }

    /// Fixed-size propagation of measured insert latencies through the prepared graph.
    pub(crate) fn solve(&mut self) -> bool {
        self.arrivals.fill(0);
        for n in &mut self.nodes {
            let start = n.input.map_or(0, |i| self.arrivals[i]);
            let Some(end) = start.checked_add(n.intrinsic) else { return false };
            n.arrival = end;
            for e in &self.edges[n.first..n.end] {
                self.arrivals[e.dest] = self.arrivals[e.dest].max(end);
            }
        }
        for e in &mut self.edges {
            e.delay = self.arrivals[e.dest] - self.nodes[e.src].arrival;
            if e.delay >= e.ring.capacity() {
                return false;
            }
        }
        // Being explicit about the cap also bounds offline flush past requested range.
        let main = self.arrivals[0];
        if main > super::strip::MAX_LATENCY || self.arrivals.iter().any(|&n| n > super::strip::MAX_LATENCY) {
            return false;
        }
        self.main = main;
        true
    }

    pub(crate) fn bus(&self, id: BusId) -> Option<usize> {
        self.buses.get(&id).map(|&i| self.arrivals[i])
    }
    pub(crate) fn edge(&self, id: TrackId, slot: usize) -> Option<usize> {
        self.edge_indices.get(&(id, slot)).copied()
    }
    pub(crate) fn scratch(&mut self, edge: usize, frames: usize) -> &mut [Vec<f32>] {
        let ch = self.edges[edge].key.format.channels();
        let buf = &mut self.scratch[..ch];
        for b in buf.iter_mut() {
            b[..frames].fill(0.);
        }
        buf
    }
    pub(crate) fn add(&mut self, edge: usize, dst: &mut [Vec<f32>], frames: usize, source_age: SignalAge) -> SignalAge {
        let e = &mut self.edges[edge];
        // Offline/reset must output silence during true preroll; the backing storage is
        // zeroed when allocated and invalidated in-place on explicit transport resets.
        // A new send has no earlier contribution. Passing it through now and
        // reading it again from the ring would play its first transient twice.
        let direct = self.warmed_on_edit && e.key.slot == 0;
        let (shifted, warmup) = e.ring.add(e.delay, &self.scratch, dst, frames, direct);
        match (shifted, warmup) {
            (true, false) => source_age.delayed(e.delay),
            (false, true) => source_age,
            (true, true) => SignalAge::Mixed,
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

    pub(crate) fn reset(&mut self) {
        self.warmed_on_edit = false;
        for e in &mut self.edges {
            e.ring.reset();
        }
    }
    // Only infer a slot move for one unambiguous send on both sides.
    // Copies and parallel sends must never borrow another edge's history.
    fn sole_send(&self, key: &Key) -> Option<usize> {
        let node = &self.nodes[*self.tracks.get(&key.track)?];
        let mut matching = (node.first..node.end).filter(|&i| {
            let k = &self.edges[i].key;
            k.slot != 0 && k.pre_fader == key.pre_fader && k.dest == key.dest && k.format == key.format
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
            if let Some(i) = source
                && self.edges[j].ring.capacity() == old.edges[i].ring.capacity()
            {
                std::mem::swap(&mut self.edges[j].ring, &mut old.edges[i].ring);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Ring;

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
                let flags = ring.add(delay, &[input], &mut out, frames, warm);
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
