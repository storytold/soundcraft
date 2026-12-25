use super::key_input::{bus_reads, bus_writes, key_of, keyed, reads_busses};
use super::{AutoParam, BusId, Range, Route, Session, Track, TrackId, TrackKind, send_automation};
use crate::automation::{Level, ever_opens, trim_level, volume_level};
use soundcraft_model::SendSlot;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// Hash of everything `sync`/`processing_order` depend on (tracks, kinds, routing, plugins, sends).
/// Whether a track takes a bus as its input: only aux and folder tracks read one in the mix (see
/// `strip::process_strip`), whatever input another kind is given.
pub fn reads_bus(t: &Track) -> bool {
    matches!(t.kind, TrackKind::Aux | TrackKind::Folder)
}

pub(crate) fn structure_fingerprint(s: &Session) -> usize {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for t in &s.tracks {
        t.id.hash(&mut h);
        t.kind.hash(&mut h);
        t.format.hash(&mut h);
        t.inactive.hash(&mut h);
        t.mixer.inserts.len().hash(&mut h);
        t.mixer.input.hash(&mut h);
        t.mixer.output.hash(&mut h);
        for i in &t.mixer.inserts {
            i.as_ref().map(|x| (x.plugin.as_str(), x.key)).hash(&mut h);
            // The impulse response an insert plays, and which decoded audio that is.
            let response = i.as_ref().and_then(|x| x.sample);
            response.hash(&mut h);
            response.and_then(|id| s.pool.get(id)).map(|a| Arc::as_ptr(a) as usize).hash(&mut h);
        }
        // By slot: each send has its own delay line.
        for snd in &t.mixer.sends {
            snd.as_ref().map(|x| &x.target).hash(&mut h);
        }
        t.instrument.as_ref().map(|x| x.plugin.as_str()).hash(&mut h);
        let sample = t.instrument.as_ref().and_then(|x| x.sample);
        sample.hash(&mut h);
        // Which decoded audio it is, so new audio under the same id (another session) re-syncs.
        sample.and_then(|id| s.pool.get(id)).map(|a| Arc::as_ptr(a) as usize).hash(&mut h);
    }
    for b in &s.busses {
        b.id.hash(&mut h);
        b.format.hash(&mut h);
    }
    s.main_format().hash(&mut h);
    h.finish() as usize
}

/// The tracks that read no bus first, then the ones that do (auxes, folders and keyed tracks),
/// ordered so bus producers come before consumers.
pub(crate) fn processing_order(s: &Session) -> Vec<usize> {
    let (mut readers, mut order): (Vec<usize>, Vec<usize>) = (0..s.tracks.len()).partition(|&i| s.tracks.get(i).is_some_and(reads_busses));
    if let Some(depths) = acyclic_reader_depths(s, &readers) {
        // Stable sorting preserves session order among readers at the same longest-path depth.
        readers.sort_by_key(|&i| depths.get(i).copied().unwrap_or(0));
    } else if s.tracks.iter().any(keyed) {
        // Whatever a feedback delay feeds plays after it, and a key is heard in the block it is
        // for; only the strips inside the loop keep the session's order.
        let ranks = loop_ranks(s, &readers);
        readers.sort_by_key(|&i| ranks.get(i).copied().unwrap_or(0));
    } else {
        // A cycle keeps the existing bounded ordering for the entire graph, including any
        // independent acyclic branches. Feedback does not have a finite longest-path depth.
        let depths = bounded_reader_depths(s);
        readers.sort_by_key(|&i| depths.get(i).copied().unwrap_or(0));
    }
    order.extend(readers);
    order
}

