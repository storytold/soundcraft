//! MIDI input devices: opening them, following hotplug, and turning what is played during a
//! record pass into MIDI clips.

use super::{Range, Samples, SoundApp, json};
use soundcraft_engine::io::{MidiPass, MidiTakeEvent};
use soundcraft_playback::midi::{MidiInputs, RetroMidi};

/// What was played on the MIDI inputs outside record passes, for Event › Retrospective Record.
///
/// It holds the last playback only: what was played from one Play to its Stop, with where that
/// playback started and stopped. Nothing is kept while the transport stands still. A new Play
/// starts the buffer over, whether or not anything is played in it. At most
/// [`soundcraft_engine::io::MAX_RETRO_EVENTS`] events, the oldest leaving first (counted as lost).
/// A record pass empties it, and so do Retrospective Record once it made a clip from it and a new
/// document; punching out while the transport plays on starts it over from there, and so does a
/// clip made while it still plays. Until the next playback, it remembers those clips and takes
/// (`made`): a later clip over one of them holds what that one holds too, instead of replacing it
/// (round a loop, every clip covers the loop again).
///
/// When the audio engine fills it ([`Self::filled_by_engine`]), the engine marks where it applied the
/// Play and the Stop, and where the loop went round. What arrives before the Play's mark was played before the playback began
/// (the engine takes in what was played since its last callback before it reads a Stop and a new
/// Play): it is let go, also after a new document. What was played up to the Stop is ahead of
/// that mark, and Retrospective Record waits for it ([`SoundApp::await_retro_stop`]). The marks of
/// the rounds stay among the events, so the clip is read as a loop pass with marked rounds: a key
/// held for a whole round or more covers the loop. A Stop mark ahead of the mark of a Play that
/// goes on from elsewhere says that the playback ended on its own before that Play: the Play
/// begins a new one, and the buffer starts over with it.
#[derive(Debug, Default, Clone)]
pub(crate) struct RetroBuffer {
    events: std::collections::VecDeque<RetroMidi>,
    /// The last playback: where it started, and where it stopped (`None` while it runs).
    pass: Option<(Samples, Option<Samples>)>,
    /// The loop the playback goes round, if any.
    looped: Option<Range>,
    /// Where what was played round `looped` starts in `events`.
    round_from: usize,
    /// The playback went on from somewhere else (a Play out of the loop it went round or into
    /// another, or a Locate ahead of the loop): the clip spans all of it, read in a line.
    moved: bool,
    /// Events that did not reach the buffer (the audio thread's queue was full) or left it at the cap.
    lost: u64,
    /// The audio engine fills the buffer for this playback and marks its Stop and the rounds of
    /// its loop.
    engine: bool,
    /// The number of the Play ([`soundcraft_playback::Player::play`]) whose mark has not come in
    /// yet: until it does, what comes in was played before this playback.
    awaiting: Option<u64>,
    /// The Plays that go on from elsewhere ([`Self::relocate_after`]) whose marks have not come
    /// in yet, oldest first, each with where it starts and the loop it goes round: what comes in
    /// before a mark was played round the loop the move leaves, that of the move before it.
    moving: Vec<(u64, Samples, Option<Range>)>,
    /// The audio engine's mark of the Stop of this playback came in: nothing of it follows.
    stop_seen: bool,
    /// The clips made from this playback: by Retrospective Record, and by a record pass punched
    /// out of it.
    made: Vec<soundcraft_model::ClipId>,
}

impl RetroBuffer {
    /// A playback starts at `from` (round `looped`, if any): what came before is let go.
    pub(crate) fn begin(&mut self, from: Samples, looped: Option<Range>) {
        self.clear();
        self.pass = Some((from, None));
        self.looped = looped;
    }

    /// The running playback went on from somewhere else, round `looped` (if any). Leaving the loop
    /// it went round, what was played no longer lies within that loop: the clip spans all of it.
    /// What was played round the loop it left keeps its loop: a key held over the loop end there
    /// is still two notes.
    pub(crate) fn relocate(&mut self, looped: Option<Range>) {
        if self.looped == looped {
            return;
        }
        if let Some(l) = self.looped {
            let round: Vec<RetroMidi> = self.events.drain(self.round_from.min(self.events.len())..).collect();
            self.events.extend(unroll(&round, l, self.engine));
        }
        // Read in a line, a key held over the loop end is two notes: past the cap, the oldest go.
        self.trim();
        self.looped = looped;
        self.round_from = self.events.len();
        self.moved = true;
    }

    /// The running playback is at `at` after a Locate, which the engine does not mark. Ahead of
    /// the loop it goes round, it plays on from there into the loop: what was played is not all
    /// within that loop, and the clip spans all of it, read in a line. (From the loop end on, the
    /// engine takes it back round the loop.)
    pub(crate) fn located(&mut self, at: Samples) {
        if self.looped.is_some_and(|l| at < l.start) {
            self.moved = true;
        }
    }

    /// Let the oldest events go past [`soundcraft_engine::io::MAX_RETRO_EVENTS`], counted as lost.
    fn trim(&mut self) {
        while self.events.len() > soundcraft_engine::io::MAX_RETRO_EVENTS {
            self.events.pop_front();
            self.round_from = self.round_from.saturating_sub(1);
            self.lost = self.lost.saturating_add(1);
        }
    }

    /// The audio engine fills the buffer for the playback just begun, and marks where it applied
    /// its Stop; and, when `play` is the number of the Play that began it, where it applied that.
    pub(crate) fn filled_by_engine(&mut self, play: Option<u64>) {
        self.engine = true;
        self.awaiting = play;
    }

    /// The playback stopped, and the audio engine has not yet marked that it applied the Stop:
    /// what was played just before it may still be on the way.
    fn stop_owed(&self) -> bool {
        self.engine && !self.stop_seen && matches!(self.pass, Some((_, Some(_))))
    }

    /// [`Self::relocate`] once the audio engine has applied Play number `play`, which goes on from
    /// `from`, when it fills the buffer and marks that: what it took in before was played where
    /// the playback was. A move that follows another before the audio engine has applied the first
    /// waits for its own mark too. Without a number, now. When the Stop mark is in already, the
    /// playback ended on its own before this Play, which begins a new one.
    pub(crate) fn relocate_after(&mut self, from: Samples, looped: Option<Range>, play: Option<u64>) {
        match play {
            Some(play) if self.engine && self.pass.is_some() => {
                self.moving.push((play, from, looped));
                if self.stop_seen {
                    self.begin_at_move();
                }
            }
            _ => {
                self.settle();
                self.relocate(looped);
            }
        }
    }

    /// The playback ended on its own before the audio engine applied the oldest move that waits:
    /// that Play begins a new playback, so the buffer starts over there. Later moves go on with it.
    fn begin_at_move(&mut self) {
        let mut later = std::mem::take(&mut self.moving).into_iter();
        if let Some((play, from, looped)) = later.next() {
            self.begin(from, looped);
            self.filled_by_engine(Some(play));
            self.moving = later.collect();
        }
    }

    /// The moves the audio engine has not marked yet are made now, in order (in the copy a clip is
    /// made from, or the playback stopped: nothing played after them is taken in any more).
    fn settle(&mut self) {
        for (_, _, looped) in std::mem::take(&mut self.moving) {
            self.relocate(looped);
        }
    }

    /// The moves the audio engine has marked, up to Play number `play`, are made.
    fn settle_to(&mut self, play: u64) {
        let marked = self.moving.iter().take_while(|(m, ..)| *m <= play).count();
        for (_, _, looped) in self.moving.drain(..marked).collect::<Vec<_>>() {
            self.relocate(looped);
        }
    }

    /// What was played, and how: round the loop it was played round when it is all within one
    /// (with the marks of its rounds, when the audio engine wrote them), else read in a line.
    fn played(&self) -> (Vec<RetroMidi>, MidiPass) {
        // Something heard ahead of the loop and of where the buffer began is not of a round of it:
        // the buffer began inside the loop while the player still heard what led into it.
        let ahead = |l: Range| self.pass.is_some_and(|(from, _)| self.events.iter().any(|e| e.at < l.start.min(from)));
        match self.looped {
            Some(l) if self.moved || ahead(l) => {
                let from = self.round_from.min(self.events.len());
                let mut out: Vec<RetroMidi> = self.events.range(..from).copied().collect();
                out.extend(unroll(&self.events.range(from..).copied().collect::<Vec<_>>(), l, self.engine));
                (out, MidiPass::Linear)
            }
            Some(_) => {
                (self.events.iter().copied().filter(|e| self.engine || !e.is_wrap()).collect(), MidiPass::Loop { stopped: None, marked: self.engine })
            }
            None => (self.events.iter().copied().filter(|e| !e.is_wrap()).collect(), MidiPass::Linear),
        }
    }

    /// The playback stopped at `at`.
    pub(crate) fn end(&mut self, at: Samples) {
        if let Some((_, stop)) = &mut self.pass {
            stop.get_or_insert(at);
        }
    }

    /// Keep `got`, collected from the audio thread (played while a playback ran).
    fn keep(&mut self, got: &[RetroMidi]) {
        if self.pass.is_none() {
            return;
        }
        for e in got {
            // Before the mark of its Play: played before the playback began. Marks of a Play that
            // goes on from elsewhere in the same playback say nothing more.
            if let Some(play) = e.play() {
                if self.awaiting.is_some_and(|a| play >= a) {
                    self.awaiting = None;
                }
                self.settle_to(play);
                continue;
            }
            if self.awaiting.is_some() {
                continue;
            }
            // Nothing of the playback comes after its Stop.
            if self.stop_seen {
                return;
            }
            if e.is_stop() {
                // Ahead of the mark of a move, and not stopped here: it ended on its own.
                if !self.moving.is_empty() && matches!(self.pass, Some((_, None))) {
                    self.begin_at_move();
                } else {
                    self.settle();
                    self.stop_seen = true;
                }
                continue;
            }
            self.events.push_back(*e);
            self.trim();
        }
    }

