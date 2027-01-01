//! Track › Commit puts a new track, which plays the sound behind the old one's inserts, in the old one's place in the mix.
use craft_audio::AudioBuffer;
use serde_json::{Value, json};
use soundcraft_engine::{Engine, io};
use soundcraft_midi::{Note, Sequence};
use soundcraft_model::{AutoParam, ChannelFormat, Clip, FileFormat, Insert, Session, TrackKind};
use soundcraft_time::{Range, SampleRate};

const FRAMES: usize = 4_096;

/// "Vox", with an insert and a send to a return, and "Band" beside it.
fn session(format: ChannelFormat) -> Engine {
    let mut s = Session::new("Commit", SampleRate::new(8_000).unwrap());
    for (n, (name, format)) in [("Vox", format), ("Band", ChannelFormat::Mono)].into_iter().enumerate() {
        let track = s.add_track(TrackKind::Audio, format, Some(name));
        let channels = (0..format.channels()).map(|ch| (0..FRAMES).map(|i| (((i * (n + ch + 3)) % 31) as f32 - 15.0) / 60.0).collect()).collect();
        let source = io::add_source(&mut s, name, AudioBuffer { sample_rate: 8_000, channels }, None, FileFormat::Wav);
        let clip = Clip::audio(s.new_clip_id(), name, source, 0, 0, FRAMES as i64);
        s.track_mut(track).unwrap().playlist_mut().unwrap().clips.push(clip);
    }
    let mut e = Engine::new(s);
    run(
        &mut e,
        &[
            ("mix.new_bus", json!({"name": "Verb"})),
            ("track.new", json!({"kind": "aux", "name": "Return"})),
            ("track.input", json!({"tracks": ["Return"], "input": "Verb"})),
            ("mix.send", json!({"track": "Vox", "slot": 0, "bus": "Verb", "level_db": -12.0})),
            ("mix.insert", json!({"track": "Vox", "slot": 0, "plugin": "invert"})),
        ],
    );
    e
}

/// The same, but "Vox" is a mono instrument track, whose sound moves between left and right.
fn mono_instrument() -> Engine {
    let mut s = session(ChannelFormat::Mono).session().clone();
    let note = Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: 0, length: 960 };
    let clip = Clip::midi(s.new_clip_id(), "Vox", 0, FRAMES as i64, Sequence { notes: vec![note], ..Default::default() });
    let track = s.tracks.iter_mut().find(|t| t.name == "Vox").unwrap();
    track.kind = TrackKind::Instrument;
    track.instrument = Some(Insert::new("subtractive_synth"));
    track.mixer.inserts[2] = Some(Insert::new("auto_pan"));
    track.playlist_mut().unwrap().clips = vec![clip];
    Engine::new(s)
}

fn run(e: &mut Engine, steps: &[(&str, Value)]) {
    for (id, params) in steps {
        e.execute(id, params).unwrap_or_else(|err| panic!("{id} {params}: {err}"));
    }
}

/// A line from `from` to `to` on a lane of "Vox".
fn line(param: &str, from: f64, to: f64) -> Vec<(&'static str, Value)> {
    let point = |at: usize, value: f64| ("automation.set_point", json!({"track": "Vox", "param": param, "at": at, "value": value}));
    vec![point(0, from), point(FRAMES - 1, to)]
}

/// Whether the mixes of two sessions differ by more than the 0.01 dB that Commit adds to a mono track
/// (docs/commit-multichannel.md).
fn far_apart(a: &Engine, b: &Engine) -> bool {
    far_apart_in_blocks(a, b, 1_024)
}

fn far_apart_in_blocks(a: &Engine, b: &Engine, block: usize) -> bool {
    let mix = |e: &Engine| {
        let mut mix = soundcraft_mix::render_range(e.session(), Range::new(0, FRAMES as i64), block);
        // It goes on past the range for a delay that went up on the way.
        mix.iter_mut().for_each(|channel| channel.truncate(FRAMES));
        let mix = mix.concat();
        assert!(mix.iter().all(|x| x.is_finite()), "a sample that is no number differs from nothing");
        mix
    };
    mix(a).iter().zip(mix(b)).any(|(a, b)| (a - b).abs() > 1e-3)
}

