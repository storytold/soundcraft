use super::{AutoParam, BusId, Range, Route, Session, Track, TrackId, TrackKind, send_automation, strip};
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

/// The channel, counted from zero, at which the hardware input `name` starts: 2 for "In 3" and "In 3-4". `None` for a
/// name with no number, such as a MIDI input's.
pub(crate) fn input_channel(name: &str) -> Option<usize> {
    name.trim_start_matches("In ").split(['-', ' ']).next()?.parse::<usize>().ok().map(|n| n.saturating_sub(1))
}

/// Whether `name` is the name of an audio input of the device and nothing else: "In 3" or "In 3-4" (the "In " may be
/// left out, and a script may put spaces around the numbers, which `input_channel` reads past). A number with other
/// text after it, such as "3 mic", is no audio input.
fn is_audio_input_name(name: &str) -> bool {
    let digits = |s: &str| !s.trim().is_empty() && s.trim().bytes().all(|b| b.is_ascii_digit());
    let numbers = name.strip_prefix("In ").unwrap_or(name);
    let (first, last) = numbers.split_once('-').map_or((numbers, None), |(first, last)| (first, Some(last)));
    digits(first) && last.is_none_or(digits)
}

/// Whether a track plays a hardware input of the audio device at all times, without a monitor or record button: an
/// aux or folder track that has one as its input. A name that isn't one of the device's inputs plays nothing.
pub fn plays_live_input(t: &Track) -> bool {
    reads_bus(t) && !t.inactive && matches!(&t.mixer.input, Route::Hardware(name) if is_audio_input_name(name) && input_channel(name).is_some())
}

/// Whether a track is heard with its audio input while the transport is stopped. Record-enable alone does not do that
/// (#42): only the input-monitor switch, or Options > Monitor Input on Record-Enabled Tracks. An aux or folder on a
/// hardware input plays it all the time.
pub fn hears_audio_input(s: &Session) -> bool {
    let armed_heard = crate::monitors_armed_input(s);
    s.tracks.iter().any(|t| t.mixer.input_monitor || (t.mixer.record_arm && armed_heard) || plays_live_input(t)) || uses_hardware(s)
}

/// The hardware inserts ([`soundcraft_dsp::plugins::relay`]) of `s` that go somewhere and are in the signal path: track,
/// slot, how wide the track is there and which channels of the audio device it uses.
pub fn hardware_inserts(s: &Session) -> impl Iterator<Item = (soundcraft_model::TrackId, usize, usize, soundcraft_dsp::plugins::relay::Route)> + '_ {
    let main = crate::main_channels(s);
    s.tracks.iter().filter(|t| !t.inactive).flat_map(move |t| {
        t.mixer.inserts.iter().enumerate().filter_map(move |(i, ins)| {
            let ins = ins.as_ref().filter(|ins| ins.plugin == soundcraft_dsp::plugins::relay::ID && ins.active && !ins.bypass)?;
            let route = soundcraft_dsp::plugins::relay::Route::of(|id| ins.params.get(id).copied());
            (route.send.is_some() || route.ret.is_some()).then(|| (t.id, i, crate::strip::strip_channels(t, main), route))
        })
    })
}

/// Whether a hardware insert of `s` is in use: the audio device's inputs are then read all the time, also while stopped,
/// and a render faster than real time can't have what comes back.
pub fn uses_hardware(s: &Session) -> bool {
    hardware_inserts(s).next().is_some()
}

/// How many input channels of the audio device `s` listens to: its tracks' hardware inputs and what comes back to its
/// hardware inserts.
pub fn device_inputs_needed(s: &Session) -> usize {
    let tracks = s.tracks.iter().filter(|t| !t.kind.is_midi() && !t.inactive).filter_map(|t| match &t.mixer.input {
        Route::Hardware(name) => input_channel(name).map(|first| first.saturating_add(t.channels())),
        _ => None,
    });
    let inserts = hardware_inserts(s).map(|(_, _, ch, route)| route.needs(ch).1);
    tracks.chain(inserts).max().unwrap_or(0)
}

