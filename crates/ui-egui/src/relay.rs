//! RELAY, the insert for outboard hardware, as far as the app has a part in it: the audio device open as wide as the
//! inserts need, the measurement of the round trip, and the bounce in real time, which the hardware needs.

use crate::SoundApp;
use serde_json::{Value, json};
use soundcraft_dsp::plugins::relay::{Ping, RoundTrip};
use soundcraft_engine::cmd::relay::SETUP;
use soundcraft_model::{Insert, TrackId};
use std::sync::Arc;

type At = (TrackId, usize);

/// What came of the last measurement.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Stage {
    Found {
        samples: usize,
        inverted: bool,
        gain_db: f32,
    },
    /// The burst did not come back.
    Nothing,
    /// The audio thread never began it.
    NotRun,
}

/// How an insert's round trip stands.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum State {
    Never,
    /// Measured with other devices or buffers than those open now.
    Stale,
    Measured,
    /// How far a measurement got, 0 to 1.
    Measuring(f32),
}

#[derive(Default)]
pub struct RelayApp {
    running: Option<Running>,
    pub(crate) said: Option<(At, Stage)>,
    /// The device opened its input before its output, or tried to: only ASIO minds.
    pub(crate) input_first: bool,
    /// Opening the device wider did not help: not tried again for the same need.
    tried: usize,
    pub(crate) bounce: Option<LiveBounce>,
    /// What was wrong with the recorded mix, for when its file is written.
    pub(crate) bounced_with: Option<&'static str>,
}

struct Running {
    at: At,
    ping: Arc<Ping>,
    /// When it last got on, by the app's clock.
    seen: (usize, f64),
    answer: Option<std::sync::mpsc::Receiver<Option<RoundTrip>>>,
    /// [`SoundApp::relay_setup`] once the burst was under way.
    setup: Option<f32>,
    /// How many more times it may begin again.
    again: u32,
}

impl SoundApp {
    /// How many outputs and inputs the audio device has.
    pub(crate) fn relay_channels(&self) -> (usize, usize) {
        (self.player().map_or(0, |p| usize::from(p.device_max_channels.max(p.device_channels))), self.available_input_channels())
    }

    /// A number for all that the round trip depends on besides the unit: devices, rates and buffers, and how their
    /// callbacks fell where these are not in step. 0 while something isn't open.
    fn relay_setup(&self) -> f32 {
        use std::hash::{Hash, Hasher};
        let (Some(p), Some(r)) = (self.player.as_ref().filter(|p| !p.silent), &self.recorder) else { return 0.0 };
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (&p.device_id, p.device_rate, p.device_buffer, p.device_buffer_running).hash(&mut h);
        (&r.device_id, r.sample_rate, r.monitor.timing(), self.relay.input_first, self.engine.session().sample_rate.hz()).hash(&mut h);
        // Kept as `f32`, which holds whole numbers up to here.
        ((h.finish() & 0x00ff_ffff) as u32).max(1) as f32
    }

    pub(crate) fn relay_state(&self, tid: TrackId, slot: usize, ins: &Insert) -> State {
        if let Some(r) = self.relay.running.as_ref().filter(|r| r.at == (tid, slot)) {
            let (done, of) = r.ping.progress();
            return State::Measuring(done as f32 / of.max(1) as f32);
        }
        match ins.params.get(SETUP) {
            None => State::Never,
            Some(with) if *with == self.relay_setup() => State::Measured,
            Some(_) => State::Stale,
        }
    }

    /// Sets a round trip that somebody typed, for the devices open now.
    pub(crate) fn set_relay_latency(&mut self, tid: TrackId, slot: usize, samples: f32) {
        let params = json!({"track": tid.0, "slot": slot, "latency": samples.round() as u64, "setup": self.relay_setup()});
        let _ = self.engine.execute_merged("mix.relay_measured", &params, "relay_latency");
    }

    /// Plays the burst through the unit of this insert and listens for it.
    pub(crate) fn measure_relay(&mut self, tid: TrackId, slot: usize) {
        self.begin_measurement((tid, slot), 3);
    }