    pub(crate) fn clear(&mut self) {
        self.events.clear();
        self.pass = None;
        self.looped = None;
        self.round_from = 0;
        self.moved = false;
        self.lost = 0;
        self.engine = false;
        self.awaiting = None;
        self.moving.clear();
        self.stop_seen = false;
        self.made.clear();
    }

    /// Nothing to make a clip of.
    pub(crate) fn is_empty(&self) -> bool {
        self.events.is_empty()
    }
}

impl SoundApp {
    /// Whether a MIDI input port is open.
    pub(crate) fn midi_connected(&self) -> bool {
        self.midi_inputs.as_ref().is_some_and(|m| m.feed().connected() > 0)
    }

    /// Hand the MIDI inputs to a (new) audio engine.
    pub(crate) fn attach_midi(&self, player: &soundcraft_playback::Player) {
        if let Some(m) = &self.midi_inputs {
            // A pass the old engine never confirmed is not this one's to answer: it starts idle.
            m.feed().forgive_passes();
            player.set_midi(std::sync::Arc::clone(m.feed()));
        }
    }

    /// Whether the audio engine still owes the confirmation of an earlier record pass
    /// ([`Self::await_midi_capture`] gave up on it): a pass that records MIDI waits for it
    /// (`MidiFeed::pass_owed` says why).
    pub(crate) fn midi_pass_pending(&self) -> bool {
        self.midi_inputs.as_ref().is_some_and(|m| m.feed().pass_owed())
    }

    /// A record pass starts: whatever was played before is not part of it.
    pub(crate) fn begin_midi_take(&mut self) {
        // Nor is it kept for Retrospective Record any longer. Punching in while playing, the
        // playback goes on: its clips are still its own after the punch-out.
        self.collect_retro();
        let made = std::mem::take(&mut self.retro.made);
        self.retro.clear();
        if self.playback_running() {
            self.retro.made = made;
        }
        if let Some(m) = &self.midi_inputs {
            m.feed().take_recorded(&mut self.midi_take);
            m.feed().take_recorded_lost();
        }
        self.midi_take.clear();
        self.midi_take_lost = 0;
        self.midi_take_inputs = soundcraft_engine::io::midi_record_inputs(&self.engine);
        // From here on what is played belongs to the pass (punching in while playing: also what
        // the audio engine takes in before it hears of the pass).
        if let Some(m) = &self.midi_inputs {
            m.feed().begin_pass();
        }
    }

    /// A record pass is about to be stopped: its number on the MIDI feed, when there is MIDI to
    /// wait for. The audio engine is told to stop recording with it
    /// (`Player::end_recording`) and answers for that pass alone ([`Self::await_midi_capture`]).
    ///
    /// That is decided by what the pass set out to record, not by the devices connected now: a
    /// pass whose last device was unplugged before Stop still has its notes on the way to the
    /// take, and the engine still has to say it is done with it before another pass starts.
    pub(crate) fn end_midi_pass(&self) -> Option<u64> {
        let feed = self.midi_inputs.as_ref()?.feed();
        midi_pass_waits(self.player.is_some(), self.midi_take_inputs.len()).then(|| feed.end_pass())
    }