/// How many output channels of the audio device `s` plays on: the main mix, its output paths and its hardware inserts.
pub fn device_outputs_needed(s: &Session) -> usize {
    let paths = s.outputs.iter().map(|p| usize::from(p.first_channel).saturating_add(p.format.channels()));
    let inserts = hardware_inserts(s).map(|(_, _, ch, route)| route.needs(ch).0);
    paths.chain(inserts).fold(crate::main_channels(s), usize::max).min(crate::MAX_HARDWARE_CHANNELS)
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
            i.as_ref().map(|x| x.plugin.as_str()).hash(&mut h);
            i.as_ref().and_then(crate::key::key_source).hash(&mut h);
            // The impulse response an insert plays, and which decoded audio that is.
            let response = i.as_ref().and_then(|x| x.sample);
            response.hash(&mut h);
            response.and_then(|id| s.pool.get(id)).map(|a| Arc::as_ptr(a) as usize).hash(&mut h);
        }
        for snd in t.mixer.sends.iter().flatten() {
            snd.target.hash(&mut h);
        }
        t.instrument.as_ref().map(|x| x.plugin.as_str()).hash(&mut h);
        let sample = t.instrument.as_ref().and_then(|x| x.sample);
        sample.hash(&mut h);
        // Which decoded audio it is, so new audio under the same id (another session) re-syncs.
        sample.and_then(|id| s.pool.get(id)).map(|a| Arc::as_ptr(a) as usize).hash(&mut h);
        for sample in t.instrument.iter().flat_map(crate::pads::pad_sources) {
            sample.hash(&mut h);
            s.pool.get(sample).map(|a| Arc::as_ptr(a) as usize).hash(&mut h);
        }
        t.instrument.as_ref().filter(|i| crate::pads::has_pads(i)).and_then(|i| i.state.as_deref()).hash(&mut h);
    }
    for b in &s.busses {
        b.id.hash(&mut h);
        b.format.hash(&mut h);
    }
    s.main_format().hash(&mut h);
    h.finish() as usize
}

/// Audio/instrument tracks first, then auxes ordered so bus producers come before consumers.
pub(crate) fn processing_order(s: &Session) -> Vec<usize> {
    let late = crate::key::late_tracks(s);
    let mut order: Vec<usize> =
        (0..s.tracks.len()).filter(|&i| s.tracks.get(i).is_some_and(|t| !reads_bus(t)) && !late.get(i).is_some_and(|l| *l)).collect();
    let mut auxes = second_phase(s, &late);
    if let Some(depths) = acyclic_aux_depths(s, &auxes) {
        // Stable sorting preserves session order among auxes at the same longest-path depth.
        auxes.sort_by_key(|&i| depths.get(i).copied().unwrap_or(0));
    } else {
        // A cycle keeps the existing bounded ordering for the entire graph, including any
        // independent acyclic branches. Feedback does not have a finite longest-path depth.
        let depths = bounded_aux_depths(s);
        auxes.sort_by_key(|&i| depths.get(i).copied().unwrap_or(0));
    }
    order.extend(auxes);
    order
}

/// The auxes and folders, and the tracks rendered among them.
fn second_phase(s: &Session, late: &[bool]) -> Vec<usize> {
    s.tracks.iter().enumerate().filter(|(i, t)| reads_bus(t) || late.get(*i).is_some_and(|l| *l)).map(|(i, _)| i).collect()
}

/// Whether the auxes, with the `late` tracks among them, can be put in an order where each comes after all it hears.
pub(crate) fn has_order(s: &Session, late: &[bool]) -> bool {
    acyclic_aux_depths(s, &second_phase(s, late)).is_some()
}

/// What an aux waits for: a bus it reads, or a track one of its sidechains listens to.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum AuxFeed {
    Bus(BusId),
    Track(TrackId),
}

/// The feeds of an aux, without repeats: its input, and what its sidechains listen to.
fn aux_feeds(t: &Track) -> Vec<AuxFeed> {
    let input = if let (true, Route::Bus(bus)) = (reads_bus(t), &t.mixer.input) { Some(AuxFeed::Bus(*bus)) } else { None };
    let keys = t.mixer.inserts.iter().flatten().filter_map(crate::key::key_source).map(|k| match k {
        crate::key::KeySource::Bus(b) => AuxFeed::Bus(b),
        crate::key::KeySource::Track(id) => AuxFeed::Track(id),
    });
    let mut out = Vec::new();
    for feed in input.into_iter().chain(keys).filter(|f| *f != AuxFeed::Track(t.id)) {
        if !out.contains(&feed) {
            out.push(feed);
        }
    }
    out
}