    fn begin_measurement(&mut self, (tid, slot): At, again: u32) {
        self.relay.said = None;
        let Some(p) = self.player.as_ref().filter(|p| !p.lost()) else {
            self.relay.said = Some(((tid, slot), Stage::NotRun));
            return;
        };
        self.relay.running = Some(Running { at: (tid, slot), ping: p.ping(tid, slot), seen: (0, self.uptime), answer: None, setup: None, again });
    }

    /// Follows what runs, once a frame.
    pub(crate) fn follow_relay(&mut self, ctx: &egui::Context) {
        self.widen_output();
        self.follow_live_bounce(ctx);
        let setup = self.relay_setup();
        let Some(run) = &mut self.relay.running else { return };
        ctx.request_repaint();
        if run.ping.finished() && run.answer.is_none() {
            // Finding the burst takes a moment.
            let (tx, rx) = std::sync::mpsc::channel();
            let ping = Arc::clone(&run.ping);
            let find = move || {
                let _ = tx.send(ping.result());
            };
            if std::thread::Builder::new().name("relay-measure".into()).spawn(find).is_ok() {
                run.answer = Some(rx);
            }
        }
        let done = run.ping.progress().0;
        if done != run.seen.0 {
            run.seen = (done, self.uptime);
            run.setup.get_or_insert(setup);
        }
        let found = match run.answer.as_ref().map(std::sync::mpsc::Receiver::try_recv) {
            Some(Ok(found)) => found,
            Some(Err(std::sync::mpsc::TryRecvError::Empty)) => return,
            Some(Err(std::sync::mpsc::TryRecvError::Disconnected)) => None,
            // It begins once input and output are in step, which takes a few seconds.
            None if self.uptime - run.seen.1 > 10.0 => {
                let at = run.at;
                self.relay.running = None;
                self.relay.said = Some((at, Stage::NotRun));
                return;
            }
            None => return,
        };
        let (at, again) = (run.at, run.again);
        let moved = run.setup.is_some_and(|with| with != setup);
        self.relay.running = None;
        // Input and output were put in step anew while the burst was out: what was found holds for neither.
        if moved && again > 0 {
            self.begin_measurement(at, again - 1);
            return;
        }
        let stage = match found {
            Some(RoundTrip { samples, inverted, gain_db }) => {
                let params = json!({"track": at.0.0, "slot": at.1, "latency": samples, "inverted": inverted, "setup": self.relay_setup()});
                let _ = self.run("mix.relay_measured", params);
                Stage::Found { samples, inverted, gain_db }
            }
            None => Stage::Nothing,
        };
        self.relay.said = Some((at, stage));
    }

    /// Opens the audio device again when the session plays on outputs it has but that are not open. Not while something
    /// plays: it would stop.
    fn widen_output(&mut self) {
        let Some(p) = self.player.as_ref().filter(|p| !p.silent && !p.lost() && !p.output_pending()) else { return };
        let (max, wide) = (usize::from(p.device_max_channels), usize::from(p.device_channels));
        // The input opens again by itself, as wide as it is needed by then.
        let inputs = soundcraft_mix::device_inputs_needed(self.engine.session());
        let still = !self.engine.transport.playing && !self.engine.transport.recording && self.take_tail.is_none();
        if still && self.recorder.as_ref().is_some_and(|r| r.channels < inputs && inputs <= r.widest) {
            self.recorder = None;
        }
        let needed = soundcraft_mix::device_outputs_needed(self.engine.session());
        let wider = needed > wide && needed <= max && needed != self.relay.tried;
        let turn = !self.relay.input_first
            && self.recorder.is_some()
            && crate::app::one_driver_per_process(&self.ui.audio)
            && soundcraft_mix::uses_hardware(self.engine.session());
        if !still || !(wider || turn) {
            return;
        }
        self.relay.tried = needed;
        let _ = self.apply_audio_config(self.ui.audio.clone());
    }
}

/// A bounce in real time: the mix is recorded while it plays, then written like any other bounce.
pub(crate) struct LiveBounce {
    params: Value,
    range: soundcraft_time::Range,
    capture: Arc<soundcraft_playback::record::MixCapture>,
    stop: Arc<std::sync::atomic::AtomicBool>,
    frames: Arc<std::sync::atomic::AtomicUsize>,
    reader: Option<std::thread::JoinHandle<Vec<Vec<f32>>>>,
    dropouts: u64,
    /// [`SoundApp::relay_setup`] when it began.
    setup: f32,
    cancelled: bool,
}

