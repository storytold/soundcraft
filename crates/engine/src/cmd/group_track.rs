//! The track of a group: an aux its members play into, so that the group has one fader, inserts and sends of its own.

use soundcraft_model::{BusId, ChannelFormat, GroupId, Route, Session, Track, TrackId, TrackKind};

/// Which track is a group's: session content, by group id.
fn key(group: GroupId) -> String {
    format!("{}{}", soundcraft_mix::GROUP_TRACK, group.0)
}

/// The track `group` plays through.
pub fn group_track(s: &Session, group: GroupId) -> Option<TrackId> {
    let id = TrackId(*s.edit.values.get(&key(group))? as u64);
    s.track(id).filter(|t| bus_of(t).is_some()).map(|t| t.id)
}

fn bus_of(t: &Track) -> Option<BusId> {
    match (t.kind, &t.mixer.input) {
        (TrackKind::Aux, Route::Bus(bus)) => Some(*bus),
        _ => None,
    }
}

/// The output the tracks of a group leave for its own: the main one when any has it, else the first one's.
fn left_output(s: &Session, members: &[TrackId]) -> Option<Route> {
    let mut outputs = members.iter().filter_map(|t| s.track(*t)).filter(|t| plays(t)).map(|t| &t.mixer.output);
    let first = outputs.next()?;
    Some(if *first == Route::Main || outputs.any(|o| *o == Route::Main) { Route::Main } else { first.clone() })
}

fn plays(t: &Track) -> bool {
    matches!(t.kind, TrackKind::Audio | TrackKind::Aux | TrackKind::Instrument | TrackKind::Folder) && t.mixer.output != Route::None
}

/// Whether a group of `members` can have a track: one of them must play audio.
pub fn can_have_group_track(s: &Session, members: &[TrackId]) -> bool {
    left_output(s, members).is_some()
}

/// Makes the track of `group` below its last member and plays the members through it. `None` when none of them plays.
pub(super) fn make(s: &mut Session, group: GroupId) -> Option<TrackId> {
    if let Some(track) = group_track(s, group) {
        return Some(track);
    }
    let g = s.group(group)?;
    let (name, color, members) = (g.name.clone(), g.color, g.members.clone());
    let output = left_output(s, &members)?;
    // Surround tracks keep their channels on the way through.
    let widest = members.iter().filter_map(|t| s.track(*t)).map(|t| t.format).max_by_key(|f| f.channels());
    let format = widest.filter(|f| f.channels() > 2).unwrap_or(ChannelFormat::Stereo);
    let id = s.add_track(TrackKind::Aux, format, Some(&name));
    let bus_name = super::track::unique_folder_bus_name(s, &format!("{name} Bus"), None);
    let bus = s.add_bus(&bus_name, format);
    let folder = members.iter().find_map(|t| s.track(*t)).and_then(|t| t.folder);
    let folder = folder.filter(|f| members.iter().all(|t| s.track(*t).is_some_and(|t| t.folder == Some(*f))));
    let below = members.iter().filter_map(|t| s.track_index(*t)).max().map_or(s.tracks.len(), |i| i + 1);
    if let Some(i) = s.track_index(id) {
        let mut t = s.tracks.remove(i);
        t.mixer.input = Route::Bus(bus);
        t.mixer.output = output;
        t.color = color;
        t.folder = folder;
        s.tracks.insert(below.min(s.tracks.len()), t);
    }
    s.edit.values.insert(key(group), id.0 as f64);
    join(s, group);
    Some(id)
}

/// Plays through the group's track the members that go where it goes, and gives those that left the group its output.
pub(super) fn join(s: &mut Session, group: GroupId) {
    let Some(track) = group_track(s, group) else { return };
    let Some((bus, output)) = s.track(track).and_then(|t| Some((Route::Bus(bus_of(t)?), t.mixer.output.clone()))) else { return };
    let members = s.group(group).map(|g| g.members.clone()).unwrap_or_default();
    for t in &mut s.tracks {
        if t.id == track || !plays(t) {
            continue;
        }
        if members.contains(&t.id) && t.mixer.output == output {
            t.mixer.output = bus.clone();
        } else if !members.contains(&t.id) && t.mixer.output == bus {
            t.mixer.output = output.clone();
        }
    }
}

