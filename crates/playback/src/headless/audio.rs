//! Audio recording without a window: the record-enabled audio tracks take in the default audio
//! input, in a line from the insertion point or over the timeline selection.
//!
//! The takes are planned and placed by the engine code the window uses. What decides where a take
//! lands ([`placement`]) follows the window's own rule, which a test in the window's crate holds it to.

use super::{Devices, Pass, START_LIMIT, StopSwitch, TICK, cue, device_name, problems, trouble_text};
use crate::Player;
use crate::latency::{self, Moment};
use crate::record::{Recorder, TakeFiles, Trouble};
use serde_json::{Value, json};
use soundcraft_engine::io::{self, Recording, Take, TakePlan};
use soundcraft_engine::{Engine, EngineError, file_access};
use soundcraft_model::TrackId;
use soundcraft_time::{Range, Samples};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How long an input that delivers audio may take to report its latency, which places the take.
const LATENCY_LIMIT: Duration = Duration::from_millis(250);
/// How much longer than its length the input may take to deliver the end of a take.
const LATE_LIMIT: Duration = Duration::from_secs(1);
/// A round trip from which on the devices' reports are not believed.
const LONGEST_ROUND_TRIP: Duration = Duration::from_secs(1);

/// Session samples a take's first sample precedes the record start by, at the session's `rate`:
/// from when it was `captured` to when the record start was `heard`, both as the devices report
/// them. Without both moments and both latencies, or when they are a second or more apart, only the
/// mix's delay `compensation` applies.
pub fn placement(
    heard: Option<(Moment, Option<Duration>)>,
    captured: Option<Moment>,
    input_latency: Option<Duration>,
    compensation: Samples,
    rate: f64,
) -> Samples {
    let timed = || {
        let (heard, output_latency) = heard?;
        let round_trip = Some(output_latency? + input_latency?).filter(|t| *t < LONGEST_ROUND_TRIP);
        round_trip?;
        let offset = latency::placement_offset(heard, captured?, rate, round_trip);
        ((offset.unsigned_abs() as f64) < rate).then_some(offset)
    };
    timed().unwrap_or(compensation)
}

/// [`placement`] of the take `input` records to what `player` plays from `start`.
fn placed_by(player: &Player, input: &Recorder, start: Samples, rate: f64) -> Samples {
    let (captured, latency) = (input.first_capture(), input.first_capture_latency());
    let heard = player.take_start_heard(start, rate, None, captured, latency);
    placement(heard, captured, latency, player.take_start_compensation(start, rate), rate)
}