/// Exact hop depths of the tracks that read busses when their whole graph is acyclic. Bus joins retain only
/// producer counts and consumers, avoiding a producer-by-consumer adjacency matrix.
fn acyclic_reader_depths(s: &Session, readers: &[usize]) -> Option<Vec<usize>> {
    #[derive(Default)]
    struct BusDependencies {
        remaining: usize,
        depth: usize,
        last_producer: Option<usize>,
        last_processed: Option<usize>,
        consumers: Vec<usize>,
    }
    let mut busses = HashMap::<BusId, BusDependencies>::new();
    for &i in readers {
        for bus in bus_writes(s.tracks.get(i)?) {
            let dependency = busses.entry(bus).or_default();
            // Output and multiple sends from this producer may name the same bus.
            if dependency.last_producer != Some(i) {
                dependency.last_producer = Some(i);
                dependency.remaining = dependency.remaining.checked_add(1)?;
            }
        }
    }
    let mut depths = vec![0usize; s.tracks.len()];
    // Busses each reader still waits for: its input and its key inputs.
    let mut waits = vec![0usize; s.tracks.len()];
    let mut ready = Vec::with_capacity(readers.len());
    for &i in readers {
        for bus in bus_reads(s.tracks.get(i)?) {
            let dependency = busses.entry(bus).or_default();
            // Two inserts may listen to one bus.
            if dependency.remaining > 0 && dependency.consumers.last() != Some(&i) {
                dependency.consumers.push(i);
                *waits.get_mut(i)? = waits.get(i)?.checked_add(1)?;
            }
        }
        if *waits.get(i)? == 0 {
            ready.push(i);
        }
    }
    let mut processed = 0usize;
    while let Some(&i) = ready.get(processed) {
        processed = processed.checked_add(1)?;
        let next_depth = depths.get(i)?.checked_add(1)?;
        for bus in bus_writes(s.tracks.get(i)?) {
            let dependency = busses.get_mut(&bus)?;
            if dependency.last_processed == Some(i) {
                continue;
            }
            dependency.last_processed = Some(i);
            dependency.depth = dependency.depth.max(next_depth);
            dependency.remaining = dependency.remaining.checked_sub(1)?;
            if dependency.remaining == 0 {
                for &consumer in &dependency.consumers {
                    let depth = depths.get_mut(consumer)?;
                    *depth = (*depth).max(dependency.depth);
                    let wait = waits.get_mut(consumer)?;
                    *wait = wait.checked_sub(1)?;
                    if *wait == 0 {
                        ready.push(consumer);
                    }
                }
            }
        }
    }
    (processed == readers.len()).then_some(depths)
}

/// Hop cap for the bounded depth used when the graph has a cycle.
const MAX_BOUNDED_DEPTH: usize = 8;

/// Ranks the tracks that read busses so that a producer never ranks above its consumer: strips on
/// one feedback loop share a rank, everything else follows the routing (the strongly connected
/// components in topological order, by two depth-first passes). Linear in the routing.
fn loop_ranks(s: &Session, readers: &[usize]) -> Vec<usize> {
    // The nodes are the tracks, then the busses.
    let mut nodes = HashMap::<BusId, usize>::new();
    let mut links: Vec<(usize, usize)> = Vec::new();
    for (i, t) in readers.iter().filter_map(|&i| Some((i, s.tracks.get(i)?))) {
        let mut node = |b: BusId| {
            let next = s.tracks.len().saturating_add(nodes.len());
            *nodes.entry(b).or_insert(next)
        };
        links.extend(bus_writes(t).map(|b| (i, node(b))));
        links.extend(bus_reads(t).map(|b| (node(b), i)));
    }
    let count = s.tracks.len().saturating_add(nodes.len());
    let mut feeds = vec![Vec::new(); count];
    let mut fed_by = vec![Vec::new(); count];
    for (from, to) in links {
        if let (Some(f), Some(b)) = (feeds.get_mut(from), fed_by.get_mut(to)) {
            f.push(to);
            b.push(from);
        }
    }
    // The first visit of a node.
    let enter = |seen: &mut Vec<bool>, n: usize| seen.get_mut(n).is_some_and(|x| !std::mem::replace(x, true));
    let mut seen = vec![false; count];
    let mut finished = Vec::with_capacity(count);
    for &root in readers {
        if !enter(&mut seen, root) {
            continue;
        }
        let mut path = vec![(root, 0usize)];
        while let Some((n, edge)) = path.last_mut() {
            match feeds.get(*n).and_then(|f| f.get(*edge)) {
                Some(&to) => {
                    *edge = edge.saturating_add(1);
                    if enter(&mut seen, to) {
                        path.push((to, 0));
                    }
                }
                None => {
                    finished.push(*n);
                    path.pop();
                }
            }
        }
    }
    let mut ranks = vec![0usize; count];
    let mut seen = vec![false; count];
    for (rank, &root) in finished.iter().rev().enumerate() {
        let mut todo = if enter(&mut seen, root) { vec![root] } else { continue };
        while let Some(n) = todo.pop() {
            if let Some(r) = ranks.get_mut(n) {
                *r = rank;
            }
            todo.extend(fed_by.get(n).into_iter().flatten().copied().filter(|&m| enter(&mut seen, m)));
        }
    }
    ranks
}

