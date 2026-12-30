//! Automation acts where it is drawn on the timeline, also when a plugin makes the sound late.
use craft_audio::AudioBuffer;
use soundcraft_mix::{MixEngine, render_range};
use soundcraft_model::{AutoParam, ChannelFormat, Clip, Insert, Route, SendSlot, Session, SourceAudio, SourceId, TrackId, TrackKind};
use soundcraft_time::Range;
use std::sync::Arc;

const LEN: usize = 4_096;
/// Every curve jumps from one value to another here. Like the delay of the plugin, it is a whole number of blocks, as
/// plugins take their values once per block.
const JUMP: usize = 2_048;
const LATE: usize = 256;
const BLOCK: usize = 64;

/// An audio track with a steady sound that also goes to a return, a VCA Master for it, and a Master.
struct Mix {
    session: Session,
    vox: TrackId,
    aux: TrackId,
    vca: TrackId,
    master: TrackId,
}

fn mix() -> Mix {
    let mut s = Session::default();
    s.edit.click = false;
    s.pool.insert(SourceId(902), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; LEN]] })));
    let bus = s.add_bus("Verb", ChannelFormat::Stereo);
    let vox = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Vox"));
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Return"));
    let vca = s.add_track(TrackKind::Vca, ChannelFormat::Mono, Some("Leads"));
    let master = s.add_track(TrackKind::Master, ChannelFormat::Stereo, Some("Master"));
    let clip = s.new_clip_id();
    let t = s.track_mut(vox).unwrap();
    t.playlist_mut().unwrap().clips.push(Clip::audio(clip, "steady", SourceId(902), 0, 0, LEN as i64));
    t.mixer.input = Route::Hardware("In 1".into());
    t.mixer.input_monitor = true;
    t.mixer.vca = Some(vca.0);
    let mut send = SendSlot::new(Route::Bus(bus));
    send.level_db = -6.0;
    t.mixer.sends[0] = Some(send);
    s.track_mut(aux).unwrap().mixer.input = Route::Bus(bus);
    // Slot A is for the plugin that is late.
    for id in [vox, aux, master] {
        let mut plugin = Insert::new("compressor");
        plugin.params.insert("threshold".into(), 0.0);
        s.track_mut(id).unwrap().mixer.inserts[1] = Some(plugin);
    }
    Mix { session: s, vox, aux, vca, master }
}

/// A plugin that only makes the sound late, by `frames`.
fn delay(frames: usize) -> Insert {
    let mut plugin = Insert::new("compressor");
    plugin.params.insert("ratio".into(), 1.0);
    plugin.params.insert("lookahead".into(), frames as f32 / 48.0);
    plugin
}

