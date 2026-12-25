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
/// thread would keep other programs off its processor. It stays as it is. A device that breaks later
/// gives the priority back ([`GiveBack`]), and is listened to again.
pub(crate) struct AskOnce {
    /// When the first callback came, and the audio since.
    heard: Option<(Instant, Duration)>,
    decided: bool,
    given_back: Arc<AtomicBool>,
}

/// For the stream's error callback. cpal calls it over and over, without a pause, while an ALSA
/// device stays broken, so a thread that kept realtime priority would keep other programs off its
/// processor until the stream is closed.
pub(crate) struct GiveBack(Arc<AtomicBool>);

impl GiveBack {
    /// The stream reported `e`: unless that's a dropout, the calling thread goes back to ordinary
    /// priority, if [`AskOnce`] had raised it.
    pub(crate) fn on_error(&self, e: &cpal::Error) {
        if e.kind() == cpal::ErrorKind::Xrun {
            return;
        }
        #[cfg(target_os = "linux")]
        let lowered = soundcraft_mix::lower_audio_priority();
        #[cfg(not(target_os = "linux"))]
        let lowered = false;
        if lowered {
            self.0.store(true, Ordering::Relaxed);
        }
    }
}

impl AskOnce {
    pub(crate) fn new() -> (AskOnce, GiveBack) {
        let given_back = Arc::new(AtomicBool::new(false));
        (AskOnce { heard: None, decided: cfg!(not(target_os = "linux")), given_back: Arc::clone(&given_back) }, GiveBack(given_back))
    }

    /// Called at the start of every callback, with the audio it is for.
    pub(crate) fn ask(&mut self, frames: usize, rate: u32) {
        if self.given_back.swap(false, Ordering::Relaxed) {
            (self.heard, self.decided) = (None, false);
        }
        if !self.decided && self.due(frames, rate, Instant::now()) {
            #[cfg(target_os = "linux")]
            if let Err(e) = soundcraft_mix::raise_audio_priority() {
                log::info!("no realtime priority for an audio thread, so a busy computer can interrupt the sound: {e}");
            }
        }
    }

    /// True once, when the device has shown that it plays in real time.
    fn due(&mut self, frames: usize, rate: u32, now: Instant) -> bool {
        let (first, audio) = self.heard.get_or_insert((now, Duration::ZERO));
        *audio += Duration::from_secs_f64(frames as f64 / f64::from(rate.max(1)));
        if self.decided || *audio < LISTEN {
            return false;
        }
        self.decided = true;
        // Half: a buffer that fills at the start makes the first second a little short.
        now.duration_since(*first) >= LISTEN / 2
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How often 10 s of callbacks ask, `every` apart, each for 10 ms of audio.
    fn asks(every: Duration) -> usize {
        let start = Instant::now();
        let mut ask = AskOnce { heard: None, decided: false, given_back: Arc::default() };
        (0..1000).filter(|i| ask.due(480, 48_000, start + every * *i)).count()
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
            ask.ask(1, 48_000);
            assert!(ask.decided, "a dropout changes nothing");
            give_back.on_error(&BackendError.into());
            assert!(!raised(), "it is an ordinary thread again");
            ask.ask(1, 48_000);
            assert!(!ask.decided, "and listens to the device again");
        })
        .join()
        .unwrap();
    }

    #[test]
    fn a_thread_asks_once_and_only_when_its_device_plays_in_real_time() {
        assert_eq!(asks(Duration::from_millis(10)), 1);
        assert_eq!(asks(Duration::from_micros(20)), 0, "a device that never waits");
    }
}
