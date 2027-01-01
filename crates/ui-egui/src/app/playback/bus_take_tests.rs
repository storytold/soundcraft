//! Recording a bus (#1931).

use crate::SoundApp;
use serde_json::json;
use soundcraft_model::{Clip, Route, SourceAudio, SourceId, TrackId};
use soundcraft_time::Range;
use std::path::PathBuf;
use std::sync::Arc;

const FRAMES: i64 = 24_000;

/// Half a second is selected. The track `Tone` plays that long into the bus `Mix`, and nothing into the main output.
struct Setup {
    app: SoundApp,
    /// The app records into it.
    dir: PathBuf,
}

impl Setup {
    fn new(name: &str) -> Setup {
        let dir = std::env::temp_dir().join(format!("soundcraft-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let engine = soundcraft_engine::Engine::default();
        let player = soundcraft_playback::Player::new(engine.session_arc());
        let mut app = SoundApp::new(engine, Some(player), crate::Services::default());
        app.autosave_dir = Some(dir.clone());
        // No audio input can be opened.
        app.recorder_failed = true;
        app.run("edit.select", json!({"start": 0, "end": FRAMES})).unwrap();
        let mut setup = Setup { app, dir };
        let tone = setup.track("Tone", "In 1", "Mix");
        let s = setup.app.engine.session_mut();
        s.edit.click = false;
        let ramp = |level: f32| (0..FRAMES).map(|i| level * i as f32 / FRAMES as f32).collect();
        let audio = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![ramp(0.5), ramp(-0.25)] };
        s.pool.insert(SourceId(900), Arc::new(SourceAudio::new(audio)));
        let id = s.new_clip_id();
        s.track_mut(tone).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(id, "ramp", SourceId(900), 0, 0, FRAMES));
        setup
    }

    fn track(&mut self, name: &str, input: &str, output: &str) -> TrackId {
        let id = self.app.run("track.new", json!({"name": name, "format": "stereo"})).unwrap()["tracks"][0].clone();
        self.app.run("track.input", json!({"tracks": [id], "input": input, "create_bus": true})).unwrap();
        self.app.run("track.output", json!({"tracks": [id], "output": output, "create_bus": true})).unwrap();
        TrackId(id.as_u64().unwrap())
    }

    fn arm(&mut self, track: TrackId) {
        self.app.run("mix.record_arm", json!({"tracks": [track.0], "value": true})).unwrap();
    }

    /// Presses Record; what the status line says then.
    fn record(&mut self) -> String {
        self.app.ui.say(String::new());
        self.app.run("transport.record", json!({})).unwrap();
        self.app.handle_transport(1.0 / 60.0);
        self.app.ui.status.clone()
    }

    /// The tracks that are being recorded.
    fn recorded(&self) -> Vec<TrackId> {
        let takes = self.app.take_plan.iter().flat_map(|plan| &plan.takes);
        if self.app.engine.transport.recording { takes.map(|take| take.track).collect() } else { Vec::new() }
    }
}

impl Drop for Setup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn a_bus_is_recorded_without_an_audio_input() {
    let mut t = Setup::new("bus-take");
    // No input device is involved, so its record offset must leave the bus where it is.
    t.app.ui.record_offset = -500;
    let print = t.track("Print", "Mix", "none");
    t.arm(print);
    let status = t.record();
    assert_eq!(t.recorded(), [print], "{status}");
    // It ends by itself at the end of the selection.
    let started = std::time::Instant::now();
    while t.app.engine.transport.recording {
        assert!(started.elapsed().as_secs() < 60, "the pass goes on and on");
        std::thread::sleep(std::time::Duration::from_millis(5));
        t.app.handle_transport(1.0 / 60.0);
    }
    assert_eq!(t.app.ui.status, "Recorded 1 clip(s)");
    let s = t.app.engine.session();
    let track = s.track(print).unwrap();
    let Route::Bus(mix) = track.mixer.input else { panic!("the input is no bus") };
    let [clip] = track.clips() else { panic!("one clip: {:?}", track.clips()) };
    assert_eq!((clip.start, clip.length), (0, FRAMES));
    let take = &s.pool.get(clip.source().unwrap()).unwrap().buffer.channels;
    let bus = soundcraft_mix::render_bus(s, mix, Range::new(0, FRAMES), 512);
    assert_eq!(take.len(), bus.len());
    for (take, bus) in take.iter().zip(&bus) {
        assert_eq!(take.iter().zip(bus).position(|(a, b)| (a - b).abs() > 1e-5), None, "the take differs from the bus there");
    }
    assert!(bus.iter().all(|c| c.iter().any(|x| x.abs() > 0.2)));
}

