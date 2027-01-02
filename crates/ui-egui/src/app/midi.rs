//! MIDI input devices: opening them, following hotplug, and turning what is played during a
//! record pass into MIDI clips.

use super::{Range, Samples, SoundApp, json};
use soundcraft_engine::io::{
    DroppedMidi, MidiPass, MidiRecording, MidiTakeBuilder, MidiTakeData, MidiTakeEvent, MidiTakePlace, MidiTakePoint, MidiTakeSpan, MidiTakeTracks,
    PASS_START, pass_with_known_stop,
};
use soundcraft_midi::Note;
use soundcraft_model::TrackId;
use soundcraft_playback::midi::{MidiFeed, MidiInputs, RecordedMidi, RetroMidi};

/// The MIDI of the record pass under way as its take will hold it, for the Edit window to draw
/// while the pass records ([`SoundApp::update_midi_preview`]). Empty when no pass records MIDI.
#[derive(Debug, Default)]
pub(crate) struct MidiPreview {
    /// The part of the take's range the pass has gone over so far: the record clip being drawn.
    pub(crate) shown: Range,
    /// Where the take's clips start: their notes are placed from here.
    pub(crate) start: Samples,
    /// Each track that records MIDI in this pass, with what it recorded so far.
    pub(crate) tracks: Vec<MidiPreviewTrack>,
    /// Entries of the take read so far: each frame reads only those that arrived since.
    taken: usize,
    /// The device names they were read with, by [`MidiTakeEvent::device`].
    devices: Vec<String>,
    /// The loop went round at least once (a loop pass then covers the whole loop).
    wrapped: bool,
    /// Times the take was read from its start, and entries of the take read in all: for tests.
    #[cfg(test)]
    built: u32,
    #[cfg(test)]
    read: usize,
}

