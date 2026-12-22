//! What the app asked of the audio callback with Play, Stop and Locate, until the callback has taken it.
//!
//! A callback that had read its commands already when one of these came still reports where it was and whether it
//! played before. The app goes by what it asked for until the callback says that it has taken the command.

use super::{Cmd, Samples, Sender};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

/// The app's side of it, in [`Player`](super::Player).
pub(crate) struct Asked {
    last: Mutex<Request>,
    /// How many of these commands the callback has taken. Only the callback writes it.
    taken: Arc<AtomicU64>,
}

/// What the commands the callback has not taken yet ask for (`None`: they leave that to it), up to the `number`th
/// command ever sent.
#[derive(Clone, Copy, Default)]
pub(crate) struct Request {
    number: u64,
    pub(crate) playing: Option<bool>,
    pub(crate) position: Option<Samples>,
}

impl Asked {
    /// For the callback at the other end of `tx`, which is told where to count.
    pub(crate) fn new(tx: &Sender<Cmd>) -> Asked {
        let taken = Arc::default();
        let _ = tx.send(Cmd::Taken(Arc::clone(&taken)));
        Asked { last: Mutex::default(), taken }
    }

    /// What the callback has not taken yet; nothing once it has taken all.
    pub(crate) fn waiting(&self) -> Request {
        self.left_of(*self.last.lock().unwrap_or_else(PoisonError::into_inner))
    }

    fn left_of(&self, last: Request) -> Request {
        // What the callback reported before it counted is read after this.
        let taken = self.taken.load(Ordering::Acquire);
        if taken >= last.number { Request { number: last.number, ..Request::default() } } else { last }
    }

    /// Sends `cmd` (Play, Stop or Locate), which sets whether the transport plays, where it is, or both.
    pub(crate) fn ask(&self, tx: &Sender<Cmd>, playing: Option<bool>, position: Option<Samples>, cmd: Cmd) {
        // Held until `cmd` is sent, so the numbers follow the order in which the callback takes them.
        let mut last = self.last.lock().unwrap_or_else(PoisonError::into_inner);
        let before = self.left_of(*last);
        *last = Request { number: before.number + 1, playing: playing.or(before.playing), position: position.or(before.position) };
        let _ = tx.send(cmd);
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
                speed: AtomicU32::new(1000),
                meters: Mutex::default(),
                output_latency: latency::ReportedLatency::default(),
            });
            let (tx, sent) = channel();
            let (to_callback, rx) = channel();
            let callback = AudioState::new(rx, Arc::clone(&shared), Arc::new(Session::default()), 48_000.0, channel().0);
            let player = Player {
                shared,
                asked: Asked::new(&tx),
                fault: Arc::default(),
                load: Arc::default(),
                watch: Mutex::new(None),
                tx,
                side: Arc::new(Mutex::new(Side::new(48_000.0, channel().1))),
                _stream: None,
                device_name: String::new(),
                device_rate: 48_000,
                device_channels: 2,
                device_buffer: None,
                device_buffer_range: None,
                device_buffer_running: None,
                silent: false,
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
