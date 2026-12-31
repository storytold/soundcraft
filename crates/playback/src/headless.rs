//! MIDI devices, playback and MIDI recording for a caller without a window (`soundcraft-cli`,
//! headless MCP): what the app does every frame, done here while one command runs.
//!
//! The devices are open only while a command needs them. A command that plays or records takes
//! `seconds` and returns when they are over, as nobody is there to press Stop.

use crate::midi::{MidiFeed, MidiInputs, MidiPort};
use crate::midi_pass::{self, PassTake};
use crate::record::Recorder;
use crate::{AudioConfig, OutputTrouble, Player};
use serde_json::{Value, json};
use soundcraft_engine::cmd::{bad, position_param};
use soundcraft_engine::{Engine, EngineError};
use soundcraft_time::{Range, Samples};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::time::{Duration, Instant};

pub mod audio;

/// The longest a command plays or records.
const MAX_SECONDS: f64 = 86_400.0;
/// How often a running command collects what was played.
const TICK: Duration = Duration::from_millis(5);
/// How often it looks for devices that were plugged in or removed.
const RESCAN: Duration = Duration::from_secs(2);
/// How long the audio device may take to start playing.
const START_LIMIT: Duration = Duration::from_secs(10);

/// The longest wait for the sound the audio device still holds when a command ends.
const TAIL_LIMIT: Duration = Duration::from_secs(1);

/// Ends a command that plays or records before its time, as Stop in the window does: the take is
/// kept, and notes that sound are ended. Clones stop the same devices.
#[derive(Clone, Default)]
pub struct StopSwitch {
    state: Arc<AtomicU8>,
    closed: Arc<AtomicBool>,
}

impl StopSwitch {
    const IDLE: u8 = 0;
    const RUNS: u8 = 1;
    const ASKED: u8 = 2;

    /// Ask the running command to end. False when none runs, or it was asked before.
    pub fn stop(&self) -> bool {
        self.state.compare_exchange(Self::RUNS, Self::ASKED, Ordering::AcqRel, Ordering::Acquire).is_ok()
    }

    /// Whoever gave the commands is gone: end the running one, and any that is still to come at once.
    pub fn close(&self) {
        self.closed.store(true, Ordering::Release);
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    fn asked(&self) -> bool {
        self.is_closed() || self.state.load(Ordering::Acquire) == Self::ASKED
    }

    /// A command runs until the guard is dropped.
    fn start(&self) -> Running {
        self.state.store(Self::RUNS, Ordering::Release);
        Running(self.clone())
    }
}

struct Running(StopSwitch);

impl Drop for Running {
    fn drop(&mut self) {
        self.0.state.store(StopSwitch::IDLE, Ordering::Release);
    }
}

/// The machine's devices for an engine that has no window.
pub struct Devices {
    /// MIDI inputs switched off in this run.
    disabled: Vec<String>,
    open_midi: Box<dyn Fn(Vec<String>) -> MidiInputs>,
    open_output: fn(&Engine) -> Player,
    open_input: Box<dyn Fn() -> Result<Recorder, String>>,
    /// Whether audio tracks record.
    records_audio: bool,
    stop: StopSwitch,
    /// The most `seconds` a command takes.
    longest: f64,
}

impl Default for Devices {
    fn default() -> Self {
        Devices::with_midi(MidiInputs::open)
    }
}

/// How one play or record command runs over the timeline.
#[derive(Clone, Copy)]
struct Pass {
    from: Samples,
    end: Option<Samples>,
    looped: Option<Range>,
    punch: Option<Range>,
    seconds: f64,
}

/// What came of running a [`Pass`].
struct Ran {
    /// Where the playhead stood at the stop.
    at: Samples,
    problem: Option<String>,
    /// MIDI input ports that disappeared during the pass (including any that came back).
    disconnected: Vec<String>,
}

impl Devices {
    /// Devices whose MIDI inputs are opened by `open` (given the names switched off).
    pub fn with_midi(open: impl Fn(Vec<String>) -> MidiInputs + 'static) -> Devices {
        Devices {
            disabled: Vec::new(),
            open_midi: Box::new(open),
            open_output: default_output,
            open_input: Box::new(Recorder::open),
            records_audio: false,
            stop: StopSwitch::default(),
            longest: MAX_SECONDS,
        }
    }

    /// Devices that also record audio, from the default input.
    pub fn with_audio_input(mut self) -> Devices {
        self.records_audio = true;
        self
    }

    /// Devices whose commands `stop` ends.
    pub fn stopped_by(mut self, stop: StopSwitch) -> Devices {
        self.stop = stop;
        self
    }

    /// Devices that play or record for at most `seconds` at a time.
    pub fn at_most(mut self, seconds: f64) -> Devices {
        self.longest = seconds.min(MAX_SECONDS);
        self
    }

