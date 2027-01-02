//! What the app asked of the audio callback with Play, Stop and Locate, until the callback has taken it.
//!
//! A callback that had read its commands already when one of these came still reports where it was and whether it
//! played before. The app goes by what it asked for until the callback says that it has taken the command.

use super::{Cmd, Samples, Sender};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

/// The app's side of it, in [`Player`](super::Player).
pub(crate) struct Asked {
    sent: Mutex<Sent>,
    /// How many of these commands the callback has taken. Only the callback writes it.
    taken: Arc<AtomicU64>,
}

/// How many of these commands were sent, and what was asked for last, each with the number of the command that asked
/// for it. A Stop says nothing of the place, a Locate nothing of whether it plays.
#[derive(Default)]
struct Sent {
    count: u64,
    playing: Option<(u64, bool)>,
    position: Option<(u64, Samples)>,
}

impl Asked {
    /// For the callback at the other end of `tx`, which is told where to count.
    pub(crate) fn new(tx: &Sender<Cmd>) -> Asked {
        let taken = Arc::default();
        let _ = tx.send(Cmd::Taken(Arc::clone(&taken)));
        Asked { sent: Mutex::default(), taken }
    }

    /// Whether it was asked to play; `None` once the callback has taken that.
    pub(crate) fn playing(&self) -> Option<bool> {
        self.waiting(|sent| sent.playing)
    }

    /// Where it was asked to go; `None` once the callback has taken that.
    pub(crate) fn position(&self) -> Option<Samples> {
        self.waiting(|sent| sent.position)
    }

    fn waiting<T>(&self, what: impl Fn(&Sent) -> Option<(u64, T)>) -> Option<T> {
        let (number, asked) = what(&self.sent.lock().unwrap_or_else(PoisonError::into_inner))?;
        // What the callback reported before it counted is read after this.
        (self.taken.load(Ordering::Acquire) < number).then_some(asked)
    }