    /// After the audio engine was told to stop recording: wait until it has written down the MIDI
    /// played up to the stop of `pass`, so that a note pressed just before Stop is in the clip.
    /// That takes one audio callback (milliseconds). An audio device that has stopped calling
    /// back never answers; the wait gives up after a tenth of a second and the take is built
    /// from what is there. False when it gave up: the take may lack its last notes. The answer
    /// to an earlier pass that comes in late does not count for this one.
    pub(crate) fn await_midi_capture(&self, pass: Option<u64>) -> bool {
        let (Some(pass), Some(m)) = (pass, &self.midi_inputs) else { return true };
        #[cfg(not(target_arch = "wasm32"))]
        {
            let start = std::time::Instant::now();
            while !m.feed().captured(pass) && start.elapsed() < std::time::Duration::from_millis(100) {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            m.feed().captured(pass)
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (pass, m);
            true
        }
    }

    /// Where the playhead the player heard stood when the audio engine confirmed the end of `pass`
    /// ([`Self::await_midi_capture`]): the stop position that goes with the take it wrote.
    /// `None` when it did not confirm, or there was no MIDI to wait for.
    pub(crate) fn midi_pass_stopped_at(&self, pass: Option<u64>) -> Option<Samples> {
        self.midi_inputs.as_ref()?.feed().stopped_at(pass?)
    }

    /// Turn the MIDI played during the pass into clips on the MIDI and instrument tracks that
    /// were record-enabled when it started, and on those only: the same tracks the end of the
    /// pass waited for ([`Self::end_midi_pass`]). `with_audio`: audio takes of this pass already
    /// made its undo step. `confirmed`: the audio engine said it had written down everything
    /// played up to the stop ([`Self::await_midi_capture`]). `pass`: whether it was a loop pass,
    /// and where that stopped inside the loop; keys still down end there. Returns how many
    /// clips, and what to tell the user when the take is not complete.
    pub(crate) fn finish_midi_take(&mut self, range: Range, with_audio: bool, confirmed: bool, pass: MidiPass) -> (usize, Option<String>) {
        let Some(m) = &self.midi_inputs else { return (0, None) };
        let feed = m.feed();
        feed.take_recorded(&mut self.midi_take);
        // Events the audio thread could not hand over (this thread fell behind).
        let uncollected = self.midi_take_lost.saturating_add(u64::from(feed.take_recorded_lost()));
        self.midi_take_lost = 0;
        let events: Vec<MidiTakeEvent> = self
            .midi_take
            .drain(..)
            .map(|e| MidiTakeEvent {
                at: e.at,
                device: e.port,
                status: if e.is_lost() {
                    MidiTakeEvent::LOST
                } else if e.is_wrap() {
                    MidiTakeEvent::WRAP
                } else {
                    e.status
                },
                data1: e.data1,
                data2: e.data2,
            })
            .collect();
        let devices: Vec<String> = (0..soundcraft_mix::MAX_MIDI_PORTS)
            .map(|i| u8::try_from(i).ok().and_then(|i| feed.ports().name(i)).unwrap_or_default().to_string())
            .collect();
        let pass = pass_with_known_stop(pass, uncollected);
        let inputs = std::mem::take(&mut self.midi_take_inputs);
        let take = soundcraft_engine::io::add_midi_recording_from(&mut self.engine, range, pass, &events, &devices, &inputs, with_audio);
        // Punched out while playing: the next Retrospective Record does not replace the take.
        if self.retro.pass.is_some() {
            self.retro.made.extend_from_slice(&take.clips);
        }
        (take.clips.len(), midi_take_problem(take.gaps, uncollected, confirmed))
    }

    /// Open the MIDI inputs once, hand them to the audio engine, and keep following devices that
    /// are plugged in or removed. Collects what is played while recording.
    pub(crate) fn service_midi(&mut self, now: f64) {
        let Some(p) = &self.player else { return };
        match &mut self.midi_inputs {
            None => {
                let m = MidiInputs::open(self.ui.midi_inputs_off.clone());
                p.set_midi(std::sync::Arc::clone(m.feed()));
                self.midi_inputs = Some(m);
                self.midi_scan_at = now;
            }
            Some(m) => {
                if (now - self.midi_scan_at).abs() >= 2.0 {
                    self.midi_scan_at = now;
                    m.rescan();
                }
                if self.engine.transport.recording {
                    m.feed().take_recorded(&mut self.midi_take);
                    self.midi_take_lost = self.midi_take_lost.saturating_add(u64::from(m.feed().take_recorded_lost()));
                    // A take longer than the engine keeps: say so instead of growing without end.
                    let most = soundcraft_engine::io::MAX_MIDI_TAKE_EVENTS;
                    if self.midi_take.len() > most {
                        self.midi_take_lost = self.midi_take_lost.saturating_add((self.midi_take.len() - most) as u64);
                        self.midi_take.truncate(most);
                    }
                }
            }
        }
        // Outside a pass, what is played is kept for Retrospective Record.
        if !self.engine.transport.recording {
            self.collect_retro();
        }
    }

    /// Take in what the audio thread kept of MIDI played outside record passes.
    pub(crate) fn collect_retro(&mut self) {
        let Some(m) = &self.midi_inputs else { return };
        let mut got = Vec::new();
        let lost = m.feed().take_retro(&mut got);
        self.retro.keep(&got);
        self.retro.lost = self.retro.lost.saturating_add(u64::from(lost));
    }

    /// The buffer starts over from the playhead, for a playback that goes on (a punch-out, or a
    /// clip made while it still plays): what is played from here on is kept, also what arrives
    /// before the caller is done (the audio engine keeps for it what comes after this point).
    /// What the audio thread has queued and this thread has not taken in yet goes to the new buffer.
    /// A playback that ended on its own, not yet seen here, does not go on: nothing starts over.
    /// The clips made from the playback so far stay known.
    pub(crate) fn restart_retro_at_playhead(&mut self) {
        if !self.playback_running() {
            return;
        }
        let at = self.engine.transport.position;
        let made = std::mem::take(&mut self.retro.made);
        self.retro.begin(at, self.play_loop);
        self.retro.made = made;
        // A Locate ahead of the loop leaves `play_loop` set: the playback is not round it yet.
        self.retro.located(at);
        if self.player.is_some() && self.midi_inputs.is_some() {
            self.retro.filled_by_engine(None);
        }
    }

    /// Take in what the audio thread kept, and when the playback stopped, wait until the audio
    /// engine has marked that it applied the Stop: a Stop is only sent to it, and what was played
    /// just before reaches the buffer with its next callback (milliseconds). An audio device that
    /// stopped calling back never marks it; the wait gives up after a tenth of a second and the
    /// clip is made of what is there. False when it gave up: the clip may lack its last notes.
    pub(crate) fn await_retro_stop(&mut self) -> bool {
        self.collect_retro();
        #[cfg(not(target_arch = "wasm32"))]
        {
            let start = std::time::Instant::now();
            while self.retro.stop_owed() && start.elapsed() < std::time::Duration::from_millis(100) {
                std::thread::sleep(std::time::Duration::from_millis(1));
                self.collect_retro();
            }
        }
        !self.retro.stop_owed()
    }

    /// Event › Retrospective Record without notes passed in: a clip from what was played on the
    /// MIDI inputs during the last playback ([`RetroBuffer`]), the notes where they were heard, the
    /// clip from where that playback started to where it stopped. A key still down at Stop gets the
    /// shortest note. Each record-enabled or input-monitored MIDI or instrument track gets what its
    /// input took, as a record pass would give it; when there is none, the `track` passed or the
    /// first selected MIDI or instrument track does. A refusal is also shown on the status line,
    /// and so is a Stop the audio engine did not mark in time (`confirmed: false` in the reply).
    pub(crate) fn retro_record_command(&mut self, p: &serde_json::Value) -> Result<serde_json::Value, String> {
        let r = self.retro_record(p);
        if let Err(why) = &r {
            self.ui.status = crate::localization::text(why).to_string();
        }
        r
    }

    fn retro_record(&mut self, p: &serde_json::Value) -> Result<serde_json::Value, String> {
        use soundcraft_engine::io::MidiTakeEvent;
        // A Stop or Play sent just before this command may still be queued (a script or an agent
        // can send both between two frames): it comes first.
        if !self.engine.transport_requests.is_empty() {
            self.handle_transport(0.0);
        }
        let confirmed = self.await_retro_stop();
        if self.retro.is_empty() {
            // What was lost can be all of it: say so, not that nothing was played.
            let lost = self.retro.lost;
            let message = if lost > 0 {
                "Retrospective Record: nothing of what was played on a MIDI input during the last playback was kept; some of what was played was lost"
            } else {
                "Retrospective Record: nothing was played on a MIDI input during the last playback"
            };
            self.ui.status = with_unconfirmed_stop(crate::localization::text(message).into(), confirmed);
            return Ok(json!({"recorded": 0, "reason": message, "clips": [], "tracks": [], "lost": lost, "confirmed": confirmed}));
        }
        let s = self.engine.session();
        let mut inputs: Vec<(soundcraft_model::TrackId, soundcraft_model::Route)> = s
            .tracks
            .iter()
            .filter(|t| t.kind.is_midi() && !t.inactive && (t.mixer.record_arm || t.mixer.input_monitor))
            .map(|t| (t.id, t.mixer.input.clone()))
            .collect();
        let named = p.get("track").is_some_and(|t| !t.is_null());
        if inputs.is_empty() {
            let target = match p
                .get("track")
                .and_then(|t| t.as_u64().map(soundcraft_model::TrackId).or_else(|| t.as_str().and_then(|n| s.track_by_name(n)).map(|t| t.id)))
            {
                Some(t) => Some(t).filter(|t| s.track(*t).is_some_and(|x| x.kind.is_midi())),
                None if named => None,
                None => s.edit.selected_tracks.iter().copied().find(|t| s.track(*t).is_some_and(|x| x.kind.is_midi())),
            };
            let Some(t) = target else {
                return Err(if named {
                    "`track` is not a MIDI or instrument track".into()
                } else {
                    "record-enable, monitor or select a MIDI or instrument track to put the notes on".into()
                });
            };
            inputs = vec![(t, s.track(t).map_or(soundcraft_model::Route::None, |x| x.mixer.input.clone()))];
        }
        // Read from a copy: without a clip, the buffer goes on waiting for the marks of its moves.
        let mut retro = self.retro.clone();
        retro.settle();
        let (played, pass) = retro.played();
        let looped = match pass {
            MidiPass::Loop { .. } => retro.looped,
            MidiPass::Linear => None,
        };
        let events: Vec<MidiTakeEvent> = played
            .iter()
            .map(|e| MidiTakeEvent {
                at: e.at,
                device: e.port,
                status: if e.is_wrap() { MidiTakeEvent::WRAP } else { e.status },
                data1: e.data1,
                data2: e.data2,
            })
            .collect();
        let lo = events.iter().map(|e| e.at).min().unwrap_or(0);
        let hi = events.iter().map(|e| e.at).max().unwrap_or(0);
        // The clip spans the playback: from where it started to where it stopped (still playing:
        // to the playhead). Round a loop, the loop.
        let (from, stop) = retro.pass.unwrap_or((lo, None));
        let stop = stop.unwrap_or(self.engine.transport.position);
        let (start, end) = match looped {
            Some(l) => (l.start.min(from), l.end),
            None => (from.min(lo), stop.max(hi.saturating_add(1))),
        };
        let range = Range::new(start.max(0), end.max(start.max(0) + 1));
        let devices: Vec<String> = self
            .midi_inputs
            .as_ref()
            .map(|m| {
                (0..soundcraft_mix::MAX_MIDI_PORTS)
                    .map(|i| u8::try_from(i).ok().and_then(|i| m.feed().ports().name(i)).unwrap_or_default().to_string())
                    .collect()
            })
            .unwrap_or_default();
        // Read in a line, a key held over a loop end is two notes: past the cap, the oldest go.
        let lost = retro.lost.saturating_add(played.len().saturating_sub(soundcraft_engine::io::MAX_RETRO_EVENTS) as u64);
        let take = soundcraft_engine::io::add_retro_recording(&mut self.engine, range, pass, &events, &devices, &inputs, &retro.made);
        let s = self.engine.session();
        let notes: usize = take
            .clips
            .iter()
            .filter_map(|c| s.find_clip(*c))
            .map(|(_, c)| match &c.content {
                soundcraft_model::ClipContent::Midi { sequence } => sequence.notes.len(),
                _ => 0,
            })
            .sum();
        if take.clips.is_empty() {
            self.ui.status = if lost > 0 {
                crate::localization::text("Retrospective Record: the tracks' inputs took none of what was played; some of what was played was lost")
            } else {
                crate::localization::text("Retrospective Record: the tracks' inputs took none of what was played")
            }
            .to_string();
        } else {
            // The playback goes on (no Stop yet): what is played after the clip is the next
            // one's, from the playhead on, as after a punch-out.
            let goes_on = !self.engine.transport.recording && !self.retro.stop_seen && matches!(self.retro.pass, Some((_, None)));
            // Moves whose marks are still to come go on waiting in the buffer that starts over.
            let moving = std::mem::take(&mut self.retro.moving);
            let mut made = std::mem::take(&mut self.retro.made);
            self.retro.clear();
            if goes_on {
                made.extend_from_slice(&take.clips);
                self.retro.made = made;
                self.restart_retro_at_playhead();
                self.retro.moving = moving;
            }
            self.ui.status = if lost > 0 {
                crate::localized_format!("Retrospective Record: {n} clip(s); some of what was played was lost", n = take.clips.len())
            } else {
                crate::localized_format!("Retrospective Record: {n} clip(s)", n = take.clips.len())
            };
        }
        self.ui.status = with_unconfirmed_stop(std::mem::take(&mut self.ui.status), confirmed);
        Ok(
            json!({"recorded": notes, "clips": take.clips, "tracks": inputs.iter().map(|(t, _)| t.0).collect::<Vec<_>>(), "lost": lost, "confirmed": confirmed}),
        )
    }

    /// Use or ignore a MIDI input port. Remembered in the UI prefs.
    pub fn set_midi_input_enabled(&mut self, name: &str, on: bool) {
        if let Some(m) = &mut self.midi_inputs {
            m.set_enabled(name, on);
            self.ui.midi_inputs_off = m.disabled().to_vec();
        }
        // The session's own record of the devices in use follows the switch. The engine's command
        // directly: `setup.midi_input_devices` in the app comes back here.
        let _ = self.engine.execute("setup.midi_input_devices", &json!({ if on { "enable" } else { "disable" }: [name] }));
    }

    /// `setup.midi_input_devices` in the app: switches the named devices as the Playback Engine's
    /// switches do (kept in the prefs, so a device switched off stays off when it is plugged in
    /// again), and replies with the session's list and the devices' state. Without MIDI input
    /// (`applied: false`) only the session's list changes, as headless.
    pub(crate) fn midi_input_devices_command(&mut self, p: &serde_json::Value) -> Result<serde_json::Value, String> {
        for (key, on) in [("enable", true), ("disable", false)] {
            let names: Vec<String> = p
                .get(key)
                .and_then(serde_json::Value::as_array)
                .map(|a| a.iter().filter_map(|n| n.as_str()).take(64).map(str::to_string).collect())
                .unwrap_or_default();
            for name in names.iter().filter(|n| !n.trim().is_empty()) {
                self.set_midi_input_enabled(name, on);
            }
        }
        let mut out = self.engine.execute("setup.midi_input_devices", &json!({})).map_err(|e| e.to_string())?;
        out["applied"] = json!(self.midi_inputs.is_some());
        out["ports"] = json!(
            self.midi_inputs.as_ref().map(|m| m
                .ports()
                .iter()
                .map(|p| json!({"name": p.name, "enabled": p.enabled, "open": p.open}))
                .collect::<Vec<_>>())
        );
        Ok(out)
    }
}

/// `status`, with what to tell the user when the audio engine did not mark the Stop in time
/// (`confirmed` false): the clip may lack the last notes played.
fn with_unconfirmed_stop(status: String, confirmed: bool) -> String {
    if confirmed {
        return status;
    }
    log::warn!("Retrospective Record: the audio engine did not confirm the stop of the playback; the last notes may be missing");
    format!(
        "{status}; {}",
        crate::localization::text("The audio engine did not answer when the playback stopped: the last MIDI notes played may be missing")
    )
}

/// `round`, played round the loop `l`, read in a line, as a loop take reads it: a key held over
/// the loop end is released at the loop end and pressed again at the loop start before its
/// release. With `marked` rounds, the marks ([`RetroMidi::WRAP`]) say which keys were held over
/// it, and a key held for a whole round or more covers the loop: pressed again at the loop start,
/// it is released where it was first pressed. Without them, a key released earlier on the
/// timeline than it was pressed was held over the loop end. The marks are not in what it returns.
fn unroll(round: &[RetroMidi], l: Range, marked: bool) -> Vec<RetroMidi> {
    // Keys down: where each was pressed, its velocity, and the rounds it was held over.
    let mut down: std::collections::HashMap<(u8, u8, u8), (Samples, u8, u32)> = std::collections::HashMap::new();
    let mut out = Vec::with_capacity(round.len());
    for e in round {
        if e.is_wrap() {
            if marked {
                down.values_mut().for_each(|k| k.2 = k.2.saturating_add(1));
            }
            continue;
        }
        let channel = e.status & 0x0F;
        if matches!(e.status & 0xF0, 0x80 | 0x90) {
            let key = (e.port, channel, e.data1 & 0x7F);
            let press = e.status & 0xF0 == 0x90 && e.data2 & 0x7F != 0;
            if let Some((pressed, velocity, rounds)) = down.remove(&key)
                && (if marked { rounds > 0 } else { e.at < pressed })
            {
                out.push(RetroMidi { at: l.end, status: 0x80 | channel, data2: 64, ..*e });
                out.push(RetroMidi { at: l.start, status: 0x90 | channel, data2: velocity, ..*e });
                // Held for a whole round or more: the second note ends where the first began.
                if marked && (rounds > 1 || e.at >= pressed) {
                    let release = if e.status & 0xF0 == 0x80 { e.data2 } else { 64 };
                    out.push(RetroMidi { at: pressed, status: 0x80 | channel, data2: release, ..*e });
                    if !press {
                        continue;
                    }
                }
            }
            if press {
                down.insert(key, (e.at, e.data2 & 0x7F, 0));
            }
        }
        out.push(*e);
    }
    out
}

/// Whether the end of a record pass waits for the audio engine's answer: there is an engine
/// (without one nothing takes MIDI in), and `tracks` MIDI or instrument tracks were
/// record-enabled when the pass started. How many devices are connected at Stop does not count.
fn midi_pass_waits(engine: bool, tracks: usize) -> bool {
    engine && tracks > 0
}

/// `pass` without the stop position of a loop pass when `uncollected` recorded entries never
/// reached the take. One of them may be the mark of the loop going round: the stop position
/// would then be read in the wrong round, and a key held to the stop would end early. Without
/// it the keys still down are held to the end of the loop.
fn pass_with_known_stop(pass: MidiPass, uncollected: u64) -> MidiPass {
    match pass {
        MidiPass::Loop { marked, .. } if uncollected > 0 => MidiPass::Loop { stopped: None, marked },
        pass => pass,
    }
}

/// Where the MIDI of a record pass goes and how the pass ran over that range. `looped` is the
/// loop the pass recorded over: the loop of loop recording, or the loop that was playing when
/// recording was punched in (the playhead goes on round it, so the take is a loop take though
/// the audio is laid out in a line). `stopped` is where the audio engine said a loop pass
/// stopped. Otherwise the pass ran in a line, over the punch range or from where it started to
/// where it stopped.
pub(crate) fn midi_take_span(
    looped: Option<Range>,
    punch: Option<Range>,
    started: Samples,
    stopped_at: Samples,
    stopped: Option<Samples>,
) -> (Range, MidiPass) {
    match looped {
        Some(l) => (l, MidiPass::Loop { stopped, marked: true }),
        None => (punch.unwrap_or(Range::new(started, stopped_at)), MidiPass::Linear),
    }
}

/// Where a record pass that plays on in a line stopped, from the audio engine's position
/// (`None`: no engine) and the UI's copy of it, which is a frame behind: the later of the two.
/// (A loop pass gets its stop position from the audio engine's confirmation instead:
/// `SoundApp::midi_pass_stopped_at`.)
pub(crate) fn pass_stop(engine: Option<Samples>, ui: Samples) -> Samples {
    engine.map_or(ui, |at| at.max(ui))
}

/// What to tell the user about a MIDI take that is not complete: input was dropped at `gaps`
/// places, `uncollected` recorded events never reached this thread, or the audio engine did not
/// confirm the end of the pass (`confirmed` false). `None` for a complete take.
fn midi_take_problem(gaps: usize, uncollected: u64, confirmed: bool) -> Option<String> {
    let mut problems = Vec::new();
    if gaps > 0 || uncollected > 0 {
        log::warn!("MIDI recording: input was dropped at {gaps} place(s); {uncollected} recorded event(s) were not collected");
        problems.push(crate::localization::text("MIDI input was dropped during the take: it is incomplete, and notes held at that point end there"));
    }
    if !confirmed {
        log::warn!("MIDI recording: the audio engine did not confirm the end of the pass; the last notes may be missing");
        problems.push(crate::localization::text(
            "The audio engine did not answer when the pass ended: the last MIDI notes played may be missing from the take",
        ));
    }
    (!problems.is_empty()).then(|| problems.join("; "))
}

#[cfg(test)]
mod tests {
    use super::{MidiPass, Range, midi_pass_waits, midi_take_problem, midi_take_span, pass_stop, pass_with_known_stop};