    /// Runs `id` when it is one that needs the machine's devices; `None` leaves it to the engine.
    pub fn execute(&mut self, e: &mut Engine, id: &str, p: &Value) -> Option<Result<Value, EngineError>> {
        match id {
            "setup.midi_input_devices" => Some(self.midi_input_devices(e, p)),
            "transport.play" => Some(self.play(e, p)),
            "transport.record" => Some(self.record(e, p)),
            _ => None,
        }
    }

    /// List the MIDI inputs, and switch the named ones on or off for the rest of this run.
    fn midi_input_devices(&mut self, e: &mut Engine, p: &Value) -> Result<Value, EngineError> {
        let mut out = e.execute("setup.midi_input_devices", p)?;
        let mut named = Vec::new();
        for (key, on) in [("enable", true), ("disable", false)] {
            let names = p.get(key).and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str);
            for name in names.filter(|n| !n.trim().is_empty()).take(64) {
                self.disabled.retain(|d| d != name);
                if !on {
                    self.disabled.push(name.to_string());
                }
                named.push(name);
            }
        }
        let inputs = (self.open_midi)(self.disabled.clone());
        if let Some(why) = inputs.error() {
            return Err(EngineError::Io(format!("the system's MIDI could not be opened: {why}")));
        }
        // A name that matches no device may be one that is unplugged, or a slip.
        named.retain(|n| inputs.ports().iter().all(|p| p.name != *n));
        out["not_connected"] = json!(named);
        out["applied"] = json!(true);
        out["ports"] = inputs.ports().iter().map(|p| json!({"name": p.name, "enabled": p.enabled, "open": p.open})).collect();
        Ok(out)
    }

    fn play(&mut self, e: &mut Engine, p: &Value) -> Result<Value, EngineError> {
        let id = "transport.play";
        let seconds = seconds(id, p, self.longest)?;
        let edit = &e.session().edit;
        let sel = soundcraft_engine::playback_range(e.session());
        let (pre, post) = if edit.pre_post_roll { (edit.pre_roll, edit.post_roll) } else { (0, 0) };
        let pass = if let Some(at) = position_param(e, id, p, "from")? {
            Pass { from: at.max(0), end: None, looped: None, punch: None, seconds }
        } else if edit.loop_playback && !sel.is_empty() {
            // The pre-roll plays once before the first round; each round goes round `sel`.
            Pass { from: (sel.start - pre).max(0), end: None, looped: Some(sel), punch: None, seconds }
        } else {
            Pass { from: (sel.start - pre).max(0), end: (!sel.is_empty()).then_some(sel.end + post), looped: None, punch: None, seconds }
        };
        // Declared before the player, so it says the command runs until the player has closed.
        let _running = self.stop.start();
        let mut inputs = (self.open_midi)(self.disabled.clone());
        let midi_error = inputs.error().map(str::to_string);
        let player = self.player(e, id)?;
        player.set_midi(Arc::clone(inputs.feed()));
        cue(e, pass);
        let ran = run(e, &player, &mut inputs, pass, &self.stop, &mut |_| {});
        hear_out(&player, &ran);
        player.stop();
        let mut problems = problems(&player, ran.problem);
        if let Some(why) = midi_error.as_deref().or_else(|| inputs.error()) {
            problems.push(format!("the system's MIDI could not be opened: {why}"));
        }
        problems.extend(not_open(inputs.ports()));
        extend_disconnected(&mut problems, ran.disconnected);
        Ok(json!({"from": pass.from, "to": ran.at, "audio_device": device_name(&player), "problems": problems}))
    }