#[test]
fn the_mix_sounds_the_same_after_commit() {
    let vox = |id: &'static str, params: Value| {
        let mut params = params;
        params["track"] = json!("Vox");
        (id, params)
    };
    // The mixer reads the pan at sample 2048.
    let steep = [(2_047, -0.5), (2_049, 1.0)].map(|(at, pan)| vox("automation.set_point", json!({"param": "pan", "at": at, "value": pan})));
    let vca = || vec![("track.new", json!({"kind": "vca", "name": "Leads"})), ("track.vca", json!({"tracks": ["Vox"], "vca": "Leads"}))];
    let settings = [
        ("as it is", vec![]),
        ("input trim", vec![vox("mix.trim", json!({"db": -6.0}))]),
        ("polarity", vec![vox("mix.phase_invert", json!({"value": true}))]),
        ("volume", vec![vox("mix.volume", json!({"db": -9.0}))]),
        ("pan", vec![vox("mix.pan", json!({"index": 0, "pan": -0.4}))]),
        ("mute", vec![vox("mix.mute", json!({"value": true}))]),
        ("solo", vec![vox("mix.solo", json!({"value": true}))]),
        ("Solo Safe", vec![vox("mix.solo_safe", json!({"value": true})), ("mix.solo", json!({"track": "Band", "value": true}))]),
        ("VCA Master", [vca(), vec![("mix.volume", json!({"track": "Leads", "db": -12.0}))]].concat()),
        ("VCA Master that is muted", [vca(), vec![("mix.mute", json!({"track": "Leads", "value": true}))]].concat()),
        ("volume automation", line("volume", -30.0, 0.0)),
        ("trim automation", line("plugin:255:trim", -20.0, 0.0)),
        ("pan automation", line("pan", -1.0, 1.0)),
        ("pan automation that is steep in the middle", steep.to_vec()),
        ("mute automation", line("mute", 0.0, 1.0)),
        ("send automation", line("send_a_level", -60.0, 6.0)),
        ("automation that is off", [line("volume", -30.0, 0.0), vec![vox("mix.automation_mode", json!({"mode": "off"}))]].concat()),
        ("automation of the insert", [vec![vox("mix.insert", json!({"slot": 1, "plugin": "gain"}))], line("plugin:b:gain", -30.0, 0.0)].concat()),
    ];
    let tracks = [("mono", session(ChannelFormat::Mono)), ("stereo", session(ChannelFormat::Stereo)), ("mono instrument", mono_instrument())];
    for (track, start) in tracks {
        for (what, steps) in &settings {
            let mut before = Engine::new(start.session().clone());
            run(&mut before, steps);
            let mut after = Engine::new(before.session().clone());
            run(&mut after, &[("track.commit", json!({"tracks": ["Vox"]}))]);
            assert!(!far_apart(&before, &after), "{track} track, {what}");
        }
    }
}

/// The new clip then has the delay of the inserts in it, so what was drawn for the sound of a send moves along.
#[test]
fn the_sends_sound_the_same_after_commit_without_delay_compensation() {
    let point = |param: &str, at: usize, value: f64| ("automation.set_point", json!({"track": "Vox", "param": param, "at": at, "value": value}));
    for format in [ChannelFormat::Mono, ChannelFormat::Stereo] {
        let mut before = session(format);
        run(
            &mut before,
            &[
                ("setup.playback_engine", json!({"delay_compensation": false})),
                ("mix.insert", json!({"track": "Vox", "slot": 1, "plugin": "maximizer"})),
                point("send_a_pan", 1_000, -1.0),
                point("send_a_pan", 1_001, 1.0),
                point("send_a_mute", 0, 0.0),
                point("send_a_mute", 2_000, 1.0),
            ],
        );
        let mut after = Engine::new(before.session().clone());
        run(&mut after, &[("track.commit", json!({"tracks": ["Vox"]}))]);
        assert!(!far_apart(&before, &after), "{} track", format.label());
    }
}