    /// Sends `cmd` (Play, Stop or Locate), which sets whether the transport plays, where it is, or both. Returns
    /// whether there is a callback to get it.
    pub(crate) fn ask(&self, tx: &Sender<Cmd>, playing: Option<bool>, position: Option<Samples>, cmd: Cmd) -> bool {
        // Held until `cmd` is sent, so the numbers follow the order in which the callback takes them.
        let mut sent = self.sent.lock().unwrap_or_else(PoisonError::into_inner);
        sent.count += 1;
        let number = sent.count;
        sent.playing = playing.map(|p| (number, p)).or(sent.playing);
        sent.position = position.map(|p| (number, p)).or(sent.position);
        tx.send(cmd).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use super::Asked;

    /// A player and its callback, which gets the player's commands only when they are delivered: until then it is one
    /// that had read its commands already when they came.
    struct Late {
        player: Player,
        sent: Receiver<Cmd>,
        to_callback: Sender<Cmd>,
        callback: AudioState,
    }

    impl Late {
        fn new() -> Late {
            let shared = Arc::new(Shared {
                position: AtomicI64::new(0),
                playing: AtomicBool::new(false),
                recording: AtomicBool::new(false),
                scrubbing: AtomicBool::new(false),
                shuttle_seq: AtomicU64::new(0),
                shuttle_pending_seq: AtomicU64::new(0),
                shuttle_pending_pos: AtomicI64::new(0),
                speed: AtomicU32::new(1000),
                meters: Mutex::default(),
                event_start: AtomicI64::new(i64::MIN),
                output_latency: latency::ReportedLatency::default(),
                probe: Default::default(),
                one_device: AtomicBool::new(true),
                moved: Default::default(),
                audition: Default::default(),
                heard: Default::default(),
                preview: Default::default(),
                unplayable: Default::default(),
                held: Default::default(),
            });
            let (tx, sent) = channel();
            let (to_callback, rx) = channel();
            let callback = AudioState::new(rx, Arc::clone(&shared), Arc::new(Session::default()), 48_000.0, channel().0);
            let player = Player {
                keeps_device_rate: false,
                shared,
                asked: Asked::new(&tx),
                fault: Arc::default(),
                load: Arc::default(),
                watch: Mutex::new(None),
                tx,
                plays: AtomicU64::new(0),
                side: Arc::new(Mutex::new(Side::new(48_000.0, channel().1))),
                _stream: None,
                #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
                sync_output: Mutex::default(),
                late: Mutex::new(None),
                returned: channel().1,
                clock: None,
                held: Mutex::new(None),
                #[cfg(all(windows, feature = "asio"))]
                asio_recovery: None,
                #[cfg(all(windows, feature = "asio"))]
                asio_device: None,
                #[cfg(all(windows, feature = "asio"))]
                asio_watch: Mutex::new(None),
                device_name: String::new(),
                audio_system: None,
                device_id: String::new(),
                device_rate: 48_000,
                device_channels: 2,
                channel_names: Vec::new(),
                extras: Default::default(),
                main_device_channels: 2,
                device_buffer: None,
                device_buffer_range: None,
                device_buffer_running: None,
                silent: false,
                opened_input: Mutex::new(None),
            };
            Late { player, sent, to_callback, callback }
        }

        /// One that plays from the start, at 512 now.
        fn playing() -> Late {
            let mut l = Late::new();
            l.player.play(0, None, None);
            l.deliver();
            l.render();
            assert_eq!(l.read(), (true, 512));
            l
        }

        fn deliver(&self) {
            for cmd in self.sent.try_iter() {
                self.to_callback.send(cmd).unwrap();
            }
        }

        /// One callback of 512 frames.
        fn render(&mut self) {
            self.callback.fill(&mut [0.0; 1024], 2);
        }

        /// Whether the player plays, and where, as the app reads it.
        fn read(&self) -> (bool, Samples) {
            (self.player.is_playing(), self.player.position())
        }
    }

    /// Each callback requests 10 ms of sound, with its first frame due 10 ms later.
    /// A UI poll after the second fill must leave the next 5 ms of playing in the take.
    #[test]
    fn midi_punch_keeps_an_event_between_the_last_fill_and_the_heard_end() {
        let mut l = Late::new();
        let feed = Arc::new(midi::MidiFeed::default());
        feed.set_connected(1);
        feed.set_clock(1_000);
        l.player.shared.output_latency.observe(Some(std::time::Duration::from_millis(10)), 480, 48_000);
        l.player.set_midi(Arc::clone(&feed));
        let punch = Range::new(47_520, 48_000);
        feed.begin_pass_from(punch.start);
        l.player.set_recording(true);
        l.player.set_recording_punch(Some(punch), true);
        assert!(l.player.play(punch.start, Some(96_000), None));
        l.deliver();
        l.callback.fill(&mut [0.0; 960], 2);
        feed.set_clock(11_000);
        l.callback.fill(&mut [0.0; 960], 2);
        assert_eq!(l.read(), (true, 48_480));
        assert_eq!(l.player.heard_lag(48_000), 480);
        if l.player.position().saturating_sub(l.player.heard_lag(48_000)) >= punch.end && l.player.midi_punch_read() {
            l.player.end_recording(feed.end_pass());
            l.deliver();
        }
        feed.set_clock(16_000);
        feed.receive(0, &[0x90, 60, 100]);
        feed.set_clock(21_000);
        l.callback.fill(&mut [0.0; 960], 2);
        let mut events = Vec::new();
        feed.take_recorded(&mut events);
        assert_eq!(events.iter().map(|e| e.at).collect::<Vec<_>>(), [47_760]);
        assert!(l.player.midi_punch_read());
        l.player.locate(47_520);
        assert!(!l.player.midi_punch_read());
        l.deliver();
        l.render();
        assert!(!l.player.midi_punch_read());
    }

    #[test]
    fn a_player_told_to_play_while_a_callback_runs_plays_from_there() {
        let mut l = Late::new();
        l.player.play(48_000, None, None);
        l.render();
        assert_eq!(l.read(), (true, 48_000));
        l.deliver();
        l.render();
        assert_eq!(l.read(), (true, 48_512));
    }

    /// A pass that a note started is counted like Play: once the callback has taken it, the
    /// player reads where the callback is, and the moves after it count too.
    #[test]
    fn a_pass_started_by_a_note_is_counted_like_play() {
        let mut l = Late::new();
        assert!(l.player.play_from_event(48_000, None, None, 0).is_some());
        l.deliver();
        l.render();
        assert_eq!(l.read(), (true, 48_512), "where the callback is, not where it was asked to start");
        l.player.locate(96_000);
        l.deliver();
        l.render();
        assert_eq!(l.read(), (true, 96_512));
    }

    #[test]
    fn a_player_told_to_play_while_the_last_range_runs_out_plays_on() {
        let mut l = Late::new();
        l.player.play(0, Some(256), None);
        l.deliver();
        l.player.play(48_000, None, None);
        l.render();
        assert_eq!(l.read(), (true, 48_000));
        l.deliver();
        l.render();
        assert_eq!(l.read(), (true, 48_512));
    }

    /// It stands where the callback stopped, which is a block further on.
    #[test]
    fn a_player_told_to_stop_while_a_callback_runs_is_stopped() {
        let mut l = Late::playing();
        l.player.stop();
        l.render();
        assert_eq!(l.read(), (false, 1024));
        l.deliver();
        l.render();
        assert_eq!(l.read(), (false, 1024));
    }

    #[test]
    fn a_player_told_to_go_elsewhere_while_a_callback_runs_is_there() {
        let mut l = Late::playing();
        l.player.locate(96_000);
        l.render();
        assert_eq!(l.read(), (true, 96_000));
        l.deliver();
        l.render();
        assert_eq!(l.read(), (true, 96_512));
    }

    #[test]
    fn a_player_told_two_things_while_a_callback_runs_does_both() {
        let mut l = Late::playing();
        l.player.locate(96_000);
        l.player.stop();
        l.render();
        assert_eq!(l.read(), (false, 96_000));
        l.deliver();
        l.render();
        assert_eq!(l.read(), (false, 96_000));
    }

    /// The place of the Play is the callback's again once it has taken the Play, whatever else is waiting.
    #[test]
    fn a_player_told_to_stop_as_it_begins_is_where_the_callback_got_to() {
        let mut l = Late::new();
        l.player.play(48_000, None, None);
        l.deliver();
        l.player.stop();
        l.render();
        assert_eq!(l.read(), (false, 48_512));
        l.deliver();
        l.render();
        assert_eq!(l.read(), (false, 48_512));
    }

    #[test]
    fn a_player_told_to_go_elsewhere_as_its_range_runs_out_has_stopped() {
        let mut l = Late::new();
        l.player.play(0, Some(256), None);
        l.deliver();
        l.player.locate(96_000);
        l.render();
        assert_eq!(l.read(), (false, 96_000));
        l.deliver();
        l.render();
        assert_eq!(l.read(), (false, 96_000));
    }

    /// Once a block has panicked, the callback takes no command any more.
    #[test]
    fn a_player_whose_engine_failed_does_not_play() {
        let l = Late::playing();
        let callback = || guarded_block(&l.player.fault, &l.player.shared, &mut [0.0; 8], |_| std::panic::panic_any("a bug in the mix"));
        callback();
        l.player.play(48_000, None, None);
        callback();
        assert!(!l.player.is_playing());
    }
}
