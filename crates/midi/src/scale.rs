//! Musical scales and key names: which pitch classes belong to a key such as "D minor".

use crate::names::PITCH_CLASSES;

/// A scale: a fixed set of semitone intervals above its root.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Scale {
    Major,
    NaturalMinor,
    Dorian,
    Phrygian,
    Lydian,
    Mixolydian,
    Locrian,
    HarmonicMinor,
    MelodicMinor,
    MajorPentatonic,
    MinorPentatonic,
    Blues,
}

impl Scale {
    pub const ALL: [Scale; 12] = [
        Scale::Major,
        Scale::NaturalMinor,
        Scale::Dorian,
        Scale::Phrygian,
        Scale::Lydian,
        Scale::Mixolydian,
        Scale::Locrian,
        Scale::HarmonicMinor,
        Scale::MelodicMinor,
        Scale::MajorPentatonic,
        Scale::MinorPentatonic,
        Scale::Blues,
    ];

    /// Semitones above the root, ascending, starting at 0.
    pub fn intervals(self) -> &'static [u8] {
        match self {
            Scale::Major => &[0, 2, 4, 5, 7, 9, 11],
            Scale::NaturalMinor => &[0, 2, 3, 5, 7, 8, 10],
            Scale::Dorian => &[0, 2, 3, 5, 7, 9, 10],
            Scale::Phrygian => &[0, 1, 3, 5, 7, 8, 10],
            Scale::Lydian => &[0, 2, 4, 6, 7, 9, 11],
            Scale::Mixolydian => &[0, 2, 4, 5, 7, 9, 10],
            Scale::Locrian => &[0, 1, 3, 5, 6, 8, 10],
            Scale::HarmonicMinor => &[0, 2, 3, 5, 7, 8, 11],
            // The ascending form.
            Scale::MelodicMinor => &[0, 2, 3, 5, 7, 9, 11],
            Scale::MajorPentatonic => &[0, 2, 4, 7, 9],
            Scale::MinorPentatonic => &[0, 3, 5, 7, 10],
            Scale::Blues => &[0, 3, 5, 6, 7, 10],
        }
    }

    /// Stable identifier for commands and saved sessions, e.g. `natural_minor`.
    pub fn id(self) -> &'static str {
        match self {
            Scale::Major => "major",
            Scale::NaturalMinor => "natural_minor",
            Scale::Dorian => "dorian",
            Scale::Phrygian => "phrygian",
            Scale::Lydian => "lydian",
            Scale::Mixolydian => "mixolydian",
            Scale::Locrian => "locrian",
            Scale::HarmonicMinor => "harmonic_minor",
            Scale::MelodicMinor => "melodic_minor",
            Scale::MajorPentatonic => "major_pentatonic",
            Scale::MinorPentatonic => "minor_pentatonic",
            Scale::Blues => "blues",
        }
    }

    /// English display name (a translation key for the UI), e.g. `Natural Minor`.
    pub fn label(self) -> &'static str {
        match self {
            Scale::Major => "Major",
            Scale::NaturalMinor => "Natural Minor",
            Scale::Dorian => "Dorian",
            Scale::Phrygian => "Phrygian",
            Scale::Lydian => "Lydian",
            Scale::Mixolydian => "Mixolydian",
            Scale::Locrian => "Locrian",
            Scale::HarmonicMinor => "Harmonic Minor",
            Scale::MelodicMinor => "Melodic Minor",
            Scale::MajorPentatonic => "Major Pentatonic",
            Scale::MinorPentatonic => "Minor Pentatonic",
            Scale::Blues => "Blues",
        }
    }

    pub fn from_id(id: &str) -> Option<Scale> {
        Scale::ALL.into_iter().find(|s| s.id() == id)
    }

    /// A scale written the way people write keys: `major`, `minor` (natural minor), an id such as
    /// `harmonic_minor`, or a label such as `Harmonic Minor`, ignoring case.
    fn from_words(words: &str) -> Option<Scale> {
        let w = words.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
        if w == "minor" {
            return Some(Scale::NaturalMinor);
        }
        Scale::ALL.into_iter().find(|s| s.id() == w || s.label().to_lowercase() == w)
    }
}

/// `n` held to the range of an `i64`.
fn saturate(n: i128) -> i64 {
    i64::try_from(n).unwrap_or(if n < 0 { i64::MIN } else { i64::MAX })
}

/// A pitch class 0–11 (C = 0) from a note name such as `C`, `F#`, `Bb`, `E♭` or `B#`, ignoring case.
pub fn parse_pitch_class(name: &str) -> Option<u8> {
    let mut chars = name.trim().chars();
    let natural: i32 = match chars.next()?.to_ascii_uppercase() {
        'C' => 0,
        'D' => 2,
        'E' => 4,
        'F' => 5,
        'G' => 7,
        'A' => 9,
        'B' => 11,
        _ => return None,
    };
    let shift = match chars.next() {
        None => 0,
        Some('#' | '♯') => 1,
        Some('b' | 'B' | '♭') => -1,
        Some(_) => return None,
    };
    if chars.next().is_some() {
        return None;
    }
    u8::try_from((natural + shift).rem_euclid(12)).ok()
}

/// The name of pitch class `pc` (sharps), e.g. `C#`.
pub fn pitch_class_name(pc: u8) -> &'static str {
    PITCH_CLASSES.get(usize::from(pc % 12)).copied().unwrap_or("C")
}

