//! How far a slot action reaches: the clicked track, the selected tracks or every track, read from
//! the modifiers held when the action is chosen. One table, so every slot gesture reads them alike.

use egui::Modifiers;

/// The tracks a slot action applies to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Reach {
    /// The track whose slot was used.
    One,
    /// The selected tracks.
    Selected,
    /// Every track.
    All,
}

/// The modifiers that widen a slot action, checked in order with nothing else held. The
/// Windows/Super key is never one of them: the system keeps it.
const REACH: [(Modifiers, Reach); 2] = [(Modifiers::ALT.plus(Modifiers::SHIFT), Reach::All), (Modifiers::SHIFT, Reach::Selected)];

impl Reach {
    pub(super) fn from_modifiers(m: Modifiers) -> Self {
        REACH.iter().find(|(held, _)| m.matches_exact(*held)).map_or(Reach::One, |(_, reach)| *reach)
    }

    /// The keys to hold for this reach, as the tooltips name them.
    pub(super) fn keys(self, mac: bool) -> &'static str {
        match (self, mac) {
            (Reach::One, _) => "",
            (Reach::Selected, true) => "⇧",
            (Reach::Selected, false) => "Shift",
            (Reach::All, true) => "⌥⇧",
            (Reach::All, false) => "Alt+Shift",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alt_shift_reaches_all_and_other_chords_stay_on_one_track() {
        assert_eq!(Reach::from_modifiers(Modifiers::SHIFT), Reach::Selected);
        assert_eq!(Reach::from_modifiers(Modifiers::ALT | Modifiers::SHIFT), Reach::All);
        for m in [Modifiers::NONE, Modifiers::ALT, Modifiers::COMMAND, Modifiers::COMMAND | Modifiers::SHIFT] {
            assert_eq!(Reach::from_modifiers(m), Reach::One, "{m:?}");
        }
    }
}