    /// Record what is played on the MIDI devices onto the record-enabled MIDI and instrument
    /// tracks: into the timeline selection (the edit selection while linked) when there is one,
    /// round it with Loop Record on, or from the insertion point.
    fn record(&mut self, e: &mut Engine, p: &Value) -> Result<Value, EngineError> {
        let id = "transport.record";
        let seconds = seconds(id, p, self.longest)?;
        let refused = |why: &str| Err(EngineError::Disabled(id.into(), why.into()));
        if e.session().tracks.iter().any(|t| t.mixer.record_arm && !t.inactive && t.kind == soundcraft_model::TrackKind::Audio) {
            if self.records_audio {
                return audio::record(self, e, id, seconds);
            }
            return refused(
                "an audio track is record-enabled, and recording audio needs the open SoundCraft window: without it only MIDI and instrument tracks record",
            );
        }
        if !soundcraft_engine::io::records_midi(e) {
            return refused("no audio, MIDI or instrument track is record-enabled (`mix.record_arm`)");
        }
        let _running = self.stop.start();
        let mut inputs = (self.open_midi)(self.disabled.clone());
        if let Some(why) = inputs.error() {
            return Err(EngineError::Io(format!("the system's MIDI could not be opened: {why}")));
        }
        let closed = not_open(inputs.ports());
        if inputs.feed().connected() == 0 {
            if let Some(closed) = closed {
                return refused(&closed);
            }
            return refused("no MIDI input device is connected (`setup.midi_input_devices` lists them)");
        }
        let pass = record_pass(e, seconds);
        let player = self.player(e, id)?;
        let feed = Arc::clone(inputs.feed());
        player.set_midi(Arc::clone(&feed));
        // Read streamed audio before beginning the pass so notes played during a slow read do not
        // pile up at the start of the take.
        cue(e, pass);
        let mut take = PassTake::begin(e, &feed, pass.from);
        player.set_recording(true);
        player.set_punch(pass.punch);
        let ran = run(e, &player, &mut inputs, pass, &self.stop, &mut |feed| take.collect(feed));
        player.stop();
        let ended = feed.end_pass();
        player.end_recording(ended);
        let confirmed = midi_pass::await_captured(&feed, ended);
        let at = midi_pass::pass_stop(Some(player.position()), ran.at);
        let (range, kind) = midi_pass::midi_take_span(pass.looped, pass.punch, pass.from, at, midi_pass::stopped(&feed, ended));
        let (made, lost, sysex_dropped) = take.finish(e, &feed, range, pass.punch.map(|p| p.end), kind, false);
        let mut problems = problems(&player, ran.problem);
        problems.extend(closed);
        extend_disconnected(&mut problems, ran.disconnected);
        if made.gaps > 0 || lost > 0 {
            problems.push("MIDI input was dropped during the take: it is incomplete, and notes held at that point end there".into());
        }
        if sysex_dropped > 0 {
            problems.push(
                "SysEx messages were dropped during the take (too large, broken, or not finished when recording stopped): it is incomplete".into(),
            );
        }
        if !confirmed {
            problems.push("the audio engine did not answer when the pass ended: the last MIDI notes played may be missing from the take".into());
        }
        if made.clips.is_empty() {
            problems.push("nothing was recorded: the record-enabled tracks received no MIDI".into());
        }
        let clips: Vec<u64> = made.clips.iter().map(|c| c.0).collect();
        Ok(json!({"clips": clips, "from": range.start, "to": range.end, "audio_device": device_name(&player), "problems": problems}))
    }

    /// The player a command runs on, once its audio device has answered.
    fn player(&self, e: &Engine, id: &str) -> Result<Player, EngineError> {
        let player = (self.open_output)(e);
        if player.output_pending() {
            return Err(EngineError::Disabled(id.into(), "the audio output device has not answered".into()));
        }
        Ok(player)
    }
}

/// The system's audio output, or the silent clock of a machine that has none.
fn default_output(e: &Engine) -> Player {
    Player::with_generations(e.session_arc(), e.state_generations(), &AudioConfig::default())
}

/// `seconds` of a command that plays or records: without a window it has to say when to stop.
fn seconds(id: &str, p: &Value, longest: f64) -> Result<f64, EngineError> {
    let Some(v) = p.get("seconds") else {
        return Err(EngineError::Disabled(id.into(), "it needs the open SoundCraft window, or `seconds`: how long to run without it".into()));
    };
    v.as_f64().filter(|s| *s > 0.0 && *s <= longest).ok_or_else(|| bad(id, format!("`seconds` has to be a number above 0 and at most {longest}")))
}

/// Where a record pass from stop runs, as Record in the window (`pass_from_stop`) does it.
fn record_pass(e: &Engine, seconds: f64) -> Pass {
    let edit = &e.session().edit;
    let sel = soundcraft_engine::playback_range(e.session());
    let (pre, post) = if edit.pre_post_roll { (edit.pre_roll, edit.post_roll) } else { (0, 0) };
    let from = (sel.start - pre).max(0);
    let range = (!sel.is_empty()).then_some(sel);
    let looped = range.filter(|r| edit.loop_record && crate::loops(*r));
    let end = range.filter(|_| looped.is_none()).map(|r| r.end + post);
    let punch = range.or_else(|| (from < sel.start).then(|| Range::new(sel.start, Samples::MAX)));
    Pass { from, end, looped, punch, seconds }
}

/// Read the session's streamed audio where `pass` starts (and where its loop begins).
fn cue(e: &Engine, pass: Pass) {
    match pass.looped {
        Some(l) => soundcraft_mix::cue_streams(e.session(), &[pass.from, l.start]),
        None => soundcraft_mix::cue_streams(e.session(), &[pass.from]),
    }
}