impl LiveBounce {
    fn needed(&self) -> usize {
        usize::try_from(self.range.len()).unwrap_or(0).saturating_add(self.capture.latency())
    }

    pub(crate) fn progress(&self) -> f32 {
        let done = self.frames.load(std::sync::atomic::Ordering::Relaxed);
        (done as f32 / self.needed().max(1) as f32).min(1.0)
    }

    pub(crate) fn path(&self) -> &str {
        self.params["path"].as_str().unwrap_or_default()
    }

    pub(crate) fn cancel(&mut self) {
        self.cancelled = true;
    }

    fn end(mut self) -> Vec<Vec<f32>> {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        self.reader.take().and_then(|r| r.join().ok()).unwrap_or_default()
    }
}

/// Starts the bounce `params` ask for, in real time. An error says why it can't.
pub(crate) fn start_live_bounce(app: &mut SoundApp, params: &Value) -> Result<(), String> {
    let error = |e: soundcraft_engine::EngineError| crate::localization::error_text(&e.to_string());
    if app.player.as_ref().is_none_or(|p| p.silent || p.lost()) || app.recorder.is_none() {
        return Err(crate::localization::text("RELAY needs the audio device to bounce: check Setup › Playback Engine").into());
    }
    if params.get("source").is_some_and(|s| s.as_str().is_some_and(|s| !s.eq_ignore_ascii_case("main"))) {
        return Err(crate::localization::text("With RELAY only the main mix can be bounced").into());
    }
    let s = app.engine.session();
    let unmeasured = soundcraft_mix::hardware_inserts(s).filter(|(.., route)| route.send.is_some() && route.ret.is_some()).any(|(t, slot, ..)| {
        let ins = s.track(t).and_then(|t| t.mixer.inserts.get(slot)?.as_ref());
        ins.is_some_and(|ins| !matches!(app.relay_state(t, slot, ins), State::Measured))
    });
    if unmeasured {
        return Err(crate::localization::text("Measure RELAY's round trip first: its return would be out of time in the bounce").into());
    }
    if app.is_playing() {
        app.stop_play_unasked();
    }
    // Everything else that the bounce could be refused for is found before it plays: without the hardware it is the same.
    let mut dry = app.export_engine();
    let inserts: Vec<At> = soundcraft_mix::hardware_inserts(dry.session()).map(|(t, slot, ..)| (t, slot)).collect();
    for (t, slot) in inserts {
        if let Some(ins) = dry.session_mut().track_mut(t).and_then(|t| t.mixer.inserts.get_mut(slot)?.as_mut()) {
            ins.bypass = true;
        }
    }
    let range = {
        let job = soundcraft_engine::cmd::bounce_job(&dry, params).map_err(error)?;
        job.range()
    };
    let s = app.engine.session();
    let (channels, rate) = (soundcraft_mix::main_channels(s), s.sample_rate.hz());
    let capture = soundcraft_playback::record::MixCapture::new(channels, rate);
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let frames = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (from, until, count) = (Arc::clone(&capture), Arc::clone(&stop), Arc::clone(&frames));
    let read = move || {
        let mut mix = vec![Vec::new(); channels];
        let mut block = Vec::new();
        loop {
            let last = until.load(std::sync::atomic::Ordering::Relaxed);
            block.clear();
            from.take(&mut block);
            for (c, out) in mix.iter_mut().enumerate() {
                out.extend(block.iter().skip(c).step_by(channels));
            }
            count.fetch_add(block.len() / channels, std::sync::atomic::Ordering::Relaxed);
            if last {
                return mix;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    };
    let reader = std::thread::Builder::new().name("relay-bounce".into()).spawn(read).map_err(|e| e.to_string())?;
    let mut dropouts = 0;
    if let Some(p) = &app.player {
        dropouts = p.health().xruns;
        p.capture_mix(Some(Arc::clone(&capture)));
    }
    app.relay.bounce = Some(LiveBounce {
        params: params.clone(),
        range,
        capture,
        stop,
        frames,
        reader: Some(reader),
        dropouts,
        setup: app.relay_setup(),
        cancelled: false,
    });
    // On past the end: what is late by the round trip is still to come.
    let end = range.end.saturating_add(i64::from(rate).saturating_mul(8));
    app.start_play(range.start, Some(end), None);
    Ok(())
}

impl SoundApp {
    fn follow_live_bounce(&mut self, ctx: &egui::Context) {
        let Some(bounce) = &self.relay.bounce else { return };
        ctx.request_repaint();
        let complete = bounce.frames.load(std::sync::atomic::Ordering::Relaxed) >= bounce.needed();
        let broken = !self.engine.transport.playing || self.player.as_ref().is_none_or(soundcraft_playback::Player::lost);
        if !complete && !broken && !bounce.cancelled {
            return;
        }
        let Some(bounce) = self.relay.bounce.take() else { return };
        let moved = bounce.setup != self.relay_setup();
        let dropouts = self.player.as_ref().map_or(0, |p| p.health().xruns.saturating_sub(bounce.dropouts));
        if let Some(p) = &self.player {
            p.capture_mix(None);
        }
        self.stop_play_unasked();
        let (latency, needed, lost) = (bounce.capture.latency(), bounce.needed(), bounce.capture.lost());
        let (range, params) = (bounce.range, bounce.params.clone());
        let mix = bounce.end();
        if !complete {
            self.ui.say(crate::localization::text("Bounce cancelled").into());
            return;
        }
        let mix = mix.into_iter().map(|c| c.get(latency..needed).map(<[f32]>::to_vec).unwrap_or_default()).collect();
        let copy = recorded_session(self.engine.session(), range, mix);
        let mut engine = self.export_engine();
        *engine.session_mut() = copy;
        let mut params = params;
        (params["start"], params["end"]) = (json!(range.start), json!(range.end));
        match soundcraft_engine::cmd::bounce_job(&engine, &params) {
            Ok(job) => self.bounce = Some(job.with_background_publication()),
            Err(e) => {
                self.ui.say(crate::localization::error_text(&e.to_string()));
                return;
            }
        }
        self.relay.bounced_with = (dropouts > 0 || lost || moved).then(|| {
            crate::localization::text("The audio device dropped out during the bounce: listen to it, and bounce again with a larger buffer.")
        });
    }
}

/// `s` with nothing but `mix`, its main mix over `range`, on one track at unity.
fn recorded_session(s: &soundcraft_model::Session, range: soundcraft_time::Range, mix: Vec<Vec<f32>>) -> soundcraft_model::Session {
    use soundcraft_model::{Clip, SourceAudio, SourceId, TrackKind};
    let mut out = s.clone();
    out.tracks.clear();
    out.busses.clear();
    out.edit.click = false;
    let format = out.main_format();
    let track = out.add_track(TrackKind::Audio, format, None);
    let source = SourceId(out.alloc());
    let audio = craft_audio::AudioBuffer { sample_rate: out.sample_rate.hz(), channels: mix };
    out.pool.insert(source, Arc::new(SourceAudio::new(audio)));
    let clip = out.new_clip_id();
    if let Some(clips) = out.track_mut(track).and_then(|t| t.playlist_mut()) {
        clips.clips.push(Clip::audio(clip, "RELAY", source, 0, range.start, range.len()));
    }
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use soundcraft_model::{ChannelFormat, Session};
    use soundcraft_time::Range;

    /// The bounce of what was recorded is what was recorded, sample for sample.
    #[test]
    fn a_recorded_mix_bounces_as_it_was_heard() {
        let mut s = Session::default();
        s.add_track(soundcraft_model::TrackKind::Audio, ChannelFormat::Mono, Some("Gone")).0.to_string();
        let ch = soundcraft_mix::main_channels(&s);
        let mix: Vec<Vec<f32>> = (0..ch).map(|c| (0..5000).map(|i| ((i * (c + 2)) as f32 * 0.013).sin() * 0.7).collect()).collect();
        let copy = recorded_session(&s, Range::new(2400, 7400), mix.clone());
        let out = soundcraft_mix::render_range(&copy, Range::new(2400, 7400), 512);
        for (c, (a, b)) in out.iter().zip(&mix).enumerate() {
            let worst = a.iter().zip(b).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
            assert!(a.len() == b.len() && worst < 1e-6, "channel {c}: {worst}");
        }
    }
}
