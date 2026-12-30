//! What rings in Clip Effects when a clip ends plays out, wherever the audio blocks fall.

use craft_audio::AudioBuffer;
use soundcraft_mix::{MixEngine, render_clips, render_range};
use soundcraft_model::{ChannelFormat, Clip, Route, Session, SourceAudio, SourceId, TrackId, TrackKind};
use soundcraft_time::Range;
use std::sync::Arc;

/// Late enough for the effects to have settled at their settings.
const END: usize = 24_011;

/// One clip that stops at full level at [`END`], with these Clip Effects.
fn session(params: &[(&str, f64)]) -> (Session, TrackId) {
    let mut s = Session::default();
    let samples = (0..END).map(|i| (i as f32 * 0.05).sin() * 0.5).collect();
    s.pool.insert(SourceId(1), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![samples] })));
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let id = s.new_clip_id();
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(id, "clip", SourceId(1), 0, 0, END as i64));
    for (param, v) in params {
        s.edit.values.insert(format!("clip_fx.{}.{param}", id.0), *v);
    }
    (s, t)
}

#[test]
fn clip_effects_ring_out_the_same_in_every_block_size() {
    // An EQ rings, alone and with a lookahead compressor (whose own lookahead is read ahead so it stays in place).
    for params in [&[("eq.mid_gain", 12.0)][..], &[("eq.mid_gain", 12.0), ("comp.lookahead", 5.0), ("comp.threshold", -20.0)]] {
        let (s, _) = session(params);
        let range = Range::new(0, 48_000);
        let want = render_range(&s, range, 1024);
        let tail = want[0][END..].iter().fold(0.0f32, |a, x| a.max(x.abs()));
        assert!(tail > 0.01, "{params:?}: the effects should ring, {tail}");
        for block in [16, 333, 512] {
            let got = render_range(&s, range, block);
            for (i, (a, b)) in got[0].iter().zip(&want[0]).enumerate().skip(END) {
                assert!((a - b).abs() < 1e-4, "{params:?}, blocks of {block}, sample {i}: {a} instead of {b}");
            }
        }
    }
}

#[test]
fn playback_rings_as_long_as_consolidate() {
    // A mono track plays in the centre at -3 dB.
    let (s, t) = session(&[("eq.mid_gain", 12.0)]);
    let range = Range::new(0, 48_000);
    let (played, consolidated) = (render_range(&s, range, 512), render_clips(&s, t, range));
    for i in END..48_000 {
        let want = consolidated[0][i] * std::f32::consts::FRAC_1_SQRT_2;
        assert!((played[0][i] - want).abs() < 1e-3, "sample {i}: {} instead of {want}", played[0][i]);
    }
}

#[test]
fn a_tail_cut_short_does_not_come_back_later() {
    // Mute the clip, bypass its effects or switch its track off while it rings, and undo that 1,000 blocks later.
    // Also while the interface monitors the track, until the undo.
    type Edit = fn(&mut Session, bool);
    let edits: [(&str, Edit); 3] = [
        ("mute", |s, on| s.tracks[0].playlist_mut().unwrap().clips[0].muted = on),
        ("bypass", |s, on| {
            let id = s.tracks[0].clips()[0].id.0;
            s.edit.set_flag(&format!("clip_fx.bypass.{id}"), on);
        }),
        ("inactive", |s, on| s.tracks[0].inactive = on),
    ];
    for ((name, edit), monitored) in edits.into_iter().flat_map(|e| [(e, false), (e, true)]) {
        let (mut s, _) = session(&[("eq.mid_gain", 12.0)]);
        let mut mixer = MixEngine::new(48_000.0, 64);
        if monitored {
            (s.tracks[0].mixer.input, s.tracks[0].mixer.input_monitor) = (Route::Hardware("In 1".into()), true);
            s.edit.set_flag("options.low_latency_monitoring", true);
            (mixer.direct_monitor_available, mixer.input) = (true, vec![vec![0.0; 64]]);
        }
        let mut out = vec![vec![0.0; 64]; 2];
        let cut = END / 64 + 1;
        for block in 0..cut + 1_100 {
            if block == cut || block == cut + 1_000 {
                edit(&mut s, block == cut);
            }
            if block == cut + 1_000 {
                s.tracks[0].mixer.input_monitor = false;
            }
            mixer.render(&s, (block * 64) as i64, 64, &mut out);
            let peak = out[0].iter().fold(0.0f32, |a, x| a.max(x.abs()));
            assert!(block < cut || peak < 1e-6, "{name}, monitored {monitored}: {peak} in block {block}, the cut is at {cut}");
        }
    }
}

#[test]
fn a_clip_compared_without_its_effects_comes_back_as_loud_as_it_was() {
    // Bypass the effects of a clip, or mute it, while it plays and undo that 40 blocks later: its compressor goes on
    // with the gain it held, as after an insert's bypass, and not wide open.
    type Edit = fn(&mut Session, bool);
    let edits: [(&str, Edit); 2] = [
        ("mute", |s, on| s.tracks[0].playlist_mut().unwrap().clips[0].muted = on),
        ("bypass", |s, on| {
            let id = s.tracks[0].clips()[0].id.0;
            s.edit.set_flag(&format!("clip_fx.bypass.{id}"), on);
        }),
    ];
    for (name, edit) in edits {
        let (mut s, _) = session(&[("comp.threshold", -40.0), ("comp.ratio", 20.0), ("comp.makeup", 20.0)]);
        let mut mixer = MixEngine::new(48_000.0, 64);
        let mut out = vec![vec![0.0; 64]; 2];
        let (off, on) = (250, 290);
        let (mut before, mut after) = (0.0f32, 0.0f32);
        for block in 0..END / 64 {
            if block == off || block == on {
                edit(&mut s, block == off);
            }
            mixer.render(&s, (block * 64) as i64, 64, &mut out);
            let peak = out[0].iter().fold(0.0f32, |a, x| a.max(x.abs()));
            if (off - 20..off).contains(&block) {
                before = before.max(peak);
            } else if block >= on {
                after = after.max(peak);
            }
        }
        assert!(before > 0.01 && after < before * 1.1, "{name}: {after} after, {before} before");
    }
}
