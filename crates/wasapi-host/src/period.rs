//! The exclusive-mode period: which periods to ask `Initialize` for, in order, for the buffer the
//! Playback Engine chose. Pure code, so it is tested on every platform.
//!
//! In exclusive event-driven mode the endpoint buffer is one period, so the period is the
//! hardware buffer and sets the stream's latency. The chosen buffer (in frames) is asked for
//! first, but never below the device's minimum period (`GetDevicePeriod`). A driver that refuses
//! it (`AUDCLNT_E_INVALID_DEVICE_PERIOD`, or a buffer it can't build) is asked for the next larger
//! period, up to the device's default period: so the stream runs at the smallest period at or
//! above the chosen one that the driver takes, and the caller reports that one, not the one asked
//! for.

use crate::format::{frames_to_hns, hns_to_frames};

/// What `GetDevicePeriod` answers, in 100 ns units.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DevicePeriod {
    /// The default period: what a stream gets when it asks for none.
    pub default_hns: i64,
    /// The smallest period the device takes in exclusive mode.
    pub min_hns: i64,
}

/// Buffer sizes tried on the way up from a refused period (with the minimum period's multiples):
/// the sizes the Playback Engine offers.
const STEPS: [u32; 7] = [32, 64, 128, 256, 512, 1024, 2048];
/// At most this many multiples of the minimum period are tried, so an odd driver can't make the
/// open take long.
const MAX_MULTIPLES: i64 = 32;

impl DevicePeriod {
    /// The minimum and default periods as frames at `rate`.
    pub fn frames(&self, rate: u32) -> (u32, u32) {
        (hns_to_frames(self.min_hns, rate), hns_to_frames(self.default_hns, rate))
    }

    /// The periods to ask for, in order, for a buffer of `want` frames at `rate` (`None`: the
    /// device default). The first is the chosen buffer, raised to the minimum period when it is
    /// below it; when the driver refuses one, the next is the next larger period (a standard
    /// buffer size or a multiple of the minimum period), up to the default period, which is last.
    /// A chosen buffer above the default period is asked for as it is, then the default.
    pub fn candidates(&self, want: Option<u32>, rate: u32) -> Vec<i64> {
        let default = self.default_hns.max(0);
        let min = if self.min_hns > 0 { self.min_hns.min(default.max(1)) } else { 0 };
        let Some(want) = want.filter(|_| rate > 0) else { return vec![default] };
        // Below the minimum, the minimum as whole frames: the period of the frames the stream
        // will report, so a second stream asked for those frames (the input, for the frames the
        // output runs at) asks for exactly the same period.
        let first = frames_to_hns(want, rate).max(whole_frames(min, rate));
        let mut out = vec![first];
        if first < default {
            let multiples = (min > 0).then(|| (2..=MAX_MULTIPLES).map(|k| whole_frames(k * min, rate))).into_iter().flatten();
            let mut between: Vec<i64> =
                STEPS.iter().map(|&f| frames_to_hns(f, rate)).chain(multiples).filter(|&p| p > first && p < default).collect();
            between.sort_unstable();
            // Two periods of the same frame count are one buffer to the driver.
            between.dedup_by_key(|p| hns_to_frames(*p, rate));
            out.extend(between.into_iter().filter(|&p| hns_to_frames(p, rate) != hns_to_frames(first, rate)));
        }
        if !out.contains(&default) {
            out.push(default);
        }
        out
    }
}

/// `hns` as whole frames at `rate`, as a period: the nearest frame, or the one above it when the
/// nearest frame's period ([`frames_to_hns`]) is below `hns`. Never below `hns`, and the period
/// [`frames_to_hns`] gives for those frames. `GetDevicePeriod` rounds to 100 ns, so a minimum of
/// exactly 128 frames (26667 at 48 kHz, 128.0016 frames) stays 128, not 129.
fn whole_frames(hns: i64, rate: u32) -> i64 {
    if hns <= 0 || rate == 0 {
        return hns.max(0);
    }
    let nearest = hns_to_frames(hns, rate);
    let frames = if frames_to_hns(nearest, rate) < hns { nearest.saturating_add(1) } else { nearest };
    frames_to_hns(frames, rate).max(hns)
}

