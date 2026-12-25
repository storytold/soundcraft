//! What Clip Effects sound like where a clip starts: with their settings, not on the way to them.
use craft_audio::AudioBuffer;
use soundcraft_mix::{MixEngine, render_clips, render_range};
use soundcraft_model::{ChannelFormat, Clip, Session, SourceAudio, SourceId, TrackId, TrackKind};
use soundcraft_time::Range;
use std::sync::Arc;

const START: i64 = 10_000;
const END: i64 = 58_000;
/// Two settings that make a clip four times as loud, one per module. A threshold of 0 dB leaves the clip alone.
const LOUDER: [&[(&str, f64)]; 2] = [&[("eq.output_gain", 12.0)], &[("comp.threshold", 0.0), ("comp.makeup", 12.0)]];

/// One clip at a steady level.
fn session() -> (Session, TrackId) {
    let mut s = Session::default();
    let src = SourceId(1);
    let buf = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.1; (END - START) as usize]] };
    s.pool.insert(src, Arc::new(SourceAudio::new(buf)));
    let track = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let clip = s.new_clip_id();
    s.track_mut(track).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(clip, "c", src, 0, START, END - START));
    (s, track)
}

fn set(s: &mut Session, effects: &[(&str, f64)]) {
    let clip = s.tracks[0].clips()[0].id.0;
    for (param, value) in effects {
        s.edit.values.insert(format!("clip_fx.{clip}.{param}"), *value);
    }
}

/// Whether `x` is `dry` made four times as loud (12 dB), from its first sample: the effects' settings, not just a steady level.
fn louder(x: &[f32], dry: &[f32]) -> bool {
    let gain = 10.0f32.powf(12.0 / 20.0);
    x.len() == dry.len() && dry.iter().any(|d| *d != 0.0) && x.iter().zip(dry).all(|(a, d)| (a - d * gain).abs() < 1.0e-4)
}

/// Plays blocks of 256 from `from` for `len` samples.
fn play(e: &mut MixEngine, s: &Session, from: i64, len: i64) -> Vec<f32> {
    let mut out = vec![vec![0.0; 512]; 2];
    let mut heard = Vec::new();
    for pos in (from..from + len).step_by(256) {
        e.render(s, pos, 256, &mut out);
        heard.extend_from_slice(&out[0][..256]);
    }
    heard
}

#[test]
fn a_clip_has_its_effects_from_its_first_sample() {
    for effects in LOUDER {
        let (mut s, track) = session();
        let dry = session().0;
        set(&mut s, effects);
        let whole = render_range(&s, Range::new(0, END), 512);
        let dry_whole = render_range(&dry, Range::new(0, END), 512);
        assert!(louder(&whole[0][START as usize..], &dry_whole[0][START as usize..]), "{effects:?}: a bounce with the clip in it");
        let middle = render_range(&s, Range::new(START + 5_000, END), 512);
        let dry_middle = render_range(&dry, Range::new(START + 5_000, END), 512);
        assert!(louder(&middle[0], &dry_middle[0]), "{effects:?}: a bounce from inside the clip");
        let consolidated = render_clips(&s, track, Range::new(START, END));
        let dry_consolidated = render_clips(&dry, track, Range::new(START, END));
        assert!(louder(&consolidated[0], &dry_consolidated[0]), "{effects:?}: Consolidate with just the clip selected");
    }
}

#[test]
fn effects_changed_before_a_jump_are_all_there_after_it() {
    for effects in LOUDER {
        let (mut s, _) = session();
        set(&mut s, &effects.iter().map(|(k, _)| (*k, 0.0)).collect::<Vec<_>>());
        let mut e = MixEngine::new(48_000.0, 512);
        play(&mut e, &s, START, 5_120);
        set(&mut s, effects);
        e.reset();
        let dry = play(&mut MixEngine::new(48_000.0, 512), &session().0, START, 20_480);
        assert!(louder(&play(&mut e, &s, START, 20_480), &dry), "{effects:?}");
    }
}

#[test]
fn a_jump_into_a_clip_that_has_not_played_yet_has_its_effects() {
    for effects in LOUDER {
        let (mut s, _) = session();
        set(&mut s, effects);
        let mut e = MixEngine::new(48_000.0, 512);
        play(&mut e, &s, 0, 5_120);
        e.reset();
        let dry = play(&mut MixEngine::new(48_000.0, 512), &session().0, START + 5_120, 20_480);
        assert!(louder(&play(&mut e, &s, START + 5_120, 20_480), &dry), "{effects:?}");
    }
}

#[test]
fn effects_changed_after_a_pass_are_all_there_when_the_next_one_reaches_the_clip() {
    for effects in LOUDER {
        let (mut s, _) = session();
        set(&mut s, &effects.iter().map(|(k, _)| (*k, 0.0)).collect::<Vec<_>>());
        let mut e = MixEngine::new(48_000.0, 512);
        play(&mut e, &s, START, 5_120);
        e.reset();
        set(&mut s, effects);
        // Played from before the clip.
        let again = play(&mut e, &s, START - 5_120, 20_480);
        let dry = play(&mut MixEngine::new(48_000.0, 512), &session().0, START - 5_120, 20_480);
        assert!(louder(&again[5_120..], &dry[5_120..]), "{effects:?}");
    }
}

#[test]
fn a_loop_does_not_start_the_effects_over() {
    let (mut s, _) = session();
    set(&mut s, &[("comp.threshold", -40.0), ("comp.ratio", 10.0), ("comp.attack", 50.0)]);
    let mut e = MixEngine::new(48_000.0, 512);
    let first = play(&mut e, &s, START, 20_480);
    let held = *first.last().unwrap();
    assert!(first.iter().any(|x| *x > held * 2.0), "the compressor's attack is heard");
    // The loop goes back to the start of the clip without a reset.
    let again = play(&mut e, &s, START, 20_480);
    assert!(again.iter().all(|x| *x < held * 1.1), "it is heard again: {held}, then {}", again.iter().fold(0.0f32, |m, x| m.max(*x)));
}

#[test]
fn effects_added_while_the_clip_plays_still_glide_in() {
    for effects in LOUDER {
        // The clip never had effects, or it had them in an earlier pass.
        for had_effects in [false, true] {
            let (mut s, _) = session();
            let mut e = MixEngine::new(48_000.0, 512);
            if had_effects {
                set(&mut s, &effects.iter().map(|(k, _)| (*k, 0.0)).collect::<Vec<_>>());
                play(&mut e, &s, START, 5_120);
                s.edit.values.clear();
                e.reset();
            }
            let before = *play(&mut e, &s, START, 5_120).last().unwrap();
            set(&mut s, effects);
            let after = play(&mut e, &s, START + 5_120, 20_480);
            assert!(after[0] < before * 1.5, "{effects:?}, {had_effects}: jumps from {before} to {}", after[0]);
            assert!(after.last().unwrap() > &(before * 3.0), "{effects:?}, {had_effects}: never gets there");
        }
    }
}