/// The mixer reads a curve where the sound comes from on the timeline, and that is where the sound is in the new clip. So
/// the points stay where they were drawn. Without Delay Compensation the clip is late, and they move along.
#[test]
fn the_curves_sound_the_same_after_commit_behind_a_late_insert() {
    // Steep, so that a few samples are heard.
    let steps = |param: &str, from: f64, to: f64| {
        let point = |at: usize, value: f64| ("automation.set_point", json!({"track": "Vox", "param": param, "at": at, "value": value}));
        [point(2_000, from), point(2_016, to)]
    };
    let curves = [
        ("volume", steps("volume", -30.0, 0.0)),
        ("trim", steps("plugin:255:trim", -30.0, 0.0)),
        ("mute", steps("mute", 0.0, 1.0)),
        ("pan", steps("pan", -1.0, 1.0)),
        ("send level", steps("send_a_level", -60.0, 6.0)),
    ];
    // The Compressor's lookahead makes a track 64 samples late: as many as the mixer reads pan in steps of.
    let late = |track: &str, slot: usize, param: &str| {
        [
            ("mix.insert", json!({"track": track, "slot": slot, "plugin": "compressor"})),
            ("automation.set_point", json!({"track": track, "param": param, "at": 0, "value": 8.0})),
        ]
    };
    // "Band" as late as "Vox" keeps the tracks waiting as long as before, unless it is committed too. Without Delay
    // Compensation a late "Band" would be heard at another time than "Vox.cm".
    for (delay_compensation, band_is_late, committed) in
        [(true, false, vec!["Vox"]), (true, true, vec!["Vox"]), (true, true, vec!["Vox", "Band"]), (false, false, vec!["Vox"])]
    {
        for (what, steps) in &curves {
            let mut before = session(ChannelFormat::Stereo);
            run(&mut before, &[("setup.playback_engine", json!({"delay_compensation": delay_compensation}))]);
            run(&mut before, &late("Vox", 1, "plugin:b:lookahead"));
            if band_is_late {
                run(&mut before, &late("Band", 0, "plugin:a:lookahead"));
            }
            run(&mut before, steps);
            let mut after = Engine::new(before.session().clone());
            run(&mut after, &[("track.commit", json!({"tracks": committed}))]);
            let case = format!("{what}, {committed:?}, Band late: {band_is_late}, compensation: {delay_compensation}");
            assert!(!far_apart_in_blocks(&before, &after, 64), "{case}");
            let drawn = |e: &Engine, name: &str| {
                let track = e.session().tracks.iter().find(|t| t.name == name).unwrap();
                track.automation.iter().find(|lane| lane.points[0].at > 0).unwrap().points.iter().map(|p| p.at).collect::<Vec<_>>()
            };
            let late = if delay_compensation { 0 } else { 64 };
            assert_eq!(drawn(&after, "Vox.cm"), drawn(&before, "Vox").iter().map(|at| at + late).collect::<Vec<_>>(), "{case}");
        }
    }
}

