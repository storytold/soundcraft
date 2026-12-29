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

    /// These keys added to `self`, for an action that widens another one.
    pub(crate) const fn with(self, more: Mods) -> Self {
        Self::new(self.command || more.command, self.alt || more.alt, self.shift || more.shift)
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

/// Added to [`SELECTED_TRACKS`] or [`ALL_TRACKS`] on a hardware input, this counts the inputs up
/// from the clicked track instead of giving every track the same one (#570).
pub(crate) const COUNT_UP: Mods = Mods::new(true, false, false);

/// Reserved: Shift-click on a used insert slot opens its plugin in a kept extra window (#2242),
/// where a plain click opens or replaces the reusable one. No bypass gesture may take it.
pub(crate) const OPEN_EXTRA_WINDOW: Mods = Mods::new(false, false, true);

/// What a bypass click reaches.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum BypassClick {
    /// The clicked slot.
    Slot,
    /// The clicked slot and the used slots below it on its track.
    SlotAndBelow,
    /// The clicked slot letter on the selected tracks.
    SelectedTracks,
    /// The clicked slot letter on every track.
    AllTracks,
}

/// What a bypass drag does to each slot it passes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum BypassDrag {
    /// Every slot takes the pressed slot's new state.
    SetAlike,
    /// Each slot flips on its own.
    FlipEach,
}

/// One bypass gesture: the keys held, what a click with them reaches, what a drag does, and the
/// tooltip line (English key; `{keys}` is the keys' label).
pub(crate) struct BypassGesture {
    pub keys: Mods,
    pub click: BypassClick,
    pub drag: Option<BypassDrag>,
    pub help: &'static str,
}

const BYPASS_KEY: Mods = Mods::new(true, false, false);

/// Every bypass gesture on an insert slot. Each flips the plugins it reaches one by one, except a
/// plain drag, which sets them alike. Enter on a focused slot with the same keys acts as a click.
pub(crate) static BYPASS: [BypassGesture; 4] = [
    BypassGesture {
        keys: BYPASS_KEY,
        click: BypassClick::Slot,
        drag: Some(BypassDrag::SetAlike),
        help: "{keys}-click: bypass or activate · drag over slots: set them alike",
    },
    BypassGesture {
        keys: BYPASS_KEY.with(Mods::new(false, false, true)),
        click: BypassClick::SlotAndBelow,
        drag: Some(BypassDrag::FlipEach),
        help: "{keys}-click: flip this slot and the ones below · drag: flip each slot",
    },
    BypassGesture {
        keys: BYPASS_KEY.with(ALL_TRACKS),
        click: BypassClick::AllTracks,
        drag: None,
        help: "{keys}-click: flip this slot on every track",
    },
    BypassGesture {
        keys: BYPASS_KEY.with(SELECTED_TRACKS),
        click: BypassClick::SelectedTracks,
        drag: None,
        help: "{keys}-click: flip this slot on the selected tracks",
    },
];

/// Whether the held keys make the clicked plugin inactive, or active again: Cmd+Ctrl on macOS.
/// The other systems keep the matching key to themselves; there it is in the slot's menu.
pub(crate) fn inactive_gesture(m: Modifiers) -> bool {
    m.mac_cmd && m.ctrl && !m.alt && !m.shift
}

/// The bypass gesture the held keys pick, if any.
pub(crate) fn bypass_gesture(m: Modifiers) -> Option<&'static BypassGesture> {
    if inactive_gesture(m) {
        return None;
    }
    BYPASS.iter().find(|g| g.keys != OPEN_EXTRA_WINDOW && g.keys.held(m))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Windows reports Ctrl as `ctrl` and `command`; the Windows key never sets either, and egui
    /// gives it no flag there. So a gesture is reachable without it when its keys, as Windows
    /// reports them, pick it.
    fn windows(m: Mods) -> Modifiers {
        Modifiers { ctrl: m.command, command: m.command, alt: m.alt, shift: m.shift, mac_cmd: false }
    }

    #[test]
    fn every_gesture_has_its_own_keys_and_none_needs_the_windows_key() {
        for (i, g) in BYPASS.iter().enumerate() {
            assert!(std::ptr::eq(bypass_gesture(windows(g.keys)).unwrap(), g), "gesture {i} is not reached by its keys on Windows");
            assert!(!g.keys.label(false).contains("Win") && !g.keys.label(false).contains("Super"));
        }
        assert!(bypass_gesture(Modifiers::NONE).is_none(), "a plain click opens the plugin, it doesn't bypass");
        let cmd_ctrl = Modifiers { ctrl: true, mac_cmd: true, command: true, ..Modifiers::NONE };
        assert!(inactive_gesture(cmd_ctrl) && bypass_gesture(cmd_ctrl).is_none(), "Cmd+Ctrl makes a plugin inactive");
        assert!(!inactive_gesture(windows(BYPASS_KEY)) && !inactive_gesture(Modifiers::MAC_CMD | Modifiers::COMMAND));
        assert!(bypass_gesture(windows(OPEN_EXTRA_WINDOW)).is_none(), "Shift-click stays free for opening an extra window");
    }
}
