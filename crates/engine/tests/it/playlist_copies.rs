//! Copying or moving a selection to another playlist keeps its sound.

use serde_json::json;
use soundcraft_engine::{Engine, io};
use soundcraft_model::{Clip, Fade, FadeShape, FileFormat, TrackId};
use soundcraft_time::Range;

/// A on 0..1200 and B on 1000..3000, crossfaded over the 200 samples they share.
fn crossfade() -> (Engine, TrackId) {
    let mut e = Engine::default();
    let t = TrackId(e.execute("track.new", &json!({"count": 1})).unwrap()["tracks"][0].as_u64().unwrap());
    let s = e.session_mut();
    let fade = Fade { len: 200, shape: FadeShape::EqualPower, curvature: 0.0 };
    let mut clips = Vec::new();
    for (name, level, start, length) in [("a", 0.25, 0, 1200), ("b", 0.5, 1000, 2000)] {
        let buf = craft_audio::AudioBuffer { sample_rate: s.sample_rate.hz(), channels: vec![vec![level; 8000]] };
        let source = io::add_source(s, name, buf, None, FileFormat::Wav);
        clips.push(Clip::audio(s.new_clip_id(), name, source, 2000, start, length));
    }
    clips[0].fade_out = fade;
    clips[1].fade_in = fade;
    s.track_mut(t).and_then(|t| t.playlist_mut()).unwrap().clips = clips;
    (e, t)
}

/// What the playlist `index` of `t` plays.
fn sound(e: &Engine, t: TrackId, index: usize) -> Vec<Vec<f32>> {
    let mut s = e.session().clone();
    s.track_mut(t).unwrap().active_playlist = index;
    soundcraft_mix::render_clips(&s, t, Range::new(0, 4000))
}

/// A second, empty playlist as the target, with the first one playing.
fn add_target(e: &mut Engine) {
    e.execute("track.playlist_new", &json!({})).unwrap();
    e.execute("track.designate_target_playlist", &json!({})).unwrap();
    e.execute("track.playlist_select", &json!({"index": 0})).unwrap();
}

#[test]
fn a_crossfade_stays_whole_on_the_playlist_it_is_copied_or_moved_to() {
    for to in ["target", "new", "duplicate"] {
        for how in ["copy", "move"] {
            let (mut e, t) = crossfade();
            if to == "target" {
                add_target(&mut e);
            }
            let before = sound(&e, t, 0);
            e.execute(&format!("edit.{how}_to_{to}_playlist"), &json!({"start": 0, "end": 3000})).unwrap();
            assert_eq!(sound(&e, t, 1), before, "{how} to {to}");
            assert_eq!(sound(&e, t, 0) == before, how == "copy", "{how} to {to}: a move takes it from the main playlist, a copy doesn't");
        }
    }
}

#[test]
fn a_duplicate_playlist_sounds_the_same_when_the_selection_ends_inside_a_crossfade() {
    for how in ["copy", "move"] {
        let (mut e, t) = crossfade();
        let before = sound(&e, t, 0);
        e.execute(&format!("edit.{how}_to_duplicate_playlist"), &json!({"start": 0, "end": 1100})).unwrap();
        assert_eq!(sound(&e, t, 1), before, "{how}");
    }
}

#[test]
fn a_locked_clip_plays_once_on_a_duplicate_playlist() {
    for how in ["copy", "move"] {
        let (mut e, t) = crossfade();
        let first = e.session().track(t).unwrap().clips()[0].id;
        e.execute("clip.time_lock", &json!({"clip": first})).unwrap();
        assert!(e.session().find_clip(first).unwrap().1.time_locked);
        let before = sound(&e, t, 0);
        e.execute(&format!("edit.{how}_to_duplicate_playlist"), &json!({"start": 0, "end": 3000})).unwrap();
        assert_eq!(sound(&e, t, 1), before, "{how}");
    }
}