/// For each track, the bounded depth used for a cyclic graph: the length of the longest chain of
/// bus-reading feeders into it (through a bus it reads and the feeder's output or a send
/// writes), capped at [`MAX_BOUNDED_DEPTH`] hops. One pass per hop over the tracks and their bus
/// writes, so the cost is linear in the routing, not a fresh feeder search per track per
/// sort comparison.
fn bounded_reader_depths(s: &Session) -> Vec<usize> {
    // Tracks with a feeder chain of the current length ending at them (length 0: every reader).
    let mut reached: Vec<bool> = s.tracks.iter().map(reads_busses).collect();
    let mut depths = vec![0usize; s.tracks.len()];
    let mut fed = std::collections::HashSet::<BusId>::new();
    for hop in 1..=MAX_BOUNDED_DEPTH {
        fed.clear();
        for (t, _) in s.tracks.iter().zip(&reached).filter(|(t, r)| **r && reads_busses(t)) {
            fed.extend(bus_writes(t));
        }
        let mut any = false;
        for ((t, r), d) in s.tracks.iter().zip(reached.iter_mut()).zip(depths.iter_mut()) {
            *r = bus_reads(t).any(|b| fed.contains(&b));
            if *r {
                *d = hop;
                any = true;
            }
        }
        if !any {
            break;
        }
    }
    depths
}

/// The tracks whose sound reaches `to` (the main mix or a bus) over `range` by their output or a send,
/// straight, through auxes and folders, or as the key of a track that does. `muted` tells which tracks are silent after their fader. A
/// fader or send that automation mutes or turns down only for a part of the range counts as heard.
pub(crate) fn tracks_heard_in(s: &Session, to: Route, range: Range, muted: impl Fn(&Track) -> bool) -> HashSet<TrackId> {
    let mut heard: HashSet<TrackId> = HashSet::new();
    if to == Route::Main {
        let masters = || s.tracks.iter().filter(|t| t.kind == TrackKind::Master && !t.inactive);
        // The whole mix goes through each of them.
        if !masters().all(|t| ever_opens(&[volume_level(t)], range)) {
            return heard;
        }
        heard.extend(masters().map(|t| t.id));
    }
    let mut routes = vec![to];
    loop {
        let before = heard.len();
        for t in s.tracks.iter().filter(|t| !t.inactive && !matches!(t.kind, TrackKind::Master | TrackKind::Vca | TrackKind::BasicFolder)) {
            if heard.contains(&t.id) {
                continue;
            }
            let muted = muted(t) || !fader_opens(s, t, range);
            let sent =
                |(slot, send): (usize, &SendSlot)| routes.contains(&send.target) && (!muted || send.pre_fader) && send_opens(s, t, slot, send, range);
            if (!muted && routes.contains(&t.mixer.output)) || t.mixer.sends.iter().enumerate().filter_map(|(i, x)| Some((i, x.as_ref()?))).any(sent)
            {
                heard.insert(t.id);
                if reads_bus(t) && matches!(t.mixer.input, Route::Bus(_)) {
                    routes.push(t.mixer.input.clone());
                }
                // What an insert's key input listens to shapes the sound of the track.
                let inserts = t.mixer.inserts.iter().flatten().filter(|i| i.active && !i.bypass);
                routes.extend(inserts.filter_map(key_of).map(Route::Bus));
            }
        }
        if heard.len() == before {
            return heard;
        }
    }
}