/// Record the default audio input onto the record-enabled audio tracks for `seconds`, or to the end
/// of the timeline selection when that comes first.
pub(super) fn record(devices: &Devices, e: &mut Engine, id: &str, seconds: f64) -> Result<Value, EngineError> {
    let refused = |why: String| EngineError::Disabled(id.into(), why);
    let media_folder = check(e).map_err(refused)??;
    let session_rate = e.session().sample_rate;
    let sel = soundcraft_engine::playback_range(e.session());
    let start = sel.start.max(0);
    let mut end = start.saturating_add(session_rate.samples(seconds).max(1));
    if !sel.is_empty() {
        end = end.min(sel.end);
    }
    let _running = devices.stop.start();
    // The output first, as in the window: it may switch the rate of a device that is the input too.
    let player = devices.player(e, id)?;
    let mut input = (devices.open_input)().map_err(|why| refused(format!("the audio input could not be opened: {why}")))?;
    let mut plan = io::plan_takes(e, Path::new(""), input.channels)?;
    if plan.is_empty() {
        return Err(refused(io::refused_takes(e.session()).join("; ")));
    }
    if let Some(folder) = &media_folder {
        for (_, _, path) in &mut plan {
            *path = io::take_into(folder, path);
        }
    }
    // The take is written on a thread of its own, where an agent's folders are not in force: a link
    // can lead the folder beside the session out of them. It is read back to be placed.
    for (_, _, path) in &plan {
        file_access::check_write(path).and_then(|()| file_access::check_read(path)).map_err(EngineError::Io)?;
    }
    await_input(&mut input, &devices.stop).map_err(refused)?;
    await_output(&player, &devices.stop).map_err(refused)?;
    if devices.stop.asked() {
        let problems = ["stopped before the recording started: nothing was recorded"];
        return Ok(json!({"clips": [], "from": start, "to": start, "audio_device": null, "audio_input": input.device_name, "problems": problems}));
    }
    let pass = Pass { from: start, end: Some(end), looped: None, punch: Some(Range::new(start, end)), seconds };
    // Before the input is armed: a slow read is no part of the take.
    cue(e, pass);
    let takes = arm(e, &mut input, plan, media_folder.is_some())?;
    player.set_recording(true);
    player.set_punch(pass.punch);
    let dropouts = player.dropouts();
    let mut ran = run(&player, &mut input, pass, &devices.stop);
    let rate = session_rate.as_f64();
    if !ran.whole {
        // The take ends with what was heard then: the output had played ahead of that.
        let latency = player.output_latency().map_or(0, |l| (l.as_secs_f64() * rate).round() as Samples);
        let behind = latency.saturating_add(player.take_start_compensation(start, rate)).max(0);
        end = ran.at.saturating_sub(behind).clamp(start, end);
    }
    player.set_recording(false);
    if ran.problem.is_none() && end > start {
        // A short pass can be over before the input's first block, whose timing places the take.
        ran.problem = await_frames(&mut input, 1);
    }
    let shift = placed_by(&player, &input, start, rate);
    // What was played at the end reaches the input a round trip later.
    let kept = (end - start).saturating_add(shift).max(0);
    let frames = if end > start { (kept as f64 * f64::from(input.take_rate()) / rate.max(1.0)).ceil() as u64 } else { 0 };
    if ran.problem.is_none() {
        ran.problem = await_frames(&mut input, frames);
    }
    let skipped = player.dropouts() > dropouts;
    player.stop();
    let cut_off = ran.problem.is_some();
    let mut problems = problems(&player, ran.problem);
    let (files, problem) = input.finish();
    // A failed write that ended the pass is in there already.
    problems.extend(problem.filter(|p| !problems.contains(p)));
    if skipped {
        problems.push("the audio output skipped during the take: what comes after the skip may be out of time".into());
    }
    problems.extend(notes(&input));
    problems.extend(io::refused_takes(e.session()));
    let plan = Recording {
        start,
        pass: None,
        punch: Some(Range::new(start, end)),
        placement_offset: shift,
        record_offset: 0,
        rate: input.take_rate(),
        takes,
        new_playlists: false,
        placed: Vec::new(),
    };
    let (placed, _) = if cut_off { io::finish_recording_cut_off(e, &plan, files) } else { io::finish_recording_keeping(e, &plan, files) };
    problems.extend(placed.load_errors);
    problems.extend(placed.write_errors);
    if placed.clips.is_empty() {
        problems.push("nothing was recorded".into());
    }
    let clips: Vec<u64> = placed.clips.iter().map(|c| c.0).collect();
    Ok(json!({
        "clips": clips,
        "from": start,
        "to": end,
        "audio_device": device_name(&player),
        "audio_input": input.device_name,
        "problems": problems,
    }))
}

/// Recheck the destinations after the devices have started, just before opening the take files.
fn arm(e: &mut Engine, input: &mut Recorder, plan: Vec<(TrackId, TakePlan, PathBuf)>, managed: bool) -> Result<Vec<Take>, EngineError> {
    let create_parent = !managed && io::prepare_take_folders(e, &plan)?;
    let takes: Vec<Take> = plan
        .iter()
        .map(|(track, from, path)| Take { track: *track, path: path.clone(), channels: from.channels(), bus: false, input_offset: 0 })
        .collect();
    let inputs = plan.into_iter().filter_map(|(track, from, path)| match from {
        TakePlan::Input(channels) => Some((track, channels, path)),
        TakePlan::Bus(..) => None,
    });
    let files = TakeFiles {
        create_parent,
        samples: io::take_file_samples(input.take_rate(), e.session().sample_rate.hz()),
        part: io::take_part,
        header: io::take_header,
    };
    input.arm(inputs.collect(), files).map_err(EngineError::Io)?;
    io::bind_take_destinations(e, &takes, Path::new(""));
    Ok(takes)
}

/// Why the session can't be recorded this way, before any device is opened. Else the Media Folder
/// its takes go into, when one is set.
fn check(e: &Engine) -> Result<Result<Option<PathBuf>, EngineError>, String> {
    let s = e.session();
    let needs_window = |what: &str| Err(format!("{what} needs the open SoundCraft window"));
    if io::records_midi(e) {
        return Err("audio and MIDI tracks are both record-enabled: without the open SoundCraft window they record one after the other".into());
    }
    if io::take_inputs(s, 0).any(|(_, from)| matches!(from, TakePlan::Bus(..))) {
        return needs_window("recording a bus");
    }
    if s.edit.loop_record && crate::loops(soundcraft_engine::playback_range(s)) {
        return needs_window("Loop Record on audio tracks (`options.loop_record`)");
    }
    if s.edit.pre_post_roll && (s.edit.pre_roll > 0 || s.edit.post_roll > 0) {
        return needs_window("recording audio with pre- or post-roll (`options.pre_post_roll`)");
    }
    let folder = io::record_folder(e);
    if matches!(folder, Ok(None)) && e.path.is_none() {
        return Err("the session was never saved, so save it first (`session.save`) before recording audio".into());
    }
    Ok(folder)
}

