use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// How much audio goes by before a stream's thread asks for realtime priority.
const LISTEN: Duration = Duration::from_secs(1);

/// How often the thread must have slept by then. Few: the largest buffers come only five or six
/// times a second, and the first ones fill the device. A device that never waits has none.
const SLEEPS: u64 = 3;

/// Asks for realtime priority for an audio thread, once, from its callback (the thread belongs to
/// the audio system). On Linux; elsewhere cpal or the system sees to it.
///
/// First it listens for a second of audio. A device that takes that much at once never lets its
/// thread sleep (ALSA's null device, also as the system's default), and at realtime priority such a
/// thread would keep other programs off its processor. It stays as it is. How often the thread went
/// to sleep tells the two apart, not any time: a heavy session, or other programs on the same
/// processor, leave a device that does wait little time to wait in, and take time on one that
/// doesn't. A device that breaks later gives the priority back ([`GiveBack`]), and is listened to
/// again.
pub(crate) struct AskOnce {
    /// The audio since the first callback.
    heard: Duration,
    /// How often the thread had slept at the first callback.
    slept: Option<u64>,
    decided: bool,
    given_back: Arc<AtomicBool>,
}

/// For the stream's error callback. cpal calls it over and over, without a pause, while an ALSA
/// device stays broken, so a thread that kept realtime priority would keep other programs off its
/// processor until the stream is closed.
pub(crate) struct GiveBack(Arc<AtomicBool>);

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
        let ask = AskOnce { heard: Duration::ZERO, slept: None, decided: cfg!(not(target_os = "linux")), given_back: Arc::clone(&given_back) };
        (ask, GiveBack(given_back))
    }

    /// Called at the start of every callback, with the audio it is for.
    pub(crate) fn ask(&mut self, frames: usize, rate: u32) {
        if self.given_back.swap(false, Ordering::Relaxed) {
            (self.heard, self.slept, self.decided) = (Duration::ZERO, None, false);
        }
        if !self.decided && self.due(frames, rate, times_slept) {
            #[cfg(target_os = "linux")]
            if let Err(e) = soundcraft_mix::raise_audio_priority() {
                log::info!("no realtime priority for an audio thread, so a busy computer can interrupt the sound: {e}");
            }
        }
    }

    /// True once, when the device has let its thread sleep. `slept` is only called twice: for the
    /// first callback, and when the second is over.
    fn due(&mut self, frames: usize, rate: u32, slept: impl Fn() -> u64) -> bool {
        let before = *self.slept.get_or_insert_with(&slept);
        self.heard += Duration::from_secs_f64(frames as f64 / f64::from(rate.max(1)));
        if self.decided || self.heard < LISTEN {
            return false;
        }
        self.decided = true;
        slept().saturating_sub(before) >= SLEEPS
    }
}

/// How often the calling thread has gone to sleep of its own accord, from Linux; being interrupted
/// by other programs doesn't count. No allocation. 0 where Linux doesn't say, and then nothing is
/// asked for.
fn times_slept() -> u64 {
    use std::io::Read;
    let mut text = [0; 4096];
    let Ok(n) = std::fs::File::open("/proc/thread-self/status").and_then(|mut f| f.read(&mut text)) else { return 0 };
    let line = text.get(..n).and_then(|text| text.split(|b| *b == b'\n').find_map(|line| line.strip_prefix(b"voluntary_ctxt_switches:")));
    line.and_then(|count| std::str::from_utf8(count).ok()?.trim().parse().ok()).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How often 10 s of callbacks with `frames` each ask, when the thread sleeps before every one in `every`.
    fn asks(frames: usize, every: u64) -> usize {
        let mut ask = AskOnce { heard: Duration::ZERO, slept: None, decided: false, given_back: Arc::default() };
        (0..480_000 / frames as u64).filter(|i| ask.due(frames, 48_000, || 7 + i / every)).count()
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

    /// An error before the first second is over: nothing was raised yet, and the time until the device works again
    /// says nothing about it.
    #[test]
    #[cfg(target_os = "linux")]
    fn a_device_that_breaks_while_it_is_listened_to_is_listened_to_from_the_start() {
        let (mut ask, give_back) = AskOnce::new();
        ask.ask(43_200, 48_000);
        give_back.on_error(&cpal::ErrorKind::BackendError.into());
        ask.ask(4_800, 48_000);
        assert_eq!(ask.heard, Duration::from_millis(100));
        assert!(!ask.decided);
    }

    #[test]
    fn a_thread_asks_once_and_only_when_its_device_lets_it_sleep() {
        const NEVER: u64 = u64::MAX;
        for frames in [64, 480, 8192] {
            assert_eq!(asks(frames, 1), 1, "{frames}");
            assert_eq!(asks(frames, NEVER), 0, "{frames}");
        }
        assert_eq!(asks(480, 20), 1, "a heavy session sleeps only now and then");
        assert_eq!(asks(1, NEVER), 0, "a device that takes one frame at a time and never waits");
    }

    /// The rest of the rule stands on what Linux says about the thread.
    #[test]
    #[cfg(target_os = "linux")]
    fn sleeping_is_counted_for_the_calling_thread() {
        std::thread::spawn(|| {
            let before = times_slept();
            (0..5).for_each(|_| std::thread::sleep(Duration::from_millis(1)));
            assert!(times_slept() >= before + 5);
        })
        .join()
        .unwrap();
    }
}
