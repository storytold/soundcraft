//! Following another machine and leading one: with Options › Transport Online on, playback starts, stops and stays with the
//! MIDI timecode that comes in; the MIDI beat clock goes out to the output chosen for it.

use super::{Samples, SoundApp};
use soundcraft_model::Session;
use soundcraft_playback::sync::{BeatClock, CodeRate, Incoming, Playhead};
use soundcraft_time::FrameRate;

/// How often the playhead is compared with the timecode while following.
const LOOK: std::time::Duration = std::time::Duration::from_millis(15);
/// How long it is compared before anything is made of it: single readings are off by an audio buffer.
const MEASURE_SECONDS: f64 = 0.5;
/// How far playback may drift before it jumps back: under a frame. Right after the start it is put closer.
const DRIFT_SECONDS: f64 = 0.03;
const START_DRIFT_SECONDS: f64 = 0.004;

#[derive(Default)]
pub(crate) struct Sync {
    /// Playback runs because timecode does.
    following: bool,
    /// Playback was stopped by hand: it waits for the timecode to stop and start again.
    held: bool,
    /// Corrected since it started.
    settled: bool,
    /// When the timecode that runs now was first seen.
    seen: Option<f64>,
    drift: Drift,
    clock: Option<BeatClock>,
    /// The output that couldn't be opened, why, and when that was.
    failed: Option<(String, String, f64)>,
    /// The tempo as the clock has it, by the engine's revision.
    tempo: Option<(u64, std::sync::Arc<soundcraft_time::TempoMap>)>,
    told_playing: bool,
}

/// The mean of the readings since `since`.
#[derive(Debug, Default, Clone, Copy)]
struct Drift {
    since: f64,
    sum: f64,
    count: u32,
}

/// The rate the timecode counts in: the session's where the two agree, as a message doesn't tell 23.976 from 24.
fn rate_of(s: &Session, code: CodeRate) -> (FrameRate, bool) {
    let (rates, plain): (&[FrameRate], _) = match code {
        CodeRate::Fps24 => (&[FrameRate::Fps23_976, FrameRate::Fps24], FrameRate::Fps24),
        CodeRate::Fps25 => (&[FrameRate::Fps25], FrameRate::Fps25),
        CodeRate::Fps30Drop => (&[FrameRate::Fps29_97Drop], FrameRate::Fps29_97Drop),
        CodeRate::Fps30 => (&[FrameRate::Fps29_97, FrameRate::Fps30], FrameRate::Fps30),
    };
    if rates.contains(&s.frame_rate) { (s.frame_rate, true) } else { (plain, false) }
}

/// Where `code` is in the session `later` seconds after it was right.
fn place(s: &Session, code: &Incoming, later: f64) -> Samples {
    let at = code.code.to_samples(rate_of(s, code.rate).0, s.sample_rate).saturating_sub(s.timecode_start);
    let offset = s.edit.value("sync.external_offset", 0.0);
    at.saturating_add((offset + later * s.sample_rate.as_f64()).round() as Samples)
}

impl SoundApp {
    /// How far behind the player's playhead it is heard.
    fn heard_lag(&self) -> Samples {
        self.player.as_ref().map_or(0, |p| p.heard_lag(self.engine.session().sample_rate.hz()))
    }

    fn incoming_timecode(&self) -> Option<Incoming> {
        self.midi_inputs.as_ref()?.feed().timecode()
    }

    pub(super) fn follow_sync(&mut self, ctx: &egui::Context) {
        self.follow_timecode(ctx);
        self.send_beat_clock(ctx);
    }

