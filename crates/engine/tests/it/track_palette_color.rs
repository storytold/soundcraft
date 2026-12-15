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
