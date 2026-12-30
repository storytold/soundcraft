//! MIDI devices, playback and MIDI recording for a caller without a window (`soundcraft-cli`,
//! headless MCP): what the app does every frame, done here while one command runs.
//!
//! The devices are open only while a command needs them. A command that plays or records takes
//! `seconds` and returns when they are over, as nobody is there to press Stop.

use crate::midi::{MidiFeed, MidiInputs, MidiPort};
use crate::midi_pass::{self, PassTake};
use crate::{AudioConfig, OutputTrouble, Player};
use serde_json::{Value, json};
use soundcraft_engine::cmd::{bad, position_param};
use soundcraft_engine::{Engine, EngineError};
use soundcraft_time::{Range, Samples};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::time::{Duration, Instant};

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
}

impl Devices {
    /// Devices whose MIDI inputs are opened by `open` (given the names switched off).
    pub fn with_midi(open: impl Fn(Vec<String>) -> MidiInputs + 'static) -> Devices {
        Devices { disabled: Vec::new(), open_midi: Box::new(open), open_output: default_output, stop: StopSwitch::default(), longest: MAX_SECONDS }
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
        let sel = edit.selection;
        let (pre, post) = if edit.pre_post_roll { (edit.pre_roll, edit.post_roll) } else { (0, 0) };
        let pass = if let Some(at) = position_param(e, id, p, "from")? {
            Pass { from: at.max(0), end: None, looped: None, punch: None, seconds }
        } else if edit.loop_playback && !sel.is_empty() {
            Pass { from: sel.start, end: None, looped: Some(sel), punch: None, seconds }
        } else {
            Pass { from: (sel.start - pre).max(0), end: (!sel.is_empty()).then_some(sel.end + post), looped: None, punch: None, seconds }
        };
        // Declared before the player, so it says the command runs until the player has closed.
        let _running = self.stop.start();
        let mut inputs = (self.open_midi)(self.disabled.clone());
        let player = self.player(e, id)?;
        player.set_midi(Arc::clone(inputs.feed()));
        let ran = run(e, &player, &mut inputs, pass, &self.stop, &mut |_| {});
        hear_out(&player, &ran);
        player.stop();
        let mut problems = problems(&player, ran.problem);
        problems.extend(not_open(inputs.ports()));
        Ok(json!({"from": pass.from, "to": ran.at, "audio_device": device_name(&player), "problems": problems}))
    }

    /// Record what is played on the MIDI devices onto the record-enabled MIDI and instrument
    /// tracks: into the edit selection when there is one, round it with Loop Record on, or from the
    /// insertion point.
    fn record(&mut self, e: &mut Engine, p: &Value) -> Result<Value, EngineError> {
        let id = "transport.record";
        let seconds = seconds(id, p, self.longest)?;
        let refused = |why: &str| Err(EngineError::Disabled(id.into(), why.into()));
        if e.session().tracks.iter().any(|t| t.mixer.record_arm && !t.inactive && !t.kind.is_midi()) {
            return refused(
                "an audio track is record-enabled, and recording audio needs the open SoundCraft window: without it only MIDI and instrument tracks record",
            );
        }
        if !soundcraft_engine::io::records_midi(e) {
            return refused("no MIDI or instrument track is record-enabled (`mix.record_arm`)");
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
        let mut take = PassTake::begin(e, &feed);
        player.set_recording(true);
        player.set_punch(pass.punch);
        let ran = run(e, &player, &mut inputs, pass, &self.stop, &mut |feed| take.collect(feed));
        player.stop();
        let ended = feed.end_pass();
        player.end_recording(ended);
        let confirmed = midi_pass::await_captured(&feed, ended);
        let at = midi_pass::pass_stop(Some(player.position()), ran.at);
        let (range, kind) = midi_pass::midi_take_span(pass.looped, pass.punch, pass.from, at, midi_pass::stopped(&feed, ended));
        let (made, lost) = take.finish(e, &feed, range, pass.punch.map(|p| p.end), kind, false);
        let mut problems = problems(&player, ran.problem);
        problems.extend(closed);
        if made.gaps > 0 || lost > 0 {
            problems.push("MIDI input was dropped during the take: it is incomplete, and notes held at that point end there".into());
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

/// Where a record pass from stop runs, as Record in the window does it.
fn record_pass(e: &Engine, seconds: f64) -> Pass {
    let edit = &e.session().edit;
    let sel = edit.selection;
    let (pre, post) = if edit.pre_post_roll { (edit.pre_roll, edit.post_roll) } else { (0, 0) };
    let from = (sel.start - pre).max(0);
    let punch = (!sel.is_empty()).then_some(sel);
    let looped = punch.filter(|r| edit.loop_record && crate::loops(*r));
    let end = if looped.is_some() { None } else { punch.map(|r| r.end + post) };
    Pass { from, end, looped, punch, seconds }
}

/// Play `pass` until it is over: its `seconds`, its end, `stop`, or a problem with the audio output.
/// `each` runs all along, for what the caller collects.
fn run(e: &Engine, player: &Player, inputs: &mut MidiInputs, pass: Pass, stop: &StopSwitch, each: &mut dyn FnMut(&MidiFeed)) -> Ran {
    let length = e.session().sample_rate.samples(pass.seconds).max(1);
    match pass.looped {
        Some(l) => soundcraft_mix::cue_streams(e.session(), &[pass.from, l.start]),
        None => soundcraft_mix::cue_streams(e.session(), &[pass.from]),
    }
    player.play(pass.from, pass.end, pass.looped);
    let asked = Instant::now();
    let mut started: Option<Instant> = None;
    let mut scanned = asked;
    loop {
        std::thread::sleep(TICK);
        each(inputs.feed());
        // Plug-ins get the time the window gives them every frame.
        player.idle();
        let at = player.position();
        if let Some(trouble) = player.trouble() {
            return Ran { at, problem: Some(trouble_text(trouble).into()) };
        }
        if !player.is_playing() || stop.asked() {
            return Ran { at, problem: None };
        }
        if at != pass.from && started.is_none() {
            started = Some(Instant::now());
        }
        match started {
            None if asked.elapsed() > START_LIMIT => return Ran { at, problem: Some("the audio output did not start".into()) },
            // A loop comes back to where it was: only the clock says how long it has run.
            Some(t) if pass.looped.is_some() && t.elapsed().as_secs_f64() >= pass.seconds => return Ran { at, problem: None },
            Some(_) if pass.looped.is_none() && at - pass.from >= length => return Ran { at, problem: None },
            _ => {}
        }
        if scanned.elapsed() >= RESCAN {
            scanned = Instant::now();
            inputs.rescan();
        }
    }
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
        let (mut e, mut d) = keyboard(|feed| {
            for _ in 0..3 {
                one_note(Arc::clone(&feed));
            }
        });
        e.execute("options.loop_record", &json!({"value": true})).unwrap();
        e.execute("edit.select", &json!({"start": 0, "end": 28_800})).unwrap();
        let r = d.execute(&mut e, "transport.record", &json!({"seconds": 1.7})).unwrap().unwrap();
        assert!(notes(&e).len() >= 3, "{r}");
        assert_eq!(e.session().tracks[0].clips()[0].range().end, 28_800);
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