/// Wait until `input` delivers audio, and for a moment until it reported its latency.
fn await_input(input: &mut Recorder, stop: &StopSwitch) -> Result<(), String> {
    let opened = Instant::now();
    let mut delivers: Option<Instant> = None;
    while !stop.asked() {
        if let Some(trouble) = input.trouble() {
            return Err(input_trouble(trouble));
        }
        if delivers.is_none() && input.input_callbacks() > 0 {
            delivers = Some(Instant::now());
        }
        match delivers {
            Some(at) if input.input_latency().is_some() || at.elapsed() >= LATENCY_LIMIT => break,
            None if opened.elapsed() > START_LIMIT => {
                return Err(format!("the audio input “{}” did not start: the system may be asking whether it may be used", input.device_name));
            }
            _ => std::thread::sleep(TICK),
        }
    }
    Ok(())
}

/// Wait until the output asks for audio. Started before that, the input is ahead of an output that starts
/// slowly, and from a second on [`placement`] doesn't go by the devices.
fn await_output(player: &Player, stop: &StopSwitch) -> Result<(), String> {
    let opened = Instant::now();
    while !player.silent && player.health().callbacks == 0 && !stop.asked() {
        if let Some(trouble) = player.trouble() {
            return Err(trouble_text(trouble).into());
        }
        if opened.elapsed() > START_LIMIT {
            return Err("the audio output did not start".into());
        }
        std::thread::sleep(TICK);
    }
    Ok(())
}

/// How a pass ended.
struct Ran {
    at: Samples,
    /// It played to its end.
    whole: bool,
    problem: Option<String>,
}

/// Play `pass` until its end, `stop`, or a problem with a device or the disk.
fn run(player: &Player, input: &mut Recorder, pass: Pass, stop: &StopSwitch) -> Ran {
    player.play(pass.from, pass.end, None);
    let asked = Instant::now();
    loop {
        std::thread::sleep(TICK);
        // Plug-ins get the time the window gives them every frame.
        player.idle();
        // Read first: the position is then the one it stopped at.
        let playing = player.is_playing();
        let at = player.position();
        let ended = |whole, problem| Ran { at, whole, problem };
        if let Some(trouble) = player.trouble() {
            return ended(false, Some(trouble_text(trouble).into()));
        }
        if let Some(trouble) = input.trouble() {
            return ended(false, Some(input_trouble(trouble)));
        }
        if !playing {
            return ended(true, None);
        }
        if stop.asked() {
            return ended(false, None);
        }
        if at == pass.from && asked.elapsed() > START_LIMIT {
            return ended(false, Some("the audio output did not start".into()));
        }
    }
}

/// Wait until the take holds `frames`. What went wrong when it won't.
fn await_frames(input: &mut Recorder, frames: u64) -> Option<String> {
    let left = frames.saturating_sub(input.taken()) as f64 / f64::from(input.take_rate().max(1));
    let limit = Duration::try_from_secs_f64(left).unwrap_or_default() + LATE_LIMIT;
    let asked = Instant::now();
    while input.taken() < frames {
        if let Some(trouble) = input.trouble() {
            return Some(input_trouble(trouble));
        }
        if asked.elapsed() > limit {
            return Some("the audio input stopped before the end of the take: its end is missing".into());
        }
        std::thread::sleep(TICK);
    }
    None
}

fn input_trouble(t: Trouble) -> String {
    match t {
        Trouble::Device(why) | Trouble::Reset(why) | Trouble::Disk(why) | Trouble::Bug(why) => why,
    }
}

/// What to know about the take `input` finished.
fn notes(input: &Recorder) -> Vec<String> {
    let mut notes = Vec::new();
    if input.fell_back {
        notes.push(format!("the default audio input did not open: recorded from “{}”", input.device_name));
    }
    if input.skipped() {
        notes.push("the audio input skipped during the take: what follows the gap comes too early".into());
    }
    let silent: Vec<String> = input.silent_in_take().iter().map(|c| format!("In {}", c + 1)).collect();
    if !silent.is_empty() {
        notes.push(format!(
            "{} delivered only silence: check the cable, and whether the system lets this program use the audio input",
            silent.join(", ")
        ));
    }
    notes
}

#[cfg(test)]
mod tests;
