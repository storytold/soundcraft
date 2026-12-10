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
