//! Modifier keys for the gestures on insert slots, in one table so every action that reaches
//! several slots or tracks uses the same keys. "Cmd" is Cmd on macOS and Ctrl elsewhere. None uses
//! the Windows (Super) key: on Windows, pressing and releasing it alone opens the Start menu and
//! the click never reaches the app.

use egui::Modifiers;

/// Held keys as the table names them. Ctrl on macOS is left out: there Ctrl-click is a right-click.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Mods {
    pub command: bool,
    pub alt: bool,
    pub shift: bool,
}

impl Mods {
    const fn new(command: bool, alt: bool, shift: bool) -> Self {
        Self { command, alt, shift }
    }

    /// Whether exactly these keys are held.
    pub(crate) fn held(self, m: Modifiers) -> bool {
        self == Self::new(m.command, m.alt, m.shift)
    }

    /// The keys as a shortcut prefix in the platform's names ("Ctrl+Alt" off macOS).
    pub(crate) fn label(self, mac: bool) -> String {
        let parts: Vec<&str> = [(self.command, "Cmd"), (self.alt, "Alt"), (self.shift, "Shift")].into_iter().filter(|p| p.0).map(|p| p.1).collect();
        crate::shortcuts::display_shortcut(&parts.join("+"), mac)
    }
}

/// Added to an action's own keys, these reach the same slot on the selected tracks or on every
/// track. Inserting a plugin on several tracks (#2235) uses the same pair.
pub(crate) const SELECTED_TRACKS: Mods = Mods::new(false, true, true);
pub(crate) const ALL_TRACKS: Mods = Mods::new(false, true, false);

// This file holds the part of #2233's table (storytold/soundcraft, branch insert-bypass-gestures)
// that inserting on several tracks (#2235) needs, with the same names and text. Whichever PR lands
// second keeps the full table.

/// Reserved: Shift-click on a used insert slot opens its plugin in a kept extra window (#2242),
/// where a plain click opens or replaces the reusable one. No bypass gesture may take it.
pub(crate) const OPEN_EXTRA_WINDOW: Mods = Mods::new(false, false, true);
