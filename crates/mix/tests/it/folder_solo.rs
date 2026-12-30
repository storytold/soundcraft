//! A solo is heard through the folders its tracks and their returns are in.

use craft_audio::AudioBuffer;
use soundcraft_mix::render_range;
use soundcraft_model::{ChannelFormat, Clip, Route, SendSlot, Session, SourceAudio, SourceId, TrackId, TrackKind};
use soundcraft_time::Range;
use std::sync::Arc;

/// An audio track at a constant level that sends to a reverb-like aux, and another audio track.
fn session() -> (Session, TrackId, TrackId) {
    let mut s = Session::default();
    s.pool.insert(SourceId(1), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.5; 4800]] })));
    let verb = s.add_bus("Verb", ChannelFormat::Stereo);
    let [vocal, other] = ["Vocal", "Other"].map(|name| {
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some(name));
        let clip = Clip::audio(s.new_clip_id(), name, SourceId(1), 0, 0, 4800);
        s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(clip);
        t
    });
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Reverb"));
    s.track_mut(aux).unwrap().mixer.input = Route::Bus(verb);
    let mut send = SendSlot::new(Route::Bus(verb));
    send.level_db = 0.0;
    s.track_mut(vocal).unwrap().mixer.sends[0] = Some(send);
    s.track_mut(other).unwrap().mixer.volume_db = -6.0;
    (s, vocal, aux)
}

/// Put `t` in a new folder, as the session does: its output goes to the folder's input bus.
fn into_folder(s: &mut Session, t: TrackId, name: &str) -> TrackId {
    let bus = s.add_bus(name, ChannelFormat::Stereo);
    let folder = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, Some(name));
    s.track_mut(folder).unwrap().mixer.input = Route::Bus(bus);
    let t = s.track_mut(t).unwrap();
    t.folder = Some(folder);
    t.mixer.output = Route::Bus(bus);
    folder
}

fn level(s: &Session) -> f32 {
    render_range(s, Range::new(0, 4800), 512)[0][2000]
}

#[test]
fn a_return_in_folders_sounds_when_its_source_is_soloed() {
    // Heard for the soloed track, and for its own Solo Safe.
    for safe in [false, true] {
        let (mut s, vocal, aux) = session();
        s.track_mut(aux).unwrap().mixer.solo_safe = safe;
        s.track_mut(vocal).unwrap().mixer.solo = true;
        let before = level(&s);
        s.track_mut(aux).unwrap().mixer.mute = true;
        assert!(before > level(&s) + 0.1, "the return should be heard");
        s.track_mut(aux).unwrap().mixer.mute = false;
        let inner = into_folder(&mut s, aux, "Returns");
        assert!((level(&s) - before).abs() < 1e-5, "in a folder, safe {safe}: {} instead of {before}", level(&s));
        let outer = into_folder(&mut s, inner, "All returns");
        assert!((level(&s) - before).abs() < 1e-5, "in two folders, safe {safe}: {} instead of {before}", level(&s));
        for t in [aux, inner, outer] {
            assert!(!soundcraft_mix::solo_mutes(&s, s.track(t).unwrap()), "the Mute key must not look muted");
        }
    }
}

#[test]
fn a_folder_with_nothing_heard_in_it_stays_muted_by_a_solo() {
    let (mut s, vocal, aux) = session();
    let other = s.tracks[1].id;
    s.track_mut(vocal).unwrap().mixer.solo = true;
    let before = level(&s);
    // The folders feed each other: that must neither open them nor hang.
    let inner = into_folder(&mut s, other, "Inner");
    let outer = into_folder(&mut s, inner, "Outer");
    let inner_input = s.track(inner).unwrap().mixer.input.clone();
    s.track_mut(outer).unwrap().mixer.sends[0] = Some(SendSlot::new(inner_input));
    assert!((level(&s) - before).abs() < 1e-5);
    assert!([inner, outer].iter().all(|t| soundcraft_mix::solo_mutes(&s, s.track(*t).unwrap())));
    assert!(!soundcraft_mix::solo_mutes(&s, s.track(aux).unwrap()));
}
