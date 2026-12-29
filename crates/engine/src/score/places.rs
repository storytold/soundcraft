//! From a place on a staff back to a pitch.

use super::{Clefs, Key};

/// The pitch on a line or space, `up` steps above the lowest line, with the key's own sign unless `alter` gives another.
pub fn pitch_at(clef: Clefs, key: Key, up: i32, alter: Option<i8>) -> u8 {
    const PITCHES: [i32; 7] = [0, 2, 4, 5, 7, 9, 11];
    // The lowest line in letters from C-1, and how much lower it sounds than it is written.
    let (lowest, down) = match clef {
        Clefs::Treble | Clefs::Piano => (5 * 7 + 2, 0),
        Clefs::TrebleDown => (5 * 7 + 2, 12),
        Clefs::Bass => (3 * 7 + 4, 0),
        Clefs::BassDown => (3 * 7 + 4, 12),
        Clefs::Alto => (4 * 7 + 3, 0),
    };
    let at = lowest + up;
    let step = at.rem_euclid(7);
    let natural = at.div_euclid(7) * 12 + PITCHES.get(step as usize).copied().unwrap_or(0) - down;
    let alter = alter.unwrap_or_else(|| key.alters(step as u8));
    (natural + i32::from(alter)).clamp(0, 127) as u8
}
