//! #3302: a track plays one channel of a clip per channel of its own, so clips stay off tracks that
//! would play fewer of them.

use serde_json::{Value, json};
use soundcraft_engine::Engine;
use soundcraft_engine::edit as ops;
use soundcraft_model::{ChannelFormat, Clip, ClipId, FileFormat, Session, SourceId, TrackId, TrackKind};

fn file(s: &mut Session, channels: usize) -> SourceId {
    let buf = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.1; 1000]; channels] };
    soundcraft_engine::io::add_source(s, &format!("{channels}ch"), buf, None, FileFormat::Wav)
}

/// Audio tracks of these formats, top to bottom, each with a clip of a file with that many channels (none for 0).
fn session(tracks: &[(ChannelFormat, usize)]) -> (Engine, Vec<TrackId>, Vec<ClipId>) {
    let mut s = Session::default();
    let (mut ids, mut clips) = (Vec::new(), Vec::new());
    for (i, (format, channels)) in tracks.iter().enumerate() {
        let t = s.add_track(TrackKind::Audio, *format, Some(&format!("T{}", i + 1)));
        ids.push(t);
        if *channels > 0 {
            let (src, clip) = (file(&mut s, *channels), s.new_clip_id());
            ops::place_clip(&mut s, t, Clip::audio(clip, format!("{channels}ch"), src, 0, 0, 1000));
            clips.push(clip);
        }
    }
    (Engine::new(s), ids, clips)
}

/// Runs a command that must be refused without changing anything, and returns the reason.
fn refused(e: &mut Engine, id: &str, p: Value) -> String {
    let (before, steps) = (e.session().clone(), e.undo_history().len());
    let why = e.execute(id, &p).expect_err("refused").to_string();
    assert_eq!(*e.session(), before, "{id} {p}: nothing changes");
    assert_eq!(e.undo_history().len(), steps, "{id} {p}: no undo step");
    why
}

fn track_of(e: &Engine, clip: ClipId) -> TrackId {
    e.session().find_clip(clip).unwrap().0
}

#[test]
fn a_file_is_placed_only_on_a_track_that_plays_all_its_channels() {
    let (mut e, t, _) = session(&[(ChannelFormat::Mono, 0), (ChannelFormat::Stereo, 0), (ChannelFormat::Surround51, 0)]);
    let [mono, stereo] = [1, 2].map(|n| file(e.session_mut(), n));
    let why = refused(&mut e, "clip.place_source", json!({"source": stereo.0, "track": t[0].0, "at": 0}));
    assert!(why.contains("2 channels on the 1-channel track T1"), "both widths are named: {why}");
    for (source, track) in [(mono, t[0]), (mono, t[1]), (stereo, t[1]), (stereo, t[2])] {
        e.execute("clip.place_source", &json!({"source": source.0, "track": track.0, "at": 0})).unwrap();
    }
}

#[test]
fn a_clip_moves_only_where_it_loses_no_channel() {
    use ChannelFormat::{Mono, Stereo, Surround51, Surround71};
    for (channels, from, to, fits) in [
        (2, Stereo, Mono, false),
        (1, Stereo, Mono, true),
        (1, Mono, Stereo, true),
        (2, Stereo, Surround51, true),
        (6, Surround51, Stereo, false),
        (6, Surround71, Surround51, true),
        (8, Surround71, Surround51, false),
        // Placed before this was checked: it still moves, as long as it loses no more.
        (2, Mono, Mono, true),
        (6, Stereo, Stereo, true),
        (6, Stereo, Mono, false),
    ] {
        let case = format!("{channels} channels, {from:?} to {to:?}");
        for copy in [false, true] {
            let (mut e, t, clips) = session(&[(from, channels), (to, 0)]);
            let p = json!({"clips": [clips[0].0], "track": t[1].0, "copy": copy});
            if fits {
                e.execute("edit.move_clips", &p).unwrap();
                assert_eq!(e.session().track(t[1]).unwrap().clips().len(), 1, "{case}");
            } else {
                let why = refused(&mut e, "edit.move_clips", p);
                let widths = format!("{channels} channels on the {}-channel track T2", to.channels());
                assert!(why.contains(&widths), "{case}: {why}");
            }
        }
    }
}

#[test]
fn one_clip_that_does_not_fit_keeps_them_all_where_they_are() {
    use ChannelFormat::{Mono, Stereo};
    let (mut e, t, clips) = session(&[(Stereo, 1), (Stereo, 2), (Stereo, 0), (Mono, 0)]);
    let p = json!({"clips": [clips[0].0, clips[1].0], "track": t[2].0});
    let why = refused(&mut e, "edit.move_clips", p.clone());
    assert!(why.contains("2ch: 2 channels on the 1-channel track T4"), "the clip that doesn't fit is named: {why}");
    // Locked, it stays behind, so it no longer matters where it would land.
    e.session_mut().find_clip_mut(clips[1]).unwrap().edit_locked = true;
    e.execute("edit.move_clips", &p).unwrap();
    assert_eq!([track_of(&e, clips[0]), track_of(&e, clips[1])], [t[2], t[1]]);
}

#[test]
fn moving_to_the_next_track_passes_over_a_narrower_one() {
    use ChannelFormat::{Mono, Stereo};
    let (mut e, _, clips) = session(&[(Stereo, 2), (Mono, 0)]);
    let why = refused(&mut e, "edit.move_clips_down", json!({"clips": [clips[0].0]}));
    assert!(why.contains("2 channels on the 1-channel track T2"), "{why}");
    let wide = e.session_mut().add_track(TrackKind::Audio, Stereo, None);
    e.execute("edit.move_clips_down", &json!({"clips": [clips[0].0]})).unwrap();
    assert_eq!(track_of(&e, clips[0]), wide);
}

/// MIDI has no channels to lose: an instrument track is stereo, a MIDI track mono.
#[test]
fn midi_clips_move_to_a_narrower_track() {
    let mut s = Session::default();
    let keys = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    let midi = s.add_track(TrackKind::Midi, ChannelFormat::Mono, None);
    let clip = s.new_clip_id();
    ops::place_clip(&mut s, keys, Clip::midi(clip, "Notes", 0, 1000, soundcraft_midi::Sequence::default()));
    let mut e = Engine::new(s);
    e.execute("edit.move_clips_down", &json!({"clips": [clip.0]})).unwrap();
    assert_eq!(track_of(&e, clip), midi);
}