/// The lookahead of the Compressor makes the sound later from where its curve raises it.
#[test]
fn the_curves_follow_a_delay_that_changes_along_the_timeline() {
    let point = |param: &str, at: usize, value: f64| ("automation.set_point", json!({"track": "Vox", "param": param, "at": at, "value": value}));
    for delay_compensation in [true, false] {
        let mut before = session(ChannelFormat::Mono);
        run(
            &mut before,
            &[
                ("setup.playback_engine", json!({"delay_compensation": delay_compensation})),
                // It would wait for "Vox" only in the old mix.
                ("mix.mute", json!({"track": "Band", "value": true})),
                ("mix.insert", json!({"track": "Vox", "slot": 1, "plugin": "compressor"})),
                point("plugin:b:lookahead", 2_047, 0.0),
                point("plugin:b:lookahead", 2_048, 8.0),
                point("pan", 3_000, -1.0),
                point("pan", 3_001, 1.0),
                point("send_a_level", 3_000, -60.0),
                point("send_a_level", 3_001, 6.0),
                point("send_a_pan", 3_200, -1.0),
                point("send_a_pan", 3_201, 1.0),
                point("send_a_mute", 0, 0.0),
                point("send_a_mute", 3_500, 1.0),
                point("volume", 2_500, 0.0),
                point("volume", 2_501, -20.0),
                point("plugin:255:trim", 2_700, 0.0),
                point("plugin:255:trim", 2_701, 6.0),
                point("mute", 0, 0.0),
                point("mute", 3_800, 1.0),
            ],
        );
        let mut after = Engine::new(before.session().clone());
        run(&mut after, &[("track.commit", json!({"tracks": ["Vox"]}))]);
        assert!(!far_apart_in_blocks(&before, &after, 64), "compensation: {delay_compensation}");
        // Two seconds past the source's end, whatever the delay does.
        let clip = &after.session().tracks.iter().find(|t| t.name == "Vox.cm").unwrap().clips()[0];
        assert_eq!(clip.length, FRAMES as i64 + 16_000, "compensation: {delay_compensation}");
    }
}

/// Points that would move past the end of the timeline must not come to the same time, which editing refuses.
#[test]
fn points_moved_past_the_end_of_the_timeline_stay_apart() {
    let mut e = session(ChannelFormat::Mono);
    let end = soundcraft_time::MAX_POSITION;
    let point = |at: i64, value: f64| ("automation.set_point", json!({"track": "Vox", "param": "send_a_mute", "at": at, "value": value}));
    run(
        &mut e,
        &[
            ("setup.playback_engine", json!({"delay_compensation": false})),
            ("mix.insert", json!({"track": "Vox", "slot": 1, "plugin": "maximizer"})),
            point(0, 0.0),
            point(end - 1, 1.0),
            point(end, 0.0),
        ],
    );
    run(&mut e, &[("track.commit", json!({"tracks": ["Vox"]}))]);
    let new = e.session().tracks.iter().find(|t| t.name == "Vox.cm").unwrap();
    let points = &new.automation[0].points;
    assert!(points.windows(2).all(|w| w[0].at < w[1].at) && points.iter().all(|p| p.at <= end), "{points:?}");
}

/// They are not in the new clip, so they can still be changed.
#[test]
fn a_committed_track_still_follows_its_vca_master_and_its_trim() {
    let mut before = session(ChannelFormat::Stereo);
    run(&mut before, &line("plugin:255:trim", -20.0, 0.0));
    run(
        &mut before,
        &[
            ("track.new", json!({"kind": "vca", "name": "Leads"})),
            ("track.vca", json!({"tracks": ["Vox"], "vca": "Leads"})),
            ("mix.mute", json!({"track": "Leads", "value": true})),
        ],
    );
    let mut after = Engine::new(before.session().clone());
    run(&mut after, &[("track.commit", json!({"tracks": ["Vox"]}))]);
    for (e, track) in [(&mut before, "Vox"), (&mut after, "Vox.cm")] {
        run(
            e,
            &[
                ("mix.mute", json!({"track": "Leads", "value": false})),
                ("automation.set_point", json!({"track": track, "param": "plugin:255:trim", "at": 0, "value": 0.0})),
            ],
        );
    }
    assert!(!far_apart(&before, &after));
}