    fn follow_timecode(&mut self, ctx: &egui::Context) {
        if !self.engine.session().edit.flag("options.transport_online") {
            (self.sync.following, self.sync.held) = (false, false);
            return;
        }
        ctx.request_repaint_after(LOOK);
        let Some(code) = self.incoming_timecode() else {
            self.sync.seen = None;
            if std::mem::take(&mut self.sync.following) && self.is_playing() {
                self.stop_play_unasked();
            }
            self.sync.held = false;
            return;
        };
        let want = place(self.engine.session(), &code, code.at.elapsed().as_secs_f64());
        if self.sync.held || want < 0 {
            return;
        }
        let lag = self.heard_lag();
        let wait = self.engine.prefs.number("sync_delay_frames") / f64::from(self.engine.session().frame_rate.nominal() as i32);
        if self.uptime - *self.sync.seen.get_or_insert(self.uptime) < wait && !self.is_playing() {
            return;
        }
        if !self.is_playing() {
            if std::mem::take(&mut self.sync.following) {
                self.sync.held = true;
                return;
            }
            self.start_play(want + lag, None, None);
            // Refused (the output is gone): not again until the timecode starts again.
            (self.sync.following, self.sync.held) = (self.is_playing(), !self.is_playing());
            self.sync.settled = false;
            self.sync.drift = Drift { since: self.uptime, ..Drift::default() };
            return;
        }
        if !std::mem::replace(&mut self.sync.following, true) {
            // Playing already when the timecode came.
            self.sync.settled = false;
            self.sync.drift = Drift { since: self.uptime, ..Drift::default() };
        }
        let off = self.engine.transport.position - lag - want;
        let drift = &mut self.sync.drift;
        (drift.sum, drift.count) = (drift.sum + off as f64, drift.count + 1);
        if self.uptime - drift.since < MEASURE_SECONDS {
            return;
        }
        let mean = drift.sum / f64::from(drift.count) / self.engine.session().sample_rate.as_f64();
        *drift = Drift { since: self.uptime, ..Drift::default() };
        let most = if std::mem::replace(&mut self.sync.settled, true) { DRIFT_SECONDS } else { START_DRIFT_SECONDS };
        // A take isn't cut up: it goes on as it began.
        if mean.abs() > most && !self.engine.transport.recording {
            let back = (mean * self.engine.session().sample_rate.as_f64()).round() as Samples;
            let to = (self.engine.transport.position - back).max(0);
            self.locate(to);
        }
    }

    /// What Transport › Synchronization says of the timecode.
    pub(crate) fn sync_status(&self) -> String {
        use crate::localization::text;
        let s = self.engine.session();
        let Some(code) = self.incoming_timecode() else { return text("No timecode coming in").into() };
        let (rate, same) = rate_of(s, code.rate);
        let shown = format!("{} · {}", code.code.format(rate), rate.label());
        if !same {
            return crate::localized_format!("{code}: the session runs at {rate}", code = shown, rate = s.frame_rate.label());
        }
        if self.sync.following { crate::localized_format!("Following {code}", code = shown) } else { shown }
    }

    /// The output the MIDI beat clock goes to.
    pub(crate) fn clock_destination(&self) -> Option<String> {
        self.engine.session().edit.flags.iter().find_map(|f| f.strip_prefix("midi.beat_clock.destination=")).map(str::to_owned)
    }

    /// Why no beat clock is sent though it is on.
    pub(crate) fn clock_trouble(&self) -> Option<String> {
        if !self.engine.session().edit.flag("midi.beat_clock") {
            return None;
        }
        self.sync
            .failed
            .as_ref()
            .map(|(port, why, _)| crate::localized_format!("No beat clock to {port}: {why}", port = port, why = crate::localization::error_text(why)))
    }

    fn send_beat_clock(&mut self, ctx: &egui::Context) {
        let on = self.engine.session().edit.flag("midi.beat_clock");
        let Some(to) = self.clock_destination().filter(|_| on) else {
            (self.sync.clock, self.sync.failed) = (None, None);
            return;
        };
        if self.sync.clock.as_ref().is_none_or(|c| c.port() != to) {
            // One that isn't there is looked for again now and then: it may be plugged in.
            if self.sync.failed.as_ref().is_some_and(|(port, _, at)| *port == to && self.uptime - at < 3.0) {
                return;
            }
            (self.sync.clock, self.sync.failed, self.sync.told_playing) = match BeatClock::open(&to) {
                Ok(clock) => (Some(clock), None, false),
                Err(why) => (None, Some((to, why, self.uptime)), false),
            };
        }
        let playing = self.is_playing();
        if !playing && !self.sync.told_playing {
            return;
        }
        if playing {
            ctx.request_repaint_after(LOOK);
        }
        self.sync.told_playing = playing;
        let head = self.clock_head(playing);
        if let Some(clock) = &self.sync.clock {
            clock.follow(head);
        }
    }

    fn clock_head(&mut self, playing: bool) -> Playhead {
        let s = self.engine.session();
        let revision = self.engine.revision;
        if self.sync.tempo.as_ref().is_none_or(|(r, _)| *r != revision) {
            self.sync.tempo = Some((revision, std::sync::Arc::new(s.tempo.clone())));
        }
        let offset = s.edit.value("midi.beat_clock.offset", 0.0).round() as Samples;
        Playhead {
            playing,
            at: web_time::Instant::now(),
            position: self.engine.transport.position - self.heard_lag() + offset,
            tempo: self.sync.tempo.as_ref().map(|(_, t)| std::sync::Arc::clone(t)).unwrap_or_default(),
            sample_rate: s.sample_rate,
        }
    }
}