/// Whether send `slot` of `t` plays anywhere in `range`: it goes to a bus, and neither its mute nor its level keeps it
/// silent all through. Its mute automation counts only where the mixer reads it.
fn send_opens(s: &Session, t: &Track, slot: usize, send: &SendSlot, range: Range) -> bool {
    let Route::Bus(bus) = &send.target else { return false };
    let ordinary = !t.format.is_ambisonic() && !s.busses.iter().any(|b| b.id == *bus && b.format.is_ambisonic());
    if send.mute && (!ordinary || send_automation::Reader::for_send(t, AutoParam::SendMute, slot, 0).is_none()) {
        return false;
    }
    let lane = u8::try_from(slot).ok().and_then(|i| t.lane(&AutoParam::SendLevel(i)));
    let level = lane
        .filter(|l| t.mixer.automation_mode.reads() && !l.points.is_empty())
        .map_or(Level::Fixed(send.level_db), |l| Level::Lane(l, send.level_db));
    ever_opens(&[level], range)
}

/// The VCA Master `t` is a member of. An inactive one counts for nothing.
pub(crate) fn active_vca<'a>(s: &'a Session, t: &Track) -> Option<&'a Track> {
    let id = t.mixer.vca?;
    s.tracks.iter().find(|v| v.id.0 == id && v.kind == TrackKind::Vca && !v.inactive)
}

/// Whether the fader of `t`, with its trim automation and its VCA master, is above silence anywhere in `range`.
fn fader_opens(s: &Session, t: &Track, range: Range) -> bool {
    ever_opens(&[volume_level(t), trim_level(t), active_vca(s, t).map_or(Level::Fixed(0.0), volume_level)], range)
}

/// Implicit solo: an aux is not muted when a soloed track feeds its input bus.
/// The bus is looked at first: finding the VCA of a track goes through the whole session.
pub(crate) fn receives_solo(s: &Session, t: &Track) -> bool {
    matches!(t.mixer.input, Route::Bus(_)) && s.tracks.iter().any(|o| feeds(o, t) && solo_source(s, o))
}

/// `from` plays into `to`'s input bus, by its output or a send.
fn feeds(from: &Track, to: &Track) -> bool {
    let Route::Bus(b) = &to.mixer.input else { return false };
    from.mixer.output == Route::Bus(*b) || from.mixer.sends.iter().flatten().any(|sn| sn.target == Route::Bus(*b))
}

/// A track's own solo, or the solo of the active VCA master it belongs to: soloing a VCA solos its members.
fn soloed(s: &Session, t: &Track) -> bool {
    t.mixer.solo || active_vca(s, t).is_some_and(|v| v.mixer.solo)
}

/// `t` makes the solo: it plays and is soloed, by itself or through its VCA. A VCA and a basic
/// folder pass no audio, so neither is a source, whatever a session file says.
fn solo_source(s: &Session, t: &Track) -> bool {
    !t.inactive && !matches!(t.kind, TrackKind::Vca | TrackKind::BasicFolder) && soloed(s, t)
}

/// The solo is on: a track makes it ([`solo_source`]). A soloed VCA with no members solos nothing.
pub(crate) fn any_solo(s: &Session) -> bool {
    s.tracks.iter().any(|t| solo_source(s, t))
}

/// The solo is on, and `t` is neither soloed, Solo Safe nor fed by a soloed track. A VCA passes no audio, so
/// the solo never mutes it: its fader still drives the members that sound. A folder may still be heard for
/// what is in it ([`solo_muted_tracks`]).
fn muted_by_itself(s: &Session, t: &Track, any_solo: bool) -> bool {
    any_solo && t.kind != TrackKind::Vca && !t.mixer.solo_safe && !soloed(s, t) && !receives_solo(s, t)
}