    mod retrospective_record {
        use crate::{Services, SoundApp};
        use serde_json::json;
        use soundcraft_model::{ClipContent, TrackId};
        use soundcraft_playback::midi::RetroMidi;

        fn ev(at: i64, status: u8, data1: u8, data2: u8) -> RetroMidi {
            RetroMidi { at, port: 0, status, data1, data2 }
        }

        fn app() -> (SoundApp, TrackId, TrackId) {
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
            let keys = TrackId(app.run("track.new", json!({"kind": "instrument", "name": "Keys"})).unwrap()["tracks"][0].as_u64().unwrap());
            let idle = TrackId(app.run("track.new", json!({"kind": "instrument", "name": "Idle"})).unwrap()["tracks"][0].as_u64().unwrap());
            app.run("mix.record_arm", json!({"tracks": [keys.0], "value": true})).unwrap();
            (app, keys, idle)
        }

        /// (start, length, (note start, length) in ticks) of each clip on `t`.
        fn clips(app: &SoundApp, t: TrackId) -> Vec<(i64, i64, Vec<(i64, i64)>)> {
            app.engine
                .session()
                .track(t)
                .unwrap()
                .clips()
                .iter()
                .map(|c| match &c.content {
                    ClipContent::Midi { sequence } => (c.start, c.length, sequence.notes.iter().map(|n| (n.start, n.length)).collect()),
                    _ => (c.start, c.length, vec![]),
                })
                .collect()
        }

        #[test]
        fn the_clip_spans_the_playback_with_the_notes_where_they_were_heard() {
            let (mut app, keys, idle) = app();
            // 120 bpm at 48 kHz: a beat is 24 000 samples, 960 ticks.
            app.retro.begin(96_000, None);
            app.retro.keep(&[ev(120_000, 0x90, 60, 100), ev(132_000, 0x80, 60, 0), ev(144_000, 0x90, 64, 90), ev(150_000, 0x80, 64, 0)]);
            app.retro.end(192_000);
            let r = app.run("event.retrospective_record", json!({})).unwrap();
            assert_eq!(r["recorded"], 2);
            assert_eq!(clips(&app, keys), [(96_000, 96_000, vec![(960, 480), (1920, 240)])], "from play start to Stop");
            assert!(clips(&app, idle).is_empty(), "only the record-enabled track");
            assert_eq!(app.engine.undo_label(), Some("Retrospective Record"));
            app.run("edit.undo", json!({})).unwrap();
            assert!(clips(&app, keys).is_empty(), "one undo step");
        }

        #[test]
        fn a_second_retrospective_record_adds_no_notes() {
            let (mut app, keys, _) = app();
            app.retro.begin(0, None);
            app.retro.keep(&[ev(24_000, 0x90, 60, 100), ev(36_000, 0x80, 60, 0)]);
            app.retro.end(48_000);
            app.run("event.retrospective_record", json!({})).unwrap();
            assert!(app.retro.is_empty(), "used once");
            let r = app.run("event.retrospective_record", json!({})).unwrap();
            assert_eq!(r["recorded"], 0);
            assert_eq!(clips(&app, keys).len(), 1);
        }

        #[test]
        fn only_the_last_playback_is_kept_and_nothing_while_stopped() {
            let (mut app, keys, _) = app();
            // Played while stopped (no playback): nothing is kept.
            app.retro.keep(&[ev(0, 0x90, 62, 100)]);
            assert!(app.retro.is_empty());
            app.retro.begin(0, None);
            app.retro.keep(&[ev(24_000, 0x90, 60, 100), ev(36_000, 0x80, 60, 0)]);
            app.retro.end(48_000);
            // A later playback with nothing played lets the first one go.
            app.retro.begin(96_000, None);
            app.retro.end(144_000);
            let r = app.run("event.retrospective_record", json!({})).unwrap();
            assert_eq!(r["recorded"], 0);
            assert!(clips(&app, keys).is_empty());
        }

