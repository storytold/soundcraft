//! How a stream's thread is woken, and the arithmetic of the timer-driven mode and of the render
//! queue the probe measures. Pure code, so it is tested on every platform.
//!
//! SoundCraft's streams are event-driven ([`Drive::Event`]). [`Drive::Poll`] is a diagnostic for
//! the latency probe (#1942): an exclusive stream initialised without
//! `AUDCLNT_STREAMFLAGS_EVENTCALLBACK`, as Microsoft documents it:
//! - `IAudioClient::Initialize`: "If the AUDCLNT_STREAMFLAGS_EVENTCALLBACK stream flag is set and
//!   AUDCLNT_SHAREMODE_EXCLUSIVE is set as the ShareMode, then hnsPeriodicity must be nonzero and
//!   equal to hnsBufferDuration"; without the flag the buffer duration is the client's choice
//!   ("the method allocates a buffer that is a least this large"). The probe asks for one period.
//!   <https://learn.microsoft.com/en-us/windows/win32/api/audioclient/nf-audioclient-iaudioclient-initialize>
//! - `IAudioClient::GetCurrentPadding`: "For an exclusive-mode rendering or capture stream that was
//!   not initialized with the AUDCLNT_STREAMFLAGS_EVENTCALLBACK flag, the client can use the
//!   padding value … for an exclusive-mode rendering stream, the padding value specifies the
//!   number of audio frames that are queued up to play in the endpoint buffer … the client can
//!   calculate the amount of available space in the buffer by subtracting the padding value from
//!   the buffer length" ([`room`]).
//!   <https://learn.microsoft.com/en-us/windows/win32/api/audioclient/nf-audioclient-iaudioclient-getcurrentpadding>
//! - "Rendering a Stream" (the timer-driven example): fill the buffer before `Start`, then sleep
//!   for half the buffer duration, read the padding and write the frames it leaves free
//!   ([`poll_interval_hns`]); "Capturing a Stream" likewise sleeps half the buffer duration and
//!   reads every packet `GetNextPacketSize` reports.
//!   <https://learn.microsoft.com/en-us/windows/win32/coreaudio/rendering-a-stream>,
//!   <https://learn.microsoft.com/en-us/windows/win32/coreaudio/capturing-a-stream>
//!
//! The render queue ([`queue_frames`]) follows `IAudioClock::GetPosition`: the device position "is
//! the stream position of the sample that is currently playing through the speakers (for a
//! rendering stream)", in units of `GetFrequency` (seconds = position / frequency), with the QPC
//! time (100 ns) at which the device read it.
//! <https://learn.microsoft.com/en-us/windows/win32/api/audioclient/nf-audioclient-iaudioclock-getposition>

/// How a stream's thread is woken for each pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Drive {
    /// `AUDCLNT_STREAMFLAGS_EVENTCALLBACK`: the device signals an event each period. What
    /// SoundCraft opens.
    #[default]
    Event,
    /// Timer-driven (exclusive mode only, a probe diagnostic): no event flag, the buffer one
    /// period, the thread sleeps half the buffer and moves what the padding allows.
    Poll,
}

impl Drive {
    /// The drive as the probe's arguments and output name it.
    pub fn name(self) -> &'static str {
        match self {
            Drive::Event => "event",
            Drive::Poll => "poll",
        }
    }

    /// `event` or `poll`.
    pub fn from_name(s: &str) -> Option<Drive> {
        match s.trim().to_ascii_lowercase().as_str() {
            "event" => Some(Drive::Event),
            "poll" | "timer" => Some(Drive::Poll),
            _ => None,
        }
    }
}

/// The frames a timer-driven render pass may write: the buffer less the padding still queued (0
/// when the padding reads as more than the buffer).
pub fn room(buffer_frames: u32, padding_frames: u32) -> u32 {
    buffer_frames.saturating_sub(padding_frames)
}

/// How long a timer-driven pass sleeps: half the buffer's duration, in 100 ns units (at least
/// 1 ms's tenth, so a zero rate or buffer can't spin).
pub fn poll_interval_hns(buffer_frames: u32, rate: u32) -> u64 {
    if rate == 0 {
        return 10_000;
    }
    (u64::from(buffer_frames) * 10_000_000 / u64::from(rate) / 2).max(1_000)
}

/// The frames the device side holds: `written` (every frame released to the render buffer, the
/// silent prefill included) less those it has played by `now` (100 ns QPC). `position` /
/// `frequency` is the play position in seconds as `IAudioClock::GetPosition` read it at
/// `position_qpc`; it is carried forward to `now` at `rate`. `None` before the device has started
/// playing (position 0) or when the clock has no frequency.
pub fn queue_frames(written: u64, (position, frequency, position_qpc): (u64, u64, u64), rate: u32, now: u64) -> Option<i64> {
    if frequency == 0 || position == 0 {
        return None;
    }
    let rate = f64::from(rate);
    let played = position as f64 * rate / frequency as f64 + now.saturating_sub(position_qpc) as f64 * rate / 1e7;
    Some((written as f64 - played).round() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drives_parse_by_name() {
        assert_eq!(Drive::from_name("event"), Some(Drive::Event));
        assert_eq!(Drive::from_name("Poll"), Some(Drive::Poll));
        assert_eq!(Drive::from_name(" timer "), Some(Drive::Poll));
        assert_eq!(Drive::from_name("push"), None);
        assert_eq!(Drive::default(), Drive::Event, "SoundCraft's streams stay event-driven");
        for d in [Drive::Event, Drive::Poll] {
            assert_eq!(Drive::from_name(d.name()), Some(d));
        }
    }

    /// A poll pass writes the buffer less what is still queued, never a negative count.
    #[test]
    fn a_poll_pass_writes_what_the_padding_leaves() {
        assert_eq!(room(144, 0), 144, "drained: the whole buffer");
        assert_eq!(room(144, 144), 0, "full: nothing");
        assert_eq!(room(480, 200), 280);
        assert_eq!(room(144, 300), 0, "padding above the buffer reads as full");
    }

    /// The sleep is half the buffer: 1.5 ms at 144 frames, 5 ms at 480 (48 kHz).
    #[test]
    fn a_poll_pass_sleeps_half_the_buffer() {
        assert_eq!(poll_interval_hns(144, 48_000), 15_000);
        assert_eq!(poll_interval_hns(480, 48_000), 50_000);
        assert_eq!(poll_interval_hns(441, 44_100), 50_000);
        assert_eq!(poll_interval_hns(0, 48_000), 1_000, "never a zero sleep");
        assert_eq!(poll_interval_hns(480, 0), 10_000);
    }

    /// The queue is what was written less what has played: the position in the clock's own
    /// units (frames or bytes), carried forward from the QPC time it was read.
    #[test]
    fn the_render_queue_is_written_less_played() {
        // Frequency in frames/s: 48_000 played at the reading, read now.
        assert_eq!(queue_frames(60_830, (48_000, 48_000, 5_000_000), 48_000, 5_000_000), Some(12_830));
        // Frequency in bytes/s (2 ch × 3 bytes): the same position as bytes.
        assert_eq!(queue_frames(60_830, (288_000, 288_000, 5_000_000), 48_000, 5_000_000), Some(12_830));
        // Read 1 ms before now: 48 more frames played since.
        assert_eq!(queue_frames(60_830, (48_000, 48_000, 5_000_000), 48_000, 5_010_000), Some(12_782));
        assert_eq!(queue_frames(1_000, (0, 48_000, 0), 48_000, 0), None, "not playing yet");
        assert_eq!(queue_frames(1_000, (10, 0, 0), 48_000, 0), None, "no frequency");
    }
}