/// Remember ports that disappeared since the last call, keeping ones that later reconnected.
fn take_disconnected(inputs: &mut MidiInputs, disconnected: &mut Vec<String>) {
    for name in inputs.take_news().gone {
        if !disconnected.contains(&name) {
            disconnected.push(name);
        }
    }
}

fn extend_disconnected(problems: &mut Vec<String>, disconnected: Vec<String>) {
    for name in disconnected {
        problems.push(format!("MIDI input {name} was disconnected. Notes held on it were released."));
    }
}

/// Play `pass` until it is over: its `seconds`, its end, `stop`, or a problem with the audio output.
/// `each` runs all along, for what the caller collects.
fn run(e: &Engine, player: &Player, inputs: &mut MidiInputs, pass: Pass, stop: &StopSwitch, each: &mut dyn FnMut(&MidiFeed)) -> Ran {
    let length = e.session().sample_rate.samples(pass.seconds).max(1);
    player.play(pass.from, pass.end, pass.looped);
    let asked = Instant::now();
    let mut started: Option<Instant> = None;
    let mut scanned = asked;
    let mut disconnected = Vec::new();
    let (at, problem) = loop {
        std::thread::sleep(TICK);
        each(inputs.feed());
        // Plug-ins get the time the window gives them every frame.
        player.idle();
        let at = player.position();
        if let Some(trouble) = player.trouble() {
            break (at, Some(trouble_text(trouble).into()));
        }
        if !player.is_playing() || stop.asked() {
            break (at, None);
        }
        if at != pass.from && started.is_none() {
            started = Some(Instant::now());
        }
        match started {
            None if asked.elapsed() > START_LIMIT => break (at, Some("the audio output did not start".into())),
            // A loop comes back to where it was: only the clock says how long it has run.
            Some(t) if pass.looped.is_some() && t.elapsed().as_secs_f64() >= pass.seconds => break (at, None),
            Some(_) if pass.looped.is_none() && at - pass.from >= length => break (at, None),
            _ => {}
        }
        if scanned.elapsed() >= RESCAN {
            scanned = Instant::now();
            inputs.rescan();
            take_disconnected(inputs, &mut disconnected);
        }
    };
    inputs.rescan();
    take_disconnected(inputs, &mut disconnected);
    Ran { at, problem, disconnected }
}

/// Wait until the end of what `ran` played has been heard: the device plays it one output latency
/// after it was made, and closing the device throws away what it still holds.
fn hear_out(player: &Player, ran: &Ran) {
    if ran.problem.is_none()
        && let Some(latency) = player.output_latency()
    {
        std::thread::sleep(latency.min(TAIL_LIMIT));
    }
}

/// Names the MIDI inputs that are there and switched on, but could not be opened. On Windows most
/// devices serve one program at a time.
fn not_open(ports: &[MidiPort]) -> Option<String> {
    let names: Vec<&str> = ports.iter().filter(|p| p.enabled && !p.open).map(|p| p.name.as_str()).collect();
    (!names.is_empty()).then(|| format!("could not open the MIDI input {}: another program may be using it", names.join(", ")))
}

fn trouble_text(t: OutputTrouble) -> &'static str {
    match t {
        OutputTrouble::Bug => "the audio engine stopped after an internal error",
        OutputTrouble::Gone => "the audio output device was disconnected",
        OutputTrouble::Reset => "the audio output device asked to be reopened",
        OutputTrouble::Stalled => "the audio output device stopped",
        OutputTrouble::ClockTooSlow => "the audio output device stopped providing audio at its configured rate",
    }
}

/// The audio device, `null` on the silent clock.
fn device_name(player: &Player) -> Value {
    if player.silent { Value::Null } else { json!(player.device_name) }
}