        #[test]
        fn quantize_follows_the_session_grid_and_keeps_notes_inside_the_clip() {
            let (mut app, keys, _) = app();
            app.run("event.input_quantize", json!({"enabled": true, "grid": "1/4"})).unwrap();
            // The playback starts between beats (a quarter of a beat in): a note played on the
            // second beat stays on it. One played late at the end would move past the Stop: it
            // stays where it was played.
            app.retro.begin(6_000, None);
            app.retro.keep(&[ev(24_000, 0x90, 60, 100), ev(30_000, 0x80, 60, 0), ev(42_000, 0x90, 62, 100), ev(44_000, 0x80, 62, 0)]);
            app.retro.end(45_000);
            app.run("event.retrospective_record", json!({})).unwrap();
            assert_eq!(clips(&app, keys), [(6_000, 39_000, vec![(720, 240), (1440, 80)])]);
        }

        #[test]
        fn the_releases_added_at_stop_do_not_push_out_what_was_played() {
            let (mut app, keys, _) = app();
            let max = soundcraft_engine::io::MAX_RETRO_EVENTS;
            let mut played = vec![ev(24_000, 0x90, 60, 100), ev(30_000, 0x80, 60, 0)];
            played.extend((0..max - 3).map(|i| ev(31_000 + i as i64, 0xB0, 1, 0)));
            played.push(ev(60_000, 0x90, 64, 100));
            app.retro.begin(0, None);
            app.retro.keep(&played);
            app.retro.end(96_000);
            app.run("event.retrospective_record", json!({})).unwrap();
            assert_eq!(clips(&app, keys)[0].2, [(960, 240), (2400, 1)]);
        }

        #[test]
        fn a_key_held_over_the_loop_end_goes_on_from_the_loop_start() {
            let (mut app, keys, _) = app();
            app.retro.begin(0, Some(super::super::Range::new(0, 96_000)));
            app.retro.keep(&[ev(84_000, 0x90, 60, 100), ev(12_000, 0x80, 60, 0)]);
            app.retro.end(24_000);
            app.run("event.retrospective_record", json!({})).unwrap();
            assert_eq!(clips(&app, keys), [(0, 96_000, vec![(0, 480), (3360, 480)])]);
        }

        #[test]
        fn a_track_passed_is_used_only_when_no_track_takes_the_input() {
            let (mut app, keys, idle) = app();
            app.retro.begin(0, None);
            app.retro.keep(&[ev(24_000, 0x90, 60, 100), ev(30_000, 0x80, 60, 0)]);
            app.retro.end(48_000);
            app.run("event.retrospective_record", json!({"track": idle.0})).unwrap();
            assert_eq!(clips(&app, keys).len(), 1, "the record-enabled track");
            assert!(clips(&app, idle).is_empty());
        }

        #[test]
        fn playing_on_from_elsewhere_keeps_what_comes_after_the_loop() {
            let (mut app, keys, _) = app();
            app.retro.begin(0, Some(super::super::Range::new(0, 96_000)));
            app.engine.transport.playing = true;
            app.retro.keep(&[ev(24_000, 0x90, 60, 100), ev(30_000, 0x80, 60, 0)]);
            app.engine.transport_requests.push(soundcraft_engine::TransportRequest::PlayFrom(192_000));
            app.handle_transport(0.0);
            app.retro.keep(&[ev(200_000, 0x90, 62, 100), ev(206_000, 0x80, 62, 0)]);
            app.engine.transport.position = 240_000;
            app.stop_play();
            app.run("event.retrospective_record", json!({})).unwrap();
            assert_eq!(clips(&app, keys), [(0, 240_000, vec![(960, 240), (8000, 240)])]);
        }

        #[test]
        fn a_key_held_over_the_loop_end_stays_two_notes_after_playing_on_from_elsewhere() {
            let (mut app, keys, _) = app();
            app.retro.begin(0, Some(super::super::Range::new(0, 96_000)));
            app.engine.transport.playing = true;
            app.retro.keep(&[ev(84_000, 0x90, 60, 100), ev(12_000, 0x80, 60, 0)]);
            app.engine.transport_requests.push(soundcraft_engine::TransportRequest::PlayFrom(192_000));
            app.handle_transport(0.0);
            app.retro.keep(&[ev(200_000, 0x90, 62, 100), ev(206_000, 0x80, 62, 0)]);
            app.engine.transport.position = 240_000;
            app.stop_play();
            app.run("event.retrospective_record", json!({})).unwrap();
            assert_eq!(clips(&app, keys), [(0, 240_000, vec![(0, 480), (3360, 480), (8000, 240)])]);
        }

        #[test]
        fn events_let_go_at_the_cap_are_reported_as_lost() {
            let (mut app, keys, _) = app();
            let max = soundcraft_engine::io::MAX_RETRO_EVENTS;
            app.retro.begin(0, None);
            app.retro.keep(&(0..max + 2).map(|i| ev(1_000 + i as i64, 0xB0, 1, 0)).collect::<Vec<_>>());
            app.retro.keep(&[ev(24_000, 0x90, 60, 100), ev(30_000, 0x80, 60, 0)]);
            app.retro.end(48_000);
            let r = app.run("event.retrospective_record", json!({})).unwrap();
            assert_eq!(r["lost"], 4, "the four oldest left the buffer");
            assert_eq!(clips(&app, keys)[0].2, [(960, 240)]);
            assert!(app.ui.status.contains("lost"), "{}", app.ui.status);
        }

        #[test]
        fn what_is_played_after_a_punch_out_is_kept() {
            let (mut app, keys, _) = app();
            // Record again while recording and playing: the take ends, the playback goes on.
            app.engine.transport.playing = true;
            app.engine.transport.recording = true;
            app.engine.transport.position = 48_000;
            app.engine.transport_requests.push(soundcraft_engine::TransportRequest::Record);
            app.handle_transport(0.0);
            assert!(app.is_playing() && !app.engine.transport.recording);
            app.retro.keep(&[ev(72_000, 0x90, 60, 100), ev(84_000, 0x80, 60, 0)]);
            app.engine.transport.position = 96_000;
            app.stop_play();
            let r = app.run("event.retrospective_record", json!({})).unwrap();
            assert_eq!(r["recorded"], 1);
            assert_eq!(clips(&app, keys), [(48_000, 48_000, vec![(960, 480)])], "from the punch-out to Stop");
        }

        #[test]
        fn the_clip_ends_at_stop_even_after_a_locate() {
            let (mut app, keys, _) = app();
            app.retro.begin(0, None);
            app.engine.transport.playing = true;
            app.retro.keep(&[ev(24_000, 0x90, 60, 100), ev(30_000, 0x80, 60, 0)]);
            app.engine.transport.position = 96_000;
            app.stop_play();
            app.engine.transport.position = 192_000;
            app.run("event.retrospective_record", json!({})).unwrap();
            assert_eq!(clips(&app, keys)[0].1, 96_000, "from play start to Stop");
        }

        #[test]
        fn a_new_document_lets_go_of_what_was_played() {
            let (mut app, _, _) = app();
            app.retro.begin(0, None);
            app.retro.keep(&[ev(24_000, 0x90, 60, 100), ev(30_000, 0x80, 60, 0)]);
            app.retro.end(48_000);
            app.run("session.new", json!({})).unwrap();
            assert!(app.retro.is_empty());
            assert!(app.retro.pass.is_none());
        }

        #[test]
        fn a_refusal_is_shown_on_the_status_line() {
            let (mut app, keys, _) = app();
            app.run("mix.record_arm", json!({"tracks": [keys.0], "value": false})).unwrap();
            app.run("edit.select", json!({"tracks": []})).unwrap();
            app.retro.begin(0, None);
            app.retro.keep(&[ev(1, 0x90, 60, 100)]);
            let err = app.run("event.retrospective_record", json!({})).unwrap_err();
            assert_eq!(app.ui.status, err);
        }

        #[test]
        fn a_key_released_after_stop_is_the_shortest_note() {
            let (mut app, keys, _) = app();
            app.retro.begin(0, None);
            app.retro.keep(&[ev(24_000, 0x90, 60, 100), ev(30_000, 0x90, 64, 100), ev(36_000, 0x80, 64, 0)]);
            // Key 60 is let go after Stop: the audio thread keeps nothing then.
            app.retro.end(48_000);
            app.run("event.retrospective_record", json!({})).unwrap();
            assert_eq!(clips(&app, keys), [(0, 48_000, vec![(960, 1), (1200, 240)])]);
        }

        #[test]
        fn what_was_played_up_to_the_engines_stop_is_in_the_clip() {
            let (mut app, keys, _) = app();
            app.retro.begin(0, None);
            app.retro.filled_by_engine(None);
            app.retro.keep(&[ev(24_000, 0x90, 60, 100)]);
            app.retro.end(96_000);
            assert!(app.retro.stop_owed(), "the audio engine has not applied the Stop yet");
            // Its next callback hands on the release played just before Stop, then the mark.
            // Nothing after the mark belongs to this playback.
            let stop = RetroMidi { status: RetroMidi::STOP, ..ev(96_000, 0, 0, 0) };
            app.retro.keep(&[ev(36_000, 0x80, 60, 0), stop, ev(40_000, 0x90, 62, 100)]);
            assert!(!app.retro.stop_owed());
            app.run("event.retrospective_record", json!({})).unwrap();
            assert_eq!(clips(&app, keys), [(0, 96_000, vec![(960, 480)])]);
        }

