use serde_json::json;
use soundcraft_engine::Engine;
use soundcraft_model::{ChannelFormat, PALETTE_LEN, Session, TRACK_COLORS, TrackKind, palette_index_color};

fn keys() -> (Engine, soundcraft_model::TrackId) {
    let mut session = Session::default();
    let track = session.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Keys"));
    (Engine::new(session), track)
}

/// A numeric `color` keeps the meaning scripts relied on before the Color Palette: an index into the 16 automatic
/// track colours, wrapping round past the last.
#[test]
fn a_numeric_color_still_picks_from_the_automatic_track_colours() {
    let (mut engine, track) = keys();
    for (index, expected) in [(0, TRACK_COLORS[0]), (17, TRACK_COLORS[1])] {
        engine.execute("track.color", &json!({"tracks": [track.0], "color": index})).unwrap();
        assert_eq!(engine.session().track(track).unwrap().color, expected, "color {index}");
    }
}

/// #2004: `swatch` reaches every swatch of the Color Palette, past the 16 automatic track colours, and a swatch past
/// the last is refused instead of wrapping round to some other colour.
#[test]
fn a_swatch_addresses_every_palette_colour_and_none_past_it() {
    let (mut engine, track) = keys();
    for index in 0..PALETTE_LEN {
        engine.execute("track.color", &json!({"tracks": [track.0], "swatch": index})).unwrap();
        assert_eq!(Some(engine.session().track(track).unwrap().color), palette_index_color(index), "swatch {index}");
    }
    let before = engine.session().track(track).unwrap().color;
    assert!(engine.execute("track.color", &json!({"tracks": [track.0], "swatch": PALETTE_LEN})).is_err());
    assert!(engine.execute("track.color", &json!({"tracks": [track.0], "swatch": 0, "color": 0})).is_err(), "one colour at a time");
    assert_eq!(engine.session().track(track).unwrap().color, before, "a refused call leaves the colour alone");
}

/// #1984: Default gives each track the colour of its position (what a new track there would get). Here the tracks
/// were added in order and none moved, so that is the colour each was added with, whatever it was coloured since.
#[test]
fn default_restores_the_colour_each_track_was_added_with() {
    let mut session = Session::default();
    let tracks: Vec<_> = ["Kick", "Snare", "Bass"].map(|n| session.add_track(TrackKind::Audio, ChannelFormat::Mono, Some(n))).to_vec();
    let added: Vec<[u8; 3]> = tracks.iter().map(|t| session.track(*t).unwrap().color).collect();
    let mut engine = Engine::new(session);
    let ids: Vec<u64> = tracks.iter().map(|t| t.0).collect();
    engine.execute("track.color", &json!({"tracks": ids, "color": [0, 0, 0]})).unwrap();
    engine.execute("track.color", &json!({"tracks": ids, "color": "default"})).unwrap();
    let now: Vec<[u8; 3]> = tracks.iter().map(|t| engine.session().track(*t).unwrap().color).collect();
    assert_eq!(now, added);
    assert!(engine.execute("track.color", &json!({"tracks": ids, "color": "nothing"})).is_err());
}

/// #1985: a group's colour is set by `track.group_modify`, and a colour that isn't one is refused.
#[test]
fn group_modify_sets_the_group_colour() {
    let mut session = Session::default();
    let a = session.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("A"));
    let mut engine = Engine::new(session);
    engine.execute("track.group", &json!({"name": "Drums", "tracks": [a.0]})).unwrap();
    let before = engine.session().groups[0].color;
    let other = if before == [1, 2, 3] { [4, 5, 6] } else { [1, 2, 3] };
    engine.execute("track.group_modify", &json!({"group": "Drums", "color": other})).unwrap();
    assert_eq!(engine.session().groups[0].color, other);
    for bad in [json!([1, 2]), json!([1, 2, 300]), json!("red")] {
        assert!(engine.execute("track.group_modify", &json!({"group": "Drums", "color": bad})).is_err());
        assert_eq!(engine.session().groups[0].color, other, "a refused colour changes nothing");
    }
}
