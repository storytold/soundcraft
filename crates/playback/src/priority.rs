use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// How much audio goes by before a stream's thread asks for realtime priority.
const LISTEN: Duration = Duration::from_secs(1);

/// Asks for realtime priority for an audio thread, once, from its callback (the thread belongs to
/// the audio system). On Linux; elsewhere cpal or the system sees to it.
///
/// First it listens for a second of audio. A device that takes that much at once never lets its
/// thread sleep (ALSA's null device, also as the system's default), and at realtime priority such a
/// thread would keep other programs off its processor. It stays as it is. Only the time between the
/// callbacks tells the two apart: a heavy session takes long on a device that never waits too. A
/// device that breaks later gives the priority back ([`GiveBack`]), and is listened to again.
pub(crate) struct AskOnce {
    /// The audio since the first callback.
    heard: Duration,
    /// The time between the callbacks since then.
    waited: Duration,
    /// When the last callback ended.
    left: Option<Instant>,
    decided: bool,
    given_back: Arc<AtomicBool>,
}

/// For the stream's error callback. cpal calls it over and over, without a pause, while an ALSA
/// device stays broken, so a thread that kept realtime priority would keep other programs off its
/// processor until the stream is closed.
pub(crate) struct GiveBack(Arc<AtomicBool>);

/// A callback at work, until it is dropped.
pub(crate) struct Working<'a>(&'a mut Option<Instant>);

impl Drop for Working<'_> {
    fn drop(&mut self) {
        *self.0 = Some(Instant::now());
    }
}

impl GiveBack {
    /// The stream reported `e`: unless that's a dropout, the calling thread goes back to ordinary
    /// priority, if [`AskOnce`] had raised it, and the device is listened to from the start.
    pub(crate) fn on_error(&self, e: &cpal::Error) {
        if e.kind() == cpal::ErrorKind::Xrun {
            return;
        }
        #[cfg(target_os = "linux")]
        soundcraft_mix::lower_audio_priority();
        self.0.store(cfg!(target_os = "linux"), Ordering::Relaxed);
    }
}

impl AskOnce {
    pub(crate) fn new() -> (AskOnce, GiveBack) {
        let given_back = Arc::new(AtomicBool::new(false));
        let ask = AskOnce {
            heard: Duration::ZERO,
            waited: Duration::ZERO,
            left: None,
            decided: cfg!(not(target_os = "linux")),
            given_back: Arc::clone(&given_back),
        };
        (ask, GiveBack(given_back))
    }

    /// Called at the start of every callback, with the audio it is for. What it returns is kept
    /// until the callback is done.
    #[must_use]
    pub(crate) fn ask(&mut self, frames: usize, rate: u32) -> Working<'_> {
        if self.given_back.swap(false, Ordering::Relaxed) {
            (self.heard, self.waited, self.left, self.decided) = (Duration::ZERO, Duration::ZERO, None, false);
        }
        if !self.decided && self.due(frames, rate, Instant::now()) {
            #[cfg(target_os = "linux")]
            if let Err(e) = soundcraft_mix::raise_audio_priority() {
                log::info!("no realtime priority for an audio thread, so a busy computer can interrupt the sound: {e}");
            }
        }
        Working(&mut self.left)
    }

    /// True once, when the device has shown that it plays in real time.
    fn due(&mut self, frames: usize, rate: u32, now: Instant) -> bool {
        self.waited += self.left.map_or(Duration::ZERO, |left| now.saturating_duration_since(left));
        self.heard += Duration::from_secs_f64(frames as f64 / f64::from(rate.max(1)));
        if self.decided || self.heard < LISTEN {
            return false;
        }
        self.decided = true;
        // A tenth: a heavy session leaves a device that does wait little of the second to wait in.
        self.waited >= LISTEN / 10
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask_once() -> AskOnce {
        AskOnce { heard: Duration::ZERO, waited: Duration::ZERO, left: None, decided: false, given_back: Arc::default() }
    }

    /// How often 10 s of callbacks ask, each for 10 ms of audio that takes `work`, with `wait` after it.
    fn asks(work: Duration, wait: Duration) -> usize {
        let (start, mut ask) = (Instant::now(), ask_once());
        let due = |i: u32| {
            let now = start + (work + wait) * i;
            let due = ask.due(480, 48_000, now);
            ask.left = Some(now + work);
            due
        };
        (0..1000).map(due).filter(|due| *due).count()
    }

    /// The whole way on one thread, as cpal's ALSA worker goes it.
    #[test]
    #[cfg(target_os = "linux")]
    fn a_broken_stream_gives_the_priority_back_and_a_working_one_asks_again() {
        use cpal::ErrorKind::{BackendError, Xrun};
        std::thread::spawn(|| {
            let raised = || soundcraft_mix::lower_audio_priority();
            let (mut ask, give_back) = AskOnce::new();
            if soundcraft_mix::raise_audio_priority().is_err() {
                return; // Where the user may not have it there is nothing to give back.
            }
            ask.decided = true;
            give_back.on_error(&Xrun.into());
            drop(ask.ask(1, 48_000));
            assert!(ask.decided, "a dropout changes nothing");
            give_back.on_error(&BackendError.into());
            assert!(!raised(), "it is an ordinary thread again");
            drop(ask.ask(1, 48_000));
            assert!(!ask.decided, "and listens to the device again");
        })
        .join()
        .unwrap();
    }

    /// An error before the first second is over: nothing was raised yet, and the time until the device works again
    /// says nothing about it.
    #[test]
    #[cfg(target_os = "linux")]
    fn a_device_that_breaks_while_it_is_listened_to_is_listened_to_from_the_start() {
        let (mut ask, give_back) = AskOnce::new();
        drop(ask.ask(43_200, 48_000));
        give_back.on_error(&cpal::ErrorKind::BackendError.into());
        drop(ask.ask(4_800, 48_000));
        assert_eq!(ask.heard, Duration::from_millis(100));
        assert!(!ask.decided);
    }

    #[test]
    fn a_thread_asks_once_and_only_when_its_device_plays_in_real_time() {
        let us = Duration::from_micros;
        assert_eq!(asks(us(100), us(9_900)), 1);
        assert_eq!(asks(us(8_500), us(1_500)), 1, "a heavy session on a device that waits");
        assert_eq!(asks(us(10), us(20)), 0, "a device that never waits");
        assert_eq!(asks(us(8_500), us(20)), 0, "nor with a heavy session");
    }
}