        #[test]
        fn what_the_engine_took_in_before_it_applied_the_play_is_let_go() {
            let (mut app, keys, _) = app();
            let play = |n: i64| RetroMidi { status: RetroMidi::PLAY, ..ev(n, 0, 0, 0) };
            let stop = RetroMidi { status: RetroMidi::STOP, ..ev(0, 0, 0, 0) };
            // An old playback (of the document before, say) was stopped and Play number 5 sent
            // before the audio engine applied either: it hands on a release played in the old
            // playback, its Stop and the mark of an earlier Play before the mark of this one.
            app.retro.begin(0, None);
            app.retro.filled_by_engine(Some(5));
            app.retro.keep(&[ev(170_000, 0x80, 67, 0), stop, play(4), ev(10, 0x90, 69, 100)]);
            app.retro.keep(&[play(5), ev(24_000, 0x90, 60, 100), ev(36_000, 0x80, 60, 0)]);
            // Playing on from elsewhere in the same playback is a Play, too: nothing is let go.
            app.retro.keep(&[play(6), ev(40_000, 0x90, 62, 100), ev(42_000, 0x80, 62, 0)]);
            app.retro.end(48_000);
            app.retro.keep(&[stop]);
            app.run("event.retrospective_record", json!({})).unwrap();
            assert_eq!(clips(&app, keys), [(0, 48_000, vec![(960, 480), (1600, 80)])]);
        }

        /// Round the loop 0–96 000 (four beats, 3840 ticks): key 62 held over the loop end once,
        /// key 60 for a whole round and more, as the audio engine marks the rounds.
        fn held_over_marked_rounds(app: &mut SoundApp) {
            let wrap = RetroMidi { status: RetroMidi::WRAP, ..ev(96_000, 0, 0, 0) };
            app.retro.begin(0, Some(soundcraft_time::Range::new(0, 96_000)));
            app.retro.filled_by_engine(None);
            app.retro.keep(&[ev(84_000, 0x90, 60, 100), ev(90_000, 0x90, 62, 100), wrap, ev(6_000, 0x80, 62, 0), wrap, ev(12_000, 0x80, 60, 0)]);
        }

        #[test]
        fn a_key_held_for_a_whole_round_covers_the_loop() {
            let (mut app, keys, _) = app();
            held_over_marked_rounds(&mut app);
            app.retro.end(48_000);
            app.retro.keep(&[RetroMidi { status: RetroMidi::STOP, ..ev(0, 0, 0, 0) }]);
            app.run("event.retrospective_record", json!({})).unwrap();
            assert_eq!(clips(&app, keys), [(0, 96_000, vec![(0, 3360), (0, 240), (3360, 480), (3600, 240)])]);
        }

        #[test]
        fn a_key_held_for_a_whole_round_covers_the_loop_after_playing_on_from_elsewhere() {
            let (mut app, keys, _) = app();
            held_over_marked_rounds(&mut app);
            app.retro.relocate(None);
            app.retro.keep(&[ev(200_000, 0x90, 64, 100), ev(210_000, 0x80, 64, 0)]);
            app.retro.end(240_000);
            app.retro.keep(&[RetroMidi { status: RetroMidi::STOP, ..ev(0, 0, 0, 0) }]);
            app.run("event.retrospective_record", json!({})).unwrap();
            assert_eq!(clips(&app, keys), [(0, 240_000, vec![(0, 3360), (0, 240), (3360, 480), (3600, 240), (8000, 400)])]);
        }

        #[test]
        fn what_the_engine_took_in_before_it_applied_a_move_stays_in_the_loop() {
            let (mut app, keys, _) = app();
            let play = |n: i64| RetroMidi { status: RetroMidi::PLAY, ..ev(n, 0, 0, 0) };
            let wrap = RetroMidi { status: RetroMidi::WRAP, ..ev(96_000, 0, 0, 0) };
            app.retro.begin(0, Some(soundcraft_time::Range::new(0, 96_000)));
            app.retro.filled_by_engine(Some(1));
            app.retro.keep(&[play(1), ev(84_000, 0x90, 60, 100)]);
            // Play on from 192 000 (Play number 2). Key 60, let go after the loop went round, is
            // handed on before the audio engine applies the move: it was played round the loop.
            app.retro.relocate_after(192_000, None, Some(2));
            app.retro.keep(&[wrap, ev(12_000, 0x80, 60, 0), play(2), ev(200_000, 0x90, 64, 100), ev(210_000, 0x80, 64, 0)]);
            app.retro.end(240_000);
            app.retro.keep(&[RetroMidi { status: RetroMidi::STOP, ..ev(0, 0, 0, 0) }]);
            app.run("event.retrospective_record", json!({})).unwrap();
            assert_eq!(clips(&app, keys), [(0, 240_000, vec![(0, 480), (3360, 480), (8000, 400)])]);
        }

        #[test]
        fn a_move_waits_for_its_own_mark_when_another_follows_before_the_engine_applies_it() {
            let (mut app, keys, _) = app();
            let play = |n: i64| RetroMidi { status: RetroMidi::PLAY, ..ev(n, 0, 0, 0) };
            let wrap = RetroMidi { status: RetroMidi::WRAP, ..ev(96_000, 0, 0, 0) };
            app.retro.begin(0, Some(soundcraft_time::Range::new(0, 96_000)));
            app.retro.filled_by_engine(Some(1));
            app.retro.keep(&[play(1), ev(84_000, 0x90, 60, 100)]);
            // Two moves (Plays number 2 and 3) before the audio engine applies the first: the
            // release of key 60, played round the loop, comes in ahead of the mark of the first.
            app.retro.relocate_after(192_000, None, Some(2));
            app.retro.relocate_after(192_000, None, Some(3));
            app.retro.keep(&[wrap, ev(12_000, 0x80, 60, 0), play(2), ev(200_000, 0x90, 64, 100), ev(210_000, 0x80, 64, 0), play(3)]);
            app.retro.end(240_000);
            app.retro.keep(&[RetroMidi { status: RetroMidi::STOP, ..ev(0, 0, 0, 0) }]);
            app.run("event.retrospective_record", json!({})).unwrap();
            assert_eq!(clips(&app, keys), [(0, 240_000, vec![(0, 480), (3360, 480), (8000, 400)])]);
        }

        #[test]
        fn a_stop_the_engine_never_marks_is_waited_for_a_tenth_of_a_second_at_most() {
            let (mut app, keys, _) = app();
            app.retro.begin(0, None);
            app.retro.filled_by_engine(None);
            app.retro.keep(&[ev(24_000, 0x90, 60, 100), ev(36_000, 0x80, 60, 0)]);
            app.retro.end(48_000);
            let start = std::time::Instant::now();
            let r = app.run("event.retrospective_record", json!({})).unwrap();
            assert!(start.elapsed() < std::time::Duration::from_secs(2));
            assert_eq!(r["confirmed"], false, "the clip may lack its last notes, and says so");
            assert!(app.ui.status.contains("did not answer"), "{}", app.ui.status);
            assert_eq!(clips(&app, keys), [(0, 48_000, vec![(960, 480)])]);
        }

        #[test]
        fn the_cap_holds_after_a_loop_is_read_in_a_line() {
            let (mut app, _, _) = app();
            let max = soundcraft_engine::io::MAX_RETRO_EVENTS;
            app.retro.begin(0, Some(soundcraft_time::Range::new(0, 96_000)));
            // A full buffer with a key held over the loop end: read in a line, it is two notes
            // more (a release at the loop end, a press at the loop start).
            let mut played: Vec<RetroMidi> = (0..max - 2).map(|i| ev(i as i64, 0xB0, 1, 0)).collect();
            played.extend([ev(84_000, 0x90, 60, 100), ev(12_000, 0x80, 60, 0)]);
            app.retro.keep(&played);
            assert_eq!((app.retro.events.len(), app.retro.lost), (max, 0));
            app.retro.relocate(None);
            assert_eq!((app.retro.events.len(), app.retro.lost), (max, 2));
        }

        #[test]
        fn a_clip_made_while_playing_goes_on_with_the_playback() {
            let (mut app, keys, _) = app();
            app.retro.begin(0, None);
            app.engine.transport.playing = true;
            app.retro.keep(&[ev(24_000, 0x90, 60, 100), ev(30_000, 0x80, 60, 0)]);
            app.engine.transport.position = 48_000;
            let r = app.run("event.retrospective_record", json!({})).unwrap();
            assert_eq!(r["recorded"], 1);
            // Played on after it: the second one has that, and only that.
            app.retro.keep(&[ev(72_000, 0x90, 64, 100), ev(78_000, 0x80, 64, 0)]);
            app.engine.transport.position = 96_000;
            app.stop_play();
            let r = app.run("event.retrospective_record", json!({})).unwrap();
            assert_eq!(r["recorded"], 1);
            assert_eq!(clips(&app, keys), [(0, 48_000, vec![(960, 240)]), (48_000, 48_000, vec![(960, 240)])]);
        }

        #[test]
        fn a_clip_made_while_a_loop_plays_is_not_replaced_by_the_next_one() {
            let (mut app, keys, _) = app();
            let l = soundcraft_time::Range::new(96_000, 192_000);
            app.retro.begin(96_000, Some(l));
            app.play_loop = Some(l);
            app.engine.transport.playing = true;
            app.retro.keep(&[ev(100_000, 0x90, 60, 100), ev(106_000, 0x80, 60, 0)]);
            app.engine.transport.position = 110_000;
            let r = app.run("event.retrospective_record", json!({})).unwrap();
            assert_eq!(r["recorded"], 1);
            // Nothing was played since: it adds nothing.
            assert_eq!(app.run("event.retrospective_record", json!({})).unwrap()["recorded"], 0);
            // Played on in a later round: the next clip holds both phrases.
            app.retro.keep(&[ev(120_000, 0x90, 64, 100), ev(126_000, 0x80, 64, 0)]);
            app.engine.transport.position = 130_000;
            app.stop_play();
            let r = app.run("event.retrospective_record", json!({})).unwrap();
            assert_eq!(r["recorded"], 2);
            assert_eq!(clips(&app, keys), [(96_000, 96_000, vec![(160, 240), (960, 240)])]);
            // A third one, after Stop, adds nothing.
            assert_eq!(app.run("event.retrospective_record", json!({})).unwrap()["recorded"], 0);
        }

