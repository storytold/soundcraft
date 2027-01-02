use super::audio::{age_meters, feed_inserts, feed_meter, open_gates};
use super::plugins::failed_plugin_status;
use super::{Gesture, MainWindow, MeterDisplay, Range, Samples, SoundApp, TrackId, TransportRequest, json};
use crate::{PostRollTake, TakeEnd, TakeTail};
use soundcraft_engine::io::TakePlan;
use soundcraft_playback::record::Recorder;

/// How long Stop and Record wait for the autosave to write the plan of a take waiting to be placed.
const WAITING_TAKE_SAVE_LIMIT: std::time::Duration = std::time::Duration::from_secs(5);

/// How long reading the files for a record pass may take with what is played meanwhile still in the pass.
const SHORT_READ: std::time::Duration = std::time::Duration::from_millis(100);

/// What Stop's notice about a take it couldn't read back starts with, by where the take was recorded.
pub(super) fn take_unread(in_media: bool) -> &'static str {
    crate::localization::text(if in_media {
        "A take couldn't be read from its Media Folder."
    } else {
        "A take couldn't be read from the session's folder."
    })
}

/// What the notice says next, once the plan of the take is on disk.
pub(super) fn take_waits(in_media: bool) -> &'static str {
    crate::localization::text(if in_media {
        "It is waiting to be placed: reconnect the folder, then quit SoundCraft and open it again to recover the take."
    } else {
        "It is waiting to be placed: reconnect the drive it is on, then quit SoundCraft and open it again to recover the take."
    })
}

/// The status line in Record Ready.
pub(super) const RECORD_READY: &str = "Record Ready: press Play or Space to record. Record again or Stop cancels.";

/// Whether another automation-write pass is due: the transport moved at least
/// `step` since `last` in either direction. `last == i64::MIN` marks "never
/// written", so the first pass after (re)start is always due. Saturating
/// arithmetic keeps restarts and loop wraps overflow-free: the previous
/// `(pos - last).abs()` panicked in debug builds on the first playing frame,
/// when `last` is still `i64::MIN`.
pub(crate) fn automation_step_due(pos: Samples, last: Samples, step: Samples) -> bool {
    last == i64::MIN || pos.saturating_sub(last) >= step || last.saturating_sub(pos) >= step
}

/// Whether a punch take aligned by a measured device delay still waits for input after playback
/// ended: until the frames the punch range needs are captured, or a fixed deadline set the first
/// time it is asked (the remaining time plus two seconds) passes.
fn punch_tail_pending(plan: &soundcraft_engine::io::Recording, captured: u64, now: f64, deadline: &mut Option<f64>) -> bool {
    let Some(selection) = plan.punch.filter(|_| plan.pass.is_none() && plan.placement_offset > 0 && plan.rate > 0) else { return false };
    let required = u64::try_from(selection.end.saturating_sub(plan.origin())).unwrap_or(0);
    let remaining = required.saturating_sub(captured);
    remaining > 0 && now < *deadline.get_or_insert_with(|| now + remaining as f64 / f64::from(plan.rate) + 2.0)
}

/// The status line when Record during playback finds only audio tracks to punch in and no punch
/// mode is on (Normal, Loop or Destructive Record).
const PUNCH_RECORDING_OFF: &str =
    "Punch Recording is off: Record during playback does not punch in audio tracks. Turn on Options › Punch Recording, or record from a selection.";

/// The status line when Record during playback punches in the MIDI tracks only, because no punch
/// mode is on (Normal, Loop or Destructive Record).
const PUNCH_RECORDING_MIDI_ONLY: &str =
    "Punch Recording is off: only the MIDI tracks punch in. Turn on Options › Punch Recording to punch in audio tracks too.";

/// The clips of `s` that lie where `landings` are.
fn clips_in(s: &soundcraft_model::Session, landings: &[(TrackId, Range)]) -> Vec<soundcraft_model::ClipId> {
    landings
        .iter()
        .filter_map(|(track, landing)| Some((s.track(*track)?, landing)))
        .flat_map(|(track, landing)| track.clips().iter().filter(move |c| Range::new(c.start, c.end()).overlaps(landing)).map(|c| c.id))
        .collect()
}

/// From this many bytes on, the files of takes in Media Folders are finished off the UI thread.
/// Fewer are read in a moment.
pub(crate) const FINISH_IN_BACKGROUND: u64 = 32 << 20;

/// A record pass that ended, and what placing it needs of how the transport stood then.
struct EndedPass {
    plan: soundcraft_engine::io::Recording,
    takes: Vec<(TrackId, std::path::PathBuf)>,
    problem: Option<String>,
    midi_pass: Option<u64>,
    midi_confirmed: bool,
    midi_loop: Option<Range>,
    midi_punch: Option<Range>,
    midi_start: Samples,
    stopped_at: Samples,
    /// It got to its punch or loop range.
    reached: bool,
    /// The part kept of a pass in a line that a locate ended.
    cut_punch: Option<Range>,
    /// No Stop the user asked for ended it.
    unasked: bool,
    /// The record offset as the user set it then, for the status.
    offset_set: Samples,
    /// The input that delivered only exact zeros since it opened, and its rate.
    silent: Option<(String, u32)>,
    /// The input channels that delivered only exact zeros for the whole take.
    silent_inputs: Vec<usize>,
    /// The input channels each take recorded, of the `device_channels` there were.
    take_inputs: Vec<(TrackId, Vec<usize>)>,
    device_channels: usize,
    /// The audio device skipped while it recorded a take.
    skipped: bool,
    /// As [`TakeEnd::followed`](crate::TakeEnd::followed).
    followed: Option<((Range, Range), Range)>,
    /// What the pass does with a take over an edit-locked clip.
    over_edit_locked: soundcraft_engine::io::OverEditLocked,
}

/// A pass whose files a thread is finishing, and where it says it is done.
pub(crate) struct FinishingPass {
    ended: EndedPass,
    rx: std::sync::mpsc::Receiver<soundcraft_engine::io::PublishedTakes>,
    /// The file scope Stop ran in.
    roots: Option<Roots>,
    /// Why the recording ended, when that wasn't the user's Stop: said again once the take is placed.
    why: Option<WhyEnded>,
}

/// Why a recording ended, for [`FinishingPass`].
struct WhyEnded {
    cause: String,
    /// How to get the device back, when that is what went.
    reconnect: Option<String>,
    /// The status that said so.
    said: String,
}

type Roots = std::sync::Arc<soundcraft_engine::file_access::AutomationRoots>;

/// Runs `work` on a thread of its own, in the caller's file scope: where its result arrives, and
/// that scope. `None` when no thread can be started.
fn finish_in_background<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Option<(std::sync::mpsc::Receiver<T>, Option<Roots>)> {
    use soundcraft_engine::file_access;
    let (tx, rx) = std::sync::mpsc::channel();
    let roots = file_access::current();
    let scope = roots.clone();
    let run = move || {
        let _ = tx.send(file_access::confine(scope.as_ref(), work));
    };
    std::thread::Builder::new().name("finish-takes".into()).spawn(run).is_ok().then_some((rx, roots))
}

/// Hands the auditions among `reqs` to `push`, oldest first, and takes them out; the other
/// requests stay, in order. Stops at the first one `push` could not queue: the queue then flags
/// the loss and the audio thread releases every auditioned note, and a note sent after the
/// failure could get in after that release and never be released. The rest are dropped unsent.
/// False when one was dropped.
fn send_until_full(reqs: &mut Vec<TransportRequest>, mut push: impl FnMut(TrackId, Option<u8>, u8) -> bool) -> bool {
    let mut all = true;
    reqs.retain(|r| match *r {
        TransportRequest::Audition { track, note, velocity } => {
            all = all && push(track, note, velocity);
            false
        }
        _ => true,
    });
    all
}

/// The status of a loop recording that placed no audio clip. A take file that could not be read
/// or decoded is reported as such, with its error; only a take that was read and stopped before
/// the middle of its first pass is reported as discarded, as stopped before the loop start when
/// it stopped in the pre-roll (`in_pre_roll`). A stop nobody asked for (`unasked`) discards no
/// pass, so one that placed nothing after the loop start is reported as not placed, no more.
fn loop_take_not_placed(load_errors: &[String], in_pre_roll: bool, unasked: bool) -> String {
    match load_errors.first() {
        Some(err) => format!("{} ({err})", crate::localization::text("Loop take not placed: its recorded file could not be read")),
        None if in_pre_roll => crate::localization::text("Loop take discarded: recording stopped before the loop start").into(),
        None if unasked => crate::localization::text("Loop take not placed").into(),
        None => crate::localization::text("Loop take discarded: recording stopped before the middle of the first pass").into(),
    }
}

/// The status of a loop recording that placed its takes: how many (one per pass), how many MIDI
/// clips the same pass recorded, and what went wrong on the way, with the first error of each kind: a take file that could not be read (a
/// track's take is missing, or ends early), and a take that could not be written to a file of
/// its own (it is kept in memory until the session is saved).
fn loop_takes_placed(placed: &soundcraft_engine::io::PlacedRecording, midi_clips: usize) -> String {
    let mut status = if midi_clips == 0 {
        crate::localized_format!("Loop-recorded {} take(s)", placed.loop_takes)
    } else {
        crate::localized_format!("Loop-recorded {} take(s) and {} MIDI clip(s)", placed.loop_takes, midi_clips)
    };
    if let Some(err) = placed.load_errors.first() {
        let what = crate::localization::text("a recorded file could not be read, so a take is missing or ends early");
        status = format!("{status}; {what} ({err})");
    }
    if let Some(err) = placed.write_errors.first() {
        let what = crate::localization::text("a take could not be written to disk and is kept in memory until the session is saved");
        status = format!("{status}; {what} ({err})");
    }
    status
}

/// How the transport runs in a record pass started from stop ([`SoundApp::pass_from_stop`]).
struct PassFromStop {
    from: Samples,
    end: Option<Samples>,
    looped: Option<Range>,
    punch: Option<Range>,
}

/// The status line for a cancelled take (`looped`: of a loop record pass), and what went wrong with
/// it, if anything: the files `left` on disk and an autosave that still has its plan. In the
/// language in force.
fn cancelled_take_report(looped: bool, left: &[String], plan_cleared: bool) -> (String, Option<String>) {
    let mut status = if looped {
        crate::localization::text("Loop record cancelled: every take of the pass was discarded")
    } else {
        crate::localization::text("Record take cancelled: nothing was kept")
    }
    .to_string();
    let mut problems = Vec::new();
    if !left.is_empty() {
        problems.push(crate::localized_format!("could not delete {files}", files = left.join("; ")));
    }
    if !plan_cleared {
        problems.push(crate::localization::text("the autosave could not be updated, so the take may come back after a crash").into());
    }
    let problems = (!problems.is_empty()).then(|| problems.join("; "));
    if let Some(p) = &problems {
        status = format!("{status} ({p})");
    }
    (status, problems)
}

/// The status line when Half-Speed is refused in Record Ready, as the command's error shows it.
fn half_speed_refused() -> String {
    crate::localization::error_text(&soundcraft_engine::EngineError::Unsupported(soundcraft_engine::HALF_SPEED_RECORD_REFUSED.into()).to_string())
}

/// The status line while a file is listened to.
fn previewing(path: &std::path::Path) -> String {
    crate::localized_format!("Previewing {name}", name = crate::panels::workspace::file_name(path))
}

/// Whether a request ends a preview asked for before it. Not Record, which may not start.
fn ends_preview(r: &TransportRequest) -> bool {
    use TransportRequest as R;
    matches!(
        r,
        R::PreviewStop
            | R::Stop
            | R::Pause
            | R::Play
            | R::TogglePlay
            | R::PlayRange(_)
            | R::PlayFrom(_)
            | R::PlaySelection
            | R::AuditionRange(_)
            | R::HalfSpeed
            | R::ResetSession
    )
}

impl SoundApp {
    pub fn is_playing(&self) -> bool {
        self.engine.transport.playing
    }

    /// Why the last Record press did nothing, for a few seconds and while it still holds.
    pub(crate) fn record_hint(&self) -> Option<&'static str> {
        let (at, why) = self.record_hint?;
        let fresh = self.last_frame.unwrap_or_default() - at < 4.0;
        (fresh && !self.engine.session().tracks.iter().any(|t| t.mixer.record_arm)).then_some(why)
    }

    /// Current transport position (playhead while playing or paused, else where Play starts).
    /// A pause ends when the selection that is played changes: a click then moves the position with it.
    pub fn position(&self) -> Samples {
        self.engine.transport_position()
    }

    /// Move the edit insertion point to `at`, and the playhead with it while the edit and timeline selections are linked.
    /// The selected clips stay selected, as step entry goes on in them. A record pass goes on either way.
    pub(crate) fn move_insertion(&mut self, at: Samples) {
        let _ = if self.engine.session().edit.link_timeline_edit {
            self.run("transport.locate", json!({"at": at, "cue": true}))
        } else {
            self.run("edit.select", json!({"start": at, "keep_clips": true}))
        };
    }

    /// When the output cannot play (see [`Player::lost`]: its stream was lost, it stopped asking for
    /// audio, or the engine hit an internal error), say so and return true: Play and Record are
    /// refused until the device is reopened, instead of starting a transport whose playhead nothing
    /// advances.
    fn refuse_on_lost_output(&mut self, recording: bool) -> bool {
        let Some(p) = &self.player else { return false };
        if !p.lost() {
            return false;
        }
        let name = p.device_name.clone();
        self.refuse_lost_output(&name, recording);
        true
    }

    /// Say that Play or Record cannot start on the lost output `name`. A Play after a refused
    /// Record, with no Stop between, is refused as a record: a take is started with Record, then
    /// Play.
    pub(super) fn refuse_lost_output(&mut self, name: &str, recording: bool) {
        let recording = recording || self.lost_refusal.as_ref().is_some_and(|(_, record)| *record);
        let text = if recording {
            crate::localized_format!("Cannot record: “{name}” is not running. Use Reconnect audio device in Setup › Playback Engine.", name = name)
        } else {
            crate::localized_format!("Cannot play: “{name}” is not running. Use Reconnect audio device in Setup › Playback Engine.", name = name)
        };
        // What Stop said about a take it couldn't read back stays in front: this replaces the status.
        let text = self.with_shown_stop_note(self.after_take_notice(text));
        // Heard as well as seen: a screen reader user learns why nothing started.
        self.ui.say(text.clone());
        // Held against MIDI news, like what was said when the output stopped.
        self.audio_problem = Some((text.clone(), false));
        self.lost_refusal = Some((text, recording));
    }

    /// Stop takes back a Record refused on a lost output: a Play after it is a play.
    pub(super) fn drop_record_request(&mut self) {
        if let Some((_, record)) = &mut self.lost_refusal {
            *record = false;
        }
    }

    /// Once the output runs again, a refusal still shown is no longer true: it leaves the status
    /// line (a later message stays), and a refused Record is forgotten. What Stop said about a take
    /// it couldn't read back is still true, and stays.
    pub(super) fn settle_lost_refusal(&mut self) {
        if self.player.as_ref().is_some_and(soundcraft_playback::Player::lost) {
            return;
        }
        if let Some((text, _)) = self.lost_refusal.take()
            && let Some(note) = self.note_after(&text)
        {
            let notice = self.take_notice.as_deref().filter(|_| self.take_notice_shown()).unwrap_or_default();
            self.ui.status = format!("{notice} {note}").trim().to_string();
        }
    }

    /// [`Self::refuse_on_lost_output`] for a start of the transport: also ends the record pass
    /// `begin_recording` armed, which would otherwise stay armed.
    fn refuse_start(&mut self) {
        // A punch in its tail is placed first: later it would replace what is said here.
        self.settle_take_tail();
        let recording = self.engine.transport.recording;
        if recording {
            self.stop_play();
            // The pass took nothing in, so its own tail has nothing to wait for.
            self.end_take_tail();
        }
        // After that cleanup, which reports the recording: the Reconnect advice is what stays shown.
        let _ = self.refuse_on_lost_output(recording);
    }

    /// Notes that the record pass is at `at`: from the start of its punch or loop range on, it ran
    /// through that range (`punch_reached`).
    fn note_pass_at(&mut self, at: Samples) {
        if self.engine.transport.recording && self.punch.is_some_and(|p| at >= p.start) {
            self.punch_reached = true;
        }
    }

    /// Notes where the record pass is as the playhead is moved elsewhere: the audio engine may have
    /// got further than the position read back on the last frame.
    fn note_pass_leaving(&mut self) {
        if let Some(at) = self.player.as_ref().map(|p| p.position()) {
            self.note_pass_at(at);
        }
        self.note_pass_at(self.engine.transport.position);
    }

    /// Reads what plays at `from`, and at the start of the loop, from disk before playback starts there. It can take
    /// seconds with many files on a slow disk, so what was just changed, a mute for one, is heard before that.
    fn cue_disk(&mut self, from: Samples, looped: Option<Range>) {
        // A start on a lost output is refused ([`Self::start_cued`]): nothing is read for it.
        if self.player.as_ref().is_none_or(soundcraft_playback::Player::lost) {
            return;
        }
        // As in `logic`: with the new slots of an insert moved while auditioned and played in the same tick, and with
        // settings a plugin refuses taken back at once. The output can fail before the frame gets there.
        self.update_player_session();
        // One round for both places: a second call would replace the first one's cues.
        match looped {
            Some(l) => soundcraft_mix::cue_streams(self.engine.session(), &[from, l.start]),
            None => soundcraft_mix::cue_streams(self.engine.session(), &[from]),
        }
    }

    /// Whether a playback is running: the transport plays and the audio engine has not stopped on
    /// its own (a range played to its end) without the UI having noticed yet.
    pub(super) fn playback_running(&self) -> bool {
        self.engine.transport.playing && self.player.as_ref().is_none_or(|p| p.is_playing())
    }

    fn start_play(&mut self, from: Samples, end: Option<Samples>, looped: Option<Range>) {
        // A punch in its tail is placed first, so that its take is read too.
        self.settle_take_tail();
        self.finish_waiting_pass();
        self.cue_disk(from, looped);
        self.start_cued(from, end, looped);
    }

    /// [`Self::start_play`] after [`Self::cue_disk`] for the same place.
    #[track_caller]
    fn start_cued(&mut self, from: Samples, end: Option<Samples>, looped: Option<Range>) {
        // Record Ready holds only while stopped: any start ends it (a record pass has left it already).
        self.leave_record_ready();
        // A loss that cancelled it is no longer this transport's: a later loss gets its own message.
        self.record_ready_lost = None;
        // Before anything of a start: a refused one leaves the session's pass state alone.
        if self.player.as_ref().is_some_and(soundcraft_playback::Player::lost) {
            self.refuse_start();
            return;
        }
        self.auditioning = false;
        // A manual value entered while stopped is the static fader level. Once playback starts,
        // Read automation takes control again.
        self.stopped_volume_overrides.clear();
        self.stopped_send_overrides.clear();
        // Started over while playing (Play Edit, Half-Speed): the pass leaves the playhead's place
        // as at a locate.
        if self.engine.transport.playing {
            self.note_pass_leaving();
            self.leave_pass(self.engine.transport.position);
        }
        // Play Edit or Half-Speed Playback while recording start the pass again from elsewhere,
        // like a jump. A new record pass starts afresh (`plan_recording`).
        self.pass_moved |= self.engine.transport.recording;
        // The new pass's playback would be taken for the stopped punch's.
        self.settle_take_tail();
        // Started over: the post-roll is over, and its take stays.
        self.post_roll_take = None;
        // Again: the session may have changed since [`Self::cue_disk`] sent it.
        self.update_player_session();
        // Retrospective Record keeps the last playback only; a relocate while playing goes on with
        // it. A playback that ended on its own, not yet seen here, is over: this one is a new one.
        // (Should it end only after this check, the buffer sees its Stop mark ahead of this Play's.)
        let fresh = !self.playback_running() && !self.engine.transport.recording;
        self.collect_retro();
        if fresh {
            self.retro.begin(from, looped.filter(|l| soundcraft_playback::loops(*l)));
        }
        self.note_playback(true);
        let mut play = None;
        let started = if let Some(p) = &self.player {
            // Wait for Note: the playhead goes by the MIDI event that started the pass.
            play = match self.note_start {
                Some(at) => p.play_from_event(from, end, looped, at),
                None => p.play_numbered(from, end, looped),
            };
            if play.is_some() {
                self.midi_playhead.located();
            }
            play.is_some()
        } else {
            self.sim = Some((from, end, looped));
            true
        };
        // The output was lost since the check above.
        if !started {
            self.refuse_start();
            return;
        }
        if fresh {
            // What the audio engine took in before it applied this Play is not part of it.
            if play.is_some() && self.midi_inputs.is_some() {
                self.retro.filled_by_engine(play);
            }
        } else {
            // Nor of where the playback goes on: it was played where the playback was.
            self.retro.relocate_after(from, looped.filter(|l| soundcraft_playback::loops(*l)), play);
        }
        // Restarting during a record pass (Play Edit, Half-Speed Playback) moves the transport.
        // (The start of a pass comes here before it has a take plan.)
        if self.take_plan.is_some() {
            self.midi_take_located(from);
        }
        // The loop as the audio engine takes it: a range too short to loop is played once.
        self.play_loop = looped.filter(|l| soundcraft_playback::loops(*l));
        self.play_end = end;
        self.pass_ended = false;
        self.engine.transport.playing = true;
        self.engine.transport.paused = false;
        self.engine.transport.paused_selection = None;
        self.paused_play_range = None;
        // Playing is acting on what the status line said about the audio devices: MIDI news may replace it again.
        self.audio_problem = None;
        self.engine.transport.position = from;
        self.last_write_at = i64::MIN;
        self.write_start = from;
        // A fresh start resumes the playhead follow: clear a manual hold and
        // re-sync the follow tracker so the current view is not mistaken for
        // an outside move on the first frame.
        self.edit_layout.follow_hold = false;
        self.midi.resume_follow();
        self.edit_layout.last_scroll = self.engine.session().edit.zoom.scroll;
        self.edit_layout.last_follow_to = None;
        self.edit_layout.followed_spp = None;
        self.edit_layout.followed_behind = false;
    }

    /// Stop for a reason that is no transport request (playback ran to its end, the audio device
    /// went, a file action ended a recording). The player's Stop resets the instruments, so a note
    /// the editor shows as sounding is not heard any more: its key goes dark, as after a Stop
    /// request ([`crate::panels::midi_editor::audition_cancelled`]). A note-on still waiting among
    /// the transport requests goes out after the Stop, so that note stays held. A take this ends
    /// keeps every partial loop pass: only a Stop the user asks for discards a short first pass.
    pub(crate) fn stop_play_unasked(&mut self) {
        let cuts = self.audition_cuts();
        self.stop_play_as(true);
        if self.audition_cuts() != cuts {
            let waiting = std::mem::take(&mut self.engine.transport_requests);
            crate::panels::midi_editor::audition_cancelled(self, &waiting);
            self.engine.transport_requests = waiting;
        }
    }

    fn start_audition(&mut self, range: Range) {
        if !self.is_playing() && !self.engine.transport.recording {
            self.start_play(range.start, Some(range.end), None);
            // A start on a lost output is refused.
            self.auditioning = self.is_playing();
        }
    }

    pub(crate) fn stop_play(&mut self) {
        self.stop_play_as(false);
    }

    /// Stop, `unasked` when the user didn't ask for it ([`Self::stop_play_unasked`]).
    #[track_caller]
    fn stop_play_as(&mut self, unasked: bool) {
        // Pressed while stopped, Stop has no playback to follow: the position is where an earlier one ended.
        self.stop_transport(self.engine.transport.playing, unasked);
    }

    /// [`Self::stop_play`]. Whether the insertion went to where the transport stopped, which a selection made
    /// during a record pass keeps it from.
    #[track_caller]
    fn stop_play_following(&mut self) -> bool {
        self.stop_transport(self.engine.transport.playing, false)
    }

    /// Stop the transport. `played` is whether this ends playback, which Insertion Follows Playback then follows.
    /// `unasked`: no Stop the user asked for ends it ([`Self::stop_play_unasked`]).
    #[track_caller]
    fn stop_transport(&mut self, played: bool, unasked: bool) -> bool {
        // Record Ready holds only until the transport is stopped; a Stop pressed in it says so first.
        self.leave_record_ready();
        if let Some(p) = &self.player {
            // Half-speed is a separate command. Stop must not leave that rate for the next Play.
            // Stop first: a callback that renders at the speed put back has the Stop to read, and
            // publishes no stamp at that speed for the pass that is still playing.
            p.stop();
            p.set_speed(1.0);
        }
        // Stopped before the takes are placed: a long take then plays from its file, which the
        // engine opens only once the transport no longer runs.
        let was_playing = std::mem::replace(&mut self.engine.transport.playing, false);
        // An automation pass ends here, not on the next frame: a Play queued after this Stop
        // starts a new pass instead of carrying this one on. It ends before the take is placed, so
        // the take is the newest step and one Undo removes it. The record pass stops taking in
        // first, so what is heard or played while the automation pass ends is not in the take.
        let recording = self.engine.transport.recording;
        let midi_pass = if recording { self.end_capture() } else { None };
        self.write_automation();
        self.end_key_hold();
        if recording {
            self.finish_recording_as(midi_pass, unasked);
        } else {
            if was_playing {
                self.collect_retro();
                self.retro.end(self.engine.transport.position);
            }
            if self.take_tail.as_ref().is_some_and(|tail| tail.defer) {
                // A short post-roll can finish before the input tail has arrived.
                let _ = self.poll_take_tail();
            }
        }
        self.sim = None;
        self.play_loop = None;
        self.play_end = None;
        self.post_roll_take = None;
        self.engine.transport.paused = false;
        self.engine.transport.paused_selection = None;
        self.paused_play_range = None;
        self.engine.transport.recording = false;
        self.follow_stopped_position(played)
    }

    /// What Stop and Pause share once the transport has stopped at `transport.position`: the
    /// insertion follows it (Insertion Follows Playback), the view scrolls to it (After
    /// Playback scrolling), and the playhead follow resumes. Whether the insertion followed.
    fn follow_stopped_position(&mut self, played: bool) -> bool {
        let auditioning = std::mem::take(&mut self.auditioning);
        // Snapshot the session flags first: `session_mut` below needs a
        // mutable borrow, so no session borrow may span it.
        let (follow_insertion, after_playback, scroll) = {
            let s = self.engine.session();
            (played && s.edit.insertion_follows_playback, s.edit.scrolling == "after_playback", s.edit.zoom.scroll)
        };
        // A selection moved or made during the record pass is where the transport goes after it.
        let cued = std::mem::take(&mut self.selection_cued);
        let follows = follow_insertion && !cued && !auditioning;
        if follows {
            let at = self.engine.transport.position;
            let edit = &self.engine.session().edit;
            let covered = (edit.selection, edit.timeline_selection);
            if let Some(followed) = self.late_take_followed() {
                *followed = Some((covered, Range::point(at)));
            }
            self.engine.follow_playback(at);
        }
        self.edit_layout.stopped = after_playback.then_some((scroll, self.engine.transport.position));
        self.edit_layout.follow_hold = false;
        self.midi.resume_follow();
        follows
    }

    /// Pause, with `rest` asked for right after it: as Stop, but the transport keeps its playhead and the
    /// next Play continues from it, while the selection that is played stays as it is. Pausing while stopped
    /// does nothing.
    fn pause_before(&mut self, rest: &[TransportRequest]) {
        if !self.engine.transport.playing && !self.engine.transport.recording {
            return;
        }
        // Insertion Follows Playback is about to turn the selection into a point: keep the range
        // that was playing, so a resume still loops or ends where it did.
        let range = soundcraft_engine::playback_range(self.engine.session());
        // An open take is finished here, as Stop does.
        self.stop_before(rest);
        self.paused_play_range = Some(range);
        // Remember the selection as it stands now (Insertion Follows Playback may have moved
        // it): the pause lasts until the selection is changed.
        self.engine.transport.paused = true;
        self.engine.transport.paused_selection = Some(soundcraft_engine::playback_range(self.engine.session()));
    }

    /// Where a take that is placed after Stop, from its tail or once its files are finished, keeps the selections Stop
    /// moves ([`TakeEnd::followed`](crate::TakeEnd::followed)).
    fn late_take_followed(&mut self) -> Option<&mut Option<((Range, Range), Range)>> {
        match (&mut self.take_tail, &mut self.finishing) {
            (Some(tail), _) => Some(&mut tail.end.followed),
            (None, Some(finishing)) => Some(&mut finishing.ended.followed),
            (None, None) => None,
        }
    }

    /// Stop, with `rest` asked for right after it. A move among those set the insertion when its command ran, before
    /// this Stop, so the insertion ends where the last one went and not where the Stop was.
    fn stop_before(&mut self, rest: &[TransportRequest]) {
        let selection = soundcraft_engine::playback_range(self.engine.session());
        let linked = self.engine.session().edit.link_timeline_edit;
        let moved = rest.iter().enumerate().rev().find_map(|(i, q)| {
            let plays_range = matches!(rest.get(i + 1), Some(TransportRequest::PlayRange(_)));
            // Where it went, and whether the selection now is its own. A move alone sets an insertion point: a range
            // around that is the one from before, which the Stop takes away.
            let (at, own) = match *q {
                // Play Timeline is a move and its range. It leaves an unlinked edit selection alone.
                TransportRequest::Locate(_) if plays_range && !linked => return None,
                TransportRequest::Locate(at) => (at, plays_range),
                TransportRequest::Cue(at) => (at, selection.start == at),
                TransportRequest::Step(at) | TransportRequest::GoToEnd(at) => (at, false),
                TransportRequest::ReturnToZero => (0, false),
                _ => return None,
            };
            (selection.start == at || selection.contains(at)).then_some((at, own))
        });
        self.selection_cued |= moved.is_some_and(|(_, own)| own);
        if self.stop_play_following()
            && let Some((at, false)) = moved
        {
            if let Some((_, left)) = self.late_take_followed().and_then(Option::as_mut) {
                *left = Range::point(at);
            }
            self.engine.follow_playback(at);
        }
    }

    /// Goes to `at`. When that is the marker a command went to, it stays in view: a stop just before
    /// may have scrolled back to where playback was.
    fn locate_showing(&mut self, at: Samples, marker_shown: Option<Samples>) {
        self.locate(at);
        if marker_shown == Some(at) && !self.is_playing() {
            self.scroll_into_view(at, 0.25);
        }
    }

    /// Scrolls the timeline to show `at`, unless it is in view already. `lead` is how much of the
    /// view stays before it: 0.0 puts it at the left edge.
    pub(super) fn scroll_into_view(&mut self, at: Samples, lead: f64) {
        let at = at.max(0);
        let z = &self.engine.session().edit.zoom;
        let width = f64::from(self.edit_layout.timeline[2] - self.edit_layout.timeline[0]).max(0.0);
        let shown = width * z.samples_per_px.max(0.01);
        if at < z.scroll || at >= z.scroll.saturating_add(shown as Samples) {
            let to = at.saturating_sub((shown * lead) as Samples).max(0);
            let _ = self.engine.execute("view.scroll", &json!({ "to": to }));
        }
    }

    /// A take Stop couldn't read keeps its plan for recovery (`finish_recording`): a new pass
    /// would replace that plan, and with it where the take goes. Refused before anything starts
    /// (the recorder, MIDI, the transport, the autosave and the session stay as they are), and
    /// Record Ready is not entered either: the button would flash for a pass Play then refuses.
    fn refuse_while_a_take_waits(&mut self) -> bool {
        if self.take_plan.is_none() {
            return false;
        }
        // The refusal replaces the stop message in every case, so don't repeat it inside the retry's error.
        self.stopped_take = None;
        let in_media = self.take_plan.as_ref().is_some_and(|plan| plan.in_media_folder());
        let why = crate::localization::text(if in_media {
            "Cannot record: the last take couldn't be read from its Media Folder and is still waiting to be placed."
        } else {
            "Cannot record: the last take couldn't be read from the session's folder and is still waiting to be placed."
        });
        // Quitting only helps once the plan is on disk: a save that failed at Stop is tried again here.
        let how = match self.take_unsaved.then(|| self.save_waiting_take_plan()) {
            Some(Err(fix)) => fix,
            _ => crate::localization::text(if in_media {
                "Reconnect the folder, then quit SoundCraft and open it again to recover that take before recording another."
            } else {
                "Reconnect the drive it is on, then quit SoundCraft and open it again to recover that take before recording another."
            })
            .into(),
        };
        self.ui.status = format!("{why} {how}");
        true
    }

    /// Record Ready: the Record button was pressed with the transport stopped. The Record buttons
    /// flash and nothing moves; Play, Space or `transport.play` start the pass, Record again or
    /// Stop leave it without recording.
    pub fn record_ready(&self) -> bool {
        self.engine.transport.record_ready
    }

    /// The Record button from stop: arm the transport. With nothing record-enabled it shows why
    /// (#329's hint) instead, and a pass that Play would refuse now (a take still waiting to be
    /// placed, a lost output) is refused now, so the button never flashes for a pass that cannot
    /// start.
    fn enter_record_ready(&mut self) {
        if self.refuse_while_bouncing_or_opening() {
            return;
        }
        // A punch still in its tail keeps its plan until it is placed: placed first, as for a pass.
        self.settle_take_tail();
        self.finish_waiting_pass();
        if self.refuse_while_a_take_waits() || !self.record_enabled_or_hint() || self.refuse_on_lost_output(true) {
            return;
        }
        self.engine.transport.record_ready = true;
        // Wait for Note: the wait this arms needs an event of its own, not one an earlier,
        // cancelled wait noted (Stop and Record again can come in one frame).
        self.forget_waited_note();
        log::info!("Record Ready on");
        self.ui.status = crate::localization::text(RECORD_READY).into();
    }

    /// `transport.record` is refused while a bounce renders or a session is being read, before it gets here. The
    /// Record buttons (from stop or while playing), and Play in Record Ready, are refused here: the same words, and
    /// Record Ready stays as it is.
    fn refuse_while_bouncing_or_opening(&mut self) -> bool {
        let why = if crate::bounce::under_way(self) {
            crate::bounce::before_recording()
        } else if self.opening.busy() {
            crate::opening::wait_for_it()
        } else {
            return false;
        };
        self.ui.say(why.to_owned());
        true
    }

    /// Play in Record Ready: start the pass (into `asked`, or as Record would from here).
    fn start_ready_pass(&mut self, asked: Option<Range>) {
        if !self.refuse_while_bouncing_or_opening() {
            self.start_recording(asked);
        }
    }

    /// Leave Record Ready without recording: nothing is recorded and no undo step is made. Its
    /// status line message goes with it; a later message stays. The log names the caller, so an
    /// unexpected end can be traced.
    #[track_caller]
    pub(crate) fn leave_record_ready(&mut self) {
        self.record_ready_asked = None;
        if !std::mem::take(&mut self.engine.transport.record_ready) {
            return;
        }
        log::info!("Record Ready off ({})", std::panic::Location::caller());
        // Either message of Record Ready: with Wait for Note on and only audio tracks armed it says
        // that Wait for Note waits only for MIDI.
        let said = crate::localization::text;
        if [said(RECORD_READY), said(super::wait_note::AUDIO_ONLY)].contains(&self.ui.status.as_str()) || self.ui.status == half_speed_refused() {
            self.ui.status.clear();
        }
    }

    /// The session was replaced, which ended Record Ready (`Engine::replace_session`) without
    /// `leave_record_ready`: its status text goes too (a newer message stays), and the replaced
    /// document's loss does not join a loss of the new one.
    fn forget_record_ready(&mut self) {
        self.record_ready_lost = None;
        if self.ui.status == crate::localization::text(RECORD_READY) || self.ui.status == half_speed_refused() {
            self.ui.status.clear();
        }
    }

    /// Record Ready needs a record-enabled track: with the last one disarmed or deleted, the
    /// button stops flashing and the hint says why.
    fn end_record_ready_without_track(&mut self) {
        if self.record_ready() && !self.engine.session().tracks.iter().any(|t| t.mixer.record_arm) {
            self.leave_record_ready();
            self.record_enabled_or_hint();
        }
    }

    /// A gesture in Record Ready that does not record (Record again, Stop, Pause, Play Edit, Play
    /// Timeline): leave it and say so (`why` is the status line).
    #[track_caller]
    pub(crate) fn disarm_record_ready(&mut self, why: &'static str) {
        if self.record_ready() {
            self.leave_record_ready();
            self.ui.status = crate::localization::text(why).into();
        }
    }

    /// Whether a track is record-enabled; if not, says what to do (status line and the hint at
    /// the Record buttons).
    fn record_enabled_or_hint(&mut self) -> bool {
        if self.engine.session().tracks.iter().any(|t| t.mixer.record_arm) {
            return true;
        }
        let why = if self.engine.session().tracks.is_empty() {
            crate::localization::text("Nothing to record on yet: add a track with Track › New…, then click its R button.")
        } else {
            crate::localization::text("No track is record-enabled: click the R button on the track to record.")
        };
        self.ui.status = why.into();
        self.record_hint = Some((self.last_frame.unwrap_or_default(), why));
        false
    }

    /// A device the armed pass needs is gone (the output, or with `output` false the audio input
    /// of a pass that takes one in), as `cause` says, while in Record Ready or a moment after a
    /// loss cancelled it (the input and output of one device go a few milliseconds apart, in either
    /// order, with nothing started or reopened in between). Ends Record Ready and returns what the
    /// status line says instead of the loss alone: that Record Ready was cancelled, naming
    /// everything lost.
    pub(super) fn record_ready_cancelled(&mut self, output: bool, cause: &str, then: &str) -> Option<String> {
        let earlier = self.record_ready_lost.take().filter(|(at, _)| self.uptime - at < 2.0).map(|(_, lost)| lost);
        // A pass of MIDI and instrument tracks or busses alone needs no audio input.
        let needed = output || soundcraft_engine::io::take_inputs(self.engine.session(), 0).any(|(t, _)| super::audio::takes_audio_input(t));
        if !(self.record_ready() && needed) && earlier.is_none() {
            return None;
        }
        // An armed transport would promise a pass that cannot start.
        self.leave_record_ready();
        let lost = match earlier {
            Some(earlier) if earlier != cause => format!("{earlier}; {cause}"),
            _ => cause.to_owned(),
        };
        let said = crate::localized_format!("Record Ready cancelled: {cause}. {then}", cause = lost.trim_end_matches('.'), then = then);
        self.record_ready_lost = Some((self.uptime, lost));
        Some(said)
    }

    /// Start a record pass, into `asked` when the Record was asked with another selection than
    /// the one played now (a Return to Zero after it moved that), else [`soundcraft_engine::playback_range`].
    /// The one place a record pass starts: Play or Space in Record Ready, the record-now keys and
    /// `transport.record`, and Record while playing (punch in on the fly). It leaves Record Ready
    /// whether or not the pass can start; when it cannot, the transport stays stopped and the
    /// status line says why.
    #[track_caller]
    pub(crate) fn start_recording(&mut self, asked: Option<Range>) {
        // A Record that only armed the transport was asked with a selection of its own.
        let asked = asked.or(self.record_ready_start());
        self.leave_record_ready();
        // Placing a long take stops playback to open its stream. Decide whether this press
        // can punch in before that stop, and leave the pending take alone on a refusal.
        let resume = if self.pass_ended && self.take_tail.is_some() && self.is_playing() {
            if self.skips_audio_punch() && !(soundcraft_engine::io::records_midi(&self.engine) && self.midi_connected()) {
                self.ui.say(crate::localization::text(PUNCH_RECORDING_OFF).into());
                return;
            }
            Some((self.position(), self.play_end))
        } else {
            None
        };
        // The input cannot arm the next takes while it still takes in the last punch's tail.
        self.settle_take_tail();
        self.finish_waiting_pass();
        if self.refuse_while_a_take_waits() || !self.record_enabled_or_hint() {
            return;
        }
        // Before arming anything: a pass on a lost output would never advance.
        if self.refuse_on_lost_output(true) {
            return;
        }
        // Resume at the playhead for an allowed punch, keeping the end of the post-roll.
        if let Some((from, end)) = resume
            && !self.is_playing()
        {
            self.start_play(from, end, None);
            if !self.is_playing() {
                return;
            }
        }
        // A pass records audio, MIDI or both: it needs one of them ready. The audio input is
        // only opened for the tracks `plan_takes` records: an inactive track (its record button is
        // disabled) or a basic folder records no audio, so it must not make the pass an audio one.
        let audio_tracks = soundcraft_engine::io::records_audio(&self.engine);
        // One that would record its own output can't be recorded. It is named, and the others are.
        let refused: Vec<String> =
            soundcraft_engine::io::refused_takes(self.engine.session()).iter().map(|why| crate::localization::error_text(why)).collect();
        let midi_tracks = soundcraft_engine::io::records_midi(&self.engine);
        let midi_ready = midi_tracks && self.midi_connected();
        // While playing, audio punches in only in the punch modes, while MIDI punches in during
        // playback in any mode.
        let skipped_audio = self.skips_audio_punch();
        if skipped_audio && !midi_ready {
            self.ui.say(crate::localization::text(PUNCH_RECORDING_OFF).into());
            return;
        }
        let audio_tracks = audio_tracks && !skipped_audio;
        if midi_tracks && self.midi_pass_pending() {
            self.ui.status = crate::localization::text(
                "Cannot record: the audio engine has not finished the previous record pass yet (is the audio device running?)",
            )
            .into();
            return;
        }
        let from_input =
            audio_tracks && soundcraft_engine::io::take_inputs(self.engine.session(), 0).any(|(t, _)| super::audio::takes_audio_input(t));
        if from_input && self.player.as_ref().is_some_and(soundcraft_playback::Player::output_pending) {
            // The input would be opened here, on the UI thread, through the audio system the
            // output is still waiting on (#2222).
            self.ui.say(crate::localization::text("Cannot record: the audio output device has not answered yet.").into());
            // This says that the device has not answered: the notice of it would only take this one's place.
            self.output_wait_said = true;
            return;
        }
        // From stop the MIDI take begins here: opening the input and making the take files can take
        // a while, and what is played meanwhile belongs to the pass.
        let already_playing = self.is_playing();
        if !already_playing {
            let from = self.pass_from_stop(asked).from;
            self.begin_midi_take(Some(from));
        }
        if from_input {
            self.ensure_input();
            // The input can be open since long before this take (input monitoring).
            self.say_fallback_input();
        }
        let takes = if audio_tracks {
            // A loop pass that Wait for Note starts is armed after the playhead left the loop
            // start: its takes open with silence for that delay (`place_audio_after`).
            let lead_later = self.note_start.is_some() && !self.is_playing() && self.pass_from_stop(asked).looped.is_some();
            // An audio track is record-enabled: its audio has to be recordable. A pass that would
            // quietly record only the MIDI tracks is refused, with the reason.
            match self.arm_recorder(asked, lead_later) {
                Ok(takes) => takes,
                Err(err) => {
                    self.cancel_midi_take();
                    self.ui.say(crate::localized_format!("Cannot record: {err}", err = err));
                    // For want of an input: said until one opens (`input_back`).
                    if self.recorder.is_none() {
                        self.input_problem = Some(self.ui.status.clone());
                    }
                    return;
                }
            }
        } else if midi_ready {
            // MIDI alone makes a pass.
            self.read_for_recording(asked);
            Vec::new()
        } else if !refused.is_empty() {
            self.cancel_midi_take();
            self.ui.say(crate::localized_format!("Cannot record: {err}", err = refused.join(". ")));
            return;
        } else if !midi_tracks {
            // Everything record-enabled records neither: a connected MIDI device wouldn't help.
            self.ui.status = crate::localization::text(
                "Cannot record: no record-enabled track can take audio or MIDI (an inactive track or a Basic Folder records nothing)",
            )
            .into();
            return;
        } else {
            self.cancel_midi_take();
            self.ui.status =
                crate::localization::text("Cannot record: no MIDI input device is connected (Setup > Playback Engine lists them)").into();
            return;
        };
        if !refused.is_empty() {
            let why = refused.join(". ");
            // Keep the warning about the replacement input alongside the tracks left out.
            if from_input && self.recorder.as_ref().is_some_and(|r| r.fell_back) {
                self.ui.say(format!("{} {why}", self.ui.status));
            } else {
                self.ui.say(why);
            }
        }
        // What was said about the tracks left out stays on the status line beside the MIDI-only message.
        let refused_said = if refused.is_empty() { None } else { Some(self.ui.status.clone()) };
        if already_playing {
            self.begin_midi_take(None);
        }
        self.begin_recording(takes, asked);
        if skipped_audio {
            // The pass records MIDI only: the audio tracks were not punched in.
            let midi_only = crate::localization::text(PUNCH_RECORDING_MIDI_ONLY);
            self.ui.say(match refused_said {
                Some(said) => format!("{said} {midi_only}"),
                None => midi_only.into(),
            });
        }
    }

    /// Whether a Record now leaves the record-enabled audio tracks out: audio punches in on the
    /// fly only in the punch modes, QuickPunch (Options › Punch Recording), TrackPunch and
    /// DestructivePunch. In Normal, Loop and Destructive Record an audio punch is a record range
    /// set before recording.
    fn skips_audio_punch(&self) -> bool {
        self.is_playing()
            && soundcraft_engine::io::records_audio(&self.engine)
            && !soundcraft_engine::cmd::punches_audio_on_the_fly(&self.engine.session().edit)
    }

    /// Read what plays where a record pass from stop starts. A take is placed where the transport
    /// starts, so the input is armed right after this and not before; a pass that is refused reads nothing.
    /// After a read longer than [`SHORT_READ`] the MIDI take begins again: what was played while the files
    /// were read would all go to the start of the take.
    fn read_for_recording(&mut self, asked: Option<Range>) {
        if !self.is_playing() {
            let pass = self.pass_from_stop(asked);
            let began = web_time::Instant::now();
            self.cue_disk(pass.from, pass.looped);
            if began.elapsed() > SHORT_READ {
                // The new start goes in before the queue is emptied, or a callback in between could still
                // write what was played during the read into the take.
                if let Some(m) = &self.midi_inputs {
                    m.feed().begin_pass_from(pass.from);
                }
                self.begin_midi_take(Some(pass.from));
            }
        }
    }

    /// Start the record pass that captures `takes` (none for a MIDI-only pass): punch in at the
    /// playhead while playing, or play from the pre-roll into the selection (looped when loop
    /// recording). `asked` is the selection the Record was asked with, when that is no longer the one played.
    /// Its MIDI take was begun ([`Self::begin_midi_take`]).
    pub(super) fn begin_recording(&mut self, takes: Vec<soundcraft_engine::io::Take>, asked: Option<Range>) {
        self.lost_shown = 0;
        self.pass_dropouts = self.player.as_ref().map_or(0, soundcraft_playback::Player::dropouts);
        self.punch_reached = false;
        // Cancel Take is this pass's from here on.
        self.post_roll_take = None;
        // Punch in on the fly at the current playhead.
        let punched_in = self.is_playing().then(|| self.position());
        // No take while the audio tracks are left out: the pass records MIDI only.
        let skipped_audio = takes.is_empty() && self.skips_audio_punch();
        if let Some(p) = &self.player {
            if !self.bus_recorders.is_empty() {
                p.record_busses(&self.bus_recorders, punched_in.or_else(|| self.bus_start(asked)));
            }
            // A pass whose audio tracks were not punched in records MIDI only: the armed audio
            // tracks keep playing their clips instead of switching to their input.
            if skipped_audio { p.set_recording_midi_only() } else { p.set_recording(true) }
        }
        // A new pass: what Record Safe left recording in an earlier one no longer records.
        self.engine.begin_record_pass();
        self.auditioning = false;
        // A pass started: an audio device problem said before it no longer holds the status line,
        // so a MIDI device lost during this pass is said.
        self.audio_problem = None;
        // Nor does the message of an earlier stopped take hold the line while a new pass records.
        self.stopped_take = None;
        self.record_selection = Some(soundcraft_engine::playback_range(self.engine.session()));
        // A selection kept from an earlier pass that was punched out on the fly is not this one's.
        self.selection_cued = false;
        self.record_heard_lag = 0;
        if let Some(at) = punched_in {
            // The player hears it one output latency later: MIDI played from the press on is heard
            // from that much before it.
            self.record_start = at;
            let rate = self.engine.session().sample_rate.hz();
            self.record_heard_lag = self.player.as_ref().map_or(0, |p| p.heard_lag(rate));
            self.punch = None;
            self.plan_recording(takes, None);
            return;
        }
        let PassFromStop { from, end, looped, punch } = self.pass_from_stop(asked);
        self.record_start = from;
        self.punch = punch;
        // Armed tracks play their clips through the pre- and post-roll; every round of a loop
        // after the pre-roll is inside it.
        if let Some(p) = &self.player {
            p.set_recording_punch(punch, self.taking_midi());
        }
        // The plan goes in first: a start refused on a lost output stops the pass, and
        // `finish_recording` then consumes the plan instead of it outliving the pass.
        self.plan_recording(takes, looped.map(|l| l.len()));
        // Only a pass that armed the input has stamps and a frame count of its own: in a MIDI-only
        // or bus-only pass, the recorder still holds those of an earlier take.
        let records_input = self.take_plan.as_ref().is_some_and(|p| p.takes.iter().any(|t| !t.bus));
        self.record_alignment_pending = records_input && self.recorder_on_output_clock();
        self.start_cued(from, end, looped);
        // The start of the pass is no jump within it, for the punch range a Stop inside it ends.
        self.pass_moved = false;
    }

    /// Where the bus takes of a pass from stop start, when not where its Play does: a loop pass
    /// that a note starts (Wait for Note) plays from past the loop start, by the time since the
    /// note, and its bus takes start at the loop start all the same, with silence until the
    /// playhead got there, as its input takes do ([`Recorder::lead`]). A pass in a line starts
    /// its takes where the playhead does (`settle_note_lead` moves the plan there).
    fn bus_start(&self, asked: Option<Range>) -> Option<Samples> {
        self.note_start?;
        let pass = self.pass_from_stop(asked);
        pass.looped.map(|_| pass.from)
    }

    /// Where a record pass that starts the transport plays. Loop recording needs a selection the
    /// transport will loop: one too short for that is recorded as a punch, like any other
    /// selection. Pre-roll plays once, before the first pass, and the passes start at the
    /// selection. A punch is trimmed back to its range afterwards. From an insertion point the
    /// pre-roll only plays too: the pass is a punch from the insertion point with no end, which
    /// a Stop, a punch-out or a locate ends. `asked` is the selection the Record was asked with,
    /// when that is no longer the one played. A pass that a note starts (Wait for Note) has no
    /// pre-roll.
    fn pass_from_stop(&self, asked: Option<Range>) -> PassFromStop {
        let e = &self.engine.session().edit;
        let sel = asked.unwrap_or_else(|| soundcraft_engine::playback_range(self.engine.session()));
        let (pre, post) = if e.pre_post_roll { (e.pre_roll, e.post_roll) } else { (0, 0) };
        let pre = if self.note_start.is_some() { 0 } else { pre };
        // With no range to punch into, a paused transport records from the playhead it shows, not
        // from the insertion it paused away from.
        let base = if asked.is_none() && self.engine.is_paused() && sel.is_empty() { self.engine.transport.position } else { sel.start };
        let from = (base - pre).max(0);
        let range = (!sel.is_empty()).then_some(sel);
        let looped = range.filter(|sel| e.loop_record && soundcraft_playback::loops(*sel));
        let end = range.filter(|_| looped.is_none()).map(|sel| sel.end + post);
        let punch = range.or_else(|| (from < base).then(|| Range::new(base, Samples::MAX)));
        PassFromStop { from, end, looped, punch }
    }

    /// Remember where the armed `takes` go (split into passes of `pass` when loop recording) and
    /// autosave that plan with the session. Its placement offset is the record offset alone until
    /// the take ends and the device timing is known, so a take recovered after a crash is placed
    /// by the record offset too.
    fn plan_recording(&mut self, takes: Vec<soundcraft_engine::io::Take>, pass: Option<Samples>) {
        // The rate of the input's takes: a bus is recorded at the session's.
        let rate = self.recorder.as_ref().map_or(self.engine.session().sample_rate.hz(), |r| r.take_rate());
        let new_playlists = self.ui.loop_record_new_playlists;
        let record_offset = self.take_record_offset();
        let placement_offset = Samples::default().saturating_sub(record_offset);
        self.pass_moved = false;
        self.pass_ended = false;
        self.record_alignment_pending = false;
        self.punch_tail_deadline = None;
        self.take_plan = Some(soundcraft_engine::io::Recording {
            start: self.record_start,
            pass,
            punch: self.punch,
            placement_offset,
            record_offset,
            rate,
            takes,
            new_playlists,
            placed: Vec::new(),
        });
        self.take_plan_stopped = false;
        if let Some(root) = self.autosave_dir.clone() {
            self.queue_autosave(root);
        }
        self.autosave_midi_take(pass);
    }

    /// Once playback ends, a punch aligned by the output clock's measure waits for the remaining
    /// capture, with a fixed deadline.
    fn waiting_for_punch_tail(&mut self, now: f64) -> bool {
        let (Some(plan), Some(recorder)) = (&self.take_plan, &self.recorder) else { return false };
        self.record_alignment_pending && punch_tail_pending(plan, recorder.captured_frames(), now, &mut self.punch_tail_deadline)
    }

    /// While a pass records, its plan follows the record offset and each take's input offset,
    /// which place the take as they are at the punch-out, and is autosaved again: a take recovered
    /// after a crash is placed by the same offsets as on finishing. It follows once more at the
    /// punch-out, for an offset changed on that frame; a take in its punch tail keeps the offsets
    /// of its punch-out.
    pub(crate) fn follow_record_offset(&mut self) {
        let record_offset = self.take_record_offset();
        let offset = self.output_clock_offset().unwrap_or_default().saturating_sub(record_offset);
        let recording = self.engine.transport.recording;
        let inputs: Vec<Samples> = self.take_inputs.iter().map(|inputs| self.placed_input_offset(inputs)).collect();
        let Some(plan) = self.take_plan.as_mut().filter(|_| recording) else { return };
        let mut changed = plan.placement_offset != offset;
        plan.placement_offset = offset;
        plan.record_offset = record_offset;
        if plan.takes.len() == inputs.len() {
            for (take, input_offset) in plan.takes.iter_mut().zip(inputs) {
                changed |= take.input_offset != input_offset;
                take.input_offset = input_offset;
            }
        }
        if changed && let Some(root) = self.autosave_dir.clone() {
            self.queue_autosave(root);
        }
    }

    /// Arm the input for the record-enabled tracks, and a recorder for each take of a bus. The takes
    /// go into the Media Folder set to record into when there is one (refused while it isn't
    /// connected); otherwise a session never saved records into its autosave folder. Returns the
    /// takes it records. With `lead_later`, the input's takes open with the silence the recorder
    /// is given once the pass has started ([`Recorder::lead`]); a bus is on the session clock and
    /// starts where the pass does ([`Self::bus_start`]).
    fn arm_recorder(&mut self, asked: Option<Range>, lead_later: bool) -> Result<Vec<soundcraft_engine::io::Take>, String> {
        #[cfg(test)]
        if let Some(arm) = self.arm_in_test.take() {
            return arm();
        }
        let media_folder = soundcraft_engine::io::record_folder(&self.engine).map_err(|e| e.to_string())?;
        // It is connected now: its drive is known from here on, also for a folder that was set up
        // while its drive was away.
        #[cfg(any(unix, windows))]
        if let Some(folder) = &media_folder {
            self.engine.media_catalog.remember_drive(folder);
            if self.ui.media_catalog != self.engine.media_catalog {
                self.ui.media_catalog = self.engine.media_catalog.clone();
                // Saved this frame: recovering the take after a crash needs to know its drive.
                self.recent_changed = true;
            }
        }
        // What each take records has to be there. Refused before a folder is made for the takes.
        let channels = self.recorder.as_ref().map_or(0, |r| r.channels);
        for (_, from) in soundcraft_engine::io::take_inputs(self.engine.session(), channels) {
            match from {
                TakePlan::Input(_) if self.recorder.is_none() => return Err(crate::localization::text("no audio input device").into()),
                // The player makes the busses and the instruments' outputs.
                TakePlan::Bus(..) if self.player.is_none() => return Err(crate::localization::text("no audio output device").into()),
                // The browser has no folder for its file.
                TakePlan::Bus(..) if cfg!(target_arch = "wasm32") => {
                    return Err(crate::localization::text("recording a bus needs the desktop app").into());
                }
                _ => {}
            }
        }
        // Takes recorded into a Media Folder don't need a folder for a session never saved, so
        // without an autosave folder no temporary one is made for them.
        let unsaved_dir = if media_folder.is_some() && self.autosave_dir.is_none() { std::path::PathBuf::new() } else { self.unsaved_media_dir()? };
        // Punched in while playing at half speed, the timeline runs slower than the input.
        let speed = if self.is_playing() { self.player.as_ref().map_or(1.0, |p| p.speed()) } else { 1.0 };
        // A replacement input is not what the tracks' input routes were set for: a track on a channel
        // it does not have would record another one, wrapped into its range, and the take could not be
        // put right afterwards. (On an input the user chose, or the default, `plan_takes` refuses it below.)
        if let Some(r) = self.recorder.as_ref().filter(|r| r.fell_back)
            && let Some((track, needed)) = soundcraft_engine::io::track_beyond_input(&self.engine, r.channels)
        {
            return Err(crate::localized_format!(
                "the replacement input “{name}” has too few channels for the track “{track}”: it needs {needed}",
                name = r.device_name,
                track = track,
                needed = needed
            ));
        }
        if let Some(r) = &mut self.recorder {
            r.set_speed(speed);
        }
        let device = self.recorder.as_ref().map_or("", |r| &r.device_name);
        let mut plan = soundcraft_engine::io::plan_takes(&self.engine, &unsaved_dir, channels).map_err(|e| match e {
            soundcraft_engine::EngineError::MissingInput(m) => super::audio::missing_input_text(&m, device),
            e => e.to_string(),
        })?;
        if plan.is_empty() {
            return Err(crate::localization::text("no audio track is record-enabled").into());
        }
        // The takes are unsaved work: on Unix the folder they go into is owner-only, like the
        // autosaves, before the recorder makes anything in it (other systems get the folder's
        // inherited access: no ACLs are set, so the temporary folder's own per-user access applies).
        if let Some(folder) = &media_folder {
            for (_, _, path) in &mut plan {
                *path = soundcraft_engine::io::take_into(folder, path);
            }
        } else if self.engine.path.is_none() {
            for dir in plan.iter().filter_map(|(_, _, path)| path.parent()) {
                soundcraft_engine::autosave::create_folder(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            }
        }
        let takes = plan
            .iter()
            .map(|(track, from, path)| soundcraft_engine::io::Take {
                track: *track,
                path: path.clone(),
                channels: from.channels(),
                bus: matches!(from, TakePlan::Bus(..)),
                input_offset: if let TakePlan::Input(channels) = from { self.placed_input_offset(channels) } else { 0 },
            })
            .collect();
        let session_rate = self.engine.session().sample_rate.hz();
        // Each take file holds no more than the session can read back; a longer take goes on in the next.
        let files = |rate| soundcraft_playback::record::TakeFiles {
            create_parent: media_folder.is_none(),
            samples: soundcraft_engine::io::take_file_samples(rate, session_rate),
            part: soundcraft_engine::io::take_part,
            header: soundcraft_engine::io::take_header,
        };
        self.read_for_recording(asked);
        let (mut inputs, mut busses) = (Vec::new(), Vec::new());
        // The hardware inputs of each take, in the order of `takes`: a bus has none.
        let take_inputs = plan.iter().map(|(_, from, _)| if let TakePlan::Input(channels) = from { channels.clone() } else { Vec::new() }).collect();
        for (track, from, path) in plan {
            match from {
                TakePlan::Input(channels) => inputs.push((track, channels, path)),
                TakePlan::Bus(bus, format) => {
                    let mut take = Recorder::of_bus(bus, format, session_rate);
                    take.arm(vec![(track, (0..take.channels).collect(), path)], files(session_rate))?;
                    busses.push(take);
                }
            }
        }
        if let Some(r) = self.recorder.as_mut().filter(|_| !inputs.is_empty()) {
            r.follow(self.player.as_ref().and_then(|p| p.output_clock(r)));
            r.arm_with_lead(inputs, files(r.take_rate()), lead_later)?;
            self.signal.new_take();
        }
        self.bus_recorders = busses;
        self.take_inputs = take_inputs;
        Ok(takes)
    }

    /// The folder a session never saved keeps its media in (its takes, and imports converted to
    /// files): its folder in the autosave folder. Without a settings folder that goes under the
    /// temporary folder, in a folder of this run's own that nobody else could have made first. A
    /// saved session keeps its media beside its file and never uses this folder.
    pub(crate) fn unsaved_media_dir(&mut self) -> Result<std::path::PathBuf, String> {
        let name = soundcraft_engine::io::sanitize_name(&self.engine.session().name);
        match &self.autosave_dir {
            Some(d) => Ok(d.join(name)),
            None if self.engine.path.is_some() => Ok(std::path::PathBuf::new()),
            None => self.fallback_take_dir(),
        }
    }

    /// The folder for the takes of a session never saved when there is no autosave folder, made on
    /// first use: exclusively and under a name nobody can guess, so another account cannot have
    /// made it first, with open permissions or as a link.
    fn fallback_take_dir(&mut self) -> Result<std::path::PathBuf, String> {
        if let Some(dir) = &self.fallback_take_dir {
            return Ok(dir.clone());
        }
        let dir = soundcraft_engine::autosave::create_unique_folder(&std::env::temp_dir(), "SoundCraft")
            .map_err(|e| format!("temporary take folder: {e}"))?;
        self.fallback_take_dir = Some(dir.clone());
        Ok(dir)
    }

    /// Session samples the take's first sample precedes `start` by: from when the input captured
    /// it to when the output played the sample at `start`, both as the devices report them, less
    /// `record_offset`. Without both moments (no device), without both reported latencies, or
    /// with an implausible difference of a second or more, only the main mix's delay
    /// compensation and `record_offset` apply: the mix delays what is heard by the compensation
    /// whatever the driver reports, so a take recorded with it on still lands where it was
    /// played, as far as the record offset makes up the devices' share. The
    /// output's latency is the one the stamp of `start` included, and the input's the one the
    /// take's first sample was latched with: one a stream reported only after does not time it,
    /// and one lost since (the device went away during the take) does not stop it timing the
    /// take. When
    /// `start` was heard is the moment latched as the record pass began, which neither a PlayFrom
    /// while recording (a new pass from another position) nor a Locate moves. In `looped`
    /// playback the sample at `start` is heard once a round: the round the take began in counts.
    /// Only when nothing was latched (no output stamp yet) is it projected from the latest output,
    /// in a loop to the round nearest the capture, which is right while the take's offset is
    /// under half a round.
    fn placement_offset(&self, start: Samples, looped: Option<Range>, record_offset: Samples) -> Samples {
        self.placement_offset_logged(start, looped, record_offset, true)
    }

    /// Whether a take started from stop can be placed by the ASIO output's callback clock it shares
    /// with the recorder: the recorder and the output run at the session's rate, at normal speed.
    fn recorder_on_output_clock(&self) -> bool {
        let rate = self.engine.session().sample_rate.hz();
        self.recorder.as_ref().is_some_and(|r| r.on_output_clock() && r.sample_rate == rate && r.take_rate() == rate)
            && self.player.as_ref().is_some_and(|p| p.device_rate == rate)
    }

    /// Session samples the take's first sample precedes the record start by, as measured on the ASIO
    /// output's callback clock the input shares (see [`Recorder::placement_offset`]), plus the main mix's
    /// delay compensation, which that clock does not see; `None` for a take that isn't on it, or before
    /// both its first captured and first played block are known. It stands in for the timing of the
    /// devices' reported moments; the record offset still applies.
    fn output_clock_offset(&self) -> Option<Samples> {
        if !self.record_alignment_pending {
            return None;
        }
        let measured = self.recorder.as_ref()?.placement_offset()?;
        let rate = self.engine.session().sample_rate.as_f64();
        let compensation = self.player.as_ref().map_or(0, |p| p.take_start_compensation(self.record_start, rate));
        Some(measured.saturating_add(compensation))
    }

    /// How fast the timeline ran while the take was recorded: 0.5 at half speed.
    fn take_speed(&self) -> f64 {
        self.recorder.as_ref().map_or(1.0, |r| f64::from(r.speed()))
    }

    /// The record offset as the take is placed by it. It stands for a time, in session samples at
    /// normal speed: at half speed the timeline moves half as far in it.
    fn take_record_offset(&self) -> Samples {
        soundcraft_time::to_samples(self.ui.record_offset as f64 * self.take_speed())
    }

    /// The input offset of a take that records `inputs`, as the take is placed by it: like the
    /// record offset ([`Self::take_record_offset`]), it stands for a time.
    fn placed_input_offset(&self, inputs: &[usize]) -> Samples {
        soundcraft_time::to_samples(take_input_offset(&self.ui.input_offsets, inputs) as f64 * self.take_speed())
    }

    /// [`Self::placement_offset`], saying in the log why the device timing was not used only with
    /// `log`.
    fn placement_offset_logged(&self, start: Samples, looped: Option<Range>, record_offset: Samples, log: bool) -> Samples {
        // A take on the output's callback clock is placed by it, not by the devices' reported moments.
        if let Some(offset) = self.output_clock_offset() {
            return offset.saturating_sub(record_offset);
        }
        let rate = self.engine.session().sample_rate.as_f64();
        let captured = self.recorder.as_ref().and_then(|r| r.first_capture());
        let player = self.player.as_ref();
        let looped = looped.filter(|l| (l.start..=l.end).contains(&start));
        let input_latency = self.recorder.as_ref().and_then(|r| r.first_capture_latency());
        let (heard, output) = player.and_then(|p| p.take_start_heard(start, rate, looped, captured, input_latency)).unzip();
        let output = output.flatten();
        // Both latencies as the stamps that time the take included them: a report changed, or a
        // device lost, since does not change what was measured.
        let round_trip = device_round_trip(output, input_latency);
        // The compensation the record start's stamp included; the timed offset has it already.
        let compensation = player.map_or(0, |p| p.take_start_compensation(start, rate));
        // Without both latencies the capture moment lacks the input's share, and the punch-out
        // waits for no round trip (see `punch_tail`): the take is placed without the devices. So
        // is it with a round trip of a second or more, which the punch-out does not wait for. The
        // delay compensation still moves it.
        let measured = match heard.zip(captured).filter(|_| round_trip.is_some()) {
            Some((heard, captured)) => {
                let offset = timed_offset(heard, captured, rate, self.take_speed(), round_trip);
                if offset.is_none() && log {
                    log::warn!("recording placed without the device timing: a second or more between capture and playback");
                }
                offset.unwrap_or(compensation)
            }
            None if !log => compensation,
            None => {
                log::info!(
                    "recording placed without device timing (heard {}, captured {}, latencies {})",
                    heard.is_some(),
                    captured.is_some(),
                    round_trip.is_some()
                );
                compensation
            }
        };
        measured.saturating_sub(record_offset)
    }

    /// Ends what the record pass takes in, MIDI and audio, without placing the takes: what is
    /// played or heard from now on is not part of them, but for a punch, whose input keeps taking
    /// in through its tail (`take_tail`). Returns the MIDI pass for [`Self::finish_recording`] to
    /// wait for.
    fn end_capture(&mut self) -> Option<u64> {
        self.end_capture_after(std::time::Duration::ZERO, false)
    }

    fn end_capture_after(&mut self, elapsed: std::time::Duration, post_roll: bool) -> Option<u64> {
        self.follow_record_offset();
        let midi_pass = self.end_midi_pass();
        if let Some(p) = &self.player {
            match midi_pass {
                Some(pass) => p.end_recording(pass),
                None => p.set_recording(false),
            }
        }
        // A pass that a note started and that stops before the audio engine said where it
        // started the playhead: its takes are placed by the delay measured when it started.
        self.settle_note_lead(true);
        // A bus has already delivered its frames. Only the device can owe a punch tail.
        for r in &self.bus_recorders {
            r.stop_capture();
        }
        self.end_punch_at_punch_out();
        // A punch stops where the output stopped rendering, but what it played up to the punch-out
        // reaches the input a round trip later. The take is placed by that round trip, and a
        // negative record offset (with the input offset of the take it places earliest) places it
        // earlier still, so keep taking in until then: the take still covers the whole punch, and
        // the extra input is trimmed off with the punch range.
        // The input also hands over what it captured only in its callbacks: the take waits, too,
        // until it holds the input that covers the punch end as the take is placed.
        // A MIDI-only pass records no audio take, and Loop Record has no punch-out to cover:
        // nothing to wait for.
        let audio_punch = self.punch.is_some() && self.take_plan.as_ref().is_some_and(|p| p.takes.iter().any(|t| !t.bus) && p.pass.is_none());
        let rate = self.engine.session().sample_rate.as_f64();
        let output = self.player.as_ref().and_then(|p| p.output_latency());
        let input = self.recorder.as_ref().and_then(|r| r.input_latency());
        let wait = audio_punch
            .then(|| {
                punch_tail(
                    output,
                    input,
                    self.player.as_ref().map(|p| p.punch_compensation(self.record_start, rate)).unwrap_or_default(),
                    self.ui
                        .record_offset
                        .saturating_add(input_offset_time(self.take_plan.as_ref().map_or(0, earliest_input_offset), self.take_speed())),
                    rate,
                )
            })
            .flatten()
            .map(|wait| wait.saturating_sub(elapsed))
            .filter(|wait| !wait.is_zero());
        let frames = audio_punch.then(|| self.punch_frames()).flatten();
        let short = frames.zip(self.recorder.as_ref()).is_some_and(|(needed, r)| r.taken() < needed);
        // Placing a long take while playing decodes the entire file. Keep
        // the recovery plan until Stop can open it for streaming instead.
        let defer = post_roll
            && self.take_plan.as_ref().is_some_and(|plan| {
                // Count only recorders on this pass. A monitoring input can still report its
                // previous take, and the playhead can be in post-roll while MIDI catches up.
                let bus = self.bus_recorders.iter().map(Recorder::taken).max();
                let input = self.recorder.as_ref().filter(|_| audio_punch).map(Recorder::taken);
                // With no recorder to say, how far the pass got.
                let played = || self.engine.transport.position.saturating_sub(plan.start).max(0) as u64;
                let session = bus.unwrap_or_else(|| if input.is_some() { 0 } else { played() });
                plan.large_capture(input.max(frames).unwrap_or_default(), session, self.engine.session().sample_rate.hz())
            });
        if wait.is_some() || short || defer {
            if defer
                && wait.is_none()
                && !short
                && let Some(r) = &self.recorder
            {
                r.stop_capture();
            }
            // Waiting here would hold the frame: the round trip, and with the record offset at its
            // limit 96 000 samples more (2 s at 48 kHz).
            // The take is finished on a later frame instead (`poll_take_tail`), unchanged.
            let now = self.clock_now();
            let until = now.checked_add(wait.unwrap_or_default()).unwrap_or(now);
            let period = self.recorder.as_ref().and_then(|r| r.input_period()).unwrap_or(DEFAULT_INPUT_PERIOD);
            let grace = (3 * period + device_round_trip(output, input).unwrap_or_default()).min(std::time::Duration::from_secs(1));
            let bound = until.checked_add(grace).unwrap_or(until);
            self.take_tail = Some(TakeTail { until, frames, bound, defer, end: self.take_end(midi_pass, false) });
        } else if let Some(r) = &self.recorder {
            r.stop_capture();
        }
        // An output opened again during the pass counts from zero.
        let dropouts = self.player.as_ref().map_or(0, soundcraft_playback::Player::dropouts);
        self.take_skipped = dropouts > self.pass_dropouts;
        midi_pass
    }

    /// Ends recording: `complete_take` clears the punch state and places the recorded takes, now
    /// or, for a punch in its tail, once that is over (`poll_take_tail`). The caller has ended the
    /// capture ([`Self::end_capture`], which returned `midi_pass`).
    fn finish_recording(&mut self, midi_pass: Option<u64>) {
        self.finish_recording_as(midi_pass, false);
    }

    /// [`Self::finish_recording`]; `unasked` when no Stop the user asked for ended the pass (the
    /// device went, the disk failed, the session closes): then every loop pass it reached is kept.
    fn finish_recording_as(&mut self, midi_pass: Option<u64>, unasked: bool) {
        self.end_record_pass(midi_pass, false, unasked);
    }

    /// Ends the record pass where the transport is now, as a locate ends it: the audio takes of a
    /// pass in a line are trimmed there too, so nothing the input took in after that point is
    /// kept. A take lasts as long as the timeline moved at half speed too (see [`Self::arm_recorder`]).
    fn finish_recording_at_locate(&mut self, midi_pass: Option<u64>) {
        self.end_record_pass(midi_pass, true, false);
    }

    /// [`Self::finish_recording`], with the audio takes of a pass in a line cut at the pass's end
    /// when `cut`, and `unasked` as [`Self::finish_recording_as`] says.
    fn end_record_pass(&mut self, midi_pass: Option<u64>, cut: bool, unasked: bool) {
        self.engine.transport.recording = false;
        self.stop_note.clear();
        self.stopped_take = None;
        // A selection to play made during the pass (a drag in the track area, while linked) stays after Stop.
        if self.record_selection.take().is_some_and(|at_start| at_start != soundcraft_engine::playback_range(self.engine.session())) {
            self.selection_cued = true;
        }
        let mut end = self.take_end(midi_pass, cut);
        end.reached = std::mem::take(&mut self.punch_reached);
        end.unasked = unasked;
        match self.take_tail.as_mut() {
            Some(tail) => {
                tail.end = end;
                // The transport goes elsewhere next: the take is finished before it does.
                if cut {
                    self.settle_take_tail();
                }
            }
            None => self.complete_take(end),
        }
    }

    /// How a record pass that ends now is finished (see [`TakeEnd`]). The player may run on while
    /// the take is finished: where it is now is where the pass ended, not where it is after that.
    fn take_end(&self, midi_pass: Option<u64>, cut: bool) -> TakeEnd {
        let stopped_at = super::midi::pass_stop(self.player.as_ref().map(|p| p.position()), self.engine.transport.position);
        TakeEnd {
            midi_pass,
            play_loop: self.play_loop,
            record_offset: self.take_record_offset(),
            offset_set: self.ui.record_offset,
            cut,
            reached: self.punch_reached,
            stopped_at,
            unasked: false,
            followed: None,
            over_edit_locked: self.engine.over_edit_locked,
        }
    }

    /// A punch-out or Stop inside the punch range ends the range there: the take is cut where
    /// recording stopped, not at the end of the selection. One before the range (a Stop in the
    /// pre-roll) ends it at the punch-in, so the pass keeps nothing, whatever the record offset. What the input takes in after it (in
    /// the tail, of a take placed later than the one the tail is sized for) would otherwise
    /// replace what the track holds after the punch-out. Recording stopped where the output was
    /// heard then: the take is placed by when its input was heard, and the output had rendered
    /// further by its latency and the delay compensation, which the input takes in only after
    /// the press. After a jump in the pass the position says nothing about the take, and the
    /// range stays; so it does when the pass played to its end and stopped by itself, as all it
    /// rendered is heard. The output stops there on its own: a Stop or punch-out handled once it
    /// rendered that far, before a frame read back that it stopped, ends the pass no differently.
    /// Loop Record's range is where its passes start and end, not a punch: the rounds already
    /// played stay whole wherever the last one stops, and only a Stop in the pre-roll ends it.
    fn end_punch_at_punch_out(&mut self) {
        let rendered = super::midi::pass_stop(self.player.as_ref().map(|p| p.position()), self.engine.transport.position);
        let rate = self.engine.session().sample_rate.as_f64();
        // As the take is placed: the compensation of its start's stamp, and the output latency
        // at the speed the pass played (a Stop has put the speed back already).
        let behind = self.player.as_ref().map_or(0, |p| {
            let speed = p.heard_at(self.record_start, rate).map_or(1.0, |(_, speed)| speed);
            let latency = p.output_latency().map_or(0, |l| (l.as_secs_f64() * rate * speed).round() as Samples);
            latency.saturating_add(p.take_start_compensation(self.record_start, rate))
        });
        let ended = self.pass_ended || self.play_end.is_some_and(|end| rendered >= end);
        let loops = self.take_plan.as_ref().is_some_and(|p| p.pass.is_some());
        let cut = |p: Range| match loops {
            true => (rendered < p.start).then(|| Range::point(p.start)),
            false => punch_cut(p, rendered, behind),
        };
        let Some(cut) = self.punch.filter(|_| !self.pass_moved && !ended).and_then(cut) else { return };
        log::info!("punch range ended at {}: rendered to {rendered}, heard {behind} behind", cut.end);
        self.midi_punch = self.punch;
        self.punch = Some(cut);
        if let Some(plan) = self.take_plan.as_mut() {
            plan.punch = Some(cut);
        }
        if let Some(root) = self.autosave_dir.clone() {
            self.queue_autosave(root);
        }
    }

    /// The input frames a punch's take must hold to cover the punch end as it is placed: from its
    /// first sample, which the placement offset puts before the record start, to the punch end, or
    /// to where the output stopped rendering when that was before it, at the take's rate. `None`
    /// without a punch or an input.
    fn punch_frames(&self) -> Option<u64> {
        let rendered = super::midi::pass_stop(self.player.as_ref().map(|p| p.position()), self.engine.transport.position);
        let end = self.punch?.end.min(rendered);
        let take_rate = f64::from(self.recorder.as_ref()?.take_rate());
        let looped = self.take_plan.as_ref().filter(|p| p.pass.is_none()).and(self.play_loop);
        // The take its input offset places earliest needs the most input.
        let earliest = self.take_plan.as_ref().map_or(0, earliest_input_offset);
        let shift = self.placement_offset_logged(self.record_start, looped, self.take_record_offset().saturating_add(earliest), false);
        let session = end.saturating_sub(self.record_start).saturating_add(shift).max(0);
        let rate = self.engine.session().sample_rate.as_f64().max(1.0);
        Some((session as f64 * take_rate / rate).ceil() as u64)
    }

    /// Finish a punch whose tail is over; `Some` (time left) while it is still taking in. Its time
    /// is up at `until`; then it waits on, looking again each UI frame, until the input has delivered all the
    /// punch needs, at most to `bound`. A take still short then is placed with what it holds.
    pub(crate) fn poll_take_tail(&mut self) -> Option<std::time::Duration> {
        let now = self.clock_now();
        let tail = self.take_tail.as_mut()?;
        let left = tail.until.saturating_duration_since(now);
        if !left.is_zero() {
            return Some(left);
        }
        let taken = self.recorder.as_ref().map(|r| r.taken());
        if let Some((needed, taken)) = tail.frames.zip(taken).filter(|(needed, taken)| taken < needed) {
            let left = tail.bound.saturating_duration_since(now);
            if !left.is_zero() {
                return Some(left.min(TAIL_POLL));
            }
            // A deferred take can be polled again on every frame until Stop.
            tail.frames = None;
            log::warn!("punch take placed short: the input delivered {taken} of the {needed} frames that cover the punch");
        }
        // The last device packet can push a short take over the streaming
        // threshold after the initial punch-out estimate.
        if self.pass_ended
            && self.play_end.is_some()
            && self.engine.transport.playing
            && let (Some(r), Some(plan)) = (&self.recorder, &self.take_plan)
        {
            r.stop_capture();
            tail.defer |= plan.large_capture(r.taken(), 0, self.engine.session().sample_rate.hz());
        }
        if tail.defer && self.engine.transport.playing {
            if let Some(r) = &self.recorder {
                r.stop_capture();
            }
            return None;
        }
        self.end_take_tail();
        None
    }

    /// Finish a punch still in its tail now, waiting out what is left of it: before anything that
    /// starts a pass, replaces the devices or the session, or needs the take in it. It waits no
    /// longer than the tail's bound, also when the clock is a test's.
    pub(crate) fn settle_take_tail(&mut self) {
        let Some(bound) = self.take_tail.as_ref().map(|t| t.bound) else { return };
        let deadline = std::time::Instant::now() + bound.saturating_duration_since(self.clock_now());
        while let Some(left) = self.poll_take_tail() {
            let rest = deadline.saturating_duration_since(std::time::Instant::now());
            if rest.is_zero() {
                break;
            }
            std::thread::sleep(left.min(rest));
        }
        self.end_take_tail();
    }

    /// Finish a punch still in its tail now, without waiting: when its input is gone, waiting
    /// would hold the frame and give the take nothing more.
    pub(crate) fn end_take_tail(&mut self) {
        if let Some(t) = self.take_tail.take() {
            // Save and edits need the clip now. Stop before placing a deferred
            // take so the engine can stream it without locking a running mixer.
            if t.defer && self.is_playing() {
                self.selection_cued = true;
                self.stop_play();
            }
            self.complete_take(t.end);
        }
    }

    /// Finish the bus writers before placing or discarding the take, and release their taps.
    fn finish_bus_takes(&mut self) -> soundcraft_playback::record::Takes {
        if !self.bus_recorders.is_empty()
            && let Some(p) = &self.player
        {
            p.record_busses(&[], None);
        }
        self.bus_recorders.drain(..).fold((Vec::new(), None), |(mut takes, problem), mut r| {
            let (more, other) = r.finish();
            takes.extend(more);
            (takes, problem.or(other))
        })
    }

    /// The rest of `finish_recording`, once the input has taken in all the punch needs; the take
    /// is placed by the record offset in effect at the punch-out.
    fn complete_take(&mut self, end: TakeEnd) {
        let TakeEnd { midi_pass, play_loop, record_offset, offset_set, cut, reached, stopped_at, unasked, followed, over_edit_locked } = end;
        // The audio input stops taking in first: waiting for the MIDI below would otherwise add
        // what the input hears meanwhile to the audio takes. No input device is open when the
        // pass was MIDI only.
        if let Some(r) = &self.recorder {
            r.stop_capture();
        }
        self.take_unread = false;
        self.take_notice = None;
        self.take_just_ended = false;
        self.take_unsaved = false;
        // The audio thread writes down what was played up to the stop; the clips wait for that.
        #[cfg(test)]
        {
            self.take_finished_at_speed = self.player.as_ref().map(|p| p.speed());
        }
        let plan = self.take_plan.take();
        self.punch = None;
        let whole_punch = self.midi_punch.take();
        self.autosaved_rev = 0;
        // The recorder can already be gone (tests run headless): the plan still names the takes,
        // so place what it holds; with neither, there is nothing to place.
        // An input that delivered only exact zeros since it opened recorded a silent take.
        let from_device = plan.as_ref().is_none_or(|p| p.takes.iter().any(|t| !t.bus));
        let silent = self.silent_input().filter(|_| from_device);
        let mut silent_inputs = Vec::new();
        let mut take_inputs = Vec::new();
        let mut device_channels = 0;
        let (mut takes, mut problem) = match (&mut self.recorder, &plan) {
            (Some(r), _) if from_device => {
                let done = r.finish();
                // Asked once the take is finished: a punch's tail goes on taking in after the Stop.
                self.take_skipped |= r.skipped();
                // An input that went dead (or never came) for the whole take, on a device that
                // delivers elsewhere: the device-wide check above does not see it.
                silent_inputs = r.silent_in_take().to_vec();
                take_inputs = r.take_inputs().to_vec();
                device_channels = r.channels;
                done
            }
            (None, Some(plan)) if self.bus_recorders.is_empty() => (plan.takes.iter().map(|t| (t.track, t.path.clone())).collect(), None),
            _ => (Vec::new(), None),
        };
        let (bus_takes, bus_problem) = self.finish_bus_takes();
        takes.extend(bus_takes);
        problem = problem.or(bus_problem);
        let midi_confirmed = self.await_midi_capture(midi_pass);
        let mut plan = plan.unwrap_or_else(|| soundcraft_engine::io::Recording {
            start: self.record_start,
            pass: None,
            punch: self.punch,
            placement_offset: 0,
            record_offset: 0,
            rate: 0,
            takes: Vec::new(),
            new_playlists: self.ui.loop_record_new_playlists,
            placed: Vec::new(),
        });
        // A punch on the fly during loop playback starts mid-loop; a loop recording starts at the
        // record start, which is stamped exactly. A pass with no audio takes (MIDI only) has nothing
        // to place by the offset and did not arm the input: its capture moment is an earlier
        // take's, so it is not measured against this pass.
        if !takes.is_empty() {
            let looped = if plan.pass.is_none() { play_loop } else { None };
            plan.placement_offset = self.placement_offset(plan.start, looped, record_offset);
        }
        plan.record_offset = record_offset;
        // Here, once per take: the offset itself is asked for on every frame.
        if let Some(r) = self.recorder.as_ref().filter(|_| self.record_alignment_pending) {
            r.log_placement_offset();
        }
        self.record_alignment_pending = false;
        self.punch_tail_deadline = None;
        // A pass in a line that a locate ended keeps the record start to the press, inside the
        // punch range when there is one. An empty span keeps nothing: the pass ended before its
        // punch range began. A pass that went round a loop is laid out as Stop lays it out.
        let cut_punch = (cut && plan.pass.is_none() && play_loop.is_none()).then(|| {
            let kept = Range::new(plan.start, stopped_at.max(plan.start));
            plan.punch.map_or(kept, |p| p.intersect(&kept).unwrap_or(Range::point(kept.start)))
        });
        // MIDI goes where the audio of the pass goes: the loop, the punch range, or all of it. A
        // pass punched in while a loop was playing went on round that loop.
        let midi_loop = super::midi::recorded_loop(&plan).or(play_loop);
        // A punch stopped early goes by its whole range here: `midi_take_span` ends it at the stop
        // itself, and keeps what was played right at the stop.
        let midi_punch = whole_punch.or(plan.punch);
        let midi_start = self.midi_record_start();
        self.record_heard_lag = 0;
        let ended = EndedPass {
            plan,
            takes,
            problem,
            midi_pass,
            midi_confirmed,
            midi_loop,
            midi_punch,
            midi_start,
            stopped_at,
            reached,
            cut_punch,
            unasked,
            offset_set,
            silent,
            silent_inputs,
            take_inputs,
            device_channels,
            // A bus take is made inside the mix: a device that skips leaves no hole in it.
            skipped: std::mem::take(&mut self.take_skipped) && from_device,
            followed,
            over_edit_locked,
        };
        // The files of a long take in a Media Folder are read whole to finish them: that is done
        // off this thread, and the pass is placed after it. Its plan stays autosaved until then.
        // A punch-out goes on playing, and is placed at once as any other.
        if !self.engine.transport.playing && soundcraft_engine::io::bytes_to_publish(&ended.takes) >= FINISH_IN_BACKGROUND {
            let (plan, takes, rate) = (ended.plan.clone(), ended.takes.clone(), self.engine.session().sample_rate.hz());
            if let Some((rx, roots)) = finish_in_background(move || soundcraft_engine::io::publish_takes(&plan, &takes, rate)) {
                self.take_plan = Some(ended.plan.clone());
                self.take_plan_stopped = !unasked;
                self.last_take_kept = true;
                self.finishing = Some(FinishingPass { ended, rx, roots, why: None });
                self.take_just_ended = true;
                self.ui.status = crate::localization::text("Finishing the recording…").into();
                // What was played since the last frame is in no autosave yet, and its clips come only with the files.
                self.collect_midi_take();
                if !unasked {
                    self.autosave_after_stop();
                }
                return;
            }
        }
        self.place_pass(ended, soundcraft_engine::io::PublishedTakes::default());
    }

    /// Place the pass Stop ended once its files are finished. Called once a frame.
    fn place_finished_pass(&mut self) {
        use std::sync::mpsc::TryRecvError;
        // A drag holds the session as it was when it began, for Undo: let it end first.
        if self.gesture.is_some() {
            return;
        }
        let Some(finishing) = &self.finishing else { return };
        let published = match finishing.rx.try_recv() {
            Ok(published) => published,
            Err(TryRecvError::Empty) => return,
            // What the thread didn't finish is finished as it is placed.
            Err(TryRecvError::Disconnected) => Default::default(),
        };
        if let Some(finishing) = self.finishing.take() {
            self.place_finishing(finishing, published);
            // It comes some time after Stop, away from whatever has the focus by then.
            self.ui.announce_status();
        }
    }

    /// Wait for the pass Stop ended, when its files are still being finished, and place it: for
    /// what can't go on without it.
    pub(crate) fn finish_waiting_pass(&mut self) {
        if let Some(finishing) = self.finishing.take() {
            let published = finishing.rx.recv().unwrap_or_default();
            self.place_finishing(finishing, published);
        }
    }

    /// Undo every step after the one Undo History shows at `i`. A take still being finished isn't
    /// shown yet, and the first Undo would place it: it is placed first, and its steps are undone too.
    pub(crate) fn undo_back_to(&mut self, i: usize) {
        // An edit in a plugin's window that was still waiting is a step of its own, above the ones shown. A full history
        // must not drop its oldest step for it, or `i` would be another step. The next frame trims it.
        let limit = std::mem::replace(&mut self.engine.history_limit, usize::MAX);
        // Picking the latest step undoes nothing, so not a take that comes after it either.
        if i.saturating_add(1) < self.engine.undo_history().len() {
            self.finish_waiting_pass();
        }
        self.take_waiting_edits();
        let undos = self.engine.undo_history().len().saturating_sub(i.saturating_add(1));
        // Going back to a step leaves out what waits to come after it.
        if undos > 0 {
            self.drop_waiting_picks();
        }
        for _ in 0..undos {
            let _ = self.run("edit.undo", json!({}));
        }
        self.engine.history_limit = limit;
    }

    /// Place a take still being finished, ahead of a drag or drop that now puts material at
    /// `landings`. True when a take the Edit window hasn't drawn yet changes what lies there: the
    /// release would cover what was never shown, and is to be refused.
    pub(crate) fn would_cover_unshown_take(&mut self, landings: &[(TrackId, Range)]) -> bool {
        self.finish_waiting_pass();
        let Some(shown) = &self.before_unshown_take else { return false };
        clips_in(shown, landings) != clips_in(self.engine.session(), landings)
    }

    /// Place a pass whose files are finished as Stop would have: an undo step of its own, with the
    /// folders Stop could read, whoever's command waited for it.
    fn place_finishing(&mut self, finishing: FinishingPass, published: soundcraft_engine::io::PublishedTakes) {
        use soundcraft_engine::file_access;
        let held = self.shows_audio_problem();
        // Placing the take says nothing about when the recording ended. When the input was checked since, what the
        // recorder reports next is a new fault.
        let just_ended = self.take_just_ended;
        self.engine.end_merge();
        match &finishing.roots {
            Some(roots) => file_access::confine(Some(roots), || self.place_pass(finishing.ended, published)),
            None => file_access::unconfined(|| self.place_pass(finishing.ended, published)),
        }
        if let Some(WhyEnded { cause, reconnect, said }) = finishing.why {
            self.ui.status =
                if self.take_unread { self.stopped_with_take_unread(&cause, reconnect.as_deref()) } else { format!("{said} {}", self.ui.status) };
            // The line about the device is still held against MIDI news.
            if held {
                self.audio_problem = Some((self.ui.status.clone(), true));
            }
        }
        self.take_just_ended = just_ended && self.take_unread;
    }

    /// The status says why a recording just ended. A long take is placed only later, with a status
    /// of its own: keep the reason for that one.
    pub(super) fn say_again_once_placed(&mut self, cause: &str, reconnect: Option<&str>) {
        if let Some(finishing) = &mut self.finishing {
            finishing.why = Some(WhyEnded { cause: cause.to_owned(), reconnect: reconnect.map(str::to_owned), said: self.ui.status.clone() });
        }
    }

    /// [`Self::finish_waiting_pass`] when command `id` needs the session with the take in it: it
    /// edits it, which Undo takes back before the recording, or copies, reads, writes or replaces it,
    /// or works out a selection or a place from where its clips are.
    pub(crate) fn finish_waiting_pass_for(&mut self, id: &str) {
        if self.finishing.is_some()
            && (id.starts_with("session.")
                || id.starts_with("file.")
                || id.starts_with("edit.copy")
                || matches!(id, "edit.undo" | "edit.redo" | "app.quit")
                || matches!(id, "edit.select_all" | "edit.tab" | "transport.go_to_end" | "view.zoom_fit")
                || soundcraft_engine::find_command(id).is_some_and(|c| c.undoable))
        {
            self.finish_waiting_pass();
        }
    }

    /// Place the takes and the MIDI of a pass that ended, and say what was recorded.
    fn place_pass(&mut self, ended: EndedPass, published: soundcraft_engine::io::PublishedTakes) {
        // What the Edit window drew last, for a drag or drop released before it draws the take.
        self.before_unshown_take.get_or_insert_with(|| self.engine.session_arc());
        let EndedPass {
            plan,
            takes,
            problem,
            midi_pass,
            midi_confirmed,
            midi_loop,
            midi_punch,
            midi_start,
            stopped_at,
            reached,
            cut_punch,
            unasked,
            offset_set,
            silent,
            silent_inputs,
            take_inputs,
            device_channels,
            skipped,
            followed,
            over_edit_locked,
        } = ended;
        // What Cancel Take in the post-roll deletes, and how it knows the step this take makes.
        let files = plan.takes.iter().map(|t| t.path.clone()).chain(takes.iter().map(|(_, path)| path.clone())).collect();
        let step_before = self.engine.undo_step();
        let prior = self.engine.recorded_take_numbers().next();
        self.autosaved_rev = 0;
        self.take_unsaved = false;
        // A loop take stopped before the middle of its first pass is discarded; one a stop nobody
        // asked for ended keeps every partial pass.
        let loop_audio = plan.pass.is_some() && !takes.is_empty();
        // A take that couldn't be read (its drive went away, say) keeps its plan, for recovery to
        // place it once it can be: the autosaves after this Stop still hold it.
        let placing = match cut_punch {
            Some(punch) => soundcraft_engine::io::Recording { punch: Some(punch), ..plan.clone() },
            None => plan.clone(),
        };
        // The takes an earlier pass held give way to this pass's; their files are still looked after.
        let session = self.engine.session_arc();
        self.engine.locked_takes.next_pass(&session);
        drop(session);
        // The takes go over edit-locked clips by their pass's choice: a Record asked while a punch was in its tail
        // has set the next pass's already.
        let next_choice = std::mem::replace(&mut self.engine.over_edit_locked, over_edit_locked);
        let (mut placed, kept) = soundcraft_engine::io::finish_recording_published(&mut self.engine, &placing, takes, unasked, published);
        self.engine.over_edit_locked = next_choice;
        // The takes are placed outside the command path, and can overwrite a clip an open dialog is for.
        self.dialogs.session_changed(self.engine.session());
        // A pass stopped before its range, a punch or a loop (still in the pre-roll), that never
        // reached it: its takes hold nothing to place, so an unreadable file there leaves no take
        // waiting. One moved back before the range after it got there did run through it.
        let before_range = !reached && plan.punch.is_some_and(|p| stopped_at < p.start);
        let before_punch = plan.pass.is_none() && before_range;
        self.take_plan = kept.filter(|_| !before_range);
        self.take_plan_stopped = !unasked;
        let waiting = self.take_plan.is_some();
        let in_media = self.take_plan.as_ref().is_some_and(|plan| plan.in_media_folder());
        self.take_unread = waiting;
        self.take_just_ended = waiting;
        // With no autosave folder the plan can't be kept past this Stop either.
        let unkept = self.drop_plan_without_autosave();
        // A punch keeps only its range: an input that went dead there recorded a silent clip,
        // whatever it delivered in the pre- and post-roll around it.
        let silent_inputs =
            super::audio::silent_where_kept(self.engine.session(), &placed.clips, &placed.take_sources, &take_inputs, device_channels, silent_inputs);
        // The audio engine may have confirmed the pass while the audio takes were finished: the
        // stop position and what the user is told go by one answer.
        let midi_confirmed = midi_confirmed || self.midi_pass_stopped_at(midi_pass).is_some();
        // A loop pass stopped somewhere inside the loop: where, the audio engine said with its
        // confirmation, in step with the rounds it wrote into the take. Its position now may be
        // a round further on; without the confirmation there is no position to trust, and the
        // keys still down are held to the end of the loop (the take is reported as incomplete).
        // A pass in a line stopped while playback goes on (Record pressed again) ends there too,
        // not where the playhead has got to since.
        let (midi_range, midi_kind) =
            super::midi::midi_take_span(midi_loop, midi_punch, midi_start, stopped_at, self.midi_pass_stopped_at(midi_pass));
        // Punched in before a loop that was playing: what was played up to it is recorded too. (The pre-roll of
        // loop recording is not.)
        let lead_in = (midi_punch.is_none() && super::midi::recorded_loop(&plan).is_none()).then_some(midi_start);
        let place = soundcraft_engine::io::MidiTakePlace { lead_in, range: midi_range, pass: midi_kind };
        let (midi_clips, midi_problem) = self.finish_midi_take(midi_punch.map(|p| p.end), !placed.clips.is_empty(), midi_confirmed, place);
        // The MIDI of the pass has joined the "Record" step; the new playlists of a loop
        // recording follow as a step of their own, which the first Undo takes back.
        soundcraft_engine::io::add_loop_playlists(&mut self.engine, &mut placed);
        if self.pass_ended && self.engine.transport.playing {
            let step = self.engine.undo_step().filter(|step| Some(*step) != step_before);
            let number = self.engine.recorded_take_numbers().next().filter(|n| Some(*n) != prior);
            self.post_roll_take = Some(PostRollTake { step, number, files });
        }
        let ids = &placed.clips;
        // A recorder error alone keeps nothing: a take that failed before its first frame leaves
        // no file.
        self.last_take_kept = !ids.is_empty()
            || midi_clips > 0
            || self.take_plan.is_some()
            || !placed.load_errors.is_empty()
            || !self.engine.locked_takes.held.is_empty();
        // The "Record" step (audio, MIDI or both) stands alone: automation written after it, as
        // the transport plays on past a punch-out, starts a step of its own instead of joining
        // this one (an automation pass continues the step on top of the history).
        if !ids.is_empty() || midi_clips > 0 {
            self.engine.end_merge();
            match followed {
                Some((covered, left)) => self.engine.note_late_pass(covered, left),
                None => self.engine.note_pass(),
            }
        }
        let kept_for_offset = std::mem::take(&mut placed.kept_for_offset);
        let offset_kept = (!kept_for_offset.is_empty()).then(|| self.offset_kept_status(&kept_for_offset, offset_set));
        let locked = &self.engine.locked_takes;
        let held = !locked.held.is_empty();
        self.ui.status = if held && ids.is_empty() && midi_clips == 0 {
            held_takes_status(locked)
        } else if waiting && ids.is_empty() && midi_clips == 0 && !before_punch {
            crate::localization::text("Nothing could be placed in the session").to_string()
        } else if let Some(kept) = offset_kept.clone().filter(|_| ids.is_empty() && midi_clips == 0) {
            kept
        } else if plan.pass.is_some() && (midi_clips == 0 || placed.loop_takes > 0) {
            if ids.is_empty() && loop_audio && !held {
                // Every position after the pre-roll is inside the loop.
                loop_take_not_placed(&placed.load_errors, before_range, unasked)
            } else {
                loop_takes_placed(&placed, midi_clips)
            }
        } else if ids.is_empty() && midi_clips == 0 && before_punch {
            crate::localization::text("Stopped before the punch-in point: nothing was recorded").to_string()
        } else if ids.is_empty() && midi_clips == 0 && placed.load_errors.is_empty() {
            crate::localization::text("Nothing was recorded: the record-enabled tracks received no input").to_string()
        } else {
            crate::localized_format!("Recorded {} clip(s)", ids.len() + midi_clips)
        };
        // Some tracks placed clips, others only lost theirs to the offset.
        if let Some(kept) = offset_kept.filter(|_| held || !(ids.is_empty() && midi_clips == 0)) {
            self.ui.status = format!("{} {kept}", self.ui.status);
        }
        if held && (!ids.is_empty() || midi_clips > 0) {
            self.ui.status = format!("{}; {}", self.ui.status, held_takes_status(locked));
        }
        if locked.cut > 0 {
            self.ui.status += crate::localization::text("; a locked clip was cut around the take");
        }
        // Started from the window: ask whether to place the held takes, once no other dialog is open. A pass that does
        // not ask also withdraws an earlier pass's question that is still waiting.
        if held && over_edit_locked == soundcraft_engine::io::OverEditLocked::Ask {
            self.dialogs.ask_place_takes();
        } else {
            self.dialogs.no_place_takes_due();
        }
        // A take that lost MIDI input, or whose end was not confirmed, is not reported as complete.
        if let Some(p) = midi_problem {
            self.ui.status = format!("{} ({p})", self.ui.status);
        }
        // Each with the words that tell it is in a status already.
        let unread = placed.load_errors.first().map(|err| (format!("({err})"), err.clone()));
        let failed = problem.as_ref().map(|p| (format!("({p})"), p.clone()));
        self.stop_note = unread.into_iter().chain(failed).chain(unkept.clone().map(|note| (note.clone(), note))).collect();
        // Nor is one that isn't in the session whole (a loop take that wasn't placed is named already).
        if let Some(err) = placed.load_errors.first().filter(|err| !self.ui.status.contains(err.as_str())) {
            self.ui.status = format!("{} ({err})", self.ui.status);
        }
        if let Some(p) = problem {
            log::warn!("recording: {p}");
            self.ui.status = format!("{} ({p})", self.ui.status);
        }
        if waiting {
            let recorded = std::mem::take(&mut self.ui.status);
            let unread = take_unread(in_media);
            let next = unkept.unwrap_or_else(|| match self.save_waiting_take_plan() {
                Ok(()) => take_waits(in_media).into(),
                Err(fix) => {
                    // The next frame's autosave tries it again.
                    self.autosaved_rev = 0;
                    fix
                }
            });
            self.ui.status = format!("{recorded}. {unread} {next}");
            self.take_notice = Some(self.ui.status.clone());
            self.ui.announce_status();
        }
        if let Some((name, rate)) = silent.filter(|_| !ids.is_empty()) {
            self.say_silent_take(&name, rate);
        } else if !silent_inputs.is_empty() && !ids.is_empty() {
            self.say_silent_inputs(&silent_inputs);
        }
        // A bus take is made inside the mix: a device that skips leaves no hole in it.
        self.say_take_skipped(skipped, !ids.is_empty());
        // (a take waiting to be placed was written, and waited for, above, with the Stop's mark)
        if !unasked && !waiting {
            self.autosave_after_stop();
        }
    }

    /// Say that the audio device skipped during the pass, when it did (`skipped`) and `placed` (a take from the
    /// device was placed).
    fn say_take_skipped(&mut self, skipped: bool, placed: bool) {
        if skipped && placed {
            let note = crate::localization::text("The audio device skipped during this take: what comes after the skip may be out of time.");
            log::warn!("recording: the audio device skipped during the take");
            let before = self.ui.status.clone();
            self.ui.say(format!("{}. {note}", before.trim_end_matches('.')));
            // A silence message that goes once the devices open again takes this one along.
            if self.signal.take_note.as_ref() == Some(&before) {
                self.signal.take_note = Some(self.ui.status.clone());
            }
        }
    }

    /// The status for the takes that kept nothing only because of the record offset (`offset`
    /// samples) and their inputs' offsets, by the first file of each (`files`): where they are, so they can be found and
    /// imported. A take in the temporary folder a session with no autosave folder records into is
    /// to be copied elsewhere, as the system may clear that folder; one in the autosave folder
    /// stays there after Quit, though nothing in the session refers to it.
    fn offset_kept_status(&self, files: &[std::path::PathBuf], offset: Samples) -> String {
        let list = files.iter().map(|f| f.display().to_string()).collect::<Vec<_>>().join(", ");
        // Only an input offset can have moved them when the record offset is 0.
        let status = if offset == 0 {
            crate::localized_format!(
                "An input offset moved {count} take(s) outside the range being recorded: nothing was placed from them, and their files were kept: {files}",
                count = files.len(),
                files = list
            )
        } else {
            crate::localized_format!(
                "The record offset ({offset} samples) or an input offset moved {count} take(s) outside the range being recorded: nothing was placed from them, and their files were kept: {files}",
                offset = offset,
                count = files.len(),
                files = list
            )
        };
        if self.fallback_take_dir.as_deref().is_some_and(|d| files.iter().any(|f| f.starts_with(d))) {
            format!("{status} {}", crate::localization::text("Copy them somewhere safe: the system may clear this temporary folder."))
        } else {
            status
        }
    }

    /// Write the plan of the take waiting to be placed to the autosave now, since quitting only
    /// helps once it is on disk for the next launch. On failure, what to tell the user: to fix the
    /// autosave before quitting, and why it failed. A disk that stalls instead of failing is waited
    /// on for [`WAITING_TAKE_SAVE_LIMIT`] only: then it counts as a failure, so Stop and Record
    /// still answer, and the write goes on in the background.
    fn save_waiting_take_plan(&mut self) -> Result<(), String> {
        self.capture_plugin_states();
        if self.write_autosave_within(WAITING_TAKE_SAVE_LIMIT) { Ok(()) } else { Err(std::mem::take(&mut self.ui.status)) }
    }

    /// Cmd+. (Ctrl+. off macOS). While recording it stops and discards the take: its files leave
    /// the disk (but those the session uses, see [`soundcraft_engine::io::delete_takes`]), no clip
    /// or playlist is added and nothing reaches the undo history; in Loop Record every pass of it
    /// goes. So it does in the post-roll after an automatic punch-out, also with the take placed
    /// already ([`Self::discard_post_roll_take`]), unless an edit made since changed what the take
    /// put in: then it is refused. Destructive Record does not allow it. While only playing it is
    /// Stop; stopped, it changes nothing. Returns what it did, in English, for the reply to a control request
    /// ([`Self::cancel_take_requested`]); the status line is in the interface's language.
    /// `rest` is what was asked for after it ([`Self::stop_before`]).
    fn cancel_take(&mut self, rest: &[TransportRequest]) -> serde_json::Value {
        let stop = |app: &mut Self| {
            app.stop_before(rest);
            json!({"result": "stopped", "reason": "no take was recording; playback stopped"})
        };
        let placed_in_post_roll = self.engine.transport.playing && self.post_roll_take.is_some();
        let pending_in_post_roll = self.engine.transport.playing && self.pass_ended && self.take_tail.is_some();
        if !(self.engine.transport.recording || pending_in_post_roll || placed_in_post_roll) {
            if self.is_playing() {
                return stop(self);
            }
            return json!({"result": "nothing", "reason": "no take was recording and the transport was stopped"});
        }
        if self.engine.session().edit.record_mode == "destructive" {
            return self.refuse_cancel("Cannot cancel the take while Destructive Record is on");
        }
        let looped = self.take_plan.as_ref().is_some_and(|p| p.pass.is_some());
        let discarded = if placed_in_post_roll { self.discard_post_roll_take() } else { Some(self.discard_recording()) };
        let Some((left, plan_cleared)) = discarded else {
            // Undo removed the take and a later edit or history limit dropped it from Redo. Stop
            // without deleting files. An evicted live take or pending placement still needs a refusal.
            if self.take_plan.is_none()
                && let Some(number) = self.post_roll_take.as_ref().and_then(|take| take.number)
                && !self.engine.recorded_take_numbers().any(|n| n == number)
            {
                return stop(self);
            }
            return self.refuse_cancel("Cannot cancel the take: its track or the Undo history changed since the punch-out");
        };
        self.stop_before(rest);
        let (status, problems) = cancelled_take_report(looped, &left, plan_cleared);
        if let Some(p) = &problems {
            log::warn!("cancelled take: {p}");
        }
        self.ui.status = status;
        let _english = crate::localization::enter(crate::localization::Language::English);
        let (status, problems) = cancelled_take_report(looped, &left, plan_cleared);
        json!({"result": "cancelled", "status": status, "problems": problems})
    }

    /// Says why Cancel Take leaves the take, and replies so in English.
    fn refuse_cancel(&mut self, why: &'static str) -> serde_json::Value {
        self.ui.status = crate::localization::text(why).to_owned();
        let _english = crate::localization::enter(crate::localization::Language::English);
        json!({"result": "refused", "reason": crate::localization::text(why)})
    }

    /// [`Self::discard_recording`] for a take the punch-out has placed already ([`PostRollTake`]): it leaves the
    /// session and the history, then its files go. `None`, keeping it, when it can't be taken back
    /// ([`soundcraft_engine::Engine::discard_take`]).
    fn discard_post_roll_take(&mut self) -> Option<(Vec<String>, bool)> {
        let take = self.post_roll_take.as_ref()?;
        if take.step.is_some_and(|step| !self.engine.discard_take(step)) {
            return None;
        }
        let files = self.post_roll_take.take()?.files;
        // A take waiting to be placed (its Media Folder couldn't be read) is cancelled with the rest.
        self.take_plan = None;
        self.stop_note.clear();
        (self.take_unread, self.take_just_ended, self.take_unsaved, self.last_take_kept) = (false, false, false, false);
        self.take_notice = None;
        self.autosaved_rev = 0;
        self.dialogs.session_changed(self.engine.session());
        // Before a file goes, as in `discard_recording`.
        let plan_cleared = self.clear_plan_from_autosave();
        Some((soundcraft_engine::io::delete_takes(&self.engine, &files), plan_cleared))
    }

    /// [`Self::cancel_take`] for a control request, carried out at once instead of in the frame's
    /// transport pass ([`Self::run`]). The player's Stop resets the instruments, so a note the
    /// editor shows as sounding goes dark, as after a Stop request.
    pub(super) fn cancel_take_requested(&mut self) -> serde_json::Value {
        let _language = crate::localization::enter(self.ui.language);
        let cuts = self.audition_cuts();
        // Carried out only with nothing else waiting, so nothing was asked for after it.
        let reply = self.cancel_take(&[]);
        if self.audition_cuts() != cuts {
            let waiting = std::mem::take(&mut self.engine.transport_requests);
            crate::panels::midi_editor::audition_cancelled(self, &waiting);
            self.engine.transport_requests = waiting;
        }
        reply
    }

    /// Ends recording without placing anything: the audio input and the MIDI pass stop as for
    /// [`Self::finish_recording`], then the take's files are deleted (but those the session uses)
    /// and its MIDI dropped. Returns the files that could not be deleted, with the reason, and
    /// whether the autosave was written without the take's plan
    /// ([`Self::clear_plan_from_autosave`]).
    fn discard_recording(&mut self) -> (Vec<String>, bool) {
        // Automatic punch-out already ended MIDI capture. Discard the
        // pending audio without starting a second MIDI handshake.
        let midi_pass = match self.take_tail.take() {
            Some(tail) => tail.end.midi_pass,
            None => {
                let pass = self.end_capture();
                // A negative offset can arm a fresh input tail on punch-out.
                // Nothing remains to place when the take is discarded.
                self.take_tail = None;
                pass
            }
        };
        self.midi_punch = None;
        self.engine.transport.recording = false;
        // Nothing said about an earlier take is about this one.
        self.stop_note.clear();
        (self.punch_reached, self.take_unread, self.take_just_ended, self.take_unsaved) = (false, false, false, false);
        self.take_notice = None;
        // A selection made during the pass stays, as after Stop.
        if self.record_selection.take().is_some_and(|at_start| at_start != soundcraft_engine::playback_range(self.engine.session())) {
            self.selection_cued = true;
        }
        // The autosave goes on without the plan, so crash recovery has no take to bring back.
        let plan = self.take_plan.take();
        self.punch = None;
        self.autosaved_rev = 0;
        // The recorder names every file of a long take, but not one it got no input for.
        let mut files: Vec<std::path::PathBuf> = plan.iter().flat_map(|p| &p.takes).map(|t| t.path.clone()).collect();
        let mut recorded = self.recorder.as_mut().map(|r| r.finish().0).unwrap_or_default();
        recorded.extend(self.finish_bus_takes().0);
        files.extend(recorded.into_iter().map(|(_, path)| path));
        files.sort();
        files.dedup();
        // The audio engine still answers for the pass, so the next one does not wait on it.
        let _ = self.await_midi_capture(midi_pass);
        self.discard_midi_take();
        // Before a file goes: a crash with the plan still on disk would place the cancelled take, or
        // give its plan to the next take that is recorded under the same name.
        let plan_cleared = self.clear_plan_from_autosave();
        (soundcraft_engine::io::delete_takes(&self.engine, &files), plan_cleared)
    }

    /// Writes the autosave without the plan of the take and waits for it (for [`WAITING_TAKE_SAVE_LIMIT`] at most), so the
    /// plan is off the disk when this returns. A fully confirmed save needs no autosave folder, as
    /// [`Self::autosave_changes`] has it. False when that failed or took longer, and the plan may still be on disk.
    fn clear_plan_from_autosave(&mut self) -> bool {
        if self.autosave_dir.is_none() || self.autosaver.is_none() {
            return true;
        }
        if self.engine.is_dirty() || self.engine.needs_recovery_copy() {
            return self.write_autosave_within(WAITING_TAKE_SAVE_LIMIT);
        }
        self.release_autosave(false);
        self.autosaver.as_ref().is_some_and(|w| w.flush_within(WAITING_TAKE_SAVE_LIMIT).is_ok())
    }

    /// Record (or punch in or out) from the window: a take that would change an edit-locked clip is
    /// held and the user is asked at the end of the pass whether to place it.
    pub(crate) fn record_from_window(&mut self) -> Result<serde_json::Value, String> {
        self.run("transport.record", json!({"over_edit_locked": "ask"}))
    }

    /// The Record buttons: Record Ready from stop, as [`Self::record_from_window`] otherwise. A pass they start asks
    /// about a take that would change an edit-locked clip.
    pub(crate) fn record_ready_from_window(&mut self) -> Result<serde_json::Value, String> {
        let reply = self.run("transport.record_ready", json!({}))?;
        if !self.engine.transport.recording {
            self.engine.over_edit_locked = soundcraft_engine::io::OverEditLocked::Ask;
        }
        Ok(reply)
    }

    /// Holds the undo merge of an automation pass while one may write, and says whether it may.
    pub(super) fn prepare_automation_merge(&mut self) -> bool {
        use soundcraft_model::AutomationMode as M;
        let may_write = self.is_playing()
            && self.engine.session().tracks.iter().any(|t| matches!(t.mixer.automation_mode, M::Write | M::Touch | M::Latch | M::TouchLatch));
        self.engine.hold_merge(may_write.then_some(PASS));
        may_write
    }

    /// A send retargeted since its touch releases the latch, even if it later returns to that bus.
    /// So does its MIDI touch: a CC that moved the send to the old bus no longer counts as held.
    /// Run after every command and before each automation pass, so a send moved away and back
    /// between two passes is released too.
    ///
    /// A send that took the slot of another one is not a retarget: what the pass held for the old one is set
    /// aside first (see [`Self::forget_replaced_sends`]), and an empty slot keeps its touch for Undo.
    pub(crate) fn release_retargeted_sends(&mut self) {
        self.forget_replaced_sends();
        let session = self.engine.session();
        let send_route = |t, slot: usize| session.track(t).and_then(|tr| tr.mixer.sends.get(slot)?.as_ref()).map(|send| &send.target);
        self.touched_sends.retain(|&(t, slot), route| send_route(t, slot).is_none_or(|now| now == route));
        self.midi_moves.retain(|(target, _)| match target.parameter {
            soundcraft_engine::midi_learn::Parameter::SendLevel { slot, bus } | soundcraft_engine::midi_learn::Parameter::SendPan { slot, bus } => {
                send_route(target.track, slot) == Some(&soundcraft_model::Route::Bus(bus))
            }
            _ => true,
        });
    }

    /// While playing, record volume automation from fader positions for tracks in Write mode, and
    /// for Touch/Latch tracks whose fader is (or, for Latch, was) being moved by the mouse or a
    /// learned MIDI CC. Pan (per side) and send levels follow the same rules, sends per send from
    /// their slot or floating send window. A plugin's parameters do too, from its own editor or its window here, except that Write starts each one where it is
    /// first moved (see [`crate::app::param_touch`]). Each point replaces the
    /// automation since the previous one, and Stop writes a last point. A pass and whatever is
    /// dragged during it, its fader included, are one undo step; a locate while playing ends that
    /// step, so a pass with a locate is one step each side of it. The points that close the ride
    /// where the playhead leaves are in the step before the locate.
    ///
    /// Behind plugins that make the sound late, all of this happens where that sound is on the
    /// timeline, not where the playhead is (see [`Self::heard`]).
    ///
    /// A switch or a list of choices of a plugin is written as steps, never as a glide through the values between two of
    /// them (see [`Self::put_written`]); in Touch it goes straight back when let go.
    ///
    /// How writing ends: a lane let go of in Touch returns to the curve it had before the pass over
    /// [`TOUCH_RETURN`]; at Stop a Touch or Latch lane steps straight back to that curve just after
    /// the stop point (a glide back still running is cut there too); a Write track switches to
    /// Latch. At a loop wrap each Touch or Latch lane ends with that step at the loop end and the
    /// next round writes only where it is touched again (a fader still held over the wrap counts
    /// once it is let go and grabbed again). Where a locate leaves from, each Touch or Latch lane
    /// ends with the same step, and one written again after landing steps back to the curve as it
    /// was there, this pass's ride included (see [`Self::leave_pass`]). Before its first written
    /// point a lane keeps the curve, or for a lane with no points the level, it had before the pass.
    pub(crate) fn write_automation(&mut self) {
        self.write_pass_now(false);
    }

    /// Undo or Redo comes: a fader the keyboard still holds is let go, and what that writes goes in the ride's step.
    /// Written only later, it would be a new step, which Redo would be lost to.
    pub(crate) fn let_go_before_history(&mut self) {
        if self.key_hold.is_some() {
            self.end_key_hold();
            if self.is_playing() && self.write_pass.wrote {
                self.write_pass_now(true);
            }
        }
    }

    /// [`Self::write_automation`], also when the next point isn't due yet (`early`).
    fn write_pass_now(&mut self, early: bool) {
        let playing = self.is_playing();
        let may_write = self.prepare_automation_merge();
        self.release_retargeted_sends();
        if !self.fader_held() {
            self.write_pass.held_over_wrap = false;
        }
        self.release_panel_params();
        self.write_pass.running |= playing;
        // A knob grabbed in the running pass and not written yet (its first write step not due, or its poll in the
        // frame of the Stop) is written now, not dropped.
        let grabbed_in_pass = self.write_pass.running && self.params_pending();
        if !playing
            && self.touched.is_empty()
            && self.touched_sends.is_empty()
            && self.touched_pans.is_empty()
            && !self.params_written()
            && !grabbed_in_pass
            && !self.write_pass.wrote
        {
            self.settle_params();
            self.last_write_at = i64::MIN;
            self.write_pass = crate::WritePass::default();
            if self.engine.merge_key() == Some(PASS) {
                self.engine.end_merge();
            }
            return;
        }
        self.forget_replaced_sends();
        if may_write && self.write_pass.levels.is_empty() {
            self.remember_levels();
        }
        // After the levels of the pass's start, which it leaves as they are.
        if may_write {
            self.remember_new_send_levels();
        }
        let pos = self.engine.transport.position;
        let step = self.engine.session().sample_rate.samples(0.02);
        if playing && !early && !automation_step_due(pos, self.last_write_at, step) {
            return;
        }
        let mut from = std::mem::replace(&mut self.last_write_at, if playing { pos } else { i64::MIN });
        self.follow_delays(from);
        if let Some(round) = self.play_loop.filter(|_| playing && from != i64::MIN && pos < from) {
            self.end_round(round, from);
            from = i64::MIN;
        }
        self.drop_replaced_params(pos);
        let points = self.pass_points();
        self.write_pass.wrote |= !points.is_empty();
        if playing {
            self.release_lanes(&points, pos, from);
        }
        for (t, param, v, _) in &points {
            let at = self.heard(*t, param, pos);
            // A lane that starts here has nothing of this pass to erase before its first point.
            let began = self.begin_lane(*t, param, at);
            let since = if began { i64::MIN } else { self.heard(*t, param, from) };
            self.put_written(*t, param, at, *v, since, began);
            self.write_pass.newest.insert((*t, param.clone()), at);
        }
        if !playing {
            self.finish_pass(&points, pos, from);
        }
    }

    /// The session as the player gets it while it plays. A lane that is being written ends there at its last written
    /// point, on the level its fader has now: the ride is heard, and not the earlier automation it is about to replace,
    /// which the document keeps until the ride gets there. The curve before that point stays, for playback to read from
    /// the moment it comes round a loop.
    pub(crate) fn session_to_play(&mut self) -> std::sync::Arc<soundcraft_model::Session> {
        // A record-enabled audio track plays at its record level, without its volume lane.
        let mut session = self.engine.audio_session_arc();
        // Nothing is written yet since the start or a jump.
        if self.last_write_at == i64::MIN {
            return session;
        }
        // A send that has just taken the slot of a ridden one plays its own automation.
        self.forget_replaced_sends();
        for (key @ (t, param), before) in &self.write_pass.writing {
            // A plugin put into the slot since plays its own lane (see [`Self::drop_replaced_params`]).
            if !self.rides_own_plugin(key) {
                continue;
            }
            let (Some(level), Some(&end)) = (self.level_now(*t, param), self.write_pass.newest.get(key)) else { continue };
            let track = std::sync::Arc::make_mut(&mut session).track_mut(*t);
            if let Some(lane) = track.and_then(|track| track.automation.iter_mut().find(|lane| lane.param == before.param)) {
                lane.points.retain(|point| point.at < end);
                lane.set_point(end, level);
            }
        }
        session
    }

    /// A gesture's undo merge ends, unless a running automation pass has written, which keeps
    /// itself and what is dragged during it one step until Stop.
    pub(crate) fn end_idle_merge(&mut self) {
        // The drag is over either way: linked faders held at the end of their range don't wait for the next one.
        self.engine.end_linked_moves();
        if self.touched.is_empty()
            && self.touched_sends.is_empty()
            && self.touched_pans.is_empty()
            && self.midi_gesture_over()
            && !self.write_pass.wrote
            // The pointer turning a knob in a plugin's own window isn't seen here.
            && !self.plugin_turn_goes_on()
            // A gesture in the separate Mix window has a pointer of its own; once that window
            // is gone, nothing else will end its merge.
            && !(self.ui.mix_separate && crate::mix_window::gesture_holds_merge(&self.engine))
        {
            self.engine.end_merge();
        }
    }

    /// A send that took the slot of one the pass knew (the engine's [`soundcraft_engine::Engine::send_generation`] of the
    /// slot changed: the send was removed, replaced by a move or copy onto it, or went with a deleted bus) is another
    /// send: what the pass holds for the old one (the lane it wrote, its Touch glide back, its starting level, its
    /// Latch touch) is set aside, and the new one starts as one nobody has touched, not on the old one's curve or
    /// level. What is set aside comes back when the slot's generation does: Undo or Redo brings that send back, and the
    /// pass goes on with it, whatever took the slot in between. The slot being empty changes nothing: nothing is
    /// written for an empty slot.
    fn forget_replaced_sends(&mut self) {
        let mut changed: Vec<(TrackId, usize, u64, u64)> = Vec::new();
        for t in &self.engine.session().tracks {
            for (slot, send) in t.mixer.sends.iter().enumerate() {
                if send.is_none() {
                    continue;
                }
                let now = self.engine.send_generation(t.id, slot);
                if let Some(seen) = self.write_pass.send_gens.insert((t.id, slot), now).filter(|seen| *seen != now) {
                    changed.push((t.id, slot, seen, now));
                }
            }
        }
        for (t, slot, seen, now) in changed {
            let held = self.take_send_pass(t, slot);
            if !held.is_empty() {
                self.write_pass.parked.insert((t, slot, seen), held);
            }
            if let Some(back) = self.write_pass.parked.remove(&(t, slot, now)) {
                self.put_send_pass(t, slot, back);
            }
        }
    }

    /// After an Undo or a Redo: a group member whose ride went with it is let go, also with the lead still held, and plays
    /// its curve again. Its fader or send is back at a level that has nothing to do with the ride, so it must not be
    /// written. The next move takes the member on from its curve. One whose ride is still there goes on: also when only
    /// the newest segment after a locate is taken back, or the fader is held over a loop end and nothing is written for
    /// it now; so does one whose send is out, as its curve is.
    pub(crate) fn end_undone_rides(&mut self) {
        self.forget_replaced_sends();
        let (lead, held) = match &self.gesture {
            Some(Gesture::Fader { track, .. }) => (Some(*track), "volume".to_string()),
            Some(Gesture::SendFader { track, slot }) => (Some(*track), send_lane(*slot)),
            _ => (None, String::new()),
        };
        let send = match &self.gesture {
            Some(Gesture::SendFader { slot, .. }) => Some(*slot),
            _ => None,
        };
        let riding: Vec<TrackId> = lead
            .filter(|_| self.fader_held() && !self.write_pass.held_over_wrap)
            .map_or_else(Vec::new, |t| crate::mix_window::carried_members(self, t, send).map(|m| m.id).collect());
        // Those a move has carried along since the last write are not in the pass yet.
        let mut lanes = self.write_pass.carried.clone();
        if lead.is_some() {
            lanes.extend(self.carried.keys().filter(|t| Some(**t) != lead).map(|t| (*t, held.clone())));
        }
        for key in lanes {
            let Some(param) = soundcraft_model::AutoParam::parse(&key.1) else { continue };
            // Its send is out, and its curve with it: the lane says nothing about the ride then, and a later Undo can bring
            // both back for the pass to go on with.
            if self.level_now(key.0, &key.1).is_none() {
                continue;
            }
            // The member's send isn't back yet: another is in its slot, and what the ride wrote went with it.
            if let Some(slot) = send.filter(|_| key.1 == held)
                && let Some(listed) = self.carried.get(&key.0)
                && *listed != self.engine.send_generation(key.0, slot)
            {
                continue;
            }
            let pass = &mut self.write_pass;
            let before = pass.writing.get(&key).or_else(|| pass.returning.iter().find(|r| r.0 == key).map(|r| &r.1));
            let now = self.engine.session().track(key.0).and_then(|t| t.lane(&param)).map_or(&[][..], |l| &l.points);
            // In a later round of a loop, `before` has the earlier rounds in it, and one Undo can take them all back.
            let untouched = pass.first.get(&key).is_some_and(|lane| lane.points == now);
            // The pre-pass curve differing from the lane means an earlier part of the ride is still in the song: a round
            // before a loop end, or a segment before a locate. What was written since `before` may be taken back, and the
            // member goes on from there. A lane carried by a move but not written yet has no such curve.
            let ridden = pass.first.contains_key(&key) || before.is_some_and(|lane| lane.points != now);
            if !untouched && ridden {
                // Let go by itself (the held send was removed), and the Undo took its glide back out along with that:
                // it is held again and goes on as if it had never been let go.
                let glide = pass.returning.iter().position(|r| r.0 == key);
                if let Some(i) = glide.filter(|i| key.1 == held && riding.contains(&key.0) && !now.iter().any(|p| p.at == pass.returning[*i].2)) {
                    let (_, lane, _) = pass.returning.remove(i);
                    pass.writing.insert(key, lane);
                }
                continue;
            }
            pass.writing.remove(&key);
            pass.first.remove(&key);
            pass.began.remove(&key);
            pass.returning.retain(|r| r.0 != key);
            pass.carried.remove(&key);
            match param {
                soundcraft_model::AutoParam::SendLevel(slot) => _ = self.touched_sends.remove(&(key.0, slot.into())),
                _ => _ = self.touched.remove(&key.0),
            }
            if key.1 == held {
                self.carried.remove(&key.0);
            }
        }
        self.end_undone_param_rides();
    }

    /// A level for each send the pass has none for yet (one put into a slot during the pass, or into the slot of one
    /// that was replaced), as it is before it is ridden: what its lane with no points plays, and what a Touch lane
    /// returns to. Those already remembered are left as they are.
    fn remember_new_send_levels(&mut self) {
        for t in &self.engine.session().tracks {
            for (slot, send) in t.mixer.sends.iter().enumerate() {
                if let Some(send) = send {
                    self.write_pass.levels.entry((t.id, send_lane(slot))).or_insert(send.level_db);
                }
            }
        }
    }

    /// Takes what the pass holds for the send in a slot out of it.
    fn take_send_pass(&mut self, t: TrackId, slot: usize) -> crate::SendPass {
        let key = (t, send_lane(slot));
        let pass = &mut self.write_pass;
        let writing = pass.writing.remove(&key);
        // Its newest written point is not a place the sound jumped from when the ride comes back
        // later, so [`Self::follow_delays`] leaves the lane alone until the next write stores one.
        // A lane only gliding back keeps it: stopping cuts that glide there.
        if writing.is_some() {
            pass.newest.remove(&key);
        }
        let mut held = crate::SendPass {
            writing,
            first: pass.first.remove(&key),
            level: pass.levels.remove(&key),
            began: pass.began.remove(&key),
            returning: Vec::new(),
            touched: self.touched_sends.remove(&(t, slot)),
            carried: pass.carried.remove(&key),
        };
        let (mine, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut pass.returning).into_iter().partition(|r| r.0 == key);
        pass.returning = rest;
        held.returning = mine.into_iter().map(|(_, lane, back)| (lane, back)).collect();
        held
    }

    /// Gives what [`Self::take_send_pass`] took back to the pass.
    fn put_send_pass(&mut self, t: TrackId, slot: usize, held: crate::SendPass) {
        let key = (t, send_lane(slot));
        let pass = &mut self.write_pass;
        if let Some(lane) = held.writing {
            pass.writing.insert(key.clone(), lane);
        }
        if let Some(lane) = held.first {
            pass.first.insert(key.clone(), lane);
        }
        if let Some(level) = held.level {
            pass.levels.insert(key.clone(), level);
        }
        if let Some(at) = held.began {
            pass.began.insert(key.clone(), at);
        }
        pass.returning.extend(held.returning.into_iter().map(|(lane, back)| (key.clone(), lane, back)));
        if held.carried {
            pass.carried.insert(key);
        }
        if let Some(route) = held.touched {
            self.touched_sends.insert((t, slot), route);
        }
    }

    /// Each track's fader and send levels as the pass starts: what its lanes with no points play.
    fn remember_levels(&mut self) {
        let levels = &mut self.write_pass.levels;
        for t in &self.engine.session().tracks {
            levels.insert((t.id, "volume".to_string()), t.mixer.volume_db);
            for (slot, s) in t.mixer.sends.iter().enumerate() {
                if let Some(s) = s {
                    levels.insert((t.id, send_lane(slot)), s.level_db);
                }
            }
        }
    }

    /// The lanes this pass writes now, each with its track's level and mode, by the rules of
    /// [`Self::write_automation`]. Marks them touched, so Latch keeps writing them.
    fn pass_points(&mut self) -> Vec<(TrackId, String, f32, soundcraft_model::AutomationMode)> {
        use soundcraft_model::AutomationMode as M;
        // The gesture state cached from the known UI phase, never hidden-tick stale input.
        let dragging = self.fader_held() && !self.write_pass.held_over_wrap;
        // A group rides with the held fader on either level; only the play level of the lead itself is a touch.
        let fader_lead = match &self.gesture {
            Some(Gesture::Fader { track, .. }) => Some(*track),
            _ => None,
        };
        let fader_track = match &self.gesture {
            Some(Gesture::Fader { track, record: false, .. }) => Some(*track),
            _ => None,
        };
        let send_fader = match &self.gesture {
            Some(Gesture::SendFader { track, slot }) => Some((*track, *slot)),
            _ => None,
        };
        // A group rides as one: the members the held control's moves carry along are held with it.
        let members = |t: Option<TrackId>, send| {
            t.map_or_else(Vec::new, |t| crate::mix_window::carried_members(self, t, send).map(|m| m.id).collect::<Vec<_>>())
        };
        let fader_group = members(fader_lead, None);
        let send_group = members(send_fader.map(|(t, _)| t), send_fader.map(|(_, slot)| slot));
        // One that stopped following (left the group, set to Read) needs a new move to follow again. While the held send
        // or the member's own is removed or replaced, the member isn't written but stays listed: Undo can bring that send
        // back, and it then goes on with the ride.
        if let Some((lead, send)) = fader_lead.map(|t| (t, None)).or(send_fader.map(|(t, slot)| (t, Some(slot)))) {
            let riding: Vec<TrackId> = crate::mix_window::ridden_members(self, lead, send).map(|m| m.id).collect();
            self.carried.retain(|t, _| riding.contains(t) || send.is_some() && *t == lead);
        }
        use soundcraft_engine::midi_learn::{Parameter, Target};
        let moved_by_midi = |track, parameter| self.midi_moves.iter().any(|(target, _)| *target == Target { track, parameter });
        let writes = |m: M, touched_now: bool, touched: bool| match m {
            M::Write => true,
            M::Touch => touched_now,
            M::Latch | M::TouchLatch => touched_now || touched,
            _ => false,
        };
        let mut points = Vec::new();
        let carried = &mut self.write_pass.carried;
        for t in &self.engine.session().tracks {
            let m = t.mixer.automation_mode;
            let member = fader_group.contains(&t.id);
            // A fader on its record level sets the monitor level, not the automated play level.
            if !self.engine.on_record_level(t)
                && writes(
                    m,
                    dragging && (fader_track == Some(t.id) || member) || moved_by_midi(t.id, Parameter::Volume),
                    self.touched.contains(&t.id),
                )
            {
                points.push((t.id, "volume".to_string(), t.mixer.volume_db, m));
                self.touched.insert(t.id);
                if member {
                    carried.insert((t.id, "volume".to_string()));
                } else if fader_track == Some(t.id) {
                    carried.remove(&(t.id, "volume".to_string()));
                }
            }
            for (slot, s) in t.mixer.sends.iter().enumerate() {
                let Some(s) = s else { continue };
                let member = send_fader.is_some_and(|(_, held)| held == slot) && send_group.contains(&t.id);
                let lead = send_fader == Some((t.id, slot));
                let moved = matches!(s.target, soundcraft_model::Route::Bus(bus) if moved_by_midi(t.id, Parameter::SendLevel { slot, bus }));
                let held = self.touched_sends.get(&(t.id, slot)) == Some(&s.target);
                if writes(m, dragging && (lead || member) || moved, held) {
                    points.push((t.id, send_lane(slot), s.level_db, m));
                    self.touched_sends.insert((t.id, slot), s.target.clone());
                    if member {
                        carried.insert((t.id, send_lane(slot)));
                    } else if lead {
                        carried.remove(&(t.id, send_lane(slot)));
                    }
                }
            }
        }
        // A MIDI encoder has no touch switch. Its final CC keeps Touch active for the
        // release interval; Latch and TouchLatch keep the individual pan side until Stop.
        for t in self.engine.session().tracks.iter().filter(|t| t.kind != soundcraft_model::TrackKind::Vca) {
            let m = t.mixer.automation_mode;
            for (index, &value) in t.mixer.pan.iter().take(2).enumerate() {
                let moved = (dragging && matches!(self.gesture, Some(Gesture::Pan { track, index: side }) if track == t.id && side == index))
                    || moved_by_midi(t.id, Parameter::Pan(index));
                let key = (t.id, index);
                let write = match m {
                    M::Touch => {
                        // Kept for the Stop pass only; Touch writes while the pan moves.
                        if moved {
                            self.touched_pans.insert(key);
                        }
                        moved
                    }
                    M::Write => true,
                    M::Latch | M::TouchLatch => {
                        if moved {
                            self.touched_pans.insert(key);
                        }
                        self.touched_pans.contains(&key)
                    }
                    _ => false,
                };
                if write {
                    points.push((t.id, if index == 0 { "pan" } else { "pan2" }.to_owned(), value, m));
                }
            }
        }
        self.plugin_points(&mut points);
        points
    }

    /// Where on the timeline the sound is that a lane's control acts on while the playhead is at
    /// `at` (`soundcraft_mix::Late`). What is still on its way after a start or a jump was played
    /// before that, so nothing before it is written.
    fn heard(&self, t: TrackId, param: &str, at: Samples) -> Samples {
        let late = match soundcraft_model::AutoParam::parse(param) {
            Some(soundcraft_model::AutoParam::Volume) => self.fader_late(t),
            Some(soundcraft_model::AutoParam::SendLevel(slot)) => self.send_late(t, slot.into()),
            // An instrument plays at the playhead: only the inserts can be behind it.
            Some(soundcraft_model::AutoParam::Plugin { slot, .. }) => self.late(t).inserts.get(usize::from(slot)).copied().unwrap_or(0),
            _ => 0,
        };
        if at == i64::MIN { at } else { at.saturating_sub(late).max(self.write_start.min(at)) }
    }

    fn late(&self, track: TrackId) -> soundcraft_mix::Late {
        self.meter_snapshot.tracks.get(&track).map(|m| m.late).unwrap_or_default()
    }

    /// How late the sound is at a track's fader. A VCA Master's acts on its members' sound: on the earliest where they
    /// differ, as one curve can't be right for all of them then.
    fn fader_late(&self, track: TrackId) -> Samples {
        let members = self.engine.session().tracks.iter().filter(|t| t.mixer.vca == Some(track.0) && !t.inactive);
        // A member the meters don't know yet (added since the last poll) counts as not late, as `late` has it.
        let theirs = members.map(|t| self.late(t.id).fader);
        theirs.min().unwrap_or_else(|| self.late(track).fader)
    }

    fn send_late(&self, track: TrackId, slot: usize) -> Samples {
        let late = self.late(track);
        let pre_fader = self.engine.session().track(track).and_then(|t| t.mixer.sends.get(slot)?.as_ref()).is_some_and(|s| s.pre_fader);
        if pre_fader { late.pre_fader_sends } else { late.post_fader_sends }
    }

    /// Starts writing a lane at `at`: keeps the curve it has now (or, grabbed again after a Touch
    /// release this round, the one it had before that), to step or glide back to, and pins that
    /// curve just before `at`, so what plays before the first written point stays as it was. A lane
    /// with no points is pinned at the level it played. Grabbed again while its glide back is still
    /// running, the glide is cut at `at` as Stop cuts it: it keeps the value it reached just before
    /// `at`, and the old curve's points it cleared after `at` come back for the new ride to replace
    /// as it goes. Returns whether the lane starts here.
    fn begin_lane(&mut self, t: TrackId, param: &str, at: Samples) -> bool {
        let key = (t, param.to_string());
        if self.write_pass.writing.contains_key(&key) {
            return false;
        }
        let Some(p) = soundcraft_model::parse_auto_param(param) else { return false };
        if let Some(touch) = self.touched_params.get(&key) {
            self.write_pass.levels.entry(key.clone()).or_insert(touch.before);
        }
        let (lane, cut) = match self.write_pass.returning.iter().position(|r| r.0 == key) {
            Some(i) => {
                let (_, lane, back) = self.write_pass.returning.remove(i);
                let cut = self.cut_glide(t, param, &lane, back, at);
                (lane, cut)
            }
            None => {
                self.write_pass.lanes_moved.insert(key.clone(), self.lanes_moved(t, param));
                (
                    self.engine.session().track(t).and_then(|tr| tr.lane(&p)).cloned().unwrap_or_else(|| soundcraft_model::AutomationLane::new(p)),
                    false,
                )
            }
        };
        self.write_pass.began.insert(key.clone(), at);
        self.write_pass.first.entry(key.clone()).or_insert_with(|| lane.clone());
        self.write_pass.writing.insert(key, lane);
        if !cut
            && at > 0
            && let Some(curve) = self.curve_before(t, param, at - 1)
        {
            self.put_point(t, param, at - 1, curve, i64::MIN);
        }
        true
    }

    /// Stops writing a lane with the playhead at `at`: the curve it had before the pass plays from there, also when it
    /// was gliding back to it. A lane that came with another plugin meanwhile is left as it is.
    pub(crate) fn end_lane(&mut self, key: &(TrackId, String), at: Samples) {
        let (t, param) = key;
        let at = self.heard(*t, param, at);
        let last = self.write_pass.newest.get(key).copied();
        let lane = soundcraft_model::parse_auto_param(param).and_then(|p| self.engine.session().track(*t)?.lane(&p));
        let ours = self.write_pass.lanes_moved.get(key) == Some(&self.lanes_moved(*t, param))
            && lane.is_some_and(|l| l.points.iter().any(|p| Some(p.at) == last));
        if let Some(i) = self.write_pass.returning.iter().position(|r| r.0 == *key) {
            let (_, lane, back) = self.write_pass.returning.remove(i);
            if ours {
                self.cut_glide(*t, param, &lane, back, at);
            }
        } else if let Some(curve) = self.curve_before(*t, param, at).filter(|_| ours) {
            self.put_point(*t, param, at, curve, i64::MIN);
        }
        self.write_pass.writing.remove(key);
        self.write_pass.levels.remove(key);
    }

    /// Which plugin last brought its lanes to the slot of a plugin lane; 0 for others.
    fn lanes_moved(&self, t: TrackId, param: &str) -> u64 {
        super::param_touch::slot_of(param).map_or(0, |slot| self.engine.lanes_moved(t, slot))
    }

    /// The value a lane had at `at` before this pass wrote it.
    fn curve_before(&self, t: TrackId, param: &str, at: Samples) -> Option<f32> {
        let key = (t, param.to_string());
        let lane = self.write_pass.writing.get(&key)?;
        Some(lane.value_at(at, self.level_before(t, param)?))
    }

    /// The level a lane had with no points when this pass started writing it.
    fn level_before(&self, t: TrackId, param: &str) -> Option<f32> {
        let held = self.write_pass.levels.get(&(t, param.to_string())).copied();
        if super::param_touch::slot_of(param).is_some() {
            return held.or_else(|| self.level_now(t, param));
        }
        // A send taken out during the pass has no level now, and nothing of this pass is written for it: its lane went
        // with it, and a point would make a curve for whatever send comes into the slot next.
        let now = self.level_now(t, param)?;
        Some(held.unwrap_or(now))
    }

    /// A track's fader or send level, or a plugin parameter's value, now.
    fn level_now(&self, t: TrackId, param: &str) -> Option<f32> {
        let mixer = &self.engine.session().track(t)?.mixer;
        match soundcraft_model::parse_auto_param(param)? {
            soundcraft_model::AutoParam::Volume => Some(mixer.volume_db),
            soundcraft_model::AutoParam::SendLevel(i) => mixer.sends.get(usize::from(i))?.as_ref().map(|s| s.level_db),
            soundcraft_model::AutoParam::Plugin { .. } => self.plugin_level_now(t, param),
            _ => None,
        }
    }

    /// Runs a command as part of the automation pass, whose writes are one undo step until another edit or Stop.
    fn write_in_pass(&mut self, id: &str, params: &serde_json::Value) {
        let _ = self.engine.execute_merged(id, params, PASS);
        // A write that changes nothing adds no step, and the newest one can be another edit then.
        if self.engine.merge_key() == Some(PASS) {
            self.engine.note_pass();
        }
    }

    /// Writes one point of the pass; with `from`, the points after `from` up to it go first.
    fn put_point(&mut self, t: TrackId, param: &str, at: Samples, value: f32, from: Samples) {
        let mut point = serde_json::json!({"track": t.0, "param": param, "at": at, "value": value});
        if from != i64::MIN {
            point["from"] = from.into();
        }
        self.write_in_pass("automation.set_point", &point);
    }

    /// Writes the point of a write step. A switch or a list of choices has steps, not a range to pass through: where
    /// its value changed from the last write, the last value holds up to the sample before, and the new one starts at
    /// `at`, so no value in between plays (see [`Self::is_discrete`]). A lane that starts here has that step in its pin.
    fn put_written(&mut self, t: TrackId, param: &str, at: Samples, value: f32, since: Samples, began: bool) {
        let key = (t, param.to_string());
        let before = self.write_pass.newest.get(&key).copied().filter(|last| !began && *last < at.saturating_sub(1));
        let held = before.and_then(|last| {
            let lane = self.engine.session().track(t)?.lane(&soundcraft_model::parse_auto_param(param)?)?;
            lane.points.iter().find(|p| p.at == last).map(|p| p.value)
        });
        match held {
            Some(held) if held != value && self.is_discrete(t, param) => {
                self.put_point(t, param, at - 1, held, since);
                self.put_point(t, param, at, value, i64::MIN);
            }
            _ => self.put_point(t, param, at, value, since),
        }
    }

    /// A Write lane ends at `at` without stepping back to the curve it had: what it holds plays up to the next point. For a
    /// switch or a choice, that would be a glide through every value between, so it holds up to the sample before.
    fn hold_discrete(&mut self, t: TrackId, param: &str, at: Samples) {
        if !self.is_discrete(t, param) {
            return;
        }
        let lane = soundcraft_model::parse_auto_param(param).and_then(|p| self.engine.session().track(t)?.lane(&p));
        let Some(lane) = lane else { return };
        let held = lane.value_at(at, 0.0);
        if let Some(next) = lane.points.iter().find(|pt| pt.at > at).filter(|pt| pt.value != held && pt.at - 1 > at) {
            self.put_point(t, param, next.at - 1, held, i64::MIN);
        }
    }

    /// A plugin's delay changed since the last write, at `from`: the sound a lane acts on jumped on the timeline. The
    /// part it jumped over keeps the last value written; after a jump back, the part not heard yet gets the curve from
    /// before the pass again, for the ride to replace as it goes.
    fn follow_delays(&mut self, from: Samples) {
        if from == i64::MIN {
            return;
        }
        let keys: Vec<(TrackId, String)> = self.write_pass.writing.keys().cloned().collect();
        for key in keys {
            let Some(last) = self.write_pass.newest.get(&key).copied() else { continue };
            let (t, param) = &key;
            let now = self.heard(*t, param, from);
            // Another plugin came into the slot with its own lane.
            if now == last || self.write_pass.lanes_moved.get(&key) != Some(&self.lanes_moved(*t, param)) {
                continue;
            }
            let Some(p) = soundcraft_model::parse_auto_param(param) else { continue };
            let Some(held) = self.engine.session().track(*t).and_then(|tr| tr.lane(&p)).map(|l| l.value_at(last, 0.0)) else { continue };
            if now > last {
                self.put_point(*t, param, now, held, last);
            } else {
                let clear = serde_json::json!({"track": t.0, "param": param, "start": now, "end": last.saturating_add(1)});
                self.write_in_pass("automation.clear", &clear);
                // Back over the ride's start: its pin to the old curve went with the rest.
                if self.write_pass.began.get(&key).is_some_and(|began| now < *began) {
                    if now > 0
                        && let Some(curve) = self.curve_before(*t, param, now - 1)
                    {
                        self.put_point(*t, param, now - 1, curve, i64::MIN);
                    }
                    self.write_pass.began.insert(key.clone(), now);
                }
                self.put_point(*t, param, now, held, i64::MIN);
                let old = self.write_pass.writing.get(&key).map(|l| l.points.clone()).unwrap_or_default();
                for pt in old.iter().filter(|pt| pt.at > now && pt.at <= last) {
                    self.put_point(*t, param, pt.at, pt.value, i64::MIN);
                }
            }
            self.write_pass.newest.insert(key, now);
        }
    }

    /// Lanes no longer written while playing (a Touch fader let go): back to the curve they had
    /// before the pass, over [`TOUCH_RETURN`], and nothing after.
    fn release_lanes(&mut self, points: &[(TrackId, String, f32, soundcraft_model::AutomationMode)], pos: Samples, from: Samples) {
        let released: Vec<(TrackId, String)> =
            self.write_pass.writing.keys().filter(|(t, param)| !points.iter().any(|p| p.0 == *t && p.1 == *param)).cloned().collect();
        let glide = self.engine.session().sample_rate.samples(TOUCH_RETURN);
        for (t, param) in released {
            let at = self.heard(t, &param, pos);
            // A switch or a choice steps back at once: no glide through the values between.
            let back = at.saturating_add(if self.is_discrete(t, &param) { 1 } else { glide });
            if let (Some(held), Some(curve)) = (self.level_now(t, &param), self.curve_before(t, &param, back)) {
                self.put_point(t, &param, at, held, self.heard(t, &param, from));
                self.put_point(t, &param, back, curve, at);
                self.write_pass.newest.insert((t, param.clone()), at);
            }
            let key = (t, param);
            if let Some(lane) = self.write_pass.writing.remove(&key) {
                self.write_pass.returning.push((key, lane, back));
            }
        }
    }

    /// A locate while playing or the loop end at `step` cuts the Touch glides still running
    /// there: each holds the value it reached on the sample before `step` and steps back to the
    /// curve from before the pass at `step`, with that curve's points restored up to where the
    /// glide would have ended. Stop does so in [`Self::finish_pass`].
    fn cut_glides(&mut self, step: Samples) {
        for ((t, param), lane, back) in std::mem::take(&mut self.write_pass.returning) {
            self.cut_glide(t, &param, &lane, back, self.heard(t, &param, step));
        }
    }

    /// Cuts one Touch glide back to `lane` (the curve from before the pass) that would end at
    /// `back`, at `step`: see [`Self::cut_glides`]. Returns false if the glide had already ended.
    fn cut_glide(&mut self, t: TrackId, param: &str, lane: &soundcraft_model::AutomationLane, back: Samples, step: Samples) -> bool {
        let last = step.saturating_sub(1);
        let Some(p) = soundcraft_model::parse_auto_param(param).filter(|_| back >= step) else { return false };
        // Nothing is written for a send that was taken out during the pass: see [`Self::curve_before`].
        let Some(level) = self.level_before(t, param) else { return false };
        let reached = self.engine.session().track(t).and_then(|tr| tr.lane(&p)).map_or(level, |l| l.value_at(last, level));
        let clear = serde_json::json!({"track": t.0, "param": param, "start": step, "end": back.saturating_add(1)});
        self.write_in_pass("automation.clear", &clear);
        self.put_point(t, param, last, reached, i64::MIN);
        self.put_point(t, param, step, lane.value_at(step, level), i64::MIN);
        for pt in lane.points.iter().filter(|pt| pt.at > step && pt.at <= back) {
            self.put_point(t, param, pt.at, pt.value, i64::MIN);
        }
        true
    }

    /// Stop at `pos`: a lane let go of since the last write (still being written, but no longer
    /// touched) holds its value to `pos`, from `from`, so it then steps back like a Latch lane.
    fn release_at_stop(&mut self, points: &[(TrackId, String, f32, soundcraft_model::AutomationMode)], pos: Samples, from: Samples) {
        let released: Vec<(TrackId, String)> =
            self.write_pass.writing.keys().filter(|(t, param)| !points.iter().any(|p| p.0 == *t && p.1 == *param)).cloned().collect();
        for (t, param) in released {
            let at = self.heard(t, &param, pos);
            let after = at.saturating_add(1);
            if let Some(held) = self.level_now(t, &param) {
                self.put_point(t, &param, at, held, self.heard(t, &param, from));
            }
            if let Some(curve) = self.curve_before(t, &param, after) {
                self.put_point(t, &param, after, curve, i64::MIN);
            }
            self.write_pass.writing.remove(&(t, param));
        }
    }

    /// The loop wrapped: every lane being written holds its value to the loop's end; Touch and
    /// Latch lanes then step back to the curve they had there, and stop being written until touched
    /// again. A fader still held writes nothing more until it is let go. A Write lane starts afresh
    /// in the next round, so what plays before the loop stays as it was.
    fn end_round(&mut self, round: Range, from: Samples) {
        use soundcraft_model::AutomationMode as M;
        let mode = |s: &soundcraft_model::Session, t: TrackId| s.track(t).map(|tr| tr.mixer.automation_mode);
        self.forget_replaced_sends();
        let end = round.end;
        let mut keys: Vec<(TrackId, String, Samples)> =
            self.write_pass.writing.keys().map(|(t, param)| (*t, param.clone(), self.heard(*t, param, from))).collect();
        // What was still on its way to a fader at the wrap is heard after it, so this round goes on
        // to the loop's end, and the next one begins at its start.
        self.write_start = end;
        self.drop_replaced_params(end);
        keys.retain(|(t, param, _)| self.write_pass.writing.contains_key(&(*t, param.clone())));
        self.cut_glides(end);
        self.write_start = round.start;
        for (t, param, from) in keys {
            if let Some(held) = self.level_now(t, &param) {
                self.put_point(t, &param, end.saturating_sub(1).max(from), held, from);
            }
            if mode(self.engine.session(), t) == Some(M::Write) {
                self.hold_discrete(t, &param, end.saturating_sub(1).max(from));
            } else if let Some(curve) = self.curve_before(t, &param, end) {
                self.put_point(t, &param, end, curve, i64::MIN);
            }
            self.write_pass.writing.remove(&(t, param));
        }
        let s = self.engine.session();
        self.touched.retain(|t| mode(s, *t) == Some(M::Write));
        self.touched_sends.retain(|(t, _), _| mode(s, *t) == Some(M::Write));
        self.wrap_params();
        self.end_key_rest();
        self.write_pass.held_over_wrap = self.fader_held() && matches!(self.gesture, Some(Gesture::Fader { .. } | Gesture::SendFader { .. }));
    }

    /// The playhead leaves `at` while playing (a locate, Play From, or Play Edit or Half-Speed
    /// starting over): every lane being written holds its value to `at`, and Touch and Latch lanes
    /// step back there to the curve they had, as at a loop end; a Touch glide still running is cut
    /// there. Latch lanes stay latched: one written again after landing starts afresh from the
    /// curve as it is then, this pass's ride included, so Stop or a release later steps back to
    /// that ride instead of over it, and a span the locate skipped keeps the curve it had. Write
    /// lanes start afresh there too, so what plays before the landing point stays as it was.
    fn leave_pass(&mut self, at: Samples) {
        use soundcraft_model::AutomationMode as M;
        let mut from = std::mem::replace(&mut self.last_write_at, i64::MIN);
        self.follow_delays(from);
        // The loop wrapped since the last write: that round ends at the loop end first.
        if let Some(round) = self.play_loop.filter(|_| from != i64::MIN && at < from) {
            self.end_round(round, from);
            from = i64::MIN;
        }
        self.forget_replaced_sends();
        self.drop_replaced_params(at);
        self.cut_glides(at);
        let mode = |s: &soundcraft_model::Session, t: TrackId| s.track(t).map(|tr| tr.mixer.automation_mode);
        let keys: Vec<(TrackId, String)> = self.write_pass.writing.keys().cloned().collect();
        for (t, param) in keys {
            let (at, from) = (self.heard(t, &param, at), self.heard(t, &param, from));
            if let Some(held) = self.level_now(t, &param) {
                let last = at.saturating_sub(1);
                let writes_on = mode(self.engine.session(), t) == Some(M::Write);
                if writes_on || self.write_pass.began.get(&(t, param.clone())) == Some(&at) {
                    // A Write lane doesn't step back here; one that started on this very write has the
                    // sample before as its pin to the old curve.
                    self.put_point(t, &param, last.max(from), held, from);
                    if writes_on {
                        self.hold_discrete(t, &param, last.max(from));
                    }
                } else {
                    // The held value goes in the sample before `at`, which the step back keeps; a
                    // last write at `at` or `last` leaves nothing before it to erase.
                    self.put_point(t, &param, last, held, if from < last { from } else { i64::MIN });
                }
            }
            if mode(self.engine.session(), t) != Some(M::Write)
                && let Some(curve) = self.curve_before(t, &param, at)
            {
                self.put_point(t, &param, at, curve, i64::MIN);
            }
            self.write_pass.writing.remove(&(t, param));
        }
        self.end_key_rest();
    }

    /// Stop ended the pass at `pos`: Touch and Latch lanes step back to the curve they had just
    /// after it (a lane let go of since the last write too, and a Touch glide still running is cut
    /// there), and Write tracks switch to Latch so the next pass doesn't write over everything.
    fn finish_pass(&mut self, points: &[(TrackId, String, f32, soundcraft_model::AutomationMode)], pos: Samples, from: Samples) {
        use soundcraft_model::AutomationMode as M;
        self.release_at_stop(points, pos, from);
        // The sample after the one heard last, as for the lanes still written: soon after a start, `heard(pos + 1)`
        // can be that one still.
        for ((t, param), lane, back) in std::mem::take(&mut self.write_pass.returning) {
            let step = self.heard(t, &param, pos).saturating_add(1);
            self.cut_glide(t, &param, &lane, back, step);
        }
        let mut written = Vec::new();
        for (t, param, _, m) in points {
            let after = self.heard(*t, param, pos).saturating_add(1);
            if *m == M::Write {
                self.hold_discrete(*t, param, after - 1);
                if !written.contains(t) {
                    written.push(*t);
                }
            } else if let Some(curve) = self.curve_before(*t, param, after) {
                self.put_point(*t, param, after, curve, i64::MIN);
            }
        }
        for t in written {
            self.write_in_pass("mix.automation_mode", &serde_json::json!({"track": t.0, "mode": "latch"}));
        }
        self.touched.clear();
        self.touched_sends.clear();
        self.touched_pans.clear();
        self.settle_params();
        self.write_pass = crate::WritePass::default();
        self.engine.end_merge();
    }

    /// Where a pass that Record Ready starts records: the selection a Record that only armed was
    /// asked with, while the selection played is still the one it saw (see `record_ready_asked`).
    pub(super) fn record_ready_start(&self) -> Option<Range> {
        self.record_ready_asked.filter(|(_, seen)| *seen == soundcraft_engine::playback_range(self.engine.session())).map(|(asked, _)| asked)
    }

    /// A move of the playhead while the transport waits moves where the pass starts, as a new
    /// selection does: the selection a Record was asked with goes. Not a Return to Zero handled
    /// in the batch of that Record (`asked_here`): that is what the Record was asked before.
    fn forget_asked_start(&mut self, r: &TransportRequest, asked_here: bool) {
        if r.moves_playhead() && !asked_here {
            self.record_ready_asked = None;
        }
    }

    /// Record Ready ends behind a dialog whose answer replaces or closes the session (New
    /// Session, Open, the save question) and, while a pass waits for a note, while a session is
    /// being opened, so no note starts a pass into a session about to go. Without Wait for Note,
    /// Record Ready stays while a session is read: Play and Record are refused meanwhile. While a
    /// pass waits for a note, any other dialog that asks something (not the floating Strip
    /// Silence) ends it too: a note played into a dialog starts nothing. With Wait for Note off,
    /// Record Ready stays through other dialogs (New Tracks, the MIDI Input Filter), which change
    /// the setup the pass records with.
    pub(super) fn disarm_behind_dialog(&mut self) {
        if !self.record_ready() {
            return;
        }
        let modal = self.dialogs.open.as_ref().filter(|d| !d.floats());
        if modal.is_some_and(crate::dialogs::Dialog::replaces_session) || (modal.is_some() && self.waiting_for_note()) {
            self.disarm_record_ready("Record Ready off: a dialog opened.");
        } else if self.opening.busy() && self.waiting_for_note() {
            self.disarm_record_ready("Record Ready off: a session is being opened.");
        }
    }

    /// Play from the timeline selection (the edit selection while the two are linked), honouring loop playback and
    /// selection end. After Pause, continue from the playhead instead of restarting the selection.
    pub fn play_from_selection(&mut self) {
        let sel = soundcraft_engine::playback_range(self.engine.session());
        if self.engine.is_paused() {
            // Paused and the selection untouched since: continue from the playhead. A click or a new
            // range after the pause plays from there instead.
            self.resume_from_pause(self.paused_play_range.unwrap_or(sel));
        } else {
            self.play_range(sel);
        }
    }

    /// Play on from the paused playhead, in `sel` (the range that was playing at Pause, even when the
    /// insertion has since followed the playhead and the selection is only a point).
    fn resume_from_pause(&mut self, sel: Range) {
        let s = self.engine.session();
        let postroll = if s.edit.pre_post_roll { s.edit.post_roll } else { 0 };
        let looping = s.edit.loop_playback;
        let from = self.engine.transport.position.max(0);
        // A playhead past the end of the selection is outside its loop, which would send
        // the first block back to the loop start: play on from it without looping.
        let inside = !sel.is_empty() && from < sel.end;
        if looping && inside {
            self.start_play(from, None, Some(sel));
        } else if inside {
            self.start_play(from, Some(sel.end + postroll), None);
        } else {
            self.start_play(from, None, None);
        }
    }

    /// Play `sel` in a loop or to its end, or on from an insertion point.
    fn play_range(&mut self, sel: Range) {
        let s = self.engine.session();
        let preroll = if s.edit.pre_post_roll { s.edit.pre_roll } else { 0 };
        let postroll = if s.edit.pre_post_roll { s.edit.post_roll } else { 0 };
        if s.edit.loop_playback && !sel.is_empty() {
            // The pre-roll plays once, before the first round; each round goes from the selection
            // start to its end, without post-roll.
            self.start_play((sel.start - preroll).max(0), None, Some(sel));
        } else if !sel.is_empty() {
            self.start_play((sel.start - preroll).max(0), Some(sel.end + postroll), None);
        } else {
            self.start_play((sel.start - preroll).max(0), None, None);
        }
    }

    /// Move the transport to `at`. During a record pass, a loop pass too, this ends the pass
    /// here: the takes are what Stop here would leave (a full-speed pass in a line runs from the
    /// record start to this moment), and the transport plays on from `at` in a line, without the end or the
    /// loop the pass would have kept. Returns `Some` when it ended a pass: whether the transport
    /// was going round a loop.
    fn locate(&mut self, at: Samples) -> Option<bool> {
        // As for Play from a place: a punch in its tail is finished before the jump.
        if self.is_playing() {
            self.settle_take_tail();
            if !self.is_playing() {
                self.start_play(at, None, None);
                return None;
            }
        }
        // Going elsewhere ends the post-roll: its take stays.
        self.post_roll_take = None;
        let ended = self.engine.transport.recording.then_some(self.play_loop.is_some());
        if self.is_playing() {
            // The automation pass's lanes end where the playhead leaves (see `leave_pass`).
            self.leave_pass(self.engine.transport.position);
            // The locate command left a running pass's undo step open (see `Engine::execute`) for
            // `leave_pass` to close the departed ride in it; the pass goes on in a step of its own.
            self.engine.end_merge();
        }
        if ended.is_some() {
            let midi_pass = self.end_capture();
            self.finish_recording_at_locate(midi_pass);
        }
        // The selection the locate moved is the transport's, not one made during the pass.
        self.selection_cued = false;
        if self.is_playing() {
            if let Some(p) = &self.player {
                match ended {
                    Some(_) => {
                        soundcraft_mix::cue_streams(self.engine.session(), &[at]);
                        p.play(at, None, None);
                    }
                    None => {
                        // One round for both places, so the loop start keeps the destination's cue.
                        match self.play_loop.filter(|looped| looped.start != at) {
                            Some(looped) => soundcraft_mix::cue_streams(self.engine.session(), &[at, looped.start]),
                            None => soundcraft_mix::cue_streams(self.engine.session(), &[at]),
                        }
                        p.locate(at);
                        self.midi_playhead.located();
                    }
                }
            }
            // Ahead of the loop it goes round, Retrospective Record reads the playback in a line.
            self.retro.located(at);
            if let Some(sim) = &mut self.sim {
                if ended.is_some() {
                    *sim = (at, None, None);
                } else {
                    sim.0 = at;
                }
            }
            self.last_write_at = i64::MIN;
            self.write_start = at;
        }
        if ended.is_some() {
            self.play_loop = None;
        }
        self.engine.transport.position = at;
        // A locate moves the selection with it. When it landed on the selection start, the pause
        // ends: Play starts there in the normal way, with pre-roll and loop. Inside a range that
        // stayed selected, the pause goes on from the new place.
        if self.engine.transport.paused {
            let sel = soundcraft_engine::playback_range(self.engine.session());
            if sel.start == at {
                self.engine.transport.paused = false;
                self.engine.transport.paused_selection = None;
                self.paused_play_range = None;
            } else {
                self.engine.transport.paused_selection = Some(sel);
                // The pause now belongs to this selection, so a resume plays it, not the range
                // kept at the earlier Pause.
                self.paused_play_range = Some(sel);
            }
        }
        ended
    }

    /// Play from `at` while playing: the transport goes on from there.
    fn play_on_from(&mut self, at: Samples) {
        self.note_pass_leaving();
        // The pass's lanes end where the playhead leaves, as at a locate.
        self.leave_pass(self.engine.transport.position);
        // In the departed ride's own undo step, as at a locate.
        self.engine.end_merge();
        // A punch still in its tail takes in what was played up to its punch-out
        // until the tail ends: after the jump the input would hear `at` instead
        // and put it into the end of the punch. Finish it first, as a new pass
        // does (`start_play`).
        self.settle_take_tail();
        if !self.is_playing() {
            self.start_play(at, None, None);
            return;
        }
        // As at a locate.
        self.post_roll_take = None;
        // Playing on from `at` drops the end and loop of the earlier selection.
        self.collect_retro();
        let play = self.player.as_ref().and_then(|p| {
            soundcraft_mix::cue_streams(self.engine.session(), &[at]);
            p.play_numbered(at, None, None)
        });
        if play.is_some() {
            self.midi_playhead.located();
        }
        // What the audio engine took in before it applied the Play was played round the loop it
        // leaves.
        self.retro.relocate_after(at, None, play);
        if let Some(sim) = &mut self.sim {
            *sim = (at, None, None);
        }
        self.play_loop = None;
        self.play_end = None;
        self.auditioning = false;
        self.last_write_at = i64::MIN;
        self.write_start = at;
        self.engine.transport.position = at;
    }

    /// End a running record pass before the transport starts over from another place (Play Edit,
    /// Half-Speed, Play from a position), as at a locate: the takes run to this moment, and what
    /// plays next is not recorded.
    fn end_pass_before_starting_over(&mut self) {
        if !self.engine.transport.recording {
            return;
        }
        // The automation pass's lanes end here, in an undo step of their own.
        self.leave_pass(self.engine.transport.position);
        self.engine.end_merge();
        let midi_pass = self.end_capture();
        self.finish_recording_at_locate(midi_pass);
        // A selection made during the pass is where the transport may go now, not after Stop.
        self.selection_cued = false;
    }

    /// [`Self::locate`], then stop the transport there when that ended a record pass: any pass,
    /// or only one that was going round a loop when `loop_only`. `cue_after` is whether a `Cue`
    /// follows in the same batch: the selection its command set came after the stop, so the stop
    /// keeps it.
    fn locate_then_stop(&mut self, at: Samples, loop_only: bool, cue_after: bool) {
        if !loop_only && self.pass_ended && self.play_end.is_some() && !self.engine.transport.recording {
            self.selection_cued = true;
            self.stop_play();
            self.locate(at);
            return;
        }
        if !(self.engine.transport.recording && (self.play_loop.is_some() || !loop_only)) {
            self.locate(at);
            return;
        }
        // The transport stops before the takes are placed, as on Stop: a long take then plays
        // from its file, which the engine opens only once the transport no longer runs.
        if let Some(p) = &self.player {
            p.stop();
        }
        self.engine.transport.playing = false;
        // An automation pass ends here too, before the position moves on to `at`. The record pass
        // stops taking in first, as on Stop.
        let midi_pass = self.end_capture();
        self.write_automation();
        self.finish_recording_at_locate(midi_pass);
        self.locate(at);
        self.selection_cued = cue_after;
        // The pass was playing up to here, although the transport is marked as stopped already. Unlinked, a jump moves only the
        // selection that is played.
        let edit = &self.engine.session().edit;
        let selected = (!edit.link_timeline_edit).then_some(edit.selection);
        self.stop_transport(true, false);
        if let Some(selected) = selected {
            self.engine.session_mut().edit.selection = selected;
        }
    }

    /// Locate to zero, stopping there when that ended a record pass.
    fn return_to_zero(&mut self, cue_after: bool) {
        self.locate_then_stop(0, false, cue_after);
        // Decided here, after the earlier requests of this pass: only a stopped Return to Zero
        // brings the session start into view; playback keeps its view and follow.
        if !self.is_playing() && self.engine.session().edit.zoom.scroll > 0 {
            let _ = self.engine.execute("view.scroll", &json!({"to": 0}));
        }
    }

    /// `midi.audition` and `file.preview_audio` tell their callers whether anything can be heard: not
    /// with the silent clock, nor once the output has stopped. A preview isn't sent to a stalled
    /// output either; a note still is, so that its release arrives when the output asks again.
    pub(crate) fn sync_live_audio(&mut self) {
        self.engine.live_audio = self.player.as_ref().is_some_and(|p| !p.silent && !p.output_stopped());
        self.engine.output_stalled = self.player.as_ref().is_some_and(soundcraft_playback::Player::output_stalled);
    }

    /// Send the auditions `midi.audition` queued to the player now, without waiting for the next
    /// frame: the editor's piano keys and frets sound as they are pressed. Not while the player
    /// has an older session than the engine (a command just added the track, say): the audition
    /// would reach the audio thread before the session that has its track, so it waits for the
    /// frame's session update ([`Self::logic`]) to go after it.
    ///
    /// False when one of them did not fit in the player's audition queue and was dropped (the
    /// engine then releases every auditioned note); true when all went out, or they wait.
    pub(crate) fn forward_auditions(&mut self) -> bool {
        if self.engine.revision != self.last_rev {
            return true;
        }
        self.send_auditions()
    }

    /// Whether an audition queued now would go straight to the player: the player has the
    /// engine's session and no other transport request waits before it (a Stop asked for first
    /// has to reach the player first, or it would cancel the note).
    pub(crate) fn auditions_can_go_now(&self) -> bool {
        self.engine.revision == self.last_rev && self.engine.transport_requests.iter().all(|r| matches!(r, TransportRequest::Audition { .. }))
    }

    /// The frame's forward, after the transport and the session update: a note dropped here was
    /// told to its caller as pending, so the editor's lit key goes dark and the status says why.
    pub(crate) fn forward_auditions_in_frame(&mut self) {
        if !self.forward_auditions() {
            crate::panels::midi_editor::audition_dropped(self);
        }
    }

    fn send_auditions(&mut self) -> bool {
        let mut reqs = std::mem::take(&mut self.engine.transport_requests);
        let all = send_until_full(&mut reqs, |track, note, velocity| self.send_audition(track, note, velocity));
        // Nothing else adds requests meanwhile; keep any that came before, in order.
        reqs.append(&mut self.engine.transport_requests);
        self.engine.transport_requests = reqs;
        all
    }

    /// How many times the player has cancelled the auditions sent before a Play, Stop or Locate.
    fn audition_cuts(&self) -> Option<u64> {
        self.player.as_ref().map(soundcraft_playback::Player::audition_cuts)
    }

    /// The player cancelled the auditions sent before a Play, Stop or Locate since it had `cuts`, and
    /// reset the instruments: the ones still waiting (asked for before that command) go too, and
    /// the note the editor shows as sounding, sent or pending, is not heard any more, unless its
    /// note-on is among the `later` requests, asked for after that command: that one still
    /// reaches the player and has to be released.
    fn drop_cut_auditions(&mut self, cuts: Option<u64>, waiting: &mut Vec<TransportRequest>, later: &[TransportRequest]) {
        if self.audition_cuts() != cuts {
            waiting.clear();
            crate::panels::midi_editor::audition_cancelled(self, later);
        }
    }

    /// One audition to the player: `velocity` 0 releases `note`, no `note` releases them all.
    /// False when the player's queue was full and dropped it.
    fn send_audition(&self, track: soundcraft_model::TrackId, note: Option<u8>, velocity: u8) -> bool {
        use soundcraft_mix::AuditionEvent;
        let Some(p) = &self.player else { return true };
        let event = match note {
            Some(note) if velocity > 0 => AuditionEvent::On { note, velocity },
            Some(note) => AuditionEvent::Off { note },
            None => AuditionEvent::AllOff,
        };
        // A full queue makes the engine release every auditioned note: none is left sounding.
        p.audition(track, event)
    }

    /// Plays the file `file.preview_audio` opened, unless playback began meanwhile.
    #[cfg(not(target_arch = "wasm32"))]
    fn start_preview(&mut self, at: f64) {
        let Some(source) = self.engine.take_preview() else { return };
        let (path, downloads) = (source.path().to_owned(), source.downloads());
        let Some(p) = self.player.as_ref().filter(|p| !p.is_playing()) else {
            return self.ui.say(crate::localization::text("Stop playback to listen to a file.").to_owned());
        };
        // The output may have stopped since the command took the file, which is then not opened.
        if p.output_stopped() || p.output_stalled() {
            let stopped = "The audio output stopped. Use Reconnect audio device in Setup › Playback Engine.";
            return self.ui.say(crate::localization::text(stopped).to_owned());
        }
        // Before the first of it is heard.
        self.set_preview_sound(p);
        match p.preview(at, move |wanted| source.decoder(wanted)) {
            Ok(()) => {
                self.ui.say(previewing(&path));
                self.workspace.previewing = Some(path);
                self.workspace.downloading = downloads;
            }
            Err(e) => self.ui.say(crate::localized_format!("Preview failed: {error}", error = e)),
        }
    }

    /// The browser opens no files in place: `file.preview_audio` refuses before this.
    #[cfg(target_arch = "wasm32")]
    fn start_preview(&mut self, _: f64) {}

    pub(crate) fn stop_preview(&mut self) {
        if let Some(p) = &self.player {
            p.stop_preview();
        }
        if let Some(path) = self.workspace.previewing.take() {
            self.say_after_preview(&path, crate::localization::text("Preview stopped"));
        }
    }

    /// The Workspace window's level and Loop, for the preview under way and the next.
    fn set_preview_sound(&self, p: &soundcraft_playback::Player) {
        p.set_preview(crate::panels::workspace::gain(self.ui.workspace_volume), self.ui.workspace_loop);
    }

    /// Notices that the preview ended by itself: it played to its end, failed, or playback began.
    fn follow_preview(&mut self) {
        if let Some(p) = &self.player {
            self.set_preview_sound(p);
        }
        if self.player.as_ref().is_some_and(|p| p.preview_status().is_some()) {
            return;
        }
        let Some(path) = self.workspace.previewing.take() else { return };
        if let Some(e) = self.player.as_ref().and_then(soundcraft_playback::Player::take_preview_error) {
            // Auto Play passing over a file is no failure.
            #[cfg(not(target_arch = "wasm32"))]
            if soundcraft_engine::io::PreviewSource::left_online(&e) {
                let skipped = "Skipped: this file is kept online. Preview or import it to download it.";
                return self.ui.say(crate::localization::text(skipped).to_owned());
            }
            self.ui.say(crate::localized_format!("Preview failed: {error}", error = e));
        } else {
            self.say_after_preview(&path, crate::localization::text("Preview ended"));
        }
    }

    /// Says `message` in place of the line about the preview of `path`; a newer line stays.
    fn say_after_preview(&mut self, path: &std::path::Path, message: &str) {
        if self.ui.status == previewing(path) {
            self.ui.say(message.to_owned());
        }
    }

    /// Start a record pass with `over` as its choice over edit-locked clips. A pass that a Stop queued
    /// before this Record ended was finished with its own choice. A start that was refused leaves the choice as it was.
    fn start_record_pass(&mut self, over: soundcraft_engine::io::OverEditLocked, asked: Option<Range>) {
        self.start_recording(asked);
        if self.engine.transport.recording {
            self.engine.over_edit_locked = over;
        }
    }

    /// Play or Space from stop: in Record Ready it starts the pass, otherwise playback.
    fn play_request(&mut self) {
        if self.record_ready() {
            self.start_ready_pass(None);
        } else if !self.is_playing() {
            self.play_from_selection();
        }
    }

    /// Stop or Pause (`pause`), with `rest` asked for right after it. In Record Ready nothing
    /// played: it only disarms and says so, and the selection and the view stay.
    fn stop_request(&mut self, pause: bool, rest: &[TransportRequest]) {
        if self.record_ready() {
            // A preview or a held audition stops as with any Stop.
            if let Some(p) = &self.player {
                p.stop();
            }
            self.disarm_record_ready(if pause { "Record Ready off: Pause was pressed." } else { "Record Ready off: Stop was pressed." });
        } else if pause {
            self.pause_before(rest);
        } else {
            self.stop_before(rest);
        }
    }

    /// Record (`r`: `Record`, `RecordInto` or the Record buttons' `RecordReady`). From stop the
    /// buttons arm Record Ready, or disarm it again, and so do the record-now keys when the pass
    /// waits for a note (Wait for Note): the option decides how every record pass from stop
    /// begins, whichever control starts it. Otherwise they record as F12, Cmd+Space and
    /// `transport.record` do: from stop at once, while playing a punch in, while recording a punch out.
    fn record_request(&mut self, r: TransportRequest) {
        let (asked, over) = match r {
            TransportRequest::RecordInto(sel, over) => (Some(sel), over),
            TransportRequest::Record(over) => (None, over),
            _ => (None, self.engine.over_edit_locked),
        };
        if !self.engine.transport.recording && !self.is_playing() && (r == TransportRequest::RecordReady || self.pass_waits_for_note()) {
            if self.record_ready() {
                self.disarm_record_ready("Record Ready off: Record was pressed again.");
            } else {
                self.enter_record_ready();
                if self.record_ready() {
                    self.record_ready_asked = asked.map(|a| (a, soundcraft_engine::playback_range(self.engine.session())));
                }
            }
        } else if self.engine.transport.recording {
            // Punching out ends the take; while playing, the transport keeps
            // running, like QuickPunch. `finish_recording` places the take (once a
            // punch's tail is in) without touching playback.
            if self.is_playing() {
                self.punch_out_while_playing(std::time::Duration::ZERO, false);
            } else {
                self.stop_play();
            }
        } else {
            // `transport.record` was refused before it got here; the Record buttons are refused now.
            if r == TransportRequest::RecordReady && self.refuse_while_bouncing_or_opening() {
                return;
            }
            self.start_record_pass(over, asked);
        }
    }

    fn check_post_roll(&mut self) {
        if self.engine.transport.recording && self.punch.is_some() {
            let lag = self.player.as_ref().map_or(0, |p| p.heard_lag(self.engine.session().sample_rate.hz()));
            self.punch_out_for_post_roll(lag);
        }
    }

    /// A selected pass ends capture at punch-out. Only playback runs through
    /// post-roll. Loop recording has no play end, and a manual pass has no punch.
    fn punch_out_for_post_roll(&mut self, heard_lag: Samples) {
        // MIDI timestamps follow the output the performer hears. Audio alone
        // already accounts for the output delay in its input tail.
        let midi = self.taking_midi();
        let lag = if midi { heard_lag.max(0) } else { 0 };
        if self.engine.transport.recording
            && let (Some(punch), Some(end)) = (self.punch, self.play_end)
            && end > punch.end
            && self.engine.transport.position.saturating_sub(lag) >= punch.end
            && (!midi || self.player.as_ref().is_none_or(|p| p.midi_punch_read()))
            // A delay-compensated bus can still owe the last punched frames. The callback
            // caps each bus independently so earlier ones never record the post-roll.
            && self.bus_recorders.iter().all(|r| r.taken() >= punch.end.saturating_sub(self.record_start).max(0) as u64)
        {
            // Keep the entire planned range and let the normal input tail cover latency.
            self.pass_ended = true;
            let speed = self.player.as_ref().map_or(1.0, |p| p.speed());
            let elapsed = std::time::Duration::try_from_secs_f64(lag as f64 / (self.engine.session().sample_rate.as_f64() * f64::from(speed)))
                .unwrap_or_default();
            self.punch_out_while_playing(elapsed, true);
        }
    }

    /// Start keeping MIDI for Retrospective Record before placing the take, so
    /// notes played while it is being placed are kept too, as on a manual punch.
    fn punch_out_while_playing(&mut self, elapsed: std::time::Duration, post_roll: bool) {
        self.collect_retro();
        self.restart_retro_at_playhead();
        let midi_pass = self.end_capture_after(elapsed, post_roll);
        self.finish_recording(midi_pass);
    }

    /// Apply engine transport requests to the player and recorder, read back the position and refresh meters. A reset
    /// request also clears per-document capture, edit-gesture and meter state. First, the MIDI take
    /// follows the tracks put in or out of record during the pass.
    pub(crate) fn handle_transport(&mut self, dt: f32) {
        self.place_finished_pass();
        self.follow_midi_record_changes(true);
        // Before Play in Record Ready can start a pass behind a dialog opened last frame.
        self.disarm_behind_dialog();
        self.sync_live_audio();
        // A preview among the requests is for the folder a command turned to before it.
        crate::panels::workspace::follow_folder(self);
        let mut reqs = std::mem::take(&mut self.engine.transport_requests).into_iter();
        // Auditions go after the session update that follows ([`Self::forward_auditions`]): the
        // track they sound on may be new in it. A Play, Stop or Locate the player gets meanwhile
        // cancels those asked for before it, as it would have had they gone out first.
        let mut auditions = Vec::new();
        // Whether a Record of this batch kept the selection it was asked with (see `forget_asked_start`).
        let mut asked_here = false;
        let marker_shown = self.marker_shown.take();
        while let Some(r) = reqs.next() {
            let cuts = self.audition_cuts();
            let moved_stopped = r.moves_playhead() && !self.is_playing();
            self.forget_asked_start(&r, asked_here);
            let asked_before = self.record_ready_asked;
            // A command queued after this one in the same batch already set the selection.
            let cue_after = reqs.as_slice().iter().any(|q| matches!(q, TransportRequest::Cue(_)));
            match r {
                TransportRequest::ResetSession => {
                    // Nothing of the old document's take is placed in the new one.
                    self.take_plan = None;
                    self.record_ready_asked = None;
                    // The take belongs to the document it was recorded in, which is gone: the
                    // commands that replace it finish the take first (`ask_to_save`).
                    self.take_tail = None;
                    self.post_roll_take = None;
                    if let Some(p) = &self.player {
                        p.stop();
                        p.set_recording(false);
                        p.set_speed(1.0);
                        p.locate(self.engine.transport.position);
                        // Another document is another programme.
                        p.reset_loudness();
                    }
                    self.meter_snapshot.loudness = soundcraft_mix::Loudness::default();
                    self.sim = None;
                    self.auditioning = false;
                    self.play_end = None;
                    // The old capture belongs to the replaced document, never to the new one.
                    self.close_input_for_new_document();
                    self.collect_retro();
                    self.retro.clear();
                    self.bus_recorders.clear();
                    self.record_alignment_pending = false;
                    self.punch_tail_deadline = None;
                    self.punch = None;
                    self.selection_cued = false;
                    self.record_selection = None;
                    self.gesture = None;
                    self.touched.clear();
                    self.touched_sends.clear();
                    self.touched_pans.clear();
                    self.touched_params.clear();
                    self.editor_instrument_params.clear();
                    self.export_edits.clear();
                    self.write_pass = crate::WritePass::default();
                    self.last_write_at = i64::MIN;
                    self.edit_layout.follow_hold = false;
                    self.midi.resume_follow();
                    self.meters.clear();
                    self.main_meter = MeterDisplay::default();
                    self.listen_meter = MeterDisplay::default();
                    self.forget_record_ready();
                }
                TransportRequest::Play => self.play_request(),
                // Also while playing: the range's end or loop replaces the earlier one, as a restart from it does.
                TransportRequest::PlayRange(range) => {
                    // This playback does not record: say that Record Ready is over.
                    self.disarm_record_ready("Record Ready off: Play Timeline does not record.");
                    self.end_pass_before_starting_over();
                    self.play_range(range);
                }
                // In Record Ready the pass starts there, as Record from an insertion point there does.
                TransportRequest::PlayFrom(at) if self.record_ready() => self.start_ready_pass(Some(Range::point(at))),
                TransportRequest::PlayFrom(at) => {
                    self.end_pass_before_starting_over();
                    if self.playback_running() {
                        if self.player.as_ref().is_some_and(soundcraft_playback::Player::lost) {
                            let recording = self.engine.transport.recording;
                            // Stop first: finishing a recording sets its own status, which the
                            // Reconnect advice then replaces.
                            self.stop_play();
                            self.settle_take_tail();
                            let _ = self.refuse_on_lost_output(recording);
                            continue;
                        }
                        self.play_on_from(at);
                    } else {
                        self.start_play(at, None, None);
                    }
                }
                TransportRequest::Stop => {
                    self.drop_record_request();
                    self.stop_request(false, reqs.as_slice());
                }
                TransportRequest::Pause => {
                    self.drop_record_request();
                    self.stop_request(true, reqs.as_slice());
                }
                TransportRequest::TogglePlay if self.is_playing() => self.pause_before(reqs.as_slice()),
                TransportRequest::TogglePlay => self.play_request(),
                TransportRequest::Record(_) | TransportRequest::RecordInto(..) | TransportRequest::RecordReady => self.record_request(r),
                TransportRequest::CancelTake => {
                    self.cancel_take(reqs.as_slice());
                }
                // Recording goes on: the selection the command moved applies after Stop.
                TransportRequest::Cue(_) if self.engine.transport.recording => self.selection_cued = true,
                TransportRequest::Locate(at) | TransportRequest::Cue(at) => {
                    self.locate_showing(at, marker_shown);
                }
                // Rewind or Fast Forward that ends a pass stops a step away from the press.
                TransportRequest::Step(at) => self.locate_then_stop(at, false, cue_after),
                // Go to End stops at the end after a loop pass; after a pass in a line it plays on.
                TransportRequest::GoToEnd(at) => self.locate_then_stop(at, true, cue_after),
                // Asked here, not when the command ran: a Record queued just before has started
                // its pass by now.
                TransportRequest::ReturnToZero => self.return_to_zero(cue_after),
                TransportRequest::PlaySelection => {
                    // This playback does not record: say that Record Ready is over.
                    self.disarm_record_ready("Record Ready off: Play Edit does not record.");
                    self.end_pass_before_starting_over();
                    // A range plays once and stops at its end; an insertion point plays on from
                    // there, as Play does.
                    let sel = self.engine.session().edit.selection;
                    let end = (!sel.is_empty()).then_some(sel.end);
                    self.start_play(sel.start, end, None);
                }
                TransportRequest::AuditionRange(range) => self.start_audition(range),
                // A pass cannot record at half speed yet: Record Ready stays for Play, and says so (as
                // `transport.half_speed` does once Record Ready is on; this one was queued after a
                // Record button in the same batch).
                TransportRequest::HalfSpeed if self.record_ready() => self.ui.say(half_speed_refused()),
                TransportRequest::HalfSpeed => {
                    // The take ends before the speed changes: it was played at the earlier one.
                    self.end_pass_before_starting_over();
                    // A punch in its tail was played at the earlier speed too.
                    self.settle_take_tail();
                    if let Some(p) = &self.player {
                        p.set_speed(0.5);
                    }
                    self.play_from_selection();
                }
                TransportRequest::Scrub(at) => self.engine.transport.position = at,
                // The external MIDI output ports get a Note-Off per held note, then sustain up,
                // All Notes Off and All Sound Off on every channel. (Instrument plug-ins release
                // their notes on Stop and on a locate.)
                TransportRequest::AllNotesOff => {
                    if let Some(p) = &self.player {
                        p.midi_output_panic();
                    }
                }
                TransportRequest::Audition { track, note, velocity } => auditions.push(TransportRequest::Audition { track, note, velocity }),
                // One that a later request of this batch ends anyway opens no file.
                TransportRequest::Preview { .. } if reqs.as_slice().iter().any(ends_preview) => {
                    #[cfg(not(target_arch = "wasm32"))]
                    drop(self.engine.take_preview());
                }
                TransportRequest::Preview { at, .. } => self.start_preview(at),
                TransportRequest::PreviewStop => self.stop_preview(),
            }
            asked_here |= self.record_ready_asked.is_some() && self.record_ready_asked != asked_before;
            self.drop_cut_auditions(cuts, &mut auditions, reqs.as_slice());
            if moved_stopped {
                crate::panels::midi_editor::audition_located(self, &mut auditions, reqs.as_slice());
            }
        }
        self.end_record_ready_without_track();
        auditions.append(&mut self.engine.transport_requests);
        self.engine.transport_requests = auditions;
        self.follow_preview();
        // The take's measured place goes into its autosaved plan as soon as it is known.
        self.follow_record_offset();
        // Read back the position.
        if let Some(p) = &self.player {
            let playing = p.is_playing();
            let ended = self.engine.transport.playing && !playing;
            if ended {
                p.set_speed(1.0);
            }
            if self.engine.transport.playing {
                self.engine.transport.position = p.position();
                // As `note_pass_at`, which can't be called while the player is borrowed.
                let at = self.engine.transport.position;
                self.punch_reached |= self.engine.transport.recording && self.punch.is_some_and(|r| at >= r.start);
            }
            let now = self.uptime;
            let meter_interval = if self.ui.window == MainWindow::Mix { 1.0 / 60.0 } else { 1.0 / 20.0 };
            if now - self.last_meter_poll >= meter_interval {
                let fresh = p.take_meters(&mut self.meter_snapshot);
                age_meters(&mut self.meter_snapshot, fresh, now, &mut self.last_meter_block);
                self.last_meter_poll = now;
            }
            let snap = &self.meter_snapshot;
            for (id, m) in &snap.tracks {
                let d = self.meters.entry(*id).or_default();
                feed_meter(d, m.peak, &m.peaks, m.gain_reduction_db, dt);
                feed_inserts(d, Some(m), open_gates(self.engine.session(), &self.ui.plugin_windows, *id), dt);
                if m.plugin_failures.count != d.plugin_failures {
                    d.plugin_failures = m.plugin_failures.count;
                    if let Some(msg) = failed_plugin_status(self.engine.session(), *id, m.plugin_failures.last) {
                        self.ui.status = msg;
                    }
                }
            }
            feed_meter(&mut self.main_meter, snap.main.peak, &snap.main.peaks, 0.0, dt);
            let listen = snap.listen.0;
            feed_meter(&mut self.listen_meter, [listen[0], listen[1]], &listen, 0.0, dt);
            if ended && !self.waiting_for_punch_tail(now) {
                self.pass_ended |= self.engine.transport.recording;
                self.stop_play_unasked();
            }
        } else {
            self.advance_simulated_playback(dt);
        }
        self.check_post_roll();
        if !self.meters_live() {
            for (id, d) in &mut self.meters {
                feed_meter(d, [0.0, 0.0], &[], 0.0, dt);
                feed_inserts(d, None, open_gates(self.engine.session(), &self.ui.plugin_windows, *id), dt);
            }
            feed_meter(&mut self.main_meter, [0.0, 0.0], &[], 0.0, dt);
            feed_meter(&mut self.listen_meter, [0.0, 0.0], &[], 0.0, dt);
        }
    }

    fn advance_simulated_playback(&mut self, dt: f32) {
        if let Some((pos, end, looped)) = &mut self.sim {
            let sr = self.engine.session().sample_rate.as_f64();
            *pos = pos.saturating_add((f64::from(dt) * sr) as i64);
            if let Some(l) = looped
                && *pos >= l.end
            {
                *pos = l.start;
            }
            let finished = end.filter(|&end| *pos >= end);
            self.engine.transport.position = if self.auditioning { finished.unwrap_or(*pos) } else { *pos };
            self.note_pass_at(self.engine.transport.position);
            if finished.is_some() {
                self.pass_ended |= self.engine.transport.recording;
                self.stop_play();
            }
        }
    }
}

/// A take's input offset: that of the first input channel it records. A take is moved as one, so
/// one whose channels lie in ranges with different offsets follows its first channel.
fn take_input_offset(offsets: &[crate::input_offsets::InputOffset], inputs: &[usize]) -> Samples {
    inputs.first().map_or(0, |&channel| crate::input_offsets::offset_for(offsets, channel))
}

/// The smallest input offset among `plan`'s takes: the one that places a take earliest.
fn earliest_input_offset(plan: &soundcraft_engine::io::Recording) -> Samples {
    plan.takes.iter().map(|t| t.input_offset).min().unwrap_or(0)
}

/// An input offset stored in a take (`Take::input_offset`), which [`SoundApp::placed_input_offset`]
/// scaled by the take `speed` (`placed_input_offset`), as the time it stands for again: session
/// samples at normal speed, as the record offset is kept. The inverse of that scaling; a speed of
/// 0 or less leaves it as is.
fn input_offset_time(placed: Samples, speed: f64) -> Samples {
    if speed > 0.0 { soundcraft_time::to_samples(placed as f64 / speed) } else { placed }
}

/// What the status line says about the takes a record pass held because they would change an
/// edit-locked clip, and where they are.
pub(super) fn held_takes_status(locked: &soundcraft_engine::io::LockedTakes) -> String {
    let tracks: std::collections::BTreeSet<_> = locked.held.iter().map(|h| h.track).collect();
    let mut text = crate::localized_format!("{} take(s) not placed: they would change an edit-locked clip", tracks.len());
    text += crate::localization::text(" (they stay in the Clip List)");
    text
}

/// How long the input's callbacks are taken to be before it has run one: 10 ms, WASAPI's shared
/// mode period.
const DEFAULT_INPUT_PERIOD: std::time::Duration = std::time::Duration::from_millis(10);

/// How often a punch tail past its time looks again for the input it still waits for.
const TAIL_POLL: std::time::Duration = std::time::Duration::from_millis(2);

/// The devices' round trip, output plus input latency, when both are reported and it is under a
/// second: the punch-out waits for it (`punch_tail`) and placement uses it (`placement_offset`).
/// A longer one is not sized into a tail, so it does not place the take either.
fn device_round_trip(output: Option<std::time::Duration>, input: Option<std::time::Duration>) -> Option<std::time::Duration> {
    output.zip(input).map(|(o, i)| o + i).filter(|rt| *rt < std::time::Duration::from_secs(1))
}

/// The punch range `punch` ended by a punch-out or Stop while the output had rendered up to
/// `rendered`, `behind` samples ahead of what was heard then: it ends where it was heard, empty
/// when that was before the punch-in, also when the output had not reached the punch-in yet (a
/// Stop in the pre-roll: no record offset may then move pre-roll audio, or what the input took in
/// after the Stop, into the range). `None` when it was heard past its end.
fn punch_cut(punch: Range, rendered: Samples, behind: Samples) -> Option<Range> {
    let heard = rendered.saturating_sub(behind.max(0)).max(punch.start);
    (heard < punch.end).then(|| Range::new(punch.start, heard))
}

/// The session samples a take's first sample, captured at `captured`, precedes the record start by,
/// which was `heard` with the timeline running at `speed`: at half speed it moves half as far in
/// the time between the two. `None` from a second between them on.
fn timed_offset(
    heard: soundcraft_playback::latency::Moment,
    captured: soundcraft_playback::latency::Moment,
    rate: f64,
    speed: f64,
    round_trip: Option<std::time::Duration>,
) -> Option<Samples> {
    let moved = rate * speed;
    let offset = soundcraft_playback::latency::placement_offset(heard, captured, moved, round_trip);
    ((offset.unsigned_abs() as f64) < moved).then_some(offset)
}

/// How long the input keeps recording after a punch-out: the devices' reported round trip plus
/// the main mix's delay `compensation`, the time the last punched sample takes from the mix
/// through the output back to the input, and a negative `record_offset` (session samples at
/// `rate`), which places the take earlier by as much again. The round trip counts only with both
/// latencies (the take is otherwise placed without it) and under a second, as placement takes
/// it; the compensation always counts, as placement always moves the take by it. `None` when
/// there is nothing to wait for.
fn punch_tail(
    output: Option<std::time::Duration>,
    input: Option<std::time::Duration>,
    compensation: std::time::Duration,
    record_offset: Samples,
    rate: f64,
) -> Option<std::time::Duration> {
    let round_trip = device_round_trip(output, input).unwrap_or_default() + compensation;
    let earlier = std::time::Duration::try_from_secs_f64(record_offset.min(0).unsigned_abs() as f64 / rate.max(1.0)).unwrap_or_default();
    Some(round_trip + earlier).filter(|wait| !wait.is_zero())
}

/// The merge key that makes an automation pass, and what is dragged during it, one undo step.
pub(crate) const PASS: &str = "automation_pass";

/// Seconds a lane let go of in Touch takes to glide back to the curve it had before the pass.
const TOUCH_RETURN: f64 = 0.25;

/// The id of the automation lane of send `slot`'s level.
fn send_lane(slot: usize) -> String {
    let letter = u8::try_from(slot).ok().and_then(|s| b'a'.checked_add(s)).map_or('?', char::from);
    format!("send_{letter}_level")
}

#[cfg(test)]
mod bus_take_tests;

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// Where the MIDI of a pass in a line over `range` goes.
    fn in_a_line(range: Range) -> soundcraft_engine::io::MidiTakePlace {
        soundcraft_engine::io::MidiTakePlace { lead_in: None, range, pass: soundcraft_engine::io::MidiPass::Linear }
    }

    /// Two rounds of a one-second loop, and Stop as the third one starts: both rounds stay whole.
    #[test]
    fn stopping_loop_record_early_in_a_round_keeps_the_finished_rounds() {
        let dir = std::env::temp_dir().join(format!("soundcraft-loop-stop-{}", std::process::id()));
        let mut kept = Vec::new();
        for (n, into_round) in [480, 0].into_iter().enumerate() {
            let file = dir.join(format!("take-{n}.wav"));
            write_wav(&file, 2 * 48_000 + into_round);
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
            app.run("options.loop_record", json!({"value": true})).unwrap();
            app.run("edit.select", json!({"start": 48_000, "end": 96_000})).unwrap();
            let track = app.engine.session().tracks[0].id;
            app.begin_recording(vec![soundcraft_engine::io::Take { track, path: file.clone(), channels: 1, bus: false, input_offset: 0 }], None);
            app.engine.transport.position = 48_000 + into_round as i64;
            app.stop_play();
            let s = app.engine.session();
            // Each round is a take of its own in the Clip List; the last one is on the track. The
            // recorded file, which its clip is cut from, is listed too.
            let takes: Vec<_> = s.sources.iter().filter(|x| x.name != format!("take-{n}")).map(|x| x.frames).collect();
            let lists = &s.track(track).unwrap().playlists;
            let clips: Vec<_> = lists.iter().flat_map(|p| p.clips.iter().map(|c| (c.start, c.length))).collect();
            kept.push((takes, clips, file.exists()));
        }
        let _ = std::fs::remove_dir_all(&dir);
        let whole = (vec![48_000; 2], vec![(48_000, 48_000)], true);
        assert_eq!(kept, [whole.clone(), whole]);
    }

    /// Play and a record pass that starts act on what the status line said about the audio
    /// devices: neither writes a line of its own, and the hold on MIDI news ends with them.
    #[test]
    fn play_and_record_end_the_hold_of_an_audio_device_problem() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.say_audio_problem("Audio input: the input is unavailable".into(), false);
        app.start_play(0, None, None);
        assert!(app.audio_problem.is_none(), "Play");
        app.stop_play();
        app.say_audio_problem("Audio input: the input is unavailable".into(), false);
        app.begin_recording(Vec::new(), None);
        assert!(app.audio_problem.is_none(), "Record");
    }

    /// The Model 12 at 1 kHz, 100 frames a block, 12 channels: In 1 exact zeros (unused, as the
    /// Model 12 delivers them), In 3 a noise floor, In 5 `in5`.
    fn model12(r: &soundcraft_playback::record::Recorder, in5: f32, blocks: usize) {
        let mut block = vec![0.0f32; 100 * 12];
        for frame in block.as_chunks_mut::<12>().0 {
            frame[2] = 3e-5;
            frame[4] = in5;
        }
        for _ in 0..blocks {
            r.listen_for_test(&block);
        }
    }

    /// An armed input that goes dead mid-take while the device runs on (a cable pulled, the
    /// interface unplugged under ASIO4ALL) is said within a second or so, not after the take; the
    /// status goes when its signal returns; a take it recorded only exact zeros into is named when
    /// the take ends; and In 1, exact zeros but recorded by no track, is never named.
    #[test]
    fn an_armed_input_that_goes_silent_is_said_while_recording_and_named_after_the_take() {
        use soundcraft_model::{ChannelFormat, Route, TrackKind};
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::services::Services::default());
        let s = app.engine.session_mut();
        for input in ["In 5", "In 3"] {
            let id = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
            let t = s.track_mut(id).unwrap();
            t.mixer.input = Route::Hardware(input.into());
            t.mixer.record_arm = true;
        }
        app.recorder = Some(soundcraft_playback::record::Recorder::detached("Model 12", 1_000, 12));
        app.start_recording(None);
        assert!(app.engine.transport.recording, "{}", app.ui.status);
        let said = "Audio input “Model 12”: In 5 delivers only silence. Check the cable or the interface.";
        model12(app.recorder.as_ref().unwrap(), 0.5, 5);
        app.watch_signal();
        assert_ne!(app.ui.status, said);
        model12(app.recorder.as_ref().unwrap(), 0.0, 9);
        app.watch_signal();
        assert_ne!(app.ui.status, said, "900 ms is not yet a second");
        model12(app.recorder.as_ref().unwrap(), 0.0, 1);
        app.watch_signal();
        assert_eq!(app.ui.status, said);
        assert_eq!(app.ui.announcement, said, "a screen reader hears it too");
        model12(app.recorder.as_ref().unwrap(), 0.25, 1);
        app.watch_signal();
        assert_eq!(app.ui.status, "", "the signal returned");
        model12(app.recorder.as_ref().unwrap(), 0.0, 10);
        app.watch_signal();
        assert_eq!(app.ui.status, said, "not sticky: said again");
        app.finish_recording(None);
        assert!(app.ui.status.starts_with("Recorded 2 clip(s)"), "{}", app.ui.status);
        assert!(!app.ui.status.contains("only silence"), "In 5 delivered into the take: {}", app.ui.status);
        // A take In 5 delivered only exact zeros into, from its first frame to its last. From stop:
        // without Punch Recording, Record while playing does not punch audio in.
        app.stop_play();
        app.start_recording(None);
        assert!(app.engine.transport.recording, "{}", app.ui.status);
        model12(app.recorder.as_ref().unwrap(), 0.0, 12);
        app.watch_signal();
        assert_eq!(app.ui.status, said);
        app.finish_recording(None);
        assert_eq!(
            app.ui.status,
            "Recorded 2 clip(s), but In 5 recorded only silence (every sample exactly zero). Check the cable or the interface."
        );
        assert!(!app.ui.status.contains("In 1"));
    }

    /// A punch keeps only its punch range: an input that delivered a signal in the pre-roll and
    /// only exact zeros through the punch recorded a silent clip, and the take's notice names it.
    /// One with a signal in the punch is not named, however silent its pre-roll.
    #[test]
    fn a_punch_names_an_input_silent_in_what_the_take_keeps() {
        use soundcraft_model::{ChannelFormat, Route, TrackKind};
        for (pre_roll, punch, named) in [(0.5, 0.0, true), (0.0, 0.5, false)] {
            // Each case from stop, so each records the punch it describes.
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::services::Services::default());
            let rate = app.engine.session().sample_rate.hz();
            let s = app.engine.session_mut();
            for input in ["In 5", "In 3"] {
                let id = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
                let t = s.track_mut(id).unwrap();
                t.mixer.input = Route::Hardware(input.into());
                t.mixer.record_arm = true;
            }
            // A punch of 1000 samples at 2000 with 1000 samples of pre-roll: recording starts at 1000.
            s.edit.selection = Range::new(2_000, 3_000);
            s.edit.pre_post_roll = true;
            s.edit.pre_roll = 1_000;
            s.edit.post_roll = 0;
            app.recorder = Some(soundcraft_playback::record::Recorder::detached("Model 12", rate, 12));
            app.start_recording(None);
            assert!(app.engine.transport.recording, "{}", app.ui.status);
            assert_eq!(app.punch, Some(Range::new(2_000, 3_000)), "a punch, pre-roll {pre_roll}");
            model12(app.recorder.as_ref().unwrap(), pre_roll, 10);
            model12(app.recorder.as_ref().unwrap(), punch, 11);
            app.finish_recording(None);
            assert!(app.ui.status.starts_with("Recorded 2 clip(s)"), "{}", app.ui.status);
            let said = app.ui.status.ends_with(", but In 5 recorded only silence (every sample exactly zero). Check the cable or the interface.");
            assert_eq!(said, named, "In 5 {pre_roll} in the pre-roll, {punch} in the punch: {}", app.ui.status);
            assert!(!app.ui.status.contains("In 3"), "In 3 has its floor: {}", app.ui.status);
        }
    }

    /// Stop that can't read a take recorded into a Media Folder (its drive went away as the
    /// recorder finished) keeps the take's plan: the autosave after it holds the plan though
    /// nothing else changed, and the next launch places the take once, where it was recorded.
    #[test]
    fn a_media_folder_take_stop_cant_read_is_placed_at_the_next_launch() {
        stop_an_unread_take_then_relaunch(false, false);
    }

    /// The same after Stop and then SoundCraft's own Quit, which lets unsaved edits go: the plan
    /// of the unread take isn't an edit and stays for the next launch.
    #[test]
    fn a_media_folder_take_stop_cant_read_outlives_quit() {
        stop_an_unread_take_then_relaunch(true, false);
    }

    #[test]
    fn a_media_folder_take_stop_cant_read_outlives_switching_sessions() {
        stop_an_unread_take_then_relaunch(false, true);
    }

    fn stop_an_unread_take_then_relaunch(quit: bool, switch: bool) {
        use soundcraft_engine::io::{Recording, Take};
        let dir = std::env::temp_dir().join(format!("soundcraft-stop-unread-take-{quit}-{switch}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (media, root, song) = (dir.join("Stage"), dir.join("Autosave"), dir.join("Song.scraft"));
        std::fs::create_dir_all(&media).unwrap();
        let launch = || {
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            app.autosave_dir = Some(root.clone());
            app.run("media.configure", json!({"enabled": true, "folders": [media], "record_to": media})).unwrap();
            app
        };
        let mut app = launch();
        app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
        let track = app.engine.session().tracks[0].id;
        app.run("session.save_as", json!({"path": song})).unwrap();
        let take = soundcraft_engine::io::take_into(&media, std::path::Path::new("Vox_01.wav"));
        let audio: Vec<f32> = (0..1_000).map(|i| i as f32 / 1_000.0).collect();
        let header = soundcraft_engine::io::take_header(&take, 48_000, 1, 1_000).unwrap();
        std::fs::write(&take, [header, audio.iter().flat_map(|v| v.to_le_bytes()).collect()].concat()).unwrap();
        let plan = Recording {
            start: 120,
            pass: None,
            punch: None,
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![Take { track, path: take.clone(), channels: 1, bus: false, input_offset: 0 }],
            new_playlists: false,
            placed: Vec::new(),
        };
        app.record_start = 120;
        app.take_plan = Some(plan.clone());
        app.start_play(120, None, None);
        app.engine.transport.recording = true;
        let aside = dir.join("aside.wav");
        std::fs::rename(&take, &aside).unwrap();
        app.stop_play();
        std::fs::rename(&aside, &take).unwrap();
        assert!(app.engine.session().track(track).unwrap().clips().is_empty() && !app.engine.is_dirty());
        assert_eq!(app.take_plan, Some(plan), "the plan outlives Stop");
        app.autosave_changes();
        app.autosaver.as_ref().unwrap().flush().unwrap();
        let plans = std::fs::read_dir(&root).unwrap().flatten().filter(|d| d.path().join("recording.json").is_file()).count();
        assert_eq!(plans, 1, "the autosave after Stop holds the plan");
        if quit {
            // The Quit menu item's own path: nothing to save, so it quits at once.
            crate::dialogs::run_or_ask(&mut app, "app.quit", json!({})).unwrap();
            assert!(app.quit_requested && app.dialogs.open.is_none());
        }
        if switch {
            // A successful save must not delete the recovery plan either.
            app.run("session.save", json!({})).unwrap();
            app.autosaver.as_ref().unwrap().flush().unwrap();
            assert!(std::fs::read_dir(&root).unwrap().flatten().any(|entry| entry.path().join("recording.json").is_file()));
            let before = app.engine.path.clone();
            // An autosave that can't be written (a folder where its plan file goes): the plan can't
            // be kept, so no switch.
            let plan_file = std::fs::read_dir(&root).unwrap().flatten().map(|d| d.path().join("recording.json")).find(|p| p.is_file()).unwrap();
            let saved_plan = std::fs::read(&plan_file).unwrap();
            std::fs::remove_file(&plan_file).unwrap();
            std::fs::create_dir(&plan_file).unwrap();
            assert!(app.run("session.new", json!({})).is_err(), "cannot switch if the unplaced take cannot be saved");
            assert_eq!(app.engine.path, before);
            assert!(app.take_plan.is_some());
            std::fs::remove_dir(&plan_file).unwrap();
            std::fs::write(&plan_file, saved_plan).unwrap();
            app.run("session.new", json!({})).unwrap();
            assert!(app.take_plan.is_none(), "the replacement must not inherit the old track IDs");
            app.autosaver.as_ref().unwrap().flush().unwrap();
        } else {
            app.close_autosave();
        }

        let mut next = launch();
        let left = soundcraft_engine::autosave::leftovers(&root);
        assert!(left.len() == 1 && left[0].recording, "{left:?}");
        next.recover(&left[0]);
        let clips: Vec<_> = next.engine.session().track(track).unwrap().clips().iter().map(|c| (c.start, c.length)).collect();
        let s = next.engine.session();
        let heard = s.sources.iter().map(|src| s.pool.get(src.id).unwrap().buffer.channels[0].clone()).collect::<Vec<_>>();
        // (the recovered session's own autosave is held by `next`)
        let rest = soundcraft_engine::autosave::leftovers(&root);
        // Quitting the recovered session, which holds no plan any more, drops its unsaved edits
        // as Quit always does: nothing is offered to place the take a second time.
        let after_quit = quit.then(|| {
            next.run("app.quit", json!({})).unwrap();
            next.close_autosave();
            soundcraft_engine::autosave::leftovers(&root)
        });
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(clips, [(120, 1_000)], "placed once, where it was recorded");
        assert_eq!(heard, [audio]);
        assert!(rest.is_empty(), "the plan is given up once placed: {rest:?}");
        assert!(after_quit.as_ref().is_none_or(|left| left.is_empty()), "{after_quit:?}");
    }

    /// With no autosave folder nothing can keep the plan of a take Stop couldn't read: a session
    /// switch gives it up, with a status that says so, instead of being refused for good.
    #[test]
    fn without_an_autosave_folder_a_waiting_take_does_not_block_a_session_switch() {
        use soundcraft_engine::io::{Recording, Take};
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.autosave_dir = None;
        app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
        let track = app.engine.session().tracks[0].id;
        app.take_plan = Some(Recording {
            start: 0,
            pass: None,
            punch: None,
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![Take { track, path: std::path::PathBuf::from("Vox_01.wav"), channels: 1, bus: false, input_offset: 0 }],
            new_playlists: false,
            placed: Vec::new(),
        });
        app.run("session.new", json!({"replace": true})).unwrap();
        assert!(app.take_plan.is_none());
    }

    /// Stop leaves the files of a long take in a Media Folder to a thread, which reads them whole:
    /// its plan stays autosaved, and the take is placed when that is done, or as soon as something
    /// needs the session with it.
    #[test]
    fn a_long_media_folder_take_is_finished_in_the_background() {
        use soundcraft_engine::io::{Recording, Take};
        for needed in [
            None,
            Some("trouble"),
            Some("edit.copy"),
            Some("session.save"),
            Some("edit.undo"),
            Some("app.quit"),
            Some("track.playlist_new"),
            Some("edit.select_all"),
            Some("transport.go_to_end"),
            Some("history"),
        ] {
            let dir = std::env::temp_dir().join(format!("soundcraft-stop-long-take-{needed:?}-{}", std::process::id()).replace(['"', '(', ')'], ""));
            let _ = std::fs::remove_dir_all(&dir);
            let (media, song) = (dir.join("Stage"), dir.join("Song.scraft"));
            std::fs::create_dir_all(&media).unwrap();
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            app.autosave_dir = Some(dir.join("Autosave"));
            app.run("media.configure", json!({"enabled": true, "folders": [media], "record_to": media})).unwrap();
            app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
            let track = app.engine.session().tracks[0].id;
            // A later step than the track's, for Undo History to go back past.
            app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
            app.run("session.save_as", json!({"path": song})).unwrap();
            let take = soundcraft_engine::io::take_into(&media, std::path::Path::new("Vox_01.wav"));
            let frames = FINISH_IN_BACKGROUND / 4;
            let header = soundcraft_engine::io::take_header(&take, 48_000, 1, frames).unwrap();
            let len = header.len() as u64 + frames * 4;
            std::fs::write(&take, header).unwrap();
            std::fs::OpenOptions::new().write(true).open(&take).unwrap().set_len(len).unwrap();
            let plan = Recording {
                start: 120,
                pass: None,
                punch: None,
                placement_offset: 0,
                record_offset: 0,
                rate: 48_000,
                takes: vec![Take { track, path: take.clone(), channels: 1, bus: false, input_offset: 0 }],
                new_playlists: false,
                placed: Vec::new(),
            };
            app.take_plan = Some(plan.clone());
            app.start_play(120, None, None);
            app.engine.transport.recording = true;
            if needed == Some("trouble") {
                app.input_failed(soundcraft_playback::record::Trouble::Device("“Mic In” is unavailable".into()));
            } else {
                app.stop_play();
            }
            let clips = |app: &SoundApp| app.engine.session().track(track).unwrap().clips().iter().map(|c| (c.start, c.length)).collect::<Vec<_>>();
            assert!(app.finishing.is_some() && clips(&app).is_empty(), "Stop doesn't wait for the take");
            assert_eq!(app.take_plan, Some(plan), "a crash now still recovers it");
            assert!(app.has_unsaved_changes());
            match needed {
                Some("app.quit") => assert!(crate::dialogs::ask_to_save(&mut app, "app.quit", &json!({})), "Quit asks about the take"),
                // An edit comes after the take: it goes where it was recorded, and Undo takes back
                // the edit first.
                Some("track.playlist_new") => {
                    app.run("track.playlist_new", json!({"track": track})).unwrap();
                    assert!(app.finishing.is_none() && clips(&app).is_empty());
                    app.run("edit.undo", json!({})).unwrap();
                }
                Some("edit.copy") => {
                    app.run("edit.copy", json!({"tracks": [track], "start": 120, "end": 1_120})).unwrap();
                    assert!(app.engine.clipboard.tracks.iter().flatten().next().is_some(), "Copy finds the take");
                }
                Some("edit.select_all") => {
                    app.run("edit.select_all", json!({})).unwrap();
                    assert_eq!(app.engine.session().edit.selection.end, 120 + frames as i64, "a bounce of the selection has the whole take");
                }
                Some("transport.go_to_end") => {
                    app.run("transport.go_to_end", json!({})).unwrap();
                    assert_eq!(app.engine.session().edit.playhead, 120 + frames as i64);
                }
                // Undo History goes back to the first of the two steps it lists.
                Some("history") => {
                    assert_eq!(app.engine.undo_history().len(), 2);
                    app.undo_back_to(0);
                    assert_eq!(app.engine.session().tracks.len(), 1, "the step after the picked one is undone too");
                    assert!(clips(&app).is_empty());
                    assert_eq!(app.engine.undo_history().len(), 1);
                    app.run("edit.redo", json!({})).unwrap();
                    app.run("edit.redo", json!({})).unwrap();
                }
                Some(id) if id != "trouble" => drop(app.run(id, json!({})).unwrap()),
                _ => {
                    for _ in 0..6_000 {
                        app.handle_transport(1.0 / 60.0);
                        if app.finishing.is_none() {
                            break;
                        }
                        std::thread::sleep(std::time::Duration::from_millis(5));
                    }
                    let said = &app.ui.announcement;
                    assert!(said.ends_with("Recorded 1 clip(s)"), "screen readers hear that the take is there: {said}");
                    assert_eq!(said.contains("“Mic In” is unavailable"), needed.is_some(), "and why the recording ended: {said}");
                }
            }
            assert!(app.finishing.is_none() && app.take_plan.is_none());
            let placed = [(120, frames as i64)];
            if needed == Some("edit.undo") {
                assert!(clips(&app).is_empty(), "Undo takes back the recording, not what came before it");
                assert!(app.engine.session().track(track).is_some());
                app.run("edit.redo", json!({})).unwrap();
            }
            assert_eq!(clips(&app), placed, "{needed:?}");
            let src = app.engine.session().sources[0].clone();
            assert!(src.reference.external && !take.exists(), "it plays from its Media Folder, under its own name");
            app.close_autosave();
            drop(app);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    /// A Track Bounce asked for while a long take is still being finished holds that take, by command and from its dialog.
    #[test]
    fn a_track_bounce_after_stop_holds_the_long_take() {
        use soundcraft_engine::io::{Recording, Take};
        for dialog in [false, true] {
            let dir = std::env::temp_dir().join(format!("soundcraft-long-take-track-bounce-{dialog}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            let media = dir.join("Stage");
            std::fs::create_dir_all(&media).unwrap();
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            app.autosave_dir = Some(dir.join("Autosave"));
            app.run("media.configure", json!({"enabled": true, "folders": [media], "record_to": media})).unwrap();
            app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
            let track = app.engine.session().tracks[0].id;
            let take = soundcraft_engine::io::take_into(&media, std::path::Path::new("Vox_01.wav"));
            let frames = FINISH_IN_BACKGROUND / 4;
            let header = soundcraft_engine::io::take_header(&take, 48_000, 1, frames).unwrap();
            let len = header.len() as u64 + frames * 4;
            std::fs::write(&take, header).unwrap();
            std::fs::OpenOptions::new().write(true).open(&take).unwrap().set_len(len).unwrap();
            app.take_plan = Some(Recording {
                start: 0,
                pass: None,
                punch: None,
                placement_offset: 0,
                record_offset: 0,
                rate: 48_000,
                takes: vec![Take { track, path: take, channels: 1, bus: false, input_offset: 0 }],
                new_playlists: false,
                placed: Vec::new(),
            });
            app.start_play(0, None, None);
            app.engine.transport.recording = true;
            app.stop_play();
            assert!(app.finishing.is_some());
            let path = dir.join("Vox.wav");
            if dialog {
                // Its preview was made without the take: it is refused, and made again.
                let seen = json!({"tracks": [track], "path": path, "start": 0, "end": 480, "expected_revision": app.engine.revision});
                assert!(crate::track_bounce::start(&mut app, &egui::Context::default(), &seen).is_err());
            } else {
                let plan = app.run("track.bounce_preview", json!({"tracks": [track], "path": path})).unwrap();
                assert_eq!(plan["files"][0]["end"], frames, "{plan}");
            }
            assert!(app.finishing.is_none(), "the take is placed before the tracks are rendered");
            app.close_autosave();
            drop(app);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    /// A long take is placed after Stop moved the selection along (Insertion Follows Playback), like one in its tail. Its Undo
    /// goes back to the range it covered all the same, and Redo to where Stop left it.
    #[test]
    fn undo_of_a_long_take_finished_after_stop_goes_back_to_its_range() {
        use soundcraft_engine::io::{Recording, Take};
        let dir = std::env::temp_dir().join(format!("soundcraft-long-take-undo-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let media = dir.join("Stage");
        std::fs::create_dir_all(&media).unwrap();
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.autosave_dir = Some(dir.join("Autosave"));
        app.run("media.configure", json!({"enabled": true, "folders": [media], "record_to": media})).unwrap();
        app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
        let track = app.engine.session().tracks[0].id;
        let take = soundcraft_engine::io::take_into(&media, std::path::Path::new("Vox_01.wav"));
        let frames = FINISH_IN_BACKGROUND / 4;
        let header = soundcraft_engine::io::take_header(&take, 48_000, 1, frames).unwrap();
        let len = header.len() as u64 + frames * 4;
        std::fs::write(&take, header).unwrap();
        std::fs::OpenOptions::new().write(true).open(&take).unwrap().set_len(len).unwrap();
        app.take_plan = Some(Recording {
            start: 0,
            pass: None,
            punch: None,
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![Take { track, path: take, channels: 1, bus: false, input_offset: 0 }],
            new_playlists: false,
            placed: Vec::new(),
        });
        app.start_play(0, None, None);
        app.engine.transport.recording = true;
        app.engine.transport.position = 96_000;
        let (range, stopped) = (Range::new(48_000, 480_000), Range::point(96_000));
        let edit = &mut app.engine.session_mut().edit;
        (edit.selection, edit.timeline_selection, edit.insertion_follows_playback) = (range, range, true);
        app.stop_play();
        assert!(app.finishing.is_some());
        assert_eq!(soundcraft_engine::playback_range(app.engine.session()), stopped, "Stop takes the insertion along");
        app.finish_waiting_pass();
        assert_eq!(app.engine.session().track(track).unwrap().clips().len(), 1);
        for (id, at) in [("edit.undo", range), ("edit.redo", stopped), ("edit.undo", range)] {
            app.run(id, json!({})).unwrap();
            assert_eq!(soundcraft_engine::playback_range(app.engine.session()), at, "{id}");
        }
        app.close_autosave();
        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A long take is still being finished when Record is pressed again: it is waited for and placed, not taken for one
    /// that can't be read.
    #[test]
    fn record_right_after_a_long_take_places_it_and_gets_ready() {
        use soundcraft_engine::io::{Recording, Take};
        let dir = std::env::temp_dir().join(format!("soundcraft-long-take-ready-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let media = dir.join("Stage");
        std::fs::create_dir_all(&media).unwrap();
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.autosave_dir = Some(dir.join("Autosave"));
        app.run("media.configure", json!({"enabled": true, "folders": [media], "record_to": media})).unwrap();
        app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
        app.run("mix.record_arm", json!({"value": true})).unwrap();
        let track = app.engine.session().tracks[0].id;
        let take = soundcraft_engine::io::take_into(&media, std::path::Path::new("Vox_01.wav"));
        let frames = FINISH_IN_BACKGROUND / 4;
        let header = soundcraft_engine::io::take_header(&take, 48_000, 1, frames).unwrap();
        let len = header.len() as u64 + frames * 4;
        std::fs::write(&take, header).unwrap();
        std::fs::OpenOptions::new().write(true).open(&take).unwrap().set_len(len).unwrap();
        app.take_plan = Some(Recording {
            start: 0,
            pass: None,
            punch: None,
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![Take { track, path: take, channels: 1, bus: false, input_offset: 0 }],
            new_playlists: false,
            placed: Vec::new(),
        });
        app.start_play(0, None, None);
        app.engine.transport.recording = true;
        app.stop_play();
        // Finishing the files takes longer than the frames until Record Ready, as with an hour of audio.
        let (tx, rx) = std::sync::mpsc::channel();
        let files = std::mem::replace(&mut app.finishing.as_mut().unwrap().rx, rx);
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            let _ = files.recv().map(|published| tx.send(published));
        });
        app.run("transport.record_ready", json!({})).unwrap();
        app.handle_transport(1.0 / 60.0);
        let (ready, placed, status) = (app.record_ready(), app.engine.session().track(track).unwrap().clips().len(), app.ui.status.clone());
        app.close_autosave();
        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(ready && placed == 1, "placed: {placed}, {status}");
    }

    /// A long loop take finished in the background follows the rule of the stop that ended it: cut off before the middle of
    /// its first pass it is kept, stopped there by the user it isn't. When it can't be read by then, it waits, and the
    /// status says why the recording ended too.
    #[test]
    fn a_long_loop_take_finished_in_the_background_goes_by_how_it_ended() {
        use soundcraft_engine::io::{Recording, Take};
        for (asked, gone) in [(true, false), (false, false), (false, true)] {
            let dir = std::env::temp_dir().join(format!("soundcraft-long-loop-{asked}-{gone}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            let media = dir.join("Stage");
            std::fs::create_dir_all(&media).unwrap();
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            app.autosave_dir = Some(dir.join("Autosave"));
            app.run("media.configure", json!({"enabled": true, "folders": [media], "record_to": media})).unwrap();
            app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
            let track = app.engine.session().tracks[0].id;
            let take = soundcraft_engine::io::take_into(&media, std::path::Path::new("Vox_01.wav"));
            let frames = FINISH_IN_BACKGROUND / 4;
            let header = soundcraft_engine::io::take_header(&take, 48_000, 1, frames).unwrap();
            let len = header.len() as u64 + frames * 4;
            std::fs::write(&take, header).unwrap();
            std::fs::OpenOptions::new().write(true).open(&take).unwrap().set_len(len).unwrap();
            let pass = frames as i64 * 3;
            app.take_plan = Some(Recording {
                start: 0,
                pass: Some(pass),
                punch: Some(Range::new(0, pass)),
                rate: 48_000,
                takes: vec![Take { track, path: take, channels: 1, bus: false, input_offset: 0 }],
                placement_offset: 0,
                record_offset: 0,
                new_playlists: false,
                placed: Vec::new(),
            });
            app.start_play(0, None, None);
            app.engine.transport.recording = true;
            app.engine.transport.position = frames as i64;
            if asked {
                app.stop_play();
            } else {
                app.input_failed(soundcraft_playback::record::Trouble::Device("“Mic In” is unavailable".into()));
            }
            assert!(app.finishing.is_some());
            if gone {
                // The drive goes away once the thread is done with the file: nothing of it is there to place.
                let done = app.finishing.as_mut().unwrap();
                let published = done.rx.recv().unwrap();
                let (tx, rx) = std::sync::mpsc::channel();
                tx.send(published).unwrap();
                done.rx = rx;
                std::fs::rename(&media, dir.join("aside")).unwrap();
            }
            app.finish_waiting_pass();
            let clips: Vec<_> = app.engine.session().track(track).unwrap().clips().iter().map(|c| (c.start, c.length)).collect();
            let (status, waits) = (app.ui.status.clone(), app.take_plan.is_some());
            app.close_autosave();
            drop(app);
            let _ = std::fs::remove_dir_all(&dir);
            assert_eq!(clips, if asked || gone { vec![] } else { vec![(0, frames as i64)] }, "asked: {asked}, gone: {gone}");
            assert_eq!(waits, gone, "{status}");
            assert_eq!(status.contains("“Mic In” is unavailable"), !asked, "{status}");
            assert_eq!(status.contains("A take couldn't be read"), gone, "{status}");
            assert!(!gone || !status.contains("kept up to there"), "{status}");
        }
    }

    /// The thread that finishes a take runs in the file scope of the Stop that left it the work.
    #[test]
    fn a_take_is_finished_in_the_file_scope_of_its_stop() {
        use soundcraft_engine::file_access::{AutomationRoots, confine, current};
        let on_the_thread = || {
            let (rx, _) = finish_in_background(|| current().is_some()).expect("a thread");
            rx.recv().unwrap()
        };
        assert!(!on_the_thread(), "no scope, none on the thread");
        assert!(confine(Some(&AutomationRoots::none()), on_the_thread), "the thread keeps the scope");
    }

    /// Stop says that a take in a Media Folder is there but couldn't be read, not that nothing came
    /// in, whatever else the pass recorded.
    #[test]
    fn stop_says_a_take_it_cant_read_is_waiting() {
        use soundcraft_engine::io::{Recording, Take};
        let punch = Some(Range::new(5_000, 6_000));
        for (case, (pass, punch, other, autosaves, placed)) in [
            (None, None, false, true, "Nothing could be placed"),
            (Some(500), None, false, true, "Nothing could be placed"),
            (None, None, true, true, "Recorded 1 clip"),
            (Some(500), None, true, true, "Loop-recorded 2 take(s)"),
            (None, punch, false, true, "Stopped before the punch-in point"),
            (Some(500), punch, false, true, "Loop take"),
            (None, None, false, false, "Nothing could be placed"),
        ]
        .into_iter()
        .enumerate()
        {
            let dir = std::env::temp_dir().join(format!("soundcraft-stop-status-{case}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            let media = dir.join("Stage");
            std::fs::create_dir_all(&media).unwrap();
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            app.autosave_dir = Some(dir.join("Autosave"));
            if !autosaves {
                std::fs::write(dir.join("Autosave"), b"a file where the folder goes").unwrap();
            }
            // The second take, when there is one, is in a Media Folder of its own: the first one's
            // stays empty, like the mount point of a drive that is away. A file missing from a
            // connected folder that holds others was deleted, which Stop gives up.
            let elsewhere = dir.join("Elsewhere");
            std::fs::create_dir_all(&elsewhere).unwrap();
            app.run("media.configure", json!({"enabled": true, "folders": [media, elsewhere], "record_to": media})).unwrap();
            app.run("track.new", json!({"count": 2, "format": "mono"})).unwrap();
            // The first track's file isn't there to be read; the second's is, when there is one.
            let takes: Vec<Take> = app.engine.session().tracks[..1 + usize::from(other)]
                .iter()
                .enumerate()
                .map(|(n, t)| {
                    let folder = if n == 0 { &media } else { &elsewhere };
                    Take {
                        track: t.id,
                        path: soundcraft_engine::io::take_into(folder, std::path::Path::new("Vox_01.wav")),
                        channels: 1,
                        bus: false,
                        input_offset: 0,
                    }
                })
                .collect();
            for take in &takes[1..] {
                let header = soundcraft_engine::io::take_header(&take.path, 48_000, 1, 1_000).unwrap();
                std::fs::write(&take.path, [header, vec![0; 4_000]].concat()).unwrap();
            }
            app.take_plan = Some(Recording {
                start: 0,
                pass,
                punch,
                placement_offset: 0,
                record_offset: 0,
                rate: 48_000,
                takes,
                new_playlists: false,
                placed: Vec::new(),
            });
            app.start_play(0, None, None);
            app.engine.transport.recording = true;
            app.stop_play();
            let status = app.ui.status.clone();
            // A pass stopped before its punch range or in a loop's pre-roll reached nothing to place: no take waits for it.
            let waits = punch.is_none();
            let plan_kept = app.take_plan.is_some();
            app.close_autosave();
            let _ = std::fs::remove_dir_all(&dir);
            assert!(status.starts_with(placed), "{status}");
            assert_eq!(plan_kept, waits, "{status}");
            assert_eq!(status.contains("A take couldn't be read"), waits, "{status}");
            assert_eq!(
                status.contains("open it again to recover the take"),
                autosaves && waits,
                "quitting is only advised once the plan is saved: {status}"
            );
            assert_eq!(status.contains("before you quit"), !autosaves && waits, "{status}");
            assert_eq!(status.contains("Autosave failed"), !autosaves && waits, "{status}");
        }
    }

    /// A take whose file is gone while another take of the recording is in the same Media Folder was
    /// deleted: Stop keeps no plan for it, doesn't say it is waiting or tell to quit and open
    /// SoundCraft again. Any other file in the folder doesn't show that: it can be what a drive that
    /// is away left at its path, so the plan stays.
    #[test]
    fn stop_gives_up_a_missing_take_only_beside_another_take_of_the_recording() {
        use soundcraft_engine::io::{Recording, Take, take_header, take_into};
        for beside in [false, true] {
            let dir = std::env::temp_dir().join(format!("soundcraft-stop-deleted-take-{beside}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            let media = dir.join("Stage");
            std::fs::create_dir_all(&media).unwrap();
            std::fs::write(media.join("Other.wav"), b"another file in the folder").unwrap();
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            app.autosave_dir = Some(dir.join("Autosave"));
            app.run("media.configure", json!({"enabled": true, "folders": [media], "record_to": media})).unwrap();
            app.run("track.new", json!({"count": 2, "format": "mono"})).unwrap();
            let takes: Vec<Take> = app.engine.session().tracks[..1 + usize::from(beside)]
                .iter()
                .zip(["Vox_01.wav", "Guitar_01.wav"])
                .map(|(t, name)| Take { track: t.id, path: take_into(&media, std::path::Path::new(name)), channels: 1, bus: false, input_offset: 0 })
                .collect();
            for take in &takes[1..] {
                let header = take_header(&take.path, 48_000, 1, 1_000).unwrap();
                std::fs::write(&take.path, [header, vec![0; 4_000]].concat()).unwrap();
            }
            app.take_plan = Some(Recording {
                start: 0,
                pass: None,
                punch: None,
                placement_offset: 0,
                record_offset: 0,
                rate: 48_000,
                takes,
                new_playlists: false,
                placed: Vec::new(),
            });
            app.start_play(0, None, None);
            app.engine.transport.recording = true;
            app.stop_play();
            let (status, plan_kept, unread) = (app.ui.status.clone(), app.take_plan.is_some(), app.take_unread);
            app.close_autosave();
            let _ = std::fs::remove_dir_all(&dir);
            assert_eq!((plan_kept, unread), (!beside, !beside), "{status}");
            for promise in ["waiting", "couldn't be read from its Media Folder", "open it again"] {
                assert_eq!(status.contains(promise), !beside, "{status}");
            }
        }
    }

    /// A punch or loop pass that got to its range and was moved back before it still ran through
    /// that range: Stop there keeps the plan of a take it couldn't read, with the recovery advice.
    /// Only a pass that never got there leaves nothing waiting.
    #[test]
    fn a_pass_moved_back_before_its_range_keeps_the_take_it_cant_read() {
        use soundcraft_engine::io::{Recording, Take};
        let range = Range::new(5_000, 6_000);
        for (case, (pass, reached)) in [(None, true), (Some(1_000), true), (None, false), (Some(1_000), false)].into_iter().enumerate() {
            let dir = std::env::temp_dir().join(format!("soundcraft-moved-back-{case}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            let media = dir.join("Stage");
            std::fs::create_dir_all(&media).unwrap();
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            app.autosave_dir = Some(dir.join("Autosave"));
            app.run("media.configure", json!({"enabled": true, "folders": [media], "record_to": media})).unwrap();
            app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
            // The take's file isn't there to be read.
            let track = app.engine.session().tracks[0].id;
            let take = Take {
                track,
                path: soundcraft_engine::io::take_into(&media, std::path::Path::new("Vox_01.wav")),
                channels: 1,
                bus: false,
                input_offset: 0,
            };
            app.take_plan = Some(Recording {
                start: 0,
                pass,
                punch: Some(range),
                placement_offset: 0,
                record_offset: 0,
                rate: 48_000,
                takes: vec![take],
                new_playlists: false,
                placed: Vec::new(),
            });
            app.punch = Some(range);
            app.start_play(0, None, pass.map(|_| range));
            app.engine.transport.recording = true;
            // Half a second plays past the range start (and round the loop), or none of it.
            app.handle_transport(if reached { 0.5 } else { 0.0 });
            let got_there = app.engine.transport.position >= range.start;
            app.engine.transport_requests.push(TransportRequest::Locate(0));
            app.handle_transport(0.0);
            let moved_back = app.engine.transport.position;
            app.stop_play();
            let status = app.ui.status.clone();
            let plan_kept = app.take_plan.is_some();
            app.close_autosave();
            let _ = std::fs::remove_dir_all(&dir);
            assert_eq!(got_there, reached, "case {case}");
            assert_eq!(moved_back, 0, "case {case}: stopped before the range");
            assert_eq!(plan_kept, reached, "case {case}: {status}");
            assert_eq!(status.contains("A take couldn't be read"), reached, "case {case}: {status}");
            assert_eq!(status.contains("open it again to recover the take"), reached, "case {case}: {status}");
            if reached {
                assert!(status.starts_with("Nothing could be placed"), "case {case}: {status}");
            }
        }
    }
    /// The status that a waiting take won't be placed can still be read once another session is open, however it is opened.
    #[test]
    fn opening_a_session_keeps_the_note_that_a_waiting_take_is_not_placed() {
        use soundcraft_engine::io::{Recording, Take};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Song.scraft");
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.autosave_dir = None;
        app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
        app.run("session.save_as", json!({"path": path})).unwrap();
        let bytes = app.engine.session().to_json().unwrap().into_bytes();
        let mut said = Vec::new();
        for how in ["session.open", "session.revert", "in the browser"] {
            let track = app.engine.session().tracks[0].id;
            let take = Take { track, path: std::path::PathBuf::from("Vox_01.wav"), channels: 1, bus: false, input_offset: 0 };
            app.take_plan = Some(Recording {
                start: 0,
                pass: None,
                punch: None,
                placement_offset: 0,
                record_offset: 0,
                rate: 48_000,
                takes: vec![take],
                new_playlists: false,
                placed: Vec::new(),
            });
            let before = app.ui.announcements;
            match how {
                "in the browser" => crate::dialogs::open_session_bytes(&mut app, "Song".into(), bytes.clone()),
                "session.open" => drop(app.run(how, json!({"path": path})).unwrap()),
                _ => drop(app.run(how, json!({})).unwrap()),
            }
            said.push((how, app.ui.status.clone(), app.ui.announcements > before && app.ui.announcement == app.ui.status));
        }
        for (how, status, heard) in said {
            assert!(status.starts_with("Opened Song. ") && status.contains("won't be placed"), "{how}: {status}");
            assert!(heard, "{how}: heard as well as seen");
        }
    }

    /// A session that isn't opened leaves a waiting take waiting: the open session still has the track it goes on.
    #[test]
    fn a_waiting_take_stays_when_another_session_is_not_opened() {
        use soundcraft_engine::io::{Recording, Take};
        let dir = tempfile::tempdir().unwrap();
        let (song, missing) = (dir.path().join("Song.scraft"), dir.path().join("Missing.scraft"));
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.run("session.save_as", json!({"path": song})).unwrap();
        app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
        let track = app.engine.session().tracks[0].id;
        let take = Take { track, path: std::path::PathBuf::from("Vox_01.wav"), channels: 1, bus: false, input_offset: 0 };
        app.take_plan = Some(Recording {
            start: 0,
            pass: None,
            punch: None,
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![take],
            new_playlists: false,
            placed: Vec::new(),
        });
        let waiting = app.take_plan.clone();

        assert!(app.run("session.open", json!({"path": song})).unwrap_err().contains("unsaved changes"));
        assert_eq!(app.take_plan, waiting, "refused for the unsaved changes");
        assert!(!app.ui.status.contains("won't be placed"), "{}", app.ui.status);
        app.run("session.open", json!({"path": missing, "replace": true})).unwrap_err();
        assert_eq!(app.take_plan, waiting, "no such file");
        app.run("session.save", json!({})).unwrap();
        crate::dialogs::open_session_bytes(&mut app, "Broken".into(), b"not a session".to_vec());
        assert!(app.engine.session().track(track).is_some());
        assert_eq!(app.take_plan, waiting, "not a session");

        app.run("session.open", json!({"path": song})).unwrap();
        assert!(app.take_plan.is_none(), "given up once the other session is open");
        assert!(app.ui.status.contains("won't be placed"), "{}", app.ui.status);
    }

    /// Recovering other work says that a take of the session left behind won't be placed, after its own text, also when
    /// the recovery fails.
    #[test]
    fn recovering_keeps_the_note_that_a_waiting_take_is_not_placed() {
        use soundcraft_engine::io::{Recording, Take};
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Autosave");
        let mut earlier = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        earlier.autosave_dir = Some(root.clone());
        earlier.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
        earlier.autosave_changes();
        earlier.autosaver.as_ref().unwrap().flush().unwrap();
        earlier.close_autosave();
        let left = soundcraft_engine::autosave::leftovers(&root);
        assert_eq!(left.len(), 1, "{left:?}");
        // Work that is there but can't be read.
        let folder = dir.path().join("Broken");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("lock"), "").unwrap();
        std::fs::write(folder.join("session.scraft"), "not a session").unwrap();
        let broken = soundcraft_engine::autosave::leftovers(dir.path()).remove(0);
        for (what, leftover, own) in [("recovered", &left[0], "Recovered "), ("failed", &broken, "Couldn't recover ")] {
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            app.autosave_dir = None;
            app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
            let track = app.engine.session().tracks[0].id;
            let take = Take { track, path: std::path::PathBuf::from("Vox_01.wav"), channels: 1, bus: false, input_offset: 0 };
            app.take_plan = Some(Recording {
                start: 0,
                pass: None,
                punch: None,
                placement_offset: 0,
                record_offset: 0,
                rate: 48_000,
                takes: vec![take],
                new_playlists: false,
                placed: Vec::new(),
            });
            app.recover(leftover);
            assert!(app.ui.status.starts_with(own) && app.ui.status.contains("won't be placed"), "{what}: {}", app.ui.status);
            assert!(app.take_plan.is_none(), "{what}: the take is given up");
        }
        // Work that is gone changes nothing: the take still waits, so nothing is said about it.
        let mut gone = left[0].clone();
        gone.dir = dir.path().join("Gone");
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.autosave_dir = None;
        app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
        let track = app.engine.session().tracks[0].id;
        let take = Take { track, path: std::path::PathBuf::from("Vox_01.wav"), channels: 1, bus: false, input_offset: 0 };
        app.take_plan = Some(Recording {
            start: 0,
            pass: None,
            punch: None,
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![take],
            new_playlists: false,
            placed: Vec::new(),
        });
        app.recover(&gone);
        assert!(app.ui.status.starts_with("Couldn't recover ") && !app.ui.status.contains("won't be placed"), "{}", app.ui.status);
        assert!(app.take_plan.is_some(), "the take still waits");
    }

    /// When the drive or the audio device goes away while it records, the status says why the
    /// recording ended and, for a take that can't be read back, what becomes of it: not that it is
    /// kept, nor to record again, which is refused while the take waits.
    #[test]
    fn a_recording_that_fails_says_what_becomes_of_its_take() {
        use soundcraft_engine::io::{Recording, Take, take_header, take_into};
        use soundcraft_playback::record::Trouble;
        for (case, (trouble, readable, autosaves, says)) in [
            (Trouble::Disk("Vox_01.wav: Input/output error".into()), false, true, "open it again to recover the take"),
            (Trouble::Device("“Mic In” is unavailable".into()), false, true, "open it again to recover the take"),
            (Trouble::Disk("Vox_01.wav: Input/output error".into()), false, false, "no autosave folder"),
            (Trouble::Disk("Vox_01.wav: Input/output error".into()), true, true, "The take is kept up to there"),
        ]
        .into_iter()
        .enumerate()
        {
            let dir = std::env::temp_dir().join(format!("soundcraft-recording-fails-{case}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            let media = dir.join("Stage");
            std::fs::create_dir_all(&media).unwrap();
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            app.autosave_dir = autosaves.then(|| dir.join("Autosave"));
            app.run("media.configure", json!({"enabled": true, "folders": [media], "record_to": media})).unwrap();
            app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
            let track = app.engine.session().tracks[0].id;
            let path = take_into(&media, std::path::Path::new("Vox_01.wav"));
            if readable {
                std::fs::write(&path, [take_header(&path, 48_000, 1, 1_000).unwrap(), vec![0; 4_000]].concat()).unwrap();
            }
            app.take_plan = Some(Recording {
                start: 0,
                pass: None,
                punch: None,
                placement_offset: 0,
                record_offset: 0,
                rate: 48_000,
                takes: vec![Take { track, path, channels: 1, bus: false, input_offset: 0 }],
                new_playlists: false,
                placed: Vec::new(),
            });
            app.start_play(0, None, None);
            app.engine.transport.recording = true;
            let (Trouble::Disk(what) | Trouble::Device(what) | Trouble::Reset(what) | Trouble::Bug(what)) = trouble.clone();
            app.input_failed(trouble);
            let status = app.ui.status.clone();
            app.close_autosave();
            let _ = std::fs::remove_dir_all(&dir);
            assert!(status.starts_with("Recording stopped: ") && status.contains(&what), "{status}");
            assert!(status.contains(says), "{status}");
            assert_eq!(status.contains("record again") || status.contains("The take is kept"), readable, "{status}");
        }
    }

    /// A device lost while recording a take Stop couldn't read says how to get the device back
    /// when quitting and opening SoundCraft again, which reopens the devices as well, isn't what
    /// recovers the take: with no autosave folder, or an autosave that can't be written.
    #[test]
    fn a_device_lost_while_recording_says_how_to_reconnect_it_unless_a_relaunch_recovers_the_take() {
        use soundcraft_engine::io::{Recording, Take, take_into};
        use soundcraft_playback::record::Trouble;
        for (case, (autosave, output, reconnect)) in [
            ("saved", false, false),
            ("none", false, true),
            ("unwritable", false, true),
            ("saved", true, false),
            ("none", true, true),
            ("unwritable", true, true),
        ]
        .into_iter()
        .enumerate()
        {
            let dir = std::env::temp_dir().join(format!("soundcraft-device-lost-recording-{case}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            let (media, root) = (dir.join("Stage"), dir.join("Autosave"));
            std::fs::create_dir_all(&media).unwrap();
            if autosave == "unwritable" {
                std::fs::write(&root, b"a file where the folder goes").unwrap();
            }
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            app.autosave_dir = (autosave != "none").then_some(root);
            app.run("media.configure", json!({"enabled": true, "folders": [media], "record_to": media})).unwrap();
            app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
            let track = app.engine.session().tracks[0].id;
            let path = take_into(&media, std::path::Path::new("Vox_01.wav"));
            app.take_plan = Some(Recording {
                start: 0,
                pass: None,
                punch: None,
                placement_offset: 0,
                record_offset: 0,
                rate: 48_000,
                takes: vec![Take { track, path, channels: 1, bus: false, input_offset: 0 }],
                new_playlists: false,
                placed: Vec::new(),
            });
            app.start_play(0, None, None);
            app.engine.transport.recording = true;
            if output {
                app.output_failed(crate::app::OutputTrouble::Gone, "Interface");
            } else {
                app.input_failed(Trouble::Device("“Interface” is unavailable".into()));
            }
            let status = app.ui.status.clone();
            app.close_autosave();
            let _ = std::fs::remove_dir_all(&dir);
            assert!(status.starts_with("Recording stopped: ") && status.contains("“Interface” is unavailable"), "case {case}: {status}");
            assert!(status.contains("A take couldn't be read"), "case {case}: {status}");
            assert_eq!(status.contains("open it again to recover the take"), autosave == "saved", "case {case}: {status}");
            assert_eq!(status.contains("use Reconnect audio device"), reconnect, "case {case}: {status}");
        }
    }

    /// A fault after the one that ended the recording, in the same frame or the next, doesn't replace
    /// what the status says of the take: why it ended, and what becomes of the take.
    #[test]
    fn a_second_fault_keeps_the_notice_of_the_take_the_recording_ended_with() {
        use soundcraft_engine::io::{Recording, Take, take_into};
        use soundcraft_playback::record::Trouble;
        let dir = std::env::temp_dir().join(format!("soundcraft-second-fault-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let media = dir.join("Stage");
        std::fs::create_dir_all(&media).unwrap();
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.autosave_dir = Some(dir.join("Autosave"));
        app.run("media.configure", json!({"enabled": true, "folders": [media], "record_to": media})).unwrap();
        app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
        let track = app.engine.session().tracks[0].id;
        let path = take_into(&media, std::path::Path::new("Vox_01.wav"));
        app.take_plan = Some(Recording {
            start: 0,
            pass: None,
            punch: None,
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![Take { track, path, channels: 1, bus: false, input_offset: 0 }],
            new_playlists: false,
            placed: Vec::new(),
        });
        app.start_play(0, None, None);
        app.engine.transport.recording = true;
        app.input_failed(Trouble::Disk("Vox_01.wav: Input/output error".into()));
        let first = app.ui.status.clone();
        app.input_failed(Trouble::Device("“Mic In” is unavailable".into()));
        let second = app.ui.status.clone();
        app.input_failed(Trouble::Disk("another write failed".into()));
        let third = app.ui.status.clone();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(first.starts_with("Recording stopped: ") && first.contains("open it again to recover the take"), "{first}");
        assert!(second.starts_with(&first) && second.contains("Reconnect audio device"), "the device's line comes after the notice: {second}");
        assert_eq!(third, second, "nothing to record again");
    }

    /// An app that stopped recording with a take it can't read back, and its folder. Without `autosaves`, every
    /// autosave fails.
    fn app_whose_take_waits(name: &str, autosaves: bool) -> (SoundApp, std::path::PathBuf) {
        use soundcraft_engine::io::{Recording, Take, take_into};
        let dir = std::env::temp_dir().join(format!("soundcraft-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (media, root) = (dir.join("Stage"), dir.join("Autosave"));
        std::fs::create_dir_all(&media).unwrap();
        if !autosaves {
            std::fs::write(&root, b"a file where the folder goes").unwrap();
        }
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.autosave_dir = Some(root);
        app.run("media.configure", json!({"enabled": true, "folders": [media], "record_to": media})).unwrap();
        app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
        let track = app.engine.session().tracks[0].id;
        let path = take_into(&media, std::path::Path::new("Vox_01.wav"));
        app.take_plan = Some(Recording {
            start: 0,
            pass: None,
            punch: None,
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![Take { track, path, channels: 1, bus: false, input_offset: 0 }],
            new_playlists: false,
            placed: Vec::new(),
        });
        app.start_play(0, None, None);
        app.engine.transport.recording = true;
        app.stop_play();
        assert!(app.ui.status.contains("A take couldn't be read"), "{}", app.ui.status);
        (app, dir)
    }

    /// A device that goes away while a take waits is named, with what to do: alone once the status has moved on
    /// from the take, and after Stop's notice while that still shows.
    #[test]
    fn a_lost_device_is_said_while_a_take_waits() {
        use soundcraft_playback::record::Trouble;
        for output in [true, false] {
            let (mut app, dir) = app_whose_take_waits(if output { "output-while-waiting" } else { "input-while-waiting" }, true);
            let lose = |app: &mut SoundApp| {
                if output {
                    app.output_failed(crate::app::OutputTrouble::Gone, "Interface");
                } else {
                    app.input_failed(Trouble::Device("“Interface” is unavailable".into()));
                }
                app.ui.status.clone()
            };
            let notice = app.ui.status.clone();
            let after_notice = lose(&mut app);
            app.ui.status = "Something else.".into();
            let later = lose(&mut app);
            app.close_autosave();
            let _ = std::fs::remove_dir_all(&dir);
            for said in [&after_notice, &later] {
                assert!(said.contains("“Interface” is unavailable") && said.contains("Reconnect audio device"), "{said}");
            }
            assert!(after_notice.starts_with(&notice), "{after_notice}");
            assert!(!later.contains("take") && !later.contains("Something else"), "{later}");
        }
    }

    /// A device lost again while the notice shows replaces the line of the one lost before: the status doesn't
    /// grow by a line for each.
    #[test]
    fn a_device_lost_again_replaces_its_earlier_line_after_the_notice() {
        use soundcraft_playback::record::Trouble;
        for output in [true, false] {
            let (mut app, dir) = app_whose_take_waits(if output { "output-lost-twice" } else { "input-lost-twice" }, true);
            let notice = app.ui.status.clone();
            let mut said = Vec::new();
            for _ in 0..3 {
                if output {
                    app.output_failed(crate::app::OutputTrouble::Gone, "Interface");
                } else {
                    app.input_failed(Trouble::Device("“Interface” is unavailable".into()));
                }
                said.push(app.ui.status.clone());
            }
            app.close_autosave();
            let _ = std::fs::remove_dir_all(&dir);
            assert!(said[0].starts_with(&notice) && said[0].contains("“Interface” is unavailable"), "{}", said[0]);
            assert_eq!(said[0], said[1], "{}", said[1]);
            assert_eq!(said[1], said[2], "{}", said[2]);
        }
    }

    /// Only the disk fault of the recording that just ended is left out of the status: once the input has been
    /// checked since that Stop, a later one is said, though a take still waits.
    #[test]
    fn a_disk_fault_after_the_stop_is_said_once_the_input_was_checked() {
        use soundcraft_playback::record::Trouble;
        let (mut app, dir) = app_whose_take_waits("disk-fault-after-stop", true);
        let notice = app.ui.status.clone();
        app.input_failed(Trouble::Disk("a write of the ended recording failed".into()));
        let same_stop = app.ui.status.clone();
        app.watch_input();
        app.input_failed(Trouble::Disk("Vox_02.wav: Input/output error".into()));
        let later = app.ui.status.clone();
        app.close_autosave();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(same_stop, notice, "the fault of the recording that just ended leaves the notice alone");
        assert!(later.contains("Audio input: ") && later.contains("Vox_02.wav"), "{later}");
    }

    /// The same for a long take, which is placed some time after its Stop: what counts is whether the input was checked
    /// since the Stop, not since the take was placed.
    #[test]
    fn a_disk_fault_after_a_long_take_is_placed_goes_by_the_check_since_its_stop() {
        use soundcraft_engine::io::{Recording, Take};
        use soundcraft_playback::record::Trouble;
        for checked in [false, true] {
            let dir = std::env::temp_dir().join(format!("soundcraft-long-take-fault-{checked}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            let media = dir.join("Stage");
            std::fs::create_dir_all(&media).unwrap();
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            app.autosave_dir = Some(dir.join("Autosave"));
            app.run("media.configure", json!({"enabled": true, "folders": [media], "record_to": media})).unwrap();
            app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
            let track = app.engine.session().tracks[0].id;
            let take = soundcraft_engine::io::take_into(&media, std::path::Path::new("Vox_01.wav"));
            let frames = FINISH_IN_BACKGROUND / 4;
            let header = soundcraft_engine::io::take_header(&take, 48_000, 1, frames).unwrap();
            let len = header.len() as u64 + frames * 4;
            std::fs::write(&take, header).unwrap();
            std::fs::OpenOptions::new().write(true).open(&take).unwrap().set_len(len).unwrap();
            app.take_plan = Some(Recording {
                start: 0,
                pass: None,
                punch: None,
                placement_offset: 0,
                record_offset: 0,
                rate: 48_000,
                takes: vec![Take { track, path: take, channels: 1, bus: false, input_offset: 0 }],
                new_playlists: false,
                placed: Vec::new(),
            });
            app.start_play(0, None, None);
            app.engine.transport.recording = true;
            app.stop_play();
            // The drive goes away once the thread is done with the file.
            let done = app.finishing.as_mut().expect("finished in the background");
            let published = done.rx.recv().unwrap();
            let (tx, rx) = std::sync::mpsc::channel();
            tx.send(published).unwrap();
            done.rx = rx;
            std::fs::rename(&media, dir.join("aside")).unwrap();
            if checked {
                app.watch_input();
            }
            app.finish_waiting_pass();
            let (notice, unread) = (app.ui.status.clone(), app.take_unread);
            app.input_failed(Trouble::Disk("Vox_01.wav: Input/output error".into()));
            let after = app.ui.status.clone();
            app.close_autosave();
            drop(app);
            let _ = std::fs::remove_dir_all(&dir);
            assert!(unread, "{notice}");
            if checked {
                assert!(after.starts_with(&notice) && after.contains("Vox_01.wav: Input/output error"), "a new fault is said: {after}");
            } else {
                assert_eq!(after, notice, "the fault of the recording that just ended leaves the notice alone");
            }
        }
    }

    /// An autosave tried again after the one at Stop failed fails too, a moment later or with the one every two
    /// minutes, due at once after a long take: the status still says that a take couldn't be read.
    #[test]
    fn stops_notice_outlives_an_autosave_that_fails_again() {
        let (mut app, dir) = app_whose_take_waits("retry-while-waiting", false);
        let notice = app.ui.status.clone();
        // Frames for longer than the autosaver waits between two writes.
        for _ in 0..100 {
            app.autosave_changes();
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let retried = std::mem::replace(&mut app.ui.status, notice.clone());
        app.last_autosave = std::time::Instant::now().checked_sub(std::time::Duration::from_secs(121));
        app.autosave();
        // (written in the background: a later frame hears that it failed)
        for _ in 0..10 {
            app.autosave_changes();
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let timed = app.ui.status.clone();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!((&retried, &timed), (&notice, &notice));
    }

    /// The autosave that failed at Stop works a moment later: the notice says that the take waits, no longer to fix
    /// the autosave before quitting, and a device lost since keeps its line.
    #[test]
    fn stops_notice_says_that_the_take_waits_once_a_later_autosave_works() {
        let (mut app, dir) = app_whose_take_waits("saved-after-stop", false);
        let before = app.ui.status.clone();
        app.ui.status = format!("{before} Audio output: gone.");
        std::fs::remove_file(app.autosave_dir.as_ref().unwrap()).unwrap();
        for _ in 0..300 {
            app.autosave_changes();
            if !app.take_unsaved {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let (after, announced) = (app.ui.status.clone(), app.ui.announcement.clone());
        app.close_autosave();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(before.contains("before you quit") && before.contains("Autosave failed"), "{before}");
        assert!(after.contains(take_unread(true)) && after.contains("open it again to recover the take."), "{after}");
        assert!(!after.contains("before you quit") && !after.contains("Autosave failed"), "{after}");
        assert!(after.ends_with(" Audio output: gone."), "{after}");
        assert_eq!(announced, after);
    }

    /// An app whose take couldn't be read back when `input_failed` ended the recording.
    fn app_stopped_by_disk_with_unread_take(name: &str, autosaves: bool) -> (SoundApp, std::path::PathBuf) {
        use soundcraft_engine::io::{Recording, Take, take_into};
        use soundcraft_playback::record::Trouble;
        let dir = std::env::temp_dir().join(format!("soundcraft-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (media, root) = (dir.join("Stage"), dir.join("Autosave"));
        std::fs::create_dir_all(&media).unwrap();
        if !autosaves {
            std::fs::write(&root, b"a file where the folder goes").unwrap();
        }
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.autosave_dir = Some(root);
        app.run("media.configure", json!({"enabled": true, "folders": [media], "record_to": media})).unwrap();
        app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
        let track = app.engine.session().tracks[0].id;
        let path = take_into(&media, std::path::Path::new("Vox_01.wav"));
        app.take_plan = Some(Recording {
            start: 0,
            pass: None,
            punch: None,
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![Take { track, path, channels: 1, bus: false, input_offset: 0 }],
            new_playlists: false,
            placed: Vec::new(),
        });
        app.start_play(0, None, None);
        app.engine.transport.recording = true;
        app.input_failed(Trouble::Disk("The disk is full.".into()));
        assert!(app.ui.status.starts_with("Recording stopped") && app.ui.status.contains(take_unread(true)), "{}", app.ui.status);
        (app, dir)
    }

    /// Pressing Record while an unread take waits after a failed autosave retries the save and reports
    /// "Autosave failed" once, without repeating the stop message inside the refusal.
    #[test]
    fn record_refused_for_an_unread_take_reports_autosave_failure_once() {
        let (mut app, dir) = app_stopped_by_disk_with_unread_take("record-retry-unread", false);
        assert!(app.take_unsaved && app.ui.status.matches("Autosave failed").count() == 1, "{}", app.ui.status);
        app.start_recording(None);
        let status = app.ui.status.clone();
        app.close_autosave();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(status.starts_with("Cannot record:"), "{status}");
        assert!(!status.contains("Recording stopped"), "{status}");
        assert_eq!(status.matches("Autosave failed").count(), 1, "{status}");
    }

    /// When an unread take's autosave works at an automatic stop, then fails, then works again, the trailing
    /// failure text is dropped and not announced. When the autosave failed at the stop and worked later,
    /// `stopped_take` is updated too so a subsequent failure still keeps the "Recording stopped" message.
    #[test]
    fn waiting_take_saved_clears_a_later_autosave_failure_and_keeps_stopped_take_in_sync() {
        // Worked at stop -> failed later -> worked again.
        let (mut app, dir) = app_stopped_by_disk_with_unread_take("saved-again-unread", true);
        let stopped = app.ui.status.clone();
        assert!(!app.take_unsaved && !stopped.contains("Autosave failed"), "{stopped}");
        let root = app.autosave_dir.clone().unwrap();
        std::fs::remove_dir_all(&root).unwrap();
        std::fs::write(&root, b"blocked").unwrap();
        assert!(!app.write_autosave());
        let failed = app.ui.status.clone();
        assert!(app.take_unsaved && failed.starts_with(&stopped) && failed.contains("Autosave failed"), "{failed}");
        std::fs::remove_file(&root).unwrap();
        app.queue_autosave(root.clone());
        app.autosaver.as_ref().unwrap().flush().unwrap();
        app.autosave_changes();
        let (recovered, announced) = (app.ui.status.clone(), app.ui.announcement.clone());
        app.close_autosave();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(recovered, stopped, "trailing failure text should be dropped");
        assert!(!announced.contains("Autosave failed") && !recovered.contains("Autosave failed"), "{recovered} / {announced}");

        // Failed at stop -> worked later -> failed again.
        let (mut app, dir) = app_stopped_by_disk_with_unread_take("saved-then-failed-unread", false);
        let root = app.autosave_dir.clone().unwrap();
        std::fs::remove_file(&root).unwrap();
        app.queue_autosave(root.clone());
        app.autosaver.as_ref().unwrap().flush().unwrap();
        app.autosave_changes();
        let saved = app.ui.status.clone();
        assert!(!app.take_unsaved && !saved.contains("Autosave failed") && !saved.contains("before you quit"), "{saved}");
        std::fs::remove_dir_all(&root).unwrap();
        std::fs::write(&root, b"blocked").unwrap();
        assert!(!app.write_autosave());
        let failed_again = app.ui.status.clone();
        app.close_autosave();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(failed_again.starts_with("Recording stopped") && failed_again.contains("Autosave failed"), "{failed_again}");
    }

    /// An older autosave that works while the one with the take's plan is still to come leaves the notice alone: quitting
    /// isn't safe before the plan is on disk.
    #[test]
    fn stops_notice_waits_for_the_autosave_that_holds_the_take() {
        let (mut app, dir) = app_whose_take_waits("older-save-after-stop", false);
        let before = app.ui.status.clone();
        let root = app.autosave_dir.clone().unwrap();
        std::fs::remove_file(&root).unwrap();
        app.queue_autosave(root.clone());
        app.autosaver.as_ref().unwrap().flush().unwrap();
        // (right after a write, so this one has to wait a second for its turn)
        app.queue_autosave(root);
        app.autosave_changes();
        let older = (app.ui.status.clone(), app.take_unsaved);
        app.autosaver.as_ref().unwrap().flush().unwrap();
        app.autosave_changes();
        let newest = (app.ui.status.clone(), app.take_unsaved);
        app.close_autosave();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(older, (before, true));
        assert!(newest.0.contains("open it again to recover the take.") && !newest.1, "{}", newest.0);
    }

    /// Stop's notice already said that the autosave failed: the same trouble a moment later, after another message, is
    /// shown but not read out again.
    #[test]
    fn a_failure_stops_notice_said_is_not_announced_again() {
        let (mut app, dir) = app_whose_take_waits("said-at-stop", false);
        let before = app.ui.announcements;
        app.ui.status = "Something else".into();
        for _ in 0..300 {
            app.autosave_changes();
            if app.ui.status != "Something else" {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let (status, announced) = (app.ui.status.clone(), app.ui.announcements);
        app.close_autosave();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(status.contains("Autosave failed"), "{status}");
        assert_eq!(announced, before);
    }

    /// Stop whose autosave fails says to fix that before quitting, and the autosave is tried again
    /// with the next frame; Record, refused while the take waits, says the same until it is written, and
    /// retries the write itself.
    #[test]
    fn a_failed_autosave_at_stop_is_tried_again_and_record_agrees_with_stop() {
        use soundcraft_engine::io::{Recording, Take, take_into};
        let dir = std::env::temp_dir().join(format!("soundcraft-stop-autosave-retry-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (media, root) = (dir.join("Stage"), dir.join("Autosave"));
        std::fs::create_dir_all(&media).unwrap();
        std::fs::write(&root, b"a file where the folder goes").unwrap();
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.autosave_dir = Some(root.clone());
        app.run("media.configure", json!({"enabled": true, "folders": [media], "record_to": media})).unwrap();
        app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
        let track = app.engine.session().tracks[0].id;
        let path = take_into(&media, std::path::Path::new("Vox_01.wav"));
        app.take_plan = Some(Recording {
            start: 0,
            pass: None,
            punch: None,
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![Take { track, path, channels: 1, bus: false, input_offset: 0 }],
            new_playlists: false,
            placed: Vec::new(),
        });
        app.start_play(0, None, None);
        app.engine.transport.recording = true;
        app.write_autosave();
        let while_recording = app.ui.status.clone();
        app.stop_play();
        let stopped = (app.ui.status.clone(), app.autosaved_rev != app.engine.revision);
        app.start_recording(None);
        let refused = app.ui.status.clone();
        // The folder is fixed: Record's retry writes the plan.
        std::fs::remove_file(&root).unwrap();
        app.start_recording(None);
        let again = app.ui.status.clone();
        let saved = std::fs::read_dir(&root).map(|d| d.flatten().any(|d| d.path().join("recording.json").is_file())).unwrap_or(false);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(while_recording.contains("Autosave failed") && !while_recording.contains("take"), "{while_recording}");
        assert!(stopped.0.contains("before you quit") && stopped.0.contains("Autosave failed"), "{}", stopped.0);
        assert!(stopped.1, "the revision isn't marked as written");
        assert!(refused.starts_with("Cannot record:") && refused.contains("fix that before you quit"), "{refused}");
        assert!(!refused.contains("open it again"), "{refused}");
        assert!(again.starts_with("Cannot record:") && again.contains("open it again to recover that take"), "{again}");
        assert!(!again.contains("fix that"), "{again}");
        assert!(saved, "the plan is in the autosave now");
    }

    /// With no autosave folder, Stop gives up the plan of a take it couldn't read as it ends (the
    /// plan can't be kept, and nothing could recover it), says so, and Record isn't refused for it.
    #[test]
    fn without_an_autosave_folder_a_take_stop_cant_read_does_not_block_record() {
        use soundcraft_engine::io::{Recording, Take};
        let dir = std::env::temp_dir().join(format!("soundcraft-stop-unread-take-no-autosave-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let media = dir.join("Stage");
        std::fs::create_dir_all(&media).unwrap();
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.autosave_dir = None;
        app.run("media.configure", json!({"enabled": true, "folders": [media], "record_to": media})).unwrap();
        app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
        let track = app.engine.session().tracks[0].id;
        let take = soundcraft_engine::io::take_into(&media, std::path::Path::new("Vox_01.wav"));
        let header = soundcraft_engine::io::take_header(&take, 48_000, 1, 1_000).unwrap();
        std::fs::write(&take, [header, vec![0; 4_000]].concat()).unwrap();
        app.record_start = 120;
        app.take_plan = Some(Recording {
            start: 120,
            pass: None,
            punch: None,
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![Take { track, path: take.clone(), channels: 1, bus: false, input_offset: 0 }],
            new_playlists: false,
            placed: Vec::new(),
        });
        app.start_play(120, None, None);
        app.engine.transport.recording = true;
        let aside = dir.join("aside.wav");
        std::fs::rename(&take, &aside).unwrap();
        app.stop_play();
        let (plan_left, status) = (app.take_plan.clone(), app.ui.status.clone());
        app.start_recording(None);
        let after_record = app.ui.status.clone();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(plan_left.is_none(), "{plan_left:?}");
        assert!(status.contains("no autosave folder") && !status.contains("waiting"), "{status}");
        assert!(!after_record.contains("still waiting to be placed"), "{after_record}");
    }

    /// What a launch after a crash now would find of the autosave in `folder`: a copy of it, as the open session
    /// still holds the folder's lock.
    pub(in crate::app) fn left_by_a_crash_now(folder: &std::path::Path) -> (tempfile::TempDir, soundcraft_engine::autosave::Leftover) {
        fn copy(from: &std::path::Path, to: &std::path::Path) {
            std::fs::create_dir(to).unwrap();
            for entry in std::fs::read_dir(from).unwrap().flatten() {
                let (from, to) = (entry.path(), to.join(entry.file_name()));
                if from.is_dir() {
                    copy(&from, &to);
                } else if entry.file_name().to_string_lossy().ends_with(".lock") {
                    // (Windows lets no one read a locked file)
                    std::fs::write(to, "").unwrap();
                } else {
                    std::fs::copy(&from, to).unwrap();
                }
            }
        }
        let root = tempfile::tempdir().unwrap();
        copy(folder, &root.path().join("Untitled"));
        let left = soundcraft_engine::autosave::leftovers(root.path()).remove(0);
        (root, left)
    }

    /// The playhead is sent elsewhere while recording, the ways the window does it: Play from another place, the
    /// range played round or once, and Play Edit. That ends the pass, and Recover after a crash brings back what it placed.
    #[test]
    fn a_recording_played_from_elsewhere_recovers_as_stop_places_it() {
        let here = Range::new(480_000, 528_000);
        for (looped, restart) in [
            (true, soundcraft_engine::TransportRequest::PlayFrom(960_000)),
            (true, soundcraft_engine::TransportRequest::PlaySelection),
            (true, soundcraft_engine::TransportRequest::PlayRange(Range::new(960_000, 1_056_000))),
            (false, soundcraft_engine::TransportRequest::PlayFrom(960_000)),
            (false, soundcraft_engine::TransportRequest::PlayRange(here)),
        ] {
            let case = format!("looped: {looped}, {restart:?}");
            let dir = std::env::temp_dir().join(format!("soundcraft-midi-restart-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            let engine = soundcraft_engine::Engine::default();
            let player = soundcraft_playback::Player::new(engine.session_arc());
            let mut app = SoundApp::new(engine, Some(player), crate::Services::default());
            app.autosave_dir = Some(dir.clone());
            app.midi_inputs = Some(soundcraft_playback::midi::MidiInputs::with_port_names(Vec::new(), vec!["Keys".into()]));
            app.attach_midi(app.player.as_ref().unwrap());
            let track =
                app.engine.execute("track.new", &json!({"name": "Keys", "kind": "instrument", "format": "stereo"})).unwrap()["tracks"][0].clone();
            app.engine.execute("mix.record_arm", &json!({"tracks": [track], "value": true})).unwrap();
            app.engine.session_mut().edit.selection = here;
            app.engine.session_mut().edit.loop_playback = looped;
            // Playing already when Record is pressed: a loop that is playing goes on.
            app.play_from_selection();
            let started = std::time::Instant::now();
            let waiting = || started.elapsed() < std::time::Duration::from_secs(10);
            let played = |app: &mut SoundApp, key: u8| {
                let (from, known) = (app.player.as_ref().unwrap().position(), app.midi_take.len());
                while app.player.as_ref().unwrap().position() == from && waiting() {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                let feed = std::sync::Arc::clone(app.midi_inputs.as_ref().unwrap().feed());
                for message in [[0x90, key, 100], [0x80, key, 0]] {
                    feed.receive(0, &message);
                    std::thread::sleep(std::time::Duration::from_millis(60));
                    app.service_midi(0.0);
                }
                assert!(app.midi_take.len() > known, "{key} was recorded");
            };
            while !here.contains(app.player.as_ref().unwrap().position()) && waiting() {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            app.start_recording(None);
            assert!(app.engine.transport.recording, "{case}: {}", app.ui.status);
            played(&mut app, 60);
            app.engine.transport_requests.push(restart);
            app.handle_transport(1.0 / 60.0);
            // The pass ended there, as at Stop.
            assert!(!app.engine.transport.recording && app.is_playing(), "{case}");
            app.autosave_changes();
            app.autosaver.as_ref().unwrap().flush().unwrap();

            let folder = std::fs::read_dir(&dir).unwrap().flatten().map(|d| d.path()).next().unwrap();
            let (_copy, left) = left_by_a_crash_now(&folder);
            let mut next = soundcraft_engine::Engine::default();
            soundcraft_engine::autosave::recover(&mut next, &left).unwrap();
            app.stop_play();
            let _ = std::fs::remove_dir_all(&dir);
            // Where each clip is, and its notes. A clip's end is where the playhead stood, a moment later at Stop.
            let clips = |e: &soundcraft_engine::Engine| {
                let clips = e.session().tracks.iter().flat_map(|t| &t.playlists).flat_map(|p| &p.clips);
                clips
                    .map(|c| match &c.content {
                        soundcraft_model::ClipContent::Midi { sequence, .. } => (c.start, sequence.notes.clone()),
                        _ => (c.start, Vec::new()),
                    })
                    .collect::<Vec<_>>()
            };
            let (stopped, recovered) = (clips(&app.engine), clips(&next));
            assert!(!stopped.is_empty(), "{case}");
            assert_eq!(recovered, stopped, "{case}");
        }
    }

    /// What was played in the last moment before Stop reaches the recovery as well: with the disk refusing
    /// the session with the clips, the take's own file is all a crash leaves. That holds for notes of that
    /// moment, and for a key held since long before it, which comes back as long as it was held.
    #[test]
    fn the_last_notes_before_stop_come_back_when_the_clips_could_not_be_autosaved() {
        for held in [false, true] {
            let dir = std::env::temp_dir().join(format!("soundcraft-midi-last-{held}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            let engine = soundcraft_engine::Engine::default();
            let player = soundcraft_playback::Player::new(engine.session_arc());
            let mut app = SoundApp::new(engine, Some(player), crate::Services::default());
            app.autosave_dir = Some(dir.clone());
            app.midi_inputs = Some(soundcraft_playback::midi::MidiInputs::with_port_names(Vec::new(), vec!["Keys".into()]));
            app.attach_midi(app.player.as_ref().unwrap());
            let track =
                app.engine.execute("track.new", &json!({"name": "Keys", "kind": "instrument", "format": "stereo"})).unwrap()["tracks"][0].clone();
            app.engine.execute("mix.record_arm", &json!({"tracks": [track], "value": true})).unwrap();
            app.start_recording(None);
            assert!(app.engine.transport.recording, "{}", app.ui.status);
            app.autosaver.as_ref().unwrap().flush().unwrap();
            let folder = std::fs::read_dir(&dir).unwrap().flatten().map(|d| d.path()).find(|d| d.join("recording.json").is_file()).unwrap();
            // The next session can't be written: files are where its checkpoints are made.
            (2..60).for_each(|n| std::fs::write(folder.join(format!(".pending-{n}")), "").unwrap());
            let started = std::time::Instant::now();
            while app.player.as_ref().unwrap().position() <= app.record_start && started.elapsed() < std::time::Duration::from_secs(10) {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            let feed = std::sync::Arc::clone(app.midi_inputs.as_ref().unwrap().feed());
            feed.receive(0, &[0x90, 60, 100]);
            if held {
                // In the file already, and Stop comes before the playhead is noted there again.
                while app.midi_take.is_empty() && started.elapsed() < std::time::Duration::from_secs(10) {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                    app.service_midi(0.0);
                }
                app.autosaver.as_ref().unwrap().flush().unwrap();
                std::thread::sleep(std::time::Duration::from_millis(60));
            } else {
                // Played after the last frame that collected any.
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
            app.stop_play();
            app.autosave_changes();
            assert!(app.autosaver.as_ref().unwrap().flush().is_err(), "the session with the clip was not to be written");

            let (_copy, left) = left_by_a_crash_now(&folder);
            let mut next = soundcraft_engine::Engine::default();
            soundcraft_engine::autosave::recover(&mut next, &left).unwrap();
            let clips = |e: &soundcraft_engine::Engine| {
                let clips = e.session().tracks.iter().flat_map(|t| t.clips());
                clips.map(|c| (c.start, c.length, c.content.clone())).collect::<Vec<_>>()
            };
            let live = clips(&app.engine);
            assert_eq!(live.len(), 1);
            assert!(matches!(&live[0].2, soundcraft_model::ClipContent::Midi { sequence, .. } if sequence.notes.len() == 1), "{live:?}");
            assert_eq!(clips(&next), live, "held: {held}");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    /// SoundCraft crashes while a long take is still being finished: the audio comes back, and the MIDI played beside it
    /// with every note, those of the last moment before Stop too.
    #[test]
    fn midi_beside_a_long_take_comes_back_when_a_crash_comes_before_it_is_placed() {
        use soundcraft_engine::io::{Recording, Take};
        for last_moment in [false, true] {
            let dir = std::env::temp_dir().join(format!("soundcraft-midi-long-take-{last_moment}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            let (media, root) = (dir.join("Stage"), dir.join("Autosave"));
            std::fs::create_dir_all(&media).unwrap();
            let engine = soundcraft_engine::Engine::default();
            let player = soundcraft_playback::Player::new(engine.session_arc());
            let mut app = SoundApp::new(engine, Some(player), crate::Services::default());
            app.autosave_dir = Some(root.clone());
            app.run("media.configure", json!({"enabled": true, "folders": [media], "record_to": media})).unwrap();
            app.midi_inputs = Some(soundcraft_playback::midi::MidiInputs::with_port_names(Vec::new(), vec!["Keys".into()]));
            app.attach_midi(app.player.as_ref().unwrap());
            app.run("track.new", json!({"count": 1, "format": "mono", "name": "Vox"})).unwrap();
            let vox = app.engine.session().tracks[0].id;
            let keys = json!({"name": "Keys", "kind": "instrument", "format": "stereo"});
            let keys = app.engine.execute("track.new", &keys).unwrap()["tracks"][0].clone();
            app.engine.execute("mix.record_arm", &json!({"tracks": [keys], "value": true})).unwrap();
            app.start_recording(None);
            assert!(app.engine.transport.recording, "{}", app.ui.status);
            let take = soundcraft_engine::io::take_into(&media, std::path::Path::new("Vox_01.wav"));
            let frames = FINISH_IN_BACKGROUND / 4;
            let header = soundcraft_engine::io::take_header(&take, 48_000, 1, frames).unwrap();
            let len = header.len() as u64 + frames * 4;
            std::fs::write(&take, header).unwrap();
            std::fs::OpenOptions::new().write(true).open(&take).unwrap().set_len(len).unwrap();
            app.take_plan = Some(Recording {
                start: 0,
                pass: None,
                punch: None,
                placement_offset: 0,
                record_offset: 0,
                rate: 48_000,
                takes: vec![Take { track: vox, path: take, channels: 1, bus: false, input_offset: 0 }],
                new_playlists: false,
                placed: Vec::new(),
            });
            let started = std::time::Instant::now();
            let waiting = || started.elapsed() < std::time::Duration::from_secs(10);
            while app.player.as_ref().unwrap().position() <= app.record_start && waiting() {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            let feed = std::sync::Arc::clone(app.midi_inputs.as_ref().unwrap().feed());
            feed.receive(0, &[0x90, 60, 100]);
            std::thread::sleep(std::time::Duration::from_millis(100));
            feed.receive(0, &[0x80, 60, 0]);
            while app.midi_take.len() < 2 && waiting() {
                std::thread::sleep(std::time::Duration::from_millis(5));
                app.service_midi(0.0);
            }
            if last_moment {
                // Played after the last frame that collected any.
                feed.receive(0, &[0x90, 64, 100]);
                std::thread::sleep(std::time::Duration::from_millis(100));
                feed.receive(0, &[0x80, 64, 0]);
            }
            app.stop_play();
            assert!(app.finishing.is_some(), "{}", app.ui.status);
            app.autosaver.as_ref().unwrap().flush().unwrap();
            let folder = std::fs::read_dir(&root).unwrap().flatten().map(|d| d.path()).find(|d| d.join("recording.json").is_file()).unwrap();
            let (_copy, left) = left_by_a_crash_now(&folder);
            let mut next = soundcraft_engine::Engine::default();
            next.execute("media.configure", &json!({"enabled": true, "folders": [media], "record_to": media})).unwrap();
            soundcraft_engine::autosave::recover(&mut next, &left).unwrap();
            app.finish_waiting_pass();
            // Where each clip is, and its notes. A clip's end is where the playhead stood, a moment later at Stop.
            let clips = |e: &soundcraft_engine::Engine| {
                let clips = e.session().tracks.iter().flat_map(|t| t.clips());
                clips
                    .map(|c| match &c.content {
                        soundcraft_model::ClipContent::Midi { sequence, .. } => (c.start, sequence.notes.clone()),
                        _ => (c.start, Vec::new()),
                    })
                    .collect::<Vec<_>>()
            };
            let (stopped, recovered) = (clips(&app.engine), clips(&next));
            app.close_autosave();
            drop((app, next));
            let _ = std::fs::remove_dir_all(&dir);
            assert_eq!(stopped.len(), 2, "last moment: {last_moment}");
            assert_eq!(recovered, stopped, "last moment: {last_moment}");
        }
    }

    /// What is played in a pass only becomes a clip at Stop: a crash before that must not lose it.
    #[test]
    fn midi_played_before_a_crash_comes_back_on_recovery() {
        let dir = std::env::temp_dir().join(format!("soundcraft-midi-crash-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let engine = soundcraft_engine::Engine::default();
        let player = soundcraft_playback::Player::new(engine.session_arc());
        let mut app = SoundApp::new(engine, Some(player), crate::Services::default());
        app.autosave_dir = Some(dir.clone());
        app.midi_inputs = Some(soundcraft_playback::midi::MidiInputs::with_port_names(Vec::new(), vec!["Keys".into()]));
        app.attach_midi(app.player.as_ref().unwrap());
        let track = app.engine.execute("track.new", &json!({"name": "Keys", "kind": "instrument", "format": "stereo"})).unwrap()["tracks"][0].clone();
        app.engine.execute("mix.record_arm", &json!({"tracks": [track], "value": true})).unwrap();
        // Not through `handle_transport`: it also reads the transport back, which can catch the audio
        // thread before it has read the Play, and then ends the pass at once (#3061).
        app.start_recording(None);
        assert!(app.engine.transport.recording, "{}", app.ui.status);
        // The note is played once the audio thread runs the pass, and waited for until it is written down.
        let started = std::time::Instant::now();
        let waiting = || started.elapsed() < std::time::Duration::from_secs(10);
        while app.player.as_ref().unwrap().position() <= app.record_start && waiting() {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let feed = std::sync::Arc::clone(app.midi_inputs.as_ref().unwrap().feed());
        feed.receive(0, &[0x90, 60, 100]);
        while app.midi_take.is_empty() && waiting() {
            std::thread::sleep(std::time::Duration::from_millis(5));
            app.service_midi(0.0);
        }
        app.autosaver.as_ref().unwrap().flush().unwrap();

        let folder = std::fs::read_dir(&dir).unwrap().flatten().map(|d| d.path()).find(|d| d.join("recording.json").is_file()).unwrap();
        let (_copy, left) = left_by_a_crash_now(&folder);
        let mut next = soundcraft_engine::Engine::default();
        soundcraft_engine::autosave::recover(&mut next, &left).unwrap();
        let clips = |e: &soundcraft_engine::Engine| e.session().tracks.iter().map(|t| t.clips().len()).sum::<usize>();
        assert_eq!((clips(&app.engine), clips(&next)), (0, 1), "the note is only in the recovery");
        app.stop_play();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// SysEx played in a pass comes back after a crash as well: what a frame collected, and what came after the last one,
    /// while the clips Stop made are in no autosave yet.
    #[test]
    fn sysex_played_before_a_crash_comes_back_on_recovery() {
        let dir = tempfile::tempdir().unwrap();
        let engine = soundcraft_engine::Engine::default();
        let player = soundcraft_playback::Player::new(engine.session_arc());
        let mut app = SoundApp::new(engine, Some(player), crate::Services::default());
        app.autosave_dir = Some(dir.path().to_owned());
        app.midi_inputs = Some(soundcraft_playback::midi::MidiInputs::with_port_names(Vec::new(), vec!["Keys".into()]));
        app.attach_midi(app.player.as_ref().unwrap());
        let track = app.engine.execute("track.new", &json!({"name": "Keys", "kind": "instrument"})).unwrap()["tracks"][0].clone();
        app.engine.execute("mix.record_arm", &json!({"tracks": [track], "value": true})).unwrap();
        app.start_recording(None);
        assert!(app.engine.transport.recording, "{}", app.ui.status);
        let started = std::time::Instant::now();
        let waiting = || started.elapsed() < std::time::Duration::from_secs(10);
        while app.player.as_ref().unwrap().position() <= app.record_start && waiting() {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let feed = std::sync::Arc::clone(app.midi_inputs.as_ref().unwrap().feed());
        let sent = [vec![0xF0, 0x7D, 0x01, 0xF7], vec![0xF0, 0x7D, 0x02, 0xF7]];
        feed.receive(0, &sent[0]);
        while app.midi_take.is_empty() && waiting() {
            std::thread::sleep(std::time::Duration::from_millis(5));
            app.service_midi(0.0);
        }
        feed.receive(0, &sent[1]);
        // (the audio thread writes it down as it plays on)
        let from = app.player.as_ref().unwrap().position();
        while app.player.as_ref().unwrap().position() < from + 9_600 && waiting() {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let to = app.player.as_ref().unwrap().position();
        app.finish_midi_take(None, false, true, in_a_line(Range::new(app.record_start, to)));
        app.autosaver.as_ref().unwrap().flush().unwrap();

        let folder = std::fs::read_dir(dir.path()).unwrap().flatten().map(|d| d.path()).find(|d| d.join("recording.json").is_file()).unwrap();
        let (_copy, left) = left_by_a_crash_now(&folder);
        let mut next = soundcraft_engine::Engine::default();
        soundcraft_engine::autosave::recover(&mut next, &left).unwrap();
        app.stop_play();
        let messages = |e: &soundcraft_engine::Engine| {
            let clips = e.session().tracks.iter().flat_map(|t| t.clips());
            let sysex = clips.flat_map(|c| match &c.content {
                soundcraft_model::ClipContent::Midi { sequence } => sequence.sysex.clone(),
                _ => Vec::new(),
            });
            sysex.map(|m| (m.tick, [&[m.status], &m.data[..]].concat())).collect::<Vec<_>>()
        };
        let stopped = messages(&app.engine);
        assert_eq!(stopped.iter().map(|m| &m.1).collect::<Vec<_>>(), sent.iter().collect::<Vec<_>>());
        assert_eq!(messages(&next), stopped);
    }

    /// The newest events of a pass were dropped and nothing was played after them: a recovery says so as Stop
    /// does, whether that was noticed while the pass ran or as it ended.
    #[test]
    fn midi_dropped_last_before_a_crash_is_told_on_recovery() {
        for (while_recording, at_stop) in [(0, 0), (3, 0), (0, 3)] {
            let dir = std::env::temp_dir().join(format!("soundcraft-midi-lost-tail-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            let engine = soundcraft_engine::Engine::default();
            let player = soundcraft_playback::Player::new(engine.session_arc());
            let mut app = SoundApp::new(engine, Some(player), crate::Services::default());
            app.autosave_dir = Some(dir.clone());
            app.midi_inputs = Some(soundcraft_playback::midi::MidiInputs::with_port_names(Vec::new(), vec!["Keys".into()]));
            app.attach_midi(app.player.as_ref().unwrap());
            let track = app.engine.execute("track.new", &json!({"name": "Keys", "kind": "instrument"})).unwrap()["tracks"][0].clone();
            app.engine.execute("mix.record_arm", &json!({"tracks": [track], "value": true})).unwrap();
            app.start_recording(None);
            assert!(app.engine.transport.recording, "{}", app.ui.status);
            app.midi_take_lost = while_recording;
            app.service_midi(0.0);
            if at_stop > 0 {
                app.midi_take_lost = at_stop;
                app.finish_midi_take(None, false, true, in_a_line(Range::new(0, 48_000)));
            }
            app.autosaver.as_ref().unwrap().flush().unwrap();

            let folder = std::fs::read_dir(&dir).unwrap().flatten().map(|d| d.path()).find(|d| d.join("recording.json").is_file()).unwrap();
            let (_copy, left) = left_by_a_crash_now(&folder);
            let got = soundcraft_engine::autosave::recover_reporting(&mut soundcraft_engine::Engine::default(), &left).unwrap();
            app.stop_play();
            let _ = std::fs::remove_dir_all(&dir);
            assert_eq!(got.midi_gaps > 0, while_recording + at_stop > 0, "{while_recording} while recording, {at_stop} at Stop");
        }
    }

    /// Loop recording: what was played in the loop comes back in the loop, as Stop places it, however
    /// long the pre-roll before it was.
    #[test]
    fn loop_midi_played_before_a_crash_comes_back_in_the_loop() {
        use soundcraft_engine::io::MidiTakeEvent;
        let on_loop = Range { start: 48_000, end: 96_000 };
        let key = |at, status, data1| MidiTakeEvent { at, device: 0, status, data1, data2: 100, echo: false };
        let wrap = key(on_loop.end, MidiTakeEvent::WRAP, 0);
        // What was played, where the playhead was, and the notes that makes: pitch, start and end.
        let early_and_late = vec![key(60_000, 0x90, 60), key(62_000, 0x80, 60), key(90_000, 0x90, 64), key(92_000, 0x80, 64)];
        let held_over = vec![key(90_000, 0x90, 60), wrap, key(54_000, 0x80, 60), wrap, key(72_000, 0x90, 64)];
        let cases = [
            (early_and_late, 94_000, vec![(60, 60_000, 62_000), (64, 90_000, 92_000)]),
            (held_over, 84_000, vec![(60, 48_000, 54_000), (64, 72_000, 84_000), (60, 90_000, 96_000)]),
            // The playhead is ahead of what is heard, so it goes round first: the key is held to the loop's end.
            (vec![key(60_000, 0x90, 60)], 48_500, vec![(60, 60_000, 96_000)]),
        ];
        for (pre_roll, (played, playhead, notes)) in [None, Some(24_000), Some(48_000)].into_iter().flat_map(|p| cases.clone().map(|c| (p, c))) {
            let dir = std::env::temp_dir().join(format!("soundcraft-midi-loop-crash-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            app.autosave_dir = Some(dir.clone());
            app.midi_inputs = Some(soundcraft_playback::midi::MidiInputs::with_port_names(Vec::new(), vec!["Keys".into()]));
            let track =
                app.engine.execute("track.new", &json!({"name": "Keys", "kind": "instrument", "format": "stereo"})).unwrap()["tracks"][0].clone();
            app.run("mix.record_arm", json!({"tracks": [track], "value": true})).unwrap();
            app.run("edit.select", json!({"start": on_loop.start, "end": on_loop.end})).unwrap();
            app.run("options.loop_record", json!({"value": true})).unwrap();
            app.run("options.pre_post_roll", json!({"value": pre_roll.is_some()})).unwrap();
            app.engine.session_mut().edit.pre_roll = pre_roll.unwrap_or(0);
            app.start_recording(None);
            assert_eq!(app.record_start, on_loop.start - pre_roll.unwrap_or(0));
            let autosaver = app.autosaver.as_ref().unwrap();
            autosaver.midi_played(played, Vec::new(), playhead);
            autosaver.flush().unwrap();

            let folder = std::fs::read_dir(&dir).unwrap().flatten().map(|d| d.path()).find(|d| d.join("recording.json").is_file()).unwrap();
            let (_copy, left) = left_by_a_crash_now(&folder);
            let mut next = soundcraft_engine::Engine::default();
            soundcraft_engine::autosave::recover(&mut next, &left).unwrap();
            let s = next.session();
            let clip = s.tracks.iter().flat_map(|t| t.clips()).next().expect("the pass comes back");
            let soundcraft_model::ClipContent::Midi { sequence } = &clip.content else { panic!("not a MIDI clip") };
            let tick = |at| s.tempo.samples_to_ticks(at, s.sample_rate) - s.tempo.samples_to_ticks(on_loop.start, s.sample_rate);
            let back: Vec<_> = sequence.notes.iter().map(|n| (n.pitch, n.start, n.start + n.length)).collect();
            let expected: Vec<_> = notes.iter().map(|&(pitch, start, end)| (pitch, tick(start), tick(end))).collect();
            let _ = std::fs::remove_dir_all(&dir);
            assert_eq!((clip.range(), back), (on_loop, expected), "pre-roll {pre_roll:?}, playhead at {playhead}");
        }
    }

    /// While a take Stop couldn't read waits to be recovered, Record refuses a new pass, and says
    /// why, before anything starts: here a pass that records MIDI alone and would otherwise start
    /// (an instrument track in record, a MIDI device connected). The take's plan, as autosaved,
    /// stays as it was. With no take waiting, the same press starts the pass.
    #[test]
    fn record_waits_for_a_media_folder_take_stop_cant_read() {
        use soundcraft_engine::io::{Recording, Take};
        let dir = std::env::temp_dir().join(format!("soundcraft-record-after-unread-take-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (media, root, song) = (dir.join("Stage"), dir.join("Autosave"), dir.join("Song.scraft"));
        std::fs::create_dir_all(&media).unwrap();
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.autosave_dir = Some(root.clone());
        app.run("media.configure", json!({"enabled": true, "folders": [media], "record_to": media})).unwrap();
        app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
        app.run("track.new", json!({"kind": "instrument"})).unwrap();
        let (track, keys) = (app.engine.session().tracks[0].id, app.engine.session().tracks[1].id);
        app.run("mix.record_arm", json!({"tracks": [keys.0], "value": true})).unwrap();
        app.run("session.save_as", json!({"path": song})).unwrap();
        // The take of the pass before, which Stop can't read: its folder is away for the Stop.
        let take = soundcraft_engine::io::take_into(&media, std::path::Path::new("Vox_01.wav"));
        let header = soundcraft_engine::io::take_header(&take, 48_000, 1, 1_000).unwrap();
        std::fs::write(&take, [header, vec![0; 4_000]].concat()).unwrap();
        let plan = Recording {
            start: 120,
            pass: None,
            punch: None,
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![Take { track, path: take.clone(), channels: 1, bus: false, input_offset: 0 }],
            new_playlists: false,
            placed: Vec::new(),
        };
        app.record_start = 120;
        app.take_plan = Some(plan.clone());
        app.start_play(120, None, None);
        app.engine.transport.recording = true;
        let aside = dir.join("aside.wav");
        std::fs::rename(&take, &aside).unwrap();
        app.stop_play();
        std::fs::rename(&aside, &take).unwrap();
        assert_eq!(app.take_plan, Some(plan.clone()), "the plan outlives Stop");
        app.autosave_changes();
        app.autosaver.as_ref().unwrap().flush().unwrap();
        let saved_plan = || {
            let mut plans = std::fs::read_dir(&root).unwrap().flatten().filter_map(|d| std::fs::read(d.path().join("recording.json")).ok());
            let first = plans.next();
            assert!(plans.next().is_none(), "one autosave holds a plan");
            first
        };
        let before = saved_plan().expect("the autosave after Stop holds the plan");

        // A MIDI device, none of them real: a MIDI pass could start now.
        app.midi_inputs = Some(soundcraft_playback::midi::MidiInputs::with_port_names(Vec::new(), vec!["Keys".into()]));
        assert!(app.midi_connected() && soundcraft_engine::io::records_midi(&app.engine));
        let (revision, autosaved_rev) = (app.engine.revision, app.autosaved_rev);
        app.engine.transport_requests.push(TransportRequest::Record(Default::default()));
        app.handle_transport(1.0 / 60.0);
        let status = app.ui.status.clone();
        let refused = (app.engine.transport.recording, app.is_playing(), app.sim.is_some(), app.midi_take_inputs.len());
        let unchanged = (app.engine.revision == revision, app.autosaved_rev == autosaved_rev, app.take_plan == Some(plan));
        app.autosaver.as_ref().unwrap().flush().unwrap();
        let after = saved_plan();

        // The same press with no take waiting starts the pass.
        app.take_plan = None;
        app.engine.transport_requests.push(TransportRequest::Record(Default::default()));
        app.handle_transport(1.0 / 60.0);
        let started = (app.engine.transport.recording, app.is_playing(), app.midi_take_inputs.len());
        let new_plan = app.take_plan.as_ref().map(|p| p.takes.len());
        app.stop_play();
        let _ = std::fs::remove_dir_all(&dir);

        assert_eq!(refused, (false, false, false, 0), "nothing starts: recording, transport, MIDI");
        assert_eq!(unchanged, (true, true, true), "the session, its autosave and the plan stay as they were");
        assert_eq!(after, Some(before), "the autosaved plan is the take's still");
        assert!(status.starts_with("Cannot record:") && status.contains("Media Folder"), "{status}");
        assert_eq!(started, (true, true, 1), "an ordinary pass starts");
        assert_eq!(new_plan, Some(0), "a MIDI pass records no audio take");
    }

    #[test]
    fn a_punch_keeps_recording_for_the_reported_round_trip() {
        use std::time::Duration;
        let ms = Duration::from_millis;
        // An RME UFX on Core Audio at 256 frames: 321 samples out, 302 in, at 48 kHz.
        let (out, inp) = (Some(ms(6) + Duration::from_micros(687)), Some(ms(6) + Duration::from_micros(292)));
        assert_eq!(punch_tail(out, inp, Duration::ZERO, 0, 48_000.0), Some(ms(12) + Duration::from_micros(979)));
        assert_eq!(punch_tail(None, Some(ms(6)), Duration::ZERO, 0, 48_000.0), None);
        assert_eq!(punch_tail(Some(ms(6)), None, Duration::ZERO, 0, 48_000.0), None);
        assert_eq!(punch_tail(Some(ms(600)), Some(ms(600)), Duration::ZERO, 0, 48_000.0), None);
        // A record offset of -4800 places the take 100 ms earlier: the input records that much longer.
        assert_eq!(punch_tail(out, inp, Duration::ZERO, -4_800, 48_000.0), Some(ms(112) + Duration::from_micros(979)));
        assert_eq!(punch_tail(None, None, Duration::ZERO, -4_800, 48_000.0), Some(ms(100)));
        // A positive one places it later; the round trip still covers the punch.
        assert_eq!(punch_tail(out, inp, Duration::ZERO, 4_800, 48_000.0), Some(ms(12) + Duration::from_micros(979)));
        assert_eq!(punch_tail(None, None, Duration::ZERO, 4_800, 48_000.0), None);
        // Delay compensation of 71 samples: the last punched sample leaves the mix that much
        // later, and the take is placed by it, so the input waits for it as well. Without the
        // round trip (WASAPI reports no output latency) the take is still moved by it.
        let comp = Duration::from_micros(1_479);
        assert_eq!(punch_tail(out, inp, comp, 0, 48_000.0), Some(ms(14) + Duration::from_micros(458)));
        assert_eq!(punch_tail(out, inp, comp, -4_800, 48_000.0), Some(ms(114) + Duration::from_micros(458)));
        assert_eq!(punch_tail(None, Some(ms(6)), comp, 0, 48_000.0), Some(comp));
        assert_eq!(punch_tail(None, None, 2 * comp, 0, 48_000.0), Some(2 * comp));
    }

    /// A punch recording with one take; nothing is open, so only the record offset times it.
    fn app_punching(record_offset: Samples) -> SoundApp {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.ui.record_offset = record_offset;
        app.engine.transport.playing = true;
        app.engine.transport.recording = true;
        app.punch = Some(Range::new(48_000, 96_000));
        let take =
            soundcraft_engine::io::Take { track: TrackId(1), path: std::path::PathBuf::from("take.wav"), channels: 1, bus: false, input_offset: 0 };
        let placement_offset = -record_offset;
        app.take_plan = Some(soundcraft_engine::io::Recording {
            start: 0,
            pass: None,
            punch: app.punch,
            placement_offset,
            record_offset,
            rate: 48_000,
            takes: vec![take],
            new_playlists: false,
            placed: Vec::new(),
        });
        app
    }

    /// A take file of `frames` mono samples at 48 kHz at `path`, holding a ramp.
    fn write_wav(path: &std::path::Path, frames: usize) {
        let audio: Vec<u8> = (0..frames).flat_map(|i| (i as f32 / frames as f32).to_le_bytes()).collect();
        let header = soundcraft_engine::io::take_header(path, 48_000, 1, frames as u64).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, [header, audio].concat()).unwrap();
    }

    /// A take a record offset set wrong moves wholly out of what is recorded (a 1 s punch with
    /// +96,000, a loop pass stopped within 2 s with -96,000) places nothing, keeps its file, and
    /// the status says so and where the file is, not that the tracks received no input. In a
    /// session never saved the file is in the autosave folder's media folder, beside the
    /// session's autosave rather than in it, so it is still there after Quit. The status names the
    /// offset as it was set, also for a take recorded at half speed, which is placed by half of it.
    #[test]
    fn a_take_the_offset_moves_out_keeps_its_file_and_says_where() {
        let punched = Some(Range::new(48_000, 96_000));
        for (case, pass, punch, record_offset) in
            [("punch", None, punched, 96_000), ("loop", Some(48_000), None, -96_000), ("half speed", None, punched, 96_000)]
        {
            let dir = std::env::temp_dir().join(format!("soundcraft-offset-kept-{case}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            let root = dir.join("Autosave");
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            app.autosave_dir = Some(root.clone());
            app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
            let track = app.engine.session().tracks[0].id;
            let take = app.unsaved_media_dir().unwrap().join("Audio Files/Audio 1_01.wav");
            if case == "half speed" {
                let mut recorder = soundcraft_playback::record::Recorder::without_device(48_000, 1);
                recorder.set_speed(0.5);
                let files = soundcraft_playback::record::TakeFiles {
                    create_parent: true,
                    samples: u64::MAX,
                    part: soundcraft_engine::io::take_part,
                    header: soundcraft_engine::io::take_header,
                };
                recorder.arm(vec![(track, vec![0], take.clone())], files).unwrap();
                recorder.feed(&[0.5; 91_200]);
                app.recorder = Some(recorder);
            } else {
                write_wav(&take, 91_200);
            }
            let start = punch.map_or(0, |p: Range| p.start);
            app.ui.record_offset = record_offset;
            app.record_start = start;
            app.punch = punch;
            app.take_plan = Some(soundcraft_engine::io::Recording {
                start,
                pass,
                punch,
                placement_offset: -record_offset,
                record_offset,
                rate: 48_000,
                takes: vec![soundcraft_engine::io::Take { track, path: take.clone(), channels: 1, bus: false, input_offset: 0 }],
                new_playlists: false,
                placed: Vec::new(),
            });
            let end = app.take_end(None, false);
            app.complete_take(end);
            assert!(app.engine.session().track(track).unwrap().clips().is_empty(), "{case}");
            assert!(take.exists(), "{case}: the take stays on disk");
            let status = app.ui.status.clone();
            assert!(status.contains("record offset") && status.contains(&take.display().to_string()), "{case}: {status}");
            assert!(status.contains(&format!("({record_offset} samples)")), "{case}: {status}");
            assert!(!status.contains("received no input") && !status.contains("Loop-recorded"), "{case}: {status}");
            // Quit, with nothing to save.
            crate::dialogs::run_or_ask(&mut app, "app.quit", json!({})).unwrap();
            app.close_autosave();
            assert!(take.exists(), "{case}: Quit leaves the kept take");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    /// A loop recording on two tracks where only one input's offset moved its take past every pass:
    /// the status counts the passes of the track that placed them, and names the input offset and
    /// the kept file of the other.
    #[test]
    fn a_loop_take_one_input_offset_moved_out_is_counted_apart() {
        let dir = std::env::temp_dir().join(format!("soundcraft-loop-input-offset-kept-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.run("track.new", json!({"count": 2, "format": "mono"})).unwrap();
        let (a, b) = (app.engine.session().tracks[0].id, app.engine.session().tracks[1].id);
        let (fa, fb) = (dir.join("Audio Files/Audio 1_01.wav"), dir.join("Audio Files/Audio 2_01.wav"));
        write_wav(&fa, 91_200);
        write_wav(&fb, 91_200);
        app.take_plan = Some(soundcraft_engine::io::Recording {
            start: 0,
            pass: Some(48_000),
            punch: None,
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![
                soundcraft_engine::io::Take { track: a, path: fa.clone(), channels: 1, bus: false, input_offset: 0 },
                soundcraft_engine::io::Take { track: b, path: fb.clone(), channels: 1, bus: false, input_offset: -96_000 },
            ],
            new_playlists: false,
            placed: Vec::new(),
        });
        let end = app.take_end(None, false);
        app.complete_take(end);
        assert!(app.engine.session().track(b).unwrap().clips().is_empty() && fb.exists());
        let status = app.ui.status.clone();
        assert!(status.starts_with("Loop-recorded 2 take(s)"), "{status}");
        assert!(status.contains("An input offset moved 1 take(s)") && status.contains(&fb.display().to_string()), "{status}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// With no autosave folder a session never saved records into a temporary folder: a take the
    /// offset moved out is kept there, and the status asks to copy it elsewhere.
    #[test]
    fn a_take_kept_in_the_temporary_folder_asks_to_be_copied() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.autosave_dir = None;
        app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
        let track = app.engine.session().tracks[0].id;
        let take = app.unsaved_media_dir().unwrap().join("Audio Files/Audio 1_01.wav");
        write_wav(&take, 48_000);
        let punch = Some(Range::new(48_000, 96_000));
        app.take_plan = Some(soundcraft_engine::io::Recording {
            start: 48_000,
            pass: None,
            punch,
            placement_offset: -96_000,
            record_offset: 96_000,
            rate: 48_000,
            takes: vec![soundcraft_engine::io::Take { track, path: take.clone(), channels: 1, bus: false, input_offset: 0 }],
            new_playlists: false,
            placed: Vec::new(),
        });
        let end = TakeEnd { record_offset: 96_000, ..app.take_end(None, false) };
        app.complete_take(end);
        assert!(take.exists());
        assert!(app.ui.status.contains("Copy them somewhere safe"), "{}", app.ui.status);
        let _ = std::fs::remove_dir_all(app.fallback_take_dir.clone().unwrap());
    }

    /// A punch finished while the transport plays on (its tail ended, or a Locate or Play From
    /// settled it) adds a "Record" step while an automation pass is being written: what the pass
    /// wrote before stays in the pass's step, and what it writes after goes in a step of its own,
    /// not into "Record", so undoing the take leaves the automation and undoing the automation
    /// leaves the take.
    #[test]
    fn automation_written_around_a_finished_punch_stays_out_of_its_record_step() {
        let dir = std::env::temp_dir().join(format!("soundcraft-record-step-automation-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.run("track.new", json!({"count": 2, "format": "mono"})).unwrap();
        let (vox, gtr) = (app.engine.session().tracks[0].id, app.engine.session().tracks[1].id);
        let take = dir.join("Audio Files/Audio 1_01.wav");
        write_wav(&take, 3_000);
        let punch = Some(Range::new(1_000, 2_000));
        app.engine.transport.playing = true;
        app.record_start = 0;
        app.punch = punch;
        app.take_plan = Some(soundcraft_engine::io::Recording {
            start: 0,
            pass: None,
            punch,
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![soundcraft_engine::io::Take { track: vox, path: take.clone(), channels: 1, bus: false, input_offset: 0 }],
            new_playlists: false,
            placed: Vec::new(),
        });
        let points = |app: &SoundApp| {
            app.engine
                .session()
                .track(gtr)
                .unwrap()
                .lane(&soundcraft_model::AutoParam::Volume)
                .map_or(Vec::new(), |l| l.points.iter().map(|p| p.at).collect::<Vec<_>>())
        };
        // The pass writes, the punch is finished, and the pass writes on.
        app.engine.hold_merge(Some(PASS));
        app.put_point(gtr, "volume", 500, -6.0, i64::MIN);
        let end = TakeEnd { record_offset: 0, ..app.take_end(None, false) };
        app.complete_take(end);
        assert_eq!(app.engine.session().track(vox).unwrap().clips().len(), 1);
        app.put_point(gtr, "volume", 2_500, -12.0, 500);
        app.engine.hold_merge(None);
        assert_eq!(points(&app), [500, 2_500]);
        assert!(app.engine.undo());
        assert_eq!(points(&app), [500], "the writes after the take are a step of their own");
        assert_eq!(app.engine.session().track(vox).unwrap().clips().len(), 1, "undoing them leaves the take");
        assert!(app.engine.undo());
        assert!(app.engine.session().track(vox).unwrap().clips().is_empty(), "the Record step");
        assert_eq!(points(&app), [500], "undoing the take leaves the pass's earlier writes");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A Stop in the pre-roll, before the output reached the punch-in, records nothing whatever the
    /// record offset: +50,000 would move pre-roll audio into the punch range, and -96,000 keeps the
    /// input open 2 s past the Stop, but the punch range ends at the punch-in, so neither places a
    /// clip, the file is removed, and the status says the pass stopped before the punch-in.
    #[test]
    fn a_pre_roll_stop_records_nothing_whatever_the_offset() {
        for record_offset in [50_000_i64, -96_000] {
            let dir = std::env::temp_dir().join(format!("soundcraft-pre-roll-stop-{record_offset}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
            let track = app.engine.session().tracks[0].id;
            // Stopped at 24,000, half a second into a pre-roll from 0; the take holds that, and a
            // negative offset's tail after it.
            let take = dir.join("Audio Files/Audio 1_01.wav");
            write_wav(&take, 24_000 + usize::try_from(record_offset.min(0).unsigned_abs()).unwrap());
            let punch = Some(Range::new(48_000, 96_000));
            app.ui.record_offset = record_offset;
            app.record_start = 0;
            app.punch = punch;
            app.take_plan = Some(soundcraft_engine::io::Recording {
                start: 0,
                pass: None,
                punch,
                placement_offset: -record_offset,
                record_offset,
                rate: 48_000,
                takes: vec![soundcraft_engine::io::Take { track, path: take.clone(), channels: 1, bus: false, input_offset: 0 }],
                new_playlists: false,
                placed: Vec::new(),
            });
            app.advance_test_clock(std::time::Duration::ZERO);
            app.engine.transport.playing = true;
            app.engine.transport.recording = true;
            app.engine.transport.position = 24_000;
            app.stop_play();
            app.advance_test_clock(std::time::Duration::from_secs(3));
            app.settle_take_tail();
            assert!(app.engine.session().track(track).unwrap().clips().is_empty(), "{record_offset}: nothing placed");
            assert!(!take.exists(), "{record_offset}: the pre-roll take is removed");
            assert!(app.ui.status.contains("before the punch-in"), "{record_offset}: {}", app.ui.status);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn a_punch_out_waits_for_its_tail_without_blocking_the_frame() {
        // The longest wait there is: a record offset of -96000 keeps the input open 2 s at 48 kHz.
        let mut app = app_punching(-96_000);
        app.advance_test_clock(std::time::Duration::ZERO);
        let began = std::time::Instant::now();
        app.stop_play();
        assert!(began.elapsed() < std::time::Duration::from_millis(500), "Stop returned after {:?}", began.elapsed());
        assert!(!app.engine.transport.recording && !app.is_playing());
        // The take is finished on the first frame after its tail, as it was after the wait.
        assert!(app.take_plan.is_some(), "the take waits for its tail");
        app.advance_test_clock(std::time::Duration::from_millis(1_999));
        assert_eq!(app.poll_take_tail(), Some(std::time::Duration::from_millis(1)));
        assert!(app.take_plan.is_some(), "not before the tail is over");
        app.advance_test_clock(std::time::Duration::from_millis(1));
        assert_eq!(app.poll_take_tail(), None);
        assert!(app.take_plan.is_none() && app.take_tail.is_none(), "finished once the tail is over");
    }

    /// A take's input offset is that of the range holding the first input channel it records; a
    /// track with no input records silence and has none.
    #[test]
    fn a_take_takes_the_input_offset_of_its_first_input() {
        let offsets = [crate::input_offsets::InputOffset { first: 15, last: 22, samples: 42 }];
        // `In 15` is channel 14. A stereo take on `In 15-16` has its offset; one on `In 14-15`
        // follows `In 14`, which has none.
        assert_eq!(take_input_offset(&offsets, &[14]), 42);
        assert_eq!(take_input_offset(&offsets, &[14, 15]), 42);
        assert_eq!(take_input_offset(&offsets, &[13, 14]), 0);
        assert_eq!(take_input_offset(&offsets, &[5]), 0);
        assert_eq!(take_input_offset(&offsets, &[soundcraft_engine::no_input::NO_INPUT_CHANNEL]), 0);
        assert_eq!(take_input_offset(&[], &[14]), 0);
    }

    /// A negative input offset places its take earlier, as a negative record offset does: the
    /// punch keeps taking in that much longer. A positive one places it later, and shortens the
    /// wait a negative record offset asks for.
    #[test]
    fn a_negative_input_offset_lengthens_the_punch_tail() {
        // With a record offset of -480 (10 ms): -4_800 more is 110 ms, +240 leaves 5 ms, and
        // +4_800 places the take later than the punch: nothing to wait for.
        let ms = std::time::Duration::from_millis;
        for (input_offset, tail) in [(-4_800, Some(ms(110))), (240, Some(ms(5))), (4_800, None)] {
            let mut app = app_punching(-480);
            if let Some(plan) = app.take_plan.as_mut() {
                plan.takes[0].input_offset = input_offset;
            }
            app.advance_test_clock(std::time::Duration::ZERO);
            app.stop_play();
            assert_eq!(app.poll_take_tail(), tail, "input offset {input_offset}");
        }
    }

    /// A take's input offset is stored scaled by the take speed; the punch tail counts it as the
    /// time it stands for, like the record offset: at half speed −48 000 placed is −96 000 of
    /// time, which waits twice as long.
    #[test]
    fn the_punch_tail_counts_a_scaled_input_offset_as_time() {
        assert_eq!(input_offset_time(-48_000, 0.5), -96_000);
        assert_eq!(input_offset_time(-48_000, 1.0), -48_000);
        assert_eq!(input_offset_time(-48_000, 0.0), -48_000);
        let wait = |input_offset| punch_tail(None, None, std::time::Duration::ZERO, input_offset, 48_000.0);
        assert!(wait(input_offset_time(-48_000, 0.5)) > wait(-48_000));
        assert_eq!(wait(input_offset_time(-48_000, 0.5)), Some(std::time::Duration::from_secs(2)));
    }

    /// A Stop among a frame's transport requests starts the punch's tail after that frame polled
    /// for one: the frame still asks to be followed when the tail ends, not at the idle tick a
    /// second later, which a hidden or idle window would wait for.
    #[test]
    fn a_tail_started_by_a_queued_stop_asks_for_its_frame() {
        let ctx = egui::Context::default();
        let frame = |app: &mut SoundApp| {
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| app.logic(&ui.ctx().clone()));
            output.textures_delta.clear();
            output.viewport_output.get(&egui::ViewportId::ROOT).map(|v| v.repaint_delay)
        };
        // 480 samples: 10 ms at 48 kHz.
        let mut app = app_punching(-480);
        // The first frames of a new context ask for more at once; then only the idle tick is due.
        for _ in 0..3 {
            frame(&mut app);
        }
        // The clock stands still, so a frame longer than the tail doesn't end it.
        app.advance_test_clock(std::time::Duration::ZERO);
        app.engine.transport_requests.push(TransportRequest::Stop);
        let delay = frame(&mut app);
        assert!(app.take_tail.is_some(), "the Stop started the tail");
        assert!(delay.is_some_and(|d| d <= std::time::Duration::from_millis(10)), "next frame after {delay:?}");
    }

    /// The output or the disk fails while a punch records whose Stop starts a tail: the status goes
    /// by the take as it was placed, not by the one before it.
    #[test]
    fn a_fault_that_ends_a_punch_says_its_take_is_kept() {
        for output in [true, false] {
            let dir = std::env::temp_dir().join(format!("soundcraft-fault-in-punch-{output}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            let path = dir.join("Take_01.wav");
            write_wav(&path, 96_000);
            let mut app = app_punching(-480);
            app.engine.transport.recording = false;
            app.run("track.new", json!({"name": "Vocal", "format": "mono"})).unwrap();
            app.engine.transport.recording = true;
            app.engine.transport.position = 72_000;
            let track = app.engine.session().tracks[0].id;
            app.take_plan.as_mut().unwrap().takes = vec![soundcraft_engine::io::Take { track, path, channels: 1, bus: false, input_offset: 0 }];
            if output {
                app.output_failed(crate::app::OutputTrouble::Gone, "Interface");
            } else {
                app.input_failed(soundcraft_playback::record::Trouble::Disk("Take_01.wav: Input/output error".into()));
            }
            let placed = app.engine.session().track(track).unwrap().clips().len();
            let _ = std::fs::remove_dir_all(&dir);
            assert!(app.take_tail.is_none() && placed == 1, "output {output}");
            assert!(app.ui.status.contains("The take is kept"), "output {output}: {}", app.ui.status);
        }
    }

    /// The output fails after a punch-out, while the take is still in its tail: the take is placed,
    /// and what stays in the status is that playback stopped and how to go on.
    #[test]
    fn an_output_that_fails_in_a_punch_tail_still_says_so_after_the_take_is_placed() {
        let dir = std::env::temp_dir().join(format!("soundcraft-output-gone-in-tail-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("Take_01.wav");
        write_wav(&path, 96_000);
        let mut app = app_punching(-480);
        app.engine.transport.recording = false;
        app.run("track.new", json!({"name": "Vocal", "format": "mono"})).unwrap();
        app.engine.transport.recording = true;
        app.engine.transport.position = 72_000;
        let track = app.engine.session().tracks[0].id;
        app.take_plan.as_mut().unwrap().takes = vec![soundcraft_engine::io::Take { track, path, channels: 1, bus: false, input_offset: 0 }];
        app.engine.transport_requests.push(TransportRequest::Record(Default::default()));
        app.handle_transport(0.0);
        assert!(app.take_tail.is_some() && app.engine.transport.playing, "punched out, still playing");
        app.output_failed(crate::app::OutputTrouble::Gone, "Interface");
        app.settle_take_tail();
        let placed = app.engine.session().track(track).unwrap().clips().len();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(placed, 1, "the take is kept");
        assert!(app.ui.status.starts_with("Playback stopped"), "{}", app.ui.status);
    }

    /// The take of a punch still in its tail is placed before a command goes to the background: placed
    /// later, it would cost that command its result.
    #[test]
    fn a_command_in_the_background_comes_after_the_take_of_a_punch() {
        let dir = std::env::temp_dir().join(format!("soundcraft-work-in-tail-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("Take_01.wav");
        write_wav(&path, 96_000);
        let mut app = app_punching(-480);
        app.engine.transport.recording = false;
        app.run("track.new", json!({"name": "Vocal", "format": "mono"})).unwrap();
        app.run("track.new", json!({"name": "Long", "format": "mono"})).unwrap();
        let s = app.engine.session_mut();
        let (vocal, long) = (s.tracks[0].id, s.tracks[1].id);
        let len = 48_000 * 20;
        let audio = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; len]] };
        let source = soundcraft_engine::io::add_source(s, "Long", audio, None, soundcraft_model::FileFormat::Wav);
        let clip = s.new_clip_id();
        s.track_mut(long).unwrap().playlist_mut().unwrap().clips.push(soundcraft_model::Clip::audio(clip, "Long", source, 0, 0, len as i64));
        s.edit.selected_clips = vec![clip];
        s.edit.selected_tracks = vec![long];
        app.engine.transport.recording = true;
        app.engine.transport.position = 72_000;
        app.take_plan.as_mut().unwrap().takes = vec![soundcraft_engine::io::Take { track: vocal, path, channels: 1, bus: false, input_offset: 0 }];
        app.engine.transport_requests.push(TransportRequest::Record(Default::default()));
        app.handle_transport(0.0);
        assert!(app.take_tail.is_some(), "punched out");
        app.work.wait = std::time::Duration::ZERO;
        let shift = json!({"process": "pitch_shift", "params": {"semitones": 3.0}});
        crate::work::run(&mut app, "audiosuite.process", shift).unwrap();
        app.advance_test_clock(std::time::Duration::from_millis(20));
        app.poll_take_tail();
        while app.work.busy() {
            crate::work::step(&mut app, &egui::Context::default());
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(app.engine.session().track(vocal).unwrap().clips().len(), 1, "the take is kept");
        assert!(app.engine.session().track(long).unwrap().clips()[0].source() != Some(source), "{}", app.ui.status);
    }

    /// An input that went away during the tail gives the take nothing more: the take is finished
    /// at once, without holding the frame for the rest of the tail (up to 2 s).
    #[test]
    fn a_tail_whose_input_is_gone_is_finished_without_waiting() {
        let mut app = app_punching(-96_000);
        app.stop_play();
        assert!(app.take_tail.is_some());
        let began = std::time::Instant::now();
        app.end_take_tail();
        assert!(began.elapsed() < std::time::Duration::from_millis(500), "took {:?}", began.elapsed());
        assert!(app.take_tail.is_none() && app.take_plan.is_none());
    }

    /// Quit from the control channel while a punch is in its tail: the tail can end, and the take
    /// be placed, before the window closes. The take still stays in the autosave.
    #[test]
    fn a_take_in_its_tail_when_quit_was_asked_for_keeps_its_autosave() {
        let root = std::env::temp_dir().join(format!("soundcraft-quit-tail-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mut app = app_punching(-480);
        app.autosave_dir = Some(root.clone());
        // Something unsaved, so there is a session to keep (no track is added while recording).
        app.engine.transport.recording = false;
        app.run("track.new", json!({"name": "Vocal"})).unwrap();
        app.engine.transport.recording = true;
        app.stop_play();
        assert!(app.take_tail.is_some());
        app.request_quit();
        app.end_take_tail();
        assert!(app.take_tail.is_none() && !app.engine.transport.recording);
        app.close_autosave();
        assert_eq!(soundcraft_engine::autosave::leftovers(&root).len(), 1, "the take's session stays");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_new_pass_finishes_the_take_still_in_its_tail_first() {
        // 480 samples: 10 ms at 48 kHz.
        let mut app = app_punching(-480);
        app.stop_play();
        assert!(app.take_tail.is_some());
        // Play waits out the rest of the tail and finishes the take before it starts.
        app.start_play(0, None, None);
        assert!(app.take_tail.is_none() && app.take_plan.is_none());
    }

    /// A punch out while playing leaves the transport running; after a jump to another position
    /// during its tail (PlayFrom, Locate) the input would take in the new position's audio for the
    /// end of the punch. The take is finished first.
    #[test]
    fn a_jump_while_playing_finishes_the_take_still_in_its_tail_first() {
        for jump in [TransportRequest::PlayFrom(24_000), TransportRequest::Locate(24_000), TransportRequest::ReturnToZero] {
            let mut app = app_punching(-480);
            let midi_pass = app.end_capture();
            app.finish_recording(midi_pass);
            assert!(app.take_tail.is_some() && app.is_playing(), "punched out, still playing");
            app.engine.transport_requests.push(jump.clone());
            app.handle_transport(1.0 / 60.0);
            assert!(app.take_tail.is_none() && app.take_plan.is_none(), "{jump:?}: the take was finished before the jump");
        }
    }

    /// Record pressed while the last punch is still in its tail starts the next pass: the tail is
    /// placed first, so its plan is not taken for a take still waiting for its Media Folder.
    #[test]
    fn record_during_a_punch_tail_is_not_refused_as_a_waiting_take() {
        let mut app = app_punching(-480);
        app.stop_play();
        assert!(app.take_tail.is_some() && app.take_plan.is_some(), "the take waits for its tail");
        app.engine.transport_requests.push(TransportRequest::Record(Default::default()));
        app.handle_transport(1.0 / 60.0);
        assert!(app.take_tail.is_none(), "the tail was finished first");
        assert!(!app.ui.status.contains("still waiting to be placed"), "{}", app.ui.status);
    }

    /// A document replaced while a punch is in its tail places the take first: its plan is not
    /// autosaved and kept as one still waiting to be placed.
    #[test]
    fn a_punch_tail_is_not_kept_as_a_waiting_take_when_the_session_is_replaced() {
        let root = std::env::temp_dir().join(format!("soundcraft-replace-tail-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mut app = app_punching(-480);
        app.autosave_dir = Some(root.clone());
        app.stop_play();
        assert!(app.take_tail.is_some());
        let _ = app.run("session.new", json!({}));
        // The replaced session's autosave is let go of on the autosave thread: wait for it, as a
        // later launch would find the folder only after that (a scan while it is being deleted
        // sees it unlocked). Then only a plan kept as a waiting take leaves a folder: the replace
        // clears `take_plan` either way, so the leftovers are what tells.
        if let Some(w) = &app.autosaver {
            let _ = w.flush();
        }
        let left = soundcraft_engine::autosave::leftovers(&root);
        let _ = std::fs::remove_dir_all(&root);
        assert!(app.take_tail.is_none() && app.take_plan.is_none());
        assert!(left.is_empty(), "nothing kept for recovery: {}", left.len());
    }

    /// Return to Zero while recording ends the pass, as Locate does.
    #[test]
    fn return_to_zero_while_recording_ends_the_pass() {
        let (mut app, _track, take) = app_punched_to_60_000("punch-out-after-rtz");
        app.engine.transport_requests.push(TransportRequest::ReturnToZero);
        app.handle_transport(1.0 / 60.0);
        let _ = std::fs::remove_file(&take);
        assert!(!app.engine.transport.recording && app.take_plan.is_none(), "Return to Zero ends the pass");
    }

    /// Stems asked for over the control channel during a punch tail (not through `run`) hold the punch.
    #[test]
    fn stems_asked_for_during_a_punch_tail_place_the_take_first() {
        let dir = std::env::temp_dir().join(format!("soundcraft-stems-in-tail-{}", std::process::id()));
        let mut app = app_punching(-480);
        app.engine.session_mut().add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Mono, Some("Vox"));
        app.stop_play();
        assert!(app.take_tail.is_some());
        let (reply, _answer) = std::sync::mpsc::channel();
        crate::bounce::start_stems(&mut app, &json!({"dir": dir.to_string_lossy()}), reply).unwrap();
        (app.bounce, app.stems) = (None, None);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(app.take_tail.is_none() && app.take_plan.is_none(), "finished before the stems started");
    }

    /// Bounce Mix started from its dialog during a punch tail (not through `run`) bounces the punch
    /// too: the take is placed first.
    #[test]
    fn a_bounce_started_from_its_dialog_during_a_punch_tail_places_the_take_first() {
        let mut app = app_punching(-480);
        app.stop_play();
        assert!(app.take_tail.is_some());
        let path = std::env::temp_dir().join(format!("soundcraft-dialog-bounce-tail-{}.wav", std::process::id()));
        crate::bounce::start(&mut app, &json!({"path": path.to_string_lossy()}));
        app.bounce = None;
        let _ = std::fs::remove_file(&path);
        assert!(app.take_tail.is_none() && app.take_plan.is_none(), "finished before the bounce started");
    }

    /// Export Clips as Files confirmed from its dialog during a punch tail (not through `run`) holds the punch
    /// too: the take is placed before the export takes its copy of the session.
    #[test]
    fn a_clip_export_started_from_its_dialog_during_a_punch_tail_places_the_take_first() {
        let mut app = app_punching(-480);
        app.stop_play();
        assert!(app.take_tail.is_some());
        let dir = std::env::temp_dir().join(format!("soundcraft-dialog-clip-export-tail-{}", std::process::id()));
        crate::clip_export::start(&mut app, &egui::Context::default(), &json!({"dir": dir.to_string_lossy()}));
        app.clip_export.wait_for_export();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(app.take_tail.is_none() && app.take_plan.is_none(), "finished before the export started");
    }

    /// Half-Speed Playback during a punch's tail finishes the take before the pass slows down:
    /// the input would otherwise take in the output at half speed for the end of the punch.
    #[test]
    fn half_speed_while_playing_finishes_the_take_still_in_its_tail_at_full_speed() {
        let mut app = app_punching(-480);
        let player = soundcraft_playback::Player::new(app.engine.session_arc());
        player.play(0, None, None);
        app.player = Some(player);
        let midi_pass = app.end_capture();
        app.finish_recording(midi_pass);
        assert!(app.take_tail.is_some(), "punched out, the take in its tail");
        app.engine.transport_requests.push(TransportRequest::HalfSpeed);
        app.handle_transport(1.0 / 60.0);
        assert!(app.take_tail.is_none() && app.take_plan.is_none(), "the take was finished");
        assert_eq!(app.take_finished_at_speed, Some(1.0), "the take was finished before the pass slowed down");
        assert!(app.player.as_ref().is_some_and(|p| (p.speed() - 0.5).abs() < 1e-3), "then half-speed playback");
        if let Some(p) = &app.player {
            p.stop();
        }
    }

    #[test]
    fn a_take_in_its_tail_is_finished_before_the_session_is_closed() {
        let mut app = app_punching(-480);
        app.stop_play();
        crate::dialogs::ask_to_save(&mut app, "session.close", &json!({}));
        assert!(app.take_tail.is_none() && app.take_plan.is_none());
    }

    /// Save and Save As while a punch is in its tail save the punch: the take is placed first.
    #[test]
    fn a_save_during_a_punch_tail_places_the_take_first() {
        let mut app = app_punching(-480);
        app.stop_play();
        assert!(app.take_tail.is_some());
        let dir = std::env::temp_dir().join(format!("soundcraft-save-in-tail-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("Tail.scsession");
        let _ = app.run("session.save_as", json!({"path": path.to_string_lossy()}));
        assert!(app.take_tail.is_none() && app.take_plan.is_none(), "finished before the save");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A bounce or an export while a punch is in its tail (the control channel can ask at once
    /// after Stop) writes the punch too: the take is placed first.
    #[test]
    fn a_bounce_or_export_during_a_punch_tail_places_the_take_first() {
        let dir = std::env::temp_dir().join(format!("soundcraft-bounce-in-tail-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        for (id, file) in [("file.bounce_mix", "Tail.wav"), ("file.export_session_text", "Tail.txt")] {
            let mut app = app_punching(-480);
            app.stop_play();
            assert!(app.take_tail.is_some());
            let _ = app.run(id, json!({"path": dir.join(file).to_string_lossy()}));
            assert!(app.take_tail.is_none() && app.take_plan.is_none(), "{id}: finished before it ran");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A document replaced through the command path (the control channel calls `run` with no
    /// dialog) finishes the punch in its tail first, in the document it was recorded in.
    #[test]
    fn a_session_replaced_by_command_during_a_punch_tail_finishes_the_take_first() {
        for id in ["session.new", "session.close"] {
            let mut app = app_punching(-480);
            app.stop_play();
            assert!(app.take_tail.is_some());
            let _ = app.run(id, json!({}));
            assert!(app.take_tail.is_none() && app.take_plan.is_none(), "{id}: finished before the replacement");
            app.handle_transport(1.0 / 60.0);
            assert!(app.take_plan.is_none(), "{id}: no plan left for the new document");
        }
    }

    /// Recovering other work by command while a punch is in its tail places the take first: it is
    /// unsaved work of the open session, so the command is refused unless told to replace it.
    #[test]
    fn a_recovery_by_command_during_a_punch_tail_counts_the_take_as_unsaved_work() {
        let (mut app, track, take) = app_punched_to_60_000("recover-in-tail");
        app.ui.record_offset = -480;
        app.take_plan.as_mut().unwrap().placement_offset = 480;
        app.stop_play();
        assert!(app.take_tail.is_some());
        let clips = app.engine.session().track(track).unwrap().clips().len();
        app.engine.mark_clean();
        let refused = app.run("session.recovery.open", json!({"dir": "/nowhere"})).unwrap_err();
        let placed = app.engine.session().track(track).unwrap().clips().len();
        let _ = std::fs::remove_file(&take);
        assert!(app.take_tail.is_none() && placed > clips, "finished first");
        assert!(refused.contains("unsaved changes"), "{refused}");
    }

    /// The punch-out waits for no round trip of a second or more, so placement does not use one
    /// either: both go by `device_round_trip`.
    #[test]
    fn a_round_trip_the_tail_does_not_wait_for_does_not_place_the_take() {
        let ms = std::time::Duration::from_millis;
        assert_eq!(device_round_trip(Some(ms(600)), Some(ms(500))), None);
        assert_eq!(punch_tail(Some(ms(600)), Some(ms(500)), std::time::Duration::ZERO, 0, 48_000.0), None);
        assert_eq!(device_round_trip(Some(ms(6)), Some(ms(5))), Some(ms(11)));
        assert_eq!(device_round_trip(None, Some(ms(5))), None);
    }

    #[test]
    fn without_device_timing_only_the_record_offset_places_a_take() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        assert_eq!(app.placement_offset(48_000, None, app.ui.record_offset), 0);
        // A positive record offset places takes later: their first sample follows the start.
        app.ui.record_offset = 100;
        assert_eq!(app.placement_offset(48_000, None, app.ui.record_offset), -100);
        app.ui.record_offset = -64;
        assert_eq!(app.placement_offset(48_000, None, app.ui.record_offset), 64);
    }

    thread_local! {
        /// This thread's log lines, while `logged` collects them.
        static LOG_LINES: std::cell::RefCell<Option<Vec<String>>> = const { std::cell::RefCell::new(None) };
    }

    struct LogCapture;

    impl log::Log for LogCapture {
        fn enabled(&self, _: &log::Metadata) -> bool {
            true
        }
        fn log(&self, record: &log::Record) {
            LOG_LINES.with(|l| {
                if let Some(lines) = l.borrow_mut().as_mut() {
                    lines.push(record.args().to_string());
                }
            });
        }
        fn flush(&self) {}
    }

    /// What `f` logs on this thread; other tests' threads are not collected.
    fn logged(f: impl FnOnce()) -> Vec<String> {
        static INSTALL: std::sync::Once = std::sync::Once::new();
        INSTALL.call_once(|| {
            if log::set_logger(&LogCapture).is_ok() {
                log::set_max_level(log::LevelFilter::Info);
            }
        });
        LOG_LINES.with(|l| *l.borrow_mut() = Some(Vec::new()));
        f();
        LOG_LINES.with(|l| l.borrow_mut().take().unwrap_or_default())
    }

    /// A MIDI-only pass after an audio take does not arm the input, which still holds that take's
    /// capture moment: the pass places no audio, so it is not timed against that moment.
    #[test]
    fn a_midi_only_pass_after_an_audio_take_is_not_timed_by_that_take() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
        let track = app.engine.session().tracks[0].id;
        let take = std::env::temp_dir().join(format!("soundcraft-audio-then-midi-take-{}.wav", std::process::id()));
        write_wav(&take, 4_800);
        let placed = |lines: &[String]| lines.iter().any(|l| l.starts_with("recording placed"));
        // The audio take is placed by the devices' timing (here without it: nothing is open).
        let audio = logged(|| {
            app.engine.transport.recording = true;
            app.plan_recording(vec![soundcraft_engine::io::Take { track, path: take.clone(), channels: 1, bus: false, input_offset: 0 }], None);
            app.finish_recording(None);
        });
        assert!(placed(&audio), "the audio take is timed: {audio:?}");
        // The MIDI-only pass after it is not.
        let midi = logged(|| {
            app.engine.transport.recording = true;
            app.plan_recording(Vec::new(), None);
            app.finish_recording(None);
        });
        assert!(!placed(&midi), "a MIDI-only pass is not timed: {midi:?}");
        assert!(app.take_plan.is_none(), "the pass is finished");
        let _ = std::fs::remove_file(&take);
    }

    /// New, Open and Close Session keep an input opened first with the output (reopened now it
    /// would monitor a device cycle late), and close any other, as before: on WASAPI, ALSA or two
    /// devices the microphone does not stay open for the next document.
    #[test]
    fn a_new_document_keeps_only_an_input_opened_first_with_the_output() {
        for first in [true, false] {
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            let mut r = soundcraft_playback::record::Recorder::detached("Interface", 48_000, 1);
            r.opened_first = first;
            app.recorder = Some(r);
            app.engine.transport_requests.push(TransportRequest::ResetSession);
            app.handle_transport(0.0);
            assert_eq!(app.recorder.is_some(), first, "opened first: {first}");
            // The input kept is checked against the system default input again at the next record
            // or monitor, as the one that opens anew is the default of that moment.
            app.default_input_unchecked = false;
            app.default_input_tuner_checked = true;
            app.engine.transport_requests.push(TransportRequest::ResetSession);
            app.handle_transport(0.0);
            assert_eq!(app.default_input_unchecked, first, "opened first: {first}");
            assert_eq!(app.default_input_tuner_checked, !first, "opened first: {first}");
        }
    }

    #[test]
    fn the_autosaved_take_plan_carries_the_record_offset() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.ui.record_offset = -128;
        app.plan_recording(Vec::new(), None);
        // Recovery after a crash places the take by the plan as autosaved: as the take would be
        // placed on finishing without device timing.
        let saved = app.take_plan.as_ref().map(|p| p.placement_offset);
        assert_eq!(saved, Some(128));
        assert_eq!(saved, Some(app.placement_offset(app.record_start, None, app.ui.record_offset)));
    }

    /// A record offset changed while the pass records reaches the autosaved plan, which recovery
    /// places the take by, as the Stop places it by the offset at the punch-out; one changed in
    /// the punch tail does not.
    #[test]
    fn the_autosaved_take_plan_follows_a_record_offset_changed_while_recording() {
        let root = std::env::temp_dir().join(format!("soundcraft-offset-plan-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mut app = app_punching(0);
        app.autosave_dir = Some(root.clone());
        app.ui.record_offset = -480;
        app.follow_record_offset();
        assert_eq!(app.take_plan.as_ref().map(|p| p.placement_offset), Some(480));
        let _ = app.autosaver.as_ref().map(soundcraft_engine::autosave::Autosaver::flush);
        let saved: Vec<i64> = std::fs::read_dir(&root)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|d| std::fs::read_to_string(d.path().join("recording.json")).ok())
            .filter_map(|t| serde_json::from_str::<serde_json::Value>(&t).ok()?["placement_offset"].as_i64())
            .collect();
        assert_eq!(saved, [480], "the autosaved plan");
        app.stop_play();
        assert!(app.take_tail.is_some());
        app.ui.record_offset = 0;
        app.follow_record_offset();
        assert_eq!(app.take_plan.as_ref().map(|p| p.placement_offset), Some(480), "frozen at the punch-out");
        app.end_take_tail();
        let _ = std::fs::remove_dir_all(&root);
    }

    /// An input offset changed while the pass records reaches the plan, as the record offset
    /// does: the take is placed by the input offset at the punch-out. One changed in the punch tail
    /// does not move it.
    #[test]
    fn the_take_plan_follows_an_input_offset_changed_while_recording() {
        // A negative record offset keeps the input open after the punch-out: a tail to change it in.
        let mut app = app_punching(-480);
        // The take records In 15 (channel 14).
        app.take_inputs = vec![vec![14]];
        app.ui.input_offsets = vec![crate::input_offsets::InputOffset { first: 15, last: 16, samples: 42 }];
        app.follow_record_offset();
        assert_eq!(app.take_plan.as_ref().map(|p| p.takes[0].input_offset), Some(42), "followed while recording");
        app.stop_play();
        assert!(app.take_tail.is_some());
        app.ui.input_offsets.clear();
        app.follow_record_offset();
        assert_eq!(app.take_plan.as_ref().map(|p| p.takes[0].input_offset), Some(42), "frozen at the punch-out");
        app.end_take_tail();
    }

    /// A record offset changed on the frame of the Stop, after the plan followed it, still
    /// reaches the plan autosaved through the punch tail: recovery places the take by the offset
    /// its finishing does.
    #[test]
    fn the_take_plan_takes_the_record_offset_of_the_punch_out() {
        let mut app = app_punching(0);
        app.ui.record_offset = -480;
        app.stop_play();
        assert!(app.take_tail.is_some());
        assert_eq!(app.take_tail.as_ref().map(|t| t.end.record_offset), Some(-480));
        assert_eq!(app.take_plan.as_ref().map(|p| p.placement_offset), Some(480), "as the tail places it");
        app.end_take_tail();
    }

    #[test]
    fn auditions_stop_at_the_first_that_does_not_fit() {
        let note = |n| TransportRequest::Audition { track: TrackId(1), note: Some(n), velocity: 100 };
        let mut reqs = vec![note(60), TransportRequest::Stop, note(62), note(64)];
        // The queue is full for the first push; the audio thread frees room right after.
        let mut pushed = Vec::new();
        let all = send_until_full(&mut reqs, |_, n, _| {
            pushed.push(n);
            pushed.len() > 1
        });
        assert!(!all, "a dropped note is reported");
        assert_eq!(pushed, [Some(60)], "nothing is sent after the failed push, so nothing gets in after the release");
        assert_eq!(reqs, [TransportRequest::Stop], "the dropped auditions are gone, the other requests stay");
    }

    /// The recorder stays open between passes with the last take's stamps and frame count, so a
    /// pass that doesn't record the input must neither be aligned by them nor wait on them.
    #[test]
    fn only_a_pass_that_records_the_input_is_aligned_and_waited_for() {
        for (case, bus) in [("MIDI only", None), ("bus only", Some(true)), ("input", Some(false))] {
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            let rate = app.engine.session().sample_rate.hz();
            let mut player = soundcraft_playback::Player::new(app.engine.session_arc());
            player.device_rate = rate;
            app.player = Some(player);
            let mut recorder = Recorder::without_device(rate, 1);
            recorder.share_output_clock_for_test();
            app.recorder = Some(recorder);
            // Places a take earlier, so a punch has input to wait for.
            app.ui.record_offset = -480;
            app.run("edit.select", json!({"start": 0, "end": 48_000})).unwrap();
            let take = |bus| soundcraft_engine::io::Take {
                track: TrackId(1),
                path: std::path::PathBuf::from("take.wav"),
                channels: 1,
                bus,
                input_offset: 0,
            };
            app.begin_recording(bus.map(take).into_iter().collect(), None);
            let input = bus == Some(false);
            assert_eq!(app.record_alignment_pending, input, "{case}");
            assert_eq!(app.waiting_for_punch_tail(0.0), input, "{case}");
        }
    }

    #[test]
    fn punch_tail_wait_ends_after_capture_or_a_stall() {
        let mut plan = soundcraft_engine::io::Recording {
            start: 0,
            pass: None,
            punch: Some(Range::new(0, 400)),
            placement_offset: 128,
            record_offset: 0,
            rate: 48_000,
            takes: vec![],
            new_playlists: false,
            placed: Vec::new(),
        };
        let mut deadline = None;
        assert!(punch_tail_pending(&plan, 400, 1.0, &mut deadline));
        assert!(!punch_tail_pending(&plan, 528, 1.5, &mut deadline));
        assert!(!punch_tail_pending(&plan, 400, 3.1, &mut deadline));
        plan.pass = Some(400);
        assert!(!punch_tail_pending(&plan, 400, 1.0, &mut None));
        plan.pass = None;
        plan.placement_offset = 0;
        assert!(!punch_tail_pending(&plan, 1, 1.0, &mut None));
    }

    #[test]
    fn audition_plays_the_captured_range_once_and_stop_keeps_the_current_selection() {
        let mut session = soundcraft_model::Session::default();
        let unit = i64::from(session.sample_rate.hz());
        session.edit.selection = Range::new(4 * unit, 6 * unit);
        session.edit.pre_roll = unit;
        session.edit.post_roll = 2 * unit;
        session.edit.pre_post_roll = true;
        session.edit.loop_playback = true;
        session.edit.insertion_follows_playback = true;
        let mut app = SoundApp::new(soundcraft_engine::Engine::new(session), None, crate::Services::default());
        app.run("transport.audition", json!({"part": "start_with_pre_roll"})).unwrap();
        app.run("edit.select", json!({"start": 10 * unit, "end": 12 * unit})).unwrap();
        app.engine.session_mut().edit.post_roll = 0;
        let later_selection = app.engine.session().edit.selection;

        app.handle_transport(0.0);
        assert_eq!(app.sim, Some((3 * unit, Some(6 * unit), None)));
        assert!(app.is_playing());
        app.handle_transport(2.5);
        assert!(app.is_playing());
        app.handle_transport(1.0);
        assert!(!app.is_playing());
        assert_eq!(app.engine.transport.position, 6 * unit);
        assert_eq!(app.engine.session().edit.selection, later_selection);

        app.run("transport.audition", json!({"part": "pre_roll"})).unwrap();
        app.handle_transport(0.0);
        assert!(app.is_playing());
        app.run("transport.stop", json!({})).unwrap();
        app.handle_transport(0.0);
        assert_eq!(app.engine.session().edit.selection, later_selection);

        app.run("transport.play", json!({"from": 7 * unit})).unwrap();
        app.handle_transport(0.0);
        app.run("transport.stop", json!({})).unwrap();
        app.handle_transport(0.0);
        assert!(!app.is_playing());
        assert_eq!(app.engine.session().edit.selection, Range::point(7 * unit));
    }

    #[test]
    fn the_fallback_take_folder_is_made_once_under_the_temporary_folder() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        let a = app.fallback_take_dir().unwrap();
        assert_eq!(a.parent(), Some(std::env::temp_dir().as_path()));
        assert!(a.is_dir());
        assert_eq!(app.fallback_take_dir().unwrap(), a, "the same folder for the rest of the run");
        let _ = std::fs::remove_dir_all(&a);
    }

    #[test]
    fn a_recording_refused_without_an_input_makes_no_folder() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.run("track.new", json!({"name": "Vox", "kind": "audio", "format": "mono"})).unwrap();
        app.run("mix.record_arm", json!({"value": true})).unwrap();
        app.start_recording(None);
        assert!(app.ui.status.contains("no audio input device"), "{}", app.ui.status);
        assert_eq!(app.fallback_take_dir, None);
    }

    /// An instrument track recording MIDI from 192 000, half a second into the pass, with a note
    /// played at 200 000.
    fn midi_pass() -> SoundApp {
        use soundcraft_playback::midi::MidiInputs;
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.run("track.new", json!({"name": "Keys", "kind": "instrument", "format": "mono"})).unwrap();
        app.run("mix.record_arm", json!({"value": true})).unwrap();
        app.midi_inputs = Some(MidiInputs::with_port_names(Vec::new(), vec!["Keys".to_string()]));
        app.run("transport.locate", json!({"at": 192_000})).unwrap();
        app.handle_transport(1.0 / 60.0);
        app.run("transport.record", json!({})).unwrap();
        app.handle_transport(1.0 / 60.0);
        app.handle_transport(0.5);
        assert!(app.engine.transport.recording && app.engine.transport.position > 200_000);
        play_note(&mut app, 200_000);
        app
    }

    fn play_note(app: &mut SoundApp, at: Samples) {
        use soundcraft_playback::midi::RecordedMidi;
        app.midi_take.push(RecordedMidi { at, port: 0, status: 0x90, data1: 60, data2: 100, arrived: 0, echo: false });
        app.midi_take.push(RecordedMidi { at: at + 2_400, port: 0, status: 0x80, data1: 60, data2: 0, arrived: 0, echo: false });
    }

    /// The first track's clips as (start, end, notes).
    fn takes(app: &SoundApp) -> Vec<(Samples, Samples, usize)> {
        let s = app.engine.session();
        let notes = |c: &soundcraft_model::Clip| match &c.content {
            soundcraft_model::ClipContent::Midi { sequence } => sequence.notes.len(),
            _ => 0,
        };
        s.tracks[0].clips().iter().map(|c| (c.range().start, c.range().end, notes(c))).collect()
    }

    /// A locate during a record pass (a ruler click, Go to End) ends the pass there: one clip
    /// from the record start to the press, with what was played in it and nothing played after,
    /// and the transport plays on from the new place without recording.
    #[test]
    fn a_locate_during_a_record_pass_ends_the_take_there_and_plays_on() {
        for (cmd, params) in [("transport.locate", json!({"at": 57_600})), ("transport.go_to_end", json!({}))] {
            let mut app = midi_pass();
            let pressed = app.engine.transport.position;
            app.run(cmd, params).unwrap();
            app.handle_transport(1.0 / 60.0);
            assert!(!app.engine.transport.recording, "{cmd}: the pass ends");
            assert!(app.is_playing(), "{cmd}: the transport plays on");
            let moved_to = app.engine.transport.position;
            assert_ne!(moved_to, pressed, "{cmd}: the transport moved");
            play_note(&mut app, moved_to + 4_800);
            app.handle_transport(1.0);
            app.run("transport.stop", json!({})).unwrap();
            app.handle_transport(1.0 / 60.0);
            assert_eq!(takes(&app), [(192_000, pressed, 1)], "{cmd}: one take, from the record start to the press");
        }
    }

    /// Rewind and Fast Forward during a record pass end the take at the press and stop the
    /// transport one step (a second) before or after it.
    #[test]
    fn rewind_and_fast_forward_during_a_record_pass_end_the_take_and_stop_a_step_away() {
        for (cmd, step) in [("transport.rewind", -48_000), ("transport.fast_forward", 48_000)] {
            for follow in [false, true] {
                let mut app = midi_pass();
                app.run("options.insertion_follows_playback", json!({"value": follow})).unwrap();
                let pressed = app.engine.transport.position;
                app.run(cmd, json!({})).unwrap();
                app.handle_transport(1.0 / 60.0);
                assert!(!app.engine.transport.recording && !app.is_playing(), "{cmd}: the transport stops");
                assert_eq!(app.position(), pressed + step, "{cmd}: a step from the press (insertion follows playback: {follow})");
                assert_eq!(takes(&app), [(192_000, pressed, 1)], "{cmd}: one take, from the record start to the press");
            }
        }
    }

    /// Return to Zero during a record pass ends the take there and stops the transport at zero.
    #[test]
    fn return_to_zero_during_a_record_pass_ends_the_take_and_stops_at_zero() {
        for follow in [false, true] {
            let mut app = midi_pass();
            app.run("options.insertion_follows_playback", json!({"value": follow})).unwrap();
            let pressed = app.engine.transport.position;
            app.run("transport.rtz", json!({})).unwrap();
            app.handle_transport(1.0 / 60.0);
            assert!(!app.engine.transport.recording && !app.is_playing(), "the transport stops");
            assert_eq!(app.position(), 0, "at zero (insertion follows playback: {follow})");
            assert_eq!(takes(&app), [(192_000, pressed, 1)], "one take, from the record start to the press");
        }
    }

    /// An audio take ended by a locate is trimmed at the locate: what the input took in after it
    /// is not kept, at half speed either.
    #[test]
    fn an_audio_take_ended_by_a_locate_is_trimmed_there() {
        for half_speed in [false, true] {
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
            let track = app.engine.session().tracks[0].id;
            // The take file holds more than the pass played up to the locate. At half speed it is
            // written at twice the input's rate, so it lasts as long as the timeline moved.
            let rate = if half_speed { 96_000 } else { 48_000 };
            let take = std::env::temp_dir().join(format!("soundcraft-locate-take-{}.wav", std::process::id()));
            let opts = craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav);
            std::fs::write(
                &take,
                craft_audio::encode(&craft_audio::AudioBuffer { sample_rate: rate, channels: vec![vec![0.0; 2 * rate as usize]] }, &opts).unwrap(),
            )
            .unwrap();
            app.record_start = 0;
            app.take_plan = Some(soundcraft_engine::io::Recording {
                start: 0,
                pass: None,
                punch: None,
                placement_offset: 0,
                record_offset: 0,
                rate,
                takes: vec![soundcraft_engine::io::Take { track, path: take.clone(), channels: 1, bus: false, input_offset: 0 }],
                new_playlists: false,
                placed: Vec::new(),
            });
            if half_speed {
                app.player = Some(soundcraft_playback::Player::new(app.engine.session_arc()));
                app.run("transport.half_speed", json!({})).unwrap();
                app.handle_transport(0.0);
            } else {
                app.start_play(0, None, None);
            }
            app.engine.transport.recording = true;
            let since = std::time::Instant::now();
            while app.player.as_ref().is_some_and(|p| p.position() < 2_400) {
                assert!(since.elapsed() < std::time::Duration::from_secs(5), "the player moves");
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            app.handle_transport(0.5);
            let pressed = app.engine.transport.position;
            app.run("transport.locate", json!({"at": 0})).unwrap();
            app.handle_transport(1.0 / 60.0);
            assert!(!app.engine.transport.recording && app.is_playing(), "the pass ends and the transport plays on");
            let clips = app.engine.session().track(track).unwrap().clips().to_vec();
            assert_eq!(clips.len(), 1, "half speed: {half_speed}");
            assert_eq!(clips[0].start, 0, "half speed: {half_speed}");
            // The player runs on between the frame and the locate, so its take may end a little later.
            let end = clips[0].end();
            assert!(if half_speed { (pressed..96_000).contains(&end) } else { end == pressed }, "half speed: {half_speed}, {pressed} {end}");
            let _ = std::fs::remove_file(&take);
        }
    }

    /// The requests that start playback over from another place while it plays.
    /// Their commands wait for Stop while a take runs, so the tests push the requests themselves.
    fn starting_over() -> [TransportRequest; 4] {
        let range = soundcraft_time::Range::new(48_000, 96_000);
        [TransportRequest::PlaySelection, TransportRequest::PlayRange(range), TransportRequest::HalfSpeed, TransportRequest::PlayFrom(48_000)]
    }

    /// Should one of these requests still reach the transport during a record
    /// pass (in a line, into a selection, round a loop) each ends the take at the press, with
    /// every note played up to there, and plays on without recording. A locate after it leaves
    /// that take alone.
    #[test]
    fn starting_playback_over_during_a_record_pass_ends_the_take_there() {
        for request in starting_over() {
            for pass in ["line", "punch", "loop"] {
                let mut app = match pass {
                    "line" => midi_pass(),
                    "punch" => midi_punch_pass(),
                    _ => midi_loop_pass(),
                };
                let pressed = app.engine.transport.position;
                play_note(&mut app, pressed - 4_800);
                app.engine.transport_requests.push(request.clone());
                app.handle_transport(1.0 / 60.0);
                assert!(!app.engine.transport.recording && app.is_playing(), "{request:?}, {pass}: the pass ends and the transport plays on");
                assert!(app.engine.transport.position < pressed, "{request:?}, {pass}: from its own place");
                // (a loop take covers its loop, as at Stop)
                let end = if pass == "loop" { 384_000 } else { pressed };
                assert_eq!(takes(&app), [(192_000, end, 2)], "{request:?}, {pass}: one take, with both notes");
                app.run("transport.locate", json!({"at": 480_000})).unwrap();
                app.handle_transport(0.1);
                app.run("transport.stop", json!({})).unwrap();
                app.handle_transport(1.0 / 60.0);
                assert_eq!(takes(&app), [(192_000, end, 2)], "{request:?}, {pass}: and it stays as it is");
            }
        }
    }

    /// The same for an audio take: it is placed to the press and its file stays, also when
    /// playback starts over from before the recording began and a locate follows.
    #[test]
    fn starting_playback_over_during_a_record_pass_keeps_the_audio_take() {
        for request in starting_over() {
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
            let track = app.engine.session().tracks[0].id;
            app.run("transport.locate", json!({"at": 96_000})).unwrap();
            app.handle_transport(0.0);
            let take = std::env::temp_dir().join(format!("soundcraft-started-over-take-{}.wav", std::process::id()));
            let opts = craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav);
            let audio = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.1; 62_400]] };
            std::fs::write(&take, craft_audio::encode(&audio, &opts).unwrap()).unwrap();
            app.record_start = 96_000;
            app.take_plan = Some(soundcraft_engine::io::Recording {
                start: 96_000,
                pass: None,
                punch: None,
                placement_offset: 0,
                record_offset: 0,
                rate: 48_000,
                takes: vec![soundcraft_engine::io::Take { track, path: take.clone(), channels: 1, bus: false, input_offset: 0 }],
                new_playlists: false,
                placed: Vec::new(),
            });
            app.start_play(96_000, None, None);
            app.engine.transport.recording = true;
            app.handle_transport(1.0);
            let pressed = app.engine.transport.position;
            app.engine.transport_requests.push(request.clone());
            app.handle_transport(0.3);
            app.run("transport.locate", json!({"at": 480_000})).unwrap();
            app.handle_transport(0.0);
            let kept = take.exists();
            let _ = std::fs::remove_file(&take);
            let clips = app.engine.session().track(track).unwrap().clips();
            assert_eq!(clips.iter().map(|c| (c.start, c.end())).collect::<Vec<_>>(), [(96_000, pressed)], "{request:?}: the take to the press");
            assert!(kept, "{request:?}: its file stays");
        }
    }

    /// A Stop and a move handled in one go, as from a control surface: with Insertion Follows Playback on, the
    /// next Play starts where the move went, not where the Stop was, nor at the start of the range that played.
    #[test]
    fn a_move_right_after_a_stop_is_where_the_next_play_starts() {
        let moves = [("transport.rtz", json!({})), ("transport.locate", json!({"at": 48_000})), ("transport.rewind", json!({"seconds": 1.0}))];
        for (follow, range, stop) in [
            (false, None, "transport.stop"),
            (true, None, "transport.stop"),
            (true, None, "transport.toggle"),
            (true, None, "transport.cancel_take"),
            (true, Some((0, 960_000)), "transport.stop"),
            (true, Some((24_000, 960_000)), "transport.toggle"),
        ] {
            for (id, params) in &moves {
                let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
                app.run("options.insertion_follows_playback", json!({"value": follow})).unwrap();
                app.run("transport.locate", json!({"at": 192_000})).unwrap();
                if let Some((start, end)) = range {
                    app.run("edit.select", json!({"start": start, "end": end})).unwrap();
                }
                app.run("transport.play", json!({})).unwrap();
                app.handle_transport(0.0);
                app.handle_transport(4.0);
                assert!(app.is_playing());
                app.run(stop, json!({})).unwrap();
                let at = app.run(id, params.clone()).unwrap()["at"].as_i64().unwrap();
                app.handle_transport(1.0 / 60.0);
                let what = format!("{stop}, {id}, range {range:?}, follow {follow}");
                assert!(!app.is_playing(), "{what}");
                assert_eq!((app.position(), app.engine.session().edit.selection), (at, Range::point(at)), "{what}");
                app.run("transport.play", json!({})).unwrap();
                app.handle_transport(0.0);
                assert_eq!((app.position(), app.play_end), (at, None), "{what}: play goes on from there");
            }
        }
    }

    /// Without Insertion Follows Playback, a move inside the range leaves the range selected, also right after a Stop.
    #[test]
    fn a_move_right_after_a_stop_keeps_the_range_when_the_insertion_does_not_follow() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.run("options.insertion_follows_playback", json!({"value": false})).unwrap();
        app.run("edit.select", json!({"start": 0, "end": 480_000})).unwrap();
        app.run("transport.play", json!({})).unwrap();
        app.handle_transport(1.0 / 60.0);
        app.run("transport.stop", json!({})).unwrap();
        app.run("transport.locate", json!({"at": 48_000})).unwrap();
        app.handle_transport(1.0 / 60.0);
        assert_eq!((app.engine.transport.position, app.engine.session().edit.selection), (48_000, Range::new(0, 480_000)));
    }

    /// Play Timeline with the selections unlinked moves only the playhead: a Stop just before it still leaves the
    /// insertion where it stopped.
    #[test]
    fn a_stop_before_play_timeline_still_moves_an_unlinked_insertion() {
        // The insertion elsewhere, and at the very place the timeline selection starts.
        for from in [192_000, 48_000] {
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            app.run("options.insertion_follows_playback", json!({"value": true})).unwrap();
            app.run("options.link_timeline_edit", json!({"value": false})).unwrap();
            app.run("edit.select", json!({"start": from, "end": from})).unwrap();
            app.engine.session_mut().edit.timeline_selection = Range::new(48_000, 96_000);
            app.run("transport.play_selection", json!({})).unwrap();
            app.handle_transport(1.0);
            app.run("transport.stop", json!({})).unwrap();
            app.run("edit.play_timeline", json!({})).unwrap();
            app.handle_transport(0.0);
            assert!(app.is_playing());
            assert_eq!(app.engine.transport.position, 48_000, "from {from}: the timeline selection plays");
            let selection = app.engine.session().edit.selection;
            assert!(selection.is_empty() && selection.start > from, "from {from}: the insertion is where the Stop was: {selection:?}");
        }
    }

    /// The status line after a pass whose audio take is `frames` long, with the device having
    /// skipped during it or not.
    fn status_after_a_take(name: &str, frames: usize, skipped: bool) -> String {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
        let track = app.engine.session().tracks[0].id;
        let take = std::env::temp_dir().join(format!("soundcraft-skipped-take-{name}-{}.wav", std::process::id()));
        let opts = craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav);
        let audio = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.1; frames]] };
        std::fs::write(&take, craft_audio::encode(&audio, &opts).unwrap()).unwrap();
        app.take_plan = Some(soundcraft_engine::io::Recording {
            start: 0,
            pass: None,
            punch: None,
            rate: 48_000,
            takes: vec![soundcraft_engine::io::Take { track, path: take.clone(), channels: 1, bus: false, input_offset: 0 }],
            placement_offset: 0,
            record_offset: 0,
            new_playlists: false,
            placed: Vec::new(),
        });
        app.engine.transport.recording = true;
        let midi_pass = app.end_capture();
        assert!(!app.take_skipped, "nothing skipped by itself");
        app.take_skipped = skipped;
        app.finish_recording(midi_pass);
        let _ = std::fs::remove_file(&take);
        assert!(!app.take_skipped, "the next pass starts without it");
        assert_eq!(app.ui.announcement == app.ui.status, app.ui.status.contains("skipped"), "a screen reader hears it too");
        app.ui.status
    }

    #[test]
    fn stop_says_when_the_audio_device_skipped_during_the_take() {
        let clean = status_after_a_take("clean", 48_000, false);
        let skipped = status_after_a_take("skipped", 48_000, true);
        assert!(!clean.contains("skipped"), "{clean}");
        assert!(skipped.starts_with(&clean) && skipped.contains("skipped"), "{skipped}");
        let nothing = status_after_a_take("nothing", 0, true);
        assert!(!nothing.contains("skipped"), "no take to be out of time: {nothing}");
    }

    /// Record and Return to Zero handled in one go: the pass Record starts is ended by the
    /// Return to Zero, and the transport stops at zero.
    #[test]
    fn return_to_zero_queued_after_record_still_stops_at_zero() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.run("track.new", json!({"name": "Keys", "kind": "instrument", "format": "mono"})).unwrap();
        app.run("mix.record_arm", json!({"value": true})).unwrap();
        app.midi_inputs = Some(soundcraft_playback::midi::MidiInputs::with_port_names(Vec::new(), vec!["Keys".to_string()]));
        app.run("transport.locate", json!({"at": 192_000})).unwrap();
        app.handle_transport(1.0 / 60.0);
        app.run("transport.record", json!({})).unwrap();
        app.run("transport.rtz", json!({})).unwrap();
        app.handle_transport(1.0 / 60.0);
        assert!(!app.engine.transport.recording && !app.is_playing(), "the transport stops");
        assert_eq!(app.position(), 0, "at zero");
    }

    /// Record and Return to Zero handled in one go with Loop Record on: the loop pass Record
    /// starts is ended by the Return to Zero, and the transport stops at zero.
    #[test]
    fn return_to_zero_queued_after_loop_record_ends_the_loop_pass_at_zero() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.run("track.new", json!({"name": "Keys", "kind": "instrument", "format": "mono"})).unwrap();
        app.run("mix.record_arm", json!({"value": true})).unwrap();
        app.midi_inputs = Some(soundcraft_playback::midi::MidiInputs::with_port_names(Vec::new(), vec!["Keys".to_string()]));
        app.run("options.loop_record", json!({"value": true})).unwrap();
        app.run("edit.select", json!({"start": 192_000, "end": 384_000})).unwrap();
        app.run("transport.record", json!({})).unwrap();
        app.run("transport.rtz", json!({})).unwrap();
        app.handle_transport(1.0 / 60.0);
        assert!(!app.engine.transport.recording && !app.is_playing(), "the transport stops");
        assert_eq!((app.position(), app.play_loop), (0, None), "at zero, no loop");
    }

    /// Record, Return to Zero and a locate handled in one go while stopped, with no track to record
    /// on: the locate comes last, so the selection and the next Play are where it went.
    #[test]
    fn a_locate_after_a_queued_record_and_return_to_zero_keeps_its_place() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
        app.run("options.insertion_follows_playback", json!({"value": false})).unwrap();
        app.run("transport.record", json!({})).unwrap();
        app.run("transport.rtz", json!({})).unwrap();
        app.run("transport.locate", json!({"at": 48_000})).unwrap();
        app.handle_transport(1.0 / 60.0);
        assert!(!app.engine.transport.recording, "nothing is armed");
        assert_eq!(app.engine.session().edit.selection, Range::point(48_000), "the selection the locate left");
        app.run("transport.play", json!({})).unwrap();
        app.handle_transport(1.0 / 60.0);
        assert!(app.is_playing());
        assert!(app.engine.transport.position >= 48_000, "Play starts where the locate went");
    }

    /// Return to Zero after a queued Record replaces the selection like any Return to Zero:
    /// Restore Last Selection brings back the range it replaced, which Record still recorded over.
    #[test]
    fn return_to_zero_after_a_queued_record_can_be_undone_with_restore_last_selection() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.run("track.new", json!({"name": "Keys", "kind": "instrument", "format": "mono"})).unwrap();
        app.run("mix.record_arm", json!({"value": true})).unwrap();
        app.midi_inputs = Some(soundcraft_playback::midi::MidiInputs::with_port_names(Vec::new(), vec!["Keys".to_string()]));
        app.run("options.loop_record", json!({"value": true})).unwrap();
        let range = Range::new(192_000, 384_000);
        app.run("edit.select", json!({"start": range.start, "end": range.end})).unwrap();
        app.run("transport.record", json!({})).unwrap();
        app.run("transport.rtz", json!({})).unwrap();
        app.handle_transport(1.0 / 60.0);
        assert!(!app.engine.transport.recording && !app.is_playing(), "Return to Zero ended the pass and stopped");
        assert_eq!(app.engine.session().edit.selection, Range::point(0), "Return to Zero moved the selection");
        app.run("edit.restore_last_selection", json!({})).unwrap();
        assert_eq!(app.engine.session().edit.selection, range, "the range Return to Zero replaced");
    }

    /// A Loop Record pass over 192 000 to 384 000 on an instrument track, half a second in, with a
    /// note played at 200 000. A second, unarmed track holds a clip that ends the session at
    /// 1 008 000.
    fn midi_loop_pass() -> SoundApp {
        use soundcraft_playback::midi::MidiInputs;
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.run("track.new", json!({"name": "Keys", "kind": "instrument", "format": "mono"})).unwrap();
        app.run("mix.record_arm", json!({"value": true})).unwrap();
        app.run("track.new", json!({"name": "End", "kind": "instrument", "format": "mono"})).unwrap();
        let end = app.engine.session().tracks[1].id;
        app.run("midi.new_clip", json!({"track": end.0, "start": 960_000, "end": 1_008_000})).unwrap();
        app.midi_inputs = Some(MidiInputs::with_port_names(Vec::new(), vec!["Keys".to_string()]));
        app.run("options.loop_record", json!({"value": true})).unwrap();
        app.run("edit.select", json!({"tracks": [app.engine.session().tracks[0].id.0], "start": 192_000, "end": 384_000})).unwrap();
        app.run("transport.record", json!({})).unwrap();
        app.handle_transport(1.0 / 60.0);
        app.handle_transport(0.5);
        assert!(app.engine.transport.recording && app.play_loop.is_some() && app.engine.transport.position > 200_000);
        play_note(&mut app, 200_000);
        app
    }

    /// A locate during Loop Record, inside the loop or outside it, ends the loop pass at the
    /// press: the transport plays on from the new place in a line (it no longer goes round the
    /// loop) without recording, and what was played after the locate is not recorded. The take
    /// is what Stop at the press would have left.
    #[test]
    fn a_locate_during_loop_record_ends_the_pass_and_plays_on_in_a_line() {
        for at in [288_000, 480_000] {
            let mut app = midi_loop_pass();
            app.run("options.insertion_follows_playback", json!({"value": true})).unwrap();
            app.run("transport.locate", json!({"at": at})).unwrap();
            app.handle_transport(1.0 / 60.0);
            assert!(!app.engine.transport.recording, "located to {at}: the loop pass ends");
            assert!(app.is_playing() && app.play_loop.is_none(), "located to {at}: plays on, no loop");
            assert!((at..at + 4_800).contains(&app.engine.transport.position), "located to {at}");
            play_note(&mut app, at + 4_800);
            app.handle_transport(4.0);
            assert!(app.engine.transport.position > 384_000, "located to {at}: on past the loop end, no wrap");
            let stopped = app.engine.transport.position;
            app.run("transport.stop", json!({})).unwrap();
            app.handle_transport(1.0 / 60.0);
            assert_eq!(takes(&app), [(192_000, 384_000, 1)], "located to {at}: the loop take, with the note before the locate");
            assert_eq!(app.position(), stopped, "located to {at}: the insertion follows playback to the stop");
        }
    }

    /// Rewind, Return to Zero and Go to End during Loop Record end the loop pass at the press and
    /// stop the transport: a step before the press, at zero, at the end of the session.
    #[test]
    fn rewind_return_to_zero_and_go_to_end_during_loop_record_end_the_pass_and_stop() {
        for cmd in ["transport.rewind", "transport.rtz", "transport.go_to_end"] {
            let mut app = midi_loop_pass();
            let pressed = app.engine.transport.position;
            app.run(cmd, json!({})).unwrap();
            app.handle_transport(1.0 / 60.0);
            assert!(!app.engine.transport.recording && !app.is_playing(), "{cmd}: the loop pass ends and the transport stops");
            let expected = match cmd {
                "transport.rewind" => pressed - 48_000,
                "transport.rtz" => 0,
                _ => 1_008_000,
            };
            assert_eq!(app.position(), expected, "{cmd}");
            assert_eq!(takes(&app), [(192_000, 384_000, 1)], "{cmd}: the loop take");
        }
    }

    /// A marker recall during Loop Record moves only the edit selection: the loop goes on
    /// recording round its loop, and the insertion is at the marker after Stop.
    #[test]
    fn a_marker_recall_during_loop_record_moves_only_the_selection() {
        for follow in [false, true] {
            let mut app = midi_loop_pass();
            app.run("markers.add", json!({"at": 48_000, "number": 1})).unwrap();
            app.run("options.insertion_follows_playback", json!({"value": follow})).unwrap();
            app.run("markers.recall", json!({"number": 1})).unwrap();
            app.handle_transport(1.0 / 60.0);
            assert!(app.engine.transport.recording && app.play_loop.is_some(), "the loop goes on recording");
            app.handle_transport(4.0);
            assert!(app.engine.transport.recording, "still recording after a round");
            app.run("transport.stop", json!({})).unwrap();
            app.handle_transport(1.0 / 60.0);
            assert_eq!(app.position(), 48_000, "at the marker after Stop (insertion follows playback: {follow})");
            assert_eq!(takes(&app), [(192_000, 384_000, 1)], "the loop take");
        }
    }

    /// An audio take of a Loop Record pass ended by a locate is laid out as Stop at the press lays
    /// it out (the loop pass's own rules decide which rounds are kept and which is on the track),
    /// and the transport plays on in a line.
    #[test]
    fn an_audio_loop_take_ended_by_a_locate_is_laid_out_as_at_stop() {
        let layout = |locate: bool| {
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
            let track = app.engine.session().tracks[0].id;
            // One round of the loop and a third of the next.
            let take = std::env::temp_dir().join(format!("soundcraft-loop-locate-take-{}-{locate}.wav", std::process::id()));
            let opts = craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav);
            std::fs::write(
                &take,
                craft_audio::encode(&craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; 256_000]] }, &opts).unwrap(),
            )
            .unwrap();
            let looped = Range::new(192_000, 384_000);
            app.record_start = looped.start;
            app.take_plan = Some(soundcraft_engine::io::Recording {
                start: looped.start,
                pass: Some(looped.len()),
                punch: None,
                placement_offset: 0,
                record_offset: 0,
                rate: 48_000,
                takes: vec![soundcraft_engine::io::Take { track, path: take.clone(), channels: 1, bus: false, input_offset: 0 }],
                new_playlists: false,
                placed: Vec::new(),
            });
            app.start_play(looped.start, None, Some(looped));
            app.engine.transport.recording = true;
            app.handle_transport(5.0);
            if locate {
                app.run("transport.locate", json!({"at": 288_000})).unwrap();
                app.handle_transport(1.0 / 60.0);
                assert!(!app.engine.transport.recording && app.is_playing() && app.play_loop.is_none(), "the pass ends, playing on in a line");
            } else {
                app.run("transport.stop", json!({})).unwrap();
                app.handle_transport(1.0 / 60.0);
            }
            let _ = std::fs::remove_file(&take);
            let s = app.engine.session();
            let clips = s.track(track).unwrap().clips().iter().map(|c| (c.start, c.end())).collect::<Vec<_>>();
            (clips, s.tracks.len())
        };
        let at_stop = layout(false);
        assert!(!at_stop.0.is_empty(), "Stop keeps the take");
        assert_eq!(layout(true), at_stop);
    }

    /// A selection dragged during a pass that is punched out on the fly belongs to that pass:
    /// after Stop of the next pass, the insertion follows the transport.
    #[test]
    fn a_selection_kept_from_a_pass_punched_out_on_the_fly_is_not_the_next_ones() {
        let mut app = midi_pass();
        app.run("options.insertion_follows_playback", json!({"value": true})).unwrap();
        app.run("edit.select", json!({"start": 96_000, "end": 144_000})).unwrap();
        app.run("transport.record", json!({})).unwrap();
        app.handle_transport(1.0 / 60.0);
        assert!(!app.engine.transport.recording && app.is_playing(), "punched out, playing on");
        app.midi_inputs.as_ref().unwrap().feed().forgive_passes();
        app.run("transport.record", json!({})).unwrap();
        app.handle_transport(1.0 / 60.0);
        assert!(app.engine.transport.recording, "the next pass");
        app.handle_transport(0.25);
        let stopped = app.engine.transport.position;
        app.run("transport.stop", json!({})).unwrap();
        app.handle_transport(1.0 / 60.0);
        assert_eq!(app.engine.session().edit.selection, Range::point(stopped));
    }

    /// A MIDI pass recording into a selection from 192 000 to 384 000, half a second in, with a
    /// note played at 200 000.
    fn midi_punch_pass() -> SoundApp {
        midi_punch_with_post_roll(0)
    }

    fn midi_punch_with_post_roll(post_roll: i64) -> SoundApp {
        use soundcraft_playback::midi::MidiInputs;
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.run("track.new", json!({"name": "Keys", "kind": "instrument", "format": "mono"})).unwrap();
        app.run("mix.record_arm", json!({"value": true})).unwrap();
        app.midi_inputs = Some(MidiInputs::with_port_names(Vec::new(), vec!["Keys".to_string()]));
        app.run("edit.select", json!({"start": 192_000, "end": 384_000})).unwrap();
        let edit = &mut app.engine.session_mut().edit;
        edit.pre_post_roll = post_roll > 0;
        edit.pre_roll = 0;
        edit.post_roll = post_roll;
        app.run("transport.record", json!({})).unwrap();
        app.handle_transport(1.0 / 60.0);
        app.handle_transport(0.5);
        assert!(app.engine.transport.recording && app.punch.is_some() && app.engine.transport.position > 200_000);
        play_note(&mut app, 200_000);
        app
    }

    #[test]
    fn a_midi_track_taken_out_of_record_does_not_extend_a_punch() {
        let mut app = midi_punch_with_post_roll(96_000);
        let track = app.engine.session().tracks[0].id.0;
        app.run("mix.record_arm", json!({"tracks":[track],"value":false})).unwrap();
        let disarmed = app.engine.transport.position;
        app.engine.transport.position = 384_000;
        app.punch_out_for_post_roll(4_800);
        assert!(app.is_playing() && !app.engine.transport.recording);
        assert_eq!(takes(&app), [(192_000, disarmed, 1)]);
    }

    #[test]
    fn a_midi_track_rearmed_during_a_punch_waits_for_the_heard_end_too() {
        let mut app = midi_punch_with_post_roll(96_000);
        let track = app.engine.session().tracks[0].id.0;
        app.run("mix.record_arm", json!({"tracks":[track],"value":false})).unwrap();
        app.handle_transport(0.5);
        app.run("mix.record_arm", json!({"tracks":[track],"value":true})).unwrap();
        app.handle_transport(0.5);
        app.engine.transport.position = 384_000;
        app.punch_out_for_post_roll(4_800);
        assert!(app.engine.transport.recording, "the rearmed track is still recording what the player hears");
        let arrived = app.midi_inputs.as_ref().unwrap().feed().clock().saturating_add(1);
        play_note(&mut app, 381_600);
        for event in app.midi_take.iter_mut().rev().take(2) {
            event.arrived = arrived;
        }
        app.engine.transport.position += 4_800;
        app.punch_out_for_post_roll(4_800);
        assert!(app.is_playing() && !app.engine.transport.recording);
        let clips = takes(&app);
        assert_eq!(clips.len(), 2, "{clips:?}");
        assert_eq!(clips[0].2, 1);
        assert_eq!((clips[1].1, clips[1].2), (384_000, 1));
    }

    #[test]
    fn a_midi_punch_keeps_notes_played_before_the_heard_end_in_post_roll() {
        let mut app = midi_punch_with_post_roll(96_000);
        app.engine.transport.position = 384_000;
        app.punch_out_for_post_roll(4800);
        assert!(app.engine.transport.recording);
        play_note(&mut app, 381_600);
        app.engine.transport.position += 4800;
        app.punch_out_for_post_roll(4800);
        assert!(app.is_playing() && !app.engine.transport.recording);
        assert_eq!(takes(&app), [(192_000, 384_000, 2)]);
    }

    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn a_players_reported_latency_keeps_the_midi_pass_open_until_the_heard_boundary() {
        let mut app = midi_punch_with_post_roll(96_000);
        let player = soundcraft_playback::Player::latent_for_tests(app.engine.session_arc(), std::time::Duration::from_millis(100));
        let feed = std::sync::Arc::clone(app.midi_inputs.as_ref().unwrap().feed());
        player.set_midi(feed.clone());
        player.set_recording(true);
        player.set_recording_punch(app.punch, true);
        assert!(player.play(384_000, app.play_end, None));
        app.player = Some(player);
        app.sim = None;
        app.engine.transport.position = 388_799;
        app.check_post_roll();
        assert!(app.engine.transport.recording);
        play_note(&mut app, 381_600);
        let since = std::time::Instant::now();
        while app.player.as_ref().is_some_and(|p| p.position() < 388_800) {
            assert!(since.elapsed() < std::time::Duration::from_secs(5));
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        app.handle_transport(0.0);
        assert!(!app.engine.transport.recording);
        assert!(!feed.pass_owed());
        assert_eq!(takes(&app), [(192_000, 384_000, 2)]);
    }

    #[test]
    fn cancel_take_in_post_roll_takes_back_a_midi_take_until_a_jump() {
        for jumped in [false, true] {
            let mut app = midi_punch_with_post_roll(96_000);
            app.engine.transport.position = 388_800;
            app.punch_out_for_post_roll(4_800);
            assert_eq!(takes(&app).len(), 1);
            if jumped {
                app.engine.transport_requests.push(TransportRequest::Locate(400_000));
                app.handle_transport(0.0);
            }
            app.engine.transport_requests.push(TransportRequest::CancelTake);
            app.handle_transport(0.0);
            assert!(!app.is_playing());
            assert_eq!(takes(&app).len(), usize::from(jumped), "after a jump, Cancel Take is Stop");
        }
    }

    /// After Undo and a new edit there is no take to discard. Evicting a live step must still refuse.
    #[test]
    fn cancel_take_in_post_roll_stops_after_an_undone_take_leaves_redo() {
        for (redo, evict, direct) in [(false, false, false), (false, false, true), (false, true, false), (true, false, false), (true, true, true)] {
            let mut app = midi_punch_with_post_roll(96_000);
            app.engine.transport.position = 388_800;
            app.punch_out_for_post_roll(4_800);
            assert_eq!(takes(&app).len(), 1);
            // An editor can move the history directly, as CleanQ does, or through the commands.
            if direct && !redo {
                assert!(app.engine.undo());
            } else {
                app.run("edit.undo", json!({})).unwrap();
            }
            assert!(takes(&app).is_empty());
            if redo {
                if direct {
                    assert!(app.engine.redo());
                } else {
                    app.run("edit.redo", json!({})).unwrap();
                }
                assert_eq!(takes(&app).len(), 1);
            }
            if redo || !evict {
                app.run("mix.mute", json!({"tracks": ["Keys"], "value": true})).unwrap();
            }
            if evict {
                app.engine.set_history_limit(1);
            }
            assert!(!app.engine.can_redo() && app.is_playing());
            app.remote_request = true;
            let reply = app.run("transport.cancel_take", json!({})).unwrap();
            let expected = if !redo {
                "stopped"
            } else if evict {
                "refused"
            } else {
                "cancelled"
            };
            assert_eq!(reply["result"], expected, "{reply}");
            assert_eq!(app.engine.session().tracks[0].mixer.mute, redo || !evict);
            assert_eq!(app.is_playing(), redo && evict);
            assert_eq!(takes(&app).len(), usize::from(redo && evict));
        }
    }

    #[test]
    fn returning_to_zero_stops_a_completed_punch_during_post_roll() {
        let mut app = midi_punch_with_post_roll(96_000);
        app.handle_transport(3.5);
        assert!(app.is_playing() && !app.engine.transport.recording);
        app.run("options.insertion_follows_playback", json!({"value": true})).unwrap();
        app.run("transport.rtz", json!({})).unwrap();
        app.handle_transport(0.0);
        assert!(!app.is_playing());
        assert_eq!(app.engine.session().edit.selection, Range::point(0));
        assert_eq!(app.position(), 0);
        assert_eq!(takes(&app), [(192_000, 384_000, 1)]);
    }

    #[test]
    fn jumping_during_post_roll_cannot_extend_or_repeat_the_midi_take() {
        for jump in [TransportRequest::PlayFrom(192_000), TransportRequest::Locate(192_000)] {
            let mut app = midi_punch_with_post_roll(96_000);
            app.handle_transport(3.5);
            assert!(app.is_playing() && !app.engine.transport.recording);
            assert_eq!(takes(&app), [(192_000, 384_000, 1)]);
            app.engine.transport_requests.push(jump);
            app.handle_transport(0.5);
            assert!(!app.engine.transport.recording);
            app.stop_play();
            assert_eq!(takes(&app), [(192_000, 384_000, 1)]);
        }
    }

    /// A locate that ends a pass recording into a selection: the MIDI take ends at the press, not
    /// at the end of the selection.
    #[test]
    fn a_locate_ending_a_punch_pass_ends_the_midi_take_there() {
        let mut app = midi_punch_pass();
        let pressed = app.engine.transport.position;
        app.run("transport.locate", json!({"at": 48_000})).unwrap();
        app.handle_transport(1.0 / 60.0);
        assert!(!app.engine.transport.recording);
        assert_eq!(takes(&app), [(192_000, pressed, 1)], "one take, from the punch start to the press");
    }

    /// A locate that ends a pass recording into a selection drops the end the pass would have
    /// stopped at: the transport plays on from the new place, also past that end.
    #[test]
    fn a_locate_ending_a_punch_pass_plays_on_past_the_punch_end() {
        for at in [48_000, 480_000] {
            let mut app = midi_punch_pass();
            app.run("transport.locate", json!({"at": at})).unwrap();
            app.handle_transport(1.0 / 60.0);
            app.handle_transport(8.0);
            assert!(app.is_playing(), "located to {at}: the transport plays on");
            assert!(app.engine.transport.position > 384_000, "located to {at}: on past the punch end");
        }
    }

    /// A marker recall during a record pass moves only the edit selection: recording goes on, and
    /// the transport is at the marker after Stop.
    #[test]
    fn a_marker_recall_during_a_record_pass_moves_only_the_selection() {
        for follow in [false, true] {
            let mut app = midi_pass();
            app.run("markers.add", json!({"at": 96_000, "number": 1})).unwrap();
            app.run("options.insertion_follows_playback", json!({"value": follow})).unwrap();
            let pressed = app.engine.transport.position;
            app.run("markers.recall", json!({"number": 1})).unwrap();
            app.handle_transport(1.0 / 60.0);
            assert!(app.engine.transport.recording, "recording goes on");
            assert!(app.engine.transport.position >= pressed, "the transport stays on its way");
            app.handle_transport(0.5);
            let at = app.engine.transport.position - 4_800;
            play_note(&mut app, at);
            let stopped = app.engine.transport.position;
            app.run("transport.stop", json!({})).unwrap();
            app.handle_transport(1.0 / 60.0);
            assert_eq!(app.position(), 96_000, "at the marker after Stop (insertion follows playback: {follow})");
            assert_eq!(takes(&app), [(192_000, stopped, 2)], "one take, to the Stop");
        }
    }

    /// Rewind, Fast Forward or Return to Zero and a marker recall handled in the same frame (a
    /// control client's batch) keep their order: a recall after the command that ended the
    /// pass and stopped the transport puts the insertion and the transport at the marker, and one
    /// before it is overridden by the stop, as when they come in separate frames.
    #[test]
    fn a_marker_recall_after_a_stopping_locate_in_the_same_frame_is_kept() {
        for cmd in ["transport.rewind", "transport.fast_forward", "transport.rtz"] {
            for recall_first in [false, true] {
                let mut app = midi_pass();
                app.run("markers.add", json!({"at": 96_000, "number": 1})).unwrap();
                app.run("options.insertion_follows_playback", json!({"value": true})).unwrap();
                let pressed = app.engine.transport.position;
                if recall_first {
                    app.run("markers.recall", json!({"number": 1})).unwrap();
                }
                app.run(cmd, json!({})).unwrap();
                if !recall_first {
                    app.run("markers.recall", json!({"number": 1})).unwrap();
                }
                app.handle_transport(1.0 / 60.0);
                assert!(!app.engine.transport.recording && !app.is_playing(), "{cmd}: the pass ends and the transport stops");
                let expected = match (recall_first, cmd) {
                    (false, _) => 96_000,
                    (true, "transport.rewind") => pressed - 48_000,
                    (true, "transport.fast_forward") => pressed + 48_000,
                    (true, _) => 0,
                };
                let order = if recall_first { "recall, then the command" } else { "the command, then recall" };
                assert_eq!(app.engine.session().edit.selection, Range::point(expected), "{cmd}, {order}: the insertion");
                assert_eq!(app.position(), expected, "{cmd}, {order}: the transport");
            }
        }
    }

    /// Recalling a memory location without a place (kind `none`) during a record pass changes
    /// nothing: recording goes on, and with Insertion Follows Playback on the insertion is where
    /// the transport stopped after Stop, as if nothing had been recalled.
    #[test]
    fn a_location_without_a_place_recalled_during_a_record_pass_leaves_the_insertion_to_playback() {
        let mut app = midi_pass();
        app.run("markers.add", json!({"at": 96_000, "number": 1, "kind": "none"})).unwrap();
        app.run("options.insertion_follows_playback", json!({"value": true})).unwrap();
        app.run("markers.recall", json!({"number": 1})).unwrap();
        app.handle_transport(1.0 / 60.0);
        assert!(app.engine.transport.recording, "recording goes on");
        app.handle_transport(0.25);
        let stopped = app.engine.transport.position;
        app.run("transport.stop", json!({})).unwrap();
        app.handle_transport(1.0 / 60.0);
        assert_eq!(app.engine.session().edit.selection, Range::point(stopped), "the insertion follows playback");
    }

    /// The keys that move the insertion to the previous or next clip edge (L and ' in keyboard
    /// focus) and the MIDI keyboard's step input move the insertion as Tab does: during a record
    /// pass recording goes on, the transport stays on its way, and the insertion is there after
    /// Stop.
    #[test]
    fn clip_edge_keys_and_step_input_during_a_record_pass_move_only_the_insertion() {
        for how in ["next clip edge", "previous clip edge", "step input"] {
            let mut app = midi_pass();
            let t = app.engine.session().tracks[0].id;
            app.run("options.insertion_follows_playback", json!({"value": true})).unwrap();
            let clip = app.run("midi.new_clip", json!({"track": t.0, "start": 48_000, "end": 96_000})).unwrap()["clip"].as_u64().unwrap();
            app.run("midi.new_clip", json!({"track": t.0, "start": 480_000, "end": 528_000})).unwrap();
            app.run("edit.select", json!({"tracks": [t.0], "start": 240_000, "end": 240_000, "exact": true})).unwrap();
            let pressed = app.engine.transport.position;
            let want = match how {
                "next clip edge" => {
                    crate::shortcuts::tab_clip(&mut app, false);
                    480_000
                }
                "previous clip edge" => {
                    crate::shortcuts::tab_clip(&mut app, true);
                    96_000
                }
                _ => {
                    crate::panels::windows::step_input(&mut app, soundcraft_model::ClipId(clip), 60);
                    app.engine.session().edit.selection.start
                }
            };
            assert_ne!(want, 240_000, "{how}: the insertion moved");
            app.handle_transport(1.0 / 60.0);
            assert!(app.engine.transport.recording, "{how}: recording goes on");
            assert!(app.engine.transport.position >= pressed, "{how}: the transport stays on its way");
            app.run("transport.stop", json!({})).unwrap();
            app.handle_transport(1.0 / 60.0);
            assert_eq!(app.engine.session().edit.selection, Range::point(want), "{how}: the insertion is there after Stop");
        }
    }

    /// With Insertion Follows Playback on, a selection made in the track area during a record
    /// pass (a drag) is kept after Stop; a pass with no selection change leaves the insertion
    /// where the transport stopped.
    #[test]
    fn a_selection_made_during_a_record_pass_is_kept_after_stop() {
        for drag in [true, false] {
            let mut app = midi_pass();
            app.run("options.insertion_follows_playback", json!({"value": true})).unwrap();
            if drag {
                app.run("edit.select", json!({"start": 96_000, "end": 144_000})).unwrap();
            }
            app.handle_transport(0.25);
            assert!(app.engine.transport.recording, "recording goes on");
            let stopped = app.engine.transport.position;
            app.run("transport.stop", json!({})).unwrap();
            app.handle_transport(1.0 / 60.0);
            let expected = if drag { Range::new(96_000, 144_000) } else { Range::point(stopped) };
            assert_eq!(app.engine.session().edit.selection, expected, "selection made during the pass: {drag}");
        }
    }

    /// So it is when the Stop and a move into the selection are handled in one go.
    #[test]
    fn a_selection_made_during_a_record_pass_is_kept_with_a_move_right_after_the_stop() {
        for stop in ["transport.stop", "transport.cancel_take"] {
            let mut app = midi_pass();
            app.run("options.insertion_follows_playback", json!({"value": true})).unwrap();
            app.run("edit.select", json!({"start": 96_000, "end": 144_000})).unwrap();
            app.handle_transport(0.25);
            assert!(app.engine.transport.recording, "recording goes on");
            app.run(stop, json!({})).unwrap();
            app.engine.transport_requests.push(TransportRequest::Locate(120_000));
            app.handle_transport(1.0 / 60.0);
            assert_eq!(app.engine.session().edit.selection, Range::new(96_000, 144_000), "{stop}");
        }
    }

    fn app() -> SoundApp {
        SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default())
    }

    #[test]
    fn a_scoped_save_keeps_recovery_across_take_cancellation_and_session_close() {
        use soundcraft_engine::autosave::leftovers;
        use soundcraft_engine::file_access::{AutomationRoots, confine};
        for cancel in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().join("Autosave");
            let mut first = app();
            first.autosave_dir = Some(root.clone());
            first.run("track.new", json!({"name":"Vocal", "format":"mono"})).unwrap();
            first.close_autosave();
            let mut next = app();
            next.autosave_dir = Some(root.clone());
            next.recover(&leftovers(&root)[0]);
            assert!(next.engine.needs_recovery_copy());
            let project = dir.path().join("New/Song.scraft");
            confine(Some(&AutomationRoots::local()), || next.run("session.save_as", json!({"path":project}))).unwrap();
            assert!(!next.engine.is_dirty() && next.engine.needs_recovery_copy());
            if cancel {
                let take = dir.path().join("New/Audio Files/Vocal_01.wav");
                write_wav(&take, 48_000);
                let track = next.engine.session().tracks[0].id;
                next.begin_recording(vec![soundcraft_engine::io::Take { track, path: take.clone(), channels: 1, bus: false, input_offset: 0 }], None);
                next.autosaver.as_ref().unwrap().flush().unwrap();
                next.cancel_take_requested();
                assert!(!take.exists() && !next.engine.is_dirty());
            }
            next.run("session.close", json!({})).unwrap();
            next.close_autosave();
            let kept = leftovers(&root);
            assert_eq!(kept.len(), 1, "cancel={cancel}");
            assert!(!kept[0].recording);
            let mut restarted = app();
            restarted.recover(&kept[0]);
            assert!(restarted.engine.session().track_by_name("Vocal").is_some());
        }
    }

    /// A take is started with Record, then Play. Refused on a lost output, the Play that follows a
    /// refused Record is the same record attempt.
    #[test]
    fn play_after_a_refused_record_is_refused_as_a_record() {
        let mut app = app();
        app.refuse_lost_output("UFX", true);
        assert!(app.ui.status.starts_with("Cannot record: “UFX” is not running."), "{}", app.ui.status);
        app.refuse_lost_output("UFX", false);
        assert!(app.ui.status.starts_with("Cannot record: “UFX” is not running."), "{}", app.ui.status);
        // Stop takes the record request back: Play alone is then a play.
        app.drop_record_request();
        app.refuse_lost_output("UFX", false);
        assert!(app.ui.status.starts_with("Cannot play: “UFX” is not running."), "{}", app.ui.status);
    }

    /// An app with one armed audio track on an output that is lost (or stalled).
    fn armed_on_lost_output(stalled: bool) -> SoundApp {
        let mut app = app();
        app.run("track.new", json!({"kind": "audio", "format": "mono", "name": "cap"})).unwrap();
        app.run("mix.record_arm", json!({"tracks": [1], "value": true})).unwrap();
        app.player = Some(soundcraft_playback::Player::lost_for_tests(app.engine.session_arc(), "UFX", stalled));
        app
    }

    /// The output can be lost after Record was let through, while the files are read. Nothing of that take may stay
    /// behind: the next Record would be refused, as one that waits to be placed.
    #[test]
    fn a_take_refused_as_it_starts_leaves_no_plan_behind() {
        let mut app = armed_on_lost_output(false);
        app.begin_recording(Vec::new(), None);
        assert!(!app.engine.transport.recording && !app.is_playing());
        assert!(app.take_plan.is_none(), "the next Record would be refused");
        assert!(app.ui.status.starts_with("Cannot record: “UFX” is not running."), "{}", app.ui.status);
    }

    /// The same with a punch whose Stop starts a tail (a negative record offset): no tail stays either, which would
    /// replace the refusal a moment later. A punch still in its tail when a start is refused is placed before that is said.
    #[test]
    fn a_start_refused_on_a_lost_output_leaves_no_tail_behind() {
        let take = |app: &SoundApp| soundcraft_engine::io::Take {
            track: app.engine.session().tracks[0].id,
            path: "take.wav".into(),
            channels: 1,
            bus: false,
            input_offset: 0,
        };
        let mut app = armed_on_lost_output(false);
        app.ui.record_offset = -96_000;
        app.run("edit.select", json!({"start": 48_000, "end": 96_000})).unwrap();
        let takes = vec![take(&app)];
        app.begin_recording(takes, None);
        assert!(app.take_tail.is_none() && app.take_plan.is_none(), "nothing of the pass is left");
        assert!(app.ui.status.starts_with("Cannot record: “UFX” is not running."), "{}", app.ui.status);
        for playing in [false, true] {
            let mut app = app_punching(-480);
            app.stop_play();
            assert!(app.take_tail.is_some());
            app.player = Some(soundcraft_playback::Player::lost_for_tests(app.engine.session_arc(), "UFX", false));
            app.engine.transport.playing = playing;
            app.engine.transport_requests.push(TransportRequest::PlayFrom(0));
            app.handle_transport(0.0);
            assert!(app.take_tail.is_none(), "playing {playing}: the take was finished first");
            assert!(app.ui.status.contains("Cannot play: “UFX” is not running."), "playing {playing}: {}", app.ui.status);
        }
    }

    /// A refusal on a lost output is heard by screen readers, not only shown.
    #[test]
    fn a_refusal_on_a_lost_output_is_announced() {
        for record in [false, true] {
            let mut app = armed_on_lost_output(false);
            let before = app.ui.announcements;
            app.run(if record { "transport.record" } else { "transport.play" }, json!({})).unwrap();
            app.handle_transport(0.0);
            assert!(app.ui.status.starts_with(if record { "Cannot record" } else { "Cannot play" }), "{}", app.ui.status);
            assert!(app.ui.announcements > before && app.ui.announcement == app.ui.status, "heard as well as seen: {}", app.ui.status);
            assert!(app.shows_audio_problem(), "MIDI news doesn't replace it");
        }
    }

    /// Record is refused on a lost output with an armed track, not only Play: no pass starts,
    /// so no take is made (before, on Windows, Record on a stalled output made a take while
    /// nothing moved).
    #[test]
    fn record_is_refused_on_a_lost_output_with_an_armed_track() {
        for stalled in [false, true] {
            let mut app = armed_on_lost_output(stalled);
            app.run("transport.record", json!({})).unwrap();
            app.handle_transport(0.0);
            assert!(!app.engine.transport.recording, "no record pass");
            assert!(!app.is_playing(), "no transport stuck at a playhead nothing advances");
            assert!(app.ui.status.starts_with("Cannot record: “UFX” is not running."), "{}", app.ui.status);
            app.run("transport.play", json!({})).unwrap();
            app.handle_transport(0.0);
            assert!(!app.is_playing());
            assert!(app.ui.status.starts_with("Cannot record"), "Record, then Play: {}", app.ui.status);
        }
    }

    /// A take ended by a start that a lost output refuses: what Stop found wrong with its file stays in the status, behind
    /// the refusal and behind the report of the lost output that follows it.
    #[test]
    fn a_refused_start_still_names_the_file_of_the_take_it_ended() {
        let dir = std::env::temp_dir().join(format!("soundcraft-refused-start-note-{}", std::process::id()));
        for request in [TransportRequest::PlayFrom(0), TransportRequest::PlaySelection] {
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let path = dir.join("Vox_01.wav");
            // 1 s in a header that isn't quite the recorder's, 1.9 s in the file.
            let mut header = soundcraft_engine::io::take_header(&path, 48_000, 1, 48_000).unwrap();
            header[20] = 1;
            std::fs::write(&path, [header, vec![0; 4 * 91_200]].concat()).unwrap();
            let mut app = armed_on_lost_output(false);
            let track = app.engine.session().tracks[0].id;
            app.take_plan = Some(soundcraft_engine::io::Recording {
                start: 0,
                pass: None,
                punch: Some(Range { start: 72_000, end: 120_000 }),
                placement_offset: 0,
                record_offset: 0,
                rate: 48_000,
                takes: vec![soundcraft_engine::io::Take { track, path: path.clone(), channels: 1, bus: false, input_offset: 0 }],
                new_playlists: false,
                placed: Vec::new(),
            });
            (app.engine.transport.playing, app.engine.transport.recording, app.engine.transport.position) = (true, true, 91_200);
            app.engine.transport_requests.push(request.clone());
            app.handle_transport(0.0);
            let refused = app.ui.status.clone();
            app.watch_output();
            let there = path.exists();
            let _ = std::fs::remove_dir_all(&dir);
            assert!(there && !app.engine.transport.recording, "{request:?}: the take ended and its file is kept");
            assert!(refused.contains("“UFX” is not running") && refused.contains("Vox_01.wav"), "{request:?}: {refused}");
            assert!(app.ui.status.contains("“UFX” is unavailable") && app.ui.status.contains("Vox_01.wav"), "{request:?}: {}", app.ui.status);
        }
    }

    /// The app notices the lost output first and ends the take: the Play or Record pressed next is refused, and the
    /// status still names the take's file that Stop found wrong.
    #[test]
    fn a_start_refused_after_the_app_ended_a_take_still_names_its_file() {
        let dir = std::env::temp_dir().join(format!("soundcraft-refused-after-stop-note-{}", std::process::id()));
        for command in ["transport.play", "transport.record"] {
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let path = dir.join("Vox_01.wav");
            // 1 s in a header that isn't quite the recorder's, 1.9 s in the file.
            let mut header = soundcraft_engine::io::take_header(&path, 48_000, 1, 48_000).unwrap();
            header[20] = 1;
            std::fs::write(&path, [header, vec![0; 4 * 91_200]].concat()).unwrap();
            let mut app = armed_on_lost_output(false);
            let track = app.engine.session().tracks[0].id;
            app.take_plan = Some(soundcraft_engine::io::Recording {
                start: 0,
                pass: None,
                punch: Some(Range { start: 72_000, end: 120_000 }),
                placement_offset: 0,
                record_offset: 0,
                rate: 48_000,
                takes: vec![soundcraft_engine::io::Take { track, path: path.clone(), channels: 1, bus: false, input_offset: 0 }],
                new_playlists: false,
                placed: Vec::new(),
            });
            (app.engine.transport.playing, app.engine.transport.recording, app.engine.transport.position) = (true, true, 91_200);
            app.watch_output();
            let stopped = app.ui.status.clone();
            app.run(command, json!({})).unwrap();
            app.handle_transport(0.0);
            let there = path.exists();
            let _ = std::fs::remove_dir_all(&dir);
            assert!(there && !app.engine.transport.recording && !app.is_playing(), "{command}: the take ended and its file is kept");
            assert!(stopped.starts_with("Recording stopped") && stopped.contains("Vox_01.wav"), "{command}: {stopped}");
            assert!(app.ui.status.contains("“UFX” is not running") && app.ui.status.contains("Vox_01.wav"), "{command}: {}", app.ui.status);
        }
    }

    /// The output goes during a take that can't be read back: what Stop said about the take stays in
    /// front of a Play or Record refused after it, said once however often it is tried, and is what
    /// is left once the output runs again. The cause of the stop ends in one full stop.
    #[test]
    fn a_start_refused_after_an_unread_take_keeps_what_was_said_about_it() {
        use soundcraft_engine::io::{Recording, Take};
        let dir = std::env::temp_dir().join(format!("soundcraft-refused-after-unread-take-{}", std::process::id()));
        for autosaves in [true, false] {
            let _ = std::fs::remove_dir_all(&dir);
            let media = dir.join("Stage");
            std::fs::create_dir_all(&media).unwrap();
            let mut app = armed_on_lost_output(false);
            app.autosave_dir = autosaves.then(|| dir.join("Autosave"));
            app.run("media.configure", json!({"enabled": true, "folders": [media], "record_to": media})).unwrap();
            // The take's file isn't there to be read.
            let track = app.engine.session().tracks[0].id;
            let take = Take {
                track,
                path: soundcraft_engine::io::take_into(&media, std::path::Path::new("Vox_01.wav")),
                channels: 1,
                bus: false,
                input_offset: 0,
            };
            app.take_plan = Some(Recording {
                start: 0,
                pass: None,
                punch: None,
                placement_offset: 0,
                record_offset: 0,
                rate: 48_000,
                takes: vec![take],
                new_playlists: false,
                placed: Vec::new(),
            });
            (app.engine.transport.playing, app.engine.transport.recording, app.engine.transport.position) = (true, true, 91_200);
            app.watch_output();
            let stopped = app.ui.status.clone();
            let notice = app.take_notice.clone().unwrap_or_default();
            app.run("transport.play", json!({})).unwrap();
            app.handle_transport(0.0);
            let once = app.ui.status.clone();
            app.run("transport.play", json!({})).unwrap();
            app.handle_transport(0.0);
            let twice = app.ui.status.clone();
            app.set_player(None);
            app.settle_lost_refusal();
            let settled = app.ui.status.clone();
            app.close_autosave();
            let _ = std::fs::remove_dir_all(&dir);
            assert!(stopped.starts_with("Recording stopped: “UFX” is unavailable. ") && !stopped.contains(".."), "{stopped}");
            assert!(!notice.is_empty() && stopped.starts_with(&notice), "{stopped}");
            assert!(once.starts_with(&notice) && once.contains("Cannot play: “UFX” is not running"), "{once}");
            assert_eq!(twice, once, "a second try says no more");
            assert_eq!(settled, notice, "the refusal goes, the take is still waiting");
        }
    }

    /// Once the output runs again (Reconnect, or a device applied), the refusal is no longer
    /// true and leaves the status line; any later message stays.
    #[test]
    fn a_refusal_leaves_the_status_line_once_the_output_runs_again() {
        let mut app = app();
        app.refuse_lost_output("UFX", false);
        app.settle_lost_refusal();
        assert_eq!(app.ui.status, "", "no player is lost here, so the refusal is stale");
        app.refuse_lost_output("UFX", true);
        app.ui.status = "Recorded 1 clip(s)".into();
        app.settle_lost_refusal();
        assert_eq!(app.ui.status, "Recorded 1 clip(s)", "a later message is not the refusal's to clear");
        app.refuse_lost_output("UFX", false);
        assert!(app.ui.status.starts_with("Cannot play"), "the record request went with the settled refusal: {}", app.ui.status);
    }

    /// Stop, or a Return to Zero, ends a take recorded while a fader was ridden: one Undo removes
    /// the take and leaves the ride whole, the next one removes the ride.
    #[test]
    fn one_undo_after_stop_removes_the_take_recorded_during_a_ride() {
        use soundcraft_model::AutoParam;
        for (mode, end) in ["touch", "latch", "write"].into_iter().flat_map(|m| [(m, "transport.stop"), (m, "transport.rtz")]) {
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            app.run("track.new", json!({"count": 2, "format": "mono"})).unwrap();
            let (vox, ride) = (app.engine.session().tracks[0].id, app.engine.session().tracks[1].id);
            app.run("automation.set_point", json!({"track": ride.0, "param": "volume", "at": 0, "value": -3.0})).unwrap();
            app.run("mix.automation_mode", json!({"tracks": [ride.0], "mode": mode})).unwrap();
            let take = std::env::temp_dir().join(format!("soundcraft-undo-after-stop-{mode}-{}.wav", std::process::id()));
            let opts = craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav);
            let audio = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.1; 48_000]] };
            std::fs::write(&take, craft_audio::encode(&audio, &opts).unwrap()).unwrap();
            app.record_start = 0;
            app.take_plan = Some(soundcraft_engine::io::Recording {
                start: 0,
                pass: None,
                punch: None,
                placement_offset: 0,
                record_offset: 0,
                rate: 48_000,
                takes: vec![soundcraft_engine::io::Take { track: vox, path: take.clone(), channels: 1, bus: false, input_offset: 0 }],
                new_playlists: false,
                placed: Vec::new(),
            });
            let clips = |app: &SoundApp| app.engine.session().track(vox).unwrap().clips().len();
            let lane = |app: &SoundApp| app.engine.session().track(ride).unwrap().lane(&AutoParam::Volume).map(|l| l.points.clone());
            let before = lane(&app);
            app.start_play(0, None, None);
            app.engine.transport.recording = true;
            app.pointer_down = true;
            app.gesture = Some(crate::Gesture::Fader { track: ride, start_db: 0.0, record: false });
            for frame in 0..10 {
                app.handle_transport(0.1);
                let db = -10.0 + frame as f32;
                app.engine.execute_merged("mix.volume", &json!({"track": ride.0, "db": db}), &format!("fader:{}", ride.0)).unwrap();
                app.write_automation();
            }
            app.run(end, json!({})).unwrap();
            app.handle_transport(0.0);
            app.write_automation();
            let _ = std::fs::remove_file(&take);
            let ridden = lane(&app);
            assert_eq!(clips(&app), 1, "{mode}, {end}: Stop places the take");
            assert_ne!(ridden, before, "{mode}, {end}: the ride is written");
            let steps = app.engine.undo_history();
            app.engine.undo();
            assert_eq!(clips(&app), 0, "{mode}, {end}: one Undo removes the take; the steps were {steps:?}");
            assert_eq!(lane(&app), ridden, "{mode}, {end}: and leaves the ride whole");
            app.engine.undo();
            assert_eq!(lane(&app), before, "{mode}, {end}: the next one removes the ride");
        }
    }

    /// Play Edit, Play Timeline and Half-Speed Playback give playback an end, and Play with a position moves it. A take goes
    /// on to Stop all the same. Right behind Stop, they play.
    #[test]
    fn a_take_goes_on_past_the_commands_that_start_playback_over() {
        use soundcraft_playback::midi::{MidiInputs, RecordedMidi};
        let commands = [
            ("transport.play_selection", json!({})),
            ("edit.play_timeline", json!({})),
            ("transport.half_speed", json!({})),
            ("transport.play", json!({"from": 57_600})),
        ];
        for (id, params) in commands {
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            app.run("track.new", json!({"name": "Keys", "kind": "instrument", "format": "mono"})).unwrap();
            let keys = app.engine.session().tracks[0].id;
            app.run("mix.record_arm", json!({"tracks": [keys.0], "value": true})).unwrap();
            app.midi_inputs = Some(MidiInputs::with_port_names(Vec::new(), vec!["Keys".into()]));
            app.run("transport.record", json!({})).unwrap();
            app.handle_transport(0.0);
            app.midi_take.push(RecordedMidi { at: 2_400, port: 0, status: 0x90, data1: 60, data2: 100, arrived: 0, echo: false });
            app.midi_take.push(RecordedMidi { at: 4_800, port: 0, status: 0x80, data1: 60, data2: 0, arrived: 0, echo: false });
            app.run("edit.select", json!({"start": 48_000, "end": 96_000})).unwrap();
            app.handle_transport(0.5);
            let answer = app.run(id, params.clone());
            for _ in 0..4 {
                app.handle_transport(0.5);
            }
            assert!(app.engine.transport.recording, "{id}: past the end of the selection");
            assert!(answer.is_err_and(|why| why.contains("stop recording first")), "{id}");
            app.run("transport.stop", json!({})).unwrap();
            app.run(id, params).unwrap();
            app.handle_transport(0.0);
            let clips: Vec<_> = app.engine.session().track(keys).unwrap().clips().iter().map(|c| c.range()).collect();
            assert_eq!(clips, [Range::new(0, 120_000)], "{id}");
            assert!(app.is_playing() && !app.engine.transport.recording, "{id}: right behind Stop");
        }
    }

    /// Right behind Cancel Record Take, what starts playback over plays, as right behind Stop. Destructive Record refuses to
    /// cancel, so there the take goes on and they still wait.
    #[test]
    fn play_edit_right_behind_a_cancelled_take_plays() {
        for destructive in [false, true] {
            let mut app = midi_pass();
            app.run("options.destructive_record", json!({"value": destructive})).unwrap();
            app.run("transport.cancel_take", json!({})).unwrap();
            assert_eq!(app.run("transport.play_selection", json!({})).is_err(), destructive);
            app.handle_transport(1.0 / 60.0);
            assert_eq!((app.engine.transport.recording, app.is_playing()), (destructive, true));
        }
    }

    /// Punching out (Record pressed again mid-take) ends the take and leaves the transport
    /// running, like QuickPunch: the punch clears, the take is placed inside the punch range,
    /// and playback continues from where it was.
    #[test]
    fn punching_out_while_playing_keeps_the_transport_running() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
        let track = app.engine.session().tracks[0].id;
        // A take already recorded over the punch range, so the punch-out has something to place.
        let take = std::env::temp_dir().join(format!("soundcraft-punch-out-take-{}.wav", std::process::id()));
        let opts = craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav);
        std::fs::write(
            &take,
            craft_audio::encode(&craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; 96_000]] }, &opts).unwrap(),
        )
        .unwrap();
        app.record_start = 0;
        app.punch = Some(Range { start: 48_000, end: 96_000 });
        app.take_plan = Some(soundcraft_engine::io::Recording {
            start: 0,
            pass: None,
            punch: app.punch,
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![soundcraft_engine::io::Take { track, path: take.clone(), channels: 1, bus: false, input_offset: 0 }],
            new_playlists: false,
            placed: Vec::new(),
        });
        // Punch out two seconds in: the playhead must keep its place, not restart from the top.
        app.start_play(96_000, None, None);
        app.engine.transport.recording = true;
        app.engine.transport_requests.push(TransportRequest::Record(Default::default()));
        app.handle_transport(1.0 / 60.0);
        assert!(!app.engine.transport.recording, "the take ends");
        assert!(app.punch.is_none(), "the punch clears");
        assert!(app.is_playing(), "playback continues after the punch-out");
        assert!(app.engine.transport.position >= 96_000, "the playhead keeps its place instead of restarting");
        let clips = app.engine.session().track(track).unwrap().clips().to_vec();
        assert_eq!(clips.len(), 1, "the take is placed");
        assert_eq!(clips[0].start, 48_000, "the take is trimmed to the punch");
        assert_eq!(clips[0].end(), 96_000, "the take covers the punch");
        let _ = std::fs::remove_file(&take);
    }

    /// Loop Record goes by Create New Playlists when Loop Recording as it is when recording
    /// starts: off, the takes stay off the playlists but the last one, on the track's playlist,
    /// and one Undo takes the recording back; on, each take but the last is also copied to a new
    /// playlist, as a second step that the first Undo takes back alone. The playlist that was
    /// active stays active either way, and the status counts the takes.
    #[test]
    fn loop_record_follows_the_new_playlists_preference() {
        for new_playlists in [false, true] {
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
            let track = app.engine.session().tracks[0].id;
            let dir = std::env::temp_dir().join(format!("soundcraft-loop-pref-{new_playlists}-{}", std::process::id()));
            let take = dir.join("Audio Files/Take_01.wav");
            std::fs::create_dir_all(take.parent().unwrap()).unwrap();
            let opts = craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav);
            let three_passes = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; 3 * 4_800]] };
            std::fs::write(&take, craft_audio::encode(&three_passes, &opts).unwrap()).unwrap();
            app.ui.loop_record_new_playlists = new_playlists;
            app.record_start = 48_000;
            app.punch = Some(Range { start: 48_000, end: 52_800 });
            app.plan_recording(
                vec![soundcraft_engine::io::Take { track, path: take.clone(), channels: 1, bus: false, input_offset: 0 }],
                Some(4_800),
            );
            // A change while recording is for the next recording.
            app.ui.loop_record_new_playlists = !new_playlists;
            app.engine.transport.recording = true;
            let steps = app.engine.undo_history().len();
            app.finish_recording(None);
            let t = app.engine.session().track(track).unwrap();
            assert_eq!(t.active_playlist, 0, "the main playlist stays active");
            assert_eq!(t.playlists.len(), if new_playlists { 3 } else { 1 }, "the main playlist and one per earlier take");
            assert_eq!(t.clips().len(), 1, "the last take, on the main playlist");
            assert!(app.ui.status.contains('3'), "three takes: {}", app.ui.status);
            let added: Vec<_> = app.engine.undo_history()[steps..].to_vec();
            assert_eq!(added, if new_playlists { vec!["Record", "New Playlists"] } else { vec!["Record"] });
            if new_playlists {
                app.run("edit.undo", json!({})).unwrap();
                let t = app.engine.session().track(track).unwrap();
                assert_eq!((t.playlists.len(), t.clips().len()), (1, 1), "the first undo removes just the new playlists");
            }
            app.run("edit.undo", json!({})).unwrap();
            assert!(app.engine.session().track(track).unwrap().clips().is_empty(), "then the recording is undone");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    /// Play Selection while playing waits for the disk. What was changed just before, a mute for one, has been sent to the
    /// audio thread by then, so it is heard while the files are read.
    #[test]
    fn a_mute_is_sent_before_play_selection_waits_for_the_disk() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.autosave_dir = Some(dir.path().to_path_buf());
        let long = dir.path().join("long.wav");
        let buf = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; 480_000]] };
        std::fs::write(&long, craft_audio::encode(&buf, &craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav)).unwrap()).unwrap();
        app.run("file.import_audio", json!({"path": long, "link": true})).unwrap();
        let track = app.engine.session().tracks[0].id;
        // For each read this thread waits for: who holds the session as it is now, besides the engine.
        let watched = std::sync::Arc::new(std::sync::Mutex::new((std::sync::Weak::<soundcraft_model::Session>::new(), Vec::new())));
        let (reads, window) = (watched.clone(), std::thread::current().id());
        let audio = soundcraft_mix::open_streamed_mono(
            &long,
            48_000,
            480_000,
            move |_, n| {
                if std::thread::current().id() != window {
                    return Err("only this thread reads".into());
                }
                let (session, holders) = &mut *reads.lock().unwrap();
                holders.push(session.strong_count());
                Ok(vec![0.0; n])
            },
            None,
        )
        .unwrap();
        let s = app.engine.session_mut();
        let source = s.sources[0].id;
        s.pool.insert(source, audio);
        app.player = Some(soundcraft_playback::Player::new(app.engine.session_arc()));
        app.run("transport.play", json!({"from": 0})).unwrap();
        app.handle_transport(0.0);
        app.run("edit.select", json!({"tracks": [track], "start": 240_000, "end": 288_000})).unwrap();
        app.run("mix.mute", json!({"tracks": [track], "value": true})).unwrap();
        *watched.lock().unwrap() = (std::sync::Arc::downgrade(&app.engine.session_arc()), Vec::new());
        app.run("transport.play_selection", json!({})).unwrap();
        app.handle_transport(0.0);
        let holders = watched.lock().unwrap().1.clone();
        assert!(!holders.is_empty(), "the restart reads the file first");
        assert!(holders.iter().all(|n| *n > 1), "the muted session was sent to the audio thread by then: {holders:?}");
    }

    /// Record pressed over a selection that moved before the press was handled starts where it was asked to, and the
    /// files are read for that place, not for the selection there is now.
    #[test]
    fn a_record_asked_with_another_selection_reads_the_files_there() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.autosave_dir = Some(dir.path().to_path_buf());
        let long = dir.path().join("long.wav");
        let buf = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; 480_000]] };
        std::fs::write(&long, craft_audio::encode(&buf, &craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav)).unwrap()).unwrap();
        app.run("file.import_audio", json!({"path": long, "link": true})).unwrap();
        app.run("track.new", json!({"name": "Keys", "kind": "instrument", "format": "mono"})).unwrap();
        app.run("mix.record_arm", json!({"value": true})).unwrap();
        app.midi_inputs = Some(soundcraft_playback::midi::MidiInputs::with_port_names(Vec::new(), vec!["Keys".to_string()]));
        // Where this thread reads.
        let read = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let (reads, window) = (read.clone(), std::thread::current().id());
        let audio = soundcraft_mix::open_streamed_mono(
            &long,
            48_000,
            480_000,
            move |at, n| {
                if std::thread::current().id() != window {
                    return Err("only this thread reads".into());
                }
                reads.lock().unwrap().push(at as Samples);
                Ok(vec![0.0; n])
            },
            None,
        )
        .unwrap();
        let s = app.engine.session_mut();
        let source = s.sources[0].id;
        s.pool.insert(source, audio);
        app.player = Some(soundcraft_playback::Player::new(app.engine.session_arc()));
        // (opening the file read it too)
        read.lock().unwrap().clear();
        app.run("edit.select", json!({"start": 0, "end": 0})).unwrap();
        let asked = Range::new(384_000, 432_000);
        app.start_recording(Some(asked));
        assert!(app.engine.transport.recording && app.record_start == asked.start, "the pass starts where it was asked to");
        let read = read.lock().unwrap().clone();
        assert!(!read.is_empty(), "the files are read first");
        assert!(read.iter().all(|at| *at > 0), "only from there on: {read:?}");
    }

    /// A take is placed where the transport starts, so what the input hears while the files that play
    /// there are still read from disk is not part of it.
    #[test]
    fn what_the_input_hears_while_the_disk_is_read_is_not_in_the_take() {
        for (selected, loops, pre_roll) in [(0, false, false), (48_000, false, true), (48_000, true, false)] {
            let dir = tempfile::tempdir().unwrap();
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            app.autosave_dir = Some(dir.path().to_path_buf());
            let long = dir.path().join("long.wav");
            let buf = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; 480_000]] };
            std::fs::write(&long, craft_audio::encode(&buf, &craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav)).unwrap()).unwrap();
            app.run("file.import_audio", json!({"path": long, "link": true})).unwrap();
            app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
            let armed = app.engine.session().tracks[1].id;
            app.run("track.input", json!({"tracks": [armed], "input": "In 1"})).unwrap();
            let recorder = soundcraft_playback::record::Recorder::without_device(48_000, 1);
            let input = std::sync::Arc::new(recorder.test_input());
            // Each read this thread waits for takes as long as the input needs for these samples.
            let (heard, window, reads) = (input.clone(), std::thread::current().id(), std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)));
            let counted = reads.clone();
            let audio = soundcraft_mix::open_streamed_mono(
                &long,
                48_000,
                480_000,
                move |_, n| {
                    if std::thread::current().id() == window {
                        heard.send(&[0.5; 4_800]);
                        counted.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    } else if counted.load(std::sync::atomic::Ordering::Relaxed) == 0 {
                        // The stream worker mustn't have read it all before this thread gets there.
                        return Err("this thread reads first".into());
                    }
                    Ok(vec![0.0; n])
                },
                None,
            )
            .unwrap();
            let s = app.engine.session_mut();
            let source = s.sources[0].id;
            s.pool.insert(source, audio);
            app.player = Some(soundcraft_playback::Player::new(app.engine.session_arc()));
            app.recorder = Some(recorder);
            app.run("mix.record_arm", json!({"tracks": [armed], "value": true})).unwrap();
            app.run("edit.select", json!({"tracks": [armed], "start": 96_000, "end": 96_000 + selected})).unwrap();
            app.run("options.loop_record", json!({"value": loops})).unwrap();
            app.run("options.pre_post_roll", json!({"value": pre_roll})).unwrap();
            // (opening the file read it too)
            reads.store(0, std::sync::atomic::Ordering::Relaxed);
            // A press that is refused doesn't wait for the disk.
            let recorder = app.recorder.take();
            // (as after a failed try, or the computer's own input would be opened)
            app.recorder_failed = true;
            app.start_recording(None);
            assert!(!app.engine.transport.recording);
            assert_eq!(reads.load(std::sync::atomic::Ordering::Relaxed), 0, "nothing is read for a refused pass");
            app.recorder = recorder;
            app.start_recording(None);
            assert!(app.engine.transport.recording, "{}", app.ui.status);
            assert!(reads.load(std::sync::atomic::Ordering::Relaxed) > 0, "the files are read before playback starts");
            input.send(&[0.25; 4_800]);
            let (takes, problem) = app.recorder.as_mut().unwrap().finish();
            assert_eq!((takes.len(), problem), (1, None));
            let take = craft_audio::decode(&std::fs::read(&takes[0].1).unwrap(), None).unwrap().1;
            assert_eq!(take.channels, [vec![0.25; 4_800]], "selected {selected}, loop {loops}, pre-roll {pre_roll}");
        }
    }

    #[test]
    fn a_selected_take_ends_at_punch_out_while_the_post_roll_plays() {
        for offset in [0, -142] {
            let dir = tempfile::tempdir().unwrap();
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            app.autosave_dir = Some(dir.path().to_path_buf());
            app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
            let track = app.engine.session().tracks[0].id;
            app.recorder = Some(soundcraft_playback::record::Recorder::without_device(48_000, 1));
            app.ui.record_offset = offset;
            app.run("mix.record_arm", json!({"tracks": [track], "value": true})).unwrap();
            app.run("edit.select", json!({"start": 4800, "end": 9600})).unwrap();
            let edit = &mut app.engine.session_mut().edit;
            edit.pre_post_roll = true;
            edit.pre_roll = 1200;
            edit.post_roll = 6000;
            app.run("transport.record", json!({})).unwrap();
            app.handle_transport(0.0);
            assert!(app.engine.transport.recording, "{}", app.ui.status);
            assert_eq!(app.position(), 3600);
            let path = app.take_plan.as_ref().unwrap().takes[0].path.clone();
            app.recorder.as_ref().unwrap().feed(&[0.25; 6000]);
            app.handle_transport(0.0625);
            assert!(app.engine.transport.recording);
            app.handle_transport(0.0625);
            assert_eq!(app.position(), 9600);
            assert!(app.is_playing() && !app.engine.transport.recording);
            if offset < 0 {
                assert!(app.take_tail.is_some());
                feed_packet(&app);
                finish_tail(&mut app);
            }
            let bytes = path.metadata().unwrap().len();
            feed_packet(&app);
            app.handle_transport(0.125);
            assert!(!app.is_playing());
            assert_eq!(path.metadata().unwrap().len(), bytes);
            let clips = app.engine.session().track(track).unwrap().clips();
            assert_eq!(clips.len(), 1);
            assert_eq!((clips[0].start, clips[0].end()), (4800, 9600));
        }
    }

    /// Cancel Take in the post-roll takes back a take the punch-out has placed already, over mixing done since:
    /// no clip, source, file or Redo of it is left. An edit of the clip itself refuses it.
    #[test]
    fn cancel_take_in_post_roll_takes_back_a_placed_take() {
        for edited in [false, true] {
            let (mut app, track, path) = app_punched_to_60_000(&format!("cancel-placed-{edited}"));
            app.play_end = Some(102_000);
            app.sim = Some((96_000, app.play_end, None));
            app.handle_transport(0.0);
            assert!(app.is_playing() && app.take_tail.is_none());
            let clip = app.engine.session().track(track).unwrap().clips()[0].id;
            app.run("mix.mute", json!({"tracks": [track], "value": true})).unwrap();
            if edited {
                app.run("edit.clear", json!({"start": 48_000, "end": 50_000, "tracks": [track]})).unwrap();
            }
            app.remote_request = true;
            let reply = app.run("transport.cancel_take", json!({})).unwrap();
            let session = app.engine.session();
            let t = session.track(track).unwrap();
            assert!(t.mixer.mute, "the mixing stays");
            if edited {
                assert_eq!(reply["result"], "refused", "{reply}");
                assert!(app.is_playing() && path.exists() && !t.clips().is_empty());
                assert!(session.all_clips().all(|c| c.id != clip || c.start == 50_000));
            } else {
                assert_eq!(reply["result"], "cancelled", "{reply}");
                assert!(!app.is_playing() && !path.exists());
                assert!(t.clips().is_empty() && session.sources.is_empty());
                assert_eq!(app.engine.undo_history().iter().filter(|step| *step == "Record").count(), 0);
                // Undoing the mixing brings no take back, and nor does Redo.
                assert!(app.engine.undo() && app.engine.redo());
                assert!(app.engine.session().track(track).unwrap().clips().is_empty());
                assert!(!app.engine.has_unsaved_recording());
            }
            drop(app);
            let _ = std::fs::remove_file(path);
        }
    }

    /// Undo of a later edit and Redo of Freeze can each bring back a render made with the cancelled take.
    #[test]
    fn cancel_take_in_post_roll_removes_the_frozen_render_from_history() {
        for redo in [true, false] {
            let (mut app, track, path) = app_punched_to_60_000(&format!("cancel-frozen-{redo}"));
            app.play_end = Some(102_000);
            app.sim = Some((96_000, app.play_end, None));
            app.handle_transport(0.0);
            assert!(app.is_playing() && app.take_tail.is_none());
            app.run("track.freeze", json!({"tracks": [track], "value": true})).unwrap();
            let s = app.engine.session();
            let source = soundcraft_mix::frozen_source(s, s.track(track).unwrap()).unwrap();
            assert!(s.pool.get(source).is_some());
            if redo {
                app.run("edit.undo", json!({})).unwrap();
            } else {
                app.run("mix.mute", json!({"tracks": [track], "value": true})).unwrap();
            }
            assert!(app.is_playing());
            app.remote_request = true;
            let reply = app.run("transport.cancel_take", json!({})).unwrap();
            assert_eq!(reply["result"], "cancelled", "{reply}");
            assert!(!path.exists());
            app.run(if redo { "edit.redo" } else { "edit.undo" }, json!({})).unwrap();
            let s = app.engine.session();
            let t = s.track(track).unwrap();
            assert!(t.clips().is_empty());
            assert!(!t.frozen, "redo: {redo}");
            assert!(s.source(source).is_none() && s.pool.get(source).is_none());
        }
    }

    #[test]
    fn cancel_take_in_post_roll_keeps_the_file_after_a_clip_effects_edit() {
        let (mut app, track, path) = app_punched_to_60_000("cancel-bypass");
        app.play_end = Some(102_000);
        app.sim = Some((96_000, app.play_end, None));
        app.handle_transport(0.0);
        let clip = app.engine.session().track(track).unwrap().clips()[0].id;
        app.run("clip.effects_bypass", json!({"clips": [clip.0], "value": true})).unwrap();
        let key = format!("clip_fx.bypass.{}", clip.0);
        assert!(app.engine.session().edit.flag(&key));
        app.remote_request = true;
        let reply = app.run("transport.cancel_take", json!({})).unwrap();
        assert_eq!(reply["result"], "refused", "{reply}");
        assert!(app.is_playing() && path.exists());
        assert!(app.engine.session().edit.flag(&key));
        assert!(app.engine.undo());
        assert!(!app.engine.session().edit.flag(&key));
        assert!(app.engine.redo());
        assert!(app.engine.session().edit.flag(&key));
        drop(app);
        let _ = std::fs::remove_file(path);
    }

    /// A punch range with a 60 000-sample take recorded from 0, placed 480 samples later by a
    /// record offset of +480, and the transport at 60 000, inside the range.
    fn app_punched_to_60_000(name: &str) -> (SoundApp, TrackId, std::path::PathBuf) {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
        let track = app.engine.session().tracks[0].id;
        let take = std::env::temp_dir().join(format!("soundcraft-{name}-{}.wav", std::process::id()));
        let opts = craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav);
        std::fs::write(
            &take,
            craft_audio::encode(&craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.1; 60_000]] }, &opts).unwrap(),
        )
        .unwrap();
        app.ui.record_offset = 480;
        app.record_start = 0;
        app.punch = Some(Range { start: 48_000, end: 96_000 });
        app.take_plan = Some(soundcraft_engine::io::Recording {
            start: 0,
            pass: None,
            punch: app.punch,
            placement_offset: -480,
            record_offset: 0,
            rate: 48_000,
            takes: vec![soundcraft_engine::io::Take { track, path: take.clone(), channels: 1, bus: false, input_offset: 0 }],
            new_playlists: false,
            placed: Vec::new(),
        });
        app.start_play(60_000, None, None);
        app.engine.transport.recording = true;
        (app, track, take)
    }

    #[test]
    fn post_roll_keeps_a_late_bus_until_it_delivers_the_last_punched_frame() {
        use soundcraft_model::{BusId, ChannelFormat};
        use soundcraft_playback::record::{Recorder, TakeFiles};
        let (mut app, track, path) = app_punched_to_60_000("late-bus-post-roll");
        std::fs::remove_file(&path).unwrap();
        let mut bus = Recorder::of_bus(soundcraft_model::Route::Bus(BusId(1)), ChannelFormat::Mono, 48_000);
        let files =
            TakeFiles { create_parent: false, samples: u64::MAX, part: soundcraft_engine::io::take_part, header: soundcraft_engine::io::take_header };
        bus.arm(vec![(track, vec![0], path.clone())], files).unwrap();
        app.take_plan.as_mut().unwrap().takes[0].bus = true;
        app.play_end = Some(102_000);
        app.sim = Some((96_000, app.play_end, None));
        // At punch-out, the bus still owes the end of a 5 ms lookahead.
        for _ in 0..95 {
            bus.feed(&[0.25; 1_000]);
        }
        bus.feed(&[0.25; 760]);
        app.bus_recorders.push(bus);
        app.handle_transport(0.0);
        assert!(app.engine.transport.recording, "the last 240 frames have not arrived");
        app.bus_recorders[0].feed(&[0.5; 240]);
        app.handle_transport(0.0);
        assert!(app.is_playing() && !app.engine.transport.recording);
        let session = app.engine.session();
        let clips = session.track(track).unwrap().clips();
        assert_eq!(clips.len(), 1);
        assert_eq!((clips[0].start, clips[0].end()), (48_000, 96_000));
        assert_eq!(session.pool.get(clips[0].source().unwrap()).unwrap().buffer.channels[0].last(), Some(&0.5));
        drop(app);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn copying_a_short_bus_punch_after_a_long_input_take_keeps_playing() {
        use soundcraft_model::{BusId, ChannelFormat};
        use soundcraft_playback::record::{Recorder, TakeFiles};
        let dir = tempfile::tempdir().unwrap();
        let (mut app, track, path) = app_punched_to_60_000("short-bus-after-input");
        std::fs::remove_file(&path).unwrap();
        let files =
            TakeFiles { create_parent: false, samples: u64::MAX, part: soundcraft_engine::io::take_part, header: soundcraft_engine::io::take_header };

        // The monitoring input still reports the previous take's length after finish.
        let mut input = Recorder::without_device(48_000, 1);
        input.arm(vec![(track, vec![0], dir.path().join("Previous.wav"))], files).unwrap();
        let second = vec![0.1; 48_000];
        for _ in 0..192 {
            input.feed(&second);
        }
        input.finish();
        assert!(app.take_plan.as_ref().unwrap().large_capture(input.taken(), 0, 48_000));
        app.recorder = Some(input);

        let mut bus = Recorder::of_bus(soundcraft_model::Route::Bus(BusId(1)), ChannelFormat::Mono, 48_000);
        bus.arm(vec![(track, vec![0], path.clone())], files).unwrap();
        for _ in 0..96 {
            bus.feed(&[0.25; 1000]);
        }
        app.bus_recorders.push(bus);
        app.take_plan.as_mut().unwrap().takes[0].bus = true;
        app.play_end = Some(102_000);
        app.sim = Some((96_000, app.play_end, None));
        app.handle_transport(0.0);
        assert!(app.is_playing() && !app.engine.transport.recording);
        let placed = app.engine.session().track(track).unwrap().clips().len();
        app.run("edit.select", json!({"start": 48_000, "end": 60_000, "tracks": [track]})).unwrap();
        app.run("edit.copy", json!({"tracks": [track]})).unwrap();
        assert_eq!((placed, app.is_playing()), (1, true), "place at punch-out and keep playing through Copy");
        drop(app);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn post_roll_heard_by_midi_does_not_make_a_bus_take_large() {
        use soundcraft_model::{ChannelFormat, Route};
        use soundcraft_playback::midi::MidiInputs;
        use soundcraft_playback::record::{Recorder, TakeFiles};

        let dir = tempfile::tempdir().unwrap();
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.run("track.new", json!({"name":"Print","format":"mono"})).unwrap();
        let track = app.engine.session().tracks[0].id;
        let bus = app.engine.session_mut().add_bus("Feed", ChannelFormat::Mono);
        app.engine.session_mut().tracks[0].mixer.input = Route::Bus(bus);
        app.run("track.new", json!({"name":"Keys","kind":"instrument","format":"mono"})).unwrap();
        let keys = app.engine.session().tracks.iter().find(|t| t.name == "Keys").unwrap().id;
        app.run("mix.record_arm", json!({"tracks":[track,keys],"value":true})).unwrap();
        app.midi_inputs = Some(MidiInputs::with_port_names(Vec::new(), vec!["Keys".to_string()]));
        app.recorder = Some(Recorder::without_device(48_000, 1));

        // The bus ends below the streaming threshold. By the time MIDI hears
        // punch-out the playhead has gone beyond it, with no further bus audio.
        let end = 8_388_000;
        let lag = 1_024;
        app.run("edit.select", json!({"start":0,"end":end})).unwrap();
        let edit = &mut app.engine.session_mut().edit;
        edit.pre_post_roll = true;
        edit.pre_roll = 0;
        edit.post_roll = 6_000;
        let path = dir.path().join("Print.wav");
        let files =
            TakeFiles { create_parent: false, samples: u64::MAX, part: soundcraft_engine::io::take_part, header: soundcraft_engine::io::take_header };
        let mut writer = Recorder::of_bus(Route::Bus(bus), ChannelFormat::Mono, 48_000);
        writer.arm(vec![(track, vec![0], path.clone())], files).unwrap();
        app.bus_recorders.push(writer);
        app.arm_in_test = Some(Box::new(move || Ok(vec![soundcraft_engine::io::Take { track, path, channels: 1, bus: true, input_offset: 0 }])));
        app.run("transport.record", json!({})).unwrap();
        app.handle_transport(0.0);
        assert!(app.engine.transport.recording && !app.midi_take_inputs.is_empty(), "{}", app.ui.status);
        for _ in 0..end / 1_000 {
            app.bus_recorders[0].feed(&[0.25; 1_000]);
        }
        let plan = app.take_plan.as_ref().unwrap();
        assert!(!plan.large_capture(0, app.bus_recorders[0].taken(), 48_000));
        assert!(plan.large_capture(0, (end + lag) as u64, 48_000));
        app.engine.transport.position = end + lag - 1;
        app.punch_out_for_post_roll(lag);
        assert!(app.engine.transport.recording);
        app.engine.transport.position += 1;
        app.punch_out_for_post_roll(lag);
        assert!(!app.engine.transport.recording && app.is_playing());
        let placed = app.engine.session().track(track).unwrap().clips().len();
        app.run("edit.select", json!({"start":0,"end":1_000,"tracks":[track]})).unwrap();
        app.run("edit.copy", json!({"tracks":[track]})).unwrap();
        assert_eq!((placed, app.is_playing()), (1, true), "Copy must not stop a bus take that fits in memory");
    }

    #[test]
    fn a_long_bus_take_waits_for_stop_and_streams_after_post_roll() {
        let (mut app, track, path, end) = pending_large_capture("bus-post-roll", true);
        assert!(app.take_tail.as_ref().is_some_and(|tail| tail.defer));
        app.handle_transport(0.125);
        let session = app.engine.session();
        let clips = session.track(track).unwrap().clips();
        assert_eq!(clips.len(), 1);
        assert_eq!((clips[0].start, clips[0].end()), (48_000, end));
        assert!(soundcraft_mix::streamed(session.pool.get(clips[0].source().unwrap()).unwrap()).is_some());
        drop(app);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn a_long_selected_take_streams_after_post_roll() {
        check_large_take("long-post-roll", false);
    }

    #[test]
    fn a_save_in_post_roll_stops_before_placing_a_long_take() {
        check_large_take("long-post-roll-save", true);
    }

    #[test]
    fn capture_size_accounts_for_upsampling() {
        let (app, _, path) = app_punched_to_60_000("upsampled-post-roll");
        let mut plan = app.take_plan.as_ref().unwrap().clone();
        plan.rate = 24_000;
        assert!(!plan.large_capture(5_000_000, 0, 24_000));
        assert!(plan.large_capture(5_000_000, 0, 48_000));
        // The input may run at 24 kHz, but a bus already records at 48 kHz, alone or beside an input take.
        plan.takes[0].bus = true;
        assert!(!plan.large_capture(0, 5_000_000, 48_000));
        plan.takes.push(soundcraft_engine::io::Take { bus: false, ..plan.takes[0].clone() });
        assert!(!plan.large_capture(0, 3_000_000, 48_000));
        assert!(plan.large_capture(3_000_000, 0, 48_000));
        let _ = std::fs::remove_file(path);
    }

    /// Record during a long punch’s post-roll still follows the rules for Record during playback.
    fn press_record_in_long_post_roll(name: &str, punch: bool, keys: bool) {
        let dir = tempfile::tempdir().unwrap();
        let (mut app, track, file, end) = pending_large_take(name);
        app.autosave_dir = Some(dir.path().into());
        if punch {
            app.run("options.quickpunch", json!({"value": true})).unwrap();
        }
        let mut armed = vec![track.0];
        if keys {
            let id = app.engine.session_mut().add_track(soundcraft_model::TrackKind::Instrument, soundcraft_model::ChannelFormat::Mono, Some("Keys"));
            armed.push(id.0);
            app.midi_inputs = Some(soundcraft_playback::midi::MidiInputs::with_port_names(Vec::new(), vec!["Keys".into()]));
        }
        app.run("mix.record_arm", json!({"tracks": armed, "value": true})).unwrap();
        let path = dir.path().join("Next.wav");
        app.arm_in_test = Some(Box::new(move || Ok(vec![soundcraft_engine::io::Take { track, path, channels: 1, bus: false, input_offset: 0 }])));
        assert!(app.is_playing() && app.take_tail.as_ref().is_some_and(|tail| tail.defer));
        assert_eq!(app.position(), end);
        let until = app.play_end;
        let reply = app.run("transport.record", json!({})).unwrap();
        assert_eq!(reply["warnings"].to_string().contains("Punch Recording is off"), !punch, "{reply}");
        app.handle_transport(0.0);
        assert_eq!(app.position(), end);
        assert_eq!(app.arm_in_test.is_none(), punch, "only the punch mode may arm audio");
        assert_eq!(app.engine.transport.recording, keys || punch);
        assert!(app.is_playing());
        assert_eq!(app.play_end, until);
        if punch || keys {
            assert_eq!(app.record_start, end);
            assert!(app.punch.is_none());
            assert_eq!(app.take_plan.as_ref().unwrap().takes.len(), usize::from(punch));
            assert_eq!(!app.midi_take_inputs.is_empty(), keys);
            assert_eq!(app.engine.session().track(track).unwrap().clips().len(), 1);
        } else {
            assert!(app.take_tail.as_ref().is_some_and(|tail| tail.defer));
            assert!(app.ui.status.contains("Punch Recording"), "{}", app.ui.status);
        }
        app.remote_request = true;
        let cancel = app.run("transport.cancel_take", json!({})).unwrap();
        assert_eq!(cancel["result"], "cancelled", "{cancel}");
        assert!(!app.is_playing());
        assert_eq!(file.exists(), keys || punch, "Cancel must affect just the most recent pass");
        assert_eq!(app.engine.session().track(track).unwrap().clips().len(), usize::from(keys || punch));
        drop(app);
        if file.exists() {
            std::fs::remove_file(file).unwrap();
        }
    }

    #[test]
    fn record_in_long_post_roll_respects_normal_mode() {
        press_record_in_long_post_roll("normal-post-roll", false, false);
    }

    #[test]
    fn record_in_long_post_roll_respects_midi_only() {
        press_record_in_long_post_roll("keys-post-roll", false, true);
    }

    #[test]
    fn record_in_long_post_roll_respects_quickpunch() {
        press_record_in_long_post_roll("quick-post-roll", true, false);
    }

    fn pending_large_take(name: &str) -> (SoundApp, TrackId, std::path::PathBuf, i64) {
        pending_large_capture(name, false)
    }

    fn pending_large_capture(name: &str, bus: bool) -> (SoundApp, TrackId, std::path::PathBuf, i64) {
        let (mut app, track, path) = app_punched_to_60_000(name);
        app.take_plan.as_mut().unwrap().takes[0].bus = bus;
        let frames = 9_000_000;
        let header = soundcraft_engine::io::take_header(&path, 48_000, 1, frames).unwrap();
        std::fs::write(&path, &header).unwrap();
        std::fs::OpenOptions::new().write(true).open(&path).unwrap().set_len(header.len() as u64 + frames * 4).unwrap();
        let end = frames as i64;
        app.punch = Some(Range::new(48_000, end));
        app.take_plan.as_mut().unwrap().punch = app.punch;
        app.play_end = Some(end + 6000);
        app.sim = Some((end, app.play_end, None));
        app.handle_transport(0.0);
        assert!(app.is_playing() && !app.engine.transport.recording);
        assert!(app.engine.session().track(track).unwrap().clips().is_empty());
        (app, track, path, end)
    }

    #[test]
    fn a_writer_fault_during_post_roll_settles_the_pending_punch_immediately() {
        use soundcraft_playback::record::Trouble;
        for trouble in [Trouble::Disk("disk full".into()), Trouble::Bug("writer failed".into())] {
            let (mut app, track, path, _) = pending_large_take("writer-post-roll");
            app.input_failed(trouble);
            assert!(!app.is_playing() && app.take_tail.is_none());
            assert_eq!(app.engine.session().track(track).unwrap().clips().len(), 1);
            assert!(app.ui.status.contains("The take is kept"), "{}", app.ui.status);
            drop(app);
            let _ = std::fs::remove_file(path);
        }
    }

    #[test]
    fn cancelling_a_deferred_punch_removes_the_pending_file() {
        let (mut app, track, path, _) = pending_large_take("cancel-post-roll");
        app.remote_request = true;
        let reply = app.run("transport.cancel_take", json!({})).unwrap();
        assert_eq!(reply["result"], "cancelled", "{reply}");
        assert!(app.take_tail.is_none() && app.take_plan.is_none());
        assert!(!path.exists());
        assert!(app.engine.session().track(track).unwrap().clips().is_empty());
    }

    #[test]
    fn settling_a_deferred_punch_for_copy_preserves_the_edit_range() {
        let (mut app, track, path, _) = pending_large_take("copy-post-roll");
        app.run("options.insertion_follows_playback", json!({"value": true})).unwrap();
        let range = Range::new(48_000, 60_000);
        app.engine.session_mut().edit.selection = range;
        app.run("edit.copy", json!({"tracks":[track]})).unwrap();
        assert_eq!(app.engine.session().edit.selection, range);
        drop(app);
        let _ = std::fs::remove_file(path);
    }

    /// Mute, Solo, the fader and Pan in the post-roll of a long take leave it waiting, as they do while it records:
    /// playback goes on, and Stop places the take, streamed, with the mix as it was set.
    #[test]
    fn mixing_in_post_roll_plays_on_and_stop_places_the_long_take() {
        let (mut app, track, path, end) = pending_large_take("mix-post-roll");
        assert!(app.take_tail.as_ref().is_some_and(|tail| tail.defer), "the long take waits for Stop");
        for (id, params) in [
            ("mix.mute", json!({"tracks": [track], "value": true})),
            ("mix.solo", json!({"tracks": [track], "value": true, "exclusive": false})),
            ("mix.volume", json!({"tracks": [track], "db": -6.0})),
            ("mix.pan", json!({"tracks": [track], "pan": -0.5})),
        ] {
            app.run(id, params).unwrap();
            assert!(app.is_playing(), "{id} plays on");
            assert!(app.take_tail.is_some(), "{id} leaves the take waiting");
            assert!(app.engine.session().track(track).unwrap().clips().is_empty(), "{id} places nothing");
        }
        // The end of the post-roll stops the transport and places the take.
        app.handle_transport(0.125);
        assert!(!app.is_playing() && app.take_tail.is_none());
        let session = app.engine.session();
        let t = session.track(track).unwrap();
        assert_eq!(t.clips().len(), 1);
        assert_eq!((t.clips()[0].start, t.clips()[0].end()), (48_000, end));
        let source = session.sources.last().unwrap();
        assert!(soundcraft_mix::streamed(session.pool.get(source.id).unwrap()).is_some(), "the take streams from disk");
        assert!(t.mixer.mute && t.mixer.solo);
        assert!((t.mixer.volume_db + 6.0).abs() < 1e-6, "{}", t.mixer.volume_db);
        assert!((t.mixer.pan[0] + 0.5).abs() < 1e-6, "{:?}", t.mixer.pan);
        drop(app);
        let _ = std::fs::remove_file(path);
    }

    fn check_large_take(name: &str, save: bool) {
        let (mut app, track, path, end) = pending_large_take(name);
        let dir = tempfile::tempdir().unwrap();
        if save {
            app.run("session.save_as", json!({"path":dir.path().join("Tail.scsession")})).unwrap();
        } else {
            app.handle_transport(0.125);
        }
        assert!(!app.is_playing());
        let session = app.engine.session();
        let clips = session.track(track).unwrap().clips();
        assert_eq!(clips.len(), 1);
        assert_eq!((clips[0].start, clips[0].end()), (48_000, end));
        let source = session.sources.last().unwrap();
        assert!(soundcraft_mix::streamed(session.pool.get(source.id).unwrap()).is_some());
        drop(app);
        let _ = std::fs::remove_file(path);
    }

    /// A punch-out or a Stop inside the punch range ends the take there: what the input took in
    /// after it, which an offset placing the take later moves into the range, does not replace
    /// what the track holds after the punch-out.
    #[test]
    fn a_punch_out_inside_the_punch_range_ends_the_take_there() {
        for request in [TransportRequest::Record(Default::default()), TransportRequest::Stop] {
            let (mut app, track, take) = app_punched_to_60_000("punch-out-inside");
            app.engine.transport_requests.push(request.clone());
            app.handle_transport(1.0 / 60.0);
            let clips = app.engine.session().track(track).unwrap().clips().to_vec();
            let _ = std::fs::remove_file(&take);
            assert_eq!(clips.len(), 1, "{request:?}: the take is placed");
            assert_eq!((clips[0].start, clips[0].end()), (48_000, 60_000), "{request:?}: cut at the punch-out");
        }
    }

    /// A Stop inside the punch ends the take where it was heard: the output had rendered further,
    /// by its latency and the delay compensation, and what the input takes in for those samples
    /// was played after the Stop, also when the output had rendered past the punch-out. A Stop
    /// heard before the punch-in keeps nothing.
    #[test]
    fn a_stop_inside_the_punch_cuts_the_take_where_it_was_heard() {
        let punch = Range::new(48_000, 96_000);
        assert_eq!(punch_cut(punch, 60_960, 960), Some(Range::new(48_000, 60_000)));
        assert_eq!(punch_cut(punch, 60_000, 0), Some(Range::new(48_000, 60_000)), "nothing reported");
        assert_eq!(punch_cut(punch, 48_500, 960), Some(Range::new(48_000, 48_000)), "heard before the punch-in");
        assert_eq!(punch_cut(punch, 96_480, 960), Some(Range::new(48_000, 95_520)), "rendered past the punch-out, heard before it");
        assert_eq!(punch_cut(punch, 96_960, 960), None, "heard at the punch-out");
        assert_eq!(punch_cut(punch, 48_000, 0), Some(Range::new(48_000, 48_000)), "not yet in the range");
        assert_eq!(punch_cut(punch, 24_000, 960), Some(Range::new(48_000, 48_000)), "stopped in the pre-roll");
    }

    /// A punch-out in the pre-roll with the take still in its tail: playback runs on into the punch range before
    /// the take is finished, and the pass still ended where it was punched out.
    #[test]
    fn a_punch_out_before_the_range_stays_there_while_playback_goes_on_through_the_tail() {
        let dir = std::env::temp_dir().join(format!("soundcraft-punch-pre-roll-{}", std::process::id()));
        let file = dir.join("take.wav");
        write_wav(&file, 30_000);
        let mut app = app_punching(-480);
        app.punch = Some(Range::new(48_000, 96_000));
        if let Some(plan) = app.take_plan.as_mut() {
            plan.punch = app.punch;
            for take in &mut plan.takes {
                take.path.clone_from(&file);
            }
        }
        app.sim = Some((30_000, None, None));
        app.engine.transport.position = 30_000;
        app.engine.transport_requests.push(TransportRequest::Record(Default::default()));
        app.handle_transport(0.0);
        assert!(app.take_tail.is_some() && app.is_playing(), "punched out, still playing");
        app.sim = Some((60_000, None, None));
        app.handle_transport(0.0);
        assert!(app.position() > 48_000, "playback is inside the range now");
        app.settle_take_tail();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(app.ui.status, "Stopped before the punch-in point: nothing was recorded");
    }

    /// The start of a recording is no jump within it: Stop inside the punch range ends the take there.
    #[test]
    fn a_punch_stopped_inside_its_range_ends_there() {
        let dir = std::env::temp_dir().join(format!("soundcraft-punch-stop-{}", std::process::id()));
        let file = dir.join("take.wav");
        write_wav(&file, 48_000);
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
        app.run("edit.select", json!({"start": 48_000, "end": 96_000})).unwrap();
        let track = app.engine.session().tracks[0].id;
        app.begin_recording(vec![soundcraft_engine::io::Take { track, path: file, channels: 1, bus: false, input_offset: 0 }], None);
        app.engine.transport.position = 60_000;
        app.stop_play();
        let clips: Vec<_> = app.engine.session().tracks[0].playlist().unwrap().clips.iter().map(|c| c.range()).collect();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(clips, [Range::new(48_000, 60_000)]);
    }

    /// At half speed the take's file runs at twice the rate, so it lasts as long as the playhead moved: a
    /// Stop inside the punch range ends the take there, with all that was played up to it.
    #[test]
    fn a_half_speed_punch_stopped_inside_its_range_keeps_what_was_played() {
        let dir = std::env::temp_dir().join(format!("soundcraft-half-punch-stop-{}", std::process::id()));
        let file = dir.join("take.wav");
        std::fs::create_dir_all(&dir).unwrap();
        let opts = craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav);
        let buf = craft_audio::AudioBuffer { sample_rate: 96_000, channels: vec![vec![0.1; 192_000]] };
        std::fs::write(&file, craft_audio::encode(&buf, &opts).unwrap()).unwrap();
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
        app.run("edit.select", json!({"start": 48_000, "end": 96_000})).unwrap();
        let track = app.engine.session().tracks[0].id;
        // The silent clock: a real output that has reported its latency by now ends the take that much earlier.
        let (_answer, answered) = std::sync::mpsc::channel();
        app.player = Some(soundcraft_playback::Player::waiting_for_output(app.engine.session_arc(), answered));
        app.begin_recording(vec![soundcraft_engine::io::Take { track, path: file, channels: 1, bus: false, input_offset: 0 }], None);
        app.player.as_ref().unwrap().set_speed(0.5);
        app.engine.transport.position = 60_000;
        app.stop_play();
        app.settle_take_tail();
        let clips: Vec<_> = app.engine.session().tracks[0].playlist().unwrap().clips.iter().map(|c| c.range()).collect();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(clips, [Range::new(48_000, 60_000)]);
    }

    /// A take punched in at half speed is written at twice the input's rate. What the input took in
    /// before the record start was heard then lasts half as long on the timeline, and the take goes
    /// that much earlier: the input's sample of that moment lands on the record start. What it missed
    /// when it began late is half as much of the timeline too.
    #[test]
    fn a_take_at_half_speed_is_placed_by_how_far_the_timeline_moved() {
        use soundcraft_playback::latency::Moment;
        use std::time::Duration;
        let at = std::time::Instant::now();
        let moment = |ms: u64| Moment { at: at + Duration::from_millis(ms), clock: None };
        let (rate, waited) = (48_000.0, 40);
        let mut recorder = soundcraft_playback::record::Recorder::without_device(44_100, 1);
        for speed in [1.0, 0.5] {
            recorder.set_speed(speed);
            let offset = timed_offset(moment(waited), moment(0), rate, f64::from(recorder.speed()), None).unwrap();
            let frames = f64::from(recorder.sample_rate) * waited as f64 / 1_000.0;
            let into_take = frames * rate / f64::from(recorder.take_rate());
            assert!((offset as f64 - into_take).abs() <= 1.0, "speed {speed}: {offset} samples early, the moment is {into_take} into the take");
            let late = timed_offset(moment(0), moment(waited), rate, f64::from(recorder.speed()), None).unwrap();
            assert_eq!(late, -offset, "speed {speed}: as much later when the input began late");
            // A second is a second at half speed too.
            assert_eq!(timed_offset(moment(1_200), moment(0), rate, f64::from(recorder.speed()), None), None, "speed {speed}");
        }
    }

    /// The plan a take is recovered by after a crash has the rate its files are written at: twice
    /// the input's at half speed. With the input's own, the take would come back twice as long.
    #[test]
    fn the_plan_of_a_take_at_half_speed_has_the_rate_of_its_files() {
        let rates = [1.0, 0.5].map(|speed| {
            let mut app = app_punching(0);
            let mut recorder = soundcraft_playback::record::Recorder::without_device(48_000, 1);
            recorder.set_speed(speed);
            app.recorder = Some(recorder);
            app.plan_recording(Vec::new(), None);
            app.take_plan.map(|p| p.rate).unwrap()
        });
        assert_eq!(rates[1], 2 * rates[0]);
    }

    /// A jump out of a running punch finishes the take before the playhead moves: in its tail the input
    /// would hear what plays after the jump, and put it at the end of the punch.
    #[test]
    fn a_jump_out_of_a_punch_does_not_leave_the_take_in_its_tail() {
        for jump in [TransportRequest::Locate(10_000), TransportRequest::PlayFrom(10_000), TransportRequest::PlaySelection] {
            let mut app = app_punching(-480);
            app.sim = Some((60_000, None, None));
            app.engine.transport.position = 60_000;
            app.engine.transport_requests.push(jump.clone());
            app.handle_transport(0.0);
            assert!(!app.engine.transport.recording && app.is_playing(), "{jump:?}: playing on, out of record");
            assert!(app.take_tail.is_none() && app.take_plan.is_none(), "{jump:?}: the take was finished before the jump");
        }
    }

    /// A jump ends the pass, and the take ends where the playhead left: what the offset places after
    /// that isn't kept.
    #[test]
    fn a_jump_ends_the_punch_where_it_leaves() {
        let (mut app, track, take) = app_punched_to_60_000("punch-out-after-jump");
        app.engine.transport_requests.push(TransportRequest::Locate(50_000));
        app.engine.transport_requests.push(TransportRequest::Record(Default::default()));
        app.handle_transport(1.0 / 60.0);
        let clips = app.engine.session().track(track).unwrap().clips().to_vec();
        let _ = std::fs::remove_file(&take);
        assert_eq!(clips.len(), 1, "the take is placed");
        assert_eq!((clips[0].start, clips[0].end()), (48_000, 60_000), "to where the jump ended the pass");
    }

    /// Play Edit and Half-Speed Playback start over from the selection, and end the pass as a jump
    /// does: the take ends where the playhead left.
    #[test]
    fn a_restart_ends_the_punch_where_it_leaves() {
        for request in [TransportRequest::PlaySelection, TransportRequest::HalfSpeed] {
            let (mut app, track, take) = app_punched_to_60_000("punch-out-after-restart");
            app.engine.session_mut().edit.selection = Range::point(50_000);
            app.engine.transport_requests.push(request.clone());
            app.engine.transport_requests.push(TransportRequest::Record(Default::default()));
            app.handle_transport(1.0 / 60.0);
            let clips = app.engine.session().track(track).unwrap().clips().to_vec();
            let _ = std::fs::remove_file(&take);
            assert_eq!(clips.len(), 1, "{request:?}: the take is placed");
            assert_eq!((clips[0].start, clips[0].end()), (48_000, 60_000), "{request:?}: to where the restart ended the pass");
        }
    }

    /// A pass that plays to its end stops by itself: no punch-out was heard, and the take keeps
    /// the whole punch range, though the output stopped rendering before its end was heard.
    #[test]
    fn a_pass_that_ends_by_itself_keeps_the_punch_range() {
        let (mut app, track, take) = app_punched_to_60_000("pass-ends-by-itself");
        // The output stops rendering before the punch end: as heard, it ends a latency later.
        app.sim = Some((50_000, Some(50_000), None));
        app.handle_transport(1.0 / 60.0);
        assert!(!app.is_playing(), "the pass ended");
        let clips = app.engine.session().track(track).unwrap().clips().to_vec();
        let _ = std::fs::remove_file(&take);
        assert_eq!(clips.len(), 1, "the take is placed");
        assert_eq!((clips[0].start, clips[0].end()), (48_000, 60_480), "trimmed to the punch range only");
    }

    /// The audio thread stops a pass at its end by itself, and the frame reads that back only after
    /// the Stop or punch-out handled on it: the pass still played to its end, and the take keeps
    /// the whole punch range.
    #[test]
    fn a_stop_handled_after_the_pass_ended_by_itself_keeps_the_punch_range() {
        for request in [TransportRequest::Stop, TransportRequest::Record(Default::default())] {
            let (mut app, track, take) = app_punched_to_60_000("stop-after-pass-end");
            app.engine.transport.recording = false;
            app.player = Some(soundcraft_playback::Player::new(app.engine.session_arc()));
            // The pass ends at 50 000, inside the punch range: a punch-out cut would show there.
            app.start_play(49_000, Some(50_000), None);
            app.engine.transport.recording = true;
            let since = std::time::Instant::now();
            while app.player.as_ref().is_some_and(|p| p.is_playing() || p.position() < 50_000) {
                assert!(since.elapsed() < std::time::Duration::from_secs(5), "the player reaches its end");
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            assert!(app.is_playing(), "not read back yet");
            app.engine.transport_requests.push(request.clone());
            app.handle_transport(1.0 / 60.0);
            let clips = app.engine.session().track(track).unwrap().clips().to_vec();
            let _ = std::fs::remove_file(&take);
            assert!(!app.is_playing(), "{request:?}: stopped");
            assert_eq!(clips.len(), 1, "{request:?}: the take is placed");
            assert_eq!((clips[0].start, clips[0].end()), (48_000, 60_480), "{request:?}: trimmed to the punch range only");
        }
    }

    /// Stop's take is a step of its own: an edit, or an Undo, while the punch is still in its tail
    /// comes after the take. Undo takes the take away; a deleted track comes back with it.
    #[test]
    fn an_edit_during_a_punch_tail_comes_after_the_take() {
        for (id, left) in [("edit.undo", 0), ("track.delete", 1)] {
            let (mut app, track, dir) = app_in_a_packet_tail("tail-edit");
            feed_packet(&app);
            app.run(id, json!({"tracks": [track.0]})).unwrap();
            finish_tail(&mut app);
            if id == "track.delete" {
                app.run("edit.undo", json!({})).unwrap();
            }
            let clips = app.engine.session().track(track).map(|t| t.clips().len());
            let _ = std::fs::remove_dir_all(&dir);
            assert_eq!(clips, Some(left), "{id}");
        }
    }

    /// A punch over 48 000-96 000 recording from 48 000 through an input with no device, its take
    /// placed 142 samples earlier (as two Maximizers' delay compensation places it on WASAPI, here
    /// by the record offset), so it needs 48 142 frames to reach the punch end. The pass played to
    /// its end with 100 packets of 480 frames in (48 000), and stopped: the take is in its tail,
    /// on a test clock.
    fn app_in_a_packet_tail(name: &str) -> (SoundApp, TrackId, std::path::PathBuf) {
        let (app, track, dir) = app_stopped_after_packets(name, -142, 100);
        assert!(app.take_tail.is_some(), "the tail waits the 142 samples the take is placed earlier by");
        (app, track, dir)
    }

    /// A punch 48 000-96 000 at `record_offset`, the input having delivered `packets` packets of
    /// 480 frames from the record start, stopped at the punch end.
    fn app_stopped_after_packets(name: &str, record_offset: Samples, packets: usize) -> (SoundApp, TrackId, std::path::PathBuf) {
        let (mut app, track, dir) = app_after_packets(name, record_offset, packets);
        app.stop_play();
        (app, track, dir)
    }

    /// [`app_stopped_after_packets`] before its Stop.
    fn app_after_packets(name: &str, record_offset: Samples, packets: usize) -> (SoundApp, TrackId, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("soundcraft-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
        assert_eq!(app.engine.session().sample_rate.hz(), 48_000);
        let track = app.engine.session().tracks[0].id;
        let path = dir.join("Take_01.wav");
        let mut recorder = soundcraft_playback::record::Recorder::without_device(48_000, 1);
        let files = soundcraft_playback::record::TakeFiles {
            create_parent: true,
            samples: soundcraft_engine::io::take_file_samples(48_000, 48_000),
            part: soundcraft_engine::io::take_part,
            header: soundcraft_engine::io::take_header,
        };
        recorder.arm(vec![(track, vec![0], path.clone())], files).unwrap();
        app.recorder = Some(recorder);
        app.ui.record_offset = record_offset;
        app.record_start = 48_000;
        app.punch = Some(Range::new(48_000, 96_000));
        let take = soundcraft_engine::io::Take { track, path, channels: 1, bus: false, input_offset: 0 };
        app.take_plan = Some(soundcraft_engine::io::Recording {
            start: 48_000,
            pass: None,
            punch: app.punch,
            placement_offset: -record_offset,
            record_offset: 0,
            rate: 48_000,
            takes: vec![take],
            new_playlists: false,
            placed: Vec::new(),
        });
        app.engine.transport.playing = true;
        app.engine.transport.recording = true;
        app.engine.transport.position = 96_000;
        for _ in 0..packets {
            feed_packet(&app);
        }
        app.advance_test_clock(std::time::Duration::ZERO);
        (app, track, dir)
    }

    /// The take of a punch in its tail is placed after Stop moved the selection along (Insertion Follows Playback). Its Undo
    /// goes back to the range it covered all the same, and Redo to where Stop left it, also when Stop is pressed twice. A
    /// range marked during the tail stays.
    #[test]
    fn undo_of_a_take_placed_after_its_tail_goes_back_to_the_punch_range() {
        let (range, stopped, other) = (Range::new(48_000, 96_000), Range::point(96_000), Range::new(480_000, 960_000));
        for (linked, marked) in [(true, None), (false, None), (false, Some(other))] {
            let (mut app, _, dir) = app_after_packets("tail-undo", -142, 100);
            let edit = &mut app.engine.session_mut().edit;
            (edit.selection, edit.timeline_selection) = (range, range);
            (edit.link_timeline_edit, edit.insertion_follows_playback) = (linked, true);
            app.stop_play();
            app.stop_play();
            assert!(app.take_tail.is_some());
            assert_eq!(soundcraft_engine::playback_range(app.engine.session()), stopped, "Stop takes the insertion along");
            if let Some(r) = marked {
                app.run("edit.select", json!({"start": r.start, "end": r.end, "timeline": true})).unwrap();
            }
            finish_tail(&mut app);
            for (id, at) in [("edit.undo", range), ("edit.redo", stopped), ("edit.undo", range)] {
                app.run(id, json!({})).unwrap();
                let at = marked.unwrap_or(at);
                assert_eq!(soundcraft_engine::playback_range(app.engine.session()), at, "{id}, linked: {linked}, marked: {marked:?}");
            }
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    /// So does a range marked in the Edit window alone, while the selections aren't linked. The timeline goes back to the punch.
    #[test]
    fn undo_of_a_take_placed_after_its_tail_keeps_an_edit_selection_made_meanwhile() {
        let (range, stopped, other) = (Range::new(48_000, 96_000), Range::point(96_000), Range::new(480_000, 960_000));
        let (mut app, _, dir) = app_after_packets("tail-undo-edit", -142, 100);
        let edit = &mut app.engine.session_mut().edit;
        (edit.selection, edit.timeline_selection) = (range, range);
        (edit.link_timeline_edit, edit.insertion_follows_playback) = (false, true);
        app.stop_play();
        app.run("edit.select", json!({"start": other.start, "end": other.end})).unwrap();
        assert!(app.take_tail.is_some());
        finish_tail(&mut app);
        for (id, at) in [("edit.undo", range), ("edit.redo", stopped), ("edit.undo", range)] {
            app.run(id, json!({})).unwrap();
            let edit = &app.engine.session().edit;
            assert_eq!((edit.selection, edit.timeline_selection), (other, at), "{id}");
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Stop and a locate inside the punch range handled in the same frame while the take is in its tail:
    /// Stop follows playback twice, and Undo still goes back to the punch range rather than the locate point.
    #[test]
    fn undo_after_stop_and_locate_inside_the_punch_in_one_frame_goes_back_to_the_punch() {
        let (range, located) = (Range::new(48_000, 96_000), 60_000);
        let (mut app, _, dir) = app_after_packets("tail-undo-locate", -142, 100);
        let edit = &mut app.engine.session_mut().edit;
        (edit.selection, edit.timeline_selection) = (range, range);
        (edit.link_timeline_edit, edit.insertion_follows_playback) = (true, true);
        app.engine.transport_requests.push(TransportRequest::Stop);
        app.engine.transport_requests.push(TransportRequest::Locate(located));
        app.handle_transport(0.0);
        assert!(app.take_tail.is_some());
        assert_eq!(soundcraft_engine::playback_range(app.engine.session()), Range::point(located));
        finish_tail(&mut app);
        for (id, at) in [("edit.undo", range), ("edit.redo", Range::point(located)), ("edit.undo", range)] {
            app.run(id, json!({})).unwrap();
            let edit = &app.engine.session().edit;
            assert_eq!((edit.selection, edit.timeline_selection), (at, at), "{id}");
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    /// With no round trip to wait for (no latency reported, record offset 0, no compensation), a
    /// punch-out still waits for the packet that holds the punch end when it hasn't come yet: the
    /// take covers the whole punch, not one packet less.
    #[test]
    fn a_punch_with_no_round_trip_waits_for_the_packet_with_its_end() {
        let (mut app, track, dir) = app_stopped_after_packets("tail-frames-short", 0, 99);
        assert!(app.take_tail.is_some(), "47 520 of 48 000 frames delivered: the punch-out waits");
        feed_packet(&app);
        finish_tail(&mut app);
        let clips = app.engine.session().track(track).unwrap().clips().to_vec();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(clips.len(), 1, "the take is placed");
        assert_eq!((clips[0].start, clips[0].end()), (48_000, 96_000), "the take covers the punch");
    }

    fn feed_packet(app: &SoundApp) {
        if let Some(r) = &app.recorder {
            r.feed(&[0.1; 480]);
        }
    }

    /// Poll the tail a test-clock millisecond at a time until the take is finished.
    fn finish_tail(app: &mut SoundApp) {
        for _ in 0..2_000 {
            if app.poll_take_tail().is_none() {
                break;
            }
            app.advance_test_clock(std::time::Duration::from_millis(1));
        }
        assert!(app.take_tail.is_none(), "the take is finished");
    }

    /// The input delivers its capture in packets (480 frames, as WASAPI's shared mode does). When
    /// the punch tail's time is up, the packet that holds the end of the punch as the take is
    /// placed can still be on its way: the tail waits for it, and the take covers the punch.
    #[test]
    fn a_punch_tail_waits_for_the_input_that_covers_the_punch_end() {
        let (mut app, track, dir) = app_in_a_packet_tail("tail-frames");
        // Its time is up before the next packet comes.
        app.advance_test_clock(std::time::Duration::from_millis(4));
        assert!(app.poll_take_tail().is_some(), "still waiting for the input");
        feed_packet(&app);
        finish_tail(&mut app);
        let clips = app.engine.session().track(track).unwrap().clips().to_vec();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(clips.len(), 1, "the take is placed");
        assert_eq!((clips[0].start, clips[0].end()), (48_000, 96_000), "the take covers the punch");
    }

    /// An output device that answers late, while a punch is still in its tail, is taken up once the
    /// take is placed: taking it up closes the input that still delivers the end of the punch.
    #[test]
    fn a_late_output_waits_for_the_take_still_in_its_tail() {
        let (mut app, track, dir) = app_in_a_packet_tail("tail-late-output");
        let (answer, answered) = std::sync::mpsc::channel();
        app.player = Some(soundcraft_playback::Player::waiting_for_output(app.engine.session_arc(), answered));
        answer.send(true).unwrap();
        let came = (0..1_000).any(|_| {
            std::thread::sleep(std::time::Duration::from_millis(5));
            app.player.as_ref().is_some_and(|p| p.output_answered())
        });
        assert!(came, "the device did not answer");
        app.await_output();
        assert!(app.recorder.is_some() && app.player.as_ref().is_some_and(|p| p.silent), "the answer waits for the take");
        feed_packet(&app);
        finish_tail(&mut app);
        app.await_output();
        assert!(app.player.as_ref().is_some_and(|p| !p.silent), "the device is taken up after it");
        let clips = app.engine.session().track(track).unwrap().clips().to_vec();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!((clips[0].start, clips[0].end()), (48_000, 96_000), "the take covers the punch");
    }

    /// An input that delivers nothing more is waited for three of its callbacks past the tail's
    /// time, then the take is placed with what it holds; settling a tail waits no longer either.
    #[test]
    fn a_punch_tail_places_a_short_take_once_its_bound_has_passed() {
        let (mut app, track, dir) = app_in_a_packet_tail("tail-frames-bound");
        // The tail's time is 142 samples (about 3 ms); three 10 ms callbacks past it, 33 ms.
        app.advance_test_clock(std::time::Duration::from_millis(32));
        assert!(app.poll_take_tail().is_some(), "within three 10 ms callbacks of the tail's time");
        app.advance_test_clock(std::time::Duration::from_millis(1));
        assert!(app.poll_take_tail().is_none(), "placed once the bound has passed");
        let clips = app.engine.session().track(track).unwrap().clips().to_vec();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!((clips[0].start, clips[0].end()), (48_000, 95_858), "what the input delivered");

        let (mut app, track, dir) = app_in_a_packet_tail("tail-frames-settle");
        let since = std::time::Instant::now();
        app.settle_take_tail();
        assert!(app.take_tail.is_none() && since.elapsed() < std::time::Duration::from_secs(1), "settled within the bound");
        let clips = app.engine.session().track(track).unwrap().clips().to_vec();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(clips.len(), 1, "the take is placed");
    }

    /// A Stop before the punch-in waits for no input the output never played.
    #[test]
    fn a_punch_tail_waits_only_for_input_up_to_where_the_output_stopped() {
        let (mut app, _, dir) = app_in_a_packet_tail("tail-frames-early");
        app.take_tail = None;
        app.engine.transport.position = 30_000;
        app.punch = Some(Range::new(48_000, 96_000));
        app.ui.record_offset = 0;
        assert_eq!(app.punch_frames(), Some(0));
        app.engine.transport.position = 72_000;
        assert_eq!(app.punch_frames(), Some(24_000));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A take file of `frames` samples of silence, mono at 48 kHz, in a folder of its own.
    fn take_file(name: &str, frames: usize) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("soundcraft-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let take = dir.join("take.wav");
        let opts = craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav);
        let audio = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; frames]] };
        std::fs::write(&take, craft_audio::encode(&audio, &opts).unwrap()).unwrap();
        take
    }

    /// An app recording onto one mono track into `take`, from 0 (in passes of `pass` when loop
    /// recording), with the transport playing.
    fn recording_into(take: &std::path::Path, pass: Option<Samples>) -> (SoundApp, TrackId) {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
        let track = app.engine.session().tracks[0].id;
        app.run("mix.record_arm", json!({"value": true})).unwrap();
        app.record_start = 0;
        app.take_plan = Some(soundcraft_engine::io::Recording {
            start: 0,
            pass,
            punch: None,
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![soundcraft_engine::io::Take { track, path: take.to_path_buf(), channels: 1, bus: false, input_offset: 0 }],
            new_playlists: false,
            placed: Vec::new(),
        });
        app.start_play(0, None, pass.map(|len| Range::new(0, len)));
        app.engine.transport.recording = true;
        app.engine.transport.position = 120_000;
        (app, track)
    }

    /// Cmd+. on macOS, Ctrl+. elsewhere, pressed on the keyboard; then the frame's transport pass.
    fn press_cmd_period(app: &mut SoundApp, os: egui::os::OperatingSystem) {
        let ctx = egui::Context::default();
        ctx.set_os(os);
        let held = if os == egui::os::OperatingSystem::Mac {
            egui::Modifiers { mac_cmd: true, command: true, ..egui::Modifiers::NONE }
        } else {
            egui::Modifiers { ctrl: true, command: true, ..egui::Modifiers::NONE }
        };
        let key =
            |pressed| egui::Event::Key { key: egui::Key::Period, physical_key: Some(egui::Key::Period), pressed, repeat: false, modifiers: held };
        let events = vec![egui::Event::ModifiersChanged(held), key(true), key(false)];
        ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| crate::shortcuts::handle(app, ui.ctx())).textures_delta.clear();
        app.handle_transport(1.0 / 60.0);
    }

    const OSES: [egui::os::OperatingSystem; 2] = [egui::os::OperatingSystem::Mac, egui::os::OperatingSystem::Windows];

    /// Cmd+. (Ctrl+. on Windows) while recording discards the take: its audio
    /// leaves the disk, no clip reaches the playlist, and there is nothing to undo.
    #[test]
    fn cmd_period_while_recording_stops_and_discards_the_take() {
        for os in OSES {
            let take = take_file(&format!("cancel-take-{os:?}"), 96_000);
            let (mut app, track) = recording_into(&take, None);
            let history = app.engine.undo_history();
            press_cmd_period(&mut app, os);
            assert!(!app.engine.transport.recording && !app.is_playing(), "{os:?}: the transport stops");
            assert!(app.engine.session().track(track).unwrap().clips().is_empty(), "{os:?}: no clip is placed");
            assert!(!take.exists(), "{os:?}: the take's audio is removed from the disk");
            assert_eq!(app.engine.undo_history(), history, "{os:?}: the cancelled take leaves no undo step");
            assert!(app.take_plan.is_none(), "{os:?}: crash recovery has no take to bring back");
            let _ = std::fs::remove_dir_all(take.parent().unwrap());
        }
    }

    /// In Loop Record, Cmd+. cancels every take of the pass, so no
    /// playlist is added for them either.
    #[test]
    fn cmd_period_in_loop_record_discards_every_pass() {
        for os in OSES {
            // Two and a half passes of 48 000 recorded: stopped, two takes would be kept.
            let take = take_file(&format!("cancel-loop-{os:?}"), 120_000);
            let (mut app, track) = recording_into(&take, Some(48_000));
            let (playlists, history) = (app.engine.session().track(track).unwrap().playlists.len(), app.engine.undo_history());
            press_cmd_period(&mut app, os);
            let t = app.engine.session().track(track).unwrap();
            assert!(!app.engine.transport.recording && !app.is_playing(), "{os:?}");
            assert_eq!(t.playlists.len(), playlists, "{os:?}: no playlist for the cancelled takes");
            assert!(t.playlists.iter().all(|p| p.clips.is_empty()), "{os:?}: no take is kept");
            assert!(!take.exists(), "{os:?}");
            assert_eq!(app.engine.undo_history(), history, "{os:?}");
            let _ = std::fs::remove_dir_all(take.parent().unwrap());
        }
    }

    /// A punch cancelled inside its range leaves nothing behind for the next MIDI pass, which
    /// keeps all its notes.
    #[test]
    fn a_midi_pass_after_a_cancelled_punch_keeps_its_notes() {
        let mut kept = Vec::new();
        for cancelled in [false, true] {
            let mut app = midi_punch_pass();
            if cancelled {
                press_cmd_period(&mut app, egui::os::OperatingSystem::Mac);
            } else {
                app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
                app.run("track.new", json!({"name": "Keys", "kind": "instrument", "format": "mono"})).unwrap();
                app.run("mix.record_arm", json!({"value": true})).unwrap();
                app.midi_inputs = Some(soundcraft_playback::midi::MidiInputs::with_port_names(Vec::new(), vec!["Keys".to_string()]));
            }
            app.run("edit.select", json!({"start": 480_000, "end": 480_000})).unwrap();
            app.run("transport.locate", json!({"at": 480_000})).unwrap();
            app.handle_transport(1.0 / 60.0);
            app.run("transport.record", json!({})).unwrap();
            app.handle_transport(1.0 / 60.0);
            app.handle_transport(0.5);
            assert!(app.engine.transport.recording);
            play_note(&mut app, 484_800);
            app.run("transport.stop", json!({})).unwrap();
            app.handle_transport(1.0 / 60.0);
            kept.push((takes(&app), app.ui.status.clone()));
        }
        assert_eq!(kept[0].0.iter().map(|t| t.2).sum::<usize>(), 1, "{kept:?}");
        assert_eq!(kept[1].0, kept[0].0, "{kept:?}");
    }

    /// The transport has stopped itself but the input has not delivered the whole punch yet.
    /// Cancel Take is a no-op while stopped, even in this interval.
    #[test]
    fn cancel_take_after_stop_leaves_the_last_packet_to_finish_the_punch() {
        for end in [96_000, 96_120] {
            let (mut app, track, dir) = app_after_packets(&format!("stopped-cancel-{end}"), -142, 100);
            let path = app.take_plan.as_ref().unwrap().takes[0].path.clone();
            app.play_end = Some(end);
            app.sim = Some((end, app.play_end, None));
            app.handle_transport(0.0);
            assert!(!app.is_playing() && app.take_tail.is_some() && app.pass_ended);
            app.remote_request = true;
            let reply = app.run("transport.cancel_take", json!({})).unwrap();
            assert_eq!(reply["result"], "nothing", "{end}: {reply}");
            assert!(app.take_tail.is_some() && path.exists());
            feed_packet(&app);
            finish_tail(&mut app);
            let clips = app.engine.session().track(track).unwrap().clips();
            assert_eq!(clips.len(), 1);
            assert_eq!((clips[0].start, clips[0].end()), (48_000, 96_000));
            assert!(path.exists());
            drop(app);
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    /// Cancelling an audio punch whose input still owes its end leaves no tail to finish: the
    /// status goes on saying that the take was cancelled.
    #[test]
    fn a_cancelled_punch_has_no_tail() {
        for offset in [0, -4_800] {
            let take = take_file("cancel-punch", 72_000);
            let (mut app, track) = recording_into(&take, None);
            app.ui.record_offset = offset;
            app.punch = Some(Range::new(48_000, 96_000));
            app.take_plan.as_mut().unwrap().punch = app.punch;
            app.advance_test_clock(std::time::Duration::ZERO);
            press_cmd_period(&mut app, egui::os::OperatingSystem::Mac);
            let said = app.ui.status.clone();
            let tail = app.take_tail.is_some();
            app.advance_test_clock(std::time::Duration::from_secs(3));
            assert!(app.poll_take_tail().is_none());
            assert!(app.engine.session().track(track).unwrap().clips().is_empty());
            assert_eq!((app.ui.status.clone(), tail), (said, false), "{offset}");
            let _ = std::fs::remove_dir_all(take.parent().unwrap());
        }
    }

    /// Without a take under way Cmd+. is Stop.
    #[test]
    fn cmd_period_while_only_playing_stops() {
        for os in OSES {
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            app.start_play(48_000, None, None);
            press_cmd_period(&mut app, os);
            assert!(!app.is_playing(), "{os:?}");
        }
    }

    /// Canceling is not allowed in Destructive Record mode. The take goes on, and
    /// the status line says why.
    #[test]
    fn cmd_period_in_destructive_record_keeps_recording_and_says_why() {
        let take = take_file("cancel-destructive", 48_000);
        let (mut app, _) = recording_into(&take, None);
        app.run("options.destructive_record", json!({"value": true})).unwrap();
        press_cmd_period(&mut app, egui::os::OperatingSystem::Mac);
        assert!(app.engine.transport.recording && app.is_playing(), "the take goes on");
        assert!(take.exists());
        assert!(app.ui.status.contains("Destructive Record"), "{}", app.ui.status);
        let _ = std::fs::remove_dir_all(take.parent().unwrap());
    }

    /// The finished first file of a long take can be linked into the session while the take goes on.
    #[test]
    fn a_cancelled_take_leaves_a_file_the_session_links() {
        let take = take_file("cancel-linked", 48_000);
        let (mut app, _) = recording_into(&take, None);
        app.run("file.import_audio", json!({"path": take, "link": true})).unwrap();
        press_cmd_period(&mut app, egui::os::OperatingSystem::Mac);
        assert!(!app.engine.transport.recording);
        assert!(take.exists(), "a clip plays this file");
        let _ = std::fs::remove_dir_all(take.parent().unwrap());
    }

    /// While stopped Cmd+. changes nothing, also with Insertion Follows Playback on.
    #[test]
    fn cmd_period_while_stopped_keeps_the_selection() {
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, crate::Services::default());
        app.run("options.insertion_follows_playback", json!({"value": true})).unwrap();
        app.run("edit.select", json!({"tracks": ["Kick"], "start": 48_000, "end": 96_000})).unwrap();
        press_cmd_period(&mut app, egui::os::OperatingSystem::Mac);
        assert_eq!(app.engine.session().edit.selection, Range::new(48_000, 96_000));
    }

    /// A crash right after Cancel returns brings no take back on the next launch: recovery from what
    /// is on disk then, with nothing written since, places nothing.
    #[test]
    fn a_crash_right_after_cancel_brings_no_take_back() {
        let root = tempfile::tempdir().unwrap();
        // Where an unsaved session records, so recovery would place the take if its file were there.
        let name = soundcraft_engine::Engine::default().session().name.clone();
        let take = root.path().join(soundcraft_engine::io::sanitize_name(&name)).join("Audio Files/take.wav");
        std::fs::create_dir_all(take.parent().unwrap()).unwrap();
        // A file as the recorder writes it: its header, then mono float samples.
        let audio: Vec<u8> = (0..4_800).flat_map(|i| (i as f32 / 10_000.0).to_le_bytes()).collect();
        std::fs::write(&take, [soundcraft_engine::io::take_header(&take, 48_000, 1, 4_800).unwrap(), audio].concat()).unwrap();
        let (mut app, _) = recording_into(&take, None);
        app.autosave_dir = Some(root.path().to_path_buf());
        app.queue_autosave(root.path().to_path_buf());
        app.autosaver.as_ref().unwrap().flush().unwrap();
        press_cmd_period(&mut app, egui::os::OperatingSystem::Mac);
        assert!(!take.exists(), "{}", app.ui.status);
        // The crash: the autosave thread stops with nothing more handed to it.
        drop(app.autosaver.take());
        let left = soundcraft_engine::autosave::leftovers(root.path());
        assert!(!left.is_empty(), "the autosave is still there to recover from");
        assert!(left.iter().all(|l| !l.recording), "the plan went before the take's file did");
        for l in &left {
            let mut r = soundcraft_engine::Engine::default();
            soundcraft_engine::autosave::recover(&mut r, l).expect("the autosave Cancel left recovers");
            assert!(r.session().tracks.iter().all(|t| t.clips().is_empty()), "no take comes back");
        }
        assert!(!take.exists(), "recovery doesn't make the file again");
    }

    /// A cancelled take whose file couldn't be deleted is gone from the autosave by the time Cancel
    /// returns: a crash right after must not bring the take back on the next launch.
    #[cfg(unix)]
    #[test]
    fn a_cancel_that_leaves_a_file_takes_the_plan_out_of_the_autosave_at_once() {
        let take = take_file("cancel-autosave-left", 48_000);
        let dir = take.parent().unwrap().to_path_buf();
        // A folder with a file in it where the take is: removing it as a file fails for every user, root too.
        std::fs::remove_file(&take).unwrap();
        std::fs::create_dir(&take).unwrap();
        std::fs::write(take.join("held"), "x").unwrap();
        let root = tempfile::tempdir().unwrap();
        let (mut app, _) = recording_into(&take, None);
        app.autosave_dir = Some(root.path().to_path_buf());
        app.queue_autosave(root.path().to_path_buf());
        app.autosaver.as_ref().unwrap().flush().unwrap();
        let plans = || std::fs::read_dir(root.path()).unwrap().flatten().filter(|d| d.path().join("recording.json").is_file()).count();
        assert_eq!(plans(), 1, "the take is in the autosave while it records");
        press_cmd_period(&mut app, egui::os::OperatingSystem::Mac);
        assert!(take.exists() && app.ui.status.contains("take.wav"), "{}", app.ui.status);
        assert_eq!(plans(), 0, "no take plan is left in the autosave");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A control request is told what Cancel Take did: refused with the reason, cancelled, or that
    /// there was nothing to cancel.
    #[test]
    fn a_control_request_is_told_what_cancel_take_did() {
        let take = take_file("cancel-reply", 48_000);
        let (mut app, _) = recording_into(&take, None);
        app.remote_request = true;
        // The reply is English whatever the interface's language.
        app.ui.language = crate::localization::Language::French;
        app.run("options.destructive_record", json!({"value": true})).unwrap();
        let reply = app.run("transport.cancel_take", json!({})).unwrap();
        assert_eq!(reply["result"], "refused", "{reply}");
        assert_eq!(reply["reason"], "Cannot cancel the take while Destructive Record is on", "{reply}");
        assert!(app.engine.transport.recording && take.exists());
        app.run("options.destructive_record", json!({"value": false})).unwrap();
        // Behind another transport request the cancel waits for the frame, and the reply says so.
        app.run("transport.play", json!({})).unwrap();
        let reply = app.run("transport.cancel_take", json!({})).unwrap();
        assert_eq!(reply["result"], "queued", "{reply}");
        assert!(app.engine.transport.recording && take.exists(), "not carried out yet");
        app.handle_transport(1.0 / 60.0);
        assert!(!app.engine.transport.recording && !take.exists());
        std::fs::write(&take, b"RIFF").unwrap();
        let (mut app, _) = recording_into(&take, None);
        app.remote_request = true;
        app.ui.language = crate::localization::Language::French;
        let reply = app.run("transport.cancel_take", json!({})).unwrap();
        assert_eq!(reply["result"], "cancelled", "{reply}");
        assert_eq!(reply["status"], "Record take cancelled: nothing was kept", "{reply}");
        assert!(reply["problems"].is_null(), "every file went and the autosave was updated: {reply}");
        assert!(!app.engine.transport.recording && !take.exists());
        assert!(app.engine.transport_requests.is_empty(), "carried out, not left queued");
        let reply = app.run("transport.cancel_take", json!({})).unwrap();
        assert_eq!(reply["result"], "nothing", "{reply}");
        let _ = std::fs::remove_dir_all(take.parent().unwrap());
    }

    /// A take file that cannot be removed is reported, not passed over: the take is still not
    /// placed, and the status line names the file.
    #[cfg(unix)]
    #[test]
    fn a_cancelled_take_that_cannot_be_removed_is_reported() {
        let take = take_file("cancel-locked", 48_000);
        let dir = take.parent().unwrap().to_path_buf();
        // A folder with a file in it where the take is: removing it as a file fails for every user, root too.
        std::fs::remove_file(&take).unwrap();
        std::fs::create_dir(&take).unwrap();
        std::fs::write(take.join("held"), "x").unwrap();
        let (mut app, track) = recording_into(&take, None);
        press_cmd_period(&mut app, egui::os::OperatingSystem::Mac);
        assert!(app.engine.session().track(track).unwrap().clips().is_empty());
        assert!(take.exists(), "it could not be removed");
        assert!(app.ui.status.contains("take.wav"), "{}", app.ui.status);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The plan is off the disk when Cmd+. returns, not up to a second later: a crash right after it
    /// has no take to place.
    #[test]
    fn a_cancelled_take_is_off_the_autosave_when_the_key_returns() {
        let take = take_file("cancel-autosave", 48_000);
        let root = take.parent().unwrap().join("Autosave");
        let (mut app, _) = recording_into(&take, None);
        app.autosave_dir = Some(root.clone());
        assert!(app.engine.is_dirty(), "the new track is unsaved");
        app.queue_autosave(root.clone());
        app.autosaver.as_ref().unwrap().flush().unwrap();
        let plans = || std::fs::read_dir(&root).unwrap().flatten().filter(|d| d.path().join("recording.json").is_file()).count();
        assert_eq!(plans(), 1, "the autosave holds the plan while it records");
        press_cmd_period(&mut app, egui::os::OperatingSystem::Mac);
        assert_eq!(plans(), 0, "no plan is left for recovery");
        assert!(!take.exists());
        let _ = std::fs::remove_dir_all(take.parent().unwrap());
    }

    /// Loop Record plays the armed tracks' clips through the pre-roll, as a punch does: the
    /// player gets the loop as its punch range, so before the loop starts an armed track with a
    /// clip there is heard, not silenced (or replaced by its input).
    #[test]
    fn an_armed_track_plays_its_clip_through_the_loop_record_pre_roll() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
        let track = app.engine.session().tracks[0].id;
        // A quiet clip over the first four seconds, placed as an earlier take.
        let clip = std::env::temp_dir().join(format!("soundcraft-loop-pre-roll-clip-{}.wav", std::process::id()));
        let opts = craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav);
        let buf = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.001; 192_000]] };
        std::fs::write(&clip, craft_audio::encode(&buf, &opts).unwrap()).unwrap();
        app.take_plan = Some(soundcraft_engine::io::Recording {
            start: 0,
            pass: None,
            punch: None,
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![soundcraft_engine::io::Take { track, path: clip.clone(), channels: 1, bus: false, input_offset: 0 }],
            new_playlists: false,
            placed: Vec::new(),
        });
        app.engine.transport.recording = true;
        app.finish_recording(None);
        assert_eq!(app.engine.session().track(track).unwrap().clips().len(), 1, "the earlier take is placed");
        // Loop 3 s..4 s after 2 s of pre-roll, with the track armed and no input open.
        app.run("mix.record_arm", json!({"tracks": [track], "value": true})).unwrap();
        app.run("edit.select", json!({"start": 144_000, "end": 192_000})).unwrap();
        app.run("options.loop_record", json!({"value": true})).unwrap();
        app.run("options.pre_post_roll", json!({"value": true})).unwrap();
        app.engine.session_mut().edit.pre_roll = 96_000;
        app.player = Some(soundcraft_playback::Player::new(app.engine.session_arc()));
        app.begin_recording(Vec::new(), None);
        assert_eq!(app.punch, Some(Range { start: 144_000, end: 192_000 }));
        let player = app.player.as_ref().unwrap();
        let mut heard = 0.0f32;
        for _ in 0..50 {
            std::thread::sleep(std::time::Duration::from_millis(10));
            if player.position() >= 140_000 {
                break;
            }
            heard = heard.max(player.meters().tracks.get(&track).map_or(0.0, |m| m.peak[0]));
        }
        player.stop();
        let _ = std::fs::remove_file(&clip);
        assert!(heard > 0.000_1, "the armed track's clip is heard in the pre-roll (peak {heard})");
    }

    /// With the selections unlinked, Record covers the timeline selection, as a punch or in a loop, or goes on from its
    /// insertion point (#1925).
    #[test]
    fn an_unlinked_record_pass_covers_the_timeline_selection() {
        let range = Range::new(48_000, 96_000);
        for (timeline, loop_record, punch, played) in [
            (range, false, Some(range), (48_000, Some(96_000), None)),
            (range, true, Some(range), (48_000, None, Some(range))),
            (Range::point(48_000), false, None, (48_000, None, None)),
        ] {
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            let edit = &mut app.engine.session_mut().edit;
            (edit.selection, edit.timeline_selection, edit.link_timeline_edit) = (Range::new(12_000, 24_000), timeline, false);
            edit.loop_record = loop_record;
            app.begin_recording(Vec::new(), None);
            assert_eq!((app.record_start, app.punch, app.sim), (48_000, punch, Some(played)), "{timeline:?}, loop record: {loop_record}");
        }
    }

    /// Loop Record on the first track over 192 000 to 384 000, marked as the timeline selection, half a second in, with a note
    /// played at 200 000. The edit selection is not linked to it and covers 480 000 to 528 000.
    fn unlinked_loop_pass() -> SoundApp {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.run("track.new", json!({"name": "Keys", "kind": "instrument", "format": "mono"})).unwrap();
        app.run("mix.record_arm", json!({"value": true})).unwrap();
        let t = app.engine.session().tracks[0].id;
        app.run("midi.new_clip", json!({"track": t.0, "start": 720_000, "end": 768_000})).unwrap();
        app.midi_inputs = Some(soundcraft_playback::midi::MidiInputs::with_port_names(Vec::new(), vec!["Keys".to_string()]));
        app.run("options.loop_record", json!({"value": true})).unwrap();
        app.run("options.insertion_follows_playback", json!({"value": true})).unwrap();
        app.run("options.link_timeline_edit", json!({"value": false})).unwrap();
        app.run("edit.select", json!({"start": 192_000, "end": 384_000, "timeline": true})).unwrap();
        app.run("edit.select", json!({"tracks": [t.0], "start": 480_000, "end": 528_000, "exact": true})).unwrap();
        app.run("transport.record", json!({})).unwrap();
        app.handle_transport(1.0 / 60.0);
        app.handle_transport(0.5);
        assert!(app.engine.transport.recording && app.play_loop == Some(Range::new(192_000, 384_000)));
        play_note(&mut app, 200_000);
        app
    }

    /// Unlinked, the edit selection has no part in a record pass: moving it, by any of the ways that move the insertion, leaves
    /// the loop recording, and after Stop the timeline selection still follows playback.
    #[test]
    fn editing_elsewhere_during_an_unlinked_record_pass_leaves_the_pass_alone() {
        for how in ["selection", "tab", "next clip edge", "step input"] {
            let mut app = unlinked_loop_pass();
            let clip = app.engine.session().tracks[0].clips()[0].id;
            let before = app.engine.session().edit.selection;
            match how {
                "selection" => drop(app.run("edit.select", json!({"start": 576_000, "end": 624_000})).unwrap()),
                "tab" => drop(app.run("edit.tab", json!({})).unwrap()),
                "next clip edge" => crate::shortcuts::tab_clip(&mut app, false),
                _ => crate::panels::windows::step_input(&mut app, clip, 60),
            }
            assert_ne!(app.engine.session().edit.selection, before, "{how}: the edit selection moved");
            app.handle_transport(1.0 / 60.0);
            assert!(app.engine.transport.recording && app.play_loop.is_some(), "{how}: the loop goes on recording");
            assert_eq!(soundcraft_engine::playback_range(app.engine.session()), Range::new(192_000, 384_000), "{how}");
            app.handle_transport(0.5);
            let stopped = app.engine.transport.position;
            app.run("transport.stop", json!({})).unwrap();
            app.handle_transport(1.0 / 60.0);
            assert_eq!(app.position(), stopped, "{how}: the timeline selection follows playback");
            assert_eq!(takes(&app).iter().find(|t| t.0 == 192_000), Some(&(192_000, 384_000, 1)), "{how}: the whole loop take");
        }
    }

    /// Unlinked, a cancelled take leaves the timeline selection to follow playback, as after Stop: the pass moved no selection.
    #[test]
    fn a_cancelled_unlinked_record_pass_follows_playback_as_stop_does() {
        let mut app = unlinked_loop_pass();
        app.handle_transport(0.5);
        let stopped = app.engine.transport.position;
        app.run("transport.cancel_take", json!({})).unwrap();
        app.handle_transport(1.0 / 60.0);
        assert!(!app.engine.transport.recording && !app.is_playing());
        assert!(takes(&app).iter().all(|t| t.0 != 192_000), "the take is discarded");
        assert_eq!(app.position(), stopped, "the timeline selection follows playback");
    }

    /// Unlinked, the commands that move the transport do to a record pass what they do while linked: a locate ends it and plays
    /// on, Return to Zero ends it and stops, a marker recall lets it go on. The take is kept each time, where it was recorded,
    /// and the edit selection stays unless a marker moves it.
    #[test]
    fn a_jump_during_an_unlinked_record_pass_keeps_the_take_of_the_timeline_selection() {
        for cmd in ["transport.locate", "transport.rtz", "markers.recall"] {
            let mut app = unlinked_loop_pass();
            app.run("markers.add", json!({"at": 48_000, "number": 1})).unwrap();
            app.run(cmd, json!({"at": 624_000, "number": 1})).unwrap();
            app.handle_transport(1.0 / 60.0);
            let recall = cmd == "markers.recall";
            assert_eq!(app.engine.transport.recording, recall, "{cmd}");
            assert_eq!(app.is_playing(), cmd != "transport.rtz", "{cmd}");
            let edit = if recall { Range::point(48_000) } else { Range::new(480_000, 528_000) };
            assert_eq!(app.engine.session().edit.selection, edit, "{cmd}: the edit selection");
            if recall {
                app.run("transport.stop", json!({})).unwrap();
                app.handle_transport(1.0 / 60.0);
                assert_eq!(app.position(), 48_000, "the marker is where Play goes on after Stop");
            }
            assert_eq!(takes(&app).iter().find(|t| t.0 == 192_000), Some(&(192_000, 384_000, 1)), "{cmd}: the loop take");
        }
    }

    /// A move that ends a record pass and stops there puts the insertion point there too, with Insertion Follows Playback on,
    /// also when the range that was recorded holds the place: the next Record goes on from it.
    #[test]
    fn a_step_or_return_to_zero_that_ends_a_pass_takes_the_insertion_along() {
        for linked in [true, false] {
            for (cmd, start) in [("transport.rewind", 192_000), ("transport.fast_forward", 192_000), ("transport.rtz", 0)] {
                let mut app = unlinked_loop_pass();
                app.run("transport.stop", json!({})).unwrap();
                app.handle_transport(1.0 / 60.0);
                app.run("options.link_timeline_edit", json!({"value": linked})).unwrap();
                let range = Range::new(start, start + 192_000);
                app.run("edit.select", json!({"start": range.start, "end": range.end, "timeline": true})).unwrap();
                app.run("transport.record", json!({})).unwrap();
                app.handle_transport(1.0 / 60.0);
                app.handle_transport(2.0);
                let at = app.run(cmd, json!({"seconds": 1})).unwrap()["at"].as_i64().unwrap();
                assert!(range.contains(at), "{cmd}: the range holds {at}");
                app.handle_transport(1.0 / 60.0);
                assert!(!app.engine.transport.recording && !app.is_playing(), "{cmd}, linked: {linked}: the pass ends and stops");
                assert_eq!(soundcraft_engine::playback_range(app.engine.session()), Range::point(at), "{cmd}, linked: {linked}");
                if !linked {
                    assert_ne!(app.engine.session().edit.selection, Range::point(at), "{cmd}: the edit selection stays");
                }
            }
        }
    }

    /// Unlinked, a Record and a Return to Zero handled in the same frame: the pass starts at the timeline selection it was asked
    /// with, not at the edit selection and not at zero.
    #[test]
    fn a_record_queued_before_return_to_zero_starts_at_the_timeline_selection() {
        let mut app = unlinked_loop_pass();
        app.run("transport.stop", json!({})).unwrap();
        app.handle_transport(1.0 / 60.0);
        app.run("edit.select", json!({"start": 96_000, "end": 144_000, "timeline": true})).unwrap();
        app.run("transport.record", json!({})).unwrap();
        app.run("transport.rtz", json!({})).unwrap();
        app.handle_transport(1.0 / 60.0);
        assert_eq!(app.record_start, 96_000);
        assert!(!app.engine.transport.recording && !app.is_playing() && app.position() == 0, "then Return to Zero ends it");
    }

    /// With the selections unlinked and Insertion Follows Playback on, Stop moves the timeline selection too. Undo of a take
    /// goes back to the range it was recorded over, so Record covers that again. A range marked since the take stays.
    #[test]
    fn undo_of_an_unlinked_take_goes_back_to_the_range_that_was_recorded() {
        use soundcraft_playback::midi::{MidiInputs, RecordedMidi};
        // Each second of playback is 48 000 samples.
        let (range, other) = (Range::new(96_000, 384_000), Range::new(480_000, 960_000));
        let go = |app: &mut SoundApp, step: &str| {
            let mark = |r: Range| ("edit.select", json!({"start": r.start, "end": r.end, "timeline": true}));
            let (id, params) = match step {
                "range" => mark(range),
                "other range" => mark(other),
                "rename" => ("track.rename", json!({"track": "Keys", "name": "Piano"})),
                "play" => ("transport.play", json!({})),
                "stop" => ("transport.stop", json!({})),
                "undo" => ("edit.undo", json!({})),
                _ => ("transport.record", json!({})),
            };
            app.run(id, params).unwrap();
            app.handle_transport(0.0);
            if step == "take" {
                app.midi_take.push(RecordedMidi {
                    at: app.position() + 1_000,
                    port: 0,
                    status: 0x90,
                    data1: 60,
                    data2: 100,
                    arrived: 0,
                    echo: false,
                });
            }
            app.handle_transport(1.0);
        };
        for (steps, back) in [
            (&["take", "stop", "undo"][..], range),
            (&["take", "stop", "play", "stop", "undo"], range),
            (&["take", "stop", "rename", "play", "stop", "undo", "undo"], range),
            (&["take", "stop", "take", "stop", "undo"], Range::point(144_000)),
            (&["take", "stop", "take", "stop", "undo", "undo"], range),
            // Record pressed again ends the take, and playback goes on.
            (&["take", "record", "stop", "undo"], range),
            (&["take", "stop", "other range", "undo"], other),
            (&["take", "stop", "other range", "play", "stop", "undo"], Range::point(528_000)),
            // Nothing was played in this pass, so the step undone is the edit before it.
            (&["rename", "record", "stop", "undo"], Range::point(144_000)),
        ] {
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            app.run("track.new", json!({"name": "Keys", "kind": "instrument", "format": "mono"})).unwrap();
            app.run("mix.record_arm", json!({"value": true})).unwrap();
            app.midi_inputs = Some(MidiInputs::with_port_names(Vec::new(), vec!["Keys".into()]));
            app.run("options.insertion_follows_playback", json!({"value": true})).unwrap();
            app.run("options.link_timeline_edit", json!({"value": false})).unwrap();
            go(&mut app, "range");
            for step in steps {
                go(&mut app, step);
            }
            go(&mut app, "record");
            assert_eq!((app.record_start, app.punch), (back.start, (!back.is_empty()).then_some(back)), "{steps:?}");
        }
    }

    /// Such a pass has no undo step, so Undo takes back the edit before it and leaves the insertion point where Stop put it.
    #[test]
    fn undo_after_an_unlinked_pass_that_changed_nothing_leaves_the_insertion_point() {
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, crate::Services::default());
        app.run("options.insertion_follows_playback", json!({"value": true})).unwrap();
        app.run("options.link_timeline_edit", json!({"value": false})).unwrap();
        app.run("edit.select", json!({"start": 48_000, "end": 96_000, "timeline": true})).unwrap();
        let point = json!({"track": "Kick", "param": "volume", "at": 48_000, "value": -6.0});
        app.run("automation.set_point", point.clone()).unwrap();
        app.run("transport.play", json!({})).unwrap();
        app.handle_transport(0.5);
        app.write_in_pass("automation.set_point", &point);
        app.run("transport.stop", json!({})).unwrap();
        app.handle_transport(0.0);
        app.run("edit.undo", json!({})).unwrap();
        assert_eq!(soundcraft_engine::playback_range(app.engine.session()), Range::point(72_000));
    }

    /// A loop recording that placed its takes still says what went wrong on the way: a track whose
    /// take file could not be read, and a take that could not be written to disk (kept in memory
    /// until the session is saved). The count is one per pass, not per track or file.
    #[test]
    fn a_loop_recording_reports_a_failed_track_and_an_unwritten_take() {
        let dir = std::env::temp_dir().join(format!("soundcraft-loop-partial-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let audio_files = dir.join("Audio Files");
        std::fs::create_dir_all(&audio_files).unwrap();
        // Three passes on the first track; the second track's file is missing. `lock` runs while
        // the takes are placed.
        let finish = |name: &str, lock: &dyn Fn(bool)| {
            let take = audio_files.join(name);
            let opts = craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav);
            let three_passes = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; 3 * 4_800]] };
            std::fs::write(&take, craft_audio::encode(&three_passes, &opts).unwrap()).unwrap();
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            app.run("track.new", json!({"count": 2, "format": "mono"})).unwrap();
            let tracks: Vec<_> = app.engine.session().tracks.iter().map(|t| t.id).collect();
            app.record_start = 48_000;
            app.punch = Some(Range { start: 48_000, end: 52_800 });
            let takes = vec![
                soundcraft_engine::io::Take { track: tracks[0], path: take, channels: 1, bus: false, input_offset: 0 },
                soundcraft_engine::io::Take { track: tracks[1], path: audio_files.join("Gtr_01.wav"), channels: 1, bus: false, input_offset: 0 },
            ];
            app.plan_recording(takes, Some(4_800));
            app.engine.transport.recording = true;
            lock(true);
            app.finish_recording(None);
            lock(false);
            assert_eq!(app.engine.session().track(tracks[0]).unwrap().clips().len(), 1, "the first track's last take is placed");
            app.ui.status.clone()
        };
        let status = finish("Vox_01.wav", &|_| {});
        assert!(status.starts_with("Loop-recorded 3 take(s)"), "three passes, counted once: {status}");
        assert!(status.contains("could not be read") && status.contains("Gtr_01.wav"), "the failed track's file is named: {status}");
        assert!(!status.contains("kept in memory"), "{status}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let lock = |on: bool| {
                std::fs::set_permissions(&audio_files, std::fs::Permissions::from_mode(if on { 0o555 } else { 0o755 })).unwrap();
            };
            lock(true);
            // (a user who writes anywhere, such as root, can't be kept from writing the takes)
            let writes_anyway = std::fs::write(audio_files.join("probe"), b"").is_ok();
            lock(false);
            if !writes_anyway {
                let status = finish("Vox_02.wav", &lock);
                assert!(status.starts_with("Loop-recorded 3 take(s)"), "{status}");
                assert!(status.contains("kept in memory until the session is saved"), "the unwritten takes are reported: {status}");
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A loop pass that records audio and MIDI says how many takes and MIDI clips it placed.
    #[test]
    fn a_loop_pass_with_audio_and_midi_reports_both() {
        let dir = tempfile::tempdir().unwrap();
        let take = dir.path().join("Vox_01.wav");
        let opts = craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav);
        let one_pass = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; 200_000]] };
        std::fs::write(&take, craft_audio::encode(&one_pass, &opts).unwrap()).unwrap();
        let mut app = midi_loop_pass();
        // (the pass is under way, so the audio track and its take join the session and the plan here)
        let track = app.engine.session_mut().add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Mono, None);
        app.take_plan.as_mut().unwrap().takes.push(soundcraft_engine::io::Take { track, path: take, channels: 1, bus: false, input_offset: 0 });
        app.run("transport.stop", json!({})).unwrap();
        app.handle_transport(1.0 / 60.0);
        assert!(app.ui.status.starts_with("Loop-recorded 1 take(s) and 1 MIDI clip(s)"), "{}", app.ui.status);
    }

    /// A loop recording that placed no clip says why: a take file that could not be read is
    /// reported as a load failure, even when recording went past the middle of the first pass;
    /// only a take that was read and stopped before that middle is reported as discarded, as
    /// stopped before the loop start when it stopped in the pre-roll.
    #[test]
    fn a_loop_take_that_fails_to_load_is_not_reported_as_an_early_stop() {
        let dir = std::env::temp_dir().join(format!("soundcraft-loop-status-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let wav = |path: &std::path::Path, frames: usize| {
            let opts = craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav);
            let buf = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; frames]] };
            std::fs::write(path, craft_audio::encode(&buf, &opts).unwrap()).unwrap();
        };
        let finish = |path: std::path::PathBuf, stopped_at: i64| {
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
            let track = app.engine.session().tracks[0].id;
            let undo_before = app.engine.undo_label().map(str::to_string);
            // Loop 48 000..96 000 after one second of pre-roll.
            app.record_start = 0;
            app.take_plan = Some(soundcraft_engine::io::Recording {
                start: 0,
                pass: Some(48_000),
                punch: Some(Range { start: 48_000, end: 96_000 }),
                placement_offset: 0,
                record_offset: 0,
                rate: 48_000,
                takes: vec![soundcraft_engine::io::Take { track, path, channels: 1, bus: false, input_offset: 0 }],
                new_playlists: false,
                placed: Vec::new(),
            });
            app.engine.transport.recording = true;
            app.engine.transport.position = stopped_at;
            app.finish_recording(None);
            assert!(app.engine.session().track(track).unwrap().clips().is_empty(), "no clip is placed");
            assert_eq!(app.engine.undo_label().map(str::to_string), undo_before, "nothing to undo");
            app.ui.status.clone()
        };
        let discarded = "Loop take discarded: recording stopped before the middle of the first pass";
        let in_pre_roll = "Loop take discarded: recording stopped before the loop start";
        let not_loaded = "Loop take not placed: its recorded file could not be read";
        // Stopped halfway through the pre-roll: discarded, before the loop start.
        let pre_roll = dir.join("pre-roll.wav");
        wav(&pre_roll, 24_000);
        assert_eq!(finish(pre_roll, 24_000), in_pre_roll);
        // Stopped a quarter of the way into the first pass: discarded, before its middle.
        let early = dir.join("early.wav");
        wav(&early, 60_000);
        assert_eq!(finish(early, 60_000), discarded);
        // Stopped past the middle of the first pass, but the file is missing or is not audio.
        let status = finish(dir.join("missing.wav"), 80_000);
        assert!(status.starts_with(not_loaded), "{status}");
        assert!(status.contains("missing.wav"), "the error names the file: {status}");
        let garbage = dir.join("garbage.wav");
        std::fs::write(&garbage, vec![0x5a_u8; 4_096]).unwrap();
        let status = finish(garbage, 80_000);
        assert!(status.starts_with(not_loaded), "{status}");
        assert!(!status.contains("discarded"), "{status}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A cut-off loop pass that places one track's take while another's waits for recovery says
    /// how many takes it placed: a take for each pass.
    #[test]
    fn a_cut_off_loop_pass_that_placed_one_track_says_another_waits() {
        use soundcraft_engine::io::{Recording, Take};
        let dir = std::env::temp_dir().join(format!("soundcraft-cut-off-mixed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (media, root) = (dir.join("Stage"), dir.join("Autosave"));
        std::fs::create_dir_all(&media).unwrap();
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.autosave_dir = Some(root);
        app.run("media.configure", json!({"enabled": true, "folders": [media], "record_to": media})).unwrap();
        app.run("track.new", json!({"count": 2, "format": "mono"})).unwrap();
        let (a, b) = (app.engine.session().tracks[0].id, app.engine.session().tracks[1].id);
        let header = |take: &std::path::Path| soundcraft_engine::io::take_header(take, 48_000, 1, 1_000).unwrap();
        let (read, lost) = (dir.join("A_01.wav"), soundcraft_engine::io::take_into(&media, std::path::Path::new("B_01.wav")));
        for take in [&read, &lost] {
            std::fs::write(take, [header(take), vec![0; 4_000]].concat()).unwrap();
        }
        // Two passes of a 600-sample loop: one whole, one of 400 samples.
        app.record_start = 0;
        app.take_plan = Some(Recording {
            start: 0,
            pass: Some(600),
            punch: Some(Range { start: 0, end: 600 }),
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![
                Take { track: a, path: read, channels: 1, bus: false, input_offset: 0 },
                Take { track: b, path: lost.clone(), channels: 1, bus: false, input_offset: 0 },
            ],
            new_playlists: false,
            placed: Vec::new(),
        });
        app.start_play(0, None, None);
        app.engine.transport.recording = true;
        std::fs::rename(&lost, dir.join("aside.wav")).unwrap();
        app.stop_play_unasked();
        let status = app.ui.status.clone();
        let waiting = app.take_plan.as_ref().map(|p| p.takes.iter().map(|t| t.track).collect::<Vec<_>>());
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(waiting, Some(vec![b]), "the lost take waits");
        assert!(status.starts_with("Loop-recorded 2 take(s)"), "{status}");
    }

    /// Every two minutes the autosave writes a session with a take waiting to be placed, also when
    /// nothing else changed, so a failed write of its plan is tried again.
    #[test]
    fn the_periodic_autosave_writes_a_waiting_take_plan() {
        let dir = std::env::temp_dir().join(format!("soundcraft-periodic-plan-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let root = dir.join("Autosave");
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.autosave_dir = Some(root.clone());
        app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
        let track = app.engine.session().tracks[0].id;
        app.engine.mark_clean();
        app.take_plan = Some(soundcraft_engine::io::Recording {
            start: 0,
            pass: None,
            punch: None,
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![soundcraft_engine::io::Take { track, path: dir.join("Vox_01.wav"), channels: 1, bus: false, input_offset: 0 }],
            new_playlists: false,
            placed: Vec::new(),
        });
        app.last_autosave = std::time::Instant::now().checked_sub(std::time::Duration::from_secs(121));
        app.autosave();
        app.autosaver.as_ref().unwrap().flush().unwrap();
        let written: Vec<bool> =
            std::fs::read_dir(&root).into_iter().flatten().flatten().map(|d| d.path().join("recording.json").is_file()).collect();
        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(written, [true], "the plan is written");
    }

    /// The autosave after a Stop is written as the Stop ends: a crash right after it recovers what
    /// the Stop kept, not the plan of the pass by the rule for a take cut off.
    #[test]
    fn a_crash_right_after_a_stop_recovers_what_the_stop_kept() {
        let dir = std::env::temp_dir().join(format!("soundcraft-crash-after-stop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let root = dir.join("Autosave");
        std::fs::create_dir_all(&dir).unwrap();
        let take = dir.join("Vox_01.wav");
        let opts = craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav);
        // A 1,000-sample loop from 0, stopped 300 samples into the second round.
        let buf = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; 1_300]] };
        std::fs::write(&take, craft_audio::encode(&buf, &opts).unwrap()).unwrap();
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.autosave_dir = Some(root.clone());
        app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
        let track = app.engine.session().tracks[0].id;
        app.record_start = 0;
        app.take_plan = Some(soundcraft_engine::io::Recording {
            start: 0,
            pass: Some(1_000),
            punch: Some(Range { start: 0, end: 1_000 }),
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![soundcraft_engine::io::Take { track, path: take.clone(), channels: 1, bus: false, input_offset: 0 }],
            new_playlists: false,
            placed: Vec::new(),
        });
        app.engine.transport.recording = true;
        app.engine.transport.playing = true;
        app.engine.transport.position = 1_300;
        // The autosave of the pass, with its plan, is on the disk.
        app.autosave_changes();
        app.autosaver.as_ref().unwrap().flush().unwrap();
        app.stop_play();
        let lengths =
            |e: &soundcraft_engine::Engine| e.session().tracks[0].playlists.iter().flat_map(|p| p.clips.iter().map(|c| c.length)).collect::<Vec<_>>();
        assert_eq!(lengths(&app.engine), [1_000], "the Stop keeps the first pass only");
        // Crash: what is on the disk now is recovered (a copy, as the live folder is locked).
        let crashed = dir.join("Crashed");
        for folder in std::fs::read_dir(&root).unwrap().flatten() {
            let to = crashed.join(folder.file_name());
            std::fs::create_dir_all(&to).unwrap();
            for f in std::fs::read_dir(folder.path()).unwrap().flatten().filter(|f| f.path().is_file()) {
                std::fs::copy(f.path(), to.join(f.file_name())).unwrap();
            }
        }
        let left = soundcraft_engine::autosave::leftovers(&crashed);
        let mut r = soundcraft_engine::Engine::default();
        let recovered = left.first().map(|l| soundcraft_engine::autosave::recover(&mut r, l));
        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(matches!(recovered, Some(Ok(_))), "the session is recovered: {recovered:?} {left:?}");
        assert_eq!(lengths(&r), [1_000], "the short last pass the Stop discarded isn't recovered");
    }

    /// A loop take a stop nobody asked for ended after the loop start, which placed nothing (its
    /// track is gone), isn't reported as stopped in the pre-roll; one that ended in the pre-roll is.
    #[test]
    fn a_cut_off_loop_take_that_placed_nothing_says_where_it_stopped() {
        let dir = std::env::temp_dir().join(format!("soundcraft-loop-cut-off-status-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let status = |name: &str, frames: usize, track: Option<TrackId>, stopped_at: i64| {
            let path = dir.join(name);
            let opts = craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav);
            let buf = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; frames]] };
            std::fs::write(&path, craft_audio::encode(&buf, &opts).unwrap()).unwrap();
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
            let track = track.unwrap_or(app.engine.session().tracks[0].id);
            // Loop 48 000..96 000 after one second of pre-roll.
            app.record_start = 0;
            app.take_plan = Some(soundcraft_engine::io::Recording {
                start: 0,
                pass: Some(48_000),
                punch: Some(Range { start: 48_000, end: 96_000 }),
                placement_offset: 0,
                record_offset: 0,
                rate: 48_000,
                takes: vec![soundcraft_engine::io::Take { track, path, channels: 1, bus: false, input_offset: 0 }],
                new_playlists: false,
                placed: Vec::new(),
            });
            app.engine.transport.recording = true;
            app.engine.transport.playing = true;
            app.engine.transport.position = stopped_at;
            app.stop_play_unasked();
            assert!(app.engine.session().tracks.iter().all(|t| t.clips().is_empty()), "no clip is placed");
            app.ui.status.clone()
        };
        let in_pre_roll = "Loop take discarded: recording stopped before the loop start";
        assert_eq!(status("pre-roll.wav", 24_000, None, 24_000), in_pre_roll);
        let gone = status("gone.wav", 60_000, Some(TrackId(9_999)), 60_000);
        assert_eq!(gone, "Loop take not placed");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A loop pass that nobody stopped (the audio device went away, the disk failed, the session
    /// closes) early in its first pass keeps what it recorded: its clip, its file, and an undo
    /// step. A Stop the user asks for at the same place still discards it. Closing the session
    /// then has an unsaved change, so the app asks first.
    #[test]
    fn a_loop_take_cut_off_by_a_lost_device_is_kept() {
        let dir = std::env::temp_dir().join(format!("soundcraft-loop-device-lost-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // 40 % of the first pass of a 48 000-sample loop.
        let take = |name: &str| {
            let path = dir.join(name);
            let opts = craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav);
            let buf = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 19_200]] };
            std::fs::write(&path, craft_audio::encode(&buf, &opts).unwrap()).unwrap();
            path
        };
        let recording = |path: &std::path::Path| {
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
            let track = app.engine.session().tracks[0].id;
            app.engine.mark_clean();
            app.record_start = 48_000;
            app.take_plan = Some(soundcraft_engine::io::Recording {
                start: 48_000,
                pass: Some(48_000),
                punch: Some(Range { start: 48_000, end: 96_000 }),
                placement_offset: 0,
                record_offset: 0,
                rate: 48_000,
                takes: vec![soundcraft_engine::io::Take { track, path: path.to_path_buf(), channels: 1, bus: false, input_offset: 0 }],
                new_playlists: false,
                placed: Vec::new(),
            });
            app.engine.transport.recording = true;
            app.engine.transport.playing = true;
            app.engine.transport.position = 67_200;
            (app, track)
        };

        let lost = take("Vox_01.wav");
        let (mut app, track) = recording(&lost);
        app.stop_play_unasked();
        let clips: Vec<_> = app.engine.session().track(track).unwrap().clips().iter().map(|c| (c.start, c.length)).collect();
        assert!(lost.exists(), "the recorded audio is still on the disk (status: {})", app.ui.status);
        assert_eq!(clips, [(48_000, 19_200)], "the partial first pass is placed from the loop start");
        assert_eq!(app.engine.undo_label(), Some("Record"));
        assert!(app.last_take_kept, "the device-lost status may say the take is kept");

        let stopped = take("Vox_02.wav");
        let (mut app, track) = recording(&stopped);
        app.stop_play();
        assert!(app.engine.session().track(track).unwrap().clips().is_empty(), "a Stop still discards it");
        assert!(!app.last_take_kept);

        let closing = take("Vox_03.wav");
        let (mut app, track) = recording(&closing);
        // Closing the session ends the pass it is in, and nobody asked for that Stop.
        app.close_autosave();
        assert!(!app.engine.transport.recording);
        assert!(crate::dialogs::ask_to_save(&mut app, "session.close", &json!({})), "the kept take is an unsaved change");
        assert_eq!(app.engine.session().track(track).unwrap().clips().len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A punch take whose old header Stop can't bring up to date: the status names the file, which stays, and doesn't
    /// say that the track received no input. It names it as well when the take ended because its writer failed.
    #[test]
    fn a_punch_take_whose_header_stays_old_is_named_in_the_status() {
        let dir = std::env::temp_dir().join(format!("soundcraft-old-header-status-{}", std::process::id()));
        let stopped = |writer_failed: bool| {
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let path = dir.join("Vox_01.wav");
            // 1 s in a header that isn't quite the recorder's, 1.9 s in the file.
            let mut header = soundcraft_engine::io::take_header(&path, 48_000, 1, 48_000).unwrap();
            header[20] = 1;
            std::fs::write(&path, [header, vec![0; 4 * 91_200]].concat()).unwrap();
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
            let track = app.engine.session().tracks[0].id;
            app.take_plan = Some(soundcraft_engine::io::Recording {
                start: 0,
                pass: None,
                punch: Some(Range { start: 72_000, end: 120_000 }),
                placement_offset: 0,
                record_offset: 0,
                rate: 48_000,
                takes: vec![soundcraft_engine::io::Take { track, path: path.clone(), channels: 1, bus: false, input_offset: 0 }],
                new_playlists: false,
                placed: Vec::new(),
            });
            app.engine.transport.recording = true;
            app.engine.transport.position = 91_200;
            if writer_failed {
                app.input_failed(crate::app::Trouble::Bug("writing the take hit an internal error".into()));
            } else {
                app.finish_recording(None);
            }
            let there = path.exists();
            let _ = std::fs::remove_dir_all(&dir);
            assert!(there, "the file is kept");
            assert!(!app.engine.transport.recording);
            app.ui.status.clone()
        };
        let status = stopped(false);
        assert!(status.contains("Vox_01.wav") && !status.contains("received no input"), "{status}");
        let status = stopped(true);
        assert!(status.starts_with("Recording stopped: writing the take hit an internal error"), "{status}");
        assert!(status.contains("Vox_01.wav"), "{status}");
    }

    /// An audio input that goes away, still open from an earlier take, doesn't end a pass that
    /// records only MIDI. One that records audio ends there, as before.
    #[test]
    fn a_lost_audio_input_ends_only_a_pass_that_records_audio() {
        let lost = |audio: bool| {
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
            let track = app.engine.session().tracks[0].id;
            let take = soundcraft_engine::io::Take { track, path: "missing.wav".into(), channels: 1, bus: false, input_offset: 0 };
            app.take_plan = Some(soundcraft_engine::io::Recording {
                start: 0,
                pass: None,
                punch: None,
                placement_offset: 0,
                record_offset: 0,
                rate: 48_000,
                takes: if audio { vec![take] } else { Vec::new() },
                new_playlists: false,
                placed: Vec::new(),
            });
            app.engine.transport.recording = true;
            app.input_failed(crate::app::Trouble::Device("“USB mic” is unavailable".into()));
            assert!(app.ui.status.contains("“USB mic” is unavailable"), "{}", app.ui.status);
            (app.engine.transport.recording, app.ui.status.contains("Recording stopped"))
        };
        assert_eq!(lost(false), (true, false), "a MIDI pass goes on, and the status doesn't say it stopped");
        assert_eq!(lost(true), (false, true));
    }

    /// A stop the app makes on its own (the output device failed) says what Stop found wrong, once: also a failure the
    /// writer met that wasn't reported yet.
    #[test]
    fn an_automatic_stop_says_what_stop_found_once() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.stop_note = vec![("(a.wav: unreadable)".into(), "a.wav: unreadable".into()), ("(disk full)".into(), "disk full".into())];
        let status = app.with_stop_note("Recording stopped: the device is gone. The take is kept up to there.".into());
        assert_eq!(status, "Recording stopped: the device is gone. The take is kept up to there. (a.wav: unreadable) (disk full)");
        app.stop_note = vec![("(disk full)".into(), "disk full".into())];
        assert_eq!(app.with_stop_note("Recording stopped: disk full The take is kept.".into()), "Recording stopped: disk full The take is kept.");
    }

    /// A take as long as the engine plays from disk (2^23 samples) does so once Stop places it,
    /// and is read into memory when a punch-out places it while the transport runs on.
    #[test]
    fn a_long_take_streams_after_stop_but_not_after_a_punch_out() {
        let take = std::env::temp_dir().join(format!("soundcraft-long-take-{}.wav", std::process::id()));
        let opts = craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav);
        let long = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 1 << 23]] };
        std::fs::write(&take, craft_audio::encode(&long, &opts).unwrap()).unwrap();
        drop(long);
        for punch_out in [false, true] {
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
            let track = app.engine.session().tracks[0].id;
            app.record_start = 0;
            app.take_plan = Some(soundcraft_engine::io::Recording {
                start: 0,
                pass: None,
                punch: None,
                placement_offset: 0,
                record_offset: 0,
                rate: 48_000,
                takes: vec![soundcraft_engine::io::Take { track, path: take.clone(), channels: 1, bus: false, input_offset: 0 }],
                new_playlists: false,
                placed: Vec::new(),
            });
            app.start_play(0, None, None);
            app.engine.transport.recording = true;
            app.engine.transport_requests.push(if punch_out { TransportRequest::Record(Default::default()) } else { TransportRequest::Stop });
            app.handle_transport(1.0 / 60.0);
            assert_eq!(app.is_playing(), punch_out);
            let s = app.engine.session();
            let src = s.sources.last().expect("the take is placed");
            let streamed = soundcraft_mix::streamed(s.pool.get(src.id).unwrap()).is_some();
            assert_eq!(streamed, !punch_out, "punch-out: {punch_out}");
        }
        let _ = std::fs::remove_file(&take);
    }

    /// One loop pass on two tracks, one of which holds its take over an edit-locked clip: the other track's
    /// take counts, though only one clip was placed for two files.
    #[test]
    fn a_loop_pass_placed_on_one_of_two_tracks_counts_as_a_take() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.run("track.new", json!({"count": 2, "format": "mono"})).unwrap();
        let tracks: Vec<TrackId> = app.engine.session().tracks.iter().map(|t| t.id).collect();
        let dir = std::env::temp_dir().join(format!("soundcraft-loop-one-held-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let wav = |name: &str| {
            let path = dir.join(name);
            let buf = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; 48_000]] };
            std::fs::write(&path, craft_audio::encode(&buf, &craft_audio::EncodeOptions::default()).unwrap()).unwrap();
            path
        };
        soundcraft_engine::io::add_recording(&mut app.engine, 0, vec![(tracks[0], wav("Base.wav"))], None);
        let base = app.engine.session().tracks[0].clips()[0].id;
        app.run("clip.edit_lock", json!({"clips": [base.0]})).unwrap();
        let takes = tracks
            .iter()
            .zip(["A.wav", "B.wav"])
            .map(|(t, n)| soundcraft_engine::io::Take { track: *t, path: wav(n), channels: 1, bus: false, input_offset: 0 })
            .collect();
        app.take_plan = Some(soundcraft_engine::io::Recording {
            start: 0,
            pass: Some(48_000),
            punch: None,
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes,
            new_playlists: false,
            placed: Vec::new(),
        });
        app.engine.transport.recording = true;
        app.stop_play();
        assert!(app.ui.status.starts_with("Loop-recorded 1 take(s); 1 take(s) not placed"), "{}", app.ui.status);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A loop take as long as the engine plays from disk (2^23 samples) does so once Stop places
    /// it, from its own take file; the shorter last take of the same recording is read into memory.
    #[test]
    fn a_long_loop_take_streams_after_stop() {
        const PASS: usize = 1 << 23;
        let dir = std::env::temp_dir().join(format!("soundcraft-long-loop-take-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let take = dir.join("Audio Files/Take_01.wav");
        std::fs::create_dir_all(take.parent().unwrap()).unwrap();
        let opts = craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav);
        // One whole pass, and a last one stopped past its middle.
        let long = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; PASS + PASS * 3 / 4]] };
        std::fs::write(&take, craft_audio::encode(&long, &opts).unwrap()).unwrap();
        drop(long);
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
        let track = app.engine.session().tracks[0].id;
        let pass = PASS as Samples;
        app.record_start = 0;
        app.punch = Some(Range { start: 0, end: pass });
        app.plan_recording(vec![soundcraft_engine::io::Take { track, path: take.clone(), channels: 1, bus: false, input_offset: 0 }], Some(pass));
        app.start_play(0, None, None);
        app.engine.transport.recording = true;
        app.engine.transport_requests.push(TransportRequest::Stop);
        app.handle_transport(1.0 / 60.0);
        assert!(!app.is_playing());
        let s = app.engine.session();
        let takes: Vec<_> =
            s.sources.iter().map(|x| (x.name.as_str(), soundcraft_mix::streamed(s.pool.get(x.id).unwrap()).is_some(), x.frames)).collect();
        // (the recorded file, which the clip on the track is cut from, streams as well)
        let recorded = ("Take_01", true, (PASS + PASS * 3 / 4) as u64);
        assert_eq!(takes, [("Take_01-01", true, PASS as u64), ("Take_01-02", false, (PASS * 3 / 4) as u64), recorded]);
        assert!(s.sources.iter().all(|x| !x.unsaved && std::path::Path::new(&x.path).is_file()), "each plays from a file");
        let clips: Vec<_> = s.tracks[0].clips().iter().map(|c| (c.name.as_str(), c.start, c.end())).collect();
        assert_eq!(clips, [("Take_01-02", 0, pass * 3 / 4)], "the last take is on the track");
        assert!(app.ui.status.contains('2'), "two takes: {}", app.ui.status);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An audio and an instrument track armed at 1 s, a player running and one keyboard.
    fn app_with_a_keyboard() -> (SoundApp, soundcraft_model::TrackId) {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
        app.run("track.new", json!({"count": 1, "kind": "instrument"})).unwrap();
        let ids: Vec<_> = app.engine.session().tracks.iter().map(|t| t.id).collect();
        app.run("mix.record_arm", json!({"tracks": ids, "value": true})).unwrap();
        app.run("edit.select", json!({"start": 48_000, "end": 48_000})).unwrap();
        app.midi_inputs = Some(soundcraft_playback::midi::MidiInputs::with_port_names(Vec::new(), vec!["Keys".to_string()]));
        let player = soundcraft_playback::Player::new(app.engine.session_arc());
        app.attach_midi(&player);
        app.player = Some(player);
        (app, ids[1])
    }

    /// Enough for the audio engine to have taken in what a keyboard sent.
    fn let_the_engine_run() {
        std::thread::sleep(std::time::Duration::from_millis(150));
    }

    /// Opening the audio input and making the take files can take a while. What is played
    /// meanwhile is in the take, at its start; what was played before Record is not.
    #[test]
    fn a_key_pressed_while_the_audio_input_gets_ready_is_recorded() {
        let (mut app, track) = app_with_a_keyboard();
        let feed = std::sync::Arc::clone(app.midi_inputs.as_ref().unwrap().feed());
        feed.receive(0, &[0x90, 59, 100]);
        let_the_engine_run();
        app.arm_in_test = Some(Box::new(move || {
            feed.receive(0, &[0x90, 60, 100]);
            let_the_engine_run();
            feed.receive(0, &[0x80, 60, 0]);
            feed.receive(0, &[0x90, 62, 100]);
            let_the_engine_run();
            Ok(Vec::new())
        }));
        app.start_recording(None);
        let_the_engine_run();
        app.stop_play();
        let s = app.engine.session();
        let clips = s.track(track).unwrap().clips();
        assert_eq!(clips.len(), 1, "{}", app.ui.status);
        assert_eq!(clips[0].start, 48_000);
        let soundcraft_model::ClipContent::Midi { sequence, .. } = &clips[0].content else { panic!("a MIDI clip") };
        assert_eq!(sequence.notes.iter().map(|n| (n.pitch, n.start)).collect::<Vec<_>>(), [(60, 0), (62, 0)]);
    }

    /// With the selections unlinked, Record starts at the timeline selection: what is played while the audio input gets
    /// ready goes there too.
    #[test]
    fn a_key_pressed_before_an_unlinked_pass_starts_is_recorded_where_it_starts() {
        let (mut app, track) = app_with_a_keyboard();
        app.run("options.link_timeline_edit", json!({"value": false})).unwrap();
        app.engine.session_mut().edit.timeline_selection = Range::point(96_000);
        let feed = std::sync::Arc::clone(app.midi_inputs.as_ref().unwrap().feed());
        app.arm_in_test = Some(Box::new(move || {
            feed.receive(0, &[0x90, 60, 100]);
            let_the_engine_run();
            feed.receive(0, &[0x80, 60, 0]);
            Ok(Vec::new())
        }));
        app.start_recording(None);
        let_the_engine_run();
        app.stop_play();
        let clips = app.engine.session().track(track).unwrap().clips();
        assert_eq!(clips.iter().map(|c| c.start).collect::<Vec<_>>(), [96_000], "{}", app.ui.status);
        let soundcraft_model::ClipContent::Midi { sequence, .. } = &clips[0].content else { panic!("a MIDI clip") };
        assert_eq!(sequence.notes.iter().map(|n| (n.pitch, n.start)).collect::<Vec<_>>(), [(60, 0)]);
    }

    /// Reading the files that play where a pass starts can take long. What is played meanwhile is not
    /// in the take, or it would all sound at its start; a key pressed right after is.
    #[test]
    fn a_key_pressed_during_a_long_read_is_not_in_the_take() {
        let (mut app, track) = app_with_a_keyboard();
        let dir = tempfile::tempdir().unwrap();
        let long = dir.path().join("long.wav");
        let buf = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; 480_000]] };
        std::fs::write(&long, craft_audio::encode(&buf, &craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav)).unwrap()).unwrap();
        app.run("file.import_audio", json!({"path": long, "link": true})).unwrap();
        // Only the instrument track records.
        let ids: Vec<_> = app.engine.session().tracks.iter().map(|t| t.id).filter(|id| *id != track).collect();
        app.run("mix.record_arm", json!({"tracks": ids, "value": false})).unwrap();
        app.run("edit.select", json!({"start": 48_000, "end": 48_000})).unwrap();
        let feed = std::sync::Arc::clone(app.midi_inputs.as_ref().unwrap().feed());
        let (keys, window) = (std::sync::Arc::clone(&feed), std::thread::current().id());
        // Set once Record is pressed: opening the file reads it too.
        let pressed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let record = std::sync::Arc::clone(&pressed);
        let audio = soundcraft_mix::open_streamed_mono(
            &long,
            48_000,
            480_000,
            move |_, n| {
                if std::thread::current().id() != window {
                    return Err("only this thread reads".into());
                }
                if record.swap(false, std::sync::atomic::Ordering::Relaxed) {
                    keys.receive(0, &[0x90, 60, 100]);
                    keys.receive(0, &[0x80, 60, 0]);
                    keys.receive(0, &[0x90, 61, 100]);
                    std::thread::sleep(super::SHORT_READ * 2);
                }
                Ok(vec![0.0; n])
            },
            None,
        )
        .unwrap();
        let s = app.engine.session_mut();
        let source = s.sources[0].id;
        s.pool.insert(source, audio);
        pressed.store(true, std::sync::atomic::Ordering::Relaxed);
        app.start_recording(None);
        assert!(!pressed.load(std::sync::atomic::Ordering::Relaxed), "the file is read before playback starts");
        feed.receive(0, &[0x90, 62, 100]);
        let_the_engine_run();
        app.stop_play();
        let s = app.engine.session();
        let clips = s.track(track).unwrap().clips();
        assert_eq!(clips.len(), 1, "{}", app.ui.status);
        let soundcraft_model::ClipContent::Midi { sequence, .. } = &clips[0].content else { panic!("a MIDI clip") };
        assert_eq!(sequence.notes.iter().map(|n| n.pitch).collect::<Vec<_>>(), [62]);
    }

    /// Stop before the audio engine has started the transport: a key held meanwhile makes no
    /// clip, neither in a line nor over a selection or a loop.
    #[test]
    fn a_pass_stopped_before_the_transport_started_makes_no_clip() {
        for (end, looped) in [(48_000, false), (96_000, false), (96_000, true)] {
            let (mut app, track) = app_with_a_keyboard();
            app.run("edit.select", json!({"start": 48_000, "end": end})).unwrap();
            app.engine.session_mut().edit.loop_record = looped;
            let feed = std::sync::Arc::clone(app.midi_inputs.as_ref().unwrap().feed());
            let keys = std::sync::Arc::clone(&feed);
            // The audio engine runs on its own thread: it is held from the key on, so that it
            // reads the Play and the Stop together however long the UI takes between them.
            let hold = app.player.as_ref().unwrap().hold_callbacks_until_stop_for_tests();
            app.arm_in_test = Some(Box::new(move || {
                keys.receive(0, &[0x90, 60, 100]);
                let_the_engine_run();
                hold.store(true, std::sync::atomic::Ordering::Release);
                Ok(Vec::new())
            }));
            app.start_recording(None);
            app.stop_play();
            assert!(feed.stopped_before_it_ran(), "to {end}, looped: {looped}");
            assert!(app.engine.session().track(track).unwrap().clips().is_empty(), "to {end}, looped: {looped}");
        }
    }

    /// A punch that has played to its end, with the playhead sent back to the start in the moment
    /// before the app sees that it ended: the take is still there, also when all of it is one key
    /// held from the start.
    #[test]
    fn a_finished_punch_keeps_its_take_when_the_playhead_is_sent_back_to_its_start() {
        for held_from_start in [false, true] {
            let (mut app, track) = app_with_a_keyboard();
            app.run("edit.select", json!({"start": 48_000, "end": 60_000})).unwrap();
            let feed = std::sync::Arc::clone(app.midi_inputs.as_ref().unwrap().feed());
            let keys = std::sync::Arc::clone(&feed);
            app.arm_in_test = Some(Box::new(move || {
                if held_from_start {
                    keys.receive(0, &[0x90, 60, 100]);
                    let_the_engine_run();
                }
                Ok(Vec::new())
            }));
            app.start_recording(None);
            if !held_from_start {
                std::thread::sleep(std::time::Duration::from_millis(100));
                feed.receive(0, &[0x90, 60, 100]);
                std::thread::sleep(std::time::Duration::from_millis(50));
                feed.receive(0, &[0x80, 60, 0]);
            }
            // The audio engine starts and ends the punch on its own thread.
            let_the_engine_run();
            while app.player.as_ref().unwrap().is_playing() {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            // `locate_transport` looks whether the transport runs, reads the audio there from disk
            // and only then sends this.
            app.player.as_ref().unwrap().locate(48_000);
            std::thread::sleep(std::time::Duration::from_millis(30));
            app.stop_play();
            assert!(!app.engine.session().track(track).unwrap().clips().is_empty(), "held from the start: {held_from_start}");
        }
    }

    /// A Record that is refused because the input can't be opened records nothing.
    #[test]
    fn a_refused_record_leaves_no_midi_pass_behind() {
        let (mut app, _) = app_with_a_keyboard();
        let feed = std::sync::Arc::clone(app.midi_inputs.as_ref().unwrap().feed());
        app.arm_in_test = Some(Box::new(|| Err("no input".into())));
        app.start_recording(None);
        assert!(!app.engine.transport.recording);
        feed.receive(0, &[0x90, 60, 100]);
        let_the_engine_run();
        let mut taken = Vec::new();
        feed.take_recorded(&mut taken);
        assert!(taken.is_empty(), "{taken:?}");
    }

    /// A long take (2^23 samples) that Return to Zero, Rewind or Fast Forward ends plays from its
    /// file, as after Stop: the transport stops before the take is placed. One that a locate ends
    /// is read into memory, since the transport plays on. Each take is cut at the press.
    #[test]
    fn a_long_take_ended_by_a_stopping_locate_streams() {
        let take = std::env::temp_dir().join(format!("soundcraft-long-locate-take-{}.wav", std::process::id()));
        let opts = craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav);
        let long = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 1 << 23]] };
        std::fs::write(&take, craft_audio::encode(&long, &opts).unwrap()).unwrap();
        drop(long);
        for (request, stops) in [
            (TransportRequest::ReturnToZero, true),
            (TransportRequest::Step(48_000), true),
            (TransportRequest::Step(144_000), true),
            (TransportRequest::Locate(0), false),
        ] {
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
            let track = app.engine.session().tracks[0].id;
            app.record_start = 0;
            app.take_plan = Some(soundcraft_engine::io::Recording {
                start: 0,
                pass: None,
                punch: None,
                placement_offset: 0,
                record_offset: 0,
                rate: 48_000,
                takes: vec![soundcraft_engine::io::Take { track, path: take.clone(), channels: 1, bus: false, input_offset: 0 }],
                new_playlists: false,
                placed: Vec::new(),
            });
            app.start_play(0, None, None);
            app.engine.transport.recording = true;
            app.handle_transport(2.0);
            let pressed = app.engine.transport.position;
            app.engine.transport_requests.push(request.clone());
            app.handle_transport(0.0);
            assert_eq!(app.is_playing(), !stops, "{request:?}");
            let s = app.engine.session();
            let src = s.sources.last().expect("the take is placed");
            let streamed = soundcraft_mix::streamed(s.pool.get(src.id).unwrap()).is_some();
            assert_eq!(streamed, stops, "{request:?}");
            assert_eq!(src.frames, 1 << 23, "{request:?}: the whole file is the source");
            let clips: Vec<_> = s.tracks[0].clips().iter().map(|c| (c.start, c.end())).collect();
            assert_eq!(clips, [(0, pressed)], "{request:?}: cut at the press");
        }
        let _ = std::fs::remove_file(&take);
    }

    /// The tail is sized by the record offset at the punch-out, and the take is placed by that
    /// one: a more negative offset set during the tail would place the take earlier than the input
    /// it took in covers, and clip the end of the punch.
    #[test]
    fn a_record_offset_changed_during_the_tail_does_not_move_the_take() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
        let track = app.engine.session().tracks[0].id;
        let take = std::env::temp_dir().join(format!("soundcraft-tail-offset-take-{}.wav", std::process::id()));
        let opts = craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav);
        std::fs::write(
            &take,
            craft_audio::encode(&craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; 96_480]] }, &opts).unwrap(),
        )
        .unwrap();
        // -480 samples: a 10 ms tail, and the take placed 480 samples earlier.
        app.ui.record_offset = -480;
        app.record_start = 0;
        app.punch = Some(Range { start: 48_000, end: 96_000 });
        app.take_plan = Some(soundcraft_engine::io::Recording {
            start: 0,
            pass: None,
            punch: app.punch,
            placement_offset: 480,
            record_offset: 0,
            rate: 48_000,
            takes: vec![soundcraft_engine::io::Take { track, path: take.clone(), channels: 1, bus: false, input_offset: 0 }],
            new_playlists: false,
            placed: Vec::new(),
        });
        app.advance_test_clock(std::time::Duration::ZERO);
        app.start_play(0, None, None);
        app.engine.transport.recording = true;
        // Punched out at the end of the range.
        app.engine.transport.position = 96_000;
        app.stop_play();
        assert!(app.take_tail.is_some(), "the punch takes in its tail");
        app.ui.record_offset = -24_000;
        app.advance_test_clock(std::time::Duration::from_millis(10));
        assert_eq!(app.poll_take_tail(), None);
        let clips = app.engine.session().track(track).unwrap().clips().to_vec();
        assert_eq!(clips.len(), 1, "the take is placed");
        assert_eq!((clips[0].start, clips[0].end()), (48_000, 96_000), "the take covers the whole punch");
        let _ = std::fs::remove_file(&take);
    }

    /// A Record press while recording but not playing (a player that died mid-take, say)
    /// still stops everything, from where it was.
    #[test]
    fn a_record_press_while_recording_but_stopped_still_stops() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.start_play(96_000, None, None);
        app.engine.transport.playing = false;
        app.engine.transport.recording = true;
        app.engine.transport_requests.push(TransportRequest::Record(Default::default()));
        app.handle_transport(1.0 / 60.0);
        assert!(!app.engine.transport.recording);
        assert!(!app.is_playing());
        assert_eq!(app.engine.transport.position, 96_000, "the playhead stays where it stopped");
    }

    /// A Stop and a Record that reach the window in one frame while a pass runs (a control client
    /// sends both before the window handles either): the Stop ends the pass with the pass's choice
    /// over edit-locked clips, and the Record starts the next pass with its own.
    #[test]
    fn a_record_queued_behind_a_stop_starts_its_pass_with_its_own_choice() {
        use soundcraft_engine::io::OverEditLocked;
        use soundcraft_playback::midi::MidiInputs;
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.run("track.new", json!({"name": "Keys", "kind": "instrument", "format": "mono"})).unwrap();
        app.midi_inputs = Some(MidiInputs::with_port_names(Vec::new(), vec!["Keys".to_string()]));
        let track = app.engine.session().tracks[0].id;
        app.run("mix.record_arm", json!({"tracks": [track.0], "value": true})).unwrap();
        app.run("transport.record", json!({"over_edit_locked": "place"})).unwrap();
        app.handle_transport(1.0 / 6000.0);
        assert!(app.engine.transport.recording, "the first pass runs");
        app.run("transport.stop", json!({})).unwrap();
        let r = app.run("transport.record", json!({"over_edit_locked": "keep"})).unwrap();
        assert_eq!(r["over_edit_locked"], "keep", "the reply names the choice of the pass the call starts");
        assert_eq!(app.engine.over_edit_locked, OverEditLocked::Place, "the running pass keeps its choice until it ends");
        app.handle_transport(1.0 / 6000.0);
        assert!(app.engine.transport.recording, "the Record started the next pass");
        assert_eq!(app.engine.over_edit_locked, OverEditLocked::Keep, "the next pass has the Record's choice");
        let r = app.run("transport.record", json!({"over_edit_locked": "ask"})).unwrap();
        assert_eq!(r["over_edit_locked"], "keep", "a punch-out keeps the pass's choice");
        app.handle_transport(1.0 / 6000.0);
        assert!(!app.engine.transport.recording);
        assert_eq!(app.engine.over_edit_locked, OverEditLocked::Keep);
    }

    /// Record the edit selection `from..to` on the armed tracks with `params`, playing a short note
    /// at each of `notes`, and stop just after it.
    fn record_range(app: &mut SoundApp, params: serde_json::Value, from: Samples, to: Samples, notes: &[Samples]) {
        use soundcraft_playback::midi::RecordedMidi;
        app.run("edit.select", json!({"start": from, "end": to})).unwrap();
        app.run("transport.record", params).unwrap();
        app.handle_transport(1.0 / 6000.0);
        for &at in notes {
            app.midi_take.push(RecordedMidi { at, port: 0, status: 0x90, data1: 60, data2: 100, arrived: 0, echo: false });
            app.midi_take.push(RecordedMidi { at: at + 2_400, port: 0, status: 0x80, data1: 60, data2: 0, arrived: 0, echo: false });
        }
        let now = app.engine.transport.position;
        app.handle_transport((to + 8_000 - now) as f32 / 48_000.0);
        app.run("transport.stop", json!({})).unwrap();
        app.handle_transport(1.0 / 6000.0);
    }

    /// Each clip on the first track: (start, end, time-locked, edit-locked, its notes' session ticks).
    fn clips_and_notes(app: &SoundApp) -> Vec<(Samples, Samples, bool, bool, Vec<i64>)> {
        let s = app.engine.session();
        s.tracks[0]
            .clips()
            .iter()
            .map(|c| {
                let base = s.tempo.samples_to_ticks(c.start, s.sample_rate);
                let notes = match &c.content {
                    soundcraft_model::ClipContent::Midi { sequence } => sequence.notes.iter().map(|n| base + n.start).collect(),
                    _ => Vec::new(),
                };
                (c.start, c.end(), c.time_locked, c.edit_locked, notes)
            })
            .collect()
    }

    /// A take punched in over a locked MIDI clip (a note every second, 0–10 s; the punch 2–4 s) never lies
    /// on top of it. A time-locked clip is cut around the take, its pieces keeping the lock, and its notes in
    /// the punch are gone. Into an edit-locked clip the take is recorded directly, whatever the pass says
    /// about edit-locked clips: the clip keeps its place and its lock, its notes in the punch give way to
    /// the new one, nothing is held and no question opens.
    #[test]
    fn a_take_recorded_over_a_locked_clip_never_plays_on_top_of_it() {
        use soundcraft_playback::midi::MidiInputs;
        let (from, to, played) = (96_000, 192_000, 130_000);
        for (lock, over) in [
            ("clip.time_lock", json!({})),
            ("clip.edit_lock", json!({})),
            ("clip.edit_lock", json!({"over_edit_locked": "place"})),
            ("clip.edit_lock", json!({"over_edit_locked": "ask"})),
        ] {
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            app.run("track.new", json!({"name": "Keys", "kind": "instrument", "format": "mono"})).unwrap();
            app.midi_inputs = Some(MidiInputs::with_port_names(Vec::new(), vec!["Keys".to_string()]));
            let track = app.engine.session().tracks[0].id;
            app.run("mix.record_arm", json!({"tracks": [track.0], "value": true})).unwrap();
            let base: Vec<Samples> = (0..10).map(|k| 24_000 + 48_000 * k).collect();
            record_range(&mut app, json!({}), 0, 480_000, &base);
            let id = app.engine.session().tracks[0].clips()[0].id.0;
            app.run(lock, json!({"clips": [id]})).unwrap();
            let before = clips_and_notes(&app);
            record_range(&mut app, over.clone(), from, to, &[played]);
            let case = format!("{lock} {over}");
            let after = clips_and_notes(&app);
            let ticks = |at: Samples| app.engine.session().tempo.samples_to_ticks(at, app.engine.session().sample_rate);
            assert!(after.windows(2).all(|w| w[0].1 <= w[1].0), "{case}: clips overlap: {after:?}");
            let in_punch: Vec<i64> = after.iter().flat_map(|c| c.4.iter().copied()).filter(|t| (ticks(from)..ticks(to)).contains(t)).collect();
            assert_eq!(in_punch, vec![ticks(played)], "{case}: only the new note sounds in the punch: {after:?}");
            assert!(app.engine.locked_takes.held.is_empty(), "{case}: nothing is held");
            assert!(app.dialogs.open_name().is_none(), "{case}: no question");
            assert!(app.ui.status.starts_with("Recorded 1 clip(s)") && !app.ui.status.contains("not placed"), "{case}: {}", app.ui.status);
            if lock == "clip.edit_lock" {
                assert_eq!(after.len(), 1, "{case}: recorded into the clip: {after:?}");
                assert_eq!((after[0].0, after[0].1, after[0].2, after[0].3), (0, before[0].1, false, true), "{case}: the clip keeps place and lock");
                continue;
            }
            let pieces: Vec<_> = after.iter().filter(|c| c.1 <= from || c.0 >= to).collect();
            assert_eq!(pieces.iter().map(|c| (c.0, c.1)).collect::<Vec<_>>(), [(0, from), (to, before[0].1)], "{case}: {after:?}");
            assert!(pieces.iter().all(|c| (c.2, c.3) == (true, false)), "{case}: the pieces keep the lock: {after:?}");
            assert!(app.ui.status.contains("a locked clip was cut"), "{case}: {}", app.ui.status);
        }
    }

    /// A session playing with one record-enabled track of `kind` (`mono` audio or `midi`), and a
    /// MIDI keyboard connected.
    fn playing_with_armed(kind: &str) -> SoundApp {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        let new = if kind == "midi" { json!({"kind": "midi"}) } else { json!({"count": 1, "format": kind}) };
        app.run("track.new", new).unwrap();
        let track = app.engine.session().tracks[0].id;
        app.run("mix.record_arm", json!({"tracks": [track.0], "value": true})).unwrap();
        app.midi_inputs = Some(soundcraft_playback::midi::MidiInputs::with_port_names(Vec::new(), vec!["Keys".into()]));
        app.start_play(48_000, None, None);
        app
    }

    /// Normal, Loop and Destructive Record: Record during playback does not punch audio in. Audio
    /// punches on the fly only in QuickPunch, TrackPunch and DestructivePunch; in the other modes a
    /// punch is set up as a record range before recording. The status line says how to punch
    /// instead of the press doing nothing silently.
    #[test]
    fn record_while_playing_does_not_punch_audio_in_without_punch_recording() {
        for mode in [None, Some("options.loop_record"), Some("options.destructive_record")] {
            let mut app = playing_with_armed("mono");
            if let Some(id) = mode {
                app.run(id, json!({"value": true})).unwrap();
            }
            app.engine.transport_requests.push(TransportRequest::Record(Default::default()));
            app.handle_transport(1.0 / 60.0);
            assert!(!app.engine.transport.recording, "{mode:?}: no punch-in");
            assert!(app.take_plan.is_none(), "{mode:?}: nothing armed for a take");
            assert!(app.is_playing(), "{mode:?}: playback goes on");
            assert!(app.ui.status.contains("Punch Recording"), "{mode:?}: {}", app.ui.status);
            assert_eq!(app.ui.announcement, app.ui.status, "{mode:?}: screen readers hear it");
        }
    }

    /// In the punch modes, Options › Punch Recording (QuickPunch), TrackPunch and DestructivePunch,
    /// Record during playback punches in, as before: the press goes on to arm the input (here
    /// there is no input device, so that is what the status line reports, not the Punch Recording
    /// hint).
    #[test]
    fn record_while_playing_punches_audio_in_with_punch_recording() {
        for id in ["options.quickpunch", "options.trackpunch", "options.destructive_punch"] {
            let mut app = playing_with_armed("mono");
            app.run(id, json!({"value": true})).unwrap();
            app.engine.transport_requests.push(TransportRequest::Record(Default::default()));
            app.handle_transport(1.0 / 60.0);
            assert!(!app.ui.status.contains("Punch Recording"), "{id}: {}", app.ui.status);
            assert!(app.ui.status.contains("no audio input device"), "{id}: {}", app.ui.status);
        }
    }

    /// MIDI is punched on the fly in Normal Record mode too: a MIDI track punches in during
    /// playback with Punch Recording off.
    #[test]
    fn record_while_playing_punches_midi_in_without_punch_recording() {
        let mut app = playing_with_armed("midi");
        app.engine.transport_requests.push(TransportRequest::Record(Default::default()));
        app.handle_transport(1.0 / 60.0);
        assert!(app.engine.transport.recording, "{}", app.ui.status);
        assert!(app.is_playing());
        assert_eq!(app.record_start, 48_000, "the punch starts at the playhead");
    }

    /// Audio and MIDI tracks armed, Punch Recording off: the MIDI tracks punch in and the status
    /// line says the audio tracks did not, so the pass is never quietly MIDI-only.
    #[test]
    fn record_while_playing_punches_only_midi_in_and_says_so() {
        let mut app = playing_with_armed("midi");
        app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
        let audio = app.engine.session().tracks[1].id;
        app.run("mix.record_arm", json!({"tracks": [audio.0], "value": true})).unwrap();
        app.engine.transport_requests.push(TransportRequest::Record(Default::default()));
        app.handle_transport(1.0 / 60.0);
        assert!(app.engine.transport.recording);
        assert!(app.take_plan.as_ref().is_some_and(|p| p.takes.is_empty()), "no audio take is armed");
        assert!(app.ui.status.contains("only the MIDI tracks"), "{}", app.ui.status);
        assert_eq!(app.ui.announcement, app.ui.status, "screen readers hear it");
    }

    /// A track that would record its own output is named when the pass is MIDI-only too: the
    /// MIDI-only message comes beside the warning and does not replace it.
    #[test]
    fn the_midi_only_message_keeps_the_warning_about_a_track_that_cannot_be_recorded() {
        let mut app = playing_with_armed("midi");
        let mut armed_audio = |name: &str, looped: bool| {
            let id = app.run("track.new", json!({"name": name, "format": "mono"})).unwrap()["tracks"][0].clone();
            if looped {
                app.run("track.input", json!({"tracks": [id], "input": "Mix", "create_bus": true})).unwrap();
                app.run("track.output", json!({"tracks": [id], "output": "Mix"})).unwrap();
            }
            app.run("mix.record_arm", json!({"tracks": [id], "value": true})).unwrap();
        };
        armed_audio("Own", true);
        armed_audio("Plain", false);
        app.engine.transport_requests.push(TransportRequest::Record(Default::default()));
        app.handle_transport(1.0 / 60.0);
        assert!(app.engine.transport.recording, "{}", app.ui.status);
        assert!(app.take_plan.as_ref().is_some_and(|p| p.takes.is_empty()), "no audio take is armed");
        assert!(app.ui.status.contains("“Own” can't record “Mix”"), "{}", app.ui.status);
        assert!(app.ui.status.contains("only the MIDI tracks"), "{}", app.ui.status);
        assert_eq!(app.ui.announcement, app.ui.status, "screen readers hear both");
    }

    /// Record Safe takes the track out of record at once, but an audio take under way is placed whole.
    #[test]
    fn an_audio_take_is_placed_whole_when_its_track_goes_into_record_safe_midway() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
        let track = app.engine.session().tracks[0].id;
        app.run("mix.record_arm", json!({"tracks": [track], "value": true})).unwrap();
        // What the recorder has written by the Stop.
        let heard: Vec<f32> = (0..48_000u16).map(|n| f32::from(n) / 96_000.0).collect();
        let take = std::env::temp_dir().join(format!("soundcraft-record-safe-take-{}.wav", std::process::id()));
        let opts = craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(craft_audio::BitDepth::Float32);
        let audio = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![heard.clone()] };
        std::fs::write(&take, craft_audio::encode(&audio, &opts).unwrap()).unwrap();
        app.record_start = 0;
        app.take_plan = Some(soundcraft_engine::io::Recording {
            start: 0,
            pass: None,
            punch: None,
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![soundcraft_engine::io::Take { track, path: take.clone(), channels: 1, bus: false, input_offset: 0 }],
            new_playlists: false,
            placed: Vec::new(),
        });
        app.start_play(0, None, None);
        app.engine.transport.recording = true;
        app.engine.transport.position = 24_000;
        app.run("mix.record_safe", json!({"track": track})).unwrap();
        app.handle_transport(1.0 / 60.0);
        assert!(app.engine.transport.recording, "the pass goes on");
        assert!(app.take_plan.as_ref().is_some_and(|plan| plan.takes.iter().any(|t| t.track == track)), "its take is still being recorded");
        app.engine.transport.position = 48_000;
        app.stop_play();

        let s = app.engine.session();
        assert!(!s.track(track).unwrap().mixer.record_arm);
        let clips = s.track(track).unwrap().clips();
        assert_eq!(clips.iter().map(|c| (c.start, c.length)).collect::<Vec<_>>(), [(0, 48_000)], "{}", app.ui.status);
        let placed = soundcraft_mix::whole(s.pool.get(s.sources[0].id).unwrap()).unwrap();
        assert!(placed.buffer.channels[0] == heard, "every sample is there");
        let _ = std::fs::remove_file(&take);
    }

    /// A Stop in the pre-roll, before the punch range, keeps nothing: no clip, no take file left
    /// on disk, and the status says it stopped before the punch-in rather than blaming the input.
    #[test]
    fn a_stop_in_the_pre_roll_leaves_no_take_file() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
        let track = app.engine.session().tracks[0].id;
        // What the recorder wrote from the start of the pre-roll up to the Stop.
        let take = std::env::temp_dir().join(format!("soundcraft-pre-roll-stop-take-{}.wav", std::process::id()));
        let opts = craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav);
        std::fs::write(
            &take,
            craft_audio::encode(&craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.1; 48_000]] }, &opts).unwrap(),
        )
        .unwrap();
        app.record_start = 0;
        app.punch = Some(Range { start: 96_000, end: 144_000 });
        app.take_plan = Some(soundcraft_engine::io::Recording {
            start: 0,
            pass: None,
            punch: app.punch,
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![soundcraft_engine::io::Take { track, path: take.clone(), channels: 1, bus: false, input_offset: 0 }],
            new_playlists: false,
            placed: Vec::new(),
        });
        app.start_play(0, None, None);
        app.engine.transport.recording = true;
        app.engine.transport.position = 48_000;
        app.stop_play();
        let exists = take.exists();
        let _ = std::fs::remove_file(&take);
        assert!(app.engine.session().track(track).unwrap().clips().is_empty(), "nothing is placed");
        assert!(!exists, "the unused take file is removed");
        assert!(app.ui.status.contains("punch-in"), "the status names the punch-in: {}", app.ui.status);
    }

    /// A take the record offset moves wholly before the record start places nothing, and the
    /// status says why rather than blaming the input; the take file is kept.
    #[test]
    fn a_take_the_offset_moves_before_the_record_start_is_reported() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
        let track = app.engine.session().tracks[0].id;
        let take = std::env::temp_dir().join(format!("soundcraft-before-start-take-{}.wav", std::process::id()));
        let opts = craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav);
        std::fs::write(
            &take,
            craft_audio::encode(&craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.1; 48_000]] }, &opts).unwrap(),
        )
        .unwrap();
        // One second of take, placed two seconds earlier.
        app.ui.record_offset = -96_000;
        app.record_start = 0;
        app.take_plan = Some(soundcraft_engine::io::Recording {
            start: 0,
            pass: None,
            punch: None,
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![soundcraft_engine::io::Take { track, path: take.clone(), channels: 1, bus: false, input_offset: 0 }],
            new_playlists: false,
            placed: Vec::new(),
        });
        app.start_play(0, None, None);
        app.engine.transport.recording = true;
        app.engine.transport.position = 48_000;
        app.stop_play();
        let exists = take.exists();
        let _ = std::fs::remove_file(&take);
        assert!(app.engine.session().track(track).unwrap().clips().is_empty(), "nothing is placed");
        assert!(exists, "the take file stays: the offset may be mistyped, and Undo can't bring a deleted file back");
        let status = &app.ui.status;
        assert!(
            status.contains("record offset") && status.contains(&take.display().to_string()),
            "the status names the offset and the file: {status}"
        );
    }

    /// A loop pass that a note starts records its bus takes from the loop start, with silence
    /// until the playhead got there, as its input takes; a pass in a line, or one that Play or
    /// Record starts, records them from where its Play starts.
    #[test]
    fn a_loop_pass_that_a_note_starts_records_its_busses_from_the_loop_start() {
        let mut app = armed_track("audio");
        let sel = Range { start: 96_000, end: 192_000 };
        app.engine.session_mut().edit.selection = sel;
        app.engine.session_mut().edit.timeline_selection = sel;
        for (looped, note, start) in [(true, true, Some(96_000)), (false, true, None), (true, false, None)] {
            app.engine.session_mut().edit.loop_record = looped;
            app.note_start = note.then_some(0);
            assert_eq!(app.bus_start(None), start, "loop {looped}, note {note}");
        }
        app.note_start = None;
    }

    /// While the output is gone, neither the Record button nor the record-now keys start anything,
    /// for an audio pass or a MIDI one: they say what is missing.
    #[test]
    fn record_ready_and_record_now_are_refused_while_a_needed_device_is_gone() {
        for kind in ["audio", "instrument"] {
            let mut app = armed_track(kind);
            app.player = Some(soundcraft_playback::Player::lost_for_tests(app.engine.session_arc(), "Model 12", false));
            for cmd in ["transport.record_ready", "transport.record"] {
                app.run(cmd, json!({})).unwrap();
                app.handle_transport(1.0 / 60.0);
                let case = format!("{kind}, {cmd}: {}", app.ui.status);
                assert!(!app.record_ready() && !app.engine.transport.recording && !app.is_playing(), "{case}");
                assert!(app.ui.status.starts_with("Cannot record: “Model 12” is not running."), "{case}");
            }
        }
    }

    /// Stop in Record Ready with a Cue in its batch (`stop_before` cues the selection when a Stop
    /// plays) leaves nothing cued: the next playback's Stop follows the playback with Insertion
    /// Follows Playback on.
    #[test]
    fn stop_in_record_ready_leaves_no_cued_selection_for_the_next_stop() {
        let mut app = in_record_ready("audio");
        app.engine.session_mut().edit.insertion_follows_playback = true;
        let at = 96_000;
        app.engine.session_mut().edit.selection = Range::point(at);
        app.engine.transport_requests.extend([TransportRequest::Stop, TransportRequest::Cue(at)]);
        app.handle_transport(1.0 / 60.0);
        assert!(!app.record_ready());
        assert!(!app.selection_cued);
    }

    /// Record from where the transport is now to `stop` with the instrument track armed (a MIDI
    /// pass, as without an audio device), with `take` handed to the plan as the audio track's
    /// take file and `notes` (note-ons, each released 2 400 samples later) played on the MIDI input.
    fn record_pass(app: &mut SoundApp, audio: TrackId, take: &std::path::Path, notes: &[Samples], stop: Samples) {
        app.run("transport.record", json!({})).unwrap();
        app.handle_transport(0.0);
        assert!(app.engine.transport.recording);
        if let Some(plan) = &mut app.take_plan {
            plan.rate = 48_000;
            plan.takes.push(soundcraft_engine::io::Take { track: audio, path: take.to_path_buf(), channels: 1, bus: false, input_offset: 0 });
        }
        for &at in notes {
            play_note(app, at);
        }
        let now = app.engine.transport.position;
        app.handle_transport((stop - now) as f32 / 48_000.0);
        app.run("transport.stop", json!({})).unwrap();
        app.handle_transport(0.0);
    }

    /// A take file of `frames` samples, as the recorder writes it, in a folder of its own.
    fn recorded_take(name: &str, frames: usize) -> std::path::PathBuf {
        let take = std::env::temp_dir().join(format!("soundcraft-{name}-{}", std::process::id())).join("take.wav");
        let _ = std::fs::remove_dir_all(take.parent().unwrap());
        write_wav(&take, frames);
        take
    }

    /// A track's clips as (start, end), with the note starts in samples for a MIDI clip (120 bpm
    /// at 48 kHz: 25 samples a tick).
    fn clips_of(app: &SoundApp, t: TrackId) -> Vec<(Samples, Samples, Vec<Samples>)> {
        let s = app.engine.session();
        let notes = |c: &soundcraft_model::Clip| match &c.content {
            soundcraft_model::ClipContent::Midi { sequence } => sequence.notes.iter().map(|n| c.range().start + n.start * 25).collect(),
            _ => Vec::new(),
        };
        s.track(t).unwrap().clips().iter().map(|c| (c.range().start, c.range().end, notes(c))).collect()
    }

    /// A mono audio track and an armed instrument track with MIDI input, Pre/Post-Roll on with a
    /// pre-roll of 1 s, and an insertion point at `insertion`.
    fn app_with_pre_roll(insertion: Samples) -> (SoundApp, TrackId, TrackId) {
        use soundcraft_playback::midi::MidiInputs;
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.run("track.new", json!({"name": "Mic", "format": "mono"})).unwrap();
        app.run("track.new", json!({"name": "Keys", "kind": "instrument", "format": "mono"})).unwrap();
        let (mic, keys) = (app.engine.session().tracks[0].id, app.engine.session().tracks[1].id);
        app.run("mix.record_arm", json!({"tracks": [keys.0], "value": true})).unwrap();
        app.midi_inputs = Some(MidiInputs::with_port_names(Vec::new(), vec!["Keys".to_string()]));
        app.run("options.pre_post_roll", json!({"value": true})).unwrap();
        app.engine.session_mut().edit.pre_roll = 48_000;
        app.run("edit.select", json!({"start": insertion, "end": insertion})).unwrap();
        (app, mic, keys)
    }

    /// With Pre/Post-Roll on and only an insertion point, the transport starts one pre-roll
    /// early but recording starts at the insertion point: the audio and MIDI takes begin there,
    /// what was before it stays, and MIDI played during the pre-roll is not recorded. The take
    /// file holds the whole pass, so the clip plays it from one pre-roll in.
    #[test]
    fn recording_from_an_insertion_point_leaves_the_pre_roll_alone() {
        let (insertion, stop) = (144_000, 220_000);
        let (mut app, mic, keys) = app_with_pre_roll(0);
        app.run("options.pre_post_roll", json!({"value": false})).unwrap();
        // The existing material: 0..10 s, a note every second.
        let base = recorded_take("preroll-base", 480_000);
        record_pass(&mut app, mic, &base, &(0..10).map(|k| 24_000 + 48_000 * k).collect::<Vec<_>>(), 480_000);
        let before = (clips_of(&app, mic), clips_of(&app, keys));
        assert_eq!((before.0.len(), before.1.len()), (1, 1));
        // Pre-roll 1 s; insertion at 3 s; a note in the pre-roll and one after the insertion.
        app.run("options.pre_post_roll", json!({"value": true})).unwrap();
        app.run("edit.select", json!({"start": insertion, "end": insertion})).unwrap();
        let take = recorded_take("preroll-take", usize::try_from(stop - (insertion - 48_000)).unwrap());
        record_pass(&mut app, mic, &take, &[110_000, 170_000], stop);
        for (what, track, old) in [("audio", mic, &before.0), ("MIDI", keys, &before.1)] {
            let after = clips_of(&app, track);
            let new = after.iter().find(|c| c.0 >= insertion && c.1 <= stop).unwrap_or_else(|| panic!("{what}: a new clip: {after:?}"));
            assert_eq!(new.0, insertion, "{what}: the take starts at the insertion point: {after:?}");
            // (the transport's step to the stop rounds to a sample)
            assert!(new.1.abs_diff(stop) <= 1, "{what}: and runs to the stop: {after:?}");
            let kept = after.iter().find(|c| c.0 == 0).unwrap();
            assert_eq!(kept.1, insertion, "{what}: the material before the insertion point stays: {after:?}");
            assert!(old[0].2.iter().filter(|n| **n < insertion).all(|n| kept.2.contains(n)), "{what}: its notes too: {after:?}");
        }
        let content = app.engine.session().track(mic).unwrap().clips().iter().find(|c| c.range().start == insertion).map(|c| c.content.clone());
        assert!(
            matches!(content, Some(soundcraft_model::ClipContent::Audio { offset: 48_000, .. })),
            "the clip plays the file from the insertion point, one pre-roll in: {content:?}"
        );
        let notes = &clips_of(&app, keys).into_iter().find(|c| c.0 == insertion).unwrap().2;
        assert_eq!(notes, &[170_000], "only the note played after the insertion point is recorded");
        let _ = std::fs::remove_dir_all(base.parent().unwrap());
        let _ = std::fs::remove_dir_all(take.parent().unwrap());
    }

    /// Where a pass from stop plays and what it punches: an insertion point with pre-roll is a
    /// punch from the insertion point with no end and no end of playback; without room for a
    /// pre-roll (at 0) or without pre-roll there is no punch, as before. A selection, and a loop
    /// with pre-roll, keep their own range, and the loop still starts one pre-roll early.
    #[test]
    fn a_pass_from_an_insertion_point_with_pre_roll_punches_in_there() {
        let (mut app, ..) = app_with_pre_roll(144_000);
        app.engine.session_mut().edit.post_roll = 24_000;
        let pass = |app: &mut SoundApp, start: Samples, end: Samples| {
            app.run("edit.select", json!({"start": start, "end": end})).unwrap();
            let p = app.pass_from_stop(None);
            (p.from, p.end, p.looped, p.punch)
        };
        assert_eq!(pass(&mut app, 144_000, 144_000), (96_000, None, None, Some(Range::new(144_000, Samples::MAX))), "insertion point");
        assert_eq!(pass(&mut app, 20_000, 20_000), (0, None, None, Some(Range::new(20_000, Samples::MAX))), "a pre-roll cut short at 0");
        assert_eq!(pass(&mut app, 0, 0), (0, None, None, None), "at 0 there is no pre-roll");
        let sel = Range::new(144_000, 240_000);
        assert_eq!(pass(&mut app, 144_000, 240_000), (96_000, Some(264_000), None, Some(sel)), "a selection");
        app.run("options.loop_record", json!({"value": true})).unwrap();
        assert_eq!(pass(&mut app, 144_000, 240_000), (96_000, None, Some(sel), Some(sel)), "a loop");
        assert_eq!(pass(&mut app, 144_000, 144_000).3, Some(Range::new(144_000, Samples::MAX)), "loop record from an insertion point");
        app.run("options.loop_record", json!({"value": false})).unwrap();
        app.run("options.pre_post_roll", json!({"value": false})).unwrap();
        assert_eq!(pass(&mut app, 144_000, 144_000), (144_000, None, None, None), "no pre-roll, no punch");
    }

    /// Stopped inside the pre-roll before the insertion point: nothing is recorded and no take
    /// file is left. The audio input started a buffer before playback did, so the take file holds
    /// 1 024 frames more than was played; they place nothing and the file goes.
    #[test]
    fn stopping_in_the_pre_roll_of_an_insertion_point_records_nothing() {
        let (insertion, stop) = (144_000, 143_000);
        let (mut app, mic, keys) = app_with_pre_roll(insertion);
        let take = recorded_take("preroll-stop-take", usize::try_from(stop - (insertion - 48_000) + 1_024).unwrap());
        record_pass(&mut app, mic, &take, &[110_000], stop);
        let gone = !take.exists();
        let _ = std::fs::remove_dir_all(take.parent().unwrap());
        assert!(clips_of(&app, mic).is_empty(), "audio: the take stopped in the pre-roll places nothing");
        assert!(gone, "no take file is left");
        assert!(clips_of(&app, keys).is_empty(), "MIDI: the notes of the pre-roll place nothing");
        assert_eq!(app.ui.status, "Stopped before the punch-in point: nothing was recorded");
    }

    /// A long take from an insertion point with pre-roll (2^23 samples) plays from its file after
    /// Stop: its length is the file's, and its clip starts at the insertion point, one pre-roll
    /// into the file, and ends at the Stop.
    #[test]
    fn a_long_take_from_an_insertion_point_with_pre_roll_streams_from_its_file() {
        let (insertion, stop) = (144_000, 336_000);
        let (mut app, mic, _) = app_with_pre_roll(insertion);
        let take = recorded_take("preroll-long-take", 1 << 23);
        record_pass(&mut app, mic, &take, &[], stop);
        let s = app.engine.session();
        let src = s.sources.last().expect("the take is placed");
        assert!(soundcraft_mix::streamed(s.pool.get(src.id).unwrap()).is_some(), "the take plays from its file");
        assert_eq!(src.frames, 1 << 23, "its length is the file's");
        let clips: Vec<_> = s.track(mic).unwrap().clips().iter().map(|c| (c.start, c.end(), c.content.clone())).collect();
        assert_eq!(clips.len(), 1, "{clips:?}");
        assert_eq!(clips[0].0, insertion, "the take starts at the insertion point");
        assert!(clips[0].1.abs_diff(stop) <= 1, "and ends at the Stop: {}", clips[0].1);
        assert!(matches!(clips[0].2, soundcraft_model::ClipContent::Audio { offset: 48_000, .. }), "one pre-roll into the file");
        let _ = std::fs::remove_dir_all(take.parent().unwrap());
    }

    /// Return to Zero, a Locate or Play From during a pass from an insertion point with pre-roll
    /// (and during a punch into a selection without pre-roll), then Stop before the punch-in:
    /// the move ended the pass where it was pressed, so the take is placed from the punch-in to
    /// there, its file stays, and the status doesn't say it stopped before the punch-in.
    #[test]
    fn a_move_during_a_punch_then_stop_before_the_punch_in_keeps_the_take() {
        let moves = [
            ("Return to Zero", TransportRequest::ReturnToZero),
            ("Locate", TransportRequest::Locate(24_000)),
            ("Play From", TransportRequest::PlayFrom(24_000)),
        ];
        for pre_roll in [true, false] {
            for (what, request) in &moves {
                let (insertion, pressed_at) = (144_000, 240_000);
                let (mut app, mic, _) = app_with_pre_roll(insertion);
                if !pre_roll {
                    app.run("options.pre_post_roll", json!({"value": false})).unwrap();
                    app.run("edit.select", json!({"start": insertion, "end": 336_000})).unwrap();
                }
                let take = recorded_take(&format!("moved-punch-{pre_roll}-{}", what.replace(' ', "-")), 480_000);
                app.run("transport.record", json!({})).unwrap();
                app.handle_transport(0.0);
                assert!(app.engine.transport.recording && app.punch.is_some(), "{what}: a punch");
                if let Some(plan) = &mut app.take_plan {
                    plan.rate = 48_000;
                    plan.takes.push(soundcraft_engine::io::Take { track: mic, path: take.clone(), channels: 1, bus: false, input_offset: 0 });
                }
                let now = app.engine.transport.position;
                app.handle_transport((pressed_at - now) as f32 / 48_000.0);
                let pressed = app.engine.transport.position;
                app.engine.transport_requests.push(request.clone());
                app.handle_transport(1.0 / 60.0);
                assert!(!app.engine.transport.recording, "{what}: the move ends the pass");
                if app.is_playing() {
                    // Stop well before the punch-in.
                    assert!(app.engine.transport.position < insertion, "{what}: {}", app.engine.transport.position);
                    app.run("transport.stop", json!({})).unwrap();
                    app.handle_transport(0.0);
                }
                let kept = take.exists();
                let _ = std::fs::remove_dir_all(take.parent().unwrap());
                let clips: Vec<_> = clips_of(&app, mic).into_iter().map(|c| (c.0, c.1)).collect();
                assert_eq!(clips, [(insertion, pressed)], "pre-roll {pre_roll}, {what}: the take from the punch-in to the press");
                assert!(kept, "pre-roll {pre_roll}, {what}: its file stays");
                assert!(!app.ui.status.contains("before the punch-in"), "pre-roll {pre_roll}, {what}: {}", app.ui.status);
            }
        }
    }

    /// A punch-out (Record pressed again) in the pre-roll of a pass from an insertion point keeps
    /// nothing, also when playback runs on past the insertion point before the take is finished:
    /// the pass ended where the Record was pressed, not where the transport is once the take's
    /// tail is over. A punch-out pressed after the insertion point keeps the take up to it.
    #[test]
    fn a_punch_out_in_the_pre_roll_of_an_insertion_point_keeps_nothing_while_playback_runs_on() {
        for pressed in [30_000, 54_000] {
            let dir = std::env::temp_dir().join(format!("soundcraft-insertion-punch-out-{pressed}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            let file = dir.join("take.wav");
            write_wav(&file, 70_000);
            let mut app = app_punching(-480);
            app.engine.transport.recording = false;
            app.run("track.new", json!({"name": "Mic", "format": "mono"})).unwrap();
            app.engine.transport.recording = true;
            let track = app.engine.session().tracks[0].id;
            app.punch = Some(Range::new(48_000, Samples::MAX));
            if let Some(plan) = app.take_plan.as_mut() {
                plan.punch = app.punch;
                plan.takes = vec![soundcraft_engine::io::Take { track, path: file.clone(), channels: 1, bus: false, input_offset: 0 }];
            }
            app.sim = Some((pressed, None, None));
            app.engine.transport.position = pressed;
            app.engine.transport_requests.push(TransportRequest::Record(Default::default()));
            app.handle_transport(0.0);
            assert!(app.take_tail.is_some() && app.is_playing(), "{pressed}: punched out, still playing");
            app.sim = Some((66_000, None, None));
            app.handle_transport(0.0);
            assert!(app.position() > pressed, "{pressed}: playback runs on");
            app.settle_take_tail();
            let kept = file.exists();
            let clips: Vec<_> = app.engine.session().track(track).unwrap().clips().iter().map(|c| (c.start, c.end())).collect();
            let _ = std::fs::remove_dir_all(&dir);
            if pressed < 48_000 {
                assert_eq!(app.ui.status, "Stopped before the punch-in point: nothing was recorded");
                assert!(clips.is_empty(), "nothing is placed: {clips:?}");
                assert!(!kept, "the take file is removed");
            } else {
                assert_eq!(clips, [(48_000, pressed)], "the take from the insertion point to the punch-out");
                assert!(kept, "its file stays");
            }
        }
    }

    /// Loop Record with pre-roll keeps its own range: the plan starts one pre-roll before the
    /// loop, ending the capture early in the third round leaves the loop range as it is (no cut
    /// at the stop), and the Stop keeps both finished rounds whole, each a take of its own.
    #[test]
    fn a_loop_pass_with_pre_roll_keeps_its_rounds_whole() {
        let dir = std::env::temp_dir().join(format!("soundcraft-loop-pre-roll-stop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let file = dir.join("take.wav");
        // The pre-roll, two rounds, and 480 frames into the third.
        write_wav(&file, 24_000 + 2 * 48_000 + 480);
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
        app.run("options.loop_record", json!({"value": true})).unwrap();
        app.run("options.pre_post_roll", json!({"value": true})).unwrap();
        app.engine.session_mut().edit.pre_roll = 24_000;
        app.run("edit.select", json!({"start": 48_000, "end": 96_000})).unwrap();
        let track = app.engine.session().tracks[0].id;
        app.begin_recording(vec![soundcraft_engine::io::Take { track, path: file.clone(), channels: 1, bus: false, input_offset: 0 }], None);
        let loop_range = Some(Range::new(48_000, 96_000));
        let plan = app.take_plan.as_ref().map(|p| (p.start, p.pass, p.punch));
        assert_eq!(plan, Some((24_000, Some(48_000), loop_range)), "the plan starts at the pre-roll");
        app.engine.transport.position = 48_480;
        let midi_pass = app.end_capture();
        assert_eq!((app.punch, app.take_plan.as_ref().and_then(|p| p.punch)), (loop_range, loop_range), "no cut at the stop");
        app.finish_recording(midi_pass);
        app.stop_play();
        // Each round is a take of its own in the Clip List and the last one is on the track; the
        // recorded file, which its clip is cut from, is listed too.
        let s = app.engine.session();
        let takes: Vec<_> = s.sources.iter().filter(|x| x.name != "take").map(|x| x.frames).collect();
        let lists = &s.track(track).unwrap().playlists;
        let clips: Vec<_> = lists.iter().flat_map(|p| p.clips.iter().map(|c| (c.start, c.length))).collect();
        let kept = file.exists();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(takes, [48_000; 2], "both rounds whole");
        assert_eq!(clips, [(48_000, 48_000)], "the last whole round on the track");
        assert!(kept);
    }

    /// A track with an edit-locked clip over 0-96 000 and a pass's take of 24 000 samples at 48 000 waiting to be
    /// placed (as in a punch's tail), the take's file in the app's media folder.
    fn take_over_an_edit_locked_clip(app: &mut SoundApp, name: &str) -> soundcraft_model::TrackId {
        app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
        let track = app.engine.session().tracks[0].id;
        let dir = app.unsaved_media_dir().unwrap().join("Audio Files");
        let base = dir.join(format!("{name}_base.wav"));
        write_wav(&base, 96_000);
        soundcraft_engine::io::add_recording(&mut app.engine, 0, vec![(track, base)], None);
        let clip = app.engine.session().tracks[0].clips()[0].id.0;
        app.run("clip.edit_lock", json!({"clips": [clip]})).unwrap();
        let take = dir.join(format!("{name}_take.wav"));
        write_wav(&take, 24_000);
        app.record_start = 48_000;
        app.take_plan = Some(soundcraft_engine::io::Recording {
            start: 48_000,
            pass: None,
            punch: None,
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            new_playlists: false,
            placed: Vec::new(),
            takes: vec![soundcraft_engine::io::Take { track, path: take, channels: 1, bus: false, input_offset: 0 }],
        });
        track
    }

    /// A pass's takes go over edit-locked clips as that pass chose, also when a Record with another choice came in
    /// during the punch's tail (a control client starting the next pass): an `ask` pass holds and asks, a `place`
    /// pass cuts. The next pass keeps its own choice.
    #[test]
    fn a_take_finished_in_its_tail_keeps_its_passs_choice() {
        use soundcraft_engine::io::OverEditLocked;
        for (pass, next) in [(OverEditLocked::Ask, OverEditLocked::Place), (OverEditLocked::Place, OverEditLocked::Keep)] {
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            let track = take_over_an_edit_locked_clip(&mut app, &format!("tail-{}", pass.name()));
            app.engine.over_edit_locked = pass;
            let end = app.take_end(None, false);
            // The next pass's Record came in while the tail was pending.
            app.engine.over_edit_locked = next;
            app.complete_take(end);
            let clips: Vec<_> = app.engine.session().track(track).unwrap().clips().iter().map(|c| (c.start, c.length, c.edit_locked)).collect();
            if pass == OverEditLocked::Ask {
                assert_eq!(clips, [(0, 96_000, true)], "{pass:?}: the locked clip stays whole");
                assert_eq!(app.engine.locked_takes.held.len(), 1, "{pass:?}: the take is held");
                assert!(app.dialogs.place_takes_waiting(), "{pass:?}: and the question asked");
            } else {
                assert_eq!(clips, [(0, 48_000, true), (48_000, 24_000, false), (72_000, 24_000, true)], "{pass:?}: cut");
            }
            assert_eq!(app.engine.over_edit_locked, next, "{pass:?}: the next pass keeps its choice");
        }
    }
    /// An app with one record-enabled `kind` track and no audio engine.
    fn armed_track(kind: &str) -> SoundApp {
        let mut app = app();
        app.run("track.new", json!({"name": "Vox", "kind": kind, "format": "mono"})).unwrap();
        app.run("mix.record_arm", json!({"value": true})).unwrap();
        app
    }

    /// [`armed_track`] in Record Ready.
    fn in_record_ready(kind: &str) -> SoundApp {
        let mut app = armed_track(kind);
        app.run("transport.record_ready", json!({})).unwrap();
        app.handle_transport(1.0 / 60.0);
        assert!(app.record_ready(), "{}", app.ui.status);
        app
    }

    const THEN: &str = "Reconnect it, then use Reconnect audio device in Setup.";

    #[test]
    fn record_ready_play_timeline_disarms_and_uses_the_timeline_range() {
        for linked in [true, false] {
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            app.run("track.new", json!({"kind": "audio"})).unwrap();
            app.run("mix.record_arm", json!({"value": true})).unwrap();
            let selection = Range::new(12_000, 24_000);
            let timeline = if linked { selection } else { Range::new(48_000, 96_000) };
            let edit = &mut app.engine.session_mut().edit;
            (edit.link_timeline_edit, edit.selection, edit.timeline_selection) = (linked, selection, timeline);
            app.run("transport.record_ready", json!({})).unwrap();
            app.handle_transport(0.0);
            assert!(app.record_ready());
            app.run("edit.play_timeline", json!({})).unwrap();
            app.handle_transport(0.0);
            assert!(!app.record_ready());
            assert!(app.is_playing() && !app.engine.transport.recording);
            assert_eq!(app.engine.transport.position, timeline.start);
            assert_eq!(app.play_end, Some(timeline.end));
            assert_eq!(app.engine.session().edit.selection, selection);
            assert!(app.take_plan.is_none());
        }
    }

    #[test]
    fn record_ready_refuses_to_arm_over_an_unplaced_take() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.run("track.new", json!({"kind": "audio"})).unwrap();
        app.run("mix.record_arm", json!({"value": true})).unwrap();
        app.record_start = 24_000;
        app.plan_recording(Vec::new(), None);
        app.run("transport.record_ready", json!({})).unwrap();
        app.handle_transport(0.0);
        assert!(!app.record_ready());
        assert!(!app.is_playing() && !app.engine.transport.recording);
        assert_eq!(app.take_plan.as_ref().unwrap().start, 24_000);
        assert!(app.ui.status.contains("waiting to be placed"), "{}", app.ui.status);
    }

    /// On a lost output Record Ready is not entered: the button would flash for a pass that
    /// cannot start. The refusal is the one Record gets there.
    #[test]
    fn record_ready_is_refused_on_a_lost_output() {
        let mut app = armed_on_lost_output(false);
        app.run("transport.record_ready", json!({})).unwrap();
        app.handle_transport(1.0 / 60.0);
        assert!(!app.record_ready() && !app.is_playing() && !app.engine.transport.recording);
        assert!(app.ui.status.starts_with("Cannot record: “UFX” is not running."), "{}", app.ui.status);
    }

    /// Unplugging a device takes its input and output down a moment apart, in either order: the
    /// status line still says that Record Ready was cancelled, and names both.
    #[test]
    fn a_device_lost_while_armed_says_record_ready_was_cancelled_whichever_side_goes_first() {
        for output_first in [true, false] {
            let mut app = in_record_ready("audio");
            let mut said = None;
            for output in [output_first, !output_first] {
                let cause = if output { "“Speakers” is unavailable" } else { "“Mic” is unavailable" };
                said = app.record_ready_cancelled(output, cause, THEN).or(said);
            }
            let said = said.unwrap_or_default();
            assert!(!app.record_ready());
            assert!(said.starts_with("Record Ready cancelled: "), "output first {output_first}: {said}");
            assert!(said.contains("Speakers") && said.contains("Mic"), "output first {output_first}: {said}");
        }
    }

    /// The output failing while armed ends Record Ready and says so, through the same path that
    /// stops playback on a lost output.
    #[test]
    fn an_output_lost_in_record_ready_cancels_it() {
        let mut app = in_record_ready("audio");
        app.output_failed(soundcraft_playback::OutputTrouble::Gone, "Speakers");
        assert!(!app.record_ready());
        assert!(app.ui.status.starts_with("Record Ready cancelled: “Speakers” is unavailable"), "{}", app.ui.status);
    }

    /// An audio input lost while only MIDI or instrument tracks are armed (the input stayed open
    /// from an earlier audio pass or input monitoring): the MIDI pass does not need it, so Record
    /// Ready holds. An output loss still cancels it.
    #[test]
    fn an_input_lost_in_record_ready_for_a_midi_pass_keeps_record_ready() {
        for (output, cancels) in [(false, false), (true, true)] {
            let mut app = in_record_ready("instrument");
            assert_eq!(app.record_ready_cancelled(output, "“Mic” is unavailable", THEN).is_some(), cancels, "output {output}");
            assert_eq!(app.record_ready(), !cancels, "output {output}");
        }
    }

    /// Reopening the devices (Reconnect, a device change) and idle frames with a real player keep
    /// Record Ready; it ends only through a gesture or a lost device, and says so.
    #[test]
    fn record_ready_survives_a_reconnect_a_device_change_and_idle_frames() {
        let engine = soundcraft_engine::Engine::default();
        let player = soundcraft_playback::Player::new(engine.session_arc());
        let mut app = SoundApp::new(engine, Some(player), crate::Services::default());
        app.run("track.new", json!({"name": "Vox", "format": "mono"})).unwrap();
        app.run("mix.record_arm", json!({"value": true})).unwrap();
        app.run("transport.record_ready", json!({})).unwrap();
        app.handle_transport(1.0 / 60.0);
        let ready = app.ui.status.clone();
        assert!(app.record_ready(), "{ready}");
        app.reconnect_audio();
        let _ = app.apply_audio_config(app.ui.audio.clone());
        for _ in 0..120 {
            app.watch_output();
            app.watch_input();
            app.handle_transport(1.0 / 60.0);
        }
        assert!(app.record_ready() && !app.is_playing() && !app.engine.transport.recording, "{}", app.ui.status);
        assert_eq!(app.ui.status, ready, "the Record Ready message stays");
    }

    /// A loss that cancelled Record Ready joins the next loss into one message only until the
    /// transport starts or the devices reopen: an output lost while a later pass plays is that
    /// pass's own stop, not Record Ready's.
    #[test]
    fn a_record_ready_cancellation_is_forgotten_once_the_transport_starts_or_the_devices_reopen() {
        for boundary in ["transport.play", "reconnect"] {
            let mut app = in_record_ready("audio");
            assert!(app.record_ready_cancelled(false, "“Mic” is unavailable", THEN).is_some(), "{boundary}: the input loss cancels Record Ready");
            if boundary == "reconnect" {
                app.reconnect_audio();
            } else {
                app.run(boundary, json!({})).unwrap();
                app.handle_transport(1.0 / 60.0);
                assert!(app.is_playing(), "{boundary}");
            }
            assert!(app.record_ready_cancelled(true, "“Speakers” is unavailable", THEN).is_none(), "{boundary}: {}", app.ui.status);
        }
    }

    /// Stop in Record Ready only disarms: with Insertion Follows Playback on, the selection made
    /// while armed stays (the playhead last stopped elsewhere).
    #[test]
    fn stop_in_record_ready_keeps_the_selection_with_insertion_following_playback() {
        let mut app = armed_track("audio");
        app.engine.session_mut().edit.insertion_follows_playback = true;
        app.engine.transport.position = 48_000;
        let punch = Range::new(96_000, 144_000);
        app.engine.session_mut().edit.selection = punch;
        app.run("transport.record_ready", json!({})).unwrap();
        app.handle_transport(1.0 / 60.0);
        assert!(app.record_ready());
        app.run("transport.stop", json!({})).unwrap();
        app.handle_transport(1.0 / 60.0);
        assert!(!app.record_ready());
        assert_eq!(app.engine.session().edit.selection, punch);
    }

    /// Record again, Stop, Pause and the playbacks that do not record end Record Ready with a
    /// message, never an empty status line.
    #[test]
    fn leaving_record_ready_by_a_gesture_says_so() {
        for (cmd, says) in [
            ("transport.record_ready", "Record was pressed again"),
            ("transport.stop", "Stop was pressed"),
            // Pause has no menu or key: it comes from the control channel as a request.
            ("pause", "Pause was pressed"),
            ("transport.play_selection", "Play Edit"),
            ("edit.play_timeline", "Play Timeline"),
        ] {
            let mut app = in_record_ready("audio");
            if cmd == "pause" {
                app.engine.transport_requests.push(TransportRequest::Pause);
            } else {
                app.run(cmd, json!({})).unwrap();
            }
            app.handle_transport(1.0 / 60.0);
            assert!(!app.record_ready() && !app.engine.transport.recording);
            assert!(app.ui.status.starts_with("Record Ready off: ") && app.ui.status.contains(says), "{cmd}: {:?}", app.ui.status);
        }
    }

    /// Record Ready and Half-Speed queued in one batch (the command could not refuse it yet):
    /// Half-Speed is still refused, Record Ready stays and nothing plays.
    #[test]
    fn half_speed_queued_with_record_ready_in_one_batch_is_refused() {
        let mut app = armed_track("instrument");
        app.engine.transport_requests.extend([TransportRequest::RecordReady, TransportRequest::HalfSpeed]);
        app.handle_transport(1.0 / 60.0);
        assert!(app.record_ready() && !app.is_playing() && !app.engine.transport.recording);
        assert_eq!(app.ui.status, half_speed_refused());
    }

    /// Replacing the session ends Record Ready: its text and a pending cancellation go with it.
    #[test]
    fn replacing_the_session_clears_the_record_ready_text() {
        let mut app = in_record_ready("audio");
        app.record_ready_lost = Some((app.uptime, "“Mic” is unavailable".into()));
        app.run("session.new", json!({"replace": true})).unwrap();
        app.handle_transport(1.0 / 60.0);
        assert!(!app.record_ready());
        assert!(!app.ui.status.starts_with("Record Ready"), "{:?}", app.ui.status);
        assert!(app.record_ready_lost.is_none());
    }

    /// With the last record-enabled track disarmed, Record Ready ends and the hint says why.
    #[test]
    fn disarming_the_last_track_ends_record_ready() {
        let mut app = in_record_ready("audio");
        app.run("mix.record_arm", json!({"value": false})).unwrap();
        app.handle_transport(1.0 / 60.0);
        assert!(!app.record_ready());
        assert!(app.ui.status.contains("R button"), "{:?}", app.ui.status);
    }

    /// This branch's own versions of Record Ready tests that `main` carries under the same names
    /// (a module of their own, so the names can stand twice), fitted to `main`'s Record Ready.
    mod branch_record_ready {
        use super::*;

        /// An app with one record-enabled `kind` track and no audio engine.
        fn armed(kind: &str) -> SoundApp {
            armed_track(kind)
        }

        /// Unplugging a device takes its input and output down a moment apart, in either order: the
        /// status line still says that Record Ready was cancelled, and names both.
        #[test]
        fn a_device_lost_while_armed_says_record_ready_was_cancelled_whichever_side_goes_first() {
            for output_first in [true, false] {
                let mut app = armed("audio");
                app.run("transport.record_ready", json!({})).unwrap();
                app.handle_transport(1.0 / 60.0);
                assert!(app.record_ready());
                let mut said = None;
                for output in [output_first, !output_first] {
                    let cause = if output { "“Speakers” is unavailable" } else { "“Mic” is unavailable" };
                    said = app.record_ready_cancelled(output, cause, THEN).or(said);
                }
                let said = said.unwrap_or_default();
                assert!(!app.record_ready());
                assert!(said.starts_with("Record Ready cancelled: "), "output first {output_first}: {said}");
                assert!(said.contains("Speakers") && said.contains("Mic"), "output first {output_first}: {said}");
            }
        }

        /// Windows hands-on: Record Ready once ended 18 s after a Reconnect with nothing on the status
        /// line. Reopening the devices (Reconnect, a device change) and idle frames with a real player
        /// keep it; it ends only through a gesture or a lost device, and says so.
        #[test]
        fn record_ready_survives_a_reconnect_a_device_change_and_idle_frames() {
            let engine = soundcraft_engine::Engine::default();
            let player = soundcraft_playback::Player::new(engine.session_arc());
            let mut app = SoundApp::new(engine, Some(player), crate::Services::default());
            app.run("track.new", json!({"name": "Vox", "format": "mono"})).unwrap();
            app.run("mix.record_arm", json!({"value": true})).unwrap();
            app.run("transport.record_ready", json!({})).unwrap();
            app.handle_transport(1.0 / 60.0);
            let ready = app.ui.status.clone();
            assert!(app.record_ready(), "{ready}");
            app.reconnect_audio();
            let _ = app.apply_audio_config(app.ui.audio.clone());
            for _ in 0..120 {
                app.watch_output();
                app.watch_input();
                app.handle_transport(1.0 / 60.0);
            }
            assert!(app.record_ready() && !app.is_playing() && !app.engine.transport.recording);
            assert_eq!(app.ui.status, ready, "the Record Ready message stays");
        }

        /// A loss that cancelled Record Ready joins the next loss into one message only until the
        /// transport starts or the devices reopen: an output lost while a later pass plays is that
        /// pass's own stop, not Record Ready's.
        #[test]
        fn a_record_ready_cancellation_is_forgotten_once_the_transport_starts_or_the_devices_reopen() {
            for boundary in ["transport.play", "reconnect"] {
                let mut app = armed("audio");
                app.run("transport.record_ready", json!({})).unwrap();
                app.handle_transport(1.0 / 60.0);
                assert!(app.record_ready_cancelled(false, "“Mic” is unavailable", THEN).is_some(), "{boundary}: the input loss cancels Record Ready");
                if boundary == "reconnect" {
                    app.reconnect_audio();
                } else {
                    app.run(boundary, json!({})).unwrap();
                    app.handle_transport(1.0 / 60.0);
                    assert!(app.is_playing(), "{boundary}");
                }
                assert!(app.record_ready_cancelled(true, "“Speakers” is unavailable", THEN).is_none(), "{boundary}: {}", app.ui.status);
            }
        }

        /// Stop in Record Ready only disarms: with Insertion Follows Playback on, the selection made
        /// while armed stays (the playhead last stopped elsewhere).
        #[test]
        fn stop_in_record_ready_keeps_the_selection_with_insertion_following_playback() {
            let mut app = armed("audio");
            app.engine.session_mut().edit.insertion_follows_playback = true;
            app.engine.transport.position = 48_000;
            let punch = Range { start: 96_000, end: 144_000 };
            app.engine.session_mut().edit.selection = punch;
            app.run("transport.record_ready", json!({})).unwrap();
            app.handle_transport(1.0 / 60.0);
            assert!(app.record_ready());
            app.run("transport.stop", json!({})).unwrap();
            app.handle_transport(1.0 / 60.0);
            assert!(!app.record_ready());
            assert_eq!(app.engine.session().edit.selection, punch);
        }

        /// An audio input lost while only MIDI or instrument tracks are armed (the input stayed open
        /// from an earlier audio pass or input monitoring): the MIDI pass does not need it, so Record
        /// Ready holds. An output loss still cancels it.
        #[test]
        fn an_input_lost_in_record_ready_for_a_midi_pass_keeps_record_ready() {
            for (output, cancels) in [(false, false), (true, true)] {
                let mut app = armed("instrument");
                app.run("transport.record_ready", json!({})).unwrap();
                app.handle_transport(1.0 / 60.0);
                let ready = app.ui.status.clone();
                assert_eq!(app.record_ready_cancelled(output, "“Mic” is unavailable", THEN).is_some(), cancels, "output {output}");
                assert_eq!(app.record_ready(), !cancels, "output {output}");
                if !cancels {
                    assert_eq!(app.ui.status, ready);
                }
            }
        }

        /// Record again and Stop end Record Ready with a message, never an empty status line.
        #[test]
        fn leaving_record_ready_by_a_gesture_says_so() {
            for (cmd, says) in [("transport.record_ready", "Record was pressed again"), ("transport.stop", "Stop was pressed")] {
                let mut app = armed("audio");
                app.run("transport.record_ready", json!({})).unwrap();
                app.handle_transport(1.0 / 60.0);
                assert!(app.record_ready());
                app.run(cmd, json!({})).unwrap();
                app.handle_transport(1.0 / 60.0);
                assert!(!app.record_ready() && !app.engine.transport.recording);
                assert!(app.ui.status.starts_with("Record Ready off: ") && app.ui.status.contains(says), "{cmd}: {:?}", app.ui.status);
            }
        }
    }
}