/// Exact aux-hop depths when the whole Aux/Folder graph is acyclic. Bus joins retain only
/// producer counts and consumers, avoiding a producer-by-consumer adjacency matrix.
fn acyclic_aux_depths(s: &Session, auxes: &[usize]) -> Option<Vec<usize>> {
    #[derive(Default)]
    struct Dependencies {
        remaining: usize,
        depth: usize,
        last_producer: Option<usize>,
        last_processed: Option<usize>,
        consumers: Vec<usize>,
    }
    let makes = |t: &Track| {
        let own = AuxFeed::Track(t.id);
        aux_output_busses(t).map(AuxFeed::Bus).chain(std::iter::once(own)).collect::<Vec<_>>()
    };
    let mut feeds = HashMap::<AuxFeed, Dependencies>::new();
    for &i in auxes {
        for feed in makes(s.tracks.get(i)?) {
            let dependency = feeds.entry(feed).or_default();
            // Output and multiple sends from this producer may name the same bus.
            if dependency.last_producer != Some(i) {
                dependency.last_producer = Some(i);
                dependency.remaining = dependency.remaining.checked_add(1)?;
            }
        }
    }
    let mut depths = vec![0usize; s.tracks.len()];
    // How many feeds each aux still waits for.
    let mut waits = vec![0usize; s.tracks.len()];
    let mut ready = Vec::with_capacity(auxes.len());
    for &i in auxes {
        for feed in aux_feeds(s.tracks.get(i)?) {
            let dependency = feeds.entry(feed).or_default();
            dependency.consumers.push(i);
            if dependency.remaining > 0 {
                let wait = waits.get_mut(i)?;
                *wait = wait.checked_add(1)?;
            }
        }
        if waits.get(i) == Some(&0) {
            ready.push(i);
        }
    }
    let mut processed = 0usize;
    while let Some(&i) = ready.get(processed) {
        processed = processed.checked_add(1)?;
        let next_depth = depths.get(i)?.checked_add(1)?;
        for feed in makes(s.tracks.get(i)?) {
            let dependency = feeds.get_mut(&feed)?;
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
    (processed == auxes.len()).then_some(depths)
}

fn aux_output_busses(t: &Track) -> impl Iterator<Item = BusId> + '_ {
    std::iter::once(&t.mixer.output)
        .chain(t.mixer.sends.iter().flatten().map(|send| &send.target))
        .filter_map(|route| if let Route::Bus(bus) = route { Some(*bus) } else { None })
}

/// Hop cap for the bounded depth used when the aux graph has a cycle.
const MAX_BOUNDED_DEPTH: usize = 8;

/// For each track, the bounded depth used for a cyclic graph: the length of the longest chain of
/// Aux/Folder feeders into it (through a bus its input reads and the feeder's output or a send
/// writes), capped at [`MAX_BOUNDED_DEPTH`] hops. One pass per hop over the tracks and their bus
/// writes, so the cost is linear in the routing, not a fresh feeder search per track per
/// sort comparison.
fn bounded_aux_depths(s: &Session) -> Vec<usize> {
    let is_aux = |t: &Track| matches!(t.kind, TrackKind::Aux | TrackKind::Folder);
    // Tracks with a feeder chain of the current length ending at them (length 0: every aux).
    let mut reached: Vec<bool> = s.tracks.iter().map(is_aux).collect();
    let mut depths = vec![0usize; s.tracks.len()];
    let mut fed = std::collections::HashSet::<BusId>::new();
    for hop in 1..=MAX_BOUNDED_DEPTH {
        fed.clear();
        for (t, _) in s.tracks.iter().zip(&reached).filter(|(t, r)| **r && is_aux(t)) {
            fed.extend(aux_output_busses(t));
        }
        let mut any = false;
        for ((t, r), d) in s.tracks.iter().zip(reached.iter_mut()).zip(depths.iter_mut()) {
            *r = matches!(&t.mixer.input, Route::Bus(b) if fed.contains(b));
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
/// straight or through auxes and folders. `muted` tells which tracks are silent after their fader. A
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
    // The main mix is also the first output path, by name.
    let main_path =
        |route: &Route| matches!(route, Route::Hardware(name) if s.outputs.first().is_some_and(|path| path.name.eq_ignore_ascii_case(name)));
    let reaches = |routes: &[Route], route: &Route| routes.contains(if main_path(route) { &Route::Main } else { route });
    loop {
        let before = heard.len();
        for t in s.tracks.iter().filter(|t| !t.inactive && !matches!(t.kind, TrackKind::Master | TrackKind::Vca)) {
            if heard.contains(&t.id) {
                continue;
            }
            let muted = muted(t) || !fader_opens(s, t, range);
            let sent = |(slot, send): (usize, &SendSlot)| {
                reaches(&routes, &send.target) && (!muted || send.pre_fader) && send_opens(s, t, slot, send, range)
            };
            if (!muted && reaches(&routes, &t.mixer.output)) || t.mixer.sends.iter().enumerate().filter_map(|(i, x)| Some((i, x.as_ref()?))).any(sent)
            {
                heard.insert(t.id);
                if reads_bus(t) && matches!(t.mixer.input, Route::Bus(_)) {
                    routes.push(t.mixer.input.clone());
                }
            }
        }
        if heard.len() == before {
            return heard;
        }
    }
}

/// Whether send `slot` of `t` plays anywhere in `range`: neither its mute nor its level keeps it silent all through.
/// Its mute automation counts only where the mixer reads it: on its way to a bus.
fn send_opens(s: &Session, t: &Track, slot: usize, send: &SendSlot, range: Range) -> bool {
    let ordinary = matches!(&send.target, Route::Bus(bus)
        if !t.format.is_ambisonic() && !s.busses.iter().any(|b| b.id == *bus && b.format.is_ambisonic()));
    let automated = if ordinary { send_automation::Reader::for_send(t, AutoParam::SendMute, slot, range.start) } else { None };
    if automated.map_or(send.mute, |mute| mute.stays_muted(range)) {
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

/// The auxes and folders that the sound of `track` goes through over `range`, however many come one behind the other:
/// those its output or a send feeds, those that these feed, and so on. A track or send that is muted or turned down all
/// through the range leads nowhere; one that automation opens for a part of it does.
pub fn returns_behind(s: &Session, track: TrackId, range: Range) -> HashSet<TrackId> {
    let mut reached = HashSet::new();
    let mut next: Vec<TrackId> = vec![track];
    while let Some(from) = next.pop().and_then(|id| s.track(id)) {
        let vca = active_vca(s, from);
        let muted = from.mixer.mute
            || vca.is_some_and(|vca| vca.mixer.mute)
            || strip::automation_keeps_muted(from, vca, range)
            || !fader_opens(s, from, range);
        let sends = from.mixer.sends.iter().enumerate().filter_map(|(slot, send)| Some((slot, send.as_ref()?)));
        let mut routes: Vec<&Route> = sends
            .filter(|(slot, send)| (!muted || send.pre_fader) && send_opens(s, from, *slot, send, range))
            .map(|(_, send)| &send.target)
            .collect();
        if !muted {
            routes.push(&from.mixer.output);
        }
        for t in s.tracks.iter().filter(|t| matches!(t.kind, TrackKind::Aux | TrackKind::Folder) && !t.inactive) {
            if matches!(t.mixer.input, Route::Bus(_)) && routes.contains(&&t.mixer.input) && reached.insert(t.id) {
                next.push(t.id);
            }
        }
    }
    reached
}

/// Starts the name of the [`EditState`](soundcraft_model::EditState) value that holds the id of a group's own track, by
/// group id.
pub const GROUP_TRACK: &str = "group.track.";

/// How many groups inside one another a solo reaches through.
const GROUP_DEPTH: usize = 8;

/// The track of the group that `t` plays into.
fn group_track_of<'a>(s: &'a Session, t: &Track) -> Option<&'a Track> {
    use std::ops::Bound::{Included, Unbounded};
    let Route::Bus(_) = &t.mixer.output else { return None };
    let named = s.edit.values.range::<str, _>((Included(GROUP_TRACK), Unbounded)).take_while(|(name, _)| name.starts_with(GROUP_TRACK));
    named.filter_map(|(_, id)| s.track(TrackId(*id as u64))).find(|g| g.id != t.id && !g.inactive && g.mixer.input == t.mixer.output)
}

/// A track's own solo, or the solo of the active VCA master it belongs to: soloing a VCA solos its members. So does
/// soloing the track of a group.
fn soloed(s: &Session, t: &Track) -> bool {
    let own = |t: &Track| t.mixer.solo || active_vca(s, t).is_some_and(|v| v.mixer.solo);
    let mut at = Some(t);
    for _ in 0..GROUP_DEPTH {
        let Some(t) = at else { return false };
        if own(t) {
            return true;
        }
        at = group_track_of(s, t);
    }
    false
}

/// `t` makes the solo: it plays and is soloed, by itself or through its VCA. A VCA passes no audio, so it is no source.
pub(crate) fn solo_source(s: &Session, t: &Track) -> bool {
    !t.inactive && t.kind != TrackKind::Vca && soloed(s, t)
}

/// Where soloed tracks are heard, when that is not in the mix (Options › Solo Mode): they mute nothing then, and the main
/// output plays them alone, past the master faders.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Listen {
    /// After the fader and the pan.
    Afl,
    /// Before them, also while the track is muted.
    Pfl,
}

/// The listen mode solos are in; none when they are heard in place.
pub fn listen_mode(s: &Session) -> Option<Listen> {
    match s.edit.solo_mode.split('+').next() {
        Some("afl") => Some(Listen::Afl),
        Some("pfl") => Some(Listen::Pfl),
        _ => None,
    }
}

/// The [`EditState`](soundcraft_model::EditState) value with the level tracks are listened to at, in dB.
pub const LISTEN_LEVEL: &str = "solo.listen_db";

/// The solo mutes others: a track makes it ([`solo_source`]) and is heard in place. A soloed VCA with no members solos nothing.
pub(crate) fn any_solo(s: &Session) -> bool {
    listen_mode(s).is_none() && any_source(s)
}

/// Whether a track is soloed that plays.
pub(crate) fn any_source(s: &Session) -> bool {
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
        let depths = bounded_aux_depths(&s);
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