        /// The loop 96 000..192 000 (3840 ticks) plays, a clip was made of one note (at tick
        /// 160) and the playback went on; another note (at tick 960) is played and it stops.
        fn a_clip_then_more_round_the_loop(app: &mut SoundApp, between: impl FnOnce(&mut SoundApp)) {
            let l = soundcraft_time::Range::new(96_000, 192_000);
            app.retro.begin(96_000, Some(l));
            app.play_loop = Some(l);
            app.engine.transport.playing = true;
            app.retro.keep(&[ev(100_000, 0x90, 60, 100), ev(106_000, 0x80, 60, 0)]);
            app.engine.transport.position = 110_000;
            app.run("event.retrospective_record", json!({})).unwrap();
            between(app);
            app.retro.keep(&[ev(120_000, 0x90, 64, 100), ev(126_000, 0x80, 64, 0)]);
            app.engine.transport.position = 130_000;
            app.stop_play();
            app.run("event.retrospective_record", json!({})).unwrap();
        }

        #[test]
        fn an_undone_clip_does_not_come_back_with_the_next_one() {
            let (mut app, keys, _) = app();
            a_clip_then_more_round_the_loop(&mut app, |app| {
                app.run("edit.undo", json!({})).unwrap();
            });
            assert_eq!(clips(&app, keys), [(96_000, 96_000, vec![(960, 240)])]);
        }

        #[test]
        fn a_muted_clip_stays_as_it_is_under_the_next_one() {
            let (mut app, keys, _) = app();
            a_clip_then_more_round_the_loop(&mut app, |app| {
                let id = app.engine.session().track(keys).unwrap().clips()[0].id;
                app.engine.session_mut().find_clip_mut(id).unwrap().muted = true;
            });
            let got = app.engine.session().track(keys).unwrap().clips().iter().map(|c| (c.muted, c.edit_locked)).collect::<Vec<_>>();
            assert_eq!(got, [(true, false), (false, false)]);
            assert_eq!(clips(&app, keys), [(96_000, 96_000, vec![(160, 240)]), (96_000, 96_000, vec![(960, 240)])]);
        }

        #[test]
        fn a_take_punched_out_of_a_loop_is_not_replaced_by_the_next_clip() {
            use soundcraft_engine::TransportRequest::Record;
            use soundcraft_playback::midi::{MidiInputs, RecordedMidi};
            let (mut app, keys, _) = app();
            app.midi_inputs = Some(MidiInputs::with_port_names(Vec::new(), vec!["Keys".into()]));
            app.play_loop = Some(soundcraft_time::Range::new(96_000, 192_000));
            app.engine.transport.playing = true;
            app.engine.transport.position = 96_000;
            // Punch in, play a note, punch out: the loop plays on.
            app.engine.transport_requests.push(Record);
            app.handle_transport(0.0);
            app.midi_take =
                [(100_000, 0x90), (106_000, 0x80)].map(|(at, status)| RecordedMidi { at, port: 0, status, data1: 60, data2: 100 }).to_vec();
            app.engine.transport.position = 110_000;
            app.engine.transport_requests.push(Record);
            app.handle_transport(0.0);
            assert_eq!(clips(&app, keys), [(96_000, 96_000, vec![(160, 240)])], "the take");
            app.retro.keep(&[ev(120_000, 0x90, 64, 100), ev(126_000, 0x80, 64, 0)]);
            app.engine.transport.position = 130_000;
            app.stop_play();
            app.run("event.retrospective_record", json!({})).unwrap();
            assert_eq!(clips(&app, keys), [(96_000, 96_000, vec![(160, 240), (960, 240)])]);
        }

        #[test]
        fn a_clip_made_ahead_of_the_loop_does_not_lose_what_an_earlier_one_holds() {
            let (mut app, keys, _) = app();
            let l = soundcraft_time::Range::new(96_000, 192_000);
            app.retro.begin(96_000, Some(l));
            app.play_loop = Some(l);
            app.engine.transport.playing = true;
            app.retro.keep(&[ev(120_000, 0x90, 60, 100), ev(126_000, 0x80, 60, 0)]);
            app.engine.transport.position = 130_000;
            app.run("event.retrospective_record", json!({})).unwrap();
            // Back to zero, and a clip made on the way to the loop.
            app.engine.transport_requests.push(soundcraft_engine::TransportRequest::Locate(0));
            app.handle_transport(0.0);
            app.engine.transport.position = 48_000;
            app.run("event.retrospective_record", json!({})).unwrap();
            app.retro.keep(&[ev(144_000, 0x90, 64, 100), ev(150_000, 0x80, 64, 0)]);
            app.engine.transport.position = 168_000;
            app.stop_play();
            app.run("event.retrospective_record", json!({})).unwrap();
            let held = app.engine.session().track(keys).unwrap().clips().iter().map(|c| match &c.content {
                ClipContent::Midi { sequence } => sequence.notes.len(),
                _ => 0,
            });
            assert_eq!(held.sum::<usize>(), 2, "{:?}", clips(&app, keys));
        }

        #[test]
        fn what_is_played_before_the_loop_after_a_locate_is_kept() {
            let (mut app, keys, _) = app();
            app.retro.begin(96_000, Some(soundcraft_time::Range::new(96_000, 192_000)));
            app.engine.transport.playing = true;
            app.engine.transport_requests.push(soundcraft_engine::TransportRequest::Locate(0));
            app.handle_transport(0.0);
            app.retro.keep(&[ev(24_000, 0x90, 60, 100), ev(30_000, 0x80, 60, 0), ev(120_000, 0x90, 64, 100), ev(126_000, 0x80, 64, 0)]);
            app.engine.transport.position = 240_000;
            app.stop_play();
            let r = app.run("event.retrospective_record", json!({})).unwrap();
            assert_eq!(r["recorded"], 2);
            assert_eq!(clips(&app, keys), [(24_000, 216_000, vec![(0, 240), (3840, 240)])]);
        }

        #[test]
        fn a_locate_past_the_loop_end_goes_back_round_the_loop() {
            let (mut app, keys, _) = app();
            app.retro.begin(96_000, Some(soundcraft_time::Range::new(96_000, 192_000)));
            app.engine.transport.playing = true;
            app.engine.transport_requests.push(soundcraft_engine::TransportRequest::Locate(300_000));
            app.handle_transport(0.0);
            app.retro.keep(&[ev(120_000, 0x90, 60, 100), ev(126_000, 0x80, 60, 0)]);
            app.engine.transport.position = 144_000;
            app.stop_play();
            app.run("event.retrospective_record", json!({})).unwrap();
            assert_eq!(clips(&app, keys), [(96_000, 96_000, vec![(960, 240)])], "the loop");
        }

        #[test]
        fn a_clip_made_ahead_of_the_loop_after_a_locate_goes_on_in_a_line() {
            let (mut app, keys, _) = app();
            app.retro.begin(96_000, Some(soundcraft_time::Range::new(96_000, 192_000)));
            app.play_loop = Some(soundcraft_time::Range::new(96_000, 192_000));
            app.engine.transport.playing = true;
            app.engine.transport_requests.push(soundcraft_engine::TransportRequest::Locate(0));
            app.handle_transport(0.0);
            app.retro.keep(&[ev(24_000, 0x90, 60, 100), ev(30_000, 0x80, 60, 0)]);
            app.engine.transport.position = 48_000;
            app.run("event.retrospective_record", json!({})).unwrap();
            app.retro.keep(&[ev(72_000, 0x90, 64, 100), ev(78_000, 0x80, 64, 0)]);
            app.engine.transport.position = 84_000;
            app.stop_play();
            app.run("event.retrospective_record", json!({})).unwrap();
            assert_eq!(clips(&app, keys)[1], (48_000, 36_000, vec![(960, 240)]), "from the first clip to Stop");
        }

        #[test]
        fn what_was_heard_ahead_of_a_buffer_begun_inside_the_loop_is_kept() {
            let (mut app, keys, _) = app();
            // Begun just inside the loop, while the player still hears what led into it.
            app.retro.begin(96_100, Some(soundcraft_time::Range::new(96_000, 192_000)));
            app.retro.keep(&[ev(95_000, 0x90, 60, 100), ev(101_000, 0x80, 60, 0)]);
            app.retro.end(120_000);
            let r = app.run("event.retrospective_record", json!({})).unwrap();
            assert_eq!(r["recorded"], 1);
            assert_eq!(clips(&app, keys)[0].0, 95_000);
        }

        #[test]
        fn a_play_sent_as_the_playback_ends_on_its_own_starts_the_buffer_over() {
            let mark = |status, n: i64| RetroMidi { status, ..ev(n, 0, 0, 0) };
            let (play, stop) = (|n| mark(RetroMidi::PLAY, n), mark(RetroMidi::STOP, 0));
            // The end of the old playback is taken in after the Play was sent, or before.
            for stop_first in [false, true] {
                let (mut app, keys, _) = app();
                app.retro.begin(0, None);
                app.retro.filled_by_engine(Some(1));
                app.retro.keep(&[play(1), ev(24_000, 0x90, 60, 100), ev(30_000, 0x80, 60, 0)]);
                if stop_first {
                    app.retro.keep(&[stop]);
                }
                app.retro.relocate_after(96_000, None, Some(2));
                if !stop_first {
                    app.retro.keep(&[stop]);
                }
                app.retro.keep(&[play(2), ev(120_000, 0x90, 64, 100), ev(126_000, 0x80, 64, 0)]);
                app.retro.end(144_000);
                app.retro.keep(&[stop]);
                app.run("event.retrospective_record", json!({})).unwrap();
                assert_eq!(clips(&app, keys), [(96_000, 48_000, vec![(960, 240)])], "stop first: {stop_first}");
            }
        }

