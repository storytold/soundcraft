//! MIDI Machine Control: the messages that arm tracks of an external recorder and run it with the session.

use soundcraft_time::Timecode;

use crate::sync::CodeRate;

/// The device number every machine answers to.
pub const ALL_DEVICES: u8 = 127;
/// The most tracks one machine has here.
pub const MOST_TRACKS: usize = 64;

/// What a machine is told.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Order {
    Stop,
    /// Once it has got to where it was sent.
    Play,
    RecordStrobe,
    RecordExit,
}

fn message(device: u8, body: &[u8]) -> Vec<u8> {
    let mut m = vec![0xF0, 0x7F, device & 0x7F, 0x06];
    m.extend_from_slice(body);
    m.push(0xF7);
    m
}

pub fn order(device: u8, order: Order) -> Vec<u8> {
    let code = match order {
        Order::Stop => 0x01,
        Order::Play => 0x03,
        Order::RecordStrobe => 0x06,
        Order::RecordExit => 0x07,
    };
    message(device, &[code])
}

/// Sends the machine to `to`.
pub fn locate(device: u8, to: Timecode, rate: CodeRate) -> Vec<u8> {
    let rate = match rate {
        CodeRate::Fps24 => 0,
        CodeRate::Fps25 => 1,
        CodeRate::Fps30Drop => 2,
        CodeRate::Fps30 => 3,
    };
    let part = |v: i64, most: i64| u8::try_from(v.clamp(0, most)).unwrap_or(0);
    let hours = part(to.hours.rem_euclid(24), 23) | rate << 5;
    message(device, &[0x44, 0x06, 0x01, hours, part(to.minutes, 59), part(to.seconds, 59), part(to.frames, 29), 0])
}

/// Sets which of the first `tracks` tracks (from 0) are ready to record: a masked write for each byte of the machine's
/// Track Record Ready field, which leaves its other tracks alone. Track 1 is the sixth bit, after video and timecode.
pub fn arm(device: u8, tracks: usize, armed: impl Fn(usize) -> bool) -> Vec<Vec<u8>> {
    const FIRST: usize = 5;
    let mut out: Vec<(usize, u8, u8)> = Vec::new();
    for track in 0..tracks.min(MOST_TRACKS) {
        let (byte, bit) = ((track + FIRST) / 7, 1u8 << ((track + FIRST) % 7));
        if out.last().is_none_or(|l| l.0 != byte) {
            out.push((byte, 0, 0));
        }
        if let Some((_, mask, data)) = out.last_mut() {
            *mask |= bit;
            *data |= if armed(track) { bit } else { 0 };
        }
    }
    out.into_iter().map(|(byte, mask, data)| message(device, &[0x41, 0x04, 0x4F, u8::try_from(byte).unwrap_or(0), mask, data])).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_are_as_the_machine_control_standard_has_them() {
        assert_eq!(order(ALL_DEVICES, Order::Play), [0xF0, 0x7F, 0x7F, 0x06, 0x03, 0xF7]);
        assert_eq!(order(3, Order::RecordStrobe), [0xF0, 0x7F, 0x03, 0x06, 0x06, 0xF7]);
        let at = Timecode { hours: 1, minutes: 2, seconds: 3, frames: 4, negative: false };
        assert_eq!(locate(127, at, CodeRate::Fps25), [0xF0, 0x7F, 0x7F, 0x06, 0x44, 0x06, 0x01, 0x21, 2, 3, 4, 0, 0xF7]);
    }

    #[test]
    fn tracks_are_armed_by_their_bit_and_others_left_alone() {
        // Tracks 1 and 2 are the last two bits of the first byte, 3 the first of the second.
        let m = arm(127, 3, |t| t != 1);
        assert_eq!(
            m,
            [vec![0xF0, 0x7F, 0x7F, 0x06, 0x41, 0x04, 0x4F, 0, 0x60, 0x20, 0xF7], vec![0xF0, 0x7F, 0x7F, 0x06, 0x41, 0x04, 0x4F, 1, 1, 1, 0xF7]]
        );
        let all = arm(0, 24, |_| true);
        assert_eq!(all.iter().map(|m| m[8].count_ones()).sum::<u32>(), 24);
        assert!(all.iter().flatten().filter(|b| **b != 0xF0 && **b != 0xF7).all(|b| *b < 0x80));
    }
}
