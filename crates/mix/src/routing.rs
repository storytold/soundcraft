use super::parts::swap_larger_vec;
use super::{AutoParam, BusId, Range, Route, Session, Track, TrackId, TrackKind, send_automation, strip};
use crate::automation::{Level, ever_opens, trim_level, volume_level};
use soundcraft_model::SendSlot;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// Whether a track always plays the bus that is its input: aux and folder tracks do. An audio track plays one only while
/// it hears its input (`strip::hears_bus`).
pub fn reads_bus(t: &Track) -> bool {
    matches!(t.kind, TrackKind::Aux | TrackKind::Folder)
}

/// Whether a track's input is made in the mix: a bus, or an output of another track's instrument. That one is heard like a
/// bus only the instrument plays into.
pub fn has_mix_input(t: &Track) -> bool {
    matches!(t.mixer.input, Route::Bus(_) | Route::Instrument { .. })
}

/// Whether a track plays the bus (or instrument output) that is its input, always or while it hears its input.
pub fn can_play_bus(t: &Track) -> bool {
    reads_bus(t) || (t.kind == TrackKind::Audio && has_mix_input(t))
}

/// Whether the track uses its bus input during playback without recording.
pub fn plays_its_bus(t: &Track) -> bool {
    reads_bus(t) || (t.mixer.input_monitor && can_play_bus(t))
}