/// What one track recorded so far in the pass under way.
#[derive(Debug)]
pub(crate) struct MidiPreviewTrack {
    pub(crate) track: TrackId,
    /// The notes that ended and the controllers, read entry by entry as they arrived.
    pub(crate) take: MidiTakeBuilder,
    /// The keys still down, as notes that end where the pass would stop now: worked out every
    /// frame (they follow the playhead in a loop pass), from the keys down alone.
    pub(crate) held: Vec<Note>,
}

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
    /// Whether MIDI can come in: a port is open, or the MIDI Keyboard window is (it plays through
    /// the same path, #1752).
    pub(crate) fn midi_connected(&self) -> bool {
        self.midi_inputs.as_ref().is_some_and(|m| m.feed().connected() > 0 || self.ui.show_midi_keyboard)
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

    /// A record pass starts: whatever was played before is not part of it. `start` is where the
    /// transport starts for it, `None` when it is running already.
    pub(crate) fn begin_midi_take(&mut self, start: Option<Samples>) {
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
        self.midi_take_sysex.clear();
        self.midi_take_lost = 0;
        self.midi_take_inputs = soundcraft_engine::io::midi_record_inputs(&self.engine);
        self.midi_take_changes = MidiTakeChanges::default();
        track_sounding(&mut self.midi_take_changes.sounding, self.engine.session(), PASS_START);
        // From here on what is played belongs to the pass, also what the audio engine takes in
        // before it hears of the pass or has started the transport for it.
        if let Some(m) = &self.midi_inputs {
            // Wait for Note: the pass begins with the event that started it.
            match (self.note_start, start) {
                (Some(at), _) => m.feed().begin_pass_on_event(at),
                (None, Some(at)) => m.feed().begin_pass_from(at),
                (None, None) => m.feed().begin_pass(),
            }
        }
    }

    /// The record pass whose MIDI take was just begun from stop does not start after all.
    pub(crate) fn cancel_midi_take(&self) {
        if let Some(m) = &self.midi_inputs {
            m.feed().cancel_pass();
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
        let tracks = self.midi_take_inputs.len() + self.midi_take_changes.spans.len();
        midi_pass_waits(self.player.is_some(), tracks).then(|| feed.end_pass())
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
                if let Some(p) = &self.player {
                    p.send_waiting();
                }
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
    /// ([`Self::await_midi_capture`]): the stop position that goes with the take it wrote, with
    /// the render position of the same moment.
    /// `None` when it did not confirm, or there was no MIDI to wait for.
    pub(crate) fn midi_pass_stopped_at(&self, pass: Option<u64>) -> Option<PassStop> {
        let (feed, pass) = (self.midi_inputs.as_ref()?.feed(), pass?);
        Some(PassStop { heard: feed.stopped_at(pass)?, rendered: feed.stopped_rendered_at(pass)? })
    }

    /// Throw away the MIDI of the pass that ended: what the audio engine wrote down for it, and
    /// the inputs it listened to, so that none of it reaches the next pass.
    pub(crate) fn discard_midi_take(&mut self) {
        if let Some(m) = &self.midi_inputs {
            m.feed().take_recorded(&mut self.midi_take);
            m.feed().take_recorded_lost();
        }
        self.midi_take.clear();
        self.midi_take_lost = 0;
        self.midi_take_inputs.clear();
        // Nor does a recovery bring it back.
        if let Some(w) = self.autosaver.as_ref().filter(|_| std::mem::take(&mut self.midi_playhead.kept)) {
            w.midi_placed();
        }
    }

    /// During a record pass, follow the MIDI and instrument tracks put in or taken out of record,
    /// or given another MIDI input, since the last look: a track put in record records from now;
    /// one taken out ends its take now; one given another input ends its take now and records
    /// again once it is taken out of record and put back. One put in Record Safe leaves record but
    /// goes on recording to the end of the pass, also once it is released, unless it is given
    /// another input, or armed again and then taken out of record
    /// ([`soundcraft_engine::Engine::safe_takes`]).
    /// (An audio track's take and its input do not change during a pass: the commands refuse a
    /// new input for a track being recorded, Undo and Redo keep it, and Record Safe takes the
    /// track out of record but leaves its take going.) Runs after every command during a pass,
    /// so a change counts from when it was made, and every frame, before the transport requests.
    ///
    /// The moment of a change is where the player hears the playhead now, as the entries of the
    /// take are placed, and the time on the MIDI feed's clock. The audio engine writes an entry
    /// down up to a callback after it arrived, so which entries came before the change goes by
    /// when they arrived, once all are written down ([`entries_before`]).
    ///
    /// `to_player`: the frame's look, right before the player gets the session as it is now.
    /// Only then does the take follow which tracks play their input, and through which input: the
    /// player plays what it got, not the changes made in between. A track taken out of record and
    /// put back in before the next frame went on sounding its held keys.
    ///
    /// While the audio engine still owes the answer to an earlier pass ([`Self::midi_pass_pending`]),
    /// the feed records nothing of this one: a track put in record then waits (and the status line
    /// says so) and its take starts when the engine has answered.
    pub(crate) fn follow_midi_record_changes(&mut self, to_player: bool) {
        if !self.engine.transport.recording {
            return;
        }
        self.collect_midi_take();
        // Before the position is read: what arrived by this time was heard no later than there.
        let time = self.midi_inputs.as_ref().map_or(i64::MIN, |m| m.feed().clock());
        // An earlier pass the audio engine has not answered yet still bounds what the feed records
        // (`MidiFeed::pass_owed`): a take that starts now would miss what is played meanwhile.
        let owed = self.midi_pass_pending();
        let looped = self.midi_pass_loop();
        let (pos, lag) = match &self.player {
            Some(p) => (p.position(), p.heard_lag(self.engine.session().sample_rate.hz())),
            None => (self.engine.transport.position, 0),
        };
        let was_taking_midi = self.punch.is_some() && self.player.is_some() && self.taking_midi();
        let changes = &mut self.midi_take_changes;
        // The playhead going back in a loop pass: the loop went round. The take marks a round
        // only with the next entry it writes, so it may not have the mark yet.
        // (A move of the transport is not: [`Self::midi_take_located`] takes it as the place
        // the playhead was last seen at.)
        if looped.is_some() && changes.playhead.is_some_and(|before| pos < before) {
            changes.rounds = changes.rounds.saturating_add(1);
            changes.floor = None;
        }
        changes.playhead = Some(pos);
        let (heard, wraps) = heard_at(pos, lag, looped, changes.rounds, changes.floor);
        let live = soundcraft_engine::io::midi_record_inputs(&self.engine);
        // Tracks Record Safe took out of record during the pass: their takes go on, but start none.
        let kept = soundcraft_engine::io::midi_safe_take_inputs(&self.engine);
        let now = MidiTakePoint { at: heard, time, entry: self.midi_take.len(), wraps: wraps.saturating_add(changes.marked) };
        if to_player {
            track_sounding(&mut changes.sounding, self.engine.session(), now);
        }
        changes.input_ended.retain(|t| live.iter().any(|input| input.track() == *t));
        // Whether `track`, recording from `input`, goes on: false ends its take here.
        let goes_on = |track: TrackId, input: &soundcraft_model::Route, ended: &mut Vec<TrackId>| match live.iter().find(|now| now.track() == track) {
            Some(now) if now.route() == input => true,
            Some(_) => {
                ended.push(track);
                false
            }
            // Out of record already: put back in record, it records at once, whatever its input is then.
            None => kept.iter().any(|now| now.track() == track && now.route() == input),
        };
        let mut ended_from_start = Vec::new();
        self.midi_take_inputs.retain(|input| {
            let on = goes_on(input.track(), input.route(), &mut changes.input_ended);
            if !on {
                ended_from_start.push(MidiTakeSpan { input: input.clone(), from: None, to: Some(now), sounding: PASS_START, heard: Vec::new() });
            }
            on
        });
        let mut changed = !ended_from_start.is_empty();
        for span in changes.spans.iter_mut().filter(|s| s.to.is_none()) {
            if !goes_on(span.input.track(), span.input.route(), &mut changes.input_ended) {
                span.to = Some(now);
                changed = true;
            }
        }
        changes.spans.extend(ended_from_start);
        for input in live {
            let track = input.track();
            let recording =
                self.midi_take_inputs.iter().any(|i| i.track() == track) || changes.spans.iter().any(|s| s.input.track() == track && s.to.is_none());
            if !recording && !changes.input_ended.contains(&track) {
                if owed {
                    // Taken up once the engine has answered: say so, once.
                    if !std::mem::replace(&mut changes.owed_said, true) {
                        self.ui.status = crate::localization::text(
                            "A MIDI track put in record waits for the audio engine to finish the previous record pass: it records from then on",
                        )
                        .into();
                    }
                    continue;
                }
                let (sounding, heard) = changes.sounding.iter().find(|s| s.track == track).map_or((now, Vec::new()), |s| (s.since, s.inputs.clone()));
                changes.spans.push(MidiTakeSpan { input, from: Some(now), to: None, sounding, heard });
                changed = true;
            }
        }
        if changed {
            self.autosave_midi_changes();
        }
        // On a short post-roll the player must stay open until the last
        // punched MIDI has been heard, even if it was armed during the pass.
        if let (Some(punch), Some(player)) = (self.punch, &self.player) {
            let taking = self.taking_midi();
            if taking != was_taking_midi {
                player.set_recording_punch(Some(punch), taking);
            }
        }
    }

    /// A track can have started its take at Record or later in the pass.
    pub(super) fn taking_midi(&self) -> bool {
        !self.midi_take_inputs.is_empty() || self.midi_take_changes.spans.iter().rev().any(|span| span.to.is_none())
    }

    /// The transport was moved to `at` (nothing to do outside a record pass). The audio engine
    /// places what is played next from there, and leaves out the rounds of a loop pass it had not
    /// marked in the take yet: the take changes go by the same, and the playhead going back here
    /// is not the loop going round.
    pub(crate) fn midi_take_located(&mut self, at: Samples) {
        if !self.engine.transport.recording {
            return;
        }
        self.collect_midi_take();
        let marked = self.midi_take.iter().filter(|e| e.is_wrap()).count();
        let changes = &mut self.midi_take_changes;
        changes.marked = u32::try_from(marked).unwrap_or(u32::MAX);
        changes.rounds = 0;
        changes.playhead = Some(at);
        changes.floor = Some(at);
    }

    /// Turn the MIDI played during the pass into clips on the MIDI and instrument tracks that
    /// were recording it: those record-enabled when it started, over the whole pass, and those
    /// whose take started or ended during it ([`Self::follow_midi_record_changes`]), over their
    /// part of it, each part a clip of its own (in a loop pass, the parts of one track are one
    /// clip over the loop). These are the tracks the end of the pass waited for
    /// ([`Self::end_midi_pass`]). The pass is one undo step. `with_audio`: audio takes of this
    /// pass already made its undo step. `confirmed`: the audio engine said it had written down everything
    /// played up to the stop ([`Self::await_midi_capture`]). `place`: its range, with the lead-in of a pass punched in before a
    /// loop that was playing, and its pass: whether it was a loop pass,
    /// and where that stopped inside the loop; keys still down end there. `limit`: the punch-out,
    /// past which a pass in a line keeps nothing ([`span_keeping_captured`]). Returns how many
    /// clips, and what to tell the user when the take is not complete.
    pub(crate) fn finish_midi_take(
        &mut self,
        limit: Option<Samples>,
        with_audio: bool,
        confirmed: bool,
        place: MidiTakePlace,
    ) -> (usize, Option<String>) {
        let MidiTakePlace { lead_in, range, pass } = place;
        let Some(m) = &self.midi_inputs else { return (0, None) };
        let feed = m.feed();
        let (known, known_sysex) = (self.midi_take.len(), self.midi_take_sysex.messages.len());
        feed.take_recorded_sysex(&mut self.midi_take, &mut self.midi_take_sysex);
        // Events the audio thread could not hand over (this thread fell behind).
        let uncollected = self.midi_take_lost.saturating_add(u64::from(feed.take_recorded_lost()));
        let sysex_dropped = feed.take_sysex_dropped();
        // The take is collected: SysEx is no longer kept (a pass that records no MIDI was not
        // ended on the feed, and SysEx sent while stopped would be kept until the next pass).
        feed.let_go_of_sysex();
        self.midi_take_lost = 0;
        let devices = feed_devices(feed);
        let arrived: Vec<i64> = self.midi_take.iter().map(|e| e.arrived).collect();
        let events = take_events(&self.midi_take, &devices);
        self.midi_take.clear();
        self.midi_preview = MidiPreview::default();
        let pass = pass_with_known_stop(pass, uncollected);
        // Stopped before the audio engine had started the transport: there is no take, and the
        // keys pressed meanwhile make no clip over what the range holds.
        let events = if feed.stopped_before_it_ran() { Vec::new() } else { events };
        let range = span_keeping_captured(range, pass, limit, &events);
        let inputs = std::mem::take(&mut self.midi_take_inputs);
        let sysex = std::mem::take(&mut self.midi_take_sysex);
        let mut tracks = MidiTakeTracks::new(inputs, std::mem::take(&mut self.midi_take_changes).spans);
        // All is written down now: where each change lies among the entries.
        tracks.settle(&events, &arrived, uncollected > 0);
        let data = MidiTakeData { events: &events, sysex: &sysex.messages };
        let place = MidiTakePlace { lead_in, range, pass };
        let take = soundcraft_engine::io::add_midi_pass(&mut self.engine, place, data, &devices, &tracks, with_audio);
        let (made, gaps, dropped) = (take.clips, take.gaps, take.dropped);
        // Punched out while playing: the next Retrospective Record does not replace the take.
        if self.retro.pass.is_some() {
            self.retro.made.extend_from_slice(&made);
        }
        if let Some(w) = self.autosaver.as_ref().filter(|_| std::mem::take(&mut self.midi_playhead.kept)) {
            // What was played since the last frame, too: until the clips are autosaved its file is all there is.
            let stopped = match pass {
                // Not known where: the keys still down were held to the end of the loop.
                MidiPass::Loop { stopped, .. } => stopped.unwrap_or(range.end),
                MidiPass::Linear => range.end,
            };
            w.midi_state(uncollected, matches!(pass, MidiPass::Loop { .. }).then_some(range));
            w.midi_sysex(sysex.messages.get(known_sysex..).unwrap_or_default().to_vec());
            w.midi_played(events.get(known..).unwrap_or_default().to_vec(), arrived.get(known..).unwrap_or_default().to_vec(), stopped);
            w.midi_placed();
        }
        (made.len(), midi_take_problem(gaps, &dropped, uncollected, confirmed, sysex_dropped))
    }

    /// Work out what the record pass under way has recorded so far on each track that records
    /// MIDI, as the take will hold it if the pass stops now (Reference Guide p.825: "Newly
    /// recorded MIDI data appears as a clip in the record track"). Called every frame, it reads
    /// only the entries that arrived since the last frame, and works out the keys still down for
    /// where the pass would stop now (in a loop pass they end at the playhead): what a frame
    /// costs does not grow with the take, also in a loop pass where nothing arrives. The take is
    /// read again from its start only when what it reads to changes: the session's tempo or sample
    /// rate, the take's range, or a device name. Other session changes (a fader, automation
    /// written as the pass runs) do not concern it, and neither does the MIDI Input Filter: the
    /// pass keeps the one it started with, as its take does.
    pub(crate) fn update_midi_preview(&mut self) {
        if !self.engine.transport.recording || self.midi_take_inputs.is_empty() {
            if !self.midi_preview.tracks.is_empty() || self.midi_preview.taken > 0 {
                self.midi_preview = MidiPreview::default();
            }
            return;
        }
        let now = self.position();
        let (range, pass) = self.live_midi_span(now);
        // Where the record clip starts before a loop pass goes round (see below).
        let from = self.midi_record_start();
        let feed = self.midi_inputs.as_ref().map(|m| m.feed());
        let s = self.engine.session();
        let live = &mut self.midi_preview;
        let same_devices = match feed {
            Some(f) => {
                live.devices.len() == soundcraft_mix::MAX_MIDI_PORTS
                    && live.devices.iter().enumerate().all(|(i, d)| u8::try_from(i).ok().and_then(|i| f.ports().name(i)).unwrap_or_default() == d)
            }
            None => live.devices.is_empty(),
        };
        let same_takes = live.tracks.len() == self.midi_take_inputs.len()
            && live.tracks.iter().zip(&self.midi_take_inputs).all(|(t, input)| t.take.made_for(s, input, range, pass));
        if !same_takes || !same_devices || live.taken > self.midi_take.len() {
            *live = MidiPreview {
                tracks: self
                    .midi_take_inputs
                    .iter()
                    .map(|input| MidiPreviewTrack { track: input.track(), take: MidiTakeBuilder::new(s, input, range, pass), held: Vec::new() })
                    .collect(),
                devices: feed.map(|f| feed_devices(f)).unwrap_or_default(),
                #[cfg(test)]
                built: live.built + 1,
                #[cfg(test)]
                read: live.read,
                ..MidiPreview::default()
            };
        }
        live.start = range.start;
        let arrived = self.midi_take.get(live.taken..).map(|r| take_events(r, &live.devices)).unwrap_or_default();
        live.taken = self.midi_take.len();
        #[cfg(test)]
        {
            live.read += arrived.len();
        }
        // Entries this thread already lost (the take was cut at the cap, or the audio thread
        // could not hand them over) leave the round of the stop unknown, as at Stop.
        let held_pass = pass_with_known_stop(pass, self.midi_take_lost);
        for t in &mut live.tracks {
            if !arrived.is_empty() {
                t.take.read(s, &arrived, &live.devices);
            }
            t.held = t.take.held(s, held_pass);
        }
        live.wrapped = live.tracks.iter().any(|t| t.take.went_round());
        // A loop pass covers the whole loop once it went round; until then the clip runs from
        // where the pass started recording (a punch-in while a loop plays starts inside the
        // loop) to the playhead. A punch-in while playing starts an output latency before the
        // press: what was played just after it is stamped there, and the take keeps it.
        live.shown = if live.wrapped {
            range
        } else {
            let end = now.clamp(range.start, range.end);
            Range::new(from.clamp(range.start, end), end)
        };
    }

    /// The range the take of the pass under way is built over, and how the pass runs, as at Stop
    /// (`finish_recording`), for a pass that stopped at `now`. A pass that runs on in a line has
    /// no end yet: its range reaches a day past its start, so the notes worked out stay the same
    /// while nothing new arrives, and a key still down reaches past the playhead (the clip drawn
    /// ends there).
    fn live_midi_span(&self, now: Samples) -> (Range, MidiPass) {
        let plan = self.take_plan.as_ref();
        let looped = plan.and_then(recorded_loop).or(self.play_loop);
        let punch = plan.map_or(self.punch, |p| p.punch);
        let start = self.midi_record_start();
        let far = start.saturating_add(i64::from(self.engine.session().sample_rate.hz()).saturating_mul(86_400));
        midi_take_span(looped, punch, start, if looped.is_some() { now } else { far }, looped.map(|_| PassStop { heard: now, rendered: now }))
    }

    /// Where the MIDI of a pass starts: the record start, less the output latency the player was
    /// hearing behind it when the pass was punched in while playing (what was played from the
    /// press on is heard from that much before it). A pass in a line without a punch range takes
    /// its MIDI from here; the record clip drawn while any pass records starts here too, or where
    /// its loop or punch range starts when that is later.
    pub(crate) fn midi_record_start(&self) -> Samples {
        self.record_start.saturating_sub(self.record_heard_lag).max(0)
    }

    /// Keep what is played in the pass that just started beside the autosave, where a recovery
    /// finds it after a crash: until Stop it is in no clip.
    pub(crate) fn autosave_midi_take(&mut self, pass: Option<Samples>) {
        let looped = loop_of_pass(pass, self.punch, self.record_start, self.play_loop);
        self.midi_playhead = PassPlayhead { looped, loop_recording: pass.is_some(), told: (0, looped), ..PassPlayhead::default() };
        if !self.midi_take_inputs.is_empty() {
            self.begin_midi_autosave();
        }
    }

    /// The pass records MIDI: from here on its file beside the autosave gets what is played, and what was before.
    fn begin_midi_autosave(&mut self) {
        let (Some(w), Some(m)) = (&self.autosaver, &self.midi_inputs) else { return };
        if self.autosave_dir.is_none() {
            return;
        }
        let looped = self.midi_playhead.looped;
        w.begin_midi(MidiRecording {
            start: self.midi_record_start(),
            punch: self.punch,
            looped,
            devices: device_names(m),
            inputs: self.midi_take_inputs.clone(),
        });
        if self.midi_take_lost > 0 {
            w.midi_state(self.midi_take_lost, looped);
        }
        if !self.midi_take.is_empty() {
            let events = take_events(&self.midi_take, &feed_devices(m.feed()));
            w.midi_sysex(self.midi_take_sysex.messages.clone());
            w.midi_played(events, self.midi_take.iter().map(|e| e.arrived).collect(), self.midi_playhead.last.unwrap_or(self.record_start));
        }
        self.midi_playhead.told = (self.midi_take_lost, looped);
        self.midi_playhead.kept = true;
    }

    /// Tracks went in or out of record: a recovery goes by the same as Stop. A pass that recorded no MIDI
    /// before has no file yet.
    fn autosave_midi_changes(&mut self) {
        if !self.midi_playhead.kept {
            self.begin_midi_autosave();
        }
        if let Some(w) = self.autosaver.as_ref().filter(|_| self.midi_playhead.kept) {
            w.midi_tracks(MidiTakeTracks::new(self.midi_take_inputs.clone(), self.midi_take_changes.spans.clone()));
        }
    }

    /// Open the MIDI inputs once, hand them to the audio engine, and keep following devices that
    /// are plugged in or removed (the status line says when one in use goes away or comes back).
    /// Collects what is played while recording.
    pub(crate) fn service_midi(&mut self, now: f64) {
        // The window's keys play live while it is open, with or without a device (#1752). When it
        // closes, the audio thread lets go of what is still held (`drop_midi`).
        if let Some(m) = &self.midi_inputs {
            m.feed().set_keyboard_open(self.ui.show_midi_keyboard);
        }
        let Some(p) = &self.player else {
            self.say_midi_news();
            return;
        };
        match &mut self.midi_inputs {
            None => {
                let feed = std::sync::Arc::new(soundcraft_playback::midi::MidiFeed::default());
                feed.set_control_sources(self.midi_sources(), self.midi_learn_target.is_some());
                let m = MidiInputs::open_with_feed(self.ui.midi_inputs_off.clone(), feed);
                // The window may be open already: the audio thread gets a feed that says so.
                m.feed().set_keyboard_open(self.ui.show_midi_keyboard);
                p.set_midi(std::sync::Arc::clone(m.feed()));
                self.midi_inputs = Some(m);
                self.midi_scan_at = now;
            }
            Some(m) => {
                if (now - self.midi_scan_at).abs() >= 2.0 {
                    self.midi_scan_at = now;
                    m.rescan();
                }
            }
        }
        if self.engine.transport.recording {
            self.collect_midi_take();
        }
        // Outside a pass, what is played is kept for Retrospective Record.
        if !self.engine.transport.recording {
            self.collect_retro();
        }
        self.say_midi_news();
    }

    /// Collect into the take what the audio engine wrote down of the current pass so far.
    pub(super) fn collect_midi_take(&mut self) {
        let Some(m) = &self.midi_inputs else { return };
        let (known, known_sysex) = (self.midi_take.len(), self.midi_take_sysex.messages.len());
        self.midi_playhead.goes_round(self.play_loop);
        let playhead = self.midi_playhead.collect(
            &mut self.midi_take,
            |take| m.feed().take_recorded_sysex(take, &mut self.midi_take_sysex),
            || self.player.as_ref().map_or(self.engine.transport.position, soundcraft_playback::Player::position),
        );
        self.midi_take_lost = self.midi_take_lost.saturating_add(u64::from(m.feed().take_recorded_lost()));
        if let Some(w) = self.autosaver.as_ref().filter(|_| self.midi_playhead.kept) {
            let state = (self.midi_take_lost, self.midi_playhead.looped);
            if std::mem::replace(&mut self.midi_playhead.told, state) != state {
                w.midi_state(state.0, state.1);
            }
            let sysex = self.midi_take_sysex.messages.get(known_sysex..).unwrap_or_default();
            if !sysex.is_empty() {
                w.midi_sysex(sysex.to_vec());
            }
            let new = self.midi_take.get(known..).unwrap_or_default();
            let events = if new.is_empty() { Vec::new() } else { take_events(new, &feed_devices(m.feed())) };
            w.midi_played(events, new.iter().map(|e| e.arrived).collect(), playhead);
        }
        // A take longer than the engine keeps: say so instead of growing without end.
        let most = soundcraft_engine::io::MAX_MIDI_TAKE_EVENTS;
        if self.midi_take.len() > most {
            self.midi_take_lost = self.midi_take_lost.saturating_add((self.midi_take.len() - most) as u64);
            self.midi_take.truncate(most);
        }
    }

    /// The loop the current record pass goes round: the loop of loop recording (which, with
    /// pre-roll, starts after the pass does), or the loop that was playing when recording was
    /// punched in.
    pub(crate) fn midi_pass_loop(&self) -> Option<Range> {
        self.take_plan.as_ref().and_then(recorded_loop).or(self.play_loop)
    }

    /// Tell the user on the status line about MIDI input devices that went away or came back: a
    /// keyboard knocked out mid-take goes silent, and this says why. An audio device problem still
    /// on the line, said since the last Play, Record, Apply or Reconnect, stays: it says what to do
    /// (Reconnect, a take kept up to a point), and an audio interface with MIDI ports takes them
    /// along when it goes. The MIDI news is then in the log only (`MidiInputs` logs every loss and return).
    fn say_midi_news(&mut self) {
        let Some(news) = self.midi_inputs.as_mut().map(MidiInputs::take_news).filter(|n| !n.is_empty()) else { return };
        // So does what Stop said about a take it couldn't read back.
        if self.shows_audio_problem() || self.take_notice_shown() {
            return;
        }
        let quoted = |names: &[String]| names.iter().map(|n| format!("“{n}”")).collect::<Vec<_>>().join(", ");
        let mut said = Vec::new();
        match news.gone.len() {
            0 => {}
            1 => {
                said.push(crate::localized_format!("MIDI input {name} was disconnected. Notes held on it were released.", name = quoted(&news.gone)))
            }
            _ => said.push(crate::localized_format!(
                "MIDI inputs {names} were disconnected. Notes held on them were released.",
                names = quoted(&news.gone)
            )),
        }
        match news.back.len() {
            0 => {}
            1 => said.push(crate::localized_format!("MIDI input {name} is connected again.", name = quoted(&news.back))),
            _ => said.push(crate::localized_format!("MIDI inputs {names} are connected again.", names = quoted(&news.back))),
        }
        self.ui.say(said.join(" "));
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
        let mut tracks: Vec<soundcraft_model::TrackId> =
            s.tracks.iter().filter(|t| t.kind.is_midi() && !t.inactive && (t.mixer.record_arm || t.mixer.input_monitor)).map(|t| t.id).collect();
        let named = p.get("track").is_some_and(|t| !t.is_null());
        if tracks.is_empty() {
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
            tracks = vec![t];
        }
        let inputs = soundcraft_engine::io::midi_inputs_of(&self.engine, &tracks);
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
                echo: e.echo,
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
            json!({"recorded": notes, "clips": take.clips, "tracks": tracks.iter().map(|t| t.0).collect::<Vec<_>>(), "lost": lost, "confirmed": confirmed}),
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

/// Where the playhead of a record pass is, said in the same round of its loop as the newest entry of
/// the take: a recovery ends the keys still down there.
#[derive(Default)]
pub(crate) struct PassPlayhead {
    /// The loop the pass goes round.
    looped: Option<Range>,
    /// That is the one of loop recording: a new start of playback doesn't change it.
    loop_recording: bool,
    /// What is played in the pass is kept beside the autosave.
    kept: bool,
    /// The events lost and the loop, as the autosave was last told.
    told: (u64, Option<Range>),
    last: Option<Samples>,
    /// The playhead went round and the take has no mark of it yet: that comes with the next entry.
    ahead: bool,
}

impl PassPlayhead {
    /// Playback goes round `playing` now: a pass that isn't loop recording goes with it, as at Stop ([`loop_of_pass`]).
    fn goes_round(&mut self, playing: Option<Range>) {
        if !self.loop_recording {
            self.looped = playing;
        }
    }

    /// Take what the audio engine wrote down (`drain`), then read where the playhead is (`position`).
    /// The engine puts the mark of a new round in the take after the playhead went round, so a position
    /// read before the entries could be one of the round before. One in a round the take has no mark of
    /// says nothing about the newest entry's round, except that this was played to its end.
    fn collect(&mut self, take: &mut Vec<RecordedMidi>, drain: impl FnOnce(&mut Vec<RecordedMidi>), position: impl FnOnce() -> Samples) -> Samples {
        let known = take.len();
        drain(take);
        let now = position();
        if take.iter().skip(known).any(RecordedMidi::is_wrap) {
            self.ahead = false;
        } else if self.last.is_some_and(|last| now < last) {
            self.ahead = true;
        }
        self.last = Some(now);
        self.looped.filter(|_| self.ahead).map_or(now, |l| l.end)
    }

    /// The playhead was moved: where it goes on, even further back, is no new round, and the engine puts
    /// no mark in the take any more for one it went round before.
    pub(crate) fn located(&mut self) {
        self.last = None;
        self.ahead = false;
    }
}

/// The recorded entries as the take builder reads them. `devices` names the ports
/// ([`feed_devices`]). The MIDI Keyboard window's port loses its input when the user closes the
/// window (`MidiFeed::set_keyboard_open`), which the feed records as such
/// ([`RecordedMidi::WINDOW_CLOSED`]): its held keys end there, but nothing was dropped and the
/// take is complete ([`MidiTakeEvent::CLOSED`]). Any other loss, on a device port or on the
/// window's (its queue was full), makes the take incomplete.
fn take_events(recorded: &[RecordedMidi], devices: &[String]) -> Vec<MidiTakeEvent> {
    recorded.iter().map(|e| take_event(e, devices)).collect()
}

/// The names of the devices the entries of a take come from, by [`MidiTakeEvent::device`].
fn feed_devices(feed: &MidiFeed) -> Vec<String> {
    (0..soundcraft_mix::MAX_MIDI_PORTS).map(|i| u8::try_from(i).ok().and_then(|i| feed.ports().name(i)).unwrap_or_default().to_string()).collect()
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
    // Keys down: where each was pressed, its velocity, the rounds it was held over, and whether
    // its press was the echo of the track's own clip output. The notes made of it at the loop
    // start and end are that press's, and keep its provenance, whatever the event that ends it is.
    let mut down: std::collections::HashMap<(u8, u8, u8), (Samples, u8, u32, bool)> = std::collections::HashMap::new();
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
            if let Some((pressed, velocity, rounds, echo)) = down.remove(&key)
                && (if marked { rounds > 0 } else { e.at < pressed })
            {
                out.push(RetroMidi { at: l.end, status: 0x80 | channel, data2: 64, echo, ..*e });
                out.push(RetroMidi { at: l.start, status: 0x90 | channel, data2: velocity, echo, ..*e });
                // Held for a whole round or more: the second note ends where the first began.
                if marked && (rounds > 1 || e.at >= pressed) {
                    let release = if e.status & 0xF0 == 0x80 { e.data2 } else { 64 };
                    out.push(RetroMidi { at: pressed, status: 0x80 | channel, data2: release, echo, ..*e });
                    if !press {
                        continue;
                    }
                }
            }
            if press {
                down.insert(key, (e.at, e.data2 & 0x7F, 0, e.echo));
            }
        }
        out.push(*e);
    }
    out
}

/// The MIDI takes of a record pass that start or end during it.
#[derive(Default)]
pub(crate) struct MidiTakeChanges {
    spans: Vec<MidiTakeSpan>,
    /// Tracks whose take ended when their input changed: they stay out of this pass until they
    /// are taken out of record and put back.
    input_ended: Vec<TrackId>,
    /// Where the playhead stood at the last look.
    playhead: Option<Samples>,
    /// How often the playhead went round the loop of a loop pass since it started, or since the
    /// transport was last moved ([`SoundApp::midi_take_located`]).
    rounds: u32,
    /// The rounds the take had marked when the transport was last moved during the pass: the
    /// audio engine leaves out the rounds it had not marked by then.
    marked: u32,
    /// Where the transport was last moved to during the pass, until the loop goes round: the
    /// player hears nothing before that place until the output latency has passed.
    floor: Option<Samples>,
    /// Whether the user was told that a track put in record waits for an earlier pass the audio
    /// engine has not answered yet.
    owed_said: bool,
    /// The MIDI and instrument tracks that play their input now (in record or input
    /// monitoring), as the player was last given the session.
    sounding: Vec<Sounding>,
}

/// A MIDI or instrument track that plays its input ([`MidiTakeChanges::sounding`]).
struct Sounding {
    track: TrackId,
    /// The moment since which it does.
    since: MidiTakePoint,
    /// The inputs it played through since then, each from the moment it did.
    inputs: Vec<(MidiTakePoint, soundcraft_model::Route)>,
}

/// Where the player hears the playhead at `pos` with `lag` of output latency, as the entries of
/// a take are placed, and how often it heard the loop go round, when the playhead went round it
/// `rounds` times since the pass started or the transport was last moved (`floor`, until the
/// loop goes round again). Just after the playhead went round, the player still hears a round
/// before: as many rounds back as the latency reaches behind the loop start, and not further
/// back than the rounds counted. A position no round back reaches was not heard in the pass
/// yet: it counts as where the pass started (the loop start) or where the transport was moved to.
fn heard_at(pos: Samples, lag: Samples, looped: Option<Range>, rounds: u32, floor: Option<Samples>) -> (Samples, u32) {
    let at = pos.saturating_sub(lag.max(0));
    match looped {
        Some(l) if !l.is_empty() && at < l.start => {
            let len = l.len();
            let behind = u32::try_from(l.start.saturating_sub(at).saturating_add(len - 1) / len).unwrap_or(u32::MAX);
            match behind.min(rounds) {
                0 => (floor.map_or(l.start, |f| at.max(f)), rounds),
                back => (at.saturating_add(i64::from(back).saturating_mul(len)).max(l.start), rounds - back),
            }
        }
        _ => (floor.map_or(at, |f| at.max(f)), rounds),
    }
}

/// Follow which MIDI and instrument tracks of `session` play their input now, as the mixer
/// decides it ([`soundcraft_mix::midi_thru`]), and through which input, in `sounding`: a track
/// that starts to is listed from `now`, one that stops is dropped (its notes ended then), and
/// one given another input notes it from `now` (the mixer lets go of the keys it does not take).
fn track_sounding(sounding: &mut Vec<Sounding>, session: &soundcraft_model::Session, now: MidiTakePoint) {
    let plays = |t: &soundcraft_model::Track| t.kind.is_midi() && soundcraft_mix::midi_thru(session, t);
    sounding.retain(|s| session.track(s.track).is_some_and(plays));
    for t in session.tracks.iter().filter(|t| plays(t)) {
        match sounding.iter_mut().find(|s| s.track == t.id) {
            Some(s) => {
                if s.inputs.last().is_none_or(|(_, input)| *input != t.mixer.input) {
                    s.inputs.push((now, t.mixer.input.clone()));
                }
            }
            None => sounding.push(Sounding { track: t.id, since: now, inputs: vec![(now, t.mixer.input.clone())] }),
        }
    }
}

/// Whether the end of a record pass waits for the audio engine's answer: there is an engine
/// (without one nothing takes MIDI in), and `tracks` MIDI or instrument tracks recorded during
/// the pass, from its start or from when they were put in record. How many devices are connected at Stop does not count.
fn midi_pass_waits(engine: bool, tracks: usize) -> bool {
    engine && tracks > 0
}

/// What the audio engine wrote down, as the engine crate takes it (see [`take_events`]).
fn take_event(e: &RecordedMidi, devices: &[String]) -> MidiTakeEvent {
    let window = || devices.get(usize::from(e.port)).is_some_and(|n| n == crate::panels::windows::KEYBOARD_PORT);
    let status = if e.is_lost() && window() && e.data1 == RecordedMidi::WINDOW_CLOSED {
        MidiTakeEvent::CLOSED
    } else if e.is_lost() {
        MidiTakeEvent::LOST
    } else if e.is_wrap() {
        MidiTakeEvent::WRAP
    } else {
        e.status
    };
    MidiTakeEvent { at: e.at, device: e.port, status, data1: e.data1, data2: e.data2, echo: e.echo }
}

/// The names of the MIDI devices by port.
fn device_names(m: &MidiInputs) -> Vec<String> {
    feed_devices(m.feed())
}

/// The loop a record pass goes round: with loop recording it is `pass` samples long and starts at the
/// punch-in, after the pre-roll, or without one where the pass `started`. A pass punched in while a
/// loop was playing goes on round that one (`playing`).
pub(crate) fn loop_of_pass(pass: Option<Samples>, punch: Option<Range>, started: Samples, playing: Option<Range>) -> Option<Range> {
    let looped = pass.map(|len| {
        let start = punch.map_or(started, |range| range.start);
        Range::new(start, start.saturating_add(len))
    });
    looped.or(playing)
}

/// The loop a loop record pass goes round. With pre-roll the pass starts before it, and the loop is
/// in `punch`.
pub(crate) fn recorded_loop(plan: &soundcraft_engine::io::Recording) -> Option<Range> {
    let start = plan.punch.map_or(plan.start, |range| range.start);
    plan.pass.map(|len| Range::new(start, start.saturating_add(len)))
}

/// Where the MIDI of a record pass goes and how the pass ran over that range. `looped` is the
/// loop the pass recorded over: the loop of loop recording, or the loop that was playing when
/// recording was punched in (the playhead goes on round it, so the take is a loop take though
/// the audio is laid out in a line). `stopped` is where the audio engine said the pass stopped,
/// with its confirmation: the heard position, and the render position (how far the transport
/// had got) at that moment. Playback may have gone on since, so `stopped_at`, read later, can be
/// further on; it is used when the engine gave no answer. Otherwise the pass ran in a line, over
/// the punch range or from where it started to where it stopped (an event recorded at the stop
/// position is still kept: [`span_keeping_captured`]).
pub(crate) fn midi_take_span(
    looped: Option<Range>,
    punch: Option<Range>,
    started: Samples,
    stopped_at: Samples,
    stopped: Option<PassStop>,
) -> (Range, MidiPass) {
    match looped {
        Some(l) => (l, MidiPass::Loop { stopped: stopped.map(|s| s.heard), marked: true }),
        // A punch stopped before its end (Stop, or Record pressed again) replaces only what it
        // ran over: the take ends at the stop, so the notes after it stay and a key held at the
        // stop ends there. One stopped before the punch began keeps nothing. One whose transport
        // had reached the punch-out ran to its end and covers the whole range, though the heard
        // position is still an output latency short of it.
        None => match punch {
            Some(p) => {
                let end = match stopped {
                    Some(s) if s.rendered >= p.end => p.end,
                    Some(s) => s.heard,
                    None => stopped_at,
                };
                (Range::new(p.start, end.min(p.end).max(p.start)), MidiPass::Linear)
            }
            // `started` is a heard position too: the pass runs from there to the heard stop.
            None => (Range::new(started, stopped.map_or(stopped_at, |s| s.heard).max(started)), MidiPass::Linear),
        },
    }
}

/// `range`, the span of a pass in a line, made to keep what the pass captured. Its end, the
/// confirmed stop, is exclusive, and the heard position it was read at can be the position of the
/// last event recorded (the output latency grew in between): the range then ends just after the
/// last event, never past `limit` (the punch-out). Events before the stop leave the end where it
/// was. An empty range (stopped at or before the punch-in) grows only for an event at its start:
/// what was played before it stays out. A loop take covers its loop.
pub(crate) fn span_keeping_captured(range: Range, pass: MidiPass, limit: Option<Samples>, events: &[MidiTakeEvent]) -> Range {
    if pass != MidiPass::Linear {
        return range;
    }
    let limit = limit.unwrap_or(Samples::MAX);
    let last = events.iter().filter(|e| e.status != MidiTakeEvent::WRAP && e.at >= range.start && e.at < limit).map(|e| e.at.saturating_add(1)).max();
    Range::new(range.start, last.map_or(range.end, |l| l.max(range.end)))
}

/// Where the audio engine said a record pass stopped, when it confirmed the pass: the playhead
/// the player heard, and the render position, how far the transport had got
/// (`MidiFeed::stopped_at`, `MidiFeed::stopped_rendered_at`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PassStop {
    pub heard: Samples,
    pub rendered: Samples,
}

/// Where a record pass that plays on in a line stopped, from the audio engine's position
/// (`None`: no engine) and the UI's copy of it, which is a frame behind: the later of the two.
/// (A pass that recorded MIDI gets its stop position from the audio engine's confirmation
/// instead when it came: `SoundApp::midi_pass_stopped_at`.)
pub(crate) fn pass_stop(engine: Option<Samples>, ui: Samples) -> Samples {
    engine.map_or(ui, |at| at.max(ui))
}

/// What to tell the user about a MIDI take that is not complete: input was dropped at `gaps`
/// places, some of them on the `dropped` inputs (the notes held on such an input end there; those
/// on the others do not, unless a mark was for every input), `uncollected` recorded events never
/// reached this thread, `sysex_dropped` SysEx messages did not make it, or the audio engine did not
/// confirm the end of the pass (`confirmed` false). `None` for a complete take.
pub(super) fn midi_take_problem(gaps: usize, dropped: &DroppedMidi, uncollected: u64, confirmed: bool, sysex_dropped: u32) -> Option<String> {
    let mut problems = Vec::new();
    if gaps > 0 || uncollected > 0 {
        log::warn!(
            "MIDI recording: input was dropped at {gaps} place(s) ({}); {uncollected} recorded event(s) were not collected",
            dropped.names.join(", ")
        );
    }
    if dropped.every {
        // Every input's held notes end at such a mark, so naming inputs would say too little.
        problems.push(
            crate::localization::text("MIDI input was dropped during the take: it is incomplete, and notes held at that point end there").to_string(),
        );
    } else {
        for device in &dropped.names {
            problems.push(crate::localized_format!(
                "MIDI input “{device}” was dropped during the take: it is incomplete, and only the notes held on that input end there",
                device = device
            ));
        }
        if dropped.unnamed || gaps > dropped.named || uncollected > 0 {
            problems.push(crate::localization::text("Some MIDI input was lost during the take: it is incomplete").to_string());
        }
    }
    if sysex_dropped > 0 {
        log::warn!("MIDI recording: {sysex_dropped} SysEx message(s) were dropped");
        problems.push(
            crate::localization::text(
                "SysEx messages were dropped during the take (too large, broken, or not finished when recording stopped): it is incomplete",
            )
            .to_string(),
        );
    }
    if !confirmed {
        log::warn!("MIDI recording: the audio engine did not confirm the end of the pass; the last notes may be missing");
        problems.push(
            crate::localization::text("The audio engine did not answer when the pass ended: the last MIDI notes played may be missing from the take")
                .to_string(),
        );
    }
    (!problems.is_empty()).then(|| problems.join("; "))
}

#[cfg(test)]
mod tests {
    use super::{
        MidiInputs, MidiPass, MidiTakeEvent, PassPlayhead, PassStop, Range, RecordedMidi, Samples, SoundApp, heard_at, midi_pass_waits,
        midi_take_problem, midi_take_span, pass_stop, pass_with_known_stop, span_keeping_captured,
    };
    use crate::TransportRequest;
    use serde_json::json;
    use soundcraft_engine::io::{DroppedMidi, dropped_midi};
    use soundcraft_midi::Sequence;
    use soundcraft_model::{ClipContent, TrackId};

    #[test]
    fn a_change_during_a_pass_is_placed_where_the_player_hears_it() {
        // The playhead at 96 000 with 4 800 samples of output latency: what is played now is
        // stamped at 91 200, and so is a track put in or out of record now.
        assert_eq!(heard_at(96_000, 4_800, None, 0, None), (91_200, 0));
        // In a loop the player still hears the round before, just after the playhead went round.
        let l = Range::new(0, 96_000);
        assert_eq!(heard_at(1_000, 4_800, Some(l), 1, None), (92_200, 0));
        assert_eq!(heard_at(50_000, 0, Some(l), 2, None), (50_000, 2));
        // A loop pass from stop: nothing of it was heard yet.
        assert_eq!(heard_at(1_000, 4_800, Some(Range::new(500, 96_000)), 0, None), (500, 0));
    }

    #[test]
    fn an_output_latency_longer_than_the_loop_goes_back_as_many_rounds_as_it_covers() {
        // Loop 0..2 400, the playhead at 1 000 in its fourth round, 6 000 samples of latency:
        // the player hears 2 200 of the first round.
        let l = Some(Range::new(0, 2_400));
        assert_eq!(heard_at(1_000, 6_000, l, 3, None), (2_200, 0));
        // Fewer rounds gone than the latency covers: the pass was not heard yet.
        assert_eq!(heard_at(1_000, 6_000, l, 2, None), (0, 0));
        assert_eq!(heard_at(1_000, 480, l, 2, None), (520, 2));
    }

    #[test]
    fn after_a_move_of_the_transport_the_heard_position_is_not_before_where_it_went() {
        // Moved back to 24 000 in a loop pass: within the output latency nothing of the new
        // place was heard yet, and that is not the round before.
        let l = Some(Range::new(0, 96_000));
        assert_eq!(heard_at(25_000, 4_800, l, 0, Some(24_000)), (24_000, 0));
        assert_eq!(heard_at(25_000, 4_800, None, 0, Some(24_000)), (24_000, 0));
    }

    #[test]
    fn flattening_a_loop_keeps_the_echo_of_the_press_in_the_notes_made_at_the_wrap() {
        use super::unroll;
        use soundcraft_playback::midi::RetroMidi;
        let l = Range::new(0, 1_000);
        let ev = |at, status, data2, echo| RetroMidi { at, port: 0, status, data1: 60, data2, echo };
        for marked in [true, false] {
            for (press_echo, release_echo) in [(true, false), (false, true), (true, true), (false, false)] {
                // Pressed late in the round, released early in the next: in a line, released
                // before it was pressed. Marked rounds say so by the mark between.
                let mut round = vec![ev(900, 0x90, 100, press_echo)];
                if marked {
                    round.push(RetroMidi { at: 1_000, port: u8::MAX, status: RetroMidi::WRAP, data1: 0, data2: 0, echo: false });
                }
                round.push(ev(100, 0x80, 0, release_echo));
                let out = unroll(&round, l, marked);
                // The end of the first note and the press at the loop start are the press's.
                for e in out.iter().filter(|e| e.at == l.end || e.at == l.start) {
                    assert_eq!(e.echo, press_echo, "marked {marked}, press {press_echo}, release {release_echo}: {e:?}");
                }
                // The events as played keep their own flag.
                assert_eq!(out.first().map(|e| e.echo), Some(press_echo));
                assert_eq!(out.last().map(|e| e.echo), Some(release_echo));
            }
        }
    }

    /// An app with two MIDI devices, "Keys" and "Pad", and two record-enabled instrument tracks:
    /// one takes every device, one only "Pad".
    fn midi_recording_app() -> (SoundApp, TrackId, TrackId) {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.midi_inputs = Some(soundcraft_playback::midi::MidiInputs::with_port_names(Vec::new(), vec!["Keys".to_string(), "Pad".to_string()]));
        let mut track = |name: &str, input: &str| {
            let id = app.run("track.new", json!({"name": name, "kind": "instrument"})).unwrap()["tracks"][0].as_u64().unwrap();
            app.run("track.input", json!({"tracks": [id], "input": input})).unwrap();
            app.run("mix.record_arm", json!({"tracks": [id], "value": true})).unwrap();
            TrackId(id)
        };
        let (all, pad) = (track("All", "none"), track("Pad", "MIDI:*:Pad"));
        (app, all, pad)
    }

    fn key(at: i64, port: u8, status: u8, pitch: u8) -> RecordedMidi {
        RecordedMidi { at, port, status, data1: pitch, data2: if status == 0x90 { 100 } else { 0 }, arrived: 0, echo: false }
    }

    /// What the preview shows of `track`: the notes that ended, the keys still down and the
    /// controllers, in order.
    fn preview(app: &SoundApp, track: TrackId) -> Sequence {
        let t = app.midi_preview.tracks.iter().find(|t| t.track == track).unwrap();
        let mut seq = t.take.sequence().clone();
        seq.notes.extend(t.held.iter().cloned());
        seq.sort();
        seq
    }

    fn notes(seq: &Sequence) -> Vec<(u8, i64, i64)> {
        seq.notes.iter().map(|n| (n.pitch, n.start, n.length)).collect()
    }

    #[test]
    fn a_midi_pass_shows_what_it_records_while_it_runs_and_its_take_matches() {
        let (mut app, all, pad) = midi_recording_app();
        app.engine.transport_requests.push(TransportRequest::Record(Default::default()));
        app.handle_transport(0.0);
        assert!(app.engine.transport.recording, "{}", app.ui.status);
        app.update_midi_preview();
        // Both recording tracks show a record clip from the start, before anything is played.
        assert_eq!(app.midi_preview.tracks.len(), 2);
        assert!(notes(&preview(&app, all)).is_empty());
        app.handle_transport(0.5);
        app.update_midi_preview();
        let now = app.position();
        assert!(now > 0);
        assert_eq!(app.midi_preview.shown, Range::new(0, now), "the clip reaches the playhead");
        // A key goes down on "Keys" at half a beat (120 bpm, 48 kHz: 12 000 samples, 480 ticks)
        // and is still held: its note is there, and reaches past the playhead (it is cut off
        // there when drawn).
        app.midi_take.push(key(12_000, 0, 0x90, 60));
        app.update_midi_preview();
        let held = notes(&preview(&app, all));
        assert_eq!(held.len(), 1);
        assert_eq!((held[0].0, held[0].1), (60, 480));
        let playhead_tick = app.engine.session().tempo.samples_to_ticks(now, app.engine.session().sample_rate);
        assert!(held[0].1 + held[0].2 >= playhead_tick, "{held:?}");
        assert!(notes(&preview(&app, pad)).is_empty(), "only the tracks whose input takes the device");
        // Released, and a key on "Pad".
        app.handle_transport(0.5);
        app.midi_take.extend([key(18_000, 0, 0x80, 60), key(24_000, 1, 0x90, 36), key(30_000, 1, 0x80, 36)]);
        app.update_midi_preview();
        let shown = (notes(&preview(&app, all)), notes(&preview(&app, pad)));
        assert_eq!(shown, (vec![(60, 480, 240), (36, 960, 240)], vec![(36, 960, 240)]));
        // Stop: the take has what was shown, and the preview is gone.
        app.engine.transport_requests.push(TransportRequest::Record(Default::default()));
        app.handle_transport(0.0);
        assert!(!app.engine.transport.recording);
        app.update_midi_preview();
        assert!(app.midi_preview.tracks.is_empty() && app.midi_preview.shown.is_empty());
        let take = |t: TrackId| {
            let clip = app.engine.session().track(t).unwrap().clips().first().unwrap().clone();
            let ClipContent::Midi { sequence } = clip.content else { panic!("not a MIDI clip") };
            (clip.start, notes(&sequence))
        };
        assert_eq!((take(all), take(pad)), ((0, shown.0), (0, shown.1)));
    }

    #[test]
    fn a_loop_record_pass_shows_every_round_on_the_loop_and_ends_held_keys_at_the_playhead() {
        let (mut app, all, _) = midi_recording_app();
        app.run("options.loop_record", json!({"value": true})).unwrap();
        app.run("edit.select", json!({"start": 0, "end": 96_000})).unwrap();
        app.engine.transport_requests.push(TransportRequest::Record(Default::default()));
        app.handle_transport(0.0);
        assert!(app.engine.transport.recording, "{}", app.ui.status);
        app.handle_transport(0.25);
        app.update_midi_preview();
        let now = app.position();
        assert_eq!(app.midi_preview.shown, Range::new(0, now), "the first round reaches the playhead");
        // Round 1: a key from half a second in (960 ticks), held; the loop goes round at its
        // end, 2 s (3840 ticks).
        app.midi_take.extend([
            key(24_000, 0, 0x90, 60),
            RecordedMidi { at: 96_000, port: u8::MAX, status: RecordedMidi::WRAP, data1: 0, data2: 0, arrived: 0, echo: false },
        ]);
        app.update_midi_preview();
        assert_eq!(app.midi_preview.shown, Range::new(0, 96_000), "after a round the clip covers the loop");
        // Held across the end of the loop: to its end, and from its start up to the playhead.
        let seq = preview(&app, all);
        let playhead_tick = app.engine.session().tempo.samples_to_ticks(now, app.engine.session().sample_rate);
        assert_eq!(notes(&seq), [(60, 0, playhead_tick), (60, 960, 3840 - 960)]);
    }

    /// With pre-roll a loop pass starts before its loop. The clip drawn is still over the loop, and holds what the take
    /// holds.
    #[test]
    fn a_loop_pass_with_pre_roll_shows_its_clip_on_the_loop() {
        let (mut app, all, _) = midi_recording_app();
        app.run("options.loop_record", json!({"value": true})).unwrap();
        app.run("edit.select", json!({"start": 96_000, "end": 192_000})).unwrap();
        let edit = &mut app.engine.session_mut().edit;
        (edit.pre_post_roll, edit.pre_roll) = (true, 48_000);
        app.engine.transport_requests.push(TransportRequest::Record(Default::default()));
        app.handle_transport(0.0);
        assert!(app.engine.transport.recording, "{}", app.ui.status);
        app.update_midi_preview();
        assert_eq!(app.midi_preview.shown, Range::new(96_000, 96_000), "nothing is drawn over the pre-roll");
        // A key late in the first round, then the loop goes round.
        let wrap = RecordedMidi { at: 192_000, port: u8::MAX, status: RecordedMidi::WRAP, data1: 0, data2: 0, arrived: 0, echo: false };
        app.midi_take.extend([key(168_000, 0, 0x90, 60), key(180_000, 0, 0x80, 60), wrap]);
        app.update_midi_preview();
        let drawn = (app.midi_preview.shown, notes(&preview(&app, all)));
        assert_eq!(drawn.1.len(), 1, "the late key is drawn");
        app.engine.transport_requests.push(TransportRequest::Record(Default::default()));
        app.handle_transport(0.0);
        let clip = &app.engine.session().track(all).unwrap().clips()[0];
        let ClipContent::Midi { sequence } = &clip.content else { panic!("not a MIDI clip") };
        assert_eq!(drawn, (clip.range(), notes(sequence)), "drawn as its take is laid out");
    }

    #[test]
    fn a_pass_punched_in_while_a_loop_plays_shows_its_first_round_from_the_punch_in() {
        let (mut app, _, _) = midi_recording_app();
        // The loop 0..96 000 plays; Record at 72 000 (1.5 s in).
        app.run("options.loop_playback", json!({"value": true})).unwrap();
        app.run("edit.select", json!({"start": 0, "end": 96_000})).unwrap();
        app.play_from_selection();
        app.handle_transport(1.5);
        assert_eq!(app.position(), 72_000);
        app.engine.transport_requests.push(TransportRequest::Record(Default::default()));
        app.handle_transport(0.0);
        assert!(app.engine.transport.recording, "{}", app.ui.status);
        app.handle_transport(0.25);
        app.update_midi_preview();
        let now = app.position();
        assert!(now > 72_000);
        assert_eq!(app.midi_preview.shown, Range::new(72_000, now), "nothing before the punch-in was recorded");
        assert_eq!(app.midi_preview.start, 0, "the notes are placed from the start of the loop");
        // Once the loop went round the clip covers the loop.
        app.midi_take.push(RecordedMidi { at: 96_000, port: u8::MAX, status: RecordedMidi::WRAP, data1: 0, data2: 0, arrived: 0, echo: false });
        app.update_midi_preview();
        assert_eq!(app.midi_preview.shown, Range::new(0, 96_000));
    }

    #[test]
    fn a_punch_in_while_a_loop_plays_shows_what_its_take_recovers_from_before_the_press() {
        let (mut app, all, _) = midi_recording_app();
        // The loop 0..96 000 plays; Record at 72 000, with the player 2 400 samples behind: a
        // key played and released just after the press is stamped before it, and the take keeps it.
        app.run("options.loop_playback", json!({"value": true})).unwrap();
        app.run("edit.select", json!({"start": 0, "end": 96_000})).unwrap();
        app.play_from_selection();
        app.handle_transport(1.5);
        app.engine.transport_requests.push(TransportRequest::Record(Default::default()));
        app.handle_transport(0.0);
        assert!(app.engine.transport.recording, "{}", app.ui.status);
        app.record_heard_lag = 2_400;
        app.handle_transport(0.25);
        app.midi_take.extend([key(70_000, 0, 0x90, 60), key(71_000, 0, 0x80, 60)]);
        app.update_midi_preview();
        let now = app.position();
        assert_eq!(app.midi_preview.shown, Range::new(69_600, now), "the clip shows the recovered note");
        assert_eq!(app.midi_preview.start, 0, "the notes are placed from the start of the loop");
        assert_eq!(notes(&preview(&app, all)).len(), 1);
    }

    #[test]
    fn a_silent_loop_pass_does_not_work_the_take_out_again_and_what_arrives_is_read_once() {
        let (mut app, all, _) = midi_recording_app();
        app.run("options.loop_record", json!({"value": true})).unwrap();
        app.run("edit.select", json!({"start": 0, "end": 96_000})).unwrap();
        app.engine.transport_requests.push(TransportRequest::Record(Default::default()));
        app.handle_transport(0.0);
        assert!(app.engine.transport.recording, "{}", app.ui.status);
        app.handle_transport(0.3);
        // A long take: a mod wheel stream of 10 000 entries, and a key held from 12 000 (480
        // ticks).
        app.midi_take.extend((0..10_000u16).map(|i| RecordedMidi {
            at: i64::from(i),
            port: 0,
            status: 0xB0,
            data1: 1,
            data2: (i % 128) as u8,
            arrived: 0,
            echo: false,
        }));
        app.midi_take.push(key(12_000, 0, 0x90, 60));
        app.update_midi_preview();
        let (built, read) = (app.midi_preview.built, app.midi_preview.read);
        assert_eq!(read, 10_001);
        // Frames go by and nothing arrives: the held key follows the playhead, and the take is
        // neither worked out again nor read again.
        for _ in 0..10 {
            app.handle_transport(0.02);
            app.update_midi_preview();
            let s = app.engine.session();
            let playhead = s.tempo.samples_to_ticks(app.position(), s.sample_rate);
            assert_eq!(notes(&preview(&app, all)), [(60, 480, playhead - 480)]);
        }
        assert_eq!((app.midi_preview.built, app.midi_preview.read), (built, read), "silence costs nothing");
        // A session change that does not concern the take (a fader move, as automation writes
        // on every frame while the transport runs): the same.
        let t = all.0;
        app.run("mix.volume", json!({"tracks": [t], "db": -6.0})).unwrap();
        app.update_midi_preview();
        assert_eq!((app.midi_preview.built, app.midi_preview.read), (built, read));
        // What arrives is read once, not the whole take again.
        app.midi_take.push(key(14_000, 0, 0x80, 60));
        app.update_midi_preview();
        assert_eq!((app.midi_preview.built, app.midi_preview.read), (built, read + 1));
        assert_eq!(notes(&preview(&app, all)), [(60, 480, 80)]);
        // Nor does a change of the MIDI Input Filter, which is for the next pass.
        app.run("setup.midi_input_filter", json!({"filter": ["cc"]})).unwrap();
        app.update_midi_preview();
        assert_eq!((app.midi_preview.built, app.midi_preview.read), (built, read + 1));
        assert_eq!(preview(&app, all).ctrls.len(), 10_000);
    }

    #[test]
    fn the_preview_keeps_the_midi_input_filter_the_pass_started_with() {
        let (mut app, all, _) = midi_recording_app();
        app.engine.transport_requests.push(TransportRequest::Record(Default::default()));
        app.handle_transport(0.0);
        app.handle_transport(0.5);
        app.midi_take.extend([key(12_000, 0, 0x90, 60), key(18_000, 0, 0x80, 60)]);
        app.update_midi_preview();
        assert_eq!(notes(&preview(&app, all)).len(), 1);
        // Notes are filtered out while the pass records: that is for the next pass, so the take keeps
        // this note and the ones after it, and so does the preview.
        app.run("setup.midi_input_filter", json!({"filter": ["notes"]})).unwrap();
        assert!(app.engine.transport.recording);
        app.midi_take.extend([key(19_000, 0, 0x90, 62), key(20_000, 0, 0x80, 62)]);
        app.update_midi_preview();
        assert_eq!(notes(&preview(&app, all)).iter().map(|n| n.0).collect::<Vec<_>>(), [60, 62]);
    }

    #[test]
    fn a_loop_preview_that_lost_entries_holds_its_keys_to_the_end_of_the_loop_as_stop_does() {
        let (mut app, all, _) = midi_recording_app();
        app.run("options.loop_record", json!({"value": true})).unwrap();
        app.run("edit.select", json!({"start": 0, "end": 96_000})).unwrap();
        app.engine.transport_requests.push(TransportRequest::Record(Default::default()));
        app.handle_transport(0.0);
        assert!(app.engine.transport.recording, "{}", app.ui.status);
        app.handle_transport(0.75);
        // A key held from half a second in (960 ticks).
        app.midi_take.push(key(24_000, 0, 0x90, 60));
        app.update_midi_preview();
        let s = app.engine.session();
        let playhead = s.tempo.samples_to_ticks(app.position(), s.sample_rate);
        assert_eq!(notes(&preview(&app, all)), [(60, 960, playhead - 960)], "a whole take: to the playhead");
        // Entries went missing (the take was cut at the cap, or the audio thread dropped them):
        // the round of the stop is not known, and Stop holds the key to the end of the loop.
        app.midi_take_lost = 1;
        app.update_midi_preview();
        assert_eq!(notes(&preview(&app, all)), [(60, 960, 3840 - 960)]);
    }

    #[test]
    fn a_punch_in_while_playing_shows_what_its_take_recovers_from_before_the_press() {
        let (mut app, all, _) = midi_recording_app();
        app.run("edit.select", json!({"start": 0, "end": 480_000})).unwrap();
        app.play_from_selection();
        app.handle_transport(1.5);
        assert_eq!(app.position(), 72_000);
        app.engine.transport_requests.push(TransportRequest::Record(Default::default()));
        app.handle_transport(0.0);
        assert!(app.engine.transport.recording, "{}", app.ui.status);
        // The player was hearing 2 400 samples behind the press: the take starts that much
        // earlier, and a key played and released in between is in it.
        app.record_heard_lag = 2_400;
        app.handle_transport(0.25);
        app.midi_take.extend([key(70_000, 0, 0x90, 60), key(71_000, 0, 0x80, 60)]);
        app.update_midi_preview();
        let now = app.position();
        assert_eq!(app.midi_preview.shown, Range::new(69_600, now));
        assert_eq!(app.midi_preview.start, 69_600);
        let shown = notes(&preview(&app, all));
        assert_eq!(shown.len(), 1, "{shown:?}");
        app.engine.transport_requests.push(TransportRequest::Record(Default::default()));
        app.handle_transport(0.0);
        let clip = app.engine.session().track(all).unwrap().clips().first().unwrap().clone();
        let ClipContent::Midi { sequence } = clip.content else { panic!("not a MIDI clip") };
        assert_eq!((clip.start, notes(&sequence)), (69_600, shown), "the take holds what was shown");
    }

    /// An interface with MIDI ports is unplugged while recording: its MIDI port goes up to 2 s after
    /// the audio, and that must not hide that the recording stopped.
    #[test]
    fn midi_news_leaves_what_the_line_says_about_the_audio() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.midi_inputs = Some(MidiInputs::with_port_names(Vec::new(), vec!["Interface".into()]));
        let scan = |app: &mut SoundApp, ports: &[&str]| {
            let m = app.midi_inputs.as_mut().unwrap();
            m.set_port_names(ports.iter().map(|p| (*p).to_string()).collect());
            m.rescan();
            app.service_midi(0.0);
            app.ui.status.clone()
        };
        app.say_audio_problem("the audio stopped".into(), false);
        assert_eq!(scan(&mut app, &[]), "the audio stopped");
        assert_eq!(scan(&mut app, &["Interface"]), "the audio stopped", "the audio still waits for Reconnect");
        // Anything else on the line is replaced, and so is the audio message once the devices are open again.
        app.ui.status = "Saved".into();
        assert!(scan(&mut app, &[]).contains("disconnected"));
        app.say_audio_problem("the audio stopped".into(), false);
        app.set_player(None);
        assert!(scan(&mut app, &["Interface"]).contains("connected again"));
    }

    /// An app with one MIDI input port, "Keys", and a scan that takes the given ports.
    fn app_with_keys() -> SoundApp {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.midi_inputs = Some(MidiInputs::with_port_names(Vec::new(), vec!["Keys".into()]));
        app
    }

    fn scan(app: &mut SoundApp, ports: &[&str]) -> String {
        let m = app.midi_inputs.as_mut().unwrap();
        m.set_port_names(ports.iter().map(|p| (*p).to_string()).collect());
        m.rescan();
        app.service_midi(0.0);
        app.ui.status.clone()
    }

    /// What the status line says about the audio devices and about MIDI devices reaches screen
    /// readers too: each line is also the live region's announcement.
    #[test]
    fn audio_and_midi_device_lines_are_announced() {
        let mut app = app_with_keys();
        app.input_failed(soundcraft_playback::record::Trouble::Device("“Interface” is unavailable".into()));
        assert!(app.ui.status.contains("Reconnect"), "{}", app.ui.status);
        assert_eq!(app.ui.announcement, app.ui.status, "the audio device problem");
        app.ui.status = "Saved".into();
        let gone = scan(&mut app, &[]);
        assert!(gone.contains("disconnected"), "{gone}");
        assert_eq!(app.ui.announcement, gone, "the MIDI device that went away");
        let back = scan(&mut app, &["Keys"]);
        assert_eq!(app.ui.announcement, back, "the MIDI device that is back");
        app.input_failed(soundcraft_playback::record::Trouble::Disk("the disk is full".into()));
        assert_eq!(app.ui.announcement, app.ui.status, "a disk problem");
    }

    /// A full disk or a writer error has nothing to do with the devices: MIDI news replaces it as any other line.
    #[test]
    fn a_disk_or_writer_problem_does_not_hold_back_midi_news() {
        for trouble in [
            soundcraft_playback::record::Trouble::Disk("the disk is full".into()),
            soundcraft_playback::record::Trouble::Bug("the writer failed".into()),
        ] {
            let mut app = app_with_keys();
            app.input_failed(trouble);
            assert!(app.ui.status.contains("then record again"), "{}", app.ui.status);
            assert!(scan(&mut app, &[]).contains("disconnected"));
        }
    }

    /// The input and the output fail together: the second comes when the recording has already
    /// stopped, and is added to the line that says so instead of replacing it.
    #[test]
    fn the_second_device_to_fail_is_added_to_the_stopped_recording() {
        let mut app = app_with_keys();
        let (stopped, idle) = ("Recording stopped: the output is unavailable The take is kept up to there.", "Audio input: the input is unavailable");
        app.say_audio_problem(stopped.into(), true);
        app.say_audio_problem(idle.into(), false);
        assert_eq!(app.ui.status, format!("{stopped} {idle}"));
        app.say_audio_problem(idle.into(), false);
        assert_eq!(app.ui.status, format!("{stopped} {idle}"), "said again, not added twice");
        assert_eq!(scan(&mut app, &[]), format!("{stopped} {idle}"), "the joined line holds the MIDI news back too");
        // A problem that stopped no recording is replaced by the next one.
        app.ui.status = "Saved".into();
        app.say_audio_problem(idle.into(), false);
        app.say_audio_problem("Audio output: the output is unavailable".into(), false);
        assert_eq!(app.ui.status, "Audio output: the output is unavailable");
    }

    /// The second device to fail after a recording whose take Stop couldn't read back: what becomes of the take is said
    /// once, and MIDI news leaves it on the line.
    #[test]
    fn a_take_that_could_not_be_read_back_is_said_once_and_stays() {
        let unread = "A take couldn't be read from its Media Folder.";
        let mut app = app_with_keys();
        let notice = format!("Recording stopped: the output is unavailable. {unread}");
        (app.take_unread, app.take_notice) = (true, Some(notice.clone()));
        app.say_audio_problem(notice, true);
        app.input_failed(soundcraft_playback::record::Trouble::Device("“Interface” is unavailable".into()));
        assert_eq!(app.ui.status.matches(unread).count(), 1, "{}", app.ui.status);
        assert!(app.ui.status.contains("Reconnect"), "{}", app.ui.status);
        let line = app.ui.status.clone();
        assert_eq!(scan(&mut app, &[]), line);
        // Also when Stop alone said it.
        app.audio_problem = None;
        assert_eq!(scan(&mut app, &["Keys"]), line);
    }

    /// The loop goes round while the take is collected, or with a key held and nothing played: the
    /// playhead noted with the take is never one of another round than its newest entry.
    #[test]
    fn the_playhead_noted_with_a_loop_take_is_of_the_round_of_its_newest_entry() {
        let on_loop = Range { start: 48_000, end: 96_000 };
        let entry = |at, status| RecordedMidi { at, port: 0, status, data1: 60, data2: 100, arrived: 0, echo: false };
        let playhead = std::cell::Cell::new(95_000);
        let mut noted = PassPlayhead { looped: Some(on_loop), ..PassPlayhead::default() };
        let mut take = Vec::new();
        assert_eq!(noted.collect(&mut take, |t| t.push(entry(90_000, 0x90)), || playhead.get()), 95_000);
        // Round it goes, and a key is pressed there, just as the entries are read.
        let round = |t: &mut Vec<RecordedMidi>| {
            playhead.set(50_000);
            t.extend([entry(on_loop.end, RecordedMidi::WRAP), entry(49_000, 0x90)]);
        };
        assert_eq!(noted.collect(&mut take, round, || playhead.get()), 50_000);
        // Round again with the key held and nothing new, for as long as that lasts.
        for at in [48_500, 70_000] {
            assert_eq!(noted.collect(&mut take, |_| (), || at), on_loop.end, "the round of that key was played to its end");
        }
        let release = |t: &mut Vec<RecordedMidi>| t.extend([entry(on_loop.end, RecordedMidi::WRAP), entry(71_000, 0x80)]);
        assert_eq!(noted.collect(&mut take, release, || 72_000), 72_000);
        // The user goes back inside the loop, and once more just after it went round.
        for back in [55_000, 60_000] {
            noted.located();
            for at in [back, back + 1_000] {
                assert_eq!(noted.collect(&mut take, |_| (), || at), at, "a jump is no round");
            }
            assert_eq!(noted.collect(&mut take, |_| (), || 48_500), on_loop.end);
        }
    }

    mod retrospective_record {
        use crate::{Services, SoundApp};
        use serde_json::json;
        use soundcraft_model::{ClipContent, TrackId};
        use soundcraft_playback::midi::RetroMidi;

        fn ev(at: i64, status: u8, data1: u8, data2: u8) -> RetroMidi {
            RetroMidi { at, port: 0, status, data1, data2, echo: false }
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

        /// Wait for Note: the transport stands still while it waits, so the last playback stays
        /// for Retrospective Record, also through a wait that Stop cancels. The pass that a note
        /// starts is a record pass: it lets that playback go, as a Record from stop does.
        #[test]
        fn the_last_playback_stays_through_a_wait_for_note_until_a_note_starts_the_pass() {
            let (mut app, keys, _) = app();
            app.midi_inputs = Some(soundcraft_playback::midi::MidiInputs::with_port_names(Vec::new(), vec!["Keys".into()]));
            app.run("options.wait_for_note", json!({"value": true})).unwrap();
            let ctx = egui::Context::default();
            let arm = |app: &mut SoundApp| {
                app.run("transport.record_ready", json!({})).unwrap();
                app.handle_transport(0.0);
                app.service_wait_for_note(&ctx);
                assert!(app.waiting_for_note(), "{}", app.ui.status);
            };
            app.retro.begin(0, None);
            app.retro.keep(&[ev(24_000, 0x90, 60, 100), ev(36_000, 0x80, 60, 0)]);
            app.retro.end(48_000);
            arm(&mut app);
            app.run("transport.stop", json!({})).unwrap();
            app.handle_transport(0.0);
            app.service_wait_for_note(&ctx);
            assert!(!app.record_ready() && !app.retro.is_empty(), "Stop while waiting leaves the last playback");
            arm(&mut app);
            let feed = std::sync::Arc::clone(app.midi_inputs.as_ref().unwrap().feed());
            feed.receive(feed.ports().assign("Keys"), &[0x90, 62, 100]);
            app.service_wait_for_note(&ctx);
            assert!(app.engine.transport.recording, "the note starts the pass: {}", app.ui.status);
            assert!(app.retro.is_empty(), "a record pass lets the last playback go");
            app.run("transport.stop", json!({})).unwrap();
            app.handle_transport(0.0);
            let clips_before = clips(&app, keys).len();
            let r = app.run("event.retrospective_record", json!({})).unwrap();
            assert_eq!(r["recorded"], 0, "{r}");
            assert_eq!(clips(&app, keys).len(), clips_before, "no clip of the earlier playback");
        }

        /// A punch-out while the transport plays on starts Retrospective Record over from there,
        /// the same whether Record or a note (Wait for Note) started the pass: in a line, the clip
        /// made after Stop spans the punch-out to Stop; round a Loop Record loop, it is the loop,
        /// from the loop start (the take punched out of it is held in it).
        #[test]
        fn after_a_punch_out_the_clip_starts_at_the_punch_out_also_in_a_pass_a_note_started() {
            for (by_note, selected) in [(false, false), (true, false), (false, true), (true, true)] {
                let engine = soundcraft_engine::Engine::default();
                let player = soundcraft_playback::Player::new(engine.session_arc());
                let mut app = SoundApp::new(engine, Some(player), Services::default());
                let keys = TrackId(app.run("track.new", json!({"kind": "instrument", "name": "Keys"})).unwrap()["tracks"][0].as_u64().unwrap());
                app.run("mix.record_arm", json!({"tracks": [keys.0], "value": true})).unwrap();
                app.run("track.output", json!({"tracks": [keys.0], "output": "none"})).unwrap();
                app.midi_inputs = Some(soundcraft_playback::midi::MidiInputs::with_port_names(Vec::new(), vec!["Keys".into()]));
                app.attach_midi(app.player.as_ref().unwrap());
                app.run("transport.locate", json!({"at": 48_000})).unwrap();
                if selected {
                    // A selection played round a loop before (Loop Playback stays on).
                    app.run("edit.select", json!({"start": 48_000, "end": 144_000})).unwrap();
                    app.run("options.loop_playback", json!({"value": true})).unwrap();
                    app.run("options.loop_record", json!({"value": true})).unwrap();
                }
                app.handle_transport(0.0);
                let ctx = egui::Context::default();
                let feed = std::sync::Arc::clone(app.midi_inputs.as_ref().unwrap().feed());
                let port = feed.ports().assign("Keys");
                let frames = |app: &mut SoundApp, ms: u64| {
                    let until = std::time::Instant::now() + std::time::Duration::from_millis(ms);
                    while std::time::Instant::now() < until {
                        std::thread::sleep(std::time::Duration::from_millis(5));
                        app.handle_transport(0.005);
                        app.service_midi(0.005);
                        app.service_wait_for_note(&ctx);
                    }
                };
                if by_note {
                    app.run("options.wait_for_note", json!({"value": true})).unwrap();
                    app.run("transport.record_ready", json!({})).unwrap();
                    frames(&mut app, 50);
                    assert!(app.waiting_for_note(), "{}", app.ui.status);
                    feed.receive(port, &[0x90, 50, 100]);
                } else {
                    app.run("transport.record", json!({})).unwrap();
                    frames(&mut app, 30);
                    feed.receive(port, &[0x90, 50, 100]);
                }
                frames(&mut app, 300);
                assert!(app.engine.transport.recording, "by note {by_note}: {}", app.ui.status);
                app.run("transport.record", json!({})).unwrap();
                frames(&mut app, 20);
                assert!(app.is_playing() && !app.engine.transport.recording, "by note {by_note}");
                let punched_out = app.retro.pass.map(|(from, _)| from);
                // The key played in the pass is let go after the punch-out.
                feed.receive(port, &[0x80, 50, 0]);
                frames(&mut app, 30);
                for n in [53u8, 55, 57] {
                    feed.receive(port, &[0x90, n, 100]);
                    frames(&mut app, 60);
                    feed.receive(port, &[0x80, n, 0]);
                    frames(&mut app, 60);
                }
                app.run("transport.stop", json!({})).unwrap();
                frames(&mut app, 50);
                let r = app.run("event.retrospective_record", json!({})).unwrap();
                let c = clips(&app, keys);
                let what = format!("by note {by_note}, loop {selected}: punched out at {punched_out:?}, {r}, clips {c:?}");
                assert!(r["recorded"].as_u64().is_some_and(|n| n >= 3), "{what}");
                let last = c.last().expect("a clip");
                if selected {
                    assert_eq!((last.0, last.1), (48_000, 96_000), "the loop: {what}");
                } else {
                    // From the punch-out, or a note heard just before it.
                    let out = punched_out.expect("the buffer starts over at the punch-out");
                    assert!((out - 2_400..=out).contains(&last.0), "{what}");
                    assert!(last.2.len() >= 3, "{what}");
                }
            }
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
            check_after_punch_out(false);
        }

        #[test]
        fn what_is_played_in_automatic_post_roll_is_kept() {
            check_after_punch_out(true);
        }

        fn check_after_punch_out(automatic: bool) {
            let (mut app, keys, _) = app();
            app.engine.transport.playing = true;
            app.engine.transport.recording = true;
            app.engine.transport.position = 48_000;
            if automatic {
                app.punch = Some(soundcraft_time::Range::new(0, 48_000));
                app.play_end = Some(144_000);
            } else {
                app.engine.transport_requests.push(soundcraft_engine::TransportRequest::Record(Default::default()));
            }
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
            app.run("session.new", json!({"replace": true})).unwrap();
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
            app.engine.transport_requests.push(Record(Default::default()));
            app.handle_transport(0.0);
            app.midi_take = [(100_000, 0x90), (106_000, 0x80)]
                .map(|(at, status)| RecordedMidi { at, port: 0, status, data1: 60, data2: 100, arrived: 0, echo: false })
                .to_vec();
            app.engine.transport.position = 110_000;
            app.engine.transport_requests.push(Record(Default::default()));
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

    /// A confirmed stop: heard at `heard`, with the transport rendered to `rendered`.
    fn stop(heard: Samples, rendered: Samples) -> Option<PassStop> {
        Some(PassStop { heard, rendered })
    }

    #[test]
    fn a_pass_punched_in_while_a_loop_plays_is_a_loop_take_over_that_loop() {
        // The loop 0..96 000 plays; Record at 72 000, Stop at 24 000 in the next round. In a
        // line from 72 000 to 24 000 nothing played would be inside the range.
        let l = Range::new(0, 96_000);
        assert_eq!(midi_take_span(Some(l), None, 72_000, 24_000, stop(24_000, 24_480)), (l, MidiPass::Loop { stopped: Some(24_000), marked: true }));
        // The audio engine did not say where it stopped: still that loop.
        assert_eq!(midi_take_span(Some(l), None, 72_000, 24_000, None), (l, MidiPass::Loop { stopped: None, marked: true }));
        // No loop: the punch range, or from the start of the pass to its stop.
        let punch = Range::new(10, 20);
        assert_eq!(midi_take_span(None, Some(punch), 0, 50, None), (punch, MidiPass::Linear));
        assert_eq!(midi_take_span(None, None, 5, 50, None), (Range::new(5, 50), MidiPass::Linear));
    }

    #[test]
    fn a_pass_without_a_punch_ends_where_the_audio_engine_said_it_stopped() {
        // Record pressed again at 40 while playback goes on: by the time the capture is
        // confirmed the playhead is at 50, but the pass stopped at 40.
        assert_eq!(midi_take_span(None, None, 5, 50, stop(40, 45)), (Range::new(5, 40), MidiPass::Linear));
        // Never before its start.
        assert!(midi_take_span(None, None, 5, 50, stop(3, 8)).0.is_empty());
    }

    #[test]
    fn a_punch_stopped_early_spans_the_punch_in_to_the_stop() {
        let punch = Range::new(10, 20);
        assert_eq!(midi_take_span(None, Some(punch), 0, 15, None), (Range::new(10, 15), MidiPass::Linear));
        assert!(midi_take_span(None, Some(punch), 0, 5, None).0.is_empty(), "stopped in the pre-roll: nothing");
    }

    #[test]
    fn a_punch_stopped_early_ends_where_the_audio_engine_said_it_stopped() {
        // Record pressed again at 12 while playback goes on: by the time the capture is
        // confirmed the playhead is at 15, but the pass stopped at 12.
        let punch = Range::new(10, 20);
        assert_eq!(midi_take_span(None, Some(punch), 0, 15, stop(12, 12)), (Range::new(10, 12), MidiPass::Linear));
        // Past the punch-out (post-roll): the whole punch range.
        assert_eq!(midi_take_span(None, Some(punch), 0, 25, stop(23, 23)), (punch, MidiPass::Linear));
        assert!(midi_take_span(None, Some(punch), 0, 15, stop(5, 5)).0.is_empty(), "stopped in the pre-roll: nothing");
    }

    #[test]
    fn a_punch_that_reaches_its_punch_out_ends_at_the_punch_out() {
        // Punch 96 000..384 000 with 480 samples of output latency: the transport stops at the
        // punch-out, and the audio engine confirms the heard position, 383 520.
        let punch = Range::new(96_000, 384_000);
        assert_eq!(midi_take_span(None, Some(punch), 0, 384_000, stop(383_520, 384_000)), (punch, MidiPass::Linear));
        // A transport stopped just short of it is an early stop and ends where it was heard.
        assert_eq!(midi_take_span(None, Some(punch), 0, 384_000, stop(383_519, 383_999)), (Range::new(96_000, 383_519), MidiPass::Linear));
        assert_eq!(midi_take_span(None, Some(punch), 0, 300_000, stop(200_000, 200_480)), (Range::new(96_000, 200_000), MidiPass::Linear));
    }

    #[test]
    fn a_punch_stopped_before_its_end_is_not_taken_for_a_finished_one() {
        // 96 000..98 400, shorter than the 4 800 samples of output latency: Stop with the render
        // at 96 960. The heard stop is held at the punch-in (nothing was heard before it).
        let short = Range::new(96_000, 98_400);
        assert!(midi_take_span(None, Some(short), 0, 96_960, stop(96_000, 96_960)).0.is_empty());
        // Half speed: the capture confirms 383 600 with half the lag, the render at 383 840. Stop
        // puts the speed back first; the full-speed lag does not turn that into a finished punch.
        let punch = Range::new(96_000, 384_000);
        assert_eq!(midi_take_span(None, Some(punch), 0, 383_840, stop(383_600, 383_840)).0, Range::new(96_000, 383_600));
    }

    /// A recorded key at `at` (a note-on of middle C).
    fn note_on(at: Samples) -> MidiTakeEvent {
        MidiTakeEvent { at, device: 0, status: 0x90, data1: 60, data2: 100, echo: false }
    }

    #[test]
    fn a_take_keeps_the_notes_captured_at_its_confirmed_stop() {
        // A key pressed at 848; the output latency grew before Record was pressed again, so the
        // audio engine confirmed the stop at 848 as well. The take ends just after that note.
        let events = [note_on(848)];
        let line = midi_take_span(None, None, 0, 2_048, stop(848, 2_048)).0;
        assert_eq!(span_keeping_captured(line, MidiPass::Linear, None, &events), Range::new(0, 849));
        let punch = Range::new(500, 4_000);
        let early = midi_take_span(None, Some(punch), 0, 2_048, stop(848, 2_048)).0;
        assert_eq!(span_keeping_captured(early, MidiPass::Linear, Some(punch.end), &events), Range::new(500, 849));
        // Notes before the stop leave the early-stop boundary where the audio engine put it.
        assert_eq!(span_keeping_captured(early, MidiPass::Linear, Some(punch.end), &[note_on(700)]), early);
        // Never past the punch-out: what was played in the post-roll stays out.
        assert_eq!(span_keeping_captured(punch, MidiPass::Linear, Some(punch.end), &[note_on(4_000)]), punch);
        // A take that is still empty (stopped in the pre-roll) stays empty.
        let none = midi_take_span(None, Some(punch), 0, 2_048, stop(300, 400)).0;
        assert!(span_keeping_captured(none, MidiPass::Linear, Some(punch.end), &[note_on(200)]).is_empty());
        // A key pressed right at the punch-in, with the stop confirmed at that same position: the
        // take is the one sample of that note, not nothing. One just before the punch-in stays out.
        let late = Range::new(896, 4_000);
        let at_in = midi_take_span(None, Some(late), 0, 2_048, stop(896, 2_048)).0;
        assert!(at_in.is_empty());
        assert_eq!(span_keeping_captured(at_in, MidiPass::Linear, Some(late.end), &[note_on(896)]), Range::new(896, 897));
        assert!(span_keeping_captured(at_in, MidiPass::Linear, Some(late.end), &[note_on(895)]).is_empty());
        // A loop take covers its loop whatever was played.
        let l = Range::new(0, 96_000);
        let looped = MidiPass::Loop { stopped: Some(848), marked: true };
        assert_eq!(span_keeping_captured(l, looped, None, &[note_on(96_000)]), l);
    }

    /// Notes on an instrument track as (start, end) in samples, at 120 bpm and 48 kHz (25 samples
    /// a tick), per clip.
    fn midi_notes(app: &super::SoundApp) -> Vec<(i64, i64)> {
        let s = app.engine.session();
        s.tracks[0]
            .clips()
            .iter()
            .flat_map(|c| match &c.content {
                soundcraft_model::ClipContent::Midi { sequence } => {
                    sequence.notes.iter().map(|n| (c.range().start + n.start * 25, c.range().start + (n.start + n.length) * 25)).collect()
                }
                _ => Vec::new(),
            })
            .collect()
    }

    /// A MIDI punch over existing notes, stopped (or punched out) before the punch-out point:
    /// only the part from the punch-in to the stop is replaced. The notes after the stop stay, and
    /// a key still held at the stop ends there.
    #[test]
    fn a_midi_punch_stopped_early_keeps_the_notes_after_the_stop() {
        use soundcraft_playback::midi::{MidiInputs, RecordedMidi};
        let play = |app: &mut super::SoundApp, seconds: f32| app.handle_transport(seconds);
        let key = |app: &mut super::SoundApp, at: i64, on: bool| {
            let status = if on { 0x90 } else { 0x80 };
            app.midi_take.push(RecordedMidi { at, port: 0, status, data1: 60, data2: if on { 100 } else { 0 }, arrived: 0, echo: false });
        };
        for punch_out in [false, true] {
            let mut app = super::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            app.run("track.new", serde_json::json!({"name": "Keys", "kind": "instrument", "format": "mono"})).unwrap();
            app.run("mix.record_arm", serde_json::json!({"value": true})).unwrap();
            app.midi_inputs = Some(MidiInputs::with_port_names(Vec::new(), vec!["Keys".to_string()]));
            // The existing part: a short note every second over 0..10 s.
            app.run("transport.record", serde_json::json!({})).unwrap();
            play(&mut app, 0.0);
            for k in 0..10 {
                key(&mut app, 24_000 + 48_000 * k, true);
                key(&mut app, 26_400 + 48_000 * k, false);
            }
            play(&mut app, 10.0);
            app.run("transport.stop", serde_json::json!({})).unwrap();
            play(&mut app, 0.0);
            let before = midi_notes(&app);
            // Punch 2..8 s; a note at 2.7 s, a key held from 3.5 s, and the pass ends at about 4 s.
            let punch = Range::new(96_000, 384_000);
            app.run("edit.select", serde_json::json!({"start": punch.start, "end": punch.end})).unwrap();
            app.run("transport.record", serde_json::json!({})).unwrap();
            play(&mut app, 0.0);
            key(&mut app, 130_000, true);
            key(&mut app, 132_400, false);
            key(&mut app, 168_000, true);
            play(&mut app, 2.0);
            let stopped = app.engine.transport.position;
            assert!(stopped > 168_000 && stopped < punch.end, "the pass ends inside the punch");
            let end = if punch_out { "transport.record" } else { "transport.stop" };
            app.run(end, serde_json::json!({})).unwrap();
            play(&mut app, 0.0);
            assert!(!app.engine.transport.recording, "{end}: the pass ended");
            let after = midi_notes(&app);
            let kept: Vec<_> = before.iter().filter(|n| n.0 < punch.start || n.0 >= stopped).collect();
            assert!(kept.iter().all(|n| after.contains(n)), "{end}: the notes outside punch-in..stop stay: {after:?}");
            assert!(after.iter().any(|n| n.0 >= punch.start && n.0 < stopped), "{end}: the new notes are in");
            let held = after.iter().find(|n| n.0 >= 168_000 && n.0 < stopped).expect("the held key");
            assert!(held.1 <= stopped, "{end}: the held key ends at the stop, not at the punch-out: {held:?}");
            let clip_end = app.engine.session().tracks[0].clips().iter().map(|c| c.range().end).filter(|e| *e > punch.start && *e <= punch.end).min();
            assert_eq!(clip_end, Some(stopped), "{end}: the new clip ends at the stop");
        }
    }

    /// A key pressed at the very position where the pass stopped was played during the pass: the
    /// take keeps it, though the stop is the exclusive end of its range.
    #[test]
    fn a_key_pressed_at_the_stop_position_is_kept() {
        use soundcraft_playback::midi::{MidiInputs, RecordedMidi};
        for punch in [None, Some(Range::new(96_000, 384_000))] {
            let mut app = super::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            app.run("track.new", serde_json::json!({"name": "Keys", "kind": "instrument", "format": "mono"})).unwrap();
            app.run("mix.record_arm", serde_json::json!({"value": true})).unwrap();
            app.midi_inputs = Some(MidiInputs::with_port_names(Vec::new(), vec!["Keys".to_string()]));
            if let Some(p) = punch {
                app.run("edit.select", serde_json::json!({"start": p.start, "end": p.end})).unwrap();
            }
            app.run("transport.record", serde_json::json!({})).unwrap();
            app.handle_transport(0.0);
            app.handle_transport(3.0);
            let stopped = app.engine.transport.position;
            assert!(punch.is_none_or(|p| stopped > p.start && stopped < p.end), "the pass ends inside the punch");
            app.midi_take.push(RecordedMidi { at: stopped, port: 0, status: 0x90, data1: 60, data2: 100, arrived: 0, echo: false });
            app.run("transport.stop", serde_json::json!({})).unwrap();
            app.handle_transport(0.0);
            let notes = midi_notes(&app);
            // A press in the last tick of the take starts a tick earlier, where the clip still plays it.
            assert!(notes.iter().any(|n| n.0 >= stopped - 25 && n.0 <= stopped), "{punch:?}: the key at the stop is kept: {notes:?}");
        }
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

    /// A drop from a full queue on the MIDI Keyboard window's port is a loss: the take is
    /// reported incomplete, unlike the window closing.
    #[test]
    fn a_drop_on_the_midi_keyboard_window_port_makes_the_take_incomplete() {
        use soundcraft_playback::midi::{KEYBOARD_PORT, RecordedMidi};
        let devices = vec![KEYBOARD_PORT.to_string()];
        let lost = RecordedMidi { at: 10, arrived: 10, port: 0, status: RecordedMidi::LOST, data1: 0, data2: 0, echo: false };
        let closed = RecordedMidi { data1: RecordedMidi::WINDOW_CLOSED, ..lost };
        let events = super::take_events(&[lost, closed], &devices);
        assert_eq!(events.iter().map(|e| e.status).collect::<Vec<_>>(), [MidiTakeEvent::LOST, MidiTakeEvent::CLOSED]);
    }

    /// Closing the MIDI Keyboard window while recording is the user's own act: the key it held
    /// ends at the close, a device's note after it is recorded, and the take is complete. A
    /// device that loses its input, or a drop from a full queue on the window's port, still
    /// makes the take incomplete.
    #[test]
    fn closing_the_midi_keyboard_window_while_recording_does_not_make_the_take_incomplete() {
        use soundcraft_playback::midi::{KEYBOARD_PORT, RecordedMidi};
        #[derive(Clone, Copy, PartialEq)]
        enum Lost {
            Nothing,
            Device,
            WindowQueue,
        }
        let take = |lost: Lost| {
            let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            app.run("track.new", serde_json::json!({"kind": "instrument"})).unwrap();
            let keys = app.engine.session().tracks[0].id;
            app.run("mix.record_arm", serde_json::json!({"tracks": [keys.0], "value": true})).unwrap();
            app.midi_inputs = Some(soundcraft_playback::midi::MidiInputs::with_port_names(Vec::new(), vec!["loopMIDI Port".into()]));
            let feed = std::sync::Arc::clone(app.midi_inputs.as_ref().unwrap().feed());
            let (window, device) = (feed.ports().assign(KEYBOARD_PORT), feed.ports().assign("loopMIDI Port"));
            let entry = |at: super::Samples, port: u8, status: u8, data1: u8, data2: u8| RecordedMidi {
                at,
                port,
                status,
                data1,
                data2,
                arrived: 0,
                echo: false,
            };
            app.midi_take_inputs = soundcraft_engine::io::midi_record_inputs(&app.engine);
            app.midi_take = vec![
                entry(0, window, 0x90, 60, 100),
                // The window closes with its key down.
                entry(24_000, window, RecordedMidi::LOST, RecordedMidi::WINDOW_CLOSED, 0),
                entry(48_000, device, 0x90, 62, 100),
                entry(60_000, device, 0x80, 62, 0),
            ];
            match lost {
                Lost::Nothing => {}
                Lost::Device => app.midi_take.push(entry(72_000, device, RecordedMidi::LOST, 0, 0)),
                // The window's queue overflowed while its key was down, before the close.
                Lost::WindowQueue => app.midi_take.insert(1, entry(12_000, window, RecordedMidi::LOST, 0, 0)),
            }
            let (clips, problem) =
                app.finish_midi_take(None, false, true, super::MidiTakePlace { lead_in: None, range: Range::new(0, 96_000), pass: MidiPass::Linear });
            let clip = app.engine.session().track(keys).unwrap().clips().first().expect("the take made a clip").clone();
            let soundcraft_model::ClipContent::Midi { sequence } = clip.content else { panic!("not a MIDI clip") };
            let notes: Vec<(u8, i64, i64)> = sequence.notes.iter().map(|n| (n.pitch, n.start, n.length)).collect();
            (clips, problem, notes)
        };
        let (clips, problem, notes) = take(Lost::Nothing);
        assert_eq!((clips, problem), (1, None), "the take is complete");
        assert_eq!(notes, [(60, 0, 960), (62, 1920, 480)], "the window's key ends at the close; the device's note is recorded");
        let (_, problem, _) = take(Lost::Device);
        assert!(problem.is_some_and(|p| p.contains("was dropped")), "a device's lost input is still reported");
        let (_, problem, _) = take(Lost::WindowQueue);
        assert!(
            problem.is_some_and(|p| p.contains("was dropped") && p.contains(KEYBOARD_PORT)),
            "a drop from a full queue on the window's port is reported: the take is incomplete"
        );
    }

    #[test]
    fn a_take_whose_end_was_not_confirmed_is_reported_as_incomplete() {
        let none = DroppedMidi::default();
        assert_eq!(midi_take_problem(0, &none, 0, true, 0), None, "a complete take has nothing to report");
        // The audio engine never answered: no loss was counted, but the last notes may be missing.
        let unconfirmed = midi_take_problem(0, &none, 0, false, 0).unwrap();
        assert!(unconfirmed.contains("did not answer") && unconfirmed.contains("may be missing"), "{unconfirmed}");
        let lost = midi_take_problem(0, &none, 3, true, 0).unwrap();
        assert!(lost.contains("was lost") && !lost.contains("held"), "events that never arrived end no notes: {lost}");
        let both = midi_take_problem(2, &none, 0, false, 0).unwrap();
        assert!(both.contains("was lost") && both.contains("did not answer"), "{both}");
        // SysEx that did not make it has its own message: it ends no notes.
        let sysex = midi_take_problem(0, &none, 0, true, 2).unwrap();
        assert!(sysex.contains("SysEx") && !sysex.contains("notes held"), "{sysex}");
    }

    fn named(names: &[&str], named: usize, every: bool) -> DroppedMidi {
        DroppedMidi { names: names.iter().map(|n| n.to_string()).collect(), named, every, unnamed: false }
    }

    #[test]
    fn a_dropped_input_is_named_and_only_its_notes_are_said_to_end() {
        let dropped = midi_take_problem(1, &named(&["KB"], 1, false), 0, true, 0).unwrap();
        assert!(dropped.contains("“KB” was dropped") && dropped.contains("only the notes held on that input"), "{dropped}");
        assert!(!dropped.contains("was lost"), "every gap is KB's: {dropped}");
        // Two inputs dropped, and a loss no input is known for.
        let all = midi_take_problem(3, &named(&["KB", "Pads"], 2, false), 0, true, 0).unwrap();
        assert!(all.contains("“KB”") && all.contains("“Pads”") && all.contains("was lost"), "{all}");
    }

    #[test]
    fn a_loss_on_every_input_says_that_every_held_note_ends() {
        // KB dropped, and the record queue was full once: every input's held notes ended there,
        // so the status does not say that only KB's did.
        let every = midi_take_problem(2, &named(&["KB"], 1, true), 0, true, 0).unwrap();
        assert!(every.contains("notes held at that point end there") && !every.contains("only"), "{every}");
    }

    #[test]
    fn the_inputs_dropped_in_the_range_are_found_by_their_marks() {
        let ev = |at, device, status| MidiTakeEvent { at, device, status, data1: 0, data2: 0, echo: false };
        let devices = ["KB".to_string(), "SYN".to_string(), String::new()];
        let events = [
            ev(10, 0, 0x90),
            ev(20, 0, MidiTakeEvent::LOST),
            ev(30, 0, MidiTakeEvent::LOST),
            ev(40, 2, MidiTakeEvent::LOST),
            ev(500, u8::MAX, MidiTakeEvent::LOST),
            ev(600, 1, MidiTakeEvent::LOST),
        ];
        // SYN's mark and the every-input one are after the range; device 2 has no name.
        assert_eq!(dropped_midi(&events, Range::new(0, 100), &devices), named(&["KB"], 2, false));
        assert_eq!(dropped_midi(&events, Range::new(0, 1000), &devices), named(&["KB", "SYN"], 3, true));
    }

    #[test]
    fn marks_past_the_events_a_take_keeps_name_nothing() {
        let most = soundcraft_engine::io::MAX_MIDI_TAKE_EVENTS;
        let mut events = vec![MidiTakeEvent { at: 10, device: 0, status: 0x90, data1: 60, data2: 100, echo: false }; most];
        events.push(MidiTakeEvent { at: 20, device: 0, status: MidiTakeEvent::LOST, data1: 0, data2: 0, echo: false });
        assert_eq!(dropped_midi(&events, Range::new(0, 100), &["KB".to_string()]), DroppedMidi::default(), "as the take's gaps count them");
    }

    /// An app with instrument tracks named `names` on one MIDI device, recording from 0.
    fn recording(names: &[&str]) -> super::SoundApp {
        let mut app = super::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        for n in names {
            app.run("track.new", serde_json::json!({"name": n, "kind": "instrument", "format": "mono"})).unwrap();
        }
        app.midi_inputs = Some(soundcraft_playback::midi::MidiInputs::with_port_names(Vec::new(), vec!["Keys".to_string()]));
        app
    }

    fn arm(app: &mut super::SoundApp, track: usize, on: bool) {
        let id = app.engine.session().tracks[track].id.0;
        app.run("mix.record_arm", serde_json::json!({"tracks": [id], "value": on})).unwrap();
    }

    /// Now, on the clock of the MIDI arrivals.
    fn clock(app: &super::SoundApp) -> i64 {
        app.midi_inputs.as_ref().unwrap().feed().clock()
    }

    /// A short note on MIDI channel `channel` (0-based) at `at`, played now.
    fn note(app: &mut super::SoundApp, at: i64, channel: u8) {
        use soundcraft_playback::midi::RecordedMidi;
        let arrived = clock(app);
        app.midi_take.push(RecordedMidi { at, port: 0, status: 0x90 | channel, data1: 60, data2: 100, arrived, echo: false });
        app.midi_take.push(RecordedMidi { at: at + 2_400, port: 0, status: 0x80 | channel, data1: 60, data2: 0, arrived, echo: false });
    }

    /// Plays on to `to`, a frame at a time.
    fn play_to(app: &mut super::SoundApp, to: i64) {
        while app.engine.transport.position < to {
            let left = (to - app.engine.transport.position) as f32 / 48_000.0;
            app.handle_transport(left.min(1.0 / 60.0));
        }
    }

    /// Each clip of a track as (start, end, note starts in samples at 120 bpm and 48 kHz).
    fn clips(app: &super::SoundApp, track: usize) -> Vec<(i64, i64, Vec<i64>)> {
        let s = app.engine.session();
        s.tracks[track]
            .clips()
            .iter()
            .map(|c| {
                let notes = match &c.content {
                    soundcraft_model::ClipContent::Midi { sequence } => sequence.notes.iter().map(|n| c.range().start + n.start * 25).collect(),
                    _ => Vec::new(),
                };
                (c.range().start, c.range().end, notes)
            })
            .collect()
    }

    fn stop_pass(app: &mut super::SoundApp) {
        app.run("transport.stop", serde_json::json!({})).unwrap();
        app.handle_transport(0.0);
    }

    /// A MIDI track put in record during a pass records from that moment, and one taken out ends
    /// its take there: each gets what was played while it was in record, and nothing else. The
    /// pass is one undo step.
    #[test]
    fn midi_tracks_put_in_or_out_of_record_during_a_pass_record_while_they_are_in() {
        let mut app = recording(&["A", "B"]);
        arm(&mut app, 0, true);
        app.run("transport.record", serde_json::json!({})).unwrap();
        app.handle_transport(0.0);
        note(&mut app, 24_000, 0);
        play_to(&mut app, 48_000);
        let switched = app.engine.transport.position;
        arm(&mut app, 1, true);
        arm(&mut app, 0, false);
        note(&mut app, 72_000, 0);
        play_to(&mut app, 120_000);
        stop_pass(&mut app);
        let (a, b) = (clips(&app, 0), clips(&app, 1));
        assert_eq!(a.len(), 1, "{a:?}");
        assert!(a[0].1 <= switched + 1_000 && a[0].2 == [24_000], "A ends when it was taken out: {a:?}");
        assert_eq!(b.len(), 1, "{b:?}");
        assert!(b[0].0 >= switched && b[0].0 <= switched + 1_000 && b[0].2 == [72_000], "B records from when it was put in: {b:?}");
        assert!(app.ui.status.contains('2'), "{}", app.ui.status);
        app.run("edit.undo", serde_json::json!({})).unwrap();
        assert!(clips(&app, 0).is_empty() && clips(&app, 1).is_empty(), "one undo removes the pass");
    }

    /// An input lost after the only recording track was taken out of record is in no part of the
    /// take: the take is complete, and the status names nothing.
    #[test]
    fn an_input_lost_after_its_track_left_record_is_not_named() {
        let mut app = recording(&["A"]);
        arm(&mut app, 0, true);
        app.run("transport.record", serde_json::json!({})).unwrap();
        app.handle_transport(0.0);
        note(&mut app, 24_000, 0);
        play_to(&mut app, 48_000);
        arm(&mut app, 0, false);
        let arrived = clock(&app);
        app.midi_take.push(soundcraft_playback::midi::RecordedMidi {
            at: 72_000,
            port: 0,
            status: soundcraft_playback::midi::RecordedMidi::LOST,
            data1: 0,
            data2: 0,
            arrived,
            echo: false,
        });
        play_to(&mut app, 120_000);
        stop_pass(&mut app);
        assert!(!app.ui.status.contains("was dropped") && !app.ui.status.contains("was lost"), "{}", app.ui.status);
    }

    /// Changing a recording MIDI track's input during a pass ends its take there: what was played
    /// on either input after that is not recorded (until it is put in record again).
    #[test]
    fn a_track_put_in_record_waits_while_the_engine_owes_an_earlier_pass() {
        let mut app = recording(&["A", "B"]);
        arm(&mut app, 0, true);
        app.run("transport.record", serde_json::json!({})).unwrap();
        app.handle_transport(0.0);
        let feed = std::sync::Arc::clone(app.midi_inputs.as_ref().unwrap().feed());
        // A pass that was ended and never answered.
        feed.end_pass();
        arm(&mut app, 1, true);
        assert!(app.midi_take_changes.spans.is_empty(), "no take starts while the feed leaves out what is played");
        assert!(app.ui.status.contains("waits"), "{}", app.ui.status);
        feed.forgive_passes();
        app.handle_transport(0.0);
        assert_eq!(app.midi_take_changes.spans.len(), 1, "it records once the engine has answered");
    }

    #[test]
    fn a_midi_input_changed_during_a_pass_ends_the_take_there() {
        let mut app = recording(&["A"]);
        let id = app.engine.session().tracks[0].id.0;
        app.run("track.input", serde_json::json!({"tracks": [id], "input": "MIDI:1:Keys"})).unwrap();
        arm(&mut app, 0, true);
        app.run("transport.record", serde_json::json!({})).unwrap();
        app.handle_transport(0.0);
        note(&mut app, 24_000, 0);
        play_to(&mut app, 48_000);
        let changed = app.engine.transport.position;
        app.run("track.input", serde_json::json!({"tracks": [id], "input": "MIDI:2:Keys"})).unwrap();
        note(&mut app, 72_000, 1);
        note(&mut app, 96_000, 0);
        play_to(&mut app, 120_000);
        assert!(app.engine.transport.recording, "the pass goes on");
        // Taken out and put back in record: it records again, from the new input.
        arm(&mut app, 0, false);
        app.handle_transport(0.0);
        arm(&mut app, 0, true);
        let again = app.engine.transport.position;
        note(&mut app, 144_000, 1);
        play_to(&mut app, 168_000);
        stop_pass(&mut app);
        let a = clips(&app, 0);
        assert_eq!(a.len(), 2, "{a:?}");
        assert!(a[0].1 <= changed + 1_000 && a[0].2 == [24_000], "the take ends at the change: {a:?}");
        assert!(a[1].0 >= again && a[1].2 == [144_000], "back in record, the new input: {a:?}");
    }

    /// A MIDI track put in Record Safe during a pass leaves record but keeps its take, also once
    /// it is released: what a pass records is settled when it starts. Armed again and then taken
    /// out of record, its take ends there.
    #[test]
    fn a_midi_track_put_in_record_safe_during_a_pass_keeps_its_take() {
        let mut app = recording(&["A"]);
        let id = app.engine.session().tracks[0].id.0;
        arm(&mut app, 0, true);
        app.run("transport.record", serde_json::json!({})).unwrap();
        app.handle_transport(0.0);
        note(&mut app, 24_000, 0);
        play_to(&mut app, 48_000);
        app.run("mix.record_safe", serde_json::json!({"tracks": [id], "value": true})).unwrap();
        assert!(!app.engine.session().tracks[0].mixer.record_arm, "it left record");
        note(&mut app, 72_000, 0);
        play_to(&mut app, 84_000);
        app.run("mix.record_safe", serde_json::json!({"tracks": [id], "value": false})).unwrap();
        note(&mut app, 90_000, 0);
        play_to(&mut app, 100_000);
        arm(&mut app, 0, true);
        app.handle_transport(0.0);
        arm(&mut app, 0, false);
        let out = app.engine.transport.position;
        note(&mut app, 110_000, 0);
        play_to(&mut app, 120_000);
        stop_pass(&mut app);
        let a = clips(&app, 0);
        assert_eq!(a.len(), 1, "{a:?}");
        assert_eq!(a[0].2, [24_000, 72_000, 90_000], "what was played up to the end of its take: {a:?}");
        assert!(a[0].1 <= out + 1_000, "it ends where it was taken out of record: {a:?}");
    }

    /// A track that records on in Record Safe is out of record: given another input and put back in
    /// record it records from there, also with no frame between the two commands.
    #[test]
    fn a_released_track_given_another_input_records_it_once_it_is_armed() {
        for frame_between in [true, false] {
            let mut app = recording(&["A"]);
            let id = app.engine.session().tracks[0].id.0;
            app.run("track.input", serde_json::json!({"tracks": [id], "input": "MIDI:1:Keys"})).unwrap();
            arm(&mut app, 0, true);
            app.run("transport.record", serde_json::json!({})).unwrap();
            app.handle_transport(0.0);
            note(&mut app, 24_000, 0);
            play_to(&mut app, 48_000);
            for on in [true, false] {
                app.run("mix.record_safe", serde_json::json!({"tracks": [id], "value": on})).unwrap();
            }
            app.run("track.input", serde_json::json!({"tracks": [id], "input": "MIDI:2:Keys"})).unwrap();
            if frame_between {
                app.handle_transport(0.0);
            }
            arm(&mut app, 0, true);
            note(&mut app, 72_000, 1);
            play_to(&mut app, 120_000);
            stop_pass(&mut app);
            let notes: Vec<i64> = clips(&app, 0).into_iter().flat_map(|c| c.2).collect();
            assert_eq!(notes, [24_000, 72_000], "a frame between: {frame_between}");
        }
    }

    /// In a loop pass a MIDI track put in record keeps what was played from then on, round the
    /// loop, and not what was played before.
    #[test]
    fn a_midi_track_put_in_record_during_a_loop_pass_keeps_what_followed() {
        let mut app = recording(&["A", "B"]);
        arm(&mut app, 0, true);
        app.run("options.loop_record", serde_json::json!({"value": true})).unwrap();
        app.run("edit.select", serde_json::json!({"start": 0, "end": 96_000})).unwrap();
        app.run("transport.record", serde_json::json!({})).unwrap();
        app.handle_transport(0.0);
        note(&mut app, 24_000, 0);
        play_to(&mut app, 48_000);
        arm(&mut app, 1, true);
        app.handle_transport(0.0);
        note(&mut app, 72_000, 0);
        play_to(&mut app, 90_000);
        stop_pass(&mut app);
        let (a, b) = (clips(&app, 0), clips(&app, 1));
        assert!(a.iter().any(|c| c.2.contains(&24_000) && c.2.contains(&72_000)), "A has both: {a:?}");
        assert!(b.iter().any(|c| c.2 == [72_000]), "B has only the note after it was put in record: {b:?}");
    }

    /// The notes of each clip of a track as (start, end) in samples at 120 bpm and 48 kHz.
    fn note_spans(app: &super::SoundApp, track: usize) -> Vec<Vec<(i64, i64)>> {
        let s = app.engine.session();
        s.tracks[track]
            .clips()
            .iter()
            .map(|c| match &c.content {
                soundcraft_model::ClipContent::Midi { sequence } => {
                    sequence.notes.iter().map(|n| (c.range().start + n.start * 25, c.range().start + (n.start + n.length) * 25)).collect()
                }
                _ => Vec::new(),
            })
            .collect()
    }

    /// One entry the audio engine wrote into the take, that arrived now.
    fn entry(app: &mut super::SoundApp, at: i64, status: u8, data1: u8) {
        let arrived = clock(app);
        written(app, at, status, data1, arrived);
    }

    /// One entry the audio engine writes into the take now, that arrived at `arrived`.
    fn written(app: &mut super::SoundApp, at: i64, status: u8, data1: u8, arrived: i64) {
        use soundcraft_playback::midi::RecordedMidi;
        app.midi_take.push(RecordedMidi { at, port: 0, status, data1, data2: if status & 0xF0 == 0x90 { 100 } else { 0 }, arrived, echo: false });
    }

    /// Plays round the loop 0..96 000 into its next round, up to `to`.
    fn play_round_to(app: &mut super::SoundApp, to: i64) {
        play_to(app, 95_000);
        while app.engine.transport.position >= to {
            app.handle_transport(1.0 / 60.0);
        }
        play_to(app, to);
    }

    /// Loop recording over 0..96 000 with track A in record.
    fn loop_pass(app: &mut super::SoundApp) {
        arm(app, 0, true);
        app.run("options.loop_record", serde_json::json!({"value": true})).unwrap();
        app.run("edit.select", serde_json::json!({"start": 0, "end": 96_000})).unwrap();
        app.run("transport.record", serde_json::json!({})).unwrap();
        app.handle_transport(0.0);
    }

    /// Tracks go in and out of record during a pass, or change their input: Recover after a crash makes what Stop
    /// makes of it, down to what it leaves of the clips that were there.
    #[test]
    fn a_recovery_goes_by_the_tracks_put_in_or_out_of_record_as_stop_does() {
        use soundcraft_model::{Clip, ClipContent};
        use soundcraft_playback::midi::RecordedMidi;
        #[derive(Debug)]
        enum Step {
            Arm(usize, bool),
            Safe(usize, bool),
            Input(usize, &'static str),
            Key(i64, u8, u8),
            /// A SysEx message with this byte in it.
            Sysex(i64, u8),
            Play(i64),
            NextRound(i64),
        }
        use Step::{Arm, Input, Key, NextRound, Play, Safe, Sysex};
        let short = |at| [Key(at, 0x90, 60), Key(at + 2_400, 0x80, 60)];
        // One note before the change and one after it.
        let around = |change: Vec<Step>| -> Vec<Step> {
            let before = short(12_000).into_iter().chain([Play(48_000)]);
            before.chain(change).chain(short(60_000)).chain([Play(80_000)]).collect()
        };
        // (loop recording, the tracks in record at the start, what happens, how many clips hold what was played)
        let mut cases = Vec::new();
        for looped in [false, true] {
            cases.push((looped, vec![0], around(vec![Arm(1, true)]), 2));
            cases.push((looped, vec![0], around(vec![Arm(0, false)]), 1));
            cases.push((looped, vec![0], around(vec![Arm(1, true), Arm(0, false)]), 2));
            cases.push((looped, vec![], around(vec![Arm(1, true)]), 1));
            // SysEx, also from before a track was in record.
            cases.push((looped, vec![], around(vec![Sysex(47_000, 1), Arm(1, true), Sysex(50_000, 2)]), 1));
            cases.push((looped, vec![0], around(vec![Input(0, "MIDI:2:Keys")]), 1));
            // Record Safe takes it out of record, but its take goes on.
            cases.push((looped, vec![0], around(vec![Safe(0, true)]), 1));
            let again = vec![Arm(0, false), Key(50_000, 0x90, 64), Key(51_000, 0x80, 64), Play(54_000), Arm(0, true)];
            cases.push((looped, vec![0], around(again), if looped { 1 } else { 2 }));
            // A key held as one track goes in and the other out, and one held at the crash. (Without an audio engine Stop
            // isn't told where in a loop it was, and holds that one to the loop's end.)
            let held = [Arm(1, true), Play(50_000), Arm(0, false), Play(54_000), Key(56_000, 0x80, 67)];
            let last = (!looped).then_some(Key(70_000, 0x90, 69));
            cases.push((looped, vec![0], [Key(20_000, 0x90, 67)].into_iter().chain(around(held.into())).chain(last).collect(), 2));
        }
        // The change comes a round later, and the crash another one.
        let wrap = || Key(96_000, RecordedMidi::WRAP, 0);
        let rounds = [NextRound(24_000), wrap(), Arm(1, true), Arm(0, false), Key(30_000, 0x90, 62), NextRound(12_000), wrap(), Key(6_000, 0x80, 62)];
        cases.push((true, vec![0], [Key(60_000, 0x90, 60)].into_iter().chain(rounds).collect(), 2));

        for (looped, armed, steps, recorded) in cases {
            let case = format!("looped: {looped}, in record: {armed:?}, {steps:?}");
            let dir = tempfile::tempdir().unwrap();
            let mut app = recording(&["A", "B"]);
            app.autosave_dir = Some(dir.path().to_owned());
            for t in 0..2 {
                let s = app.engine.session_mut();
                let (id, track) = (s.new_clip_id(), s.tracks[t].id);
                let old = soundcraft_midi::Sequence {
                    notes: vec![soundcraft_midi::Note { start: 3_600, length: 120, pitch: 40, velocity: 100, release_velocity: 64, channel: 0 }],
                    ..Default::default()
                };
                soundcraft_engine::edit::place_clip(s, track, Clip::midi(id, "Old", 0, 120_000, old));
            }
            armed.iter().for_each(|t| arm(&mut app, *t, true));
            app.run("options.loop_record", serde_json::json!({"value": looped})).unwrap();
            app.run("edit.select", serde_json::json!({"start": 0, "end": if looped { 96_000 } else { 0 }})).unwrap();
            if armed.is_empty() {
                // As a pass that records audio alone starts.
                app.begin_midi_take(Some(0));
                app.begin_recording(Vec::new(), None);
            } else {
                app.run("transport.record", serde_json::json!({})).unwrap();
            }
            app.handle_transport(0.0);
            assert!(app.engine.transport.recording, "{case}: {}", app.ui.status);
            for step in steps {
                match step {
                    Arm(track, on) => arm(&mut app, track, on),
                    Safe(track, on) => {
                        let id = app.engine.session().tracks[track].id.0;
                        app.run("mix.record_safe", serde_json::json!({"tracks": [id], "value": on})).unwrap();
                    }
                    Input(track, input) => {
                        let id = app.engine.session().tracks[track].id.0;
                        app.run("track.input", serde_json::json!({"tracks": [id], "input": input})).unwrap();
                    }
                    Key(..) | Sysex(..) => {
                        let sysex = app.midi_take_sysex.messages.len();
                        match step {
                            Sysex(at, byte) => {
                                app.midi_take_sysex.messages.push(vec![0xF0, 0x7D, byte, 0xF7]);
                                entry(&mut app, at, RecordedMidi::SYSEX, u8::try_from(sysex).unwrap());
                            }
                            Key(at, status, data1) => entry(&mut app, at, status, data1),
                            _ => {}
                        }
                        // As a frame hands over what it collected.
                        if let Some(w) = app.autosaver.as_ref().filter(|_| app.midi_playhead.kept) {
                            let e = *app.midi_take.last().unwrap();
                            w.midi_sysex(app.midi_take_sysex.messages[sysex..].to_vec());
                            w.midi_played(super::take_events(&[e], &["Keys".into()]), vec![e.arrived], app.engine.transport.position);
                        }
                    }
                    Play(to) => play_to(&mut app, to),
                    NextRound(to) => play_round_to(&mut app, to),
                }
                app.handle_transport(0.0);
            }
            app.autosave_changes();
            // (where the playhead is gets written down now and then, by the clock of the thread that writes)
            app.autosaver.as_ref().unwrap().flush().unwrap();
            std::thread::sleep(std::time::Duration::from_millis(120));
            app.handle_transport(0.0);
            app.autosaver.as_ref().unwrap().flush().unwrap();
            let folder = std::fs::read_dir(dir.path()).unwrap().flatten().map(|d| d.path()).find(|d| d.is_dir()).unwrap();
            let (_copy, left) = crate::app::playback::tests::left_by_a_crash_now(&folder);
            let mut next = soundcraft_engine::Engine::default();
            soundcraft_engine::autosave::recover(&mut next, &left).unwrap();
            stop_pass(&mut app);

            let clips = |e: &soundcraft_engine::Engine| {
                let clips = |t: &soundcraft_model::Track| t.clips().iter().map(|c| (c.name.clone(), c.range(), c.content.clone())).collect();
                e.session().tracks.iter().map(clips).collect::<Vec<Vec<_>>>()
            };
            let stopped = clips(&app.engine);
            let new = |c: &&(String, _, ClipContent)| !c.0.starts_with("Old");
            assert_eq!(stopped.iter().flatten().filter(new).count(), recorded, "{case}: {stopped:?}");
            assert_eq!(clips(&next), stopped, "{case}");
        }
    }

    /// Record pressed in the pre-roll of Loop Playback: what was played up to the loop is a clip in front of the
    /// loop's, also when the pass stops before it gets there. Recover after a crash makes the same.
    #[test]
    fn a_pass_punched_in_before_a_playing_loop_keeps_what_was_played_up_to_it() {
        // (the keys: where each is pressed and let go; where the pass stops; the clips it leaves, with their notes)
        let held = [(57_600, 60_000), (90_000, 100_800), (105_600, 108_000)];
        let in_loop = (96_000, 192_000, vec![(96_000, 100_800), (105_600, 108_000)]);
        for ((keys, stop, leaves), wait_for_note) in [
            (&held[..], 120_000, vec![vec![(57_600, 60_000), (90_000, 96_000)], in_loop.2.clone()]),
            (&held[..1], 72_000, vec![vec![(57_600, 60_000)]]),
            (&held[2..], 120_000, vec![vec![(105_600, 108_000)]]),
        ]
        .into_iter()
        .flat_map(|case| [(case.clone(), false), (case, true)])
        {
            let dir = tempfile::tempdir().unwrap();
            let mut app = recording(&["A"]);
            app.autosave_dir = Some(dir.path().to_owned());
            arm(&mut app, 0, true);
            app.run("options.loop_playback", serde_json::json!({"value": true})).unwrap();
            // (Wait for Note is for a Record from stop: one pressed while playing records as without it)
            app.run("options.wait_for_note", serde_json::json!({"value": wait_for_note})).unwrap();
            app.run("edit.select", serde_json::json!({"start": 96_000, "end": 192_000})).unwrap();
            let edit = &mut app.engine.session_mut().edit;
            (edit.pre_post_roll, edit.pre_roll) = (true, 48_000);
            app.run("transport.play", serde_json::json!({})).unwrap();
            app.handle_transport(0.0);
            play_to(&mut app, 52_800);
            app.run("transport.record", serde_json::json!({})).unwrap();
            app.handle_transport(0.0);
            assert!(app.engine.transport.recording && app.play_loop == Some(soundcraft_time::Range::new(96_000, 192_000)), "{}", app.ui.status);
            for (at, status) in keys.iter().flat_map(|(on, off)| [(*on, 0x90), (*off, 0x80)]) {
                play_to(&mut app, at);
                entry(&mut app, at, status, 60);
                let e = *app.midi_take.last().unwrap();
                let w = app.autosaver.as_ref().unwrap();
                w.midi_played(super::take_events(&[e], &["Keys".into()]), vec![e.arrived], app.engine.transport.position);
            }
            play_to(&mut app, stop);
            app.autosave_changes();
            app.autosaver.as_ref().unwrap().flush().unwrap();
            let folder = std::fs::read_dir(dir.path()).unwrap().flatten().map(|d| d.path()).find(|d| d.is_dir()).unwrap();
            let (_copy, left) = crate::app::playback::tests::left_by_a_crash_now(&folder);
            let mut next = soundcraft_engine::Engine::default();
            soundcraft_engine::autosave::recover(&mut next, &left).unwrap();
            stop_pass(&mut app);

            assert_eq!(note_spans(&app, 0), leaves, "stopped at {stop}");
            let clips = clips(&app, 0);
            assert!(clips.iter().all(|c| c.1 <= 96_000 || (c.0, c.1) == (in_loop.0, in_loop.1)), "{clips:?}");
            let content =
                |e: &soundcraft_engine::Engine| e.session().tracks[0].clips().iter().map(|c| (c.start, c.content.clone())).collect::<Vec<_>>();
            assert_eq!(content(&next), content(&app.engine), "Recover, stopped at {stop}");
            app.run("edit.undo", serde_json::json!({})).unwrap();
            assert!(app.engine.session().tracks[0].clips().is_empty(), "one step");
        }
    }

    /// A key still down when its track is taken out of record during a loop pass ends there, in
    /// that round: its release in a later round is not part of the take, and neither are the
    /// later rounds.
    #[test]
    fn a_key_held_when_its_track_leaves_record_in_a_loop_pass_ends_there() {
        let mut app = recording(&["A"]);
        loop_pass(&mut app);
        entry(&mut app, 24_000, 0x90, 60);
        play_to(&mut app, 48_000);
        let out = app.engine.transport.position;
        arm(&mut app, 0, false);
        app.handle_transport(0.0);
        entry(&mut app, 96_000, soundcraft_playback::midi::RecordedMidi::WRAP, 0);
        entry(&mut app, 60_000, 0x80, 60);
        play_round_to(&mut app, 72_000);
        stop_pass(&mut app);
        assert_eq!(note_spans(&app, 0), [vec![(24_000, out)]]);

        // Held across the loop end with nothing else played, and taken out in the next round:
        // from the start of the loop to there, and to the end of the loop.
        let mut app = recording(&["A"]);
        loop_pass(&mut app);
        entry(&mut app, 60_000, 0x90, 60);
        play_round_to(&mut app, 24_000);
        let out = app.engine.transport.position;
        arm(&mut app, 0, false);
        app.handle_transport(0.0);
        play_to(&mut app, 48_000);
        stop_pass(&mut app);
        assert_eq!(note_spans(&app, 0), [vec![(0, out), (60_000, 96_000)]]);
    }

    /// A track taken out of record and put back during one loop pass keeps what it played in
    /// both stretches: one clip over the loop, not the second stretch alone.
    #[test]
    fn a_track_out_and_back_in_record_during_a_loop_pass_keeps_both_stretches() {
        let mut app = recording(&["A"]);
        loop_pass(&mut app);
        note(&mut app, 12_000, 0);
        play_to(&mut app, 24_000);
        arm(&mut app, 0, false);
        app.handle_transport(0.0);
        play_to(&mut app, 48_000);
        arm(&mut app, 0, true);
        app.handle_transport(0.0);
        note(&mut app, 60_000, 0);
        play_to(&mut app, 90_000);
        stop_pass(&mut app);
        assert_eq!(clips(&app, 0), [(0, 96_000, vec![12_000, 60_000])]);
        assert!(app.ui.status.contains('1'), "one clip: {}", app.ui.status);
    }

    /// Moving the transport back during a loop pass is not the loop going round: the move ends the
    /// pass, and a key held then ends in the round it was pressed in, not a round later. (Play from
    /// a position, Play Edit and Half-Speed Playback wait for Stop during a pass.)
    #[test]
    fn a_move_back_during_a_loop_pass_is_not_a_round() {
        let mut app = recording(&["A"]);
        loop_pass(&mut app);
        play_to(&mut app, 48_000);
        entry(&mut app, 30_000, 0x90, 60);
        app.run("transport.locate", serde_json::json!({"at": 24_000})).unwrap();
        app.handle_transport(0.0);
        assert!(!app.engine.transport.recording, "the move ends the pass");
        let spans = note_spans(&app, 0);
        assert_eq!(spans.len(), 1, "{spans:?}");
        assert_eq!(spans[0].len(), 1, "{spans:?}");
        let (start, end) = spans[0][0];
        assert!(start == 30_000 && end > start && end <= 96_000, "the key held at the move ends in its own round: {spans:?}");
    }

    /// A key that All Notes Off or All Sound Off ended before its monitored track was put in
    /// record does not sound any more and is not recorded; one on another channel is.
    #[test]
    fn a_key_ended_by_a_channel_mode_message_is_not_carried_into_a_take() {
        for looped in [false, true] {
            for off in [120, 123] {
                let mut app = recording(&["A", "B"]);
                let id = app.engine.session().tracks[0].id.0;
                app.run("mix.input_monitor", serde_json::json!({"tracks": [id], "value": true})).unwrap();
                if looped {
                    app.run("options.loop_record", serde_json::json!({"value": true})).unwrap();
                    app.run("edit.select", serde_json::json!({"start": 0, "end": 96_000})).unwrap();
                }
                arm(&mut app, 1, true);
                app.run("transport.record", serde_json::json!({})).unwrap();
                app.handle_transport(0.0);
                entry(&mut app, 24_000, 0x90, 60);
                entry(&mut app, 24_000, 0x91, 62);
                entry(&mut app, 36_000, 0xB0, off);
                play_to(&mut app, 48_000);
                arm(&mut app, 0, true);
                app.handle_transport(0.0);
                let armed = app.engine.transport.position;
                entry(&mut app, 80_000, 0x81, 62);
                play_to(&mut app, 90_000);
                stop_pass(&mut app);
                assert_eq!(note_spans(&app, 0), [vec![(armed, 80_000)]], "CC {off}, looped: {looped}");
            }
        }
    }

    /// A key held while its track is taken out of record and put back in is not recorded from
    /// there: taking the track out of record ended its note, and the key sounds no more. With
    /// input monitoring on, the note went on sounding, and is recorded from there.
    #[test]
    fn a_key_held_through_a_record_disable_and_enable_is_recorded_from_there_only_if_it_sounded() {
        for monitored in [false, true] {
            let mut app = recording(&["A"]);
            let id = app.engine.session().tracks[0].id.0;
            app.run("mix.input_monitor", serde_json::json!({"tracks": [id], "value": monitored})).unwrap();
            arm(&mut app, 0, true);
            app.run("transport.record", serde_json::json!({})).unwrap();
            app.handle_transport(0.0);
            entry(&mut app, 24_000, 0x90, 60);
            play_to(&mut app, 48_000);
            let out = app.engine.transport.position;
            arm(&mut app, 0, false);
            app.handle_transport(0.0);
            play_to(&mut app, 60_000);
            arm(&mut app, 0, true);
            app.handle_transport(0.0);
            let again = app.engine.transport.position;
            entry(&mut app, 80_000, 0x80, 60);
            play_to(&mut app, 96_000);
            stop_pass(&mut app);
            let first = vec![(24_000, out)];
            let want = if monitored { vec![first, vec![(again, 80_000)]] } else { vec![first] };
            assert_eq!(note_spans(&app, 0), want, "monitored: {monitored}");
        }
    }

    /// In a loop pass too, a key held through a record disable and enable is recorded from there
    /// only when the track went on sounding it (input monitoring on), also when the loop went
    /// round in between.
    #[test]
    fn a_key_held_through_a_record_disable_and_enable_in_a_loop_pass_goes_by_whether_it_sounded() {
        for monitored in [false, true] {
            let mut app = recording(&["A"]);
            let id = app.engine.session().tracks[0].id.0;
            app.run("mix.input_monitor", serde_json::json!({"tracks": [id], "value": monitored})).unwrap();
            loop_pass(&mut app);
            entry(&mut app, 24_000, 0x90, 60);
            play_to(&mut app, 36_000);
            let out = app.engine.transport.position;
            arm(&mut app, 0, false);
            app.handle_transport(0.0);
            play_to(&mut app, 48_000);
            arm(&mut app, 0, true);
            let again = app.engine.transport.position;
            entry(&mut app, 60_000, 0x80, 60);
            play_to(&mut app, 90_000);
            stop_pass(&mut app);
            let want = if monitored { vec![(24_000, out), (again, 60_000)] } else { vec![(24_000, out)] };
            assert_eq!(note_spans(&app, 0), [want], "monitored: {monitored}");
        }
        // Pressed in the first round, taken out of record and put back in the next round before
        // anything else was played (the take has no mark of that round yet), released after.
        let mut app = recording(&["A"]);
        let id = app.engine.session().tracks[0].id.0;
        app.run("mix.input_monitor", serde_json::json!({"tracks": [id], "value": true})).unwrap();
        loop_pass(&mut app);
        entry(&mut app, 60_000, 0x90, 60);
        play_to(&mut app, 72_000);
        let out = app.engine.transport.position;
        arm(&mut app, 0, false);
        app.handle_transport(0.0);
        play_round_to(&mut app, 12_000);
        arm(&mut app, 0, true);
        let again = app.engine.transport.position;
        entry(&mut app, 96_000, soundcraft_playback::midi::RecordedMidi::WRAP, 0);
        entry(&mut app, 24_000, 0x80, 60);
        play_to(&mut app, 48_000);
        stop_pass(&mut app);
        assert_eq!(note_spans(&app, 0), [vec![(again, 24_000), (60_000, out)]]);
    }

    /// A track taken out of record and put back in before the next frame: the player never heard
    /// it out of record (it gets the session once a frame), so a key held through both commands
    /// went on sounding and is recorded on from there, as with input monitoring on.
    #[test]
    fn a_key_held_through_a_record_disable_and_enable_in_one_frame_is_recorded_on() {
        let mut app = recording(&["A"]);
        arm(&mut app, 0, true);
        app.run("transport.record", serde_json::json!({})).unwrap();
        app.handle_transport(0.0);
        entry(&mut app, 24_000, 0x90, 60);
        play_to(&mut app, 48_000);
        let out = app.engine.transport.position;
        arm(&mut app, 0, false);
        arm(&mut app, 0, true);
        app.handle_transport(0.0);
        entry(&mut app, 80_000, 0x80, 60);
        play_to(&mut app, 96_000);
        stop_pass(&mut app);
        assert_eq!(note_spans(&app, 0), [vec![(24_000, out)], vec![(out, 80_000)]]);
    }

    /// A key held into a track's take goes by the input the track listened to: a key on another
    /// channel did not sound through it before its input was changed to that channel, and is not
    /// recorded from where it was put in record, in the same frame as the change or later. A key
    /// the new input also takes went on sounding, and is.
    #[test]
    fn a_key_held_into_a_take_counts_only_if_the_tracks_input_then_took_it() {
        for (key, input, frame, sounded) in [
            (0x91, "MIDI:2:Keys", true, false),
            (0x91, "MIDI:2:Keys", false, false),
            (0x90, "MIDI:*:Keys", true, true),
            (0x90, "MIDI:*:Keys", false, true),
        ] {
            let mut app = recording(&["A", "B"]);
            let id = app.engine.session().tracks[0].id.0;
            app.run("track.input", serde_json::json!({"tracks": [id], "input": "MIDI:1:Keys"})).unwrap();
            app.run("mix.input_monitor", serde_json::json!({"tracks": [id], "value": true})).unwrap();
            arm(&mut app, 1, true);
            app.run("transport.record", serde_json::json!({})).unwrap();
            app.handle_transport(0.0);
            entry(&mut app, 24_000, key, 60);
            play_to(&mut app, 48_000);
            app.run("track.input", serde_json::json!({"tracks": [id], "input": input})).unwrap();
            if frame {
                app.handle_transport(0.0);
            }
            arm(&mut app, 0, true);
            let armed = app.engine.transport.position;
            app.handle_transport(0.0);
            entry(&mut app, 80_000, key & 0x0F | 0x80, 60);
            play_to(&mut app, 96_000);
            stop_pass(&mut app);
            let want = if sounded { vec![vec![(armed, 80_000)]] } else { Vec::new() };
            assert_eq!(note_spans(&app, 0), want, "key {key:#x}, input {input}, frame between: {frame}");
        }
    }

    /// A track put in record during a pass records from when it was put in, not from the next
    /// frame: a short note played right after it is part of the take.
    #[test]
    fn a_track_put_in_record_records_from_the_command_not_the_next_frame() {
        let mut app = recording(&["A", "B"]);
        arm(&mut app, 0, true);
        app.run("transport.record", serde_json::json!({})).unwrap();
        app.handle_transport(0.0);
        play_to(&mut app, 48_000);
        let armed = app.engine.transport.position;
        arm(&mut app, 1, true);
        entry(&mut app, armed + 100, 0x90, 60);
        entry(&mut app, armed + 300, 0x80, 60);
        play_to(&mut app, 96_000);
        stop_pass(&mut app);
        assert_eq!(note_spans(&app, 1), [vec![(armed + 100, armed + 300)]]);
    }

    /// A note that arrived before a track was taken out of or put in record, and that the audio
    /// engine wrote down only afterwards, was played before the change: the take that ends there
    /// has it, and one that starts there does not.
    #[test]
    fn a_note_written_down_after_a_change_goes_by_when_it_arrived() {
        for looped in [false, true] {
            let mut app = recording(&["A", "B"]);
            arm(&mut app, 0, true);
            if looped {
                app.run("options.loop_record", serde_json::json!({"value": true})).unwrap();
                app.run("edit.select", serde_json::json!({"start": 0, "end": 96_000})).unwrap();
            }
            app.run("transport.record", serde_json::json!({})).unwrap();
            app.handle_transport(0.0);
            play_to(&mut app, 48_000);
            let pressed = clock(&app);
            std::thread::sleep(std::time::Duration::from_millis(1));
            arm(&mut app, 0, false);
            arm(&mut app, 1, true);
            app.handle_transport(0.0);
            written(&mut app, 47_000, 0x90, 60, pressed);
            written(&mut app, 47_500, 0x80, 60, pressed);
            play_to(&mut app, 90_000);
            stop_pass(&mut app);
            assert_eq!(note_spans(&app, 0), [vec![(47_000, 47_500)]], "looped: {looped}");
            assert!(note_spans(&app, 1).is_empty(), "looped: {looped}: {:?}", note_spans(&app, 1));
        }
    }

    /// What arrived after a track was put in record is part of its take, though the audio engine
    /// stamps it with a position before the one the take starts at (it renders ahead of what is
    /// heard, and stamps an event with the position of its callback): a short note or a
    /// controller there is not left out as played before the take.
    #[test]
    fn a_short_note_stamped_before_the_start_of_a_take_that_began_just_before_it_is_kept() {
        let mut app = recording(&["A", "B"]);
        arm(&mut app, 0, true);
        app.run("transport.record", serde_json::json!({})).unwrap();
        app.handle_transport(0.0);
        play_to(&mut app, 48_000);
        let armed = app.engine.transport.position;
        arm(&mut app, 1, true);
        std::thread::sleep(std::time::Duration::from_millis(2));
        entry(&mut app, armed - 500, 0x90, 60);
        entry(&mut app, armed - 300, 0x80, 60);
        entry(&mut app, armed - 200, 0xB0, 64);
        play_to(&mut app, 96_000);
        stop_pass(&mut app);
        assert_eq!(note_spans(&app, 1).len(), 1, "{:?}", note_spans(&app, 1));
        let notes = &note_spans(&app, 1)[0];
        assert!(notes.len() == 1 && notes[0].0 >= armed && notes[0].0 <= armed + 1_000, "the note starts with the take: {notes:?}");
        let ctrls: usize = app.engine.session().tracks[1]
            .clips()
            .iter()
            .map(|c| match &c.content {
                soundcraft_model::ClipContent::Midi { sequence } => sequence.ctrls.len(),
                _ => 0,
            })
            .sum();
        assert_eq!(ctrls, 1, "the controller is kept");
    }

    /// A track put in record in the pre-roll of a punch pass, and a note played and released there
    /// (before the punch range): it was not played in the range, so the track gets no note and no
    /// clip. The entries stay where they were played, as pre-roll for the take builder.
    #[test]
    fn a_note_played_in_the_pre_roll_after_arming_a_track_is_not_recorded() {
        let mut app = recording(&["A", "B"]);
        arm(&mut app, 0, true);
        app.run("options.pre_post_roll", serde_json::json!({"value": true})).unwrap();
        app.run("options.pre_roll", serde_json::json!({"length": 48_000})).unwrap();
        app.run("edit.select", serde_json::json!({"start": 96_000, "end": 192_000})).unwrap();
        app.run("transport.record", serde_json::json!({})).unwrap();
        app.handle_transport(0.0);
        play_to(&mut app, 60_000);
        let armed = app.engine.transport.position;
        assert!(armed < 96_000, "still in the pre-roll: {armed}");
        arm(&mut app, 1, true);
        std::thread::sleep(std::time::Duration::from_millis(2));
        entry(&mut app, armed + 100, 0x90, 60);
        entry(&mut app, armed + 300, 0x80, 60);
        entry(&mut app, armed + 400, 0xB0, 64);
        play_to(&mut app, 150_000);
        stop_pass(&mut app);
        assert!(note_spans(&app, 1).is_empty(), "no clip for B: {:?}", note_spans(&app, 1));
    }

    /// An audio track keeps its record enable through the pass: the command refuses the change.
    #[test]
    fn an_audio_tracks_record_enable_does_not_change_during_a_pass() {
        let mut app = recording(&["A"]);
        app.run("track.new", serde_json::json!({"name": "Mic", "format": "mono"})).unwrap();
        arm(&mut app, 0, true);
        app.run("transport.record", serde_json::json!({})).unwrap();
        app.handle_transport(0.0);
        let mic = app.engine.session().tracks[1].id.0;
        assert!(app.run("mix.record_arm", serde_json::json!({"tracks": [mic], "value": true})).is_err());
        assert!(!app.engine.session().tracks[1].mixer.record_arm);
        assert!(app.ui.status.contains("while recording"), "{}", app.ui.status);
    }

    /// R on an audio track grouped with an instrument track changes that one during a pass, and
    /// the status line says why the clicked track stayed as it was, on each press.
    #[test]
    fn an_r_click_that_leaves_an_audio_track_as_it_was_says_why() {
        let mut app = recording(&["A"]);
        app.run("track.new", serde_json::json!({"name": "Mic", "format": "mono"})).unwrap();
        let (keys, mic) = (app.engine.session().tracks[0].id.0, app.engine.session().tracks[1].id.0);
        arm(&mut app, 0, true);
        app.run("track.group", serde_json::json!({"tracks": [keys, mic]})).unwrap();
        app.run("transport.record", serde_json::json!({})).unwrap();
        app.handle_transport(0.0);
        for armed in [false, true] {
            app.ui.status.clear();
            app.run("mix.record_arm", serde_json::json!({"track": mic})).unwrap();
            assert_eq!(app.engine.session().tracks[0].mixer.record_arm, armed);
            assert!(!app.engine.session().tracks[1].mixer.record_arm);
            assert!(app.ui.status.contains("while recording"), "{}", app.ui.status);
        }
    }
}