/// An insert that comes to the new track later would move with the lanes of the old one, whose sound is in the clip.
#[test]
fn a_committed_track_has_no_lanes_for_the_inserts_in_its_clip() {
    let mut e = session(ChannelFormat::Mono);
    run(&mut e, &[("mix.insert", json!({"track": "Vox", "slot": 1, "plugin": "gain"}))]);
    run(&mut e, &[line("plugin:b:gain", -30.0, 0.0), line("volume", -30.0, 0.0)].concat());
    run(&mut e, &[("track.commit", json!({"tracks": ["Vox"]}))]);
    let new = e.session().tracks.iter().find(|t| t.name == "Vox.cm").unwrap();
    assert_eq!(new.automation.iter().map(|lane| &lane.param).collect::<Vec<_>>(), [&AutoParam::Volume]);
}

/// The old track is retired, and its solo would go to a silent copy that mutes the rest of the mix.
#[test]
fn a_track_that_was_committed_is_not_committed_again() {
    let mut e = session(ChannelFormat::Mono);
    run(&mut e, &[("mix.solo", json!({"track": "Vox", "value": true}))]);
    let old = e.session().tracks.iter().find(|t| t.name == "Vox").unwrap().id;
    run(&mut e, &[("track.commit", json!({"tracks": [old.0]})), ("mix.solo", json!({"track": "Vox.cm", "value": false}))]);
    let tracks = e.session().tracks.len();
    let out = e.execute("track.commit", &json!({"tracks": [old.0]})).unwrap();
    assert_eq!(out["tracks"], json!([]));
    assert_eq!(e.session().tracks.len(), tracks);
    assert!(!soundcraft_mix::solo_mutes(e.session(), e.session().tracks.iter().find(|t| t.name == "Band").unwrap()));
}

/// What moves the other tracks of its group moves the new track, too, and not only the old one, which is hidden.
#[test]
fn a_committed_track_stays_in_its_group() {
    let mut e = session(ChannelFormat::Mono);
    run(
        &mut e,
        &[
            ("track.group", json!({"tracks": ["Vox", "Band"], "attributes": ["volume"]})),
            ("track.commit", json!({"tracks": ["Vox"]})),
            ("mix.volume", json!({"track": "Band", "db": -6.0})),
        ],
    );
    let volume = |name: &str| e.session().tracks.iter().find(|t| t.name == name).unwrap().mixer.volume_db;
    assert_eq!((volume("Band"), volume("Vox.cm")), (-6.0, -6.0));
}

/// Two seconds after the last clip, a long reverb is far from over.
#[test]
fn a_long_tail_is_whole_after_commit() {
    let mut before = session(ChannelFormat::Stereo);
    run(
        &mut before,
        &[
            ("mix.mute", json!({"tracks": ["Band"], "value": true})),
            ("mix.insert", json!({"track": "Vox", "slot": 1, "plugin": "room_reverb", "params": {"decay": 8.0, "mix": 100.0}})),
        ],
    );
    let mut after = Engine::new(before.session().clone());
    run(&mut after, &[("track.commit", json!({"tracks": ["Vox"]}))]);
    let end = FRAMES as i64;
    let late = |e: &Engine| {
        let audio = soundcraft_mix::render_range(e.session(), Range::new(0, end + 40_000), 1_024);
        audio.into_iter().map(|c| c[FRAMES + 16_000..].to_vec()).collect::<Vec<_>>()
    };
    let (want, got) = (late(&before), late(&after));
    let loudest = |audio: &[Vec<f32>]| audio.iter().flatten().fold(0.0f32, |most, x| most.max(x.abs()));
    let apart: Vec<Vec<f32>> = want.iter().zip(&got).map(|(a, b)| a.iter().zip(b).map(|(a, b)| a - b).collect()).collect();
    assert!(loudest(&want) > 1e-3 && loudest(&apart) < loudest(&want) * 0.01, "{} apart of {}", loudest(&apart), loudest(&want));
    // A track that doesn't ring gets no longer than it was made before.
    run(&mut before, &[("mix.insert_remove", json!({"track": "Vox", "slot": 1})), ("track.commit", json!({"tracks": ["Vox"]}))]);
    let ends = |e: &Engine| e.session().track_by_name("Vox.cm").unwrap().clips()[0].end();
    assert!(ends(&before) == end + 16_000 && ends(&after) > end + 40_000, "{} {}", ends(&before), ends(&after));
}