/// A key: a root pitch class and a scale, e.g. D Dorian.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct KeyScale {
    /// Pitch class of the root, 0–11 (C = 0).
    pub root: u8,
    pub scale: Scale,
}

impl KeyScale {
    pub fn new(root: u8, scale: Scale) -> Self {
        Self { root: root % 12, scale }
    }

    /// Whether MIDI pitch `pitch` belongs to the key.
    pub fn contains(&self, pitch: i32) -> bool {
        self.contains_wide(pitch.into())
    }

    /// Whether MIDI pitch `pitch` is the key's root, in any octave.
    pub fn is_root(&self, pitch: i32) -> bool {
        pitch.rem_euclid(12) == i32::from(self.root)
    }

    /// The scale degree of the highest in-scale pitch at or below `pitch`, counted across octaves:
    /// degree 0 is MIDI pitch `root`, and each octave adds as many degrees as the scale has notes.
    /// A degree past either end of `i64` is held at that end.
    pub fn degree_floor(&self, pitch: i64) -> i64 {
        saturate(self.degree_wide(pitch.into()))
    }

    /// The in-scale pitch with index `degree` (the inverse of [`KeyScale::degree_floor`]); past
    /// either end of `i64`, the last in-scale pitch inside it.
    pub fn pitch_of_degree(&self, degree: i64) -> i64 {
        self.pitch_within(degree.into())
    }

    /// `pitch` moved by `steps` scale degrees. From a pitch outside the scale, the first step goes
    /// to the next in-scale pitch in that direction. It stops at the last in-scale pitch of `i64`.
    pub fn step(&self, pitch: i64, steps: i64) -> i64 {
        if steps == 0 {
            return pitch;
        }
        let d = self.degree_wide(pitch.into());
        let from = if self.contains_wide(pitch.into()) || steps > 0 { d } else { d + 1 };
        self.pitch_within(from + i128::from(steps))
    }

    /// The in-scale pitch nearest `pitch`; halfway between two, the lower one. At an end of `i64`,
    /// the nearest one an `i64` can name.
    pub fn nearest(&self, pitch: i64) -> i64 {
        let p = i128::from(pitch);
        if self.contains_wide(p) {
            return pitch;
        }
        let d = self.degree_wide(p);
        let lower = p - self.pitch_wide(d) <= self.pitch_wide(d + 1) - p;
        self.pitch_within(if lower { d } else { d + 1 })
    }

    /// The in-scale MIDI pitch (0–127) nearest `pitch`: beyond either end, the last in-scale pitch
    /// inside the range.
    pub fn clamp_midi(&self, pitch: i64) -> u8 {
        let top = self.pitch_of_degree(self.degree_floor(127));
        let bottom = self.pitch_of_degree(self.degree_floor(-1).saturating_add(1));
        let p = self.nearest(pitch.clamp(0, 127)).clamp(bottom, top);
        u8::try_from(p).unwrap_or(0)
    }

    /// MIDI `pitch` moved by `steps` scale degrees and kept within 0–127. Zero steps leave the
    /// pitch as it is, in the scale or not.
    pub fn step_midi(&self, pitch: u8, steps: i64) -> u8 {
        if steps == 0 { pitch } else { self.clamp_midi(self.step(i64::from(pitch), steps)) }
    }

    // The arithmetic below is in `i128`: saturating in `i64` before taking a pitch class would
    // change the class near either end.

    fn contains_wide(&self, pitch: i128) -> bool {
        let step = (pitch - i128::from(self.root)).rem_euclid(12);
        self.scale.intervals().iter().any(|i| i128::from(*i) == step)
    }

    fn degree_wide(&self, pitch: i128) -> i128 {
        let iv = self.scale.intervals();
        let rel = pitch - i128::from(self.root);
        let (octave, pc) = (rel.div_euclid(12), rel.rem_euclid(12));
        // Intervals start at 0, so at least one is at or below `pc`.
        let pos = iv.iter().filter(|i| i128::from(**i) <= pc).count() as i128 - 1;
        octave * iv.len() as i128 + pos
    }

    fn pitch_wide(&self, degree: i128) -> i128 {
        let iv = self.scale.intervals();
        let n = iv.len() as i128;
        let step = iv.get(degree.rem_euclid(n) as usize).copied().unwrap_or(0);
        degree.div_euclid(n) * 12 + i128::from(self.root) + i128::from(step)
    }

    /// The pitch of `degree`, held to the in-scale pitches an `i64` can name.
    fn pitch_within(&self, degree: i128) -> i64 {
        let lowest = self.degree_wide(i128::from(i64::MIN) - 1) + 1;
        let highest = self.degree_wide(i64::MAX.into());
        saturate(self.pitch_wide(degree.clamp(lowest, highest)))
    }

    /// Read key text such as `D minor`, `Db major`, `f# Dorian` or `A harmonic_minor`. Text that is
    /// not a tonic followed by a scale gives `None`.
    pub fn parse(text: &str) -> Option<KeyScale> {
        let text = text.trim();
        let (tonic, rest) = text.split_once(char::is_whitespace)?;
        Some(KeyScale::new(parse_pitch_class(tonic)?, Scale::from_words(rest)?))
    }

    /// The form [`KeyScale::parse`] reads back, e.g. `D dorian`; for saved sessions and commands.
    pub fn storage(&self) -> String {
        format!("{} {}", pitch_class_name(self.root), self.scale.id())
    }
}
