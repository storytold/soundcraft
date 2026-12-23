//! Key inputs (sidechain): an insert whose detector listens to a bus instead of its own track.

use super::{BusId, Route, Session, Track, TrackId, TrackKind, reads_bus};

/// Whether an insert of the track takes its key from a bus (a plugin with a key input, and not on
/// a master fader).
pub(crate) fn keyed(t: &Track) -> bool {
    key_reads(t).next().is_some()
}

/// Whether the strip reads busses while it processes: auxes and folders (their input) and keyed
/// tracks. They run after the strips that fill those busses.
pub(crate) fn reads_busses(t: &Track) -> bool {
    reads_bus(t) || keyed(t)
}

/// The busses a strip reads: an aux's input and its inserts' key inputs.
pub(crate) fn bus_reads(t: &Track) -> impl Iterator<Item = BusId> + '_ {
    let input = match &t.mixer.input {
        Route::Bus(b) if reads_bus(t) => Some(*b),
        _ => None,
    };
    input.into_iter().chain(key_reads(t))
}

/// The busses a strip's inserts read as key inputs.
pub(crate) fn key_reads(t: &Track) -> impl Iterator<Item = BusId> + '_ {
    let has_keys = !matches!(t.kind, TrackKind::Master | TrackKind::Vca);
    t.mixer.inserts.iter().flatten().filter(move |_| has_keys).filter_map(key_of)
}

/// The bus an insert's key input listens to, when its plugin has one.
pub(crate) fn key_of(ins: &soundcraft_model::Insert) -> Option<BusId> {
    ins.key.filter(|_| soundcraft_dsp::takes_key(&ins.plugin))
}

/// The busses a strip writes: its output and its sends.
pub(crate) fn bus_writes(t: &Track) -> impl Iterator<Item = BusId> + '_ {
    std::iter::once(&t.mixer.output)
        .chain(t.mixer.sends.iter().flatten().map(|send| &send.target))
        .filter_map(|route| if let Route::Bus(bus) = route { Some(*bus) } else { None })
}

/// True when keying an insert on `track` from `bus` would make a feedback loop: `bus` already
/// carries the track's own signal, directly or through auxes and other keyed tracks.
pub fn key_feeds_back(s: &Session, track: TrackId, bus: BusId) -> bool {
    let Some(t) = s.track(track) else { return false };
    let mut reached: Vec<BusId> = bus_writes(t).collect();
    let mut next = 0;
    while let Some(&b) = reached.get(next) {
        if b == bus {
            return true;
        }
        for w in s.tracks.iter().filter(|r| bus_reads(r).any(|x| x == b)).flat_map(bus_writes) {
            if !reached.contains(&w) {
                reached.push(w);
            }
        }
        next += 1;
    }
    false
}

/// The first key input that feeds back, as (keyed track, key bus): a routing change that makes
/// a key bus carry the keyed track's own signal shows up here.
pub fn key_loop(s: &Session) -> Option<(TrackId, BusId)> {
    s.tracks.iter().find_map(|t| key_reads(t).find(|b| key_feeds_back(s, t.id, *b)).map(|b| (t.id, b)))
}

/// The busses that lead to the track's key inputs, and the tracks that fill them: what a render of
/// the track alone has to keep playing.
pub(crate) fn key_feeders(s: &Session, track: TrackId) -> (Vec<BusId>, Vec<TrackId>) {
    let mut busses: Vec<BusId> = s.track(track).map(|t| key_reads(t).collect()).unwrap_or_default();
    let mut tracks: Vec<TrackId> = Vec::new();
    let mut next = 0;
    while let Some(&b) = busses.get(next) {
        for o in s.tracks.iter().filter(|o| o.id != track && bus_writes(o).any(|w| w == b)) {
            if tracks.contains(&o.id) {
                continue;
            }
            tracks.push(o.id);
            for r in bus_reads(o) {
                if !busses.contains(&r) {
                    busses.push(r);
                }
            }
        }
        next += 1;
    }
    (busses, tracks)
}
