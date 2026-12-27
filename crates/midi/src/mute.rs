//! Muted notes. The note type has no place of its own for it, so it is the bit of the release velocity, a value of 7 bits,
//! that MIDI never uses: a note keeps it through every edit, copy and save, and a program that doesn't know it plays the
//! note as before.

use crate::Note;

const MUTED: u8 = 0x80;

pub fn is_muted(n: &Note) -> bool {
    n.release_velocity & MUTED != 0
}

pub fn set_muted(n: &mut Note, muted: bool) {
    n.release_velocity = release_velocity(n) | if muted { MUTED } else { 0 };
}

/// The release velocity, 0 to 127, of a muted note too.
pub fn release_velocity(n: &Note) -> u8 {
    n.release_velocity & !MUTED
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mute_leaves_the_release_velocity() {
        for release in [0, 64, 127] {
            let mut n = Note { pitch: 60, velocity: 90, release_velocity: release, channel: 0, start: 0, length: 9 };
            assert!(!is_muted(&n));
            set_muted(&mut n, true);
            assert_eq!((is_muted(&n), release_velocity(&n)), (true, release));
            set_muted(&mut n, false);
            assert_eq!(n.release_velocity, release);
        }
    }
}
