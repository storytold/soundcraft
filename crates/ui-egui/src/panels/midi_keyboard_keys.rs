//! The MIDI Keyboard window's computer keys (#1209): the letter row plays one octave, A for C, with
//! the black keys on the row above (T plays F#/Gb); Z and X move that octave from C-2 to C8, and C
//! and V change the velocity from 1 to 127.
//!
//! While the window is open with its Computer Keyboard switch on, these keys (unmodified) play
//! instead of running a shortcut, whenever the shortcuts would get them; [`takes`] tells `shortcuts::handle` which ones. A note starts when
//! its key goes down and ends when it comes up, or when the switch goes off, the window closes, a
//! text field or dialog takes the keyboard, or the app loses focus. A pitch the pointer also holds
//! on the window's keys sounds until both let go.

use crate::SoundApp;
use egui::{Key, Modifiers};

/// The keys that play the octave, from its C up to the next C, and the letter shown on each.
pub(crate) const NOTE_KEYS: [(Key, &str); 13] = [
    (Key::A, "A"),
    (Key::W, "W"),
    (Key::S, "S"),
    (Key::E, "E"),
    (Key::D, "D"),
    (Key::F, "F"),
    (Key::T, "T"),
    (Key::G, "G"),
    (Key::Y, "Y"),
    (Key::H, "H"),
    (Key::U, "U"),
    (Key::J, "J"),
    (Key::K, "K"),
];
const OCTAVE_DOWN: Key = Key::Z;
const OCTAVE_UP: Key = Key::X;
const VELOCITY_DOWN: Key = Key::C;
const VELOCITY_UP: Key = Key::V;
/// The octave's lowest note goes from C-2 (0) to C8 (120).
const HIGHEST_OCTAVE: u8 = 120;
/// How much one press of C or V changes the velocity.
const VELOCITY_STEP: u8 = 10;

/// The keys held down and the notes they started, and whether a step-entered note waits for the
/// last key to come up before the insertion point moves on.
#[derive(Clone, Default)]
struct Held {
    keys: Vec<(Key, u8)>,
    stepped: bool,
}

fn held_id() -> egui::Id {
    egui::Id::unique("midi-keyboard-computer-keys")
}

/// The key a key event is about: where it sits (so the letters match the window on any layout)
/// when the platform says, else what it types.
fn position(key: Key, physical: Option<Key>) -> Key {
    physical.unwrap_or(key)
}

fn is_mapped(key: Key) -> bool {
    NOTE_KEYS.iter().any(|(k, _)| *k == key) || matches!(key, OCTAVE_DOWN | OCTAVE_UP | VELOCITY_DOWN | VELOCITY_UP)
}

/// Whether the window's computer keys are on: it is open and its switch is on.
pub(crate) fn active(app: &SoundApp) -> bool {
    app.ui.show_midi_keyboard && app.ui.midi_keyboard_computer_keys
}

/// Whether the computer keys play now: they are on, no widget (but a key of the window) or dialog has the keyboard, and the
/// pass is the main window's. The window plays from the main window's keys only, so a key pressed
/// in another window of the app (the separate Mix or Video window) keeps its shortcut.
pub(crate) fn listening(app: &SoundApp, ctx: &egui::Context) -> bool {
    active(app)
        && ctx.viewport_id() == egui::ViewportId::ROOT
        && (!crate::framework::widget_has_keyboard(ctx) || super::windows::keyboard_key_focused(ctx))
        && !crate::shortcuts::shortcuts_held(app)
}

/// Whether the MIDI Keyboard window, while it is [`listening`], takes this key press instead of a
/// shortcut. Keys with a modifier (Shift+K, Cmd+Z) and keys it does not use (Space, Return) still
/// run their shortcuts.
pub(crate) fn takes(key: Key, physical: Option<Key>, mods: Modifiers) -> bool {
    mods.is_none() && is_mapped(position(key, physical))
}

/// The lowest note of the octave the computer keys play.
pub(crate) fn octave(app: &SoundApp) -> u8 {
    (app.ui.midi_keyboard_octave.min(HIGHEST_OCTAVE) / 12) * 12
}

/// The velocity the window plays at.
pub(crate) fn velocity(app: &SoundApp) -> u8 {
    app.ui.midi_keyboard_velocity.clamp(1, 127)
}