/// A curve: its name, its track, its lane and the two values it jumps between.
type Curve = (&'static str, TrackId, AutoParam, [f32; 2]);

fn curves(m: &Mix) -> Vec<Curve> {
    let trim = AutoParam::Plugin { slot: u8::MAX, param: "trim".into() };
    let threshold = AutoParam::Plugin { slot: 1, param: "threshold".into() };
    let db = [-60.0, 0.0];
    vec![
        ("volume", m.vox, AutoParam::Volume, db),
        ("trim", m.vox, trim, db),
        ("mute", m.vox, AutoParam::Mute, [1.0, 0.0]),
        ("pan", m.vox, AutoParam::Pan(0), [-1.0, 1.0]),
        ("send level", m.vox, AutoParam::SendLevel(0), db),
        ("send mute", m.vox, AutoParam::SendMute(0), [1.0, 0.0]),
        ("send pan", m.vox, AutoParam::SendPan(0), [-1.0, 1.0]),
        ("plugin", m.vox, threshold.clone(), [0.0, -40.0]),
        ("volume of the VCA Master", m.vca, AutoParam::Volume, db),
        ("mute of the VCA Master", m.vca, AutoParam::Mute, [1.0, 0.0]),
        ("volume of the return", m.aux, AutoParam::Volume, db),
        ("plugin of the return", m.aux, threshold.clone(), [0.0, -40.0]),
        ("volume of the Master", m.master, AutoParam::Volume, db),
        ("plugin of the Master", m.master, threshold, [0.0, -40.0]),
    ]
}

/// Calls `check` with a name, the session, the session with a [`delay`] of `frames` on each of its tracks, and the curve,
/// for every curve and every one of these tracks.
fn each(frames: usize, check: impl Fn(&str, &Session, &Session, &Curve)) {
    let m = mix();
    for curve in curves(&m) {
        let (name, track, param, [from, to]) = &curve;
        let mut prompt = m.session.clone();
        let lane = prompt.track_mut(*track).unwrap().lane_mut(param);
        lane.set_point(JUMP as i64 - 1, *from);
        lane.set_point(JUMP as i64, *to);
        for (place, on) in [("track", m.vox), ("return", m.aux), ("Master", m.master)] {
            let mut late = prompt.clone();
            late.track_mut(on).unwrap().mixer.inserts[0] = Some(delay(frames));
            check(&format!("{name}, late on the {place}"), &prompt, &late, &curve);
        }
    }
}

/// The first frame that differs, with its two values.
fn differs(a: &[Vec<f32>], b: &[Vec<f32>]) -> Option<(usize, f32, f32)> {
    assert_eq!(a.len(), b.len());
    a.iter().zip(b).flat_map(|(a, b)| a.iter().zip(b).enumerate()).map(|(i, (a, b))| (i, *a, *b)).find(|(_, a, b)| (a - b).abs() > 1e-4)
}

#[test]
fn a_curve_acts_where_it_is_drawn_behind_a_plugin_that_is_late() {
    each(LATE, |what, prompt, late, _| {
        // From the start, and from the jump on: the first sound has the new value then.
        for start in [0, JUMP as i64] {
            let [want, got] = [prompt, late].map(|s| render_range(s, Range::new(start, LEN as i64), BLOCK));
            assert!(start > 0 || want.iter().any(|c| (c[JUMP - 1] - c[JUMP + 1_500]).abs() > 0.05), "{what}: the curve is heard");
            assert_eq!(differs(&want, &got), None, "{what}, from {start}");
        }
    });
}

/// What a return still plays then is as late as what went in last.
#[test]
fn a_curve_of_a_return_acts_where_it_is_drawn_when_nothing_goes_into_it_any_more() {
    let mut m = mix();
    let silent = (JUMP + 2 * BLOCK) as i64;
    let send = m.session.track_mut(m.vox).unwrap().lane_mut(&AutoParam::SendLevel(0));
    send.set_point(silent - 1, 0.0);
    send.set_point(silent, -144.0);
    // It holds the sound from around the jump until long after the send went silent.
    let aux = m.session.track_mut(m.aux).unwrap();
    aux.mixer.inserts[0] = Some(delay(2 * LATE));
    let volume = aux.lane_mut(&AutoParam::Volume);
    volume.set_point(JUMP as i64 - 1, -60.0);
    volume.set_point(JUMP as i64, 0.0);
    let mut late = m.session.clone();
    late.track_mut(m.vox).unwrap().mixer.inserts[0] = Some(delay(LATE));
    let [want, got] = [&m.session, &late].map(|s| render_range(s, Range::new(0, LEN as i64), BLOCK));
    assert!(want[0][JUMP] > want[0][JUMP - 1] + 0.05, "the jump is heard");
    assert_eq!(differs(&want, &got), None);
}

/// The same after its input is taken away while it plays.
#[test]
fn a_curve_of_a_return_acts_where_it_is_drawn_after_its_input_is_taken_away() {
    let mut m = mix();
    let aux = m.session.track_mut(m.aux).unwrap();
    aux.mixer.inserts[0] = Some(delay(LATE));
    let volume = aux.lane_mut(&AutoParam::Volume);
    volume.set_point(JUMP as i64 - 1, -60.0);
    volume.set_point(JUMP as i64, 0.0);
    let [want, got] = [0, LATE].map(|by| {
        let mut s = m.session.clone();
        if by > 0 {
            s.track_mut(m.vox).unwrap().mixer.inserts[0] = Some(delay(by));
        }
        let heard = play(s, |at, s| {
            if at == JUMP + 2 * BLOCK + by {
                s.track_mut(m.aux).unwrap().mixer.input = Route::None;
            }
        });
        heard.iter().map(|c| c[LATE + by..LEN - LATE + by].to_vec()).collect::<Vec<_>>()
    });
    assert!(want[0][JUMP] > want[0][JUMP - 1] + 0.05, "the jump is heard");
    assert_eq!(differs(&want, &got), None);
}

/// Stopping empties the return, too. What it plays then with nothing going into it, a tone of its own, is not late.
#[test]
fn a_curve_of_a_return_acts_where_it_is_drawn_when_nothing_went_into_it_since_a_stop() {
    let mut m = mix();
    m.session.track_mut(m.vox).unwrap().mixer.inserts[0] = Some(delay(LATE));
    let aux = m.session.track_mut(m.aux).unwrap();
    aux.mixer.inserts[0] = Some(Insert::new("signal_generator"));
    let volume = aux.lane_mut(&AutoParam::Volume);
    volume.set_point(JUMP as i64 - 1, -60.0);
    volume.set_point(JUMP as i64, 0.0);
    let mut muted = m.session.clone();
    muted.track_mut(m.vox).unwrap().mixer.sends[0].as_mut().unwrap().mute = true;
    let [want, got] = [false, true].map(|played_before| {
        let mut eng = MixEngine::new(48_000.0, BLOCK);
        let mut out = vec![vec![0.0f32; BLOCK]; 2];
        if played_before {
            eng.render(&m.session, 0, BLOCK, &mut out);
            eng.reset();
        }
        for at in [JUMP - BLOCK, JUMP] {
            eng.render(&muted, at as i64, BLOCK, &mut out);
        }
        out
    });
    assert!(want.iter().flatten().any(|x| x.abs() > 0.05), "the tone is heard");
    assert_eq!(differs(&want, &got), None);
}

/// A send that its mute lane holds shut puts nothing into the return, like one muted without a lane. A tone of the
/// return's own isn't late after the input is taken away.
#[test]
fn a_curve_of_a_return_acts_where_it_is_drawn_when_a_mute_lane_let_nothing_into_it() {
    let mut m = mix();
    m.session.track_mut(m.vox).unwrap().mixer.inserts[0] = Some(delay(LATE));
    let aux = m.session.track_mut(m.aux).unwrap();
    aux.mixer.inserts[0] = Some(Insert::new("signal_generator"));
    let volume = aux.lane_mut(&AutoParam::Volume);
    volume.set_point(JUMP as i64 - 1, -60.0);
    volume.set_point(JUMP as i64, 0.0);
    let mut muted = m.session.clone();
    muted.track_mut(m.vox).unwrap().mixer.sends[0].as_mut().unwrap().mute = true;
    let mut by_lane = m.session.clone();
    by_lane.track_mut(m.vox).unwrap().lane_mut(&AutoParam::SendMute(0)).set_point(0, 1.0);
    let [want, got] = [muted, by_lane].map(|s| {
        play(s, |at, s| {
            if at == 2 * LATE {
                s.track_mut(m.aux).unwrap().mixer.input = Route::None;
            }
        })
    });
    assert!(want.iter().flatten().any(|x| x.abs() > 0.05), "the tone is heard");
    assert_eq!(differs(&want, &got), None);
}

/// The mute lane of the track silences what the track sends after its fader, or plays into the return by its output, so
/// nothing goes in: the return's own tone isn't late after the input is taken away.
#[test]
fn a_curve_of_a_return_acts_where_it_is_drawn_when_a_mute_lane_of_the_track_let_nothing_into_it() {
    for by_output in [false, true] {
        let mut m = mix();
        let bus = m.session.busses[0].id;
        let vox = m.session.track_mut(m.vox).unwrap();
        vox.mixer.inserts[0] = Some(delay(LATE));
        if by_output {
            vox.mixer.sends[0] = None;
            vox.mixer.output = Route::Bus(bus);
        }
        let aux = m.session.track_mut(m.aux).unwrap();
        aux.mixer.inserts[0] = Some(Insert::new("signal_generator"));
        let volume = aux.lane_mut(&AutoParam::Volume);
        volume.set_point(JUMP as i64 - 1, -60.0);
        volume.set_point(JUMP as i64, 0.0);
        // Nothing is sent or played into the return, as with the track silent from the start.
        let mut nothing = m.session.clone();
        let mixer = &mut nothing.track_mut(m.vox).unwrap().mixer;
        // Leave the late track on Main in the send case. Removing that
        // route changes the generator's output delay when the Aux disconnects.
        if by_output {
            mixer.output = Route::None;
        } else {
            mixer.mute = true;
            mixer.sends[0].as_mut().unwrap().mute = true;
        }
        let mut by_lane = m.session.clone();
        by_lane.track_mut(m.vox).unwrap().lane_mut(&AutoParam::Mute).set_point(0, 1.0);
        let [want, got] = [nothing, by_lane].map(|s| {
            play(s, |at, s| {
                if at == 2 * LATE {
                    s.track_mut(m.aux).unwrap().mixer.input = Route::None;
                }
            })
        });
        assert!(want.iter().flatten().any(|x| x.abs() > 0.05), "the tone is heard, by output {by_output}");
        assert_eq!(differs(&want, &got), None, "by output {by_output}");
    }
}

/// Two returns, of which one plays into the other, too, and is late. The mute lane shuts the send to the second one where
/// its volume jumps. Playback has other blocks than a bounce, but sounds the same.
#[test]
fn a_mute_lane_on_a_send_sounds_the_same_in_a_bounce_as_in_playback() {
    let mut m = mix();
    let s = &mut m.session;
    let reverb = Route::Bus(s.busses[0].id);
    let bus = Route::Bus(s.add_bus("Echo", ChannelFormat::Stereo));
    let echo = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Echo"));
    let e = &mut s.track_mut(echo).unwrap().mixer;
    (e.input, e.output, e.inserts[0]) = (bus.clone(), reverb, Some(delay(LATE)));
    let cut = JUMP as i64 + 10;
    let vox = s.track_mut(m.vox).unwrap();
    vox.mixer.output = Route::None;
    let mut send = SendSlot::new(bus);
    send.level_db = 0.0;
    vox.mixer.sends[1] = Some(send);
    let mute = vox.lane_mut(&AutoParam::SendMute(0));
    mute.set_point(0, 0.0);
    mute.set_point(cut, 1.0);
    let volume = s.track_mut(m.aux).unwrap().lane_mut(&AutoParam::Volume);
    volume.set_point(cut - 1, -60.0);
    volume.set_point(cut, 0.0);
    let [played, bounced] = [BLOCK, 1_024].map(|block| render_range(s, Range::new(0, LEN as i64), block));
    assert!(played[0][LEN - 1] > played[0][0] + 0.05, "the jump is heard");
    assert_eq!(differs(&played, &bounced), None);
}

/// The level of a send is read at every sample, so it may move anywhere in a block, by any delay.
#[test]
fn a_moving_send_level_acts_where_it_is_drawn_behind_a_plugin_that_is_late() {
    let m = mix();
    let mut prompt = m.session.clone();
    let lane = prompt.track_mut(m.vox).unwrap().lane_mut(&AutoParam::SendLevel(0));
    for (at, db) in [(1_000, -24.0), (1_700, 0.0), (1_701, -12.0), (3_000, 6.0)] {
        lane.set_point(at, db);
    }
    let mut late = prompt.clone();
    late.track_mut(m.vox).unwrap().mixer.inserts[0] = Some(delay(100));
    let [want, got] = [&prompt, &late].map(|s| render_range(s, Range::new(0, LEN as i64), BLOCK));
    assert_eq!(differs(&want, &got), None);
}

/// The end of a loop is still on its way through the plugin when its start is reached again.
#[test]
fn what_is_still_on_its_way_at_a_jump_is_not_played_with_the_curve_before_the_new_position() {
    each(LATE, |what, _, late, (_, track, param, [_, to])| {
        let mut flat = late.clone();
        let lane = flat.track_mut(*track).unwrap().lane_mut(param);
        lane.points.clear();
        lane.set_point(0, *to);
        let [want, got] = [&flat, late].map(|s| {
            let mut eng = MixEngine::new(48_000.0, BLOCK);
            let mut heard = vec![Vec::new(); 2];
            for i in 0..64 {
                let mut out = vec![vec![0.0f32; BLOCK]; 2];
                eng.render(s, (JUMP + i % 16 * BLOCK) as i64, BLOCK, &mut out);
                heard.iter_mut().zip(out).for_each(|(h, o)| h.extend(o));
            }
            heard
        });
        assert!(want.iter().flatten().any(|x| *x > 0.05), "{what}: it sounds");
        assert_eq!(differs(&want, &got), None, "{what}");
    });
}

/// The pan is read on a grid of 64 samples, which the new position need not be on.
#[test]
fn what_is_still_on_its_way_at_a_jump_is_not_panned_as_before_the_new_position() {
    let mut m = mix();
    let to = JUMP as i64 + 40;
    let t = m.session.track_mut(m.vox).unwrap();
    t.mixer.sends[0] = None;
    t.mixer.inserts[0] = Some(delay(LATE));
    let lane = t.lane_mut(&AutoParam::Pan(0));
    lane.set_point(to - 1, -1.0);
    lane.set_point(to, 1.0);
    let mut eng = MixEngine::new(48_000.0, BLOCK);
    let mut out = vec![vec![0.0f32; BLOCK]; 2];
    for at in (0..2 * LATE as i64).step_by(BLOCK).chain([to]) {
        eng.render(&m.session, at, BLOCK, &mut out);
    }
    let loudest = |c: &[f32]| c.iter().fold(0.0f32, |m, x| m.max(x.abs()));
    assert!(loudest(&out[0]) < 1e-4 && loudest(&out[1]) > 0.05, "left {}, right {}", loudest(&out[0]), loudest(&out[1]));
}

/// Stopping empties the plugin, so all that is heard then is from the place where playback goes on. The delay is shorter
/// than a block, for the first block to have sound.
#[test]
fn playback_that_goes_on_where_it_stopped_starts_with_the_values_there() {
    each(48, |what, _, late, _| {
        let first_block = |stopped_there: bool| {
            let mut eng = MixEngine::new(48_000.0, BLOCK);
            let mut out = vec![vec![0.0f32; BLOCK]; 2];
            if stopped_there {
                for at in (0..JUMP as i64).step_by(BLOCK) {
                    eng.render(late, at, BLOCK, &mut out);
                }
                eng.reset();
            }
            eng.render(late, JUMP as i64, BLOCK, &mut out);
            out
        };
        let [want, got] = [false, true].map(first_block);
        assert!(want.iter().flatten().any(|x| *x > 0.01), "{what}: it sounds");
        assert_eq!(differs(&want, &got), None, "{what}");
    });
}

/// The playhead stands still then, for the whole block, and the sound is the live input: nothing from before the playhead
/// is on its way through the plugin, and what the curve does after the playhead isn't reached.
#[test]
fn while_stopped_a_monitored_input_gets_the_values_at_the_playhead() {
    each(LATE, |what, prompt, late, (_, track, param, [from, to])| {
        for (at, value) in [(JUMP, to), (JUMP - 10, from)] {
            let mut flat = prompt.clone();
            let lane = flat.track_mut(*track).unwrap().lane_mut(param);
            lane.points.clear();
            lane.set_point(0, *value);
            let [want, prompt, late] = [&flat, prompt, late].map(|s| {
                let mut eng = MixEngine::new(48_000.0, BLOCK);
                eng.monitor_only = true;
                eng.input = vec![vec![0.25; BLOCK]];
                let mut out = vec![vec![0.0f32; BLOCK]; 2];
                for _ in 0..200 {
                    eng.render(s, at as i64, BLOCK, &mut out);
                }
                out
            });
            assert!(at < JUMP || want.iter().flatten().any(|x| *x > 0.01), "{what}: the input is heard");
            assert_eq!(differs(&want, &prompt), None, "{what}, at {at}, without the plugin");
            assert_eq!(differs(&want, &late), None, "{what}, at {at}");
        }
    });
}

/// The playhead stands still, and the ramp from the fader's old level to its new one goes on.
#[test]
fn while_stopped_a_moved_fader_ramps_behind_a_plugin_that_is_late() {
    let m = mix();
    let mut late = m.session.clone();
    late.track_mut(m.vox).unwrap().mixer.inserts[0] = Some(delay(LATE));
    let [want, got] = [m.session, late].map(|mut s| {
        let mut eng = MixEngine::new(48_000.0, BLOCK);
        eng.monitor_only = true;
        eng.input = vec![vec![0.25; BLOCK]];
        let mut out = vec![vec![0.0f32; BLOCK]; 2];
        for _ in 0..200 {
            eng.render(&s, 0, BLOCK, &mut out);
        }
        s.track_mut(m.vox).unwrap().mixer.volume_db = -12.0;
        eng.render(&s, 0, BLOCK, &mut out);
        out
    });
    assert!(want[0][0] > want[0][BLOCK / 2] + 0.05 && want[0][BLOCK / 2] > want[0][BLOCK - 1] + 0.05, "it ramps");
    assert_eq!(differs(&want, &got), None);
}

/// A fader ramps from its old level to its new one also while a curve jumps on the same track, and the jump stays where
/// it is heard.
#[test]
fn a_moved_vca_ramps_beside_a_curve_behind_a_plugin_that_is_late() {
    let mut m = mix();
    let lane = m.session.track_mut(m.vox).unwrap().lane_mut(&AutoParam::Volume);
    lane.set_point(JUMP as i64 - 1, -20.0);
    lane.set_point(JUMP as i64, 0.0);
    let mut late = m.session.clone();
    late.track_mut(m.vox).unwrap().mixer.inserts[0] = Some(delay(LATE));
    // The fader is moved when the jump is heard, so both mixes play the same, one of them later.
    let [want, got] = [(m.session, 0), (late, LATE)].map(|(mut s, by)| {
        let mut eng = MixEngine::new(48_000.0, BLOCK);
        let mut heard = vec![Vec::new(); 2];
        for at in (0..JUMP + by + 4 * BLOCK).step_by(BLOCK) {
            if at == JUMP + by {
                s.track_mut(m.vca).unwrap().mixer.volume_db = -12.0;
            }
            let mut out = vec![vec![0.0f32; BLOCK]; 2];
            eng.render(&s, at as i64, BLOCK, &mut out);
            heard.iter_mut().zip(out).for_each(|(h, o)| h.extend(o));
        }
        heard.iter().map(|c| c[by + JUMP - BLOCK..].to_vec()).collect::<Vec<_>>()
    });
    let left = &want[0];
    assert!(left[BLOCK] > left[BLOCK - 1] + 0.05 && left[BLOCK] > left[2 * BLOCK - 1] + 0.05, "it jumps up, then ramps down");
    assert_eq!(differs(&want, &got), None);
}

/// A host writes the moves made during playback by it.
#[test]
fn the_meters_tell_how_late_the_sound_is_at_the_fader_and_at_the_sends() {
    let mut m = mix();
    let s = &mut m.session;
    let bus = s.busses[0].id;
    // A track without a delay, whose sends and output wait for the others.
    let dry = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Dry"));
    for (slot, pre_fader) in [(0, false), (1, true)] {
        let mut send = SendSlot::new(Route::Bus(bus));
        send.pre_fader = pre_fader;
        s.track_mut(dry).unwrap().mixer.sends[slot] = Some(send);
    }
    for id in [m.vox, m.aux, m.master] {
        s.track_mut(id).unwrap().mixer.inserts[0] = Some(delay(LATE));
    }
    // Path compensation waits after the dry taps, at the destination.
    // Strip fallback delays the dry audio before evaluating the sends.
    for fallback in [false, true] {
        let mut eng = MixEngine::new(48_000.0, BLOCK);
        if fallback {
            eng.set_path_pdc_controlled();
        }
        let mut out = vec![vec![0.0f32; BLOCK]; 2];
        for block in 0..=LATE / BLOCK {
            eng.render(s, (block * BLOCK) as i64, BLOCK, &mut out);
            let late = |id| {
                let late = eng.meters[&id].late;
                [late.fader, late.pre_fader_sends, late.post_fader_sends]
            };
            let delay = LATE as i64;
            assert_eq!(late(m.vox), [delay; 3]);
            assert_eq!(late(dry), if fallback { [0, delay, delay] } else { [0; 3] });
            // The return follows its bus plus its own insert even during preroll.
            assert_eq!(late(m.aux)[0], 2 * delay);
            assert_eq!(late(m.master)[0], 3 * delay);
            // An insert gets the sound the plugins before it made late; its own delay comes after its knobs.
            let inserts = |id| eng.meters[&id].late.inserts[..2].to_vec();
            assert_eq!(inserts(m.vox), [0, delay]);
            assert_eq!(inserts(dry), [0, 0]);
            assert_eq!(inserts(m.aux), [delay, 2 * delay]);
            assert_eq!(inserts(m.master), [2 * delay, 3 * delay]);
        }
    }
}

#[test]
fn return_tails_and_their_folder_follow_the_drawn_cut() {
    const ECHO: usize = 12_000;
    const CUT: usize = 18_000;
    let mut s = Session::default();
    s.edit.click = false;
    let input = s.add_bus("Echo input", ChannelFormat::Stereo);
    let group = s.add_bus("Group", ChannelFormat::Stereo);
    let [source, other, voice] = ["Source", "Latency", "Voice"].map(|name| s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some(name)));
    for (id, key, ch, len) in [(source, SourceId(901), 0, ECHO), (voice, SourceId(902), 1, 2 * ECHO)] {
        let mut channels = vec![vec![0.; len]; 2];
        channels[ch].fill(0.25);
        s.pool.insert(key, Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels })));
        let clip = s.new_clip_id();
        s.track_mut(id).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(clip, "steady", key, 0, 0, len as i64));
    }
    for id in [source, other] {
        let mixer = &mut s.track_mut(id).unwrap().mixer;
        mixer.output = Route::None;
        mixer.sends[0] = Some(SendSlot { level_db: 0., ..SendSlot::new(Route::Bus(input)) });
    }
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Echo"));
    let mut echo = Insert::new("mod_delay");
    echo.params.insert("feedback".into(), 90.);
    let mixer = &mut s.track_mut(aux).unwrap().mixer;
    mixer.input = Route::Bus(input);
    mixer.inserts[0] = Some(echo);
    // The left channel carries only the echo after frame 12,000. The right
    // carries a steady voice whose clock must survive a join with that tail.
    for (folder, param, count, pdc) in [
        (false, AutoParam::Mute, 0, true),
        (false, AutoParam::Mute, 1, false),
        (false, AutoParam::Mute, 1, true),
        (false, AutoParam::Volume, 5, true),
        (true, AutoParam::Mute, 1, true),
    ] {
        let mut doc = s.clone();
        doc.edit.delay_compensation = pdc;
        for slot in &mut doc.track_mut(other).unwrap().mixer.inserts[..count] {
            *slot = Some(delay(480));
        }
        let target = if folder {
            for id in [aux, voice] {
                doc.track_mut(id).unwrap().mixer.output = Route::Bus(group);
            }
            let id = doc.add_track(TrackKind::Folder, ChannelFormat::Stereo, Some("Group"));
            doc.track_mut(id).unwrap().mixer.input = Route::Bus(group);
            id
        } else {
            aux
        };
        let lane = doc.track_mut(target).unwrap().lane_mut(&param);
        lane.set_point(CUT as i64 - 1, 0.);
        lane.set_point(CUT as i64, if param == AutoParam::Mute { 1. } else { -90. });
        let out = render_range(&doc, Range::new(0, 2 * ECHO as i64), BLOCK);
        let ends = [0, 1].map(|ch| out[ch].iter().rposition(|x| x.abs() > 0.02));
        assert_eq!(ends, [Some(CUT - 1), Some(if folder { CUT - 1 } else { 2 * ECHO - 1 })], "{folder} {param:?} {count} {pdc}");
    }
}

