//! A driver may keep issuing callbacks after a USB mode change, at a fraction of its
//! configured rate. Detect that separately from a device which stops calling altogether.
use std::time::{Duration, Instant};

#[derive(Default)]
pub(crate) struct Cadence {
    previous: Option<(Instant, Duration)>,
    slow_intervals: u8,
}

impl Cadence {
    pub(crate) fn observe(&mut self, now: Instant, frames: usize, rate: u32) -> bool {
        // cpal should never report a zero rate; this runs in the callback outside
        // `guarded_block`, so ignore one instead of panicking on an infinite period.
        if rate == 0 {
            return false;
        }
        let period = Duration::from_secs_f64(frames as f64 / f64::from(rate));
        if let Some((last, expected)) = self.previous.replace((now, period)) {
            let threshold = Duration::from_millis(100).max(expected.saturating_mul(8));
            if now.duration_since(last) >= threshold {
                self.slow_intervals = self.slow_intervals.saturating_add(1);
            } else {
                self.slow_intervals = 0;
            }
        }
        self.slow_intervals >= 4
    }
}

/// The stream configurations to try, in order: `config`, then, when it asks for a fixed buffer size,
/// the same with the driver's default buffer size. The first open falls back so when the device
/// refuses the chosen size, and so does the idle reopen: a driver back from a USB mode change can
/// accept only another fixed size, and the stored one would then fail every retry.
pub(crate) fn buffer_attempts(config: cpal::StreamConfig) -> Vec<cpal::StreamConfig> {
    let mut attempts = vec![config];
    if config.buffer_size != cpal::BufferSize::Default {
        attempts.push(cpal::StreamConfig { buffer_size: cpal::BufferSize::Default, ..config });
    }
    attempts
}

pub(crate) fn recovery_due(slow: bool, playing: bool, recording: bool, pending_transport: bool, retry_at: Option<Instant>, now: Instant) -> bool {
    slow && !playing && !recording && !pending_transport && retry_at.is_none_or(|at| now >= at)
}

/// How many reopens in a row may come back slow before the idle recovery stops and leaves the
/// device to the user (Reconnect, Apply or a device change, which open a new player).
pub(crate) const SLOW_REOPEN_LIMIT: u8 = 3;

/// Reopens further apart than this are not in a row: the device ran at its rate in between.
pub(crate) const SLOW_REOPEN_WINDOW: Duration = Duration::from_secs(30);

/// What the idle recovery does about an open stream that runs slow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SlowStream {
    /// Reopen it.
    Reopen,
    /// Stop reopening and say so, once.
    GiveUp,
    /// Already given up: leave it to the user.
    LeftToUser,
}

/// Counts the idle reopens that came back slow, so a driver that stays slow after a reopen is not
/// closed and reopened every few seconds without end (as a reset is bounded by the UI's
/// `AUTO_REOPEN_GAP`).
#[derive(Default)]
pub(crate) struct SlowReopens {
    last: Option<Instant>,
    in_a_row: u8,
    given_up: bool,
}

impl SlowReopens {
    /// What to do about the open stream found slow at `now`.
    pub(crate) fn on_slow(&mut self, now: Instant) -> SlowStream {
        if self.given_up {
            return SlowStream::LeftToUser;
        }
        let recent = self.last.is_some_and(|t| now.saturating_duration_since(t) < SLOW_REOPEN_WINDOW);
        if recent && self.in_a_row >= SLOW_REOPEN_LIMIT {
            self.given_up = true;
            return SlowStream::GiveUp;
        }
        SlowStream::Reopen
    }

    /// A reopen at `now` opened the stream.
    pub(crate) fn reopened(&mut self, now: Instant) {
        let recent = self.last.is_some_and(|t| now.saturating_duration_since(t) < SLOW_REOPEN_WINDOW);
        self.in_a_row = if recent { self.in_a_row.saturating_add(1) } else { 1 };
        self.last = Some(now);
    }
}

#[cfg(all(windows, feature = "asio"))]
pub(crate) mod native {
    use super::{Cadence, Duration, Instant, SlowReopens, SlowStream, buffer_attempts, recovery_due};
    use crate::extra::Feed;
    use crate::load::LoadMeter;
    use crate::stream::{Output, ReturnedOnDrop, Source};
    use crate::{Arc, Fault, IdleRecovery, Mutex, Ordering, Player, Shared, stream};
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use std::sync::atomic::AtomicBool;

    pub(crate) struct Recovery {
        device_id: cpal::DeviceId,
        config: cpal::StreamConfig,
        format: cpal::SampleFormat,
        /// The audio state every stream of this output renders, whichever is live.
        graph: Arc<Mutex<ReturnedOnDrop>>,
        /// The mix's hardware outputs, and the further devices' feeds (see [`Output`]).
        width: usize,
        feeds: Vec<Arc<Feed>>,
        slow: Arc<AtomicBool>,
        retry_at: Option<Instant>,
        reopens: SlowReopens,
    }

    impl Recovery {
        pub(crate) fn new(
            device_id: cpal::DeviceId,
            config: cpal::StreamConfig,
            format: cpal::SampleFormat,
            state: ReturnedOnDrop,
            out: &Output,
        ) -> Self {
            Self {
                device_id,
                config,
                format,
                graph: Arc::new(Mutex::new(state)),
                width: out.width,
                feeds: out.feeds.clone(),
                slow: Arc::default(),
                retry_at: None,
                reopens: SlowReopens::default(),
            }
        }

