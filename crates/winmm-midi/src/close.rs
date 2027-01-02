//! When a WinMM input handle is closed, and when what its callback uses may be freed.
//!
//! The WinMM rules this follows (Microsoft's `midiInReset`, `midiInUnprepareHeader`,
//! `midiInClose` and `MidiInProc` documentation):
//!
//! - `midiInReset` stops input and gives every queued buffer back, marked done, through the
//!   callback; `midiInUnprepareHeader` and `midiInClose` fail with `MIDIERR_STILLPLAYING` while
//!   a buffer is still queued.
//! - Once `midiInClose` succeeds, the callback gets `MIM_CLOSE`, its last message.
//! - A device that went away may answer `midiInReset` with an error and keep its buffers.
//!
//! The calls go through [`Handle`], so the decisions can be checked without WinMM.

/// `MMSYSERR_NOERROR`.
pub(crate) const NO_ERROR: u32 = 0;
/// `MIDIERR_STILLPLAYING`: the driver still holds buffers queued on the handle.
pub(crate) const STILL_PLAYING: u32 = 65;

/// The WinMM calls on one open input handle, and what its callback has seen.
pub(crate) trait Handle {
    fn stop(&mut self) -> u32;
    fn reset(&mut self) -> u32;
    /// Whether the driver gave buffer `index` back (or never had it).
    fn returned(&self, index: usize) -> bool;
    fn unprepare(&mut self, index: usize) -> u32;
    fn close(&mut self) -> u32;
    /// Whether the callback got `MIM_CLOSE`.
    fn close_seen(&self) -> bool;
    /// Let the driver's thread run for a moment.
    fn pause(&mut self);
}

/// How long closing tries.
pub(crate) struct Limits {
    /// Rounds of reset, unprepare and close.
    pub(crate) rounds: u32,
    /// Pauses spent waiting for buffers (each round) and for `MIM_CLOSE`.
    pub(crate) pauses: u32,
}

/// What closing came to.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Closed {
    /// The handle is closed, every buffer is back and the callback will not be called again:
    /// what it uses may be freed.
    Clean,
    /// Keep what the callback uses for good: it may still be called, or the driver may still
    /// write into a buffer.
    Keep(Stuck),
}

/// Why closing did not end clean.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Stuck {
    /// `midiInClose` kept failing (its last result): the handle is still open.
    Open(u32),
    /// The handle is closed, but this many buffers could not be unprepared.
    Buffers(usize),
    /// The handle is closed, but `MIM_CLOSE` did not come.
    NoCloseNotice,
}

/// Close `handle`, on which `buffers` buffers were prepared, and say whether what its callback
/// uses may be freed.
pub(crate) fn close(handle: &mut impl Handle, buffers: usize, limits: &Limits) -> Closed {
    // A device that went away answers these with an error; closing goes on regardless.
    handle.stop();
    handle.reset();
    let mut prepared: Vec<usize> = (0..buffers).collect();
    let mut result = STILL_PLAYING;
    for round in 0..limits.rounds.max(1) {
        if round > 0 {
            // The driver still held buffers: ask for them again.
            handle.reset();
        }
        wait(handle, limits.pauses, |h| prepared.iter().all(|&i| h.returned(i)));
        prepared.retain(|&i| handle.unprepare(i) != NO_ERROR);
        result = handle.close();
        if result != STILL_PLAYING {
            break;
        }
    }
    if result != NO_ERROR {
        return Closed::Keep(Stuck::Open(result));
    }
    if !prepared.is_empty() {
        return Closed::Keep(Stuck::Buffers(prepared.len()));
    }
    if !wait(handle, limits.pauses, |h| h.close_seen()) {
        return Closed::Keep(Stuck::NoCloseNotice);
    }
    Closed::Clean
}

