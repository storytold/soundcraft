//! The four reverbs that come with Daft Mug, worked out rather than recorded: noise that dies away
//! as the sound of a plate, a hall, a stadium or an effect does, darker as it goes, with its first
//! reflections.

use crate::SampleBuffer;

/// One of them.
struct Room {
    /// Seconds to a thousandth of the level.
    decay: f32,
    /// Seconds before the first of the tail.
    before: f32,
    /// How bright it is at first and at its end, in hertz.
    bright: (f32, f32),
    /// First reflections: when, in seconds, and how loud.
    first: &'static [(f32, f32)],
    /// The tail swells up instead of dying away.
    backwards: bool,
}

const PLATE: Room = Room { decay: 1.6, before: 0.0, bright: (14_000.0, 5_000.0), first: &[], backwards: false };
const HALL: Room = Room {
    decay: 2.4,
    before: 0.022,
    bright: (9_000.0, 1_800.0),
    first: &[(0.0, 0.5), (0.011, 0.38), (0.017, 0.33), (0.026, 0.28), (0.035, 0.22), (0.047, 0.17)],
    backwards: false,
};
const STADIUM: Room = Room {
    decay: 3.8,
    before: 0.070,
    bright: (6_500.0, 1_100.0),
    first: &[(0.0, 0.35), (0.061, 0.5), (0.118, 0.42), (0.183, 0.33), (0.257, 0.24), (0.341, 0.16)],
    backwards: false,
};
const SFX: Room = Room { decay: 1.1, before: 0.0, bright: (11_000.0, 2_500.0), first: &[], backwards: true };

/// xorshift, so a session sounds the same every time.
struct Noise(u32);

impl Noise {
    fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0 as f32 / u32::MAX as f32 * 2.0 - 1.0
    }
}

/// The response of reverb `kind` (1 plate, 2 hall, 3 stadium, 4 effect) at a sample rate.
pub(super) fn response(kind: usize, sr: f64) -> Option<SampleBuffer> {
    let room = match kind {
        1 => PLATE,
        2 => HALL,
        3 => STADIUM,
        4 => SFX,
        _ => return None,
    };
    let sr = sr as f32;
    let channel = |c: u32| {
        let mut noise = Noise(0x9E37_79B9 ^ (c * 0x5bd1_e995 + kind as u32 * 7919 + 1));
        let frames = (room.decay * sr) as usize;
        let mut low = 0f32;
        let mut tail: Vec<f32> = (0..frames)
            .map(|i| {
                let t = i as f32 / frames as f32;
                let hz = room.bright.0 * (room.bright.1 / room.bright.0).powf(t);
                low += (noise.next() - low) * (1.0 - (-std::f32::consts::TAU * hz / sr).exp());
                // A few milliseconds to fill up, so the tail is not a click.
                let fill = (i as f32 / (0.004 * sr)).min(1.0);
                low * fill * 10f32.powf(-3.0 * t)
            })
            .collect();
        if room.backwards {
            tail.reverse();
            let end = ((0.006 * sr) as usize).max(1);
            tail.iter_mut().rev().take(end).enumerate().for_each(|(i, x)| *x *= i as f32 / end as f32);
        }
        let mut out = vec![0f32; (room.before * sr) as usize];
        out.append(&mut tail);
        for (at, level) in room.first {
            // A little apart on each side.
            let i = ((at + 0.0007 * c as f32 * (1.0 + at * 9.0)) * sr) as usize;
            if let Some(x) = out.get_mut(i) {
                *x += level * if noise.next() > 0.0 { 1.0 } else { -1.0 };
            }
        }
        out
    };
    Some(SampleBuffer { sample_rate: sr, channels: vec![channel(0), channel(1)] })
}