        pub(crate) fn build(&self, device: &cpal::Device, out: &Output) -> Result<cpal::Stream, cpal::Error> {
            self.build_with(device, self.config, out)
        }

        fn build_with(&self, device: &cpal::Device, config: cpal::StreamConfig, out: &Output) -> Result<cpal::Stream, cpal::Error> {
            let slow = Arc::clone(&self.slow);
            let rate = config.sample_rate;
            let mut cadence = Cadence::default();
            // Only the live stream renders. Never wait on a retiring callback (`Source::Shared`).
            stream::build_format(device, config, self.format, Source::Shared(Arc::clone(&self.graph)), out, move |frames| {
                slow.store(cadence.observe(Instant::now(), frames, rate), Ordering::Relaxed)
            })
        }

        /// Open the stream again on the device, with the configuration it opened with or, when the
        /// driver now refuses that buffer size, its default one (see [`buffer_attempts`]); the
        /// stored configuration stays, so a later reopen tries the chosen size first again.
        fn reopen(
            &self,
            fault: &Arc<Fault>,
            shared: &Arc<Shared>,
            load: &Arc<LoadMeter>,
        ) -> Result<(cpal::Device, cpal::Stream, cpal::StreamConfig), String> {
            let out = Output {
                channels: usize::from(self.config.channels),
                rate: f64::from(self.config.sample_rate),
                fault,
                shared,
                load,
                width: self.width,
                feeds: self.feeds.clone(),
            };
            let host = cpal::host_from_id(self.device_id.host()).map_err(|e| e.to_string())?;
            let device = host.device_by_id(&self.device_id).ok_or_else(|| format!("{} is unavailable", self.device_id))?;
            let mut last = String::new();
            for config in buffer_attempts(self.config) {
                match self.build_with(&device, config, &out).and_then(|stream| stream.play().map(|()| stream)) {
                    Ok(stream) => return Ok((device, stream, config)),
                    Err(e) => {
                        log::info!("idle ASIO reopen on {} with buffer {:?} failed: {e}", self.device_id, config.buffer_size);
                        last = e.to_string();
                    }
                }
            }
            Err(last)
        }
    }

    pub(crate) fn asio_id(device: &cpal::Device) -> Option<cpal::DeviceId> {
        device.id().ok().filter(|id| id.host() == cpal::HostId::Asio)
    }

    impl Player {
        pub(crate) fn recover_idle_stream(&mut self, playing: bool, recording: bool, pending: bool, release_input: impl FnOnce()) -> IdleRecovery {
            let playing = playing || self.is_playing();
            let Some(recovery) = &mut self.asio_recovery else { return IdleRecovery::None };
            let now = Instant::now();
            if self.fault.failed.load(Ordering::Relaxed) {
                return IdleRecovery::None;
            }
            let slow = self._stream.is_none() || recovery.slow.load(Ordering::Relaxed);
            if !recovery_due(slow, playing, recording, pending, recovery.retry_at, now) {
                return IdleRecovery::None;
            }
            // A stream that is open but slow: one this recovery reopened may come back slow only
            // so many times in a row before it is left to the user (an absent device keeps being
            // looked for, every 3 s, since nothing is open to close).
            if self._stream.is_some() {
                match recovery.reopens.on_slow(now) {
                    SlowStream::Reopen => {}
                    SlowStream::GiveUp => {
                        log::warn!("Idle ASIO stream on {} stayed slow after reopening; leaving it to Reconnect", self.device_name);
                        return IdleRecovery::GaveUp;
                    }
                    SlowStream::LeftToUser => return IdleRecovery::None,
                }
            }
            // An open stream ran slow; with none open, the device was away.
            let was_open = self._stream.is_some();
            release_input();
            drop(self._stream.take());
            recovery.slow.store(false, Ordering::Relaxed);
            recovery.retry_at = Some(now + Duration::from_secs(3));
            let fault = Arc::new(Fault::default());
            match recovery.reopen(&fault, &self.shared, &self.load) {
                Ok((device, stream, config)) => {
                    recovery.reopens.reopened(now);
                    self.device_buffer_running = stream::running_buffer(&stream);
                    self._stream = Some(Box::new(stream));
                    // The buffer size it runs at now; a shared input opens with it.
                    self.device_buffer = match config.buffer_size {
                        cpal::BufferSize::Fixed(n) => Some(n),
                        cpal::BufferSize::Default => None,
                    };
                    self.fault = fault;
                    // Shared capture opens again on the reopened device.
                    self.asio_device = Some(device);
                    *self.watch.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = None;
                    *self.asio_watch.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = None;
                    log::info!("Reopened idle ASIO stream on {} after sustained slow callbacks", self.device_name);
                    if was_open { IdleRecovery::ReopenedSlow } else { IdleRecovery::Reopened }
                }
                Err(e) => {
                    log::warn!("Cannot yet reopen idle ASIO stream on {}: {e}", self.device_name);
                    IdleRecovery::Waiting
                }
            }
        }
    }
}