/// Commit ends where Freeze does, 30 seconds past the last clip, but only a tail makes it that long.
#[test]
fn a_tail_is_kept_for_30_seconds_and_a_steady_sound_for_two() {
    for (plugin, params, seconds) in [("room_reverb", json!({"decay": 20.0, "mix": 100.0}), 30), ("signal_generator", json!({}), 2)] {
        let mut e = session(ChannelFormat::Mono);
        run(
            &mut e,
            &[("mix.insert", json!({"track": "Vox", "slot": 1, "plugin": plugin, "params": params})), ("track.commit", json!({"tracks": ["Vox"]}))],
        );
        assert_eq!(e.session().track_by_name("Vox.cm").unwrap().clips()[0].end(), FRAMES as i64 + seconds * 8_000, "{plugin}");
    }
}

/// Another track's reverb is not in the render, so nothing waits for it. The two seconds after the clip count as quiet, too.
#[test]
fn a_track_has_rung_out_whatever_the_others_have_on_them() {
    let mut e = session(ChannelFormat::Mono);
    run(&mut e, &[("mix.insert", json!({"track": "Band", "slot": 0, "plugin": "room_reverb", "params": {"decay": 8.0}}))]);
    let vox = e.session().track_by_name("Vox").unwrap().id;
    let least = FRAMES as i64 + 16_000;
    let render = soundcraft_mix::render_track_pre_fader(e.session(), vox, Range::new(0, least + 16_000), least);
    assert!(render.rung_out);
}

#[test]
fn a_slower_track_keeps_a_committed_lookahead_change_in_time() {
    for (delay, left, right, separate_return) in
        [(8.0, 0.0, 8.0, false), (10.0, 0.0, 8.0, false), (10.0, 8.0, 0.0, false), (10.0, 0.0, 8.0, true), (10.0, 8.0, 0.0, true)]
    {
        let mut before = session(ChannelFormat::Stereo);
        run(
            &mut before,
            &[
                ("setup.playback_engine", json!({"delay_compensation": true})),
                ("mix.insert", json!({"track": "Band", "slot": 0, "plugin": "compressor"})),
                ("automation.set_point", json!({"track": "Band", "param": "plugin:a:lookahead", "at": 0, "value": delay})),
                ("mix.insert", json!({"track": "Vox", "slot": 1, "plugin": "compressor"})),
                ("automation.set_point", json!({"track": "Vox", "param": "plugin:b:lookahead", "at": 2047, "value": left})),
                ("automation.set_point", json!({"track": "Vox", "param": "plugin:b:lookahead", "at": 2048, "value": right})),
            ],
        );
        if separate_return {
            // An independent return must not shift the committed track on Main.
            before.session_mut().tracks[0].mixer.sends[0] = None;
            run(
                &mut before,
                &[
                    ("mix.insert", json!({"track": "Return", "slot": 0, "plugin": "compressor"})),
                    ("automation.set_point", json!({"track": "Return", "param": "plugin:a:lookahead", "at": 0, "value": 5.0})),
                ],
            );
        }
        let mut after = Engine::new(before.session().clone());
        run(&mut after, &[("track.commit", json!({"tracks": ["Vox"]}))]);
        for block in [64, 1024] {
            assert!(!far_apart_in_blocks(&before, &after, block), "Band delay {delay}, separate return {separate_return}, block {block}");
        }
    }
}