/// The track and its return in a folder, whose volume jumps.
fn in_a_folder() -> Mix {
    let mut m = mix();
    let s = &mut m.session;
    let bus = Route::Bus(s.add_bus("Stem", ChannelFormat::Stereo));
    let folder = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, Some("Stem"));
    let f = s.track_mut(folder).unwrap();
    f.mixer.input = bus.clone();
    let volume = f.lane_mut(&AutoParam::Volume);
    volume.set_point(JUMP as i64 - 1, -60.0);
    volume.set_point(JUMP as i64, 0.0);
    for id in [m.vox, m.aux] {
        s.track_mut(id).unwrap().mixer.output = bus.clone();
    }
    m
}

/// A return that nothing is sent to has no say in where the curves of its folder act: the track in there plays on.
#[test]
fn a_curve_of_a_folder_acts_where_it_is_drawn_also_with_a_return_in_it_that_gets_nothing() {
    let mut m = in_a_folder();
    m.session.track_mut(m.vox).unwrap().mixer.sends[0].as_mut().unwrap().mute = true;
    for (by_send, input) in [(false, true), (true, true), (false, false), (true, false)] {
        let mut prompt = m.session.clone();
        if !input {
            prompt.track_mut(m.aux).unwrap().mixer.input = Route::None;
        }
        if by_send {
            let mixer = &mut prompt.track_mut(m.aux).unwrap().mixer;
            let mut send = SendSlot::new(std::mem::replace(&mut mixer.output, Route::Main));
            send.level_db = 0.0;
            mixer.sends[0] = Some(send);
        }
        let mut late = prompt.clone();
        late.track_mut(m.vox).unwrap().mixer.inserts[0] = Some(delay(LATE));
        let [want, got] = [&prompt, &late].map(|s| render_range(s, Range::new(0, LEN as i64), BLOCK));
        assert!(want[0][JUMP] > want[0][JUMP - 1] + 0.05, "the jump is heard");
        assert_eq!(differs(&want, &got), None, "the return plays into the folder by a send: {by_send}, it has an input: {input}");
    }
}