/// The bus of `track` and where it goes, when it is a group's track that is about to be deleted with `deleted`: what plays
/// into it plays on there. Not when another track listens to that bus.
pub(super) fn left_behind(s: &Session, track: TrackId, deleted: &[TrackId]) -> Option<(BusId, Route)> {
    s.groups.iter().find(|g| group_track(s, g.id) == Some(track))?;
    let t = s.track(track)?;
    let bus = bus_of(t)?;
    let shared = s.tracks.iter().any(|other| !deleted.contains(&other.id) && other.mixer.input == Route::Bus(bus));
    (!shared).then(|| (bus, t.mixer.output.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Engine;
    use serde_json::json;

    fn session() -> (Engine, Vec<TrackId>) {
        let mut e = Engine::default();
        e.execute("track.new", &json!({"count": 3, "format": "mono"})).unwrap();
        let ids = e.session().tracks.iter().map(|t| t.id).collect();
        (e, ids)
    }

    fn output(e: &Engine, t: TrackId) -> Route {
        e.session().track(t).unwrap().mixer.output.clone()
    }

    #[test]
    fn a_group_gets_a_track_its_members_play_into() {
        let (mut e, ids) = session();
        let made = e.execute("track.group", &json!({"tracks": [ids[0].0, ids[1].0], "name": "Voix", "track": true})).unwrap();
        let track = TrackId(made["track"].as_u64().unwrap());
        let s = e.session();
        let t = s.track(track).unwrap();
        assert_eq!((t.kind, t.name.as_str(), t.mixer.output.clone(), t.format), (TrackKind::Aux, "Voix", Route::Main, ChannelFormat::Stereo));
        assert_eq!(s.track_index(track), Some(2), "right below its members");
        assert!([ids[0], ids[1]].iter().all(|m| output(&e, *m) == t.mixer.input) && output(&e, ids[2]) == Route::Main);

        // A track that joins plays into it too, and one that leaves plays where it did.
        let group = made["group"].clone();
        let bus = t.mixer.input.clone();
        e.execute("track.group_modify", &json!({"group": group, "tracks": [ids[1].0, ids[2].0]})).unwrap();
        assert_eq!([output(&e, ids[0]), output(&e, ids[1]), output(&e, ids[2])], [Route::Main, bus.clone(), bus]);

        // Without its track the members are heard as before it.
        e.execute("track.delete", &json!({"tracks": [track.0]})).unwrap();
        assert!(ids.iter().all(|m| output(&e, *m) == Route::Main) && e.session().busses.iter().all(|b| b.name != "Voix Bus"));
        for _ in 0..3 {
            e.execute("edit.undo", &json!({})).unwrap();
        }
        assert_eq!((e.session().tracks.len(), e.session().groups.len()), (3, 0));
    }

    #[test]
    fn soloing_the_group_s_track_lets_its_members_through() {
        let (mut e, ids) = session();
        let made = e.execute("track.group", &json!({"tracks": [ids[0].0, ids[1].0], "track": true})).unwrap();
        let mutes = |e: &Engine, t: TrackId| soundcraft_mix::solo_mutes(e.session(), e.session().track(t).unwrap());
        e.execute("mix.solo", &json!({"tracks": [made["track"]], "value": true})).unwrap();
        assert_eq!(ids.iter().map(|t| mutes(&e, *t)).collect::<Vec<_>>(), [false, false, true]);
        e.execute("mix.solo", &json!({"tracks": [made["track"]], "value": false})).unwrap();
        e.execute("mix.solo", &json!({"tracks": [ids[0].0], "value": true})).unwrap();
        assert_eq!(ids.iter().map(|t| mutes(&e, *t)).collect::<Vec<_>>(), [false, true, true]);
        assert!(!mutes(&e, TrackId(made["track"].as_u64().unwrap())));
    }

    #[test]
    fn an_older_group_gets_its_track_later_and_only_once() {
        let (mut e, ids) = session();
        let group = e.execute("track.group", &json!({"tracks": [ids[0].0]})).unwrap()["group"].clone();
        assert_eq!(e.session().tracks.len(), 3);
        for _ in 0..2 {
            e.execute("track.group_modify", &json!({"group": group, "track": true})).unwrap();
            assert_eq!(e.session().tracks.len(), 4);
        }
        let midi = e.execute("track.new", &json!({"kind": "midi"})).unwrap()["tracks"][0].clone();
        assert!(e.execute("track.group", &json!({"tracks": [midi], "track": true})).is_err(), "nothing plays into it");
    }
}
