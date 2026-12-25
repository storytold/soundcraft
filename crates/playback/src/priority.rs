use std::time::{Duration, Instant};

/// How much audio goes by before a stream's thread asks for realtime priority.
const LISTEN: Duration = Duration::from_secs(1);

/// Asks for realtime priority for an audio thread, once, from its callback (the thread belongs to
/// the audio system). On Linux; elsewhere cpal or the system sees to it.
///
/// First it listens for a second of audio. A device that takes that much at once never lets its
/// thread sleep (ALSA's null device, also as the system's default), and at realtime priority such a
/// thread would keep other programs off its processor. It stays as it is.
pub(crate) struct AskOnce {
    /// When the first callback came, and the audio since.
    heard: Option<(Instant, Duration)>,
    decided: bool,
}

impl AskOnce {
    pub(crate) fn new() -> AskOnce {
        AskOnce { heard: None, decided: cfg!(not(target_os = "linux")) }
    }

    /// Called at the start of every callback, with the audio it is for.
    pub(crate) fn ask(&mut self, frames: usize, rate: u32) {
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
        let mut ask = AskOnce { heard: None, decided: false };
        (0..1000).filter(|i| ask.due(480, 48_000, start + every * *i)).count()
    }

    #[test]
    fn a_thread_asks_once_and_only_when_its_device_plays_in_real_time() {
        assert_eq!(asks(Duration::from_millis(10)), 1);
        assert_eq!(asks(Duration::from_micros(20)), 0, "a device that never waits");
    }
}