fn vocal_with_return(left: f64, right: f64, wet: f64) -> Engine {
    let mut before = session(ChannelFormat::Stereo);
    run(
        &mut before,
        &[
            ("setup.playback_engine", json!({"delay_compensation": true})),
            ("mix.insert", json!({"track": "Band", "slot": 0, "plugin": "compressor"})),
            ("automation.set_point", json!({"track": "Band", "param": "plugin:a:lookahead", "at": 0, "value": 10.0})),
            ("mix.insert", json!({"track": "Return", "slot": 0, "plugin": "compressor"})),
            ("automation.set_point", json!({"track": "Return", "param": "plugin:a:lookahead", "at": 0, "value": wet})),
            ("mix.insert", json!({"track": "Vox", "slot": 1, "plugin": "compressor"})),
            ("automation.set_point", json!({"track": "Vox", "param": "plugin:b:lookahead", "at": 2047, "value": left})),
            ("automation.set_point", json!({"track": "Vox", "param": "plugin:b:lookahead", "at": 2048, "value": right})),
        ],
    );
    before
}

#[track_caller]
fn check_commit_clock(before: &Engine) {
    let mut after = Engine::new(before.session().clone());
    run(&mut after, &[("track.commit", json!({"tracks": ["Vox"]}))]);
    for block in [64, 1024] {
        let mix = |e: &Engine| {
            let mut mix = soundcraft_mix::render_range(e.session(), Range::new(0, FRAMES as i64), block);
            // It goes on past the range for a delay that went up on the way.
            mix.iter_mut().for_each(|channel| channel.truncate(FRAMES));
            mix
        };
        let original = mix(before);
        assert!(original.iter().flatten().any(|x| x.abs() > 1e-3));
        assert!(original == mix(&after), "Commit changed the mix at block size {block}");
    }
}

#[test]
fn commit_counts_the_returns_wait_before_the_parallel_track() {
    for (left, right) in [(4.0, 8.0), (8.0, 4.0)] {
        let mut before = vocal_with_return(left, right, 8.0);
        // Keep the parallel latency but listen to Vox and its return alone. The
        // combined path exceeds the wait, so the mix's changing delay can move Band too.
        run(&mut before, &[("mix.mute", json!({"track": "Band", "value": true}))]);
        check_commit_clock(&before);
    }
}

#[test]
fn commit_keeps_a_pre_fader_send_in_time_on_a_muted_track() {
    let mut before = vocal_with_return(0.0, 5.0, 5.0);
    run(
        &mut before,
        &[("mix.mute", json!({"track": "Vox", "value": true})), ("mix.send_level", json!({"track": "Vox", "slot": 0, "pre_fader": true}))],
    );
    check_commit_clock(&before);
}

#[test]
fn an_unconnected_return_cannot_change_the_wait_on_main() {
    let mut before = vocal_with_return(4.0, 8.0, 8.0);
    run(&mut before, &[("track.output", json!({"tracks": ["Return"], "output": "none"}))]);
    check_commit_clock(&before);
}

fn parallel_return() -> Engine {
    use soundcraft_model::OutputPath;
    let mut e = session(ChannelFormat::Stereo);
    let s = e.session_mut();
    s.outputs = vec![
        OutputPath { name: "Main".into(), first_channel: 0, format: ChannelFormat::Stereo },
        OutputPath { name: "Cue".into(), first_channel: 2, format: ChannelFormat::Stereo },
    ];
    // Two quiet pulses on each track, one on each side of the lookahead change.
    for (name, at) in [("Vox", 3000), ("Band", 3200)] {
        let track = s.track_by_name(name).unwrap();
        let id = track.id;
        let mut samples = vec![0.0; FRAMES];
        samples[at - 2304] = 0.06;
        samples[at] = -0.05;
        let data = AudioBuffer { sample_rate: 8000, channels: vec![samples; track.format.channels()] };
        let src = io::add_source(s, name, data, None, FileFormat::Wav);
        let clip = Clip::audio(s.new_clip_id(), name, src, 0, 0, FRAMES as i64);
        s.track_mut(id).unwrap().playlist_mut().unwrap().clips = vec![clip];
    }
    run(
        &mut e,
        &[
            ("setup.playback_engine", json!({"delay_compensation": true})),
            ("mix.send_remove", json!({"track": "Vox", "slot": 0})),
            ("track.output", json!({"tracks": ["Band"], "output": "Verb"})),
            ("mix.insert", json!({"track": "Return", "slot": 0, "plugin": "compressor"})),
            ("automation.set_point", json!({"track": "Return", "param": "plugin:a:lookahead", "at": 0, "value": 10.0})),
            ("mix.insert", json!({"track": "Vox", "slot": 1, "plugin": "compressor"})),
            ("automation.set_point", json!({"track": "Vox", "param": "plugin:b:lookahead", "at": 2047, "value": 0.0})),
            ("automation.set_point", json!({"track": "Vox", "param": "plugin:b:lookahead", "at": 2048, "value": 8.0})),
        ],
    );
    e
}

