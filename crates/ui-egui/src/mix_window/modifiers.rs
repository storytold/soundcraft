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
}

/// Reserved: Shift-click on a used insert slot opens its plugin in a kept extra window (#2242),
/// where a plain click opens or replaces the reusable one. No bypass gesture may take it.
pub(crate) const OPEN_EXTRA_WINDOW: Mods = Mods::new(false, false, true);