/// `AUDCLNT_E_BUFFER_SIZE_ERROR`: the buffer duration is out of range for the device.
pub const AUDCLNT_E_BUFFER_SIZE_ERROR: u32 = 0x8889_0016;
/// `AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED`: the buffer isn't aligned; `GetBufferSize` names one that is.
pub const AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED: u32 = 0x8889_0019;
/// `AUDCLNT_E_INVALID_DEVICE_PERIOD`: the device doesn't take this period.
pub const AUDCLNT_E_INVALID_DEVICE_PERIOD: u32 = 0x8889_0020;
/// `AUDCLNT_E_ENDPOINT_CREATE_FAILED`: the driver could not build the endpoint buffer (what some
/// USB drivers answer a period too small for them with).
pub const AUDCLNT_E_ENDPOINT_CREATE_FAILED: u32 = 0x8889_000F;
/// `E_INVALIDARG`, which some drivers answer an unusable period with.
pub const E_INVALIDARG: u32 = 0x8007_0057;

/// Whether `Initialize`'s HRESULT refuses the period rather than the format or the device, so a
/// larger period may still open the same format.
pub fn refuses_period(hresult: u32) -> bool {
    matches!(
        hresult,
        AUDCLNT_E_BUFFER_SIZE_ERROR
            | AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED
            | AUDCLNT_E_INVALID_DEVICE_PERIOD
            | AUDCLNT_E_ENDPOINT_CREATE_FAILED
            | E_INVALIDARG
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The TASCAM Model 12's periods in round 1: default 10 ms (480 frames at 48 kHz); the
    /// minimum here is the common 3 ms.
    const MODEL12: DevicePeriod = DevicePeriod { default_hns: 100_000, min_hns: 30_000 };
    const RATE: u32 = 48_000;

    fn frames(periods: &[i64]) -> Vec<u32> {
        periods.iter().map(|&p| hns_to_frames(p, RATE)).collect()
    }

    /// A chosen buffer between the minimum and the default period is asked for first, as it is.
    #[test]
    fn the_chosen_buffer_is_asked_for_first() {
        for want in [144, 256, 300] {
            assert_eq!(frames(&MODEL12.candidates(Some(want), RATE))[0], want);
        }
    }

    /// Below the minimum period the first request is the minimum, never less.
    #[test]
    fn a_buffer_below_the_minimum_is_raised_to_it() {
        let c = MODEL12.candidates(Some(64), RATE);
        assert_eq!(c[0], MODEL12.min_hns);
        assert!(c.iter().all(|&p| p >= MODEL12.min_hns), "{:?}", frames(&c));
    }

    /// A buffer raised to the minimum asks for the minimum as whole frames, so the input, which
    /// asks for the frames the output runs at, asks for exactly the output's period (a minimum
    /// of 2.9 ms is 139.2 frames: both ask for 140 frames' period, never 2.9 ms and 140 frames).
    #[test]
    fn a_raised_buffer_asks_for_the_period_of_its_frames() {
        let odd = DevicePeriod { default_hns: 100_000, min_hns: 29_000 };
        for want in [32, 64, 128] {
            let c = odd.candidates(Some(want), RATE);
            let running = hns_to_frames(c[0], RATE);
            assert!(c[0] >= odd.min_hns, "{want}: never below the minimum");
            assert_eq!(odd.candidates(Some(running), RATE)[0], c[0], "{want}: the input asks for the output's period");
            assert!(c.iter().all(|&p| frames_to_hns(hns_to_frames(p, RATE), RATE) == p || p == odd.default_hns), "{c:?}: whole frames");
        }
        assert_eq!(hns_to_frames(odd.candidates(Some(64), RATE)[0], RATE), 140);
        assert_eq!(MODEL12.candidates(Some(128), RATE)[0], MODEL12.candidates(Some(144), RATE)[0], "3 ms is 144 frames exactly");
    }

    /// After a refusal the periods only grow, never repeat a buffer, and end at the default.
    #[test]
    fn a_refused_period_steps_up_to_the_default() {
        for want in [32, 64, 128, 144, 200, 256] {
            let c = MODEL12.candidates(Some(want), RATE);
            let f = frames(&c);
            assert!(f.windows(2).all(|w| w[0] < w[1]), "{want}: {f:?} must grow");
            assert_eq!(c.last(), Some(&MODEL12.default_hns), "{want}: the default comes last");
            assert!(f.len() > 2, "{want}: there are steps between the request and the default: {f:?}");
        }
        // The standard sizes are among the steps: 256 after a refused 144.
        assert!(frames(&MODEL12.candidates(Some(144), RATE)).contains(&256));
    }

    /// No buffer chosen: the default period, as before.
    #[test]
    fn no_choice_asks_for_the_default_period() {
        assert_eq!(MODEL12.candidates(None, RATE), [MODEL12.default_hns]);
        assert_eq!(MODEL12.candidates(Some(480), RATE), [MODEL12.default_hns], "480 frames is the default");
    }

    /// A buffer above the default period is asked for as it is, then the default.
    #[test]
    fn a_buffer_above_the_default_falls_back_to_the_default() {
        let c = MODEL12.candidates(Some(1024), RATE);
        assert_eq!(frames(&c), [1024, 480]);
    }

    /// A minimum that is whole frames, rounded to 100 ns by `GetDevicePeriod` (128 frames at
    /// 48 kHz is 26666.67, reported as 26667), is asked for as those frames, not one more.
    #[test]
    fn a_minimum_of_whole_frames_is_not_raised_by_a_frame() {
        let c = DevicePeriod { default_hns: 100_000, min_hns: 26_667 }.candidates(Some(64), RATE);
        assert_eq!(hns_to_frames(c[0], RATE), 128);
        let c = DevicePeriod { default_hns: 100_000, min_hns: 29_025 }.candidates(Some(64), 44_100);
        assert_eq!(hns_to_frames(c[0], 44_100), 128, "29025 at 44.1 kHz");
    }

    /// Periods convert back to the frames they were asked for at 44.1 kHz too.
    #[test]
    fn periods_cover_the_frames_at_44100() {
        let c = MODEL12.candidates(Some(128), 44_100);
        assert_eq!(hns_to_frames(c[0], 44_100), 133, "the minimum, 3 ms at 44.1 kHz (132.3 frames), as whole frames");
        let c = DevicePeriod { default_hns: 100_000, min_hns: 10_000 }.candidates(Some(128), 44_100);
        assert_eq!(hns_to_frames(c[0], 44_100), 128);
    }

    /// A driver that reports no minimum, or one above the default, still gets a sane order.
    #[test]
    fn odd_device_periods_still_end_at_the_default() {
        let none = DevicePeriod { default_hns: 100_000, min_hns: 0 }.candidates(Some(64), RATE);
        assert_eq!(frames(&none)[0], 64);
        assert_eq!(none.last(), Some(&100_000));
        let inverted = DevicePeriod { default_hns: 100_000, min_hns: 200_000 }.candidates(Some(64), RATE);
        assert_eq!(inverted, [100_000], "the minimum can't exceed the default");
    }

    /// Only a period refusal steps up; a format or device refusal moves on to the next format.
    #[test]
    fn only_a_period_refusal_steps_up() {
        assert!(refuses_period(AUDCLNT_E_INVALID_DEVICE_PERIOD));
        assert!(refuses_period(AUDCLNT_E_BUFFER_SIZE_ERROR));
        assert!(refuses_period(AUDCLNT_E_ENDPOINT_CREATE_FAILED));
        assert!(!refuses_period(0x8889_0008), "AUDCLNT_E_UNSUPPORTED_FORMAT");
        assert!(!refuses_period(0x8889_000E), "AUDCLNT_E_EXCLUSIVE_MODE_NOT_ALLOWED");
        assert!(!refuses_period(0x8889_000A), "AUDCLNT_E_DEVICE_IN_USE");
    }
}