/// Whether the solo mutes each track, in session order, into `muted`. A folder is heard when anything that
/// plays into it is: the return of a soloed track, a Solo Safe track or another folder that is heard. So a
/// return or a soloed track doesn't go silent when it is put in a folder.
pub(crate) fn solo_muted_tracks(s: &Session, muted: &mut Vec<bool>) {
    let any_solo = any_solo(s);
    muted.clear();
    muted.extend(s.tracks.iter().map(|t| muted_by_itself(s, t, any_solo)));
    // Each pass reaches one folder further out, and one that opens nothing is the last.
    let mut opened = any_solo;
    while opened {
        opened = false;
        for (i, t) in s.tracks.iter().enumerate().filter(|(_, t)| t.kind == TrackKind::Folder) {
            let is_muted = |i: usize| muted.get(i).copied().unwrap_or(false);
            if is_muted(i) && s.tracks.iter().enumerate().any(|(j, o)| !o.inactive && o.kind != TrackKind::Vca && !is_muted(j) && feeds(o, t)) {
                if let Some(m) = muted.get_mut(i) {
                    *m = false;
                }
                opened = true;
            }
        }
    }
}

/// The solo mutes `t` ([`solo_muted_tracks`]), for displays such as the implied-mute shade of a track's Mute key.
pub fn solo_mutes(s: &Session, t: &Track) -> bool {
    muted_with_feeders(s, t, any_solo(s), &mut Vec::new())
}