        #[test]
        fn a_refused_retrospective_record_leaves_a_move_waiting_for_its_mark() {
            let (mut app, keys, _) = app();
            app.run("mix.record_arm", json!({"tracks": [keys.0], "value": false})).unwrap();
            app.run("edit.select", json!({"tracks": []})).unwrap();
            let play = |n: i64| RetroMidi { status: RetroMidi::PLAY, ..ev(n, 0, 0, 0) };
            let wrap = RetroMidi { status: RetroMidi::WRAP, ..ev(96_000, 0, 0, 0) };
            app.retro.begin(0, Some(soundcraft_time::Range::new(0, 96_000)));
            app.retro.filled_by_engine(Some(1));
            app.retro.keep(&[play(1), ev(84_000, 0x90, 60, 100)]);
            app.retro.relocate_after(192_000, None, Some(2));
            assert!(app.run("event.retrospective_record", json!({})).is_err());
            app.retro.keep(&[wrap, ev(12_000, 0x80, 60, 0), play(2)]);
            app.retro.end(240_000);
            app.retro.keep(&[RetroMidi { status: RetroMidi::STOP, ..ev(0, 0, 0, 0) }]);
            app.run("mix.record_arm", json!({"tracks": [keys.0], "value": true})).unwrap();
            app.run("event.retrospective_record", json!({})).unwrap();
            assert_eq!(clips(&app, keys), [(0, 240_000, vec![(0, 480), (3360, 480)])]);
        }

        #[test]
        fn a_clip_made_after_the_playback_ended_on_its_own_starts_nothing_over() {
            let engine = soundcraft_engine::Engine::default();
            let player = soundcraft_playback::Player::new(engine.session_arc());
            let mut app = SoundApp::new(engine, Some(player), Services::default());
            let keys = TrackId(app.run("track.new", json!({"kind": "instrument", "name": "Keys"})).unwrap()["tracks"][0].as_u64().unwrap());
            app.run("mix.record_arm", json!({"tracks": [keys.0], "value": true})).unwrap();
            // The audio engine has stopped, the UI has not seen that yet.
            app.retro.begin(0, None);
            app.retro.keep(&[ev(24_000, 0x90, 60, 100), ev(30_000, 0x80, 60, 0)]);
            app.engine.transport.playing = true;
            app.engine.transport.position = 48_000;
            app.run("event.retrospective_record", json!({})).unwrap();
            assert!(app.retro.pass.is_none());
        }

        #[test]
        fn a_stop_still_queued_is_applied_before_the_clip_is_made() {
            let (mut app, keys, _) = app();
            app.retro.begin(0, None);
            app.engine.transport.playing = true;
            app.retro.keep(&[ev(24_000, 0x90, 60, 100), ev(30_000, 0x80, 60, 0)]);
            app.engine.transport.position = 48_000;
            app.run("transport.stop", json!({})).unwrap();
            app.run("event.retrospective_record", json!({})).unwrap();
            assert!(!app.is_playing());
            assert!(app.retro.pass.is_none(), "nothing starts over after the Stop");
            assert_eq!(clips(&app, keys), [(0, 48_000, vec![(960, 240)])]);
        }

        #[test]
        fn a_new_playback_after_one_that_ended_on_its_own_is_kept() {
            let engine = soundcraft_engine::Engine::default();
            let player = soundcraft_playback::Player::new(engine.session_arc());
            let mut app = SoundApp::new(engine, Some(player), Services::default());
            let keys = TrackId(app.run("track.new", json!({"kind": "instrument", "name": "Keys"})).unwrap()["tracks"][0].as_u64().unwrap());
            app.run("mix.record_arm", json!({"tracks": [keys.0], "value": true})).unwrap();
            // A range played to its end: the audio engine marked its Stop and stopped, and the UI
            // has not seen that yet when the next Play is handled.
            app.retro.begin(0, None);
            app.retro.keep(&[RetroMidi { status: RetroMidi::STOP, ..ev(0, 0, 0, 0) }]);
            app.engine.transport.playing = true;
            assert!(!app.player.as_ref().unwrap().is_playing());
            app.engine.transport_requests.push(soundcraft_engine::TransportRequest::PlaySelection);
            app.handle_transport(0.0);
            app.retro.keep(&[ev(24_000, 0x90, 60, 100), ev(30_000, 0x80, 60, 0)]);
            app.engine.transport.position = 48_000;
            app.stop_play();
            let r = app.run("event.retrospective_record", json!({})).unwrap();
            assert_eq!(r["recorded"], 1);
        }

        #[test]
        fn what_was_lost_is_told_when_nothing_is_left() {
            let (mut app, _, _) = app();
            app.retro.begin(0, None);
            app.retro.lost = 3;
            app.retro.end(48_000);
            let r = app.run("event.retrospective_record", json!({})).unwrap();
            assert_eq!((r["recorded"].clone(), r["lost"].clone()), (json!(0), json!(3)));
            assert!(r["clips"].as_array().is_some_and(Vec::is_empty) && r["tracks"].as_array().is_some_and(Vec::is_empty), "{r}");
            assert!(app.ui.status.contains("lost"), "{}", app.ui.status);
        }

        #[test]
        fn what_was_lost_is_told_also_when_no_clip_is_made() {
            let (mut app, _, _) = app();
            app.retro.begin(0, None);
            // A clock message: no track's input takes it.
            app.retro.keep(&[ev(1, 0xF8, 0, 0)]);
            app.retro.lost = 1;
            app.retro.end(48_000);
            let r = app.run("event.retrospective_record", json!({})).unwrap();
            assert_eq!(r["lost"], 1);
            assert!(app.ui.status.contains("took none") && app.ui.status.contains("lost"), "{}", app.ui.status);
        }

        #[test]
        fn without_anything_played_or_a_track_to_take_it_nothing_is_made() {
            let (mut app, keys, _) = app();
            let r = app.run("event.retrospective_record", json!({})).unwrap();
            assert_eq!(r["recorded"], 0);
            assert!(app.ui.status.contains("nothing was played"), "{}", app.ui.status);
            app.run("mix.record_arm", json!({"tracks": [keys.0], "value": false})).unwrap();
            app.run("edit.select", json!({"tracks": []})).unwrap();
            app.retro.begin(0, None);
            app.retro.keep(&[ev(1, 0x90, 60, 100)]);
            assert!(app.run("event.retrospective_record", json!({})).is_err(), "no record-enabled, monitored or selected track");
            // A script that passes notes gets the engine's command, as before.
            let r = app.run("event.retrospective_record", json!({"track": keys.0, "notes": [{"pitch": 60, "start_ticks": 0}]})).unwrap();
            assert_eq!(r["recorded"], 1);
        }
    }

    #[test]
    fn the_stop_of_a_loop_pass_is_not_used_when_entries_of_the_take_went_missing() {
        let pass = MidiPass::Loop { stopped: Some(24_000), marked: true };
        assert_eq!(pass_with_known_stop(pass, 0), pass, "a whole take keeps its stop");
        // One entry never arrived: it may be the mark of a round, so the round of the stop is
        // not known.
        assert_eq!(pass_with_known_stop(pass, 1), MidiPass::Loop { stopped: None, marked: true });
        assert_eq!(pass_with_known_stop(MidiPass::Linear, 3), MidiPass::Linear);
    }

    #[test]
    fn a_pass_punched_in_while_a_loop_plays_is_a_loop_take_over_that_loop() {
        // The loop 0..96 000 plays; Record at 72 000, Stop at 24 000 in the next round. In a
        // line from 72 000 to 24 000 nothing played would be inside the range.
        let l = Range::new(0, 96_000);
        assert_eq!(midi_take_span(Some(l), None, 72_000, 24_000, Some(24_000)), (l, MidiPass::Loop { stopped: Some(24_000), marked: true }));
        // The audio engine did not say where it stopped: still that loop.
        assert_eq!(midi_take_span(Some(l), None, 72_000, 24_000, None), (l, MidiPass::Loop { stopped: None, marked: true }));
        // No loop: the punch range, or from the start of the pass to its stop.
        let punch = Range::new(10, 20);
        assert_eq!(midi_take_span(None, Some(punch), 0, 50, None), (punch, MidiPass::Linear));
        assert_eq!(midi_take_span(None, None, 5, 50, Some(7)), (Range::new(5, 50), MidiPass::Linear));
    }

    #[test]
    fn a_pass_in_a_line_ends_at_the_later_of_the_engines_position_and_the_uis() {
        assert_eq!(pass_stop(Some(1_000), 95_000), 95_000);
        assert_eq!(pass_stop(Some(96_000), 95_000), 96_000);
        assert_eq!(pass_stop(None, 7), 7, "without an engine the UI's is all there is");
    }

    #[test]
    fn a_pass_waits_for_the_engine_whatever_is_connected_when_it_stops() {
        // The last device was unplugged before Stop: the pass still recorded MIDI tracks.
        assert!(midi_pass_waits(true, 1));
        assert!(!midi_pass_waits(true, 0), "no MIDI track was recorded");
        assert!(!midi_pass_waits(false, 2), "no engine takes MIDI in");
    }

    #[test]
    fn a_take_whose_end_was_not_confirmed_is_reported_as_incomplete() {
        assert_eq!(midi_take_problem(0, 0, true), None, "a complete take has nothing to report");
        // The audio engine never answered: no loss was counted, but the last notes may be missing.
        let unconfirmed = midi_take_problem(0, 0, false).unwrap();
        assert!(unconfirmed.contains("did not answer") && unconfirmed.contains("may be missing"), "{unconfirmed}");
        let dropped = midi_take_problem(1, 0, true).unwrap();
        assert!(dropped.contains("was dropped") && !dropped.contains("did not answer"), "{dropped}");
        assert!(midi_take_problem(0, 3, true).is_some());
        let both = midi_take_problem(2, 0, false).unwrap();
        assert!(both.contains("was dropped") && both.contains("did not answer"), "{both}");
    }
}
