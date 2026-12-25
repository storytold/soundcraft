//! Copying or moving a selection to another playlist keeps its sound.

use serde_json::json;
use soundcraft_engine::{Engine, io};
use soundcraft_model::{Clip, Fade, FadeShape, FileFormat, TrackId};
use soundcraft_time::Range;

/// A on 0..1200 and B on 1000..3000, crossfaded over the 200 samples they share.
fn crossfade() -> (Engine, TrackId) {
    crossfade_of(200)
}

/// [`crossfade`] over `len` samples from 1000 on.
fn crossfade_of(len: i64) -> (Engine, TrackId) {
    let mut e = Engine::default();
    let t = TrackId(e.execute("track.new", &json!({"count": 1})).unwrap()["tracks"][0].as_u64().unwrap());
    let s = e.session_mut();
    let fade = Fade { len, shape: FadeShape::EqualPower, curvature: 0.0 };
    let mut clips = Vec::new();
    for (name, level, start, length) in [("a", 0.25, 0, 1000 + len), ("b", 0.5, 1000, 1800 + len)] {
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

/// Runs `how` on `start..end` and gives the playlist that has the copy, with how far it was put from its source.
fn copied(e: &mut Engine, how: &str, start: i64, end: i64) -> (usize, i64) {
    let range = json!({"start": start, "end": end});
    match how {
        "copy and paste" | "cut and paste" => {
            e.execute(if how == "copy and paste" { "edit.copy" } else { "edit.cut" }, &range).unwrap();
            e.execute("edit.paste", &json!({"at": 10_000 + start})).unwrap();
            (0, 10_000)
        }
        "duplicate" | "repeat" => {
            let tracks = [e.session().tracks[0].id];
            e.execute(&format!("edit.{how}"), &json!({"tracks": tracks, "start": start, "end": end, "count": 2})).unwrap();
            // The first copy of Duplicate, the second of Repeat.
            (0, (end - start) * if how == "repeat" { 2 } else { 1 })
        }
        "copy to new playlist" => {
            e.execute("edit.copy_to_new_playlist", &range).unwrap();
            (1, 0)
        }
        "promote" => {
            let promote = json!({"track": e.session().tracks[0].id, "playlist": 0, "start": start, "end": end});
            e.execute("track.playlist_new", &json!({})).unwrap();
            e.execute("track.playlist_promote", &promote).unwrap();
            (1, 0)
        }
        _ => {
            if how.ends_with("target") {
                add_target(e);
            }
            e.execute(&format!("edit.{}_playlist", how.replace(' ', "_")), &range).unwrap();
            (1, 0)
        }
    }
}

const COPIES: [&str; 10] = [
    "duplicate",
    "repeat",
    "copy and paste",
    "cut and paste",
    "copy to new playlist",
    "promote",
    "copy to target",
    "move to target",
    "copy to new",
    "move to new",
];

#[test]
fn a_selection_that_starts_or_ends_inside_a_crossfade_keeps_its_level() {
    // Inside it early, halfway and late, at its start or end, and with both edges in it. The mixer works out the
    // gain every 32 samples, counted from another place in the copy, so the crossfade is much longer than that.
    let ranges = [(2000, 4800), (1100, 4800), (2900, 4800), (0, 2000), (0, 1100), (0, 2900), (1500, 2500), (1000, 4800), (0, 3000)];
    for shape in FadeShape::ALL {
        for (start, end) in ranges {
            for how in COPIES {
                let (mut e, t) = crossfade_of(2000);
                let clips = &mut e.session_mut().track_mut(t).and_then(|t| t.playlist_mut()).unwrap().clips;
                (clips[0].fade_out.shape, clips[1].fade_in.shape) = (shape, shape);
                let play = |e: &Engine, index: usize, by: i64| {
                    let mut s = e.session().clone();
                    s.track_mut(t).unwrap().active_playlist = index;
                    soundcraft_mix::render_clips(&s, t, Range::new(start + by, end + by)).remove(0)
                };
                let before = play(&e, 0, 0);
                let (index, by) = copied(&mut e, how, start, end);
                let after = play(&e, index, by);
                for (i, (was, is)) in before.iter().zip(&after).enumerate() {
                    assert!((was - is).abs() < 0.01, "{how}, {start}..{end}, {shape:?}, at {i}: {was} became {is}");
                }
            }
        }
    }
}

#[test]
fn what_stays_on_the_track_after_duplicate_and_repeat_sounds_as_before() {
    // The selection ends inside the crossfade, and so does the destination, or both do.
    let ranges = [(0, 1500), (0, 2900), (1100, 1900), (500, 1300), (1500, 2500), (0, 700)];
    for shape in FadeShape::ALL {
        for (start, end) in ranges {
            for how in ["duplicate", "repeat"] {
                let (mut e, t) = crossfade_of(2000);
                let clips = &mut e.session_mut().track_mut(t).and_then(|t| t.playlist_mut()).unwrap().clips;
                (clips[0].fade_out.shape, clips[1].fade_in.shape) = (shape, shape);
                let total = Range::new(0, 6000);
                let before = soundcraft_mix::render_clips(e.session(), t, total).remove(0);
                let params = json!({"tracks": [t], "start": start, "end": end, "count": 1});
                e.execute(&format!("edit.{how}"), &params).unwrap();
                let after = soundcraft_mix::render_clips(e.session(), t, total).remove(0);
                // The selection itself, and what lies after the copy.
                let kept = (start..end).chain(end + (end - start)..total.end);
                for i in kept {
                    let (was, is) = (before[i as usize], after[i as usize]);
                    assert!((was - is).abs() < 0.01, "{how}, {start}..{end}, {shape:?}, at {i}: {was} became {is}");
                }
            }
        }
    }
}

#[test]
fn a_cut_crossfade_keeps_the_clip_gain_line_and_undo_takes_the_copy_away() {
    let (mut e, t) = crossfade();
    e.session_mut().track_mut(t).and_then(|t| t.playlist_mut()).unwrap().clips[1].gain_env = vec![(0, -6.0), (150, 0.0), (400, -12.0)];
    let before = sound(&e, t, 0);
    let clips = e.session().track(t).unwrap().clips().to_vec();
    e.execute("edit.copy_to_new_playlist", &json!({"start": 1100, "end": 3000})).unwrap();
    for (i, (was, is)) in before[0].iter().zip(&sound(&e, t, 1)[0]).enumerate().skip(1100) {
        assert!((was - is).abs() < 0.02, "at {i}: {was} became {is}");
    }
    e.execute("edit.undo", &json!({})).unwrap();
    let track = e.session().track(t).unwrap();
    assert_eq!((track.playlists.len(), track.clips()), (1, clips.as_slice()));
}