/// Whether what `t` plays leads back into the bus that is its input: over its output or a send, and the tracks that can
/// play the busses on the way. Whether these are active and hear their input doesn't count: both can change while `t` is
/// recorded.
pub fn feeds_itself(s: &Session, t: &Track) -> bool {
    let Route::Bus(input) = &t.mixer.input else { return false };
    let mut seen = std::collections::HashSet::new();
    let mut todo: Vec<BusId> = aux_output_busses(t).collect();
    while let Some(bus) = todo.pop() {
        if bus == *input {
            return true;
        }
        if seen.insert(bus) {
            let readers = s.tracks.iter().filter(|r| r.mixer.input == Route::Bus(bus) && can_play_bus(r));
            todo.extend(readers.flat_map(aux_output_busses));
        }
    }
    false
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

/// The channel, counted from zero, at which the live input of an aux or folder track on `name` starts: `None` for a name
/// that is no audio input, which plays nothing ([`plays_live_input`]).
pub fn live_input_start(name: &str) -> Option<usize> {
    is_audio_input_name(name).then(|| input_channel(name)).flatten()
}

/// Whether a track plays a hardware input of the audio device at all times, without a monitor or record button: an
/// aux or folder track that has one as its input. A name that isn't one of the device's inputs plays nothing.
pub fn plays_live_input(t: &Track) -> bool {
    reads_bus(t) && !t.inactive && matches!(&t.mixer.input, Route::Hardware(name) if live_input_start(name).is_some())
}

/// Whether a track is heard with its audio input while the transport is stopped. Record-enable alone does not do that
/// (#42): only the input-monitor switch, or Options > Monitor Input on Record-Enabled Tracks. An aux or folder on a
/// hardware input plays it all the time.
pub fn hears_audio_input(s: &Session) -> bool {
    crate::monitors_audio_input(s, true)
}

/// Hash of everything `sync`/`processing_order` depend on (tracks, kinds, routing, plugins, sends).
pub(crate) fn structure_fingerprint(s: &Session) -> usize {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for t in &s.tracks {
        t.id.hash(&mut h);
        t.kind.hash(&mut h);
        t.format.hash(&mut h);
        t.inactive.hash(&mut h);
        // Whether it is frozen, and onto which decoded audio.
        let frozen = crate::frozen_source(s, t);
        frozen.hash(&mut h);
        frozen.and_then(|id| s.pool.get(id)).map(|a| Arc::as_ptr(a) as usize).hash(&mut h);
        t.mixer.inserts.len().hash(&mut h);
        t.mixer.input.hash(&mut h);
        t.mixer.output.hash(&mut h);
        for i in &t.mixer.inserts {
            i.as_ref().map(|x| x.plugin.as_str()).hash(&mut h);
            // The impulse response an insert plays, and which decoded audio that is.
            let response = i.as_ref().and_then(|x| x.sample);
            response.hash(&mut h);
            response.and_then(|id| s.pool.get(id)).map(|a| Arc::as_ptr(a) as usize).hash(&mut h);
        }
        // Keep slot holes. The tap only selects new samples. Already mixed
        // contributions in flight to the same destination keep their old gain.
        for slot in &t.mixer.sends {
            slot.as_ref().map(|send| &send.target).hash(&mut h);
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
    // A named path can move to different device channels without a track edit.
    for path in &s.outputs {
        path.name.hash(&mut h);
        path.first_channel.hash(&mut h);
        path.format.hash(&mut h);
    }
    h.finish() as usize
}

/// Audio/instrument tracks first, then auxes (and audio tracks that can play a bus) ordered so bus producers come before
/// consumers.
/// Reuse the engine's order buffer. Return false for feedback, where the
/// bounded order is usable for playback but cannot give exact path delays.
pub(crate) fn processing_order(s: &Session, order: &mut Vec<usize>) -> bool {
    order.clear();
    order.reserve(s.tracks.len());
    let mut auxes = Vec::new();
    for (i, t) in s.tracks.iter().enumerate() {
        if can_play_bus(t) {
            auxes.push(i);
        } else {
            order.push(i);
        }
    }
    if auxes.is_empty() {
        return true;
    }
    let mut depths = acyclic_aux_depths(s, &auxes);
    if depths.is_none() {
        // An audio track that would hear itself closes a cycle only while it hears its input. It comes before the auxes,
        // which so keep the order that they need while it plays its clips.
        auxes.retain(|&i| {
            let first = s.tracks.get(i).is_some_and(|t| !reads_bus(t) && feeds_itself(s, t));
            if first {
                order.push(i);
            }
            !first
        });
        depths = acyclic_aux_depths(s, &auxes);
    }
    let acyclic = depths.is_some();
    // Feedback has no finite longest-path depth. Keep the bounded order
    // for the whole graph, including independent acyclic branches.
    let depths = depths.unwrap_or_else(|| bounded_aux_depths(s, &auxes));
    auxes.sort_by_key(|&i| depths.get(i).copied().unwrap_or(0));
    order.extend(auxes);
    acyclic
}

/// Exact aux-hop depths when the whole Aux/Folder graph is acyclic. Bus joins retain only
/// producer counts and consumers, avoiding a producer-by-consumer adjacency matrix.
fn acyclic_aux_depths(s: &Session, auxes: &[usize]) -> Option<Vec<usize>> {
    #[derive(Default)]
    struct BusDependencies {
        remaining: usize,
        depth: usize,
        last_producer: Option<usize>,
        last_processed: Option<usize>,
        consumers: Vec<usize>,
    }
    let mut busses = HashMap::<BusId, BusDependencies>::new();
    for &i in auxes {
        for bus in aux_output_busses(s.tracks.get(i)?) {
            let dependency = busses.entry(bus).or_default();
            // Output and multiple sends from this producer may name the same bus.
            if dependency.last_producer != Some(i) {
                dependency.last_producer = Some(i);
                dependency.remaining = dependency.remaining.checked_add(1)?;
            }
        }
    }
    let mut depths = vec![0usize; s.tracks.len()];
    let mut ready = Vec::with_capacity(auxes.len());
    for &i in auxes {
        if let Route::Bus(bus) = &s.tracks.get(i)?.mixer.input {
            let dependency = busses.entry(*bus).or_default();
            dependency.consumers.push(i);
            if dependency.remaining > 0 {
                continue;
            }
        }
        ready.push(i);
    }
    let mut processed = 0usize;
    while let Some(&i) = ready.get(processed) {
        processed = processed.checked_add(1)?;
        let next_depth = depths.get(i)?.checked_add(1)?;
        for bus in aux_output_busses(s.tracks.get(i)?) {
            let dependency = busses.get_mut(&bus)?;
            if dependency.last_processed == Some(i) {
                continue;
            }
            dependency.last_processed = Some(i);
            dependency.depth = dependency.depth.max(next_depth);
            dependency.remaining = dependency.remaining.checked_sub(1)?;
            if dependency.remaining == 0 {
                for &consumer in &dependency.consumers {
                    *depths.get_mut(consumer)? = dependency.depth;
                    ready.push(consumer);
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
fn bounded_aux_depths(s: &Session, auxes: &[usize]) -> Vec<usize> {
    // Tracks with a feeder chain of the current length ending at them (length 0: every track).
    let mut reached = vec![true; s.tracks.len()];
    let mut depths = vec![0usize; s.tracks.len()];
    let mut fed = std::collections::HashSet::<BusId>::new();
    for hop in 1..=MAX_BOUNDED_DEPTH {
        fed.clear();
        for t in auxes.iter().filter(|&&i| reached.get(i) == Some(&true)).filter_map(|&i| s.tracks.get(i)) {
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

/// The active VCA masters of a session by id, so finding a member's doesn't go through every track.
#[derive(Default)]
pub(crate) struct Vcas(pub(crate) Vec<(u64, usize)>);

impl Vcas {
    pub(crate) fn new(s: &Session) -> Vcas {
        let mut vcas = Vcas::default();
        vcas.reserve(s);
        vcas.find(s);
        vcas
    }

    /// Makes room for every VCA of `s`, so [`Vcas::find`] allocates nothing.
    pub(crate) fn reserve(&mut self, s: &Session) {
        self.0.clear();
        self.0.reserve(s.tracks.iter().filter(|t| t.kind == TrackKind::Vca).count());
    }

    /// Finds the VCAs of `s` as it is now.
    pub(crate) fn find(&mut self, s: &Session) {
        self.0.clear();
        self.0.extend(s.tracks.iter().enumerate().filter(|(_, t)| t.kind == TrackKind::Vca && !t.inactive).map(|(i, t)| (t.id.0, i)));
        self.0.sort_unstable();
    }

    /// The place in the session of the active VCA master `t` belongs to.
    pub(crate) fn index_of(&self, t: &Track) -> Option<usize> {
        let id = t.mixer.vca?;
        let at = self.0.binary_search_by_key(&id, |(id, _)| *id).ok()?;
        self.0.get(at).map(|(_, i)| *i)
    }
}

/// The tracks whose sound reaches `to` (the main mix or a bus) over `range` by their output, a send or an extra output of
/// their instrument,
/// straight or through auxes, folders and audio tracks that monitor a bus. `muted` tells which tracks are silent after
/// their fader. A fader or send that automation mutes or turns down only for a part of the range counts as heard.
/// Nothing is heard through a track that `frozen` says plays its render.
pub(crate) fn tracks_heard_in(
    s: &Session,
    to: Route,
    range: Range,
    muted: impl Fn(&Track) -> bool,
    frozen: impl Fn(&Track) -> bool,
) -> HashSet<TrackId> {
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
        for t in s.tracks.iter().filter(|t| !t.inactive && !matches!(t.kind, TrackKind::Master | TrackKind::Vca | TrackKind::BasicFolder)) {
            if heard.contains(&t.id) {
                continue;
            }
            let muted = muted(t) || muted_throughout(s, t, range) || !fader_opens(s, t, range);
            let sent = |(slot, send): (usize, &SendSlot)| {
                reaches(&routes, &send.target) && (!muted || send.pre_fader) && send_opens(s, t, slot, send, range)
            };
            if (!muted && reaches(&routes, &t.mixer.output)) || t.mixer.sends.iter().enumerate().filter_map(|(i, x)| Some((i, x.as_ref()?))).any(sent)
            {
                heard.insert(t.id);
                if plays_its_bus(t) && !frozen(t) {
                    match &t.mixer.input {
                        Route::Bus(_) => routes.push(t.mixer.input.clone()),
                        // It leaves the instrument before the fader and mute of that track.
                        Route::Instrument { track, .. } if s.track(*track).is_some_and(|i| !i.inactive) => {
                            heard.insert(*track);
                        }
                        _ => {}
                    }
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

/// Whether mute automation keeps `t` muted all through `range`: its own, or that of its active VCA Master.
/// Between its points a lane stays between their values.
fn muted_throughout(s: &Session, t: &Track, range: Range) -> bool {
    let last = range.end.saturating_sub(1).max(range.start);
    let inside = |at: soundcraft_time::Samples| range.start <= at && at < last;
    [Some(t), active_vca(s, t)].into_iter().flatten().any(|t| {
        crate::strip::mute_automation_at(t, None).is_some_and(|muted| {
            let points = t.lane(&AutoParam::Mute).map(|l| l.points.as_slice()).unwrap_or_default();
            muted(range.start) && muted(last) && points.iter().filter(|p| inside(p.at)).all(|p| muted(p.at) && p.value >= 0.5)
        })
    })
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

/// Implicit solo: an aux is not muted when a soloed track feeds its input, a bus or an output of its instrument.
/// The input is looked at first: finding the VCA of a track goes through the whole session.
pub(crate) fn receives_solo(s: &Session, t: &Track, folders: &FolderSolo) -> bool {
    receives_solo_with(s, None, t, folders)
}

fn receives_solo_with(s: &Session, vcas: Option<&Vcas>, t: &Track, folders: &FolderSolo) -> bool {
    has_mix_input(t) && s.tracks.iter().enumerate().any(|(i, o)| feeds(o, t) && solo_source_with(s, vcas, i, o, folders))
}

/// `from` plays into `to`'s input: into its bus by its output or a send, or from an output of the instrument on `from`.
fn feeds(from: &Track, to: &Track) -> bool {
    let b = match &to.mixer.input {
        Route::Bus(b) => b,
        Route::Instrument { track, .. } => return from.id == *track,
        _ => return false,
    };
    from.mixer.output == Route::Bus(*b) || from.mixer.sends.iter().flatten().any(|sn| sn.target == Route::Bus(*b))
}

/// The returns that the sound of `track` goes through over `range`, however many come one behind the other:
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
        for t in s.tracks.iter().filter(|t| plays_its_bus(t) && !t.inactive) {
            // An instrument's extra output is there whatever its track's fader and mute do.
            let fed = match &t.mixer.input {
                Route::Bus(_) => routes.contains(&&t.mixer.input),
                Route::Instrument { track, .. } => from.id == *track,
                _ => false,
            };
            if fed && reached.insert(t.id) {
                next.push(t.id);
            }
        }
    }
    reached
}

/// A track's own solo, or the solo of the active VCA master it belongs to: soloing a VCA solos its members.
fn own_or_vca_solo(s: &Session, t: &Track) -> bool {
    own_or_vca_solo_with(s, None, t)
}

fn own_or_vca_solo_with(s: &Session, vcas: Option<&Vcas>, t: &Track) -> bool {
    t.mixer.solo
        || match vcas {
            Some(vcas) => vcas.index_of(t).and_then(|i| s.tracks.get(i)),
            None => active_vca(s, t),
        }
        .is_some_and(|v| v.mixer.solo)
}

/// `t`, at index `i` of the session's tracks, is soloed: itself, through its VCA or by a folder that holds it.
fn soloed_with(s: &Session, vcas: Option<&Vcas>, i: usize, t: &Track, folders: &FolderSolo) -> bool {
    own_or_vca_solo_with(s, vcas, t) || folders.holds(i)
}

/// Whether a soloed folder holds a track, as far as [`FolderSolo::update`] has worked it out.
#[derive(Clone, Copy)]
enum Reach {
    Unknown,
    /// On the chain of folders being followed now.
    Walking,
    Known(bool),
}

/// The tracks a soloed folder holds, directly or through nested folders, by their index in the
/// session's tracks: a folder soloed itself or through its VCA keeps each descendant in the solo
/// path. Worked out once per block, so no strip searches the session for its folders. The buffers
/// are kept between blocks.
#[derive(Default)]
pub(crate) struct FolderSolo {
    /// Every track's id and index, ordered by id, to find a parent folder or a folder's VCA.
    places: Vec<(TrackId, usize)>,
    reach: Vec<Reach>,
}

impl FolderSolo {
    /// Makes room for a session of `tracks` tracks, so that [`FolderSolo::update`] does not allocate.
    pub(crate) fn reserve(&mut self, tracks: usize) {
        self.places.clear();
        self.places.reserve(tracks);
        self.reach.clear();
        self.reach.reserve(tracks);
    }

    /// Room for a session of `tracks` tracks, and nothing in it.
    pub(crate) fn with_room(tracks: usize) -> Self {
        FolderSolo { places: Vec::with_capacity(tracks), reach: Vec::with_capacity(tracks) }
    }

    /// Goes on in `larger`, which holds nothing yet, when that has more room.
    pub(crate) fn swap_larger(&mut self, larger: &mut FolderSolo) {
        swap_larger_vec(&mut self.places, &mut larger.places);
        swap_larger_vec(&mut self.reach, &mut larger.reach);
    }

    /// Works out which tracks of `s` a soloed folder holds.
    pub(crate) fn update(&mut self, s: &Session) {
        self.places.clear();
        self.reach.clear();
        // With no folder or VCA soloed, no folder is, so none holds a track.
        if !s.tracks.iter().any(|t| matches!(t.kind, TrackKind::Folder | TrackKind::Vca) && !t.inactive && t.mixer.solo) {
            return;
        }
        self.places.extend(s.tracks.iter().enumerate().map(|(i, t)| (t.id, i)));
        // Sorts in place: a stable sort would allocate.
        self.places.sort_unstable();
        self.reach.resize(s.tracks.len(), Reach::Unknown);
        for i in 0..s.tracks.len() {
            self.resolve(s, i);
        }
    }

    fn holds(&self, i: usize) -> bool {
        matches!(self.reach.get(i), Some(Reach::Known(true)))
    }

    /// [`FolderSolo::holds`] for the track with `id`.
    pub(crate) fn holds_id(&self, id: TrackId) -> bool {
        self.place(id).is_some_and(|i| self.holds(i))
    }

    /// Index of the track with `id`.
    fn place(&self, id: TrackId) -> Option<usize> {
        let at = self.places.partition_point(|&(other, _)| other < id);
        self.places.get(at).filter(|&&(found, _)| found == id).map(|&(_, place)| place)
    }

    /// Index of the folder that the track at `i` is in.
    fn parent(&self, s: &Session, i: usize) -> Option<usize> {
        self.place(s.tracks.get(i)?.folder?)
    }

    /// The track at `i` is a folder whose solo, its own or its VCA's ([`own_or_vca_solo`]), reaches the tracks in it.
    /// The VCA is found by its id, without searching the session.
    fn solos_folder(&self, s: &Session, i: usize) -> bool {
        let Some(t) = s.tracks.get(i).filter(|t| t.kind == TrackKind::Folder && !t.inactive) else { return false };
        t.mixer.solo
            || t.mixer
                .vca
                .and_then(|vid| s.tracks.get(self.place(TrackId(vid))?))
                .is_some_and(|v| v.kind == TrackKind::Vca && !v.inactive && v.mixer.solo)
    }

    /// Follows the folders above `start` until the answer is known, then gives it to every track
    /// on the way, so each is followed once. A folder cycle in malformed data ends the walk.
    fn resolve(&mut self, s: &Session, start: usize) {
        let mut i = start;
        let held = loop {
            match self.reach.get_mut(i) {
                Some(r @ Reach::Unknown) => *r = Reach::Walking,
                Some(&mut Reach::Known(held)) => break held,
                // Back on this walk: a cycle with no soloed folder in it.
                Some(Reach::Walking) | None => break false,
            }
            let Some(parent) = self.parent(s, i) else { break false };
            if self.solos_folder(s, parent) {
                break true;
            }
            i = parent;
        };
        let mut next = Some(start);
        while let Some(i) = next
            && let Some(r @ Reach::Walking) = self.reach.get_mut(i)
        {
            *r = Reach::Known(held);
            next = self.parent(s, i);
        }
    }
}

/// `t` makes the solo: it plays and is soloed, by itself, through its VCA or by a folder. A VCA and a
/// basic folder pass no audio, so neither is a source, whatever a session file says.
fn solo_source_with(s: &Session, vcas: Option<&Vcas>, i: usize, t: &Track, folders: &FolderSolo) -> bool {
    !t.inactive && !matches!(t.kind, TrackKind::Vca | TrackKind::BasicFolder) && soloed_with(s, vcas, i, t, folders)
}

/// `t` makes the solo for AFL/PFL listening ([`super::listen`]): by its own solo or its VCA's, or
/// as a track a soloed folder holds, however deep ([`FolderSolo`], worked out for this session). A VCA
/// passes no audio, so it is no source.
pub(crate) fn own_solo_source(s: &Session, t: &Track, folders: &FolderSolo) -> bool {
    !t.inactive && !matches!(t.kind, TrackKind::Vca | TrackKind::BasicFolder) && (own_or_vca_solo(s, t) || folders.holds_id(t.id))
}

/// The solo is on: a track makes it ([`solo_source_with`]). A soloed VCA with no members solos nothing.
pub(crate) fn any_solo(s: &Session) -> bool {
    any_solo_with(s, None)
}

fn any_solo_with(s: &Session, vcas: Option<&Vcas>) -> bool {
    // Without an active explicit solo, no track can be a solo source: VCA membership only extends
    // an active track's solo. Avoid searching for every track's VCA otherwise.
    if !s.tracks.iter().any(|t| !t.inactive && t.mixer.solo) {
        return false;
    }
    // Folders need no look: a soloed folder that holds a track is a source itself.
    s.tracks.iter().any(|t| !t.inactive && !matches!(t.kind, TrackKind::Vca | TrackKind::BasicFolder) && own_or_vca_solo_with(s, vcas, t))
}

/// Solo Safe keeps a return on for what still plays into it. An instrument plays into the returns of its extra outputs
/// whatever is soloed, so one of those is only as safe as the instrument itself.
fn solo_safe(s: &Session, t: &Track) -> bool {
    t.mixer.solo_safe
        && match &t.mixer.input {
            Route::Instrument { track, .. } if reads_bus(t) => s.track(*track).is_some_and(|i| i.mixer.solo_safe),
            _ => true,
        }
}

/// The solo is on, and `t`, at index `i` of the session's tracks, is neither soloed, Solo Safe nor fed by a soloed
/// track. A VCA passes no audio, so the solo never mutes it: its fader still drives the members that sound. A folder
/// may still be heard for what is in it ([`solo_muted_tracks`]).
fn muted_by_itself(s: &Session, vcas: &Vcas, i: usize, t: &Track, any_solo: bool, folders: &FolderSolo) -> bool {
    any_solo
        && !matches!(t.kind, TrackKind::Vca | TrackKind::BasicFolder)
        && !solo_safe(s, t)
        && !soloed_with(s, Some(vcas), i, t, folders)
        && !receives_solo_with(s, Some(vcas), t, folders)
}

/// Whether the solo mutes each track, in session order, into `muted`. A folder is heard when anything that
/// plays into it is: the return of a soloed track, a Solo Safe track or another folder that is heard. So a
/// return or a soloed track doesn't go silent when it is put in a folder.
pub(crate) fn solo_muted_tracks(s: &Session, vcas: &Vcas, folders: &FolderSolo, muted: &mut Vec<bool>) {
    let any_solo = any_solo_with(s, Some(vcas));
    muted.clear();
    muted.extend(s.tracks.iter().enumerate().map(|(i, t)| muted_by_itself(s, vcas, i, t, any_solo, folders)));
    // Each pass reaches one folder further out, and one that opens nothing is the last.
    let mut opened = any_solo;
    while opened {
        opened = false;
        for (i, t) in s.tracks.iter().enumerate().filter(|(_, t)| t.kind == TrackKind::Folder) {
            let is_muted = |i: usize| muted.get(i).copied().unwrap_or(false);
            if is_muted(i)
                && s.tracks
                    .iter()
                    .enumerate()
                    .any(|(j, o)| !o.inactive && !matches!(o.kind, TrackKind::Vca | TrackKind::BasicFolder) && !is_muted(j) && feeds(o, t))
            {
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
    let vcas = Vcas::new(s);
    let mut folders = FolderSolo::default();
    folders.update(s);
    let i = s.track_index(t.id).unwrap_or(usize::MAX);
    muted_with_feeders(s, &vcas, i, t, any_solo_with(s, Some(&vcas)), &folders, &mut Vec::new())
}

/// [`solo_mutes`], following only what plays into a folder. `seen` holds the folders on the way, so busses in a loop end.
fn muted_with_feeders(s: &Session, vcas: &Vcas, i: usize, t: &Track, any_solo: bool, folders: &FolderSolo, seen: &mut Vec<TrackId>) -> bool {
    if !muted_by_itself(s, vcas, i, t, any_solo, folders) {
        return false;
    }
    if t.kind != TrackKind::Folder || seen.contains(&t.id) {
        return true;
    }
    seen.push(t.id);
    !s.tracks.iter().enumerate().any(|(j, o)| {
        !o.inactive
            && !matches!(o.kind, TrackKind::Vca | TrackKind::BasicFolder)
            && feeds(o, t)
            && !muted_with_feeders(s, vcas, j, o, any_solo, folders, seen)
    })
}

/// Whether `t`'s external MIDI output is silent at `at`: by its Mute, the solo of other tracks (not
/// when Solo Safe; never in AFL or PFL, where a solo mutes nothing), its mute automation, and the
/// Mute and mute automation of its VCA Master, as for its audio. An inactive track sends nothing.
pub fn midi_output_muted(s: &Session, t: &Track, at: soundcraft_time::Samples) -> bool {
    midi_output_muted_at(s, t, Some(at))
}

/// [`midi_output_muted`] without the mute automation. It does not change with the play position,
/// so a track that stops being muted this way came from a change of the session, while one that
/// is unmuted by its automation was routed and playing all along.
pub fn midi_output_muted_fixed(s: &Session, t: &Track) -> bool {
    midi_output_muted_at(s, t, None)
}

fn midi_output_muted_at(s: &Session, t: &Track, at: Option<soundcraft_time::Samples>) -> bool {
    if t.inactive {
        return true;
    }
    let vca = active_vca(s, t);
    t.mixer.mute
        || vca.is_some_and(|v| v.mixer.mute)
        || super::listen::solo_shades(s, t)
        || at.is_some_and(|at| crate::strip::mute_automation_at(t, vca).is_some_and(|muted| muted(at)))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod processing_order_tests {
    use super::*;
    use soundcraft_model::ChannelFormat;
    use soundcraft_model::SendSlot;

    fn order_for(s: &Session) -> Vec<usize> {
        let mut order = Vec::new();
        processing_order(s, &mut order);
        order
    }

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

        assert_eq!(order_for(&s), vec![0, 2, 3, 4, 1]);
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
        assert_eq!(order_for(&s), vec![9, 8, 7, 6, 5, 4, 3, 2, 1, 0]);
        let cycle_bus = s.add_bus("Feedback", ChannelFormat::Stereo);
        let cycle = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
        let track = s.track_mut(cycle).unwrap();
        track.mixer.input = Route::Bus(cycle_bus);
        track.mixer.output = Route::Bus(cycle_bus);

        // Both deepest independent returns tie with the cycle at the legacy eight-hop cap.
        assert_eq!(order_for(&s), vec![9, 8, 7, 6, 5, 4, 3, 2, 0, 1, 10]);
    }

    /// The audio track plays into `Second`, which an aux returns into `First`, the input of the audio track. The other aux
    /// hears `First` as well, and comes before the return in the session.
    #[test]
    fn an_audio_track_that_would_hear_itself_leaves_the_auxes_in_order() {
        let mut s = Session::default();
        let [first, second] = ["First", "Second"].map(|name| s.add_bus(name, ChannelFormat::Stereo));
        for (kind, input, output) in
            [(TrackKind::Aux, first, Route::Main), (TrackKind::Aux, second, Route::Bus(first)), (TrackKind::Audio, first, Route::Bus(second))]
        {
            let t = s.add_track(kind, ChannelFormat::Stereo, None);
            let mixer = &mut s.track_mut(t).unwrap().mixer;
            (mixer.input, mixer.output) = (Route::Bus(input), output);
        }
        assert_eq!(order_for(&s), [2, 1, 0]);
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
        let auxes: Vec<usize> = (0..s.tracks.len()).filter(|&i| reads_bus(&s.tracks[i])).collect();
        let depths = bounded_aux_depths(&s, &auxes);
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
        let order = order_for(&s);
        assert!(start.elapsed() < std::time::Duration::from_secs(5), "{:?}", start.elapsed());
        assert_eq!(order, (0..3000).collect::<Vec<_>>());
    }

    /// Whether a soloed folder is above track `i`, found by following its folders one by one.
    fn reference_held(s: &Session, i: usize) -> bool {
        let mut parent = s.tracks[i].folder;
        for _ in 0..s.tracks.len() {
            let Some(folder) = parent.and_then(|id| s.track(id)) else { return false };
            if folder.kind == TrackKind::Folder && !folder.inactive && own_or_vca_solo(s, folder) {
                return true;
            }
            parent = folder.folder;
        }
        false
    }

    #[test]
    fn folder_solo_matches_following_each_tracks_folders() {
        // Pseudo-random folder graphs: nesting, cycles, parents that are missing, not folders or inactive,
        // and VCAs that are missing, not VCAs or inactive.
        let mut x = 12345u32;
        let mut next = |m: usize| {
            x = x.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (x >> 16) as usize % m
        };
        let mut folders = FolderSolo::default();
        let mut held = 0;
        for round in 0..200 {
            let mut s = Session::default();
            let ids: Vec<_> = (0..12)
                .map(|_| s.add_track([TrackKind::Folder, TrackKind::Folder, TrackKind::Audio, TrackKind::Vca][next(4)], ChannelFormat::Stereo, None))
                .collect();
            for t in &mut s.tracks {
                t.folder = [None, Some(TrackId(u64::MAX)), Some(ids[next(12)]), Some(ids[next(12)])][next(4)];
                t.mixer.vca = [None, Some(u64::MAX), Some(ids[next(12)].0), Some(ids[next(12)].0)][next(4)];
                t.mixer.solo = next(5) == 0;
                t.inactive = next(6) == 0;
            }
            // Parents are found by id, wherever they sit among the tracks.
            s.tracks.reverse();
            folders.update(&s);
            for i in 0..s.tracks.len() {
                assert_eq!(folders.holds(i), reference_held(&s, i), "round {round}, track {i}");
                held += usize::from(folders.holds(i));
            }
        }
        assert!(held > 0);
    }
}