#[test]
fn cancelling_a_bus_take_releases_its_writer_and_leaves_no_file_or_clip() {
    let mut t = Setup::new("bus-take-cancel");
    let print = t.track("Print", "Mix", "none");
    t.arm(print);
    let status = t.record();
    assert_eq!(t.recorded(), [print], "{status}");
    let path = t.app.take_plan.as_ref().unwrap().takes[0].path.clone();
    assert!(path.exists());
    t.app.run("transport.cancel_take", json!({})).unwrap();
    t.app.handle_transport(1.0 / 60.0);
    assert!(t.app.bus_recorders.is_empty() && t.app.take_tail.is_none());
    assert!(!path.exists());
    assert!(t.app.engine.session().track(print).unwrap().clips().is_empty());
}

/// Recovery after a crash goes by it.
#[test]
fn the_plan_of_a_pass_without_an_audio_input_holds_the_rate_of_its_takes() {
    let mut t = Setup::new("bus-take-plan");
    let print = t.track("Print", "Mix", "none");
    t.arm(print);
    let status = t.record();
    assert_eq!(t.app.take_plan.as_ref().map(|plan| plan.rate), Some(48_000), "{status}");
}

#[test]
fn a_track_that_would_record_its_own_output_is_named_and_the_others_are_recorded() {
    let mut t = Setup::new("bus-take-loop");
    let own = t.track("Own", "Mix", "Mix");
    let why = "“Own” can't record “Mix”: its output or a send leads back into that bus";
    // What the status line says, screen readers hear.
    t.arm(own);
    assert_eq!((t.app.ui.status.as_str(), t.app.ui.announcement.as_str()), (why, why), "as soon as it is record-enabled");
    assert_eq!((t.record(), t.recorded()), (format!("Cannot record: {why}"), vec![]));
    assert_eq!(t.app.ui.announcement, t.app.ui.status);
    let print = t.track("Print", "Mix", "none");
    t.arm(print);
    assert_eq!((t.record(), t.recorded()), (why.to_string(), vec![print]));
    assert_eq!(t.app.ui.announcement, why);
}

/// A pass that quietly leaves out the microphone would not be what was asked for.
#[test]
fn a_track_that_records_the_audio_input_still_needs_one_beside_a_bus() {
    let mut t = Setup::new("bus-take-mic");
    let print = t.track("Print", "Mix", "none");
    let mic = t.track("Mic", "In 1", "none");
    t.arm(print);
    t.arm(mic);
    assert_eq!((t.record(), t.recorded()), ("Cannot record: no audio input device".to_string(), vec![]));
}

/// The player makes the busses on its silent clock meanwhile. Only an audio input isn't opened until the output is there.
#[test]
fn a_bus_is_recorded_while_the_output_device_has_not_answered() {
    let mut t = Setup::new("bus-take-waiting-output");
    let print = t.track("Print", "Mix", "none");
    t.arm(print);
    let (_answer, answered) = std::sync::mpsc::channel();
    let player = soundcraft_playback::Player::waiting_for_output(t.app.engine.session_arc(), answered);
    t.app.set_player(Some(player));
    let said = t.record();
    assert_eq!(t.recorded(), [print], "{said}");
}

/// As the app is with `--no-audio`: nothing plays into the bus. No folder is made for the take.
#[test]
fn a_bus_is_not_recorded_without_an_audio_output() {
    let mut t = Setup::new("bus-take-no-output");
    let print = t.track("Print", "Mix", "none");
    t.arm(print);
    t.app.set_player(None);
    t.app.autosave_dir = None;
    assert_eq!((t.record(), t.recorded()), ("Cannot record: no audio output device".to_string(), vec![]));
    assert_eq!(t.app.fallback_take_dir, None);
}

/// `soundcraft-cli` places a take without the window, by a rule of its own until the window uses
/// it too (#4357): both give the same offset for the same timing.
#[test]
fn a_take_recorded_without_the_window_is_placed_as_the_window_places_it() {
    use soundcraft_playback::latency::Moment;
    use std::time::{Duration, Instant};
    let (at, rate, compensation) = (Instant::now(), 48_000.0, 77);
    let moment = |ms: u64, clock: Option<f64>| Moment { at: at + Duration::from_millis(ms), clock };
    let latencies = [None, Some(Duration::from_millis(3)), Some(Duration::from_millis(40)), Some(Duration::from_millis(990))];
    let mut timed = 0;
    for (heard, captured) in [(500, 480), (480, 500), (500, 500), (1_800, 500), (500, 1_499)] {
        for clocks in [(None, None), (Some(1.0), Some(0.981)), (Some(1.0), None), (Some(9.0), Some(1.0))] {
            for output in latencies {
                for input in latencies {
                    let (heard, captured) = (moment(heard, clocks.0), moment(captured, clocks.1));
                    let round_trip = super::device_round_trip(output, input);
                    let window = round_trip.and_then(|_| super::timed_offset(heard, captured, rate, 1.0, round_trip));
                    timed += usize::from(window.is_some());
                    let headless = soundcraft_playback::headless::audio::placement(Some((heard, output)), Some(captured), input, compensation, rate);
                    assert_eq!(headless, window.unwrap_or(compensation), "{heard:?} {captured:?} {output:?} {input:?}");
                }
            }
        }
    }
    assert!(timed > 20, "{timed}");
}