/// Plays `s` from the start, block by block. Before each block, `edit` gets its position and may change the session.
fn play(s: Session, edit: impl Fn(usize, &mut Session)) -> Vec<Vec<f32>> {
    play_with_fallback(s, false, edit)
}

fn play_with_fallback(mut s: Session, fallback: bool, edit: impl Fn(usize, &mut Session)) -> Vec<Vec<f32>> {
    let mut eng = MixEngine::new(48_000.0, BLOCK);
    if fallback {
        eng.set_path_pdc_controlled();
    }
    let mut heard = vec![Vec::new(); 2];
    for at in (0..LEN).step_by(BLOCK) {
        edit(at, &mut s);
        let mut out = vec![vec![0.0f32; BLOCK]; 2];
        eng.render(&s, at as i64, BLOCK, &mut out);
        heard.iter_mut().zip(out).for_each(|(h, o)| h.extend(o));
    }
    heard
}

/// The return keeps the delay of what went in last. When the plugin that made it late is switched off, the track isn't late
/// any more, and the curves of the folder go by the track.
#[test]
fn a_curve_of_a_folder_acts_where_it_is_drawn_after_a_late_plugin_is_switched_off_beside_a_silent_return() {
    let mut m = in_a_folder();
    for id in [m.vox, m.aux] {
        m.session.track_mut(id).unwrap().mixer.inserts[0] = Some(delay(LATE));
    }
    for input_taken in [false, true] {
        let [want, got] = [0, 2 * LATE].map(|off_from| {
            play(m.session.clone(), |at, s| {
                let silent = at >= 2 * LATE;
                if silent && input_taken {
                    s.track_mut(m.aux).unwrap().mixer.input = Route::None;
                }
                let vox = &mut s.track_mut(m.vox).unwrap().mixer;
                vox.inserts[0].as_mut().unwrap().bypass = at >= off_from;
                vox.sends[0].as_mut().unwrap().mute = silent && !input_taken;
            })
        });
        let [want, got] = [want, got].map(|heard| heard.iter().map(|c| c[JUMP..].to_vec()).collect::<Vec<_>>());
        assert!(want[0][LEN - JUMP - 1] > want[0][0] + 0.05, "the jump is heard");
        assert_eq!(differs(&want, &got), None, "the return has no input any more: {input_taken}");
    }
}