#[track_caller]
fn check_commit_outputs(before: &Engine, vocal_channel: usize, pulses: [usize; 2]) {
    let mut after = Engine::new(before.session().clone());
    run(&mut after, &[("track.commit", json!({"tracks": ["Vox"]}))]);
    for block in [64, 1024] {
        let render = |e: &Engine| {
            let mut mix = soundcraft_mix::MixEngine::new(8000.0, block);
            mix.set_hardware_channels(4);
            let mut main = vec![vec![0.0; block]; 2];
            let mut out = vec![Vec::new(); 6];
            for pos in (0..FRAMES).step_by(block) {
                mix.render(e.session(), pos as i64, block, &mut main);
                for (dest, src) in out.iter_mut().zip(main.iter().chain(mix.hardware_output())) {
                    dest.extend_from_slice(src);
                }
            }
            out
        };
        let original = render(before);
        assert!(pulses.iter().all(|&at| original[vocal_channel][at].abs() > 1e-3), "Missing Vox at {pulses:?}, block {block}");
        assert!(original == render(&after), "Commit changed an output at block size {block}");
    }
}

#[test]
fn commit_follows_a_return_through_a_monitored_audio_track() {
    for on in [false, true] {
        let mut e = parallel_return();
        run(
            &mut e,
            &[
                ("mix.new_bus", json!({"name": "Monitor input"})),
                ("track.output", json!({"tracks": ["Return"], "output": "Monitor input"})),
                ("track.new", json!({"name": "Monitor", "kind": "audio", "format": "stereo"})),
                ("track.input", json!({"tracks": ["Monitor"], "input": "Monitor input"})),
                ("mix.input_monitor", json!({"tracks": ["Monitor"], "value": on})),
            ],
        );
        check_commit_outputs(&e, 0, if on { [776, 3080] } else { [696, 3064] });
    }
}

#[test]
fn commit_follows_the_output_that_plays_the_track() {
    let mut e = parallel_return();
    check_commit_outputs(&e, 0, [776, 3080]);
    run(&mut e, &[("track.output", json!({"tracks": ["Vox"], "output": "Cue"}))]);
    // Main's 80-sample wait covers the 64-sample change only if the paths overlap.
    e.session_mut().outputs[1].first_channel = 0;
    check_commit_outputs(&e, 2, [776, 3080]);
    e.session_mut().outputs[1].first_channel = 2;
    check_commit_outputs(&e, 4, [696, 3064]);
    run(
        &mut e,
        &[
            ("mix.send", json!({"track": "Vox", "slot": 0, "output": "Main", "level_db": 0.0})),
            ("mix.send_level", json!({"track": "Vox", "slot": 0, "mute": true})),
        ],
    );
    check_commit_outputs(&e, 4, [696, 3064]);
}

#[test]
fn commit_follows_an_audible_cue_send_on_a_muted_track() {
    let mut e = parallel_return();
    run(
        &mut e,
        &[
            ("mix.mute", json!({"track": "Vox", "value": true})),
            ("mix.send", json!({"track": "Vox", "slot": 0, "output": "Cue", "pre_fader": true, "level_db": 0.0})),
        ],
    );
    check_commit_outputs(&e, 4, [696, 3064]);
}