/// `midi.keyboard_computer_keys`: what the window's Computer Keyboard switch, Z/X and C/V do,
/// without the GUI. `"value"` switches the computer keys on or off, `"octave"` sets the lowest note
/// they play (a C, 0 to 120: C-2 to C8) and `"velocity"` the velocity (1 to 127). With none of
/// them it toggles the switch, as a click on it does. Replies with the state after the call.
pub fn command(app: &mut SoundApp, p: &serde_json::Value) -> Result<serde_json::Value, String> {
    let switch = match p.get("value") {
        None => None,
        Some(v) => Some(v.as_bool().ok_or("`value` must be true or false")?),
    };
    let lowest = match p.get("octave") {
        None => None,
        Some(v) => Some(
            v.as_u64()
                .filter(|n| *n <= u64::from(HIGHEST_OCTAVE) && n % 12 == 0)
                .ok_or("`octave` must be the note number of a C, 0 (C-2) to 120 (C8)")? as u8,
        ),
    };
    let level = match p.get("velocity") {
        None => None,
        Some(v) => Some(v.as_u64().filter(|v| (1..=127).contains(v)).ok_or("`velocity` must be 1 to 127")? as u8),
    };
    if switch.is_none() && lowest.is_none() && level.is_none() {
        app.ui.midi_keyboard_computer_keys = !app.ui.midi_keyboard_computer_keys;
    }
    if let Some(v) = switch {
        app.ui.midi_keyboard_computer_keys = v;
    }
    if let Some(o) = lowest {
        app.ui.midi_keyboard_octave = o;
    }
    if let Some(v) = level {
        app.ui.midi_keyboard_velocity = v;
    }
    Ok(serde_json::json!({
        "value": app.ui.midi_keyboard_computer_keys,
        "octave": octave(app),
        "velocity": velocity(app),
    }))
}

/// The notes the computer keys hold down now.
pub(crate) fn held_notes(ctx: &egui::Context) -> Vec<u8> {
    ctx.data(|d| d.get_temp::<Held>(held_id())).map(|h| h.keys.iter().map(|(_, n)| *n).collect()).unwrap_or_default()
}

/// Let go of every note the computer keys hold.
pub(crate) fn release(app: &mut SoundApp, ctx: &egui::Context) {
    let Some(mut held) = ctx.data_mut(|d| d.remove_temp::<Held>(held_id())) else { return };
    // Two keys can hold one pitch (the octave moved between them): it ends once. A pitch the
    // pointer holds on the window's keys sounds until the pointer lets go.
    held.keys.sort_unstable_by_key(|(_, n)| *n);
    held.keys.dedup_by_key(|(_, n)| *n);
    let clicked = super::windows::clicked_note(ctx);
    for (_, n) in held.keys.into_iter().filter(|(_, n)| Some(*n) != clicked) {
        super::windows::keyboard_send(app, [0x80, n, 0]);
    }
    if held.stepped {
        super::windows::step_advance(app);
    }
}

/// Play this pass's key presses and releases. Runs every pass, open or not, so a held note always
/// ends.
pub(crate) fn update(app: &mut SoundApp, ctx: &egui::Context) {
    let listening = listening(app, ctx);
    // Losing focus ends the held notes: their keys may come up in another app. Keys still play
    // while unfocused, as shortcuts do, so a script's `ui.key` plays too.
    if !listening || !ctx.input(|i| i.focused) {
        release(app, ctx);
    }
    if !listening {
        return;
    }
    let events: Vec<(Key, bool, bool, Modifiers)> = ctx.input(|i| {
        i.events
            .iter()
            .filter_map(|e| match e {
                egui::Event::Key { key, physical_key, pressed, repeat, modifiers } => {
                    Some((position(*key, *physical_key), *pressed, *repeat, *modifiers))
                }
                _ => None,
            })
            .collect()
    });
    if events.is_empty() {
        return;
    }
    let mut held: Held = ctx.data(|d| d.get_temp(held_id())).unwrap_or_default();
    for (key, pressed, repeat, mods) in events {
        if !pressed {
            // A key comes up with whatever modifiers are held then: let it go either way.
            if let Some(i) = held.keys.iter().position(|(k, _)| *k == key) {
                let (_, n) = held.keys.remove(i);
                // Two keys can hold one pitch (the octave moved between them), or a key and the
                // pointer on the window's keys: it sounds until the last of them lets go.
                if !held.keys.iter().any(|(_, other)| *other == n) && super::windows::clicked_note(ctx) != Some(n) {
                    super::windows::keyboard_send(app, [0x80, n, 0]);
                }
                if held.keys.is_empty() && std::mem::take(&mut held.stepped) {
                    super::windows::step_advance(app);
                }
            }
            continue;
        }
        if repeat || !mods.is_none() {
            continue;
        }
        match key {
            OCTAVE_DOWN => app.ui.midi_keyboard_octave = octave(app).saturating_sub(12),
            OCTAVE_UP => app.ui.midi_keyboard_octave = (octave(app) + 12).min(HIGHEST_OCTAVE),
            VELOCITY_DOWN => app.ui.midi_keyboard_velocity = velocity(app).saturating_sub(VELOCITY_STEP).max(1),
            VELOCITY_UP => app.ui.midi_keyboard_velocity = velocity(app).saturating_add(VELOCITY_STEP).min(127),
            _ => {
                let Some(i) = NOTE_KEYS.iter().position(|(k, _)| *k == key) else { continue };
                // The octave at C8 reaches past G8, the highest MIDI note: those keys stay silent.
                let Some(n) = u8::try_from(usize::from(octave(app)) + i).ok().filter(|n| *n <= 127) else { continue };
                if held.keys.iter().any(|(k, _)| *k == key) {
                    continue;
                }
                super::windows::keyboard_send(app, [0x90, n, velocity(app)]);
                held.keys.push((key, n));
                // Keys held together step-enter as a chord at one position (the insertion
                // point moves on when the note is released).
                held.stepped |= super::windows::step_add(app, n);
            }
        }
    }
    ctx.data_mut(|d| d.insert_temp(held_id(), held));
}
