//! A pre-fader send keeps feeding its return while the source is muted or left out of a solo;
//! a post-fader send stops with the source.
use craft_audio::AudioBuffer;
use soundcraft_mix::render_range;
use soundcraft_model::{ChannelFormat, Clip, Route, SendSlot, Session, SourceAudio, SourceId, TrackId, TrackKind};
use soundcraft_time::Range;
use std::sync::Arc;

const LEN: usize = 1024;

/// A source heard only through a send to a Solo Safe return (as a reverb return usually is).
fn session(pre_fader: bool) -> (Session, TrackId) {
    let mut s = Session::default();
    s.pool.insert(SourceId(902), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; LEN]] })));
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Source"));
    let clip = s.new_clip_id();
    let bus = s.add_bus("Send", ChannelFormat::Stereo);
    let ret = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Return"));
    let r = s.track_mut(ret).unwrap();
    r.mixer.input = Route::Bus(bus);
    r.mixer.output = Route::Main;
    r.mixer.solo_safe = true;
    let tr = s.track_mut(t).unwrap();
    tr.playlist_mut().unwrap().clips.push(Clip::audio(clip, "tone", SourceId(902), 0, 0, LEN as i64));
    tr.mixer.output = Route::None;
    let mut send = SendSlot::new(Route::Bus(bus));
    send.level_db = 0.0;
    send.pre_fader = pre_fader;
    tr.mixer.sends[0] = Some(send);
    (s, t)
}

fn peak(s: &Session) -> f32 {
    render_range(s, Range::new(0, LEN as i64), 256).iter().flatten().fold(0.0f32, |m, x| m.max(x.abs()))
}

#[test]
fn muting_or_soloing_others_stops_post_fader_sends_only() {
    for pre in [false, true] {
        let (open, _) = session(pre);
        let heard = peak(&open);
        assert!(heard > 0.05, "the return carries the send");
        for case in ["mute", "solo another", "VCA mute"] {
            let (mut s, t) = session(pre);
            match case {
                "mute" => s.track_mut(t).unwrap().mixer.mute = true,
                "solo another" => {
                    let other = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
                    s.track_mut(other).unwrap().mixer.solo = true;
                }
                _ => {
                    let vca = s.add_track(TrackKind::Vca, ChannelFormat::Mono, None);
                    s.track_mut(vca).unwrap().mixer.mute = true;
                    s.track_mut(t).unwrap().mixer.vca = Some(vca.0);
                }
            }
            let got = peak(&s);
            if pre {
                assert!((got - heard).abs() < 1e-6, "{case}: pre-fader send keeps sending ({got} vs {heard})");
            } else {
                assert!(got < 1e-6, "{case}: post-fader send stops ({got})");
            }
        }
    }
}
