//! Track › Commit puts a new track, which plays the sound behind the old one's inserts, in the old one's place in the mix.
use craft_audio::AudioBuffer;
use serde_json::{Value, json};
use soundcraft_engine::{Engine, io};
use soundcraft_model::{AutoParam, ChannelFormat, Clip, FileFormat, Session, TrackKind};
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
    let mix = |e: &Engine| soundcraft_mix::render_range(e.session(), Range::new(0, FRAMES as i64), 1_024).concat();
    mix(a).iter().zip(mix(b)).any(|(a, b)| (a - b).abs() > 1e-3)
}

#[test]
fn the_mix_sounds_the_same_after_commit() {
    let vox = |id: &'static str, params: Value| {
        let mut params = params;
        params["track"] = json!("Vox");
        (id, params)
    };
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
        ("mute automation", line("mute", 0.0, 1.0)),
        ("send automation", line("send_a_level", -60.0, 6.0)),
        ("automation that is off", [line("volume", -30.0, 0.0), vec![vox("mix.automation_mode", json!({"mode": "off"}))]].concat()),
        ("automation of the insert", [vec![vox("mix.insert", json!({"slot": 1, "plugin": "gain"}))], line("plugin:b:gain", -30.0, 0.0)].concat()),
    ];
    for format in [ChannelFormat::Mono, ChannelFormat::Stereo] {
        for (what, steps) in &settings {
            let mut before = session(format);
            run(&mut before, steps);
            let mut after = session(format);
            run(&mut after, steps);
            run(&mut after, &[("track.commit", json!({"tracks": ["Vox"]}))]);
            assert!(!far_apart(&before, &after), "{} track, {what}", format.label());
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