/// [`solo_mutes`], following only what plays into a folder. `seen` holds the folders on the way, so busses in a loop end.
fn muted_with_feeders(s: &Session, t: &Track, any_solo: bool, seen: &mut Vec<TrackId>) -> bool {
    if !muted_by_itself(s, t, any_solo) {
        return false;
    }
    if t.kind != TrackKind::Folder || seen.contains(&t.id) {
        return true;
    }
    seen.push(t.id);
    !s.tracks.iter().any(|o| !o.inactive && o.kind != TrackKind::Vca && feeds(o, t) && !muted_with_feeders(s, o, any_solo, seen))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod processing_order_tests {
    use super::*;
    use soundcraft_model::ChannelFormat;
    use soundcraft_model::SendSlot;

    #[test]
    fn acyclic_bus_joins_use_longest_depth_and_keep_session_order_for_ties() {
        let mut s = Session::default();
        s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let consumer = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
        let first_root = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
        let second_root = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
        let middle = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, None);
        let first_bus = s.add_bus("First", ChannelFormat::Stereo);
        let join = s.add_bus("Join", ChannelFormat::Stereo);
        s.track_mut(consumer).unwrap().mixer.input = Route::Bus(join);
        let root = s.track_mut(first_root).unwrap();
        root.mixer.output = Route::Main;
        root.mixer.sends[0] = Some(SendSlot::new(Route::Bus(first_bus)));
        let root = s.track_mut(second_root).unwrap();
        root.mixer.output = Route::Bus(join);
        root.mixer.sends[0] = Some(SendSlot::new(Route::Bus(join)));
        root.mixer.sends[1] = Some(SendSlot::new(Route::Bus(join)));
        let folder = s.track_mut(middle).unwrap();
        folder.mixer.input = Route::Bus(first_bus);
        folder.mixer.output = Route::Bus(join);
        folder.mixer.sends[0] = Some(SendSlot::new(Route::Bus(join)));

        assert_eq!(processing_order(&s), vec![0, 2, 3, 4, 1]);
    }

    #[test]
    fn a_cycle_preserves_bounded_order_for_the_whole_graph() {
        let mut s = Session::default();
        let busses: Vec<_> = (0..10).map(|i| s.add_bus(&format!("Chain {i}"), ChannelFormat::Stereo)).collect();
        let tracks: Vec<_> = (0..10).map(|_| s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None)).collect();
        for (i, id) in tracks.iter().enumerate() {
            let track = s.track_mut(*id).unwrap();
            track.mixer.input = Route::Bus(busses[i]);
            track.mixer.output = if i == 0 { Route::Main } else { Route::Bus(busses[i - 1]) };
        }
        assert_eq!(processing_order(&s), vec![9, 8, 7, 6, 5, 4, 3, 2, 1, 0]);
        let cycle_bus = s.add_bus("Feedback", ChannelFormat::Stereo);
        let cycle = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
        let track = s.track_mut(cycle).unwrap();
        track.mixer.input = Route::Bus(cycle_bus);
        track.mixer.output = Route::Bus(cycle_bus);

        // Both deepest independent returns tie with the cycle at the legacy eight-hop cap.
        assert_eq!(processing_order(&s), vec![9, 8, 7, 6, 5, 4, 3, 2, 0, 1, 10]);
    }

    /// The per-track feeder search `bounded_aux_depths` replaced, kept as its reference.
    fn reference_depth(s: &Session, i: usize) -> usize {
        let mut d = 0;
        let mut cur = vec![i];
        for _ in 0..MAX_BOUNDED_DEPTH {
            let inputs: Vec<&Route> = cur.iter().filter_map(|&k| s.tracks.get(k)).map(|t| &t.mixer.input).collect();
            let feeders: Vec<usize> = s
                .tracks
                .iter()
                .enumerate()
                .filter(|(_, t)| matches!(t.kind, TrackKind::Aux | TrackKind::Folder))
                .filter(|(_, t)| {
                    inputs
                        .iter()
                        .any(|r| matches!(r, Route::Bus(_)) && (&&t.mixer.output == r || t.mixer.sends.iter().flatten().any(|sn| &&sn.target == r)))
                })
                .map(|(i, _)| i)
                .collect();
            if feeders.is_empty() {
                break;
            }
            d += 1;
            cur = feeders;
        }
        d
    }

    #[test]
    fn bounded_depths_match_the_per_track_feeder_search() {
        // A small pseudo-random graph of auxes, folders and audio tracks with cycles, joins,
        // sends and unrouted inputs.
        let mut s = Session::default();
        let busses: Vec<_> = (0..6).map(|i| s.add_bus(&format!("B{i}"), ChannelFormat::Stereo)).collect();
        let mut x = 12345u32;
        let mut next = |m: usize| {
            x = x.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (x >> 16) as usize % m
        };
        for i in 0..30 {
            let kind = [TrackKind::Aux, TrackKind::Folder, TrackKind::Audio][next(3)];
            let id = s.add_track(kind, ChannelFormat::Stereo, None);
            let pick = |n: usize| if n < busses.len() { Route::Bus(busses[n]) } else { Route::Main };
            let (input, output, send) = (pick(next(8)), pick(next(8)), pick(next(8)));
            let t = s.track_mut(id).unwrap();
            t.mixer.input = input;
            t.mixer.output = output;
            if i % 2 == 0 {
                t.mixer.sends[0] = Some(SendSlot::new(send));
            }
        }
        let depths = bounded_reader_depths(&s);
        for (i, (t, depth)) in s.tracks.iter().zip(&depths).enumerate() {
            if matches!(t.kind, TrackKind::Aux | TrackKind::Folder) {
                assert_eq!(*depth, reference_depth(&s, i), "track {i}");
            }
        }
        assert!(depths.contains(&MAX_BOUNDED_DEPTH));
    }

    #[test]
    fn a_large_cyclic_graph_orders_quickly() {
        // Thousands of auxes all reading and writing one bus: every aux feeds every other.
        let mut s = Session::default();
        let bus = s.add_bus("Loop", ChannelFormat::Stereo);
        for _ in 0..3000 {
            let id = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
            let t = s.track_mut(id).unwrap();
            t.mixer.input = Route::Bus(bus);
            t.mixer.output = Route::Bus(bus);
            t.mixer.sends[0] = Some(SendSlot::new(Route::Bus(bus)));
        }
        let start = std::time::Instant::now();
        let order = processing_order(&s);
        assert!(start.elapsed() < std::time::Duration::from_secs(5), "{:?}", start.elapsed());
        assert_eq!(order, (0..3000).collect::<Vec<_>>());
    }
}