fn problems(player: &Player, problem: Option<String>) -> Vec<String> {
    let silent = player.silent.then(|| "no audio output device: nothing could be heard".to_string());
    silent.into_iter().chain(problem).collect()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use super::*;

    /// A session with a record-enabled instrument track, and devices with a stand-in keyboard. While
    /// a command runs, `keys` gets the feed of that keyboard on a thread of its own.
    fn keyboard(keys: impl Fn(Arc<MidiFeed>) + Send + Clone + 'static) -> (Engine, Devices) {
        let mut e = Engine::default();
        e.execute("track.new", &json!({"name": "Keys", "kind": "instrument", "format": "mono"})).unwrap();
        e.execute("mix.record_arm", &json!({"value": true})).unwrap();
        let mut d = Devices::with_midi(move |off| {
            let inputs = MidiInputs::with_port_names(off, vec!["Keys".into()]);
            let (feed, keys) = (Arc::clone(inputs.feed()), keys.clone());
            std::thread::spawn(move || keys(feed));
            inputs
        });
        // The silent clock on every machine, also one with an audio device.
        d.open_output = |e| Player::on(crate::Tried::NoDevice, &e.session_arc()).started(e.session_arc(), e.state_generations());
        (e, d)
    }

    fn one_note(feed: Arc<MidiFeed>) {
        std::thread::sleep(Duration::from_millis(300));
        feed.receive(0, &[0x90, 60, 100]);
        std::thread::sleep(Duration::from_millis(200));
        feed.receive(0, &[0x80, 60, 0]);
    }

    fn notes(e: &Engine) -> Vec<(i64, i64)> {
        let clips = e.session().tracks[0].clips();
        let of = |c: &soundcraft_model::Clip| match &c.content {
            soundcraft_model::ClipContent::Midi { sequence } => sequence.notes.iter().map(|n| (n.start, n.length)).collect(),
            _ => Vec::new(),
        };
        clips.iter().flat_map(of).collect()
    }

    #[test]
    fn what_a_keyboard_plays_is_recorded_without_a_window() {
        let (mut e, mut d) = keyboard(one_note);
        let r = d.execute(&mut e, "transport.record", &json!({"seconds": 1})).unwrap().unwrap();
        assert_eq!(r["clips"].as_array().unwrap().len(), 1, "{r}");
        let notes = notes(&e);
        assert!(notes.len() == 1 && notes[0].0 > 0 && notes[0].1 > 1, "{notes:?}");
        e.undo();
        assert!(e.session().tracks[0].clips().is_empty(), "one Undo takes it away");
    }

    #[test]
    fn a_selection_ends_the_recording_and_bounds_its_clip() {
        let (mut e, mut d) = keyboard(one_note);
        e.execute("edit.select", &json!({"start": 9_600, "end": 38_400})).unwrap();
        let r = d.execute(&mut e, "transport.record", &json!({"seconds": 60})).unwrap().unwrap();
        let clip = e.session().tracks[0].clips()[0].range();
        assert_eq!((clip.start, clip.end), (9_600, 38_400), "{r}");
    }

    #[test]
    fn a_loop_goes_round_and_keeps_every_round() {
        // The third note ends the recording: on a busy machine a fixed time would end it before that.
        let stop = StopSwitch::default();
        let press = stop.clone();
        let (mut e, d) = keyboard(move |feed| {
            // The output can open late too: the first note waits until the pass runs.
            while feed.pass_start().is_none() || feed.begin_pending() {
                std::thread::sleep(Duration::from_millis(1));
            }
            for _ in 0..3 {
                one_note(Arc::clone(&feed));
            }
            assert!(press.stop());
        });
        let mut d = d.stopped_by(stop);
        e.execute("options.loop_record", &json!({"value": true})).unwrap();
        e.execute("edit.select", &json!({"start": 0, "end": 28_800})).unwrap();
        let r = d.execute(&mut e, "transport.record", &json!({"seconds": 60})).unwrap().unwrap();
        assert!(notes(&e).len() >= 3, "{r}: {:?}", notes(&e));
        assert_eq!(e.session().tracks[0].clips()[0].range().end, 28_800);
        // Its `seconds` end a loop too.
        let r = keyboard(|_| {}).1.execute(&mut e, "transport.record", &json!({"seconds": 0.1})).unwrap().unwrap();
        let problems = r["problems"].to_string();
        // (not because the output never started, or failed)
        for other in ["did not start", "stopped", "disconnected", "reopened"] {
            assert!(!problems.contains(other), "{r}");
        }
    }

    #[test]
    fn a_take_nobody_played_says_so() {
        let (mut e, mut d) = keyboard(|_| {});
        let r = d.execute(&mut e, "transport.record", &json!({"seconds": 0.1})).unwrap().unwrap();
        assert!(r["clips"].as_array().unwrap().is_empty() && r["problems"].to_string().contains("nothing was recorded"), "{r}");
    }

    #[test]
    fn what_cannot_be_recorded_is_refused() {
        let (mut e, mut d) = keyboard(|_| {});
        // An armed video track is not an audio track and must not block MIDI recording.
        e.execute("track.new", &json!({"name": "Picture", "kind": "video"})).unwrap();
        e.execute("mix.record_arm", &json!({"track": "Picture", "value": true})).unwrap();
        let with_video = d.execute(&mut e, "transport.record", &json!({"seconds": 0.1})).unwrap().unwrap();
        assert!(!with_video["problems"].to_string().contains("audio track"), "{with_video}");
        let mut record = |e: &mut Engine, p: Value| d.execute(e, "transport.record", &p).unwrap().unwrap_err().to_string();
        for p in [json!({}), json!({"seconds": 0}), json!({"seconds": -1}), json!({"seconds": 1e9}), json!({"seconds": "5"})] {
            assert!(record(&mut e, p.clone()).contains("`seconds`"), "{p}");
        }
        e.execute("track.new", &json!({"name": "Voice", "kind": "audio", "format": "mono"})).unwrap();
        e.execute("mix.record_arm", &json!({"track": "Voice", "value": true})).unwrap();
        assert!(record(&mut e, json!({"seconds": 1})).contains("audio track"));
        let short = keyboard(|_| {}).1.at_most(5.0).execute(&mut e, "transport.record", &json!({"seconds": 6}));
        assert!(short.unwrap().unwrap_err().to_string().contains("at most 5"));
        assert!(record(&mut Engine::default(), json!({"seconds": 1})).contains("record-enabled"));
    }

    #[test]
    fn pre_roll_from_an_insertion_point_keeps_earlier_notes() {
        // First record a note into [0, 28_800).
        let (mut e, mut d) = keyboard(|feed| {
            std::thread::sleep(Duration::from_millis(100));
            feed.receive(0, &[0x90, 60, 100]);
            std::thread::sleep(Duration::from_millis(100));
            feed.receive(0, &[0x80, 60, 0]);
        });
        e.execute("edit.select", &json!({"start": 0, "end": 28_800})).unwrap();
        d.execute(&mut e, "transport.record", &json!({"seconds": 5})).unwrap().unwrap();
        let before = notes(&e);
        assert_eq!(before.len(), 1, "{before:?}");

        // Now enable pre-roll of 19_200 (0.4 s) at insertion point 28_800, and play a note at 0.6 s.
        e.execute("options.pre_post_roll", &json!({"value": true})).unwrap();
        e.execute("options.pre_roll", &json!({"length": 19_200})).unwrap();
        e.execute("edit.select", &json!({"start": 28_800, "end": 28_800})).unwrap();
        let mut d = Devices::with_midi(|off| {
            let inputs = MidiInputs::with_port_names(off, vec!["Keys".into()]);
            let feed = Arc::clone(inputs.feed());
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(600));
                feed.receive(0, &[0x90, 64, 100]);
                std::thread::sleep(Duration::from_millis(150));
                feed.receive(0, &[0x80, 64, 0]);
            });
            inputs
        });
        d.open_output = |e| Player::on(crate::Tried::NoDevice, &e.session_arc()).started(e.session_arc(), e.state_generations());
        let r = d.execute(&mut e, "transport.record", &json!({"seconds": 1.0})).unwrap().unwrap();
        assert_eq!(r["from"], json!(28_800), "{r}");
        let clips = e.session().tracks[0].clips();
        assert!(clips.iter().any(|c| c.range().start == 28_800), "new clip must start at insertion point: {clips:?}");
        assert_eq!(notes(&e).len(), 2, "earlier note must stay intact alongside new note: {:?}", notes(&e));
    }

    #[test]
    fn sysex_played_during_a_take_is_saved_and_dropped_sysex_is_reported() {
        let (mut e, mut d) = keyboard(|feed| {
            std::thread::sleep(Duration::from_millis(200));
            feed.receive(0, &[0xF0, 0x7D, 0x01, 0x02, 0xF7]);
        });
        let r = d.execute(&mut e, "transport.record", &json!({"seconds": 0.6})).unwrap().unwrap();
        assert_eq!(r["clips"].as_array().unwrap().len(), 1, "{r}");
        assert!(!r["problems"].to_string().contains("nothing was recorded"), "{r}");
        let sysex_count: usize = e.session().tracks[0]
            .clips()
            .iter()
            .map(|c| match &c.content {
                soundcraft_model::ClipContent::Midi { sequence } => sequence.sysex.len(),
                _ => 0,
            })
            .sum();
        assert_eq!(sysex_count, 1, "{r}");

        // An unfinished SysEx message is reported as dropped in `problems`.
        let (mut e, mut d) = keyboard(|feed| {
            std::thread::sleep(Duration::from_millis(200));
            feed.receive(0, &[0xF0, 0x7D, 0x01]);
        });
        let r = d.execute(&mut e, "transport.record", &json!({"seconds": 0.6})).unwrap().unwrap();
        assert!(r["problems"].to_string().contains("SysEx messages were dropped"), "{r}");
    }

    #[test]
    fn play_and_record_use_the_timeline_selection_when_unlinked() {
        let (mut e, mut d) = keyboard(|feed| {
            std::thread::sleep(Duration::from_millis(150));
            feed.receive(0, &[0x90, 60, 100]);
            std::thread::sleep(Duration::from_millis(100));
            feed.receive(0, &[0x80, 60, 0]);
        });
        e.execute("options.link_timeline_edit", &json!({"value": false})).unwrap();
        e.session_mut().edit.selection = Range::new(0, 4_800);
        e.session_mut().edit.timeline_selection = Range::new(24_000, 38_400);

        let played = d.execute(&mut e, "transport.play", &json!({"seconds": 60})).unwrap().unwrap();
        assert_eq!(played["from"], json!(24_000), "{played}");
        assert!(played["to"].as_i64().unwrap() >= 24_000, "{played}");

        let rec = d.execute(&mut e, "transport.record", &json!({"seconds": 60})).unwrap().unwrap();
        assert_eq!((rec["from"].as_i64().unwrap(), rec["to"].as_i64().unwrap()), (24_000, 38_400), "{rec}");
    }

    #[test]
    fn loop_playback_starts_with_pre_roll() {
        let (mut e, mut d) = keyboard(|_| {});
        e.execute("options.loop_playback", &json!({"value": true})).unwrap();
        e.execute("options.pre_post_roll", &json!({"value": true})).unwrap();
        e.execute("options.pre_roll", &json!({"length": 19_200})).unwrap();
        e.execute("edit.select", &json!({"start": 28_800, "end": 48_000})).unwrap();
        let r = d.execute(&mut e, "transport.play", &json!({"seconds": 0.1})).unwrap().unwrap();
        assert_eq!(r["from"], json!(9_600), "{r}");
    }

    #[test]
    fn play_reports_when_system_midi_cannot_be_opened() {
        let mut e = Engine::default();
        let mut d = Devices::with_midi(|off| {
            let mut inputs = MidiInputs::with_port_names(off, vec![]);
            inputs.set_unavailable(Some("no ALSA sequencer".into()));
            inputs.rescan();
            inputs
        });
        d.open_output = |e| Player::on(crate::Tried::NoDevice, &e.session_arc()).started(e.session_arc(), e.state_generations());
        let r = d.execute(&mut e, "transport.play", &json!({"seconds": 0.1})).unwrap().unwrap();
        assert!(r["problems"].to_string().contains("no ALSA sequencer"), "{r}");
    }

    /// Whether the audio thread answers for `pass`. On a busy computer it can start late, so this
    /// waits up to ten seconds, where Stop gives up after a tenth of one.
    fn answers(feed: &MidiFeed, pass: u64) -> bool {
        (0..100).any(|_| midi_pass::await_captured(feed, pass))
    }

    #[test]
    fn notes_played_before_the_transport_starts_go_to_the_start_of_the_take() {
        let (mut e, _) = keyboard(|_| {});
        let inputs = MidiInputs::with_port_names(vec![], vec!["Keys".into()]);
        let feed = Arc::clone(inputs.feed());
        let player = Player::on(crate::Tried::NoDevice, &e.session_arc()).started(e.session_arc(), e.state_generations());
        player.set_midi(Arc::clone(&feed));
        let start = 9_600;
        let end = 28_800;
        let take = PassTake::begin(&e, &feed, start);
        player.set_recording(true);
        player.set_punch(Some(Range::new(start, end)));
        // Played after PassTake::begin and before player.play starts the transport.
        feed.receive(0, &[0x90, 60, 100]);
        feed.receive(0, &[0x80, 60, 0]);
        player.play(start, Some(end), None);
        let asked = Instant::now();
        while player.position() == start && asked.elapsed() < START_LIMIT {
            std::thread::sleep(TICK);
        }
        player.stop();
        let ended = feed.end_pass();
        player.end_recording(ended);
        assert!(answers(&feed, ended));
        let (range, kind) = midi_pass::midi_take_span(None, Some(Range::new(start, end)), start, end, midi_pass::stopped(&feed, ended));
        let (made, _, _) = take.finish(&mut e, &feed, range, Some(end), kind, false);
        assert_eq!(made.clips.len(), 1);
        assert_eq!(notes(&e).len(), 1);

        // Stopped before the audio engine ever started the transport: drops events.
        let (mut e, _) = keyboard(|_| {});
        let inputs = MidiInputs::with_port_names(vec![], vec!["Keys".into()]);
        let feed = Arc::clone(inputs.feed());
        let player = Player::on(crate::Tried::NoDevice, &e.session_arc()).started(e.session_arc(), e.state_generations());
        player.set_midi(Arc::clone(&feed));
        let take = PassTake::begin(&e, &feed, start);
        player.set_recording(true);
        feed.receive(0, &[0x90, 60, 100]);
        feed.receive(0, &[0x80, 60, 0]);
        let ended = feed.end_pass();
        player.end_recording(ended);
        assert!(answers(&feed, ended));
        assert!(feed.stopped_before_it_ran());
        let (made, _, _) = take.finish(&mut e, &feed, Range::new(start, end), Some(end), soundcraft_engine::io::MidiPass::Linear, false);
        assert!(made.clips.is_empty());
    }

    #[test]
    fn a_port_disconnected_during_a_pass_is_reported_even_if_it_returns() {
        let (e, _) = keyboard(|_| {});
        let mut inputs = MidiInputs::with_port_names(vec![], vec!["Keys".into()]);
        let player = Player::on(crate::Tried::NoDevice, &e.session_arc()).started(e.session_arc(), e.state_generations());
        let pass = Pass { from: 0, end: None, looped: None, punch: None, seconds: 0.1 };
        // Remove the port before the pass ends (shorter than RESCAN, so only the final rescan sees it).
        inputs.set_port_names(vec![]);
        let ran = run(&e, &player, &mut inputs, pass, &StopSwitch::default(), &mut |_| {});
        assert_eq!(ran.disconnected, vec!["Keys"]);

        // Disconnecting and reconnecting between rescans keeps the port in the reported list.
        let mut inputs = MidiInputs::with_port_names(vec![], vec!["Keys".into()]);
        let mut gone = Vec::new();
        inputs.set_port_names(vec![]);
        inputs.rescan();
        take_disconnected(&mut inputs, &mut gone);
        inputs.set_port_names(vec!["Keys".into()]);
        inputs.rescan();
        take_disconnected(&mut inputs, &mut gone);
        assert_eq!(gone, vec!["Keys"]);
    }

    #[test]
    fn a_device_switched_off_stays_off_for_the_run() {
        let (mut e, mut d) = keyboard(one_note);
        let mut devices = |e: &mut Engine, p: Value| d.execute(e, "setup.midi_input_devices", &p).unwrap().unwrap()["ports"][0]["open"].clone();
        assert_eq!(devices(&mut e, json!({})), json!(true));
        devices(&mut e, json!({"disable": ["Keys"]}));
        assert_eq!(devices(&mut e, json!({})), json!(false));
        let slip = d.execute(&mut e, "setup.midi_input_devices", &json!({"disable": ["Kesy"]})).unwrap().unwrap();
        assert_eq!(slip["not_connected"], json!(["Kesy"]));
        let refused = d.execute(&mut e, "transport.record", &json!({"seconds": 1})).unwrap().unwrap_err();
        assert!(refused.to_string().contains("no MIDI input device"), "{refused}");
    }

    #[test]
    fn play_runs_for_its_seconds_or_to_the_end_of_the_selection() {
        let (mut e, mut d) = keyboard(|_| {});
        let mut to = |e: &mut Engine, p: Value| d.execute(e, "transport.play", &p).unwrap().unwrap()["to"].as_i64().unwrap();
        assert!(to(&mut e, json!({"seconds": 0.2})) >= 9_600);
        assert!(to(&mut e, json!({"seconds": 0.2, "from": 96_000})) >= 96_000 + 9_600);
        e.execute("edit.select", &json!({"start": 0, "end": 4_800})).unwrap();
        assert!(to(&mut e, json!({"seconds": 60})) < 48_000);
    }

    /// Ctrl+C at the terminal: what was played until then is in the take.
    #[test]
    fn a_recording_stopped_early_keeps_what_was_played() {
        let stop = StopSwitch::default();
        assert!(!stop.stop(), "nothing runs yet");
        let press = stop.clone();
        let (mut e, d) = keyboard(move |feed| {
            one_note(feed);
            std::thread::sleep(Duration::from_millis(200));
            assert!(press.stop());
        });
        let mut d = d.stopped_by(stop.clone());
        let r = d.execute(&mut e, "transport.record", &json!({"seconds": 3600})).unwrap().unwrap();
        assert_eq!(notes(&e).len(), 1, "{r}");
        assert!(!stop.stop());
    }

    /// An agent whose connection closed: its take ends there too, and nothing plays after it.
    #[test]
    fn a_recording_whose_client_left_keeps_what_was_played() {
        let stop = StopSwitch::default();
        let leave = stop.clone();
        let (mut e, d) = keyboard(move |feed| {
            one_note(feed);
            std::thread::sleep(Duration::from_millis(200));
            leave.close();
        });
        let mut d = d.stopped_by(stop);
        let r = d.execute(&mut e, "transport.record", &json!({"seconds": 600})).unwrap().unwrap();
        assert_eq!(notes(&e).len(), 1, "{r}");
        let began = Instant::now();
        d.execute(&mut e, "transport.play", &json!({"seconds": 600})).unwrap().unwrap();
        assert!(began.elapsed() < Duration::from_secs(60));
    }

    #[test]
    fn a_port_another_program_holds_is_named() {
        let port = |name: &str, enabled, open| MidiPort { name: name.into(), enabled, open };
        let said = not_open(&[port("Keys", true, false), port("Pad", true, true), port("Off", false, false)]).unwrap();
        assert!(said.contains("Keys") && !said.contains("Pad") && !said.contains("Off"), "{said}");
        assert_eq!(not_open(&[port("Pad", true, true)]), None);
    }
}