/// When nothing else plays into the folder, its curves go by the return. This one plays a tone of its own, which a plugin
/// makes late from some block on.
#[test]
fn a_curve_of_a_folder_acts_where_it_is_drawn_when_only_a_return_that_gets_nothing_plays_into_it() {
    let mut m = in_a_folder();
    let vox = &mut m.session.track_mut(m.vox).unwrap().mixer;
    (vox.output, vox.mute) = (Route::Main, true);
    let aux = &mut m.session.track_mut(m.aux).unwrap().mixer;
    (aux.inserts[0], aux.inserts[1]) = (Some(Insert::new("signal_generator")), Some(delay(LATE)));
    // The prepared path counts this single insert once. The legacy
    // renderer also waits at the folder. Compare the entire waveform in both.
    for (fallback, wait) in [(false, LATE), (true, 2 * LATE)] {
        // The folder waits as long as its slowest return.
        let [want, got] = [(LEN, 0), (2 * LATE, wait)].map(|(late_from, by)| {
            let heard = play_with_fallback(m.session.clone(), fallback, |at, s| {
                s.track_mut(m.aux).unwrap().mixer.inserts[1].as_mut().unwrap().bypass = at < late_from;
            });
            heard.iter().map(|c| c[by + JUMP - BLOCK..by + LEN - 2 * LATE].to_vec()).collect::<Vec<_>>()
        });
        let loudest = |sound: &[f32]| sound.iter().fold(0.0f32, |m, x| m.max(x.abs()));
        assert!(loudest(&want[0][BLOCK..]) > loudest(&want[0][..BLOCK]) + 0.05, "the jump is heard");
        assert_eq!(differs(&want, &got), None);
    }
}

/// Nor has one that is frozen: its render plays, but nothing goes into it. Without delay compensation the track is late
/// and the render isn't.
#[test]
fn a_curve_of_a_folder_acts_on_the_same_sound_when_a_return_in_it_that_gets_nothing_is_frozen() {
    let mut m = in_a_folder();
    let vox = &mut m.session.track_mut(m.vox).unwrap().mixer;
    // A monitored track has the return play live.
    vox.input_monitor = false;
    vox.sends[0].as_mut().unwrap().mute = true;
    vox.inserts[0] = Some(delay(LATE));
    for compensated in [true, false] {
        m.session.edit.delay_compensation = compensated;
        let mut frozen = m.session.clone();
        super::freeze::freeze(&mut frozen, m.aux);
        let [want, got] = [&m.session, &frozen].map(|s| render_range(s, Range::new(0, LEN as i64), BLOCK));
        assert!(want[0][JUMP + LATE] > want[0][JUMP - 1] + 0.05, "the jump is heard");
        assert_eq!(differs(&want, &got), None, "compensated: {compensated}");
    }
}
