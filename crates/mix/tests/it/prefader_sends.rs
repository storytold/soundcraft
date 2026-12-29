//! Soloing a track keeps its send return playing, and that return then carries the pre-fader
//! sends of tracks outside the solo too; their post-fader sends stay out. (The send bus itself
//! under mute, solo and VCA mute is covered in `tests/send_automation.rs`.)
use craft_audio::AudioBuffer;
use soundcraft_mix::render_range;
use soundcraft_model::{ChannelFormat, Clip, Route, SendSlot, Session, SourceAudio, SourceId, TrackKind};
use soundcraft_time::Range;
use std::sync::Arc;

const LEN: usize = 1024;

/// "Drums" (with audio) and "Vocal" (silent) both send to the "Verb" return; neither goes to the
/// main mix directly. Soloing Vocal keeps Verb playing.
fn session(pre_fader: bool, solo_vocal: bool) -> Session {
    let mut s = Session::default();
    s.pool.insert(SourceId(902), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; LEN]] })));
    let bus = s.add_bus("Verb", ChannelFormat::Stereo);
    let verb = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Verb"));
    let r = s.track_mut(verb).unwrap();
    r.mixer.input = Route::Bus(bus);
    r.mixer.output = Route::Main;
    for name in ["Drums", "Vocal"] {
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some(name));
        let clip = s.new_clip_id();
        let tr = s.track_mut(t).unwrap();
        if name == "Drums" {
            tr.playlist_mut().unwrap().clips.push(Clip::audio(clip, "hits", SourceId(902), 0, 0, LEN as i64));
        }
        tr.mixer.solo = name == "Vocal" && solo_vocal;
        tr.mixer.output = Route::None;
        let mut send = SendSlot::new(Route::Bus(bus));
        send.level_db = 0.0;
        send.pre_fader = pre_fader;
        tr.mixer.sends[0] = Some(send);
    }
    s
}

fn peak(s: &Session) -> f32 {
    render_range(s, Range::new(0, LEN as i64), 256).iter().flatten().fold(0.0f32, |m, x| m.max(x.abs()))
}

#[test]
fn a_soloed_tracks_return_carries_other_tracks_pre_fader_sends_only() {
    for pre in [false, true] {
        let heard = peak(&session(pre, false));
        assert!(heard > 0.05, "the return carries the Drums send");
        let soloed = peak(&session(pre, true));
        if pre {
            assert!((soloed - heard).abs() < 1e-6, "pre-fader Drums send still heard ({soloed} vs {heard})");
        } else {
            assert!(soloed < 1e-6, "post-fader Drums send is out of the solo ({soloed})");
        }
    }
}
