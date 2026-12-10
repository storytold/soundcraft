use serde_json::json;
use soundcraft_engine::Engine;
use soundcraft_model::{ChannelFormat, PALETTE_LEN, Session, TrackKind};

/// #2004: a palette index reaches every swatch of the Color Palette, past the 16 automatic track colours, and an
/// index past the last swatch is refused instead of wrapping round to some other colour.
#[test]
fn a_palette_index_addresses_every_swatch_and_none_past_it() {
    let mut session = Session::default();
    let track = session.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Keys"));
    let mut engine = Engine::new(session);
    let mut seen = Vec::new();
    for index in 0..PALETTE_LEN {
        engine.execute("track.color", &json!({"tracks": [track.0], "color": index})).unwrap();
        let color = engine.session().track(track).unwrap().color;
        assert!(!seen.contains(&color), "index {index} gives a swatch no other index gives");
        seen.push(color);
    }
    let before = engine.session().track(track).unwrap().color;
    assert!(engine.execute("track.color", &json!({"tracks": [track.0], "color": PALETTE_LEN})).is_err());
    assert_eq!(engine.session().track(track).unwrap().color, before, "a refused index leaves the colour alone");
}

/// #1984: Default gives each track back the colour it got when it was added, whatever it was coloured since.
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