/// Pause until `done` holds, at most `pauses` times; whether it held.
fn wait<H: Handle>(handle: &mut H, pauses: u32, done: impl Fn(&H) -> bool) -> bool {
    for _ in 0..pauses {
        if done(handle) {
            return true;
        }
        handle.pause();
    }
    done(handle)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A WinMM input handle as a device that behaves well, or one that went away with buffers
    /// queued, would answer.
    #[derive(Default)]
    struct Fake {
        /// Buffers the driver still holds.
        queued: Vec<usize>,
        /// Resets that give nothing back before one that does (`None`: none ever does).
        resets_to_return: Option<u32>,
        /// Whether a successful close is followed by `MIM_CLOSE`.
        notices_close: bool,
        resets: u32,
        closes: u32,
        pauses: u32,
        closed: bool,
        /// Calls after the handle was closed.
        used_after_close: bool,
    }

    impl Fake {
        fn well_behaved(buffers: usize) -> Fake {
            Fake { queued: (0..buffers).collect(), resets_to_return: Some(0), notices_close: true, ..Fake::default() }
        }
        fn device_gone(buffers: usize) -> Fake {
            Fake { queued: (0..buffers).collect(), resets_to_return: None, notices_close: true, ..Fake::default() }
        }
        fn touch(&mut self) {
            self.used_after_close |= self.closed;
        }
    }

    impl Handle for Fake {
        fn stop(&mut self) -> u32 {
            self.touch();
            NO_ERROR
        }
        fn reset(&mut self) -> u32 {
            self.touch();
            self.resets += 1;
            match self.resets_to_return {
                Some(n) if self.resets > n => {
                    self.queued.clear();
                    NO_ERROR
                }
                // A vanished device: `MMSYSERR_NODRIVER`.
                _ => 6,
            }
        }
        fn returned(&self, index: usize) -> bool {
            !self.queued.contains(&index)
        }
        fn unprepare(&mut self, index: usize) -> u32 {
            self.touch();
            if self.queued.contains(&index) { STILL_PLAYING } else { NO_ERROR }
        }
        fn close(&mut self) -> u32 {
            self.touch();
            self.closes += 1;
            if self.queued.is_empty() {
                self.closed = true;
                NO_ERROR
            } else {
                STILL_PLAYING
            }
        }
        fn close_seen(&self) -> bool {
            self.closed && self.notices_close
        }
        fn pause(&mut self) {
            self.pauses += 1;
        }
    }

    const LIMITS: Limits = Limits { rounds: 4, pauses: 10 };

    #[test]
    fn a_handle_whose_buffers_come_back_closes_clean_at_once() {
        for buffers in [0, 4] {
            let mut h = Fake::well_behaved(buffers);
            assert_eq!(close(&mut h, buffers, &LIMITS), Closed::Clean);
            assert_eq!(h.closes, 1, "no second try was needed");
            assert!(!h.used_after_close);
        }
    }

    #[test]
    fn a_handle_without_buffers_closes_although_its_device_is_gone() {
        // The device went away: stop and reset fail, but nothing is queued, so close succeeds.
        let mut h = Fake::device_gone(0);
        assert_eq!(close(&mut h, 0, &LIMITS), Closed::Clean);
        assert!(!h.used_after_close);
    }

    #[test]
    fn buffers_that_come_back_late_are_asked_for_again_and_the_handle_still_closes() {
        let mut h = Fake { resets_to_return: Some(2), ..Fake::well_behaved(4) };
        assert_eq!(close(&mut h, 4, &LIMITS), Closed::Clean);
        assert!(h.resets > 2, "reset was tried again");
        assert!(h.closes > 1, "close was tried again after it found buffers queued");
        assert!(h.closed && !h.used_after_close);
    }

    #[test]
    fn a_handle_that_never_gives_its_buffers_back_is_kept_and_closing_ends() {
        let mut h = Fake::device_gone(4);
        assert_eq!(close(&mut h, 4, &LIMITS), Closed::Keep(Stuck::Open(STILL_PLAYING)));
        assert!(!h.closed, "the handle is still open, so its callback context must stay");
        assert!(h.closes > 1, "close was tried more than once");
        assert!(h.closes <= LIMITS.rounds && h.pauses <= LIMITS.rounds * LIMITS.pauses, "and it gave up");
    }

    #[test]
    fn a_buffer_queued_again_after_the_reset_keeps_the_handle_open() {
        /// Gives every buffer back at the reset, but has one queued again right after, as a
        /// requeue that was not stopped before closing would.
        struct Requeued(Fake);
        impl Handle for Requeued {
            fn stop(&mut self) -> u32 {
                self.0.stop()
            }
            fn reset(&mut self) -> u32 {
                let r = self.0.reset();
                self.0.queued.push(0);
                r
            }
            fn returned(&self, index: usize) -> bool {
                self.0.returned(index)
            }
            fn unprepare(&mut self, index: usize) -> u32 {
                self.0.unprepare(index)
            }
            fn close(&mut self) -> u32 {
                self.0.close()
            }
            fn close_seen(&self) -> bool {
                self.0.close_seen()
            }
            fn pause(&mut self) {
                self.0.pause();
            }
        }
        // Why `Input`'s Drop stops and joins the requeue thread before closing: a buffer added
        // after the reset holds the handle open (MIDIERR_STILLPLAYING) and its memory is kept.
        let mut h = Requeued(Fake::well_behaved(4));
        assert_eq!(close(&mut h, 4, &LIMITS), Closed::Keep(Stuck::Open(STILL_PLAYING)));
        assert!(!h.0.closed);
    }

    #[test]
    fn a_closed_handle_is_kept_until_its_last_callback_has_come() {
        let mut h = Fake { notices_close: false, ..Fake::well_behaved(4) };
        assert_eq!(close(&mut h, 4, &LIMITS), Closed::Keep(Stuck::NoCloseNotice));
        assert!(h.closed && !h.used_after_close);
        assert!(h.pauses <= LIMITS.pauses, "the wait for it is bounded");
    }

    #[test]
    fn a_buffer_that_cannot_be_unprepared_keeps_the_memory_though_the_handle_closed() {
        /// Closes, but one buffer's unprepare fails with something other than "still queued".
        struct Odd(Fake);
        impl Handle for Odd {
            fn stop(&mut self) -> u32 {
                self.0.stop()
            }
            fn reset(&mut self) -> u32 {
                self.0.reset()
            }
            fn returned(&self, index: usize) -> bool {
                self.0.returned(index)
            }
            fn unprepare(&mut self, index: usize) -> u32 {
                if index == 1 { 5 } else { self.0.unprepare(index) }
            }
            fn close(&mut self) -> u32 {
                self.0.close()
            }
            fn close_seen(&self) -> bool {
                self.0.close_seen()
            }
            fn pause(&mut self) {
                self.0.pause();
            }
        }
        let mut h = Odd(Fake::well_behaved(4));
        assert_eq!(close(&mut h, 4, &LIMITS), Closed::Keep(Stuck::Buffers(1)));
        assert!(h.0.closed);
    }
}
