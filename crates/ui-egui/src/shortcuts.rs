//! Keyboard shortcuts. Most come from the command registry's `shortcut` strings; a few
//! context-sensitive keys (Space, Enter, F-keys, nudge, Tab) are handled here.

use crate::dialogs::Dialog;
use crate::keymap::keeps_default;
use crate::{MainWindow, SoundApp};
use egui::{Key, Modifiers};
use serde_json::json;
use soundcraft_model::{ClipId, TrackId};
use soundcraft_time::Range;

/// Parse "Cmd+Shift+X" style strings. Returns None for descriptive ones ("F1-F4", "Plus/Minus").
pub fn parse(s: &str) -> Option<(Modifiers, Key)> {
    let mut m = Modifiers::NONE;
    let mut key = None;
    for part in s.split('+') {
        match part.trim() {
            "Cmd" => m.command = true,
            "Shift" => m.shift = true,
            "Alt" => m.alt = true,
            "Ctrl" => m.ctrl = true,
            "" => {}
            k => {
                if key.is_some() {
                    return None;
                }
                key = Some(match k {
                    "Space" => Key::Space,
                    "Enter" => Key::Enter,
                    "Home" => Key::Home,
                    "End" => Key::End,
                    "Tab" => Key::Tab,
                    "[" => Key::OpenBracket,
                    "]" => Key::CloseBracket,
                    "," => Key::Comma,
                    "." => Key::Period,
                    "/" => Key::Slash,
                    "'" => Key::Quote,
                    "=" => Key::Equals,
                    other => Key::from_name(other)?,
                });
            }
        }
    }
    key.map(|k| (m, k))
}

/// The key equivalent the macOS menu bar gives a command's shortcut: chords with ⌘ or ⌃ that
/// [`parse`] reads, so the bar shows what [`handle`] dispatches. AppKit takes a key equivalent's
/// key before any text field sees it, so bare keys and ⌥- or ⇧-only chords, which type text,
/// get none and stay egui's.
pub fn menu_key_equivalent(shortcut: &str) -> Option<(Modifiers, Key)> {
    parse(shortcut).filter(|(m, _)| m.command || m.ctrl)
}

/// Whether a text field moves or deletes with this chord: `key` is an arrow, Home, End, Page Up or
/// Down, Backspace or Delete, which it also does with ⌘ or ⌃ held (⌘⇧→ selects to the end of the
/// row); or ⌃ is held with a letter that moves (P, N, B, F, A, E, when Shift is not held) or deletes
/// (H, K, U, W), as egui's text fields do on macOS. The menu bar keeps an item with such a key
/// equivalent enabled while a text field has the keyboard, so that AppKit doesn't take the key from
/// the field.
pub fn text_navigation_chord(key: Key, modifiers: Modifiers) -> bool {
    match key {
        Key::ArrowUp
        | Key::ArrowDown
        | Key::ArrowLeft
        | Key::ArrowRight
        | Key::Home
        | Key::End
        | Key::PageUp
        | Key::PageDown
        | Key::Backspace
        | Key::Delete => true,
        Key::P | Key::N | Key::B | Key::F | Key::A | Key::E => modifiers.ctrl && !modifiers.shift,
        Key::H | Key::K | Key::U | Key::W => modifiers.ctrl,
        _ => false,
    }
}

/// The input the window would have given egui for the key-down that a menu key equivalent took
/// (AppKit runs key equivalents before the window sees the key): its press and its release. The
/// release matters, as a key egui still holds makes the next press a repeat, which [`handle`]
/// ignores. ⌘X, ⌘C and ⌘V are keys like any other, as the window's are (`clipboard_shortcuts` is
/// off): [`clipboard_keys`] makes them clipboard events for a text field, and [`handle`] runs Edit ›
/// Cut, Copy and Paste on clips.
pub fn key_equivalent_input(key: Key, modifiers: Modifiers) -> [egui::Event; 2] {
    [true, false].map(|pressed| egui::Event::Key { key, physical_key: Some(key), pressed, repeat: false, modifiers })
}

/// Whether the held modifiers `got` fire a shortcut that asks for `want`.
pub(crate) fn mods_match(want: Modifiers, got: Modifiers, mac: bool) -> bool {
    // Off macOS egui reports Ctrl as both `ctrl` and `command`: Ctrl is the shortcut's Cmd, and a shortcut's
    // Ctrl (the Mac Control key) has no key of its own there, so Ctrl+X is Cut, not Cmd+Ctrl+X.
    let ctrl = if mac { want.ctrl == got.ctrl } else { !want.ctrl };
    want.command == got.command && want.shift == got.shift && want.alt == got.alt && ctrl
}

/// Whether Ctrl in a shortcut is the Ctrl key off macOS too, where the Mac's Control key otherwise has no like: with Up
/// and Down, for Track Height and Clip Gain, which [`fixed_more`] answers there.
fn ctrl_arrow(m: Modifiers, key: Key) -> bool {
    m.ctrl && !m.command && !m.alt && matches!(key, Key::ArrowUp | Key::ArrowDown)
}

/// The modifiers a shortcut is pressed with here: off macOS the Ctrl key is Cmd, also where the shortcut has Ctrl.
fn pressed(m: Modifiers, key: Key, mac: bool) -> Modifiers {
    if !mac && ctrl_arrow(m, key) { Modifiers { ctrl: false, command: true, ..m } } else { m }
}

/// The modifiers the registry writes for a chord pressed here, the other way round from [`pressed`]. A changed shortcut
/// is kept in this form, so that it is found to be the default of the command that has those keys.
pub(crate) fn written(m: Modifiers, key: Key, mac: bool) -> Modifiers {
    let ctrl = Modifiers { ctrl: true, command: false, ..m };
    if !mac && m.command && !m.ctrl && ctrl_arrow(ctrl, key) { ctrl } else { m }
}

/// Cmd+Ctrl+S opens Search. Off macOS Ctrl+S is Save (Cmd+S), so Search is reached from the Window menu.
fn search_chord(m: Modifiers, mac: bool) -> bool {
    mac && m.command && m.ctrl
}

pub(crate) fn go_to_end_chord(m: Modifiers, mac: bool) -> bool {
    mods_match(if mac { Modifiers::ALT } else { Modifiers::COMMAND }, m, mac)
}

/// What a clipboard chord asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Clip {
    Cut,
    Copy,
    Paste,
}

/// The clipboard request `key` with `m` makes, if any: Cmd/Ctrl+X/C/V, the dedicated Cut/Copy/Paste
/// keys, and on Windows also Shift+Delete, Ctrl+Insert and Shift+Insert.
pub(crate) fn clipboard_chord(key: Key, m: Modifiers, windows: bool) -> Option<Clip> {
    match key {
        Key::Cut => Some(Clip::Cut),
        Key::Copy => Some(Clip::Copy),
        Key::Paste => Some(Clip::Paste),
        Key::X if m.command_only() => Some(Clip::Cut),
        Key::C if m.command_only() => Some(Clip::Copy),
        Key::V if m.command_only() => Some(Clip::Paste),
        Key::Delete if windows && m.shift => Some(Clip::Cut),
        Key::Insert if windows && m.ctrl => Some(Clip::Copy),
        Key::Insert if windows && m.shift => Some(Clip::Paste),
        _ => None,
    }
}

/// Seconds [`clipboard_keys`] waits for the text a paste asked for: the window's clipboard read
/// gives up within this.
const PASTE_WAIT: f64 = 3.0;

/// Give this pass's clipboard chords to the widget that wants the keyboard. Call it once per
/// viewport pass, before any widget.
///
/// The native shell turns `clipboard_shortcuts` off, so Cmd/Ctrl+X/C/V arrive as ordinary key
/// presses and [`handle`] runs Edit › Cut, Copy and Paste on clips (#1473): left on, the window
/// layer swallowed them into clipboard events no shortcut reads, and dropped a paste whenever the
/// system clipboard held no text. Text fields listen for those clipboard events, so while one has the
/// keyboard a chord becomes the event again (a paste asks the window for the clipboard's text, which
/// arrives in the next pass). Otherwise the chord stays a key for [`handle`], and a copy is also
/// offered to selected label text, unless the person gave its keys to another command: they run only
/// that then. The browser sends its own clipboard events, so the web build does nothing.
///
/// The text a paste asks for is meant for the widget that had the keyboard when the chord came:
/// if the keyboard has moved elsewhere by the time the text arrives (a click in the same pass, or
/// on Wayland any time before the read completes), the paste is dropped rather than typed into the
/// other field. The wait ends with the first paste that arrives, or after [`PASTE_WAIT`].
///
/// Only the platform's own key presses are converted. A chord automation sends, whether a control
/// gesture (`scripted`, its positions in this pass's events) or a key the window host injects
/// (`ui.key`, which marks the whole pass), stays a key: it never becomes a clipboard event, so
/// nothing it does (a field's copy, selected label text, a paste) reads or writes the system
/// clipboard. It still reaches [`handle`] as a key when no text field has the keyboard.
pub fn clipboard_keys(ctx: &egui::Context, scripted: &[usize]) {
    if cfg!(target_arch = "wasm32") {
        return;
    }
    let pending = egui::Id::unique(("clipboard_keys.paste_for", ctx.viewport_id()));
    let focused = ctx.memory(|m| m.focused());
    let now = ctx.input(|i| i.time);
    if let Some((target, asked)) = ctx.data(|d| d.get_temp::<(Option<egui::Id>, f64)>(pending)) {
        let arrived = ctx.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Paste(_))));
        if arrived || now - asked > PASTE_WAIT {
            ctx.data_mut(|d| d.remove_temp::<(Option<egui::Id>, f64)>(pending));
        }
        if arrived && target != focused {
            // Emptied in place rather than removed, so every later event keeps its position:
            // `scripted` and the shortcut handler name scripted presses by index. A field ignores
            // an empty paste.
            ctx.input_mut(|i| {
                for e in &mut i.events {
                    if let egui::Event::Paste(text) = e {
                        text.clear();
                    }
                }
            });
        }
    }
    // Any other focused control, and the session view, leaves the chord to the clip commands (see `handle`).
    let editing = text_has_keyboard(ctx);
    let windows = ctx.os() == egui::os::OperatingSystem::Windows;
    let mac = ctx.os() == egui::os::OperatingSystem::Mac;
    let injected = craft_ui::runtime::windows::WindowHost::of(ctx).injected_pass();
    let paste = ctx.input_mut(|i| {
        let mut paste = false;
        let mut copy = false;
        for (index, e) in i.events.iter_mut().enumerate() {
            if injected || scripted.contains(&index) {
                continue;
            }
            let egui::Event::Key { key, pressed: true, modifiers, .. } = e else { continue };
            match clipboard_chord(*key, *modifiers, windows) {
                // Replaced in place: the field must not also see the key (Shift+Delete would
                // delete a character as well), and the other events keep their positions.
                Some(Clip::Cut) if editing => *e = egui::Event::Cut,
                Some(Clip::Copy) if editing => *e = egui::Event::Copy,
                Some(Clip::Paste) if editing => paste = true,
                Some(Clip::Copy) if rebound_for(*key, *modifiers, mac).is_none_or(|id| id == "edit.copy") => copy = true,
                _ => {}
            }
        }
        if copy {
            i.events.push(egui::Event::Copy);
        }
        paste
    });
    if paste {
        ctx.data_mut(|d| d.insert_temp(pending, (focused, now)));
        ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaste);
        ctx.request_repaint();
    }
}

/// Commands a host auto-repeat runs again, so holding a zoom key keeps zooming (#1377). Every other
/// shortcut ignores auto-repeats (#1063): holding Cmd+Z undoes once. For the registry, decided by the
/// command a chord resolves to, not by its keys. [`zoom_key`] repeats without this list.
const REPEATING: [&str; 8] = [
    "view.zoom_in",
    "view.zoom_out",
    "view.waveform_zoom",
    "view.midi_zoom",
    "ui.midi_zoom_in",
    "ui.midi_zoom_out",
    "ui.midi_zoom_in_vertical",
    "ui.midi_zoom_out_vertical",
];

/// Whether a text field has the keyboard, one of egui's or of craft-ui's.
fn text_has_keyboard(ctx: &egui::Context) -> bool {
    ctx.text_edit_focused() || craft_ui::runtime::windows::WindowHost::of(ctx).typing()
}

/// Whether a dialog that holds back the shortcuts is open.
fn dialog_open(app: &SoundApp) -> bool {
    app.dialogs.open.is_some() || app.ui.show_preferences || app.ui.show_shortcuts || app.opening.busy()
}

/// Whether a menu, a list, a dialog or Search is open over the window: it keeps every chord. The framework's own menus
/// and lists (a dock tab's menu, say) are none of egui's popups, so they are asked for too. Its other popups are not
/// counted: the controls of a dock column's flyout pass the chords as they do in a docked panel.
fn covered(app: &SoundApp, ctx: &egui::Context) -> bool {
    use craft_behavior::OwnerClass;
    use craft_ui::runtime::overlay;
    crate::framework::overlay_open(app, ctx)
        || overlay::open_popups(ctx)
            .into_iter()
            .any(|(id, ..)| overlay::entry(ctx, id).is_some_and(|layer| matches!(layer.keys, OwnerClass::Menu | OwnerClass::PassivePopup)))
}

/// Whether an open dialog holds back every shortcut: one that does not float, Preferences, or Keyboard Shortcuts, where
/// keys pressed are keys to give, or the progress of a session being opened.
pub(crate) fn shortcuts_held(app: &SoundApp) -> bool {
    app.dialogs.open.as_ref().is_some_and(|d| !d.floats()) || app.ui.show_preferences || app.ui.show_shortcuts || app.opening.busy()
}

/// Whether Tab, or with `shift` Shift+Tab, has something to do in the focused session view: the shortcuts run and
/// `edit.tab` has a stop ahead, or may have one on a selected track once it has placed the take still being finished.
pub(crate) fn tab_has_work(app: &SoundApp, shift: bool) -> bool {
    let s = app.engine.session();
    !dialog_open(app) && (soundcraft_engine::cmd::tab_stop_ahead(s, shift) || app.finishing.is_some() && !s.edit.selected_tracks.is_empty())
}

#[derive(Clone, Default)]
struct ToolKeys {
    events: Vec<egui::Event>,
    held: std::collections::HashSet<Key>,
}

fn keys_from_tool_windows_id() -> egui::Id {
    egui::Id::unique("soundcraft.shortcuts.keys_from_tool_windows")
}

/// A tool window in an OS window of its own (`os_dialog`) gets its keys alone, and no shortcut runs in its pass: the
/// keys it leaves to the session wait here for the main window's next pass ([`keys_from_tool_windows`]). Asked before
/// the window's controls run, as [`handle`] asks. A text field or a menu there keeps every key, any other focused
/// control the keys it acts on itself ([`passes_focus`]); Escape closes the window and Tab moves the focus in it.
pub(crate) fn leave_keys_to_session(ctx: &egui::Context) {
    if text_has_keyboard(ctx) || crate::framework::any_popup_open(ctx) {
        return;
    }
    let focused = crate::framework::widget_has_keyboard(ctx);
    let own = |key: Key, mods: Modifiers| key == Key::Escape || key == Key::Tab && !(mods.command || mods.ctrl || mods.alt);
    let leaves = |key: Key, mods: Modifiers| if focused { passes_focus(key, mods) } else { !own(key, mods) };
    let left = |event: &&egui::Event| matches!(event, egui::Event::Key { key, modifiers, .. } if leaves(*key, *modifiers));
    let keys: Vec<egui::Event> = ctx.input(|i| i.events.iter().filter(left).cloned().collect());
    if keys.is_empty() {
        return;
    }
    let held = ctx.input(|i| i.keys_down.clone());
    ctx.data_mut(|d| {
        let pending = d.get_temp_mut_or_default::<ToolKeys>(keys_from_tool_windows_id());
        pending.events.extend(keys);
        pending.held = held;
    });
    ctx.request_repaint_of(egui::ViewportId::ROOT);
}

/// The main window's pass, before [`handle`]: the keys tool windows left to the session ([`leave_keys_to_session`])
/// join its own. Not while a text field has the keyboard here, whose window is behind: it would take a Backspace or an
/// arrow for its own; another focused control gets none of the keys it acts on ([`passes_focus`]). Nor while a dialog
/// holds the shortcuts back. Those keys are dropped.
/// Returns the main window's own held keys to restore after shortcut dispatch.
pub(crate) fn keys_from_tool_windows(app: &SoundApp, ctx: &egui::Context) -> Option<std::collections::HashSet<Key>> {
    let mut keys = ctx.data_mut(|d| d.remove_temp::<ToolKeys>(keys_from_tool_windows_id()))?;
    if shortcuts_held(app) || text_has_keyboard(ctx) {
        return None;
    }
    if crate::framework::widget_has_keyboard(ctx) {
        keys.events.retain(|event| matches!(event, egui::Event::Key { key, modifiers, .. } if passes_focus(*key, *modifiers)));
    }
    if keys.events.is_empty() {
        return None;
    }
    ctx.input_mut(|i| {
        i.events.extend(keys.events);
        Some(std::mem::replace(&mut i.keys_down, keys.held))
    })
}

/// Dispatch global keyboard shortcuts once no text field or dialog wants input, ignoring non-scripted auto-repeats
/// (except the [`REPEATING`] zoom commands and the [`zoom_key`] zooms) while still running a host press alongside a scripted one.
/// Undo or Redo right after a slider's arrow key waits for [`run_after_panels`].
/// A press that depends on where the piano roll is waits for [`run_after_panels`], in the main window's pass only: a
/// pass of another viewport (the separate Video window) runs its presses at once, and leaves the main window's waiting.
pub fn handle(app: &mut SoundApp, ctx: &egui::Context) {
    crate::keymap::set_platform(ctx.os().is_mac());
    crate::keymap::sync(&app.ui.shortcuts);
    let root = ctx.viewport_id() == egui::ViewportId::ROOT;
    // Left by a pass that ended before its panels: too old to run. Another viewport's pass runs in between and
    // must not wipe the main window's.
    if root {
        app.presses_after_panels.clear();
        app.midi.keys_elsewhere = keys_are_elsewhere(app);
    }
    // Cmd+= and Cmd+0 are Mix/Edit and Quantize to Grid, not egui's built-in interface zoom.
    ctx.options_mut(|o| o.zoom_with_keyboard = false);
    let floating = app.dialogs.open.as_ref().is_some_and(Dialog::floats);
    // A floating window leaves the shortcuts working while one of its controls has the focus, even
    // a value box being typed in (below). Any other focused widget blocks all but the chords below, with or without a
    // window open: a click or arrow key would reach both the widget and its shortcut, a text field
    // takes letters as text, and Delete must not clear the selection behind a focused readout.
    let in_window = floating && focus_in_floating_window(app, ctx);
    // The dialogs are in the main window, so only its focus tells whose Enter one is.
    if root {
        app.dialogs.focus_elsewhere = floating && crate::framework::widget_has_keyboard(ctx) && !in_window;
        app.dialogs.focus_before = ctx.memory(|m| m.focused());
    }
    if shortcuts_held(app) {
        if app.opening.busy() && !app.ui.show_preferences && app.dialogs.open.as_ref().is_none_or(Dialog::floats) {
            stop_or_quit(app, ctx);
        }
        return;
    }
    let wants_keys = crate::framework::widget_has_keyboard(ctx) && !in_window;
    // Space, Shift+Space and Cmd+Space play, stop and record from a control in a plugin window as from the session
    // (#2007), besides the chords below. Enter still presses a focused button. A Step
    // Sequencer cell, a fret and a note in the piano roll do the same, so Space plays and stops while notes are written and Enter toggles the step
    // or writes the fret; they leave Undo and Redo working too, as they have no text of their own to undo. So does a
    // fader, a pan knob and a surround panner, where they take back what its arrow keys did.
    // A click on a file in the Workspace window gives its list the keyboard: the same goes for it.
    let roll = wants_keys && crate::panels::roll_has_keyboard(ctx);
    let note_grid = roll
        || (wants_keys
            && (crate::panels::step_grid_has_keyboard(ctx)
                || crate::panels::fret_has_keyboard(ctx)
                || crate::panels::workspace_list_has_keyboard(ctx)));
    let slider = wants_keys && crate::widgets::painted_slider_has_keyboard(ctx);
    let transport = note_grid || slider || (wants_keys && crate::panels::plugin_window_has_keyboard(app, ctx));
    // Every focused control keeps the keys it could use itself and leaves the chords (Undo, Save, a window's
    // key) to the session (#2975). A text field, and anything [`covered`] finds over the window, keeps them all.
    let chords = wants_keys && !text_has_keyboard(ctx) && !covered(app, ctx);
    if wants_keys && !transport && !chords {
        return;
    }
    // A scripted press is identified by its exact position in this pass's events, not by matching
    // key/modifier values. A fresh host press with the same chord must still run its own action in
    // addition to the scripted one, while a host auto-repeat runs only a zoom command: egui rewrites
    // an event's `repeat` flag from the physical key state, which says nothing about whether that
    // particular event was injected.
    let scripted = app.scripted_key_press_indices();
    let playing = crate::panels::midi_keyboard_keys::listening(app, ctx);
    // Widgets run after this, so a press or a key the focused control gets earlier in the pass can start a text edit
    // that `chords` and `typing` cannot see yet. A chord or clipboard key coming after one is not the session's, as
    // the field would keep it, whether the control is in the session view or in a floating window. Space and a note
    // grid's Undo and Redo still run. `None` is a press. The MIDI Keyboard window's computer keys play notes instead
    // (#1209), auto-repeats included.
    let events: Vec<Option<(Key, Option<Key>, Modifiers, bool)>> = ctx.input(|i| {
        i.events
            .iter()
            .enumerate()
            .filter_map(|(index, e)| match e {
                egui::Event::Key { key, physical_key, pressed: true, repeat, modifiers } => (!(playing
                    && crate::panels::midi_keyboard_keys::takes(*key, *physical_key, *modifiers)))
                .then(|| Some((*key, *physical_key, *modifiers, *repeat && !scripted.contains(&index)))),
                egui::Event::PointerButton { pressed: true, .. } => Some(None),
                _ => None,
            })
            .collect()
    });
    // Cmd and Ctrl are separate keys only on macOS (asked at runtime so the web build in a Mac browser agrees).
    let mac = ctx.os() == egui::os::OperatingSystem::Mac;
    let windows = ctx.os() == egui::os::OperatingSystem::Windows;
    let popup_open = crate::framework::any_popup_open(ctx);
    // Read here, not while the input is changed below, which holds the context.
    let text = text_has_keyboard(ctx);
    if transport {
        // A Space chord that runs a command here is taken out of the input (with its auto-repeats), so the focused
        // button doesn't also take it as a press. Any other Space chord, such as Alt+Space or one given to a command
        // that doesn't run from here, stays the control's.
        let given = |mods| transport_key(Key::Space, mods, mac, text) || note_grid && history_key(Key::Space, mods, mac).is_some();
        let taken = |mods| given(mods) && space_runs_a_command(mods, mac);
        ctx.input_mut(|i| i.events.retain(|e| !matches!(e, egui::Event::Key { key: Key::Space, pressed: true, modifiers, .. } if taken(*modifiers))));
    }
    let focused = wants_keys || floating && crate::framework::widget_has_keyboard(ctx);
    let typing = in_window && ctx.text_edit_focused();
    let search_before = app.ui.show_search;
    let mut may_edit = false;
    // A click, or Enter or Space for the focused control (the a-z button gives the Keyboard Focus back), earlier in
    // the pass: the widgets run after this and may move the focus, or end the list's, so the keys after it are no
    // longer the list's.
    let mut list_ends = false;
    // The presses seen so far that stay in the input, for `take_key` to step over.
    let mut kept: Vec<(Key, Modifiers)> = Vec::new();
    // An Undo or Redo of this pass waits for a slider.
    let mut history_waits = false;
    for (n, event) in events.iter().copied().enumerate() {
        let Some((key, physical, mods, repeat)) = event else {
            may_edit = true;
            list_ends = true;
            continue;
        };
        list_ends |= wants_keys && matches!(key, Key::Enter | Key::Space);
        // A shortcut that opened a dialog holding back the shortcuts (Ctrl+S asking where to save
        // a new session) ends the pass: the keys after it belong to that dialog, not to the session
        // behind it, and the focus state read above no longer applies.
        // So does one that opened Search, wherever the focus was.
        if shortcuts_held(app) || !search_before && app.ui.show_search {
            // A control that had the keyboard does not get them either: it would act on a key meant for the window
            // that has just opened.
            if wants_keys {
                for (key, _, mods, _) in events[n..].iter().flatten() {
                    take_key(ctx, *key, *mods, kept.iter().filter(|press| **press == (*key, *mods)).count());
                }
            }
            break;
        }
        // Single keys go to the Clip List or the Groups list while it has the Keyboard Focus. Asked for each key,
        // as the one before may have opened a dialog.
        if let Some(c) = crate::panels::list_focus::typed(key, mods)
            && !transport
            && !list_ends
            && !covered(app, ctx)
            && let Some(list) = crate::panels::list_focus::focused_list(app, ctx)
            && (c != '-' || list == crate::panels::list_focus::List::Clips)
        {
            if !repeat {
                crate::panels::list_focus::type_into(app, ctx, list, c);
            }
            take_key(ctx, key, mods, kept.iter().filter(|press| **press == (key, mods)).count());
            continue;
        }
        let named = rebound_key(key, physical, mods, mac);
        let undoes = history_key(named, mods, mac).is_some();
        let history = (note_grid || slider) && undoes;
        let chord = passes_focus(key, mods);
        // A focused marker runs Undo and Redo itself: in turn with its nudges, and keeping itself in view.
        // Cmd+A in the piano roll selects its notes, not the session's clips, and the note edits act on them.
        let press = Press { key, physical, mods };
        let own = undoes && crate::edit_window::marker_has_keyboard(ctx)
            || roll
                && (key == Key::A && mods.command && crate::keymap::keeps_default("edit.select_all") && rebound_for(named, mods, mac).is_none()
                    || focused_roll_edits(app, press, mac, windows));
        let starts_edit = !chord && !(note_grid && note_grid_key(key));
        let passes = chord && chords && !own && !covered(app, ctx) || transport && transport_key(named, mods, mac, text) || history;
        // Space aside, a key given to play, stop or record counts here even without Cmd, Ctrl or Alt: it could be text.
        let fields = (mods.command || mods.ctrl || mods.alt || wants_keys) && key != Key::Space || clipboard_chord(key, mods, windows).is_some();
        if wants_keys && !passes || focused && may_edit && fields && !history {
            may_edit |= starts_edit;
            kept.push((key, mods));
            continue;
        }
        // Enter, Escape, Tab and Shift+Tab belong to a floating window's own controls, and so do
        // the keys a focused control acts on itself (see `kept_by_focus`). Tab with Ctrl, Alt or
        // Cmd moves the edit cursor between clip boundaries, as it does with no window open.
        let focus_tab = key == Key::Tab && !(mods.command || mods.ctrl || mods.alt);
        if floating && (matches!(key, Key::Enter | Key::Escape) || focus_tab || (focused && kept_by_focus(key, mods, typing))) {
            may_edit |= starts_edit;
            kept.push((key, mods));
            continue;
        }
        // An open popup (the MIDI editor's Humanize, say) holds Delete and Backspace even once its widget has lost the
        // focus: Clear must not remove the clip or its notes behind it.
        if popup_open && matches!(key, Key::Delete | Key::Backspace) {
            kept.push((key, mods));
            continue;
        }
        // Undo or Redo after an arrow key that a fader or pan knob takes only as it is drawn waits for that, or the step
        // would be made after it and lose Redo. The keys after it wait behind it.
        let after_arrow = kept.iter().any(|(key, _)| matches!(key, Key::ArrowLeft | Key::ArrowRight | Key::ArrowUp | Key::ArrowDown));
        if history_waits || slider && history && after_arrow {
            if !repeat {
                app.presses_after_panels.push(press);
                history_waits = true;
            }
            take_key(ctx, key, mods, kept.iter().filter(|press| **press == (key, mods)).count());
            continue;
        }
        if root && !repeat && !focused && roll_pointer_decides(app, press, mac, windows) {
            app.presses_after_panels.push(press);
            continue;
        }
        // A key after one that waits: that one runs now, so the two keep their order.
        if root {
            for earlier in std::mem::take(&mut app.presses_after_panels) {
                dispatch(app, earlier, mac, windows);
            }
        }
        let ran = if repeat {
            let key = bracket_typing_plus(key, physical, mods, mac).unwrap_or(named);
            match roll_zoom(app, press, mac) {
                Some(id) => {
                    if REPEATING.contains(&id) {
                        let _ = app.run(id, json!({}));
                    }
                    true
                }
                None => repeating_command(key, mods, mac).map(|(id, params)| app.run(id, params)).is_some(),
            }
        } else {
            dispatch(app, press, mac, windows)
        };
        // The focused control keeps the focus, but not a key that ran a shortcut: it must not act
        // on it too (Space must not also press a focused button). A key no shortcut uses stays
        // with the control, and so does the focus, so a following Enter still presses the focused
        // button rather than the window's default one. A held Space's auto-repeats run nothing,
        // but the key is play/stop's, so they stay away from the control too: no space typed into
        // a value box, no repeated press of a focused button.
        let held_play = repeat && key == Key::Space && !mods.command && !mods.alt;
        // Nor may the control act on the auto-repeats of a chord it was not given.
        if (ran || held_play || wants_keys && repeat) && focused {
            take_key(ctx, key, mods, kept.iter().filter(|press| **press == (key, mods)).count());
        } else {
            may_edit |= starts_edit;
            kept.push((key, mods));
        }
    }
}

/// What still works while a session is being opened: the keys that stop playback stop it, and Quit asks as ever.
/// Each press names its command the way [`handle`] does: by the keys the person set, else by the defaults.
fn stop_or_quit(app: &mut SoundApp, ctx: &egui::Context) {
    let mac = ctx.os() == egui::os::OperatingSystem::Mac;
    // A scripted press can arrive marked as a repeat (see [`handle`]).
    let scripted = app.scripted_key_press_indices();
    let pressed: Vec<(Key, Option<Key>, Modifiers)> = ctx.input(|i| {
        let press = |(index, e): (usize, &egui::Event)| match e {
            egui::Event::Key { key, physical_key, pressed: true, repeat, modifiers } if !*repeat || scripted.contains(&index) => {
                Some((*key, *physical_key, *modifiers))
            }
            _ => None,
        };
        i.events.iter().enumerate().filter_map(press).collect()
    });
    for (key, physical, mods) in pressed {
        let key = rebound_key(key, physical, mods, mac);
        let id = rebound_for(key, mods, mac)
            .or_else(|| if key == Key::Space { space_command(mods, mac) } else { None })
            .or_else(|| command_for(key, mods, mac));
        match id {
            Some("transport.toggle" | "transport.stop") => {
                // (on the focused Cancel button Space is a press)
                if app.engine.transport.playing && !crate::framework::widget_has_keyboard(ctx) {
                    let _ = app.run("transport.stop", json!({}));
                }
            }
            Some("app.quit") => {
                let _ = crate::dialogs::run_or_ask(app, "app.quit", json!({}));
                return;
            }
            _ => {}
        }
    }
}

/// A key press [`handle`] read from this pass's events.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Press {
    key: Key,
    physical: Option<Key>,
    mods: Modifiers,
}

impl Press {
    /// The key press an event is, and whether it is an auto-repeat.
    pub(crate) fn of(event: &egui::Event) -> Option<(Self, bool)> {
        match event {
            egui::Event::Key { key, physical_key, pressed: true, repeat, modifiers } => {
                Some((Self { key: *key, physical: *physical_key, mods: *modifiers }, *repeat))
            }
            _ => None,
        }
    }
}

/// Runs the presses [`handle`] left for after the panels. Undo and Redo waited for a slider's arrow key, and what comes
/// after them for them. Whether the
/// piano roll or the Edit window takes the others depends on the pointer being over the roll, and only now is the
/// roll's place this frame's. With the pointer over it, the roll has already acted on them as it was drawn.
pub(crate) fn run_after_panels(app: &mut SoundApp, ctx: &egui::Context) {
    let mac = ctx.os() == egui::os::OperatingSystem::Mac;
    let windows = ctx.os() == egui::os::OperatingSystem::Windows;
    let mut history = false;
    for press in std::mem::take(&mut app.presses_after_panels) {
        if shortcuts_held(app) {
            break;
        }
        history |= history_command(press.key, press.physical, press.mods, mac).is_some();
        if history || !(notes_take_keys(app) && roll_has_pointer(app)) {
            dispatch(app, press, mac, windows);
            ctx.request_repaint();
        }
    }
}

/// Whether this press is the piano roll's with the pointer over it and the Edit window's otherwise: Split with notes
/// selected, Paste with notes copied, and the range keys I and O.
fn roll_pointer_decides(app: &SoundApp, press: Press, mac: bool, windows: bool) -> bool {
    let decides = match note_key(press, mac, windows) {
        Some(NoteKey::Split) => !app.midi.selected.is_empty(),
        Some(NoteKey::Paste) => !app.engine.note_clipboard.is_empty(),
        Some(_) => false,
        None => press.mods.is_none() && matches!(press.key, Key::I | Key::O) && !given_to_command(press, mac),
    };
    decides && notes_take_keys(app)
}

/// Runs what a press stands for. Returns whether it stood for anything.
fn dispatch(app: &mut SoundApp, press: Press, mac: bool, windows: bool) -> bool {
    // The MIDI editor's own cut, copy, paste, duplicate, split and join run instead of the clip ones, and so does its
    // delete by a key given to Clear.
    if notes_take(app, press, mac, windows)
        || given_to_command(press, mac) && deletes_notes(press, mac) && notes_take_keys(app) && editor_has_notes(app)
    {
        return true;
    }
    if let Some(id) = roll_zoom(app, press, mac) {
        let _ = app.run(id, json!({}));
        return true;
    }
    let Press { key, physical, mods } = press;
    // A shortcut the person set comes before the keys with a meaning of their own, the older clipboard chords among them.
    if rebound(app, rebound_key(key, physical, mods, mac), mods, mac) {
        return true;
    }
    if let Some(id) = legacy_clipboard_command(key, mods, windows) {
        run_shortcut(app, id);
        return true;
    }
    (!released(key, mods, mac) && fixed(app, key, mods, mac))
        || registered(app, key, mods, mac)
        || shifted_symbol_base(key, physical, mods).is_some_and(|base| registered(app, base, mods, mac))
        || bracket_typing_plus(key, physical, mods, mac)
            .is_some_and(|key| !released(key, mods, mac) && fixed(app, key, mods, mac) || registered(app, key, mods, mac))
}

/// The Edit command Windows' older clipboard chords run: Shift+Delete, Ctrl+Insert and Shift+Insert
/// do what Ctrl+X, Ctrl+C and Ctrl+V do. The window layer no longer turns them into clipboard events,
/// so without this Shift+Delete would reach the Delete handlers as a plain delete.
fn legacy_clipboard_command(key: Key, mods: Modifiers, windows: bool) -> Option<&'static str> {
    if matches!(key, Key::Delete | Key::Insert) { clipboard_command(key, mods, windows) } else { None }
}

/// The Edit command a clipboard chord stands for. None for a command that was given other keys, or none.
fn clipboard_command(key: Key, mods: Modifiers, windows: bool) -> Option<&'static str> {
    let command = match clipboard_chord(key, mods, windows)? {
        Clip::Cut => "edit.cut",
        Clip::Copy => "edit.copy",
        Clip::Paste => "edit.paste",
    };
    keeps_default(command).then_some(command)
}

/// Whether a focused control outside the floating windows leaves `key` to the shortcuts: a chord with Cmd,
/// Ctrl or Alt, unless the key is one that moves the focus, presses a control or changes its value.
fn passes_focus(key: Key, mods: Modifiers) -> bool {
    let control = matches!(
        key,
        Key::Tab
            | Key::Enter
            | Key::Space
            | Key::Escape
            | Key::ArrowLeft
            | Key::ArrowRight
            | Key::ArrowUp
            | Key::ArrowDown
            | Key::Home
            | Key::End
            | Key::PageUp
            | Key::PageDown
            | Key::Backspace
            | Key::Delete
            | Key::Insert
    );
    (mods.command || mods.ctrl || mods.alt) && !control
}

/// Whether a step or fret with the focus acts on `key` itself: it moves to another one, or changes the note. None of these
/// starts a text edit.
fn note_grid_key(key: Key) -> bool {
    let moves = matches!(key, Key::ArrowLeft | Key::ArrowRight | Key::ArrowUp | Key::ArrowDown | Key::Home | Key::End | Key::PageUp | Key::PageDown);
    moves || matches!(key, Key::Enter | Key::Plus | Key::Equals | Key::Minus)
}

/// The keys a focused control in a floating window keeps from the shortcuts: the plain arrows
/// (they move a slider) and, while a value box is being typed in, the keys that edit a number
/// (with Shift too, to select) and the box's own chords: copy, cut, paste, select all, undo and
/// redo, and Left and Right with any modifiers, which move the caret by a word or to the line's end. Every other chord
/// (Ctrl+Tab, Ctrl+Up, Ctrl+S) still runs its shortcut.
fn kept_by_focus(key: Key, mods: Modifiers, typing: bool) -> bool {
    let chord = mods.command || mods.ctrl || mods.alt;
    let arrow = matches!(key, Key::ArrowLeft | Key::ArrowRight | Key::ArrowUp | Key::ArrowDown);
    let edits_number = matches!(
        key,
        Key::Num0
            | Key::Num1
            | Key::Num2
            | Key::Num3
            | Key::Num4
            | Key::Num5
            | Key::Num6
            | Key::Num7
            | Key::Num8
            | Key::Num9
            | Key::Minus
            | Key::Plus
            | Key::Period
            | Key::Comma
            | Key::Backspace
            | Key::Delete
            | Key::Home
            | Key::End
    );
    let caret = matches!(key, Key::ArrowLeft | Key::ArrowRight);
    (arrow && !chord) || (typing && (text_chord(key, mods) || caret || (!chord && edits_number)))
}

/// The chords a text field acts on itself: copy, cut, paste, select all, undo and redo.
fn text_chord(key: Key, mods: Modifiers) -> bool {
    (mods.command || mods.ctrl) && !mods.alt && matches!(key, Key::C | Key::X | Key::V | Key::A | Key::Z | Key::Y)
}

/// Whether the focused widget is one of the floating window's own controls.
fn focus_in_floating_window(app: &SoundApp, ctx: &egui::Context) -> bool {
    let Some(layer) = app.dialogs.floating_layer else { return false };
    ctx.memory(|m| m.focused()).and_then(|id| ctx.read_response(id)).is_some_and(|r| r.layer_id == layer)
}

/// Removes one press of `key` with `mods` from this pass's input, the one after `kept` others like it, and the text it
/// typed, so the focused control does not act on a key that ran a shortcut. The other presses stay: one after a click
/// is for the field clicked.
fn take_key(ctx: &egui::Context, key: Key, mods: Modifiers, kept: usize) {
    // Space types " ", which its name doesn't match.
    let typed = if key == Key::Space { " " } else { key.symbol_or_name() };
    let same = |e: &egui::Event| matches!(e, egui::Event::Key { key: k, pressed: true, modifiers, .. } if *k == key && *modifiers == mods);
    ctx.input_mut(|i| {
        let Some((at, _)) = i.events.iter().enumerate().filter(|(_, e)| same(e)).nth(kept) else { return };
        i.events.remove(at);
        // Its text comes before the next press.
        let text = i
            .events
            .iter()
            .enumerate()
            .skip(at)
            .take_while(|(_, e)| !matches!(e, egui::Event::Key { pressed: true, .. } | egui::Event::PointerButton { pressed: true, .. }))
            .find(|(_, e)| matches!(e, egui::Event::Text(t) if t.eq_ignore_ascii_case(typed)))
            .map(|(index, _)| index);
        if let Some(index) = text {
            i.events.remove(index);
        }
    });
}

/// Run the registry or UI command whose shortcut is this chord. Returns whether one matched.
fn registered(app: &mut SoundApp, key: Key, mods: Modifiers, mac: bool) -> bool {
    if let Some(id) = command_for(key, mods, mac) {
        run_shortcut(app, id);
        true
    } else if let Some(id) = ui_command_for(key, mods, mac) {
        let _ = app.run(id, json!({}));
        true
    } else {
        false
    }
}

/// Run the registry command a shortcut stands for, or open its dialog.
fn run_shortcut(app: &mut SoundApp, id: &str) {
    if !edit_open_midi_clip(app, id) && !crate::menus::invoke_shortcut_dialog(app, id) {
        // A key bound to Revert to Saved reads the session on a worker, like its menu entry.
        app.run_chosen(id, json!({}));
    }
}

/// Select All, Clear and Cut with the pointer over a MIDI editor, or a note, Step Sequencer cell or fret focused, stay inside the clip it has open,
/// whatever else is selected: the other clips are out of sight there. With no clip open, Clear and Cut take
/// nothing and say so. False when `id` is another command, or no editor is under the pointer.
fn edit_open_midi_clip(app: &mut SoundApp, id: &str) -> bool {
    use crate::panels::midi_editor::{selected_clip, target_clip};
    if !matches!(id, "edit.select_all" | "edit.clear" | "edit.cut") {
        return false;
    }
    // (the MIDI Event List can float over the docked editor)
    let listed = event_list_has_pointer(app);
    let grid = app
        .docking_context
        .as_ref()
        .is_some_and(|c| crate::panels::step_grid_has_keyboard(c) || crate::panels::fret_has_keyboard(c) || crate::panels::roll_has_keyboard(c));
    let docked = !listed && midi_editor_front(app) && (grid || midi_dock_has_pointer(app));
    if !docked && !listed {
        return false;
    }
    // The list follows the track selection also while the editor stays on its clip.
    let open_clip = if listed { selected_clip } else { target_clip };
    let Some(open) = open_clip(app) else {
        if id == "edit.select_all" {
            return false;
        }
        // Nothing is open here, and what is selected in the tracks isn't what the pointer is on.
        app.ui.say(crate::localization::text("Select a MIDI clip.").into());
        return true;
    };
    if id == "edit.select_all" {
        let _ = app.run("edit.select", json!({"clips": [open]}));
        if docked && piano_roll_shown(app) {
            app.midi.select_all_notes(app.engine.session(), open);
        }
        return true;
    }
    let Some((track, part)) = selected_part(app, open) else { return true };
    let s = app.engine.session();
    if s.edit.selection != part || s.edit.selected_tracks != [track] {
        // Selecting the list's clip itself would open it in the editor too, which stays on another.
        let whole = target_clip(app) == Some(open) && s.find_clip(open).is_some_and(|(_, c)| c.range() == part);
        let only = if whole { json!({"clips": [open]}) } else { json!({"tracks": [track], "start": part.start, "end": part.end, "exact": true}) };
        let _ = app.run("edit.select", only);
    }
    let done = app.run(id, json!({"clips": [open], "start": part.start, "end": part.end}));
    // A locked clip stays, and stays selected.
    if !done.is_ok_and(|r| r["removed"] != 0) {
        return true;
    }
    // In Shuffle the next clip moves into the gap: the next Delete must not take it as well.
    if open_clip(app).is_some_and(|next| selected_part(app, next).is_some()) {
        let _ = app.run("edit.select", json!({"start": part.start}));
    }
    true
}

/// The part of `clip` that is selected, with its track.
fn selected_part(app: &SoundApp, clip: ClipId) -> Option<(TrackId, Range)> {
    let s = app.engine.session();
    let (track, c) = s.find_clip(clip)?;
    let (range, selection) = (c.range(), s.edit.selection);
    if selection.is_empty() {
        return s.edit.selected_clips.contains(&clip).then_some((track, range));
    }
    let part = Range::new(range.start.max(selection.start), range.end.min(selection.end));
    range.overlaps(&selection).then_some((track, part))
}

fn ui_command_for(key: Key, mods: Modifiers, mac: bool) -> Option<&'static str> {
    crate::keymap::on_platform(mac, || {
        crate::menus::UI_COMMANDS
            .iter()
            .filter(|c| keeps_default(c.0))
            .find(|c| crate::keymap::platform_default(c.0, c.3, mac).and_then(parse).is_some_and(|(m, k)| k == key && mods_match(m, mods, mac)))
            .map(|c| c.0)
    })
}

/// Whether these keys were the default of a command the person changed (`keymap::released`).
fn released(key: Key, mods: Modifiers, mac: bool) -> bool {
    crate::keymap::on_platform(mac, || crate::keymap::released(|m, k| k == key && mods_match(m, mods, mac)))
}

/// The command a shortcut the person set (`keymap`) runs for this press.
fn rebound_for(key: Key, mods: Modifiers, mac: bool) -> Option<&'static str> {
    crate::keymap::on_platform(mac, || crate::keymap::rebound_command(|m, k| k == key && mods_match(pressed(m, k, mac), mods, mac)))
}

/// The key by which a shortcut the person set names this press: the one reported or, for a shifted character, the one it
/// is typed with ([`shifted_symbol_base`]), or the bracket key whose place types + ([`bracket_typing_plus`]). The key
/// reported when none of them was given to a command.
fn rebound_key(key: Key, physical: Option<Key>, mods: Modifiers, mac: bool) -> Key {
    let given = |key: &Key| rebound_for(*key, mods, mac).is_some();
    if given(&key) {
        return key;
    }
    let base = shifted_symbol_base(key, physical, mods).filter(given);
    base.or_else(|| bracket_typing_plus(key, physical, mods, mac).filter(given)).unwrap_or(key)
}

/// The commands whose keys reach the session from a plugin window or the Step Sequencer.
const TRANSPORT: [&str; 5] = ["transport.toggle", "transport.play", "transport.stop", "transport.half_speed", "transport.record"];

/// Whether a press reaches the session from a plugin window or the Step Sequencer: the Space chords, or the keys
/// the person gave play, stop, half speed or record instead. A key without Cmd, Ctrl or Alt that was given to one of them
/// stays text while a text field is typed in (`text`).
fn transport_key(key: Key, mods: Modifiers, mac: bool, text: bool) -> bool {
    match rebound_for(key, mods, mac) {
        Some(id) => TRANSPORT.contains(&id) && (mods.command || mods.ctrl || mods.alt || !text),
        None => key == Key::Space,
    }
}

/// Undo or Redo, when a press runs it, by the keys the two have now.
fn history_key(key: Key, mods: Modifiers, mac: bool) -> Option<&'static str> {
    rebound_for(key, mods, mac).or_else(|| command_for(key, mods, mac)).filter(|id| matches!(*id, "edit.undo" | "edit.redo"))
}

/// [`history_key`] for a control that runs Undo and Redo itself, from the press as egui reports it.
pub(crate) fn history_command(key: Key, physical: Option<Key>, mods: Modifiers, mac: bool) -> Option<&'static str> {
    history_key(rebound_key(key, physical, mods, mac), mods, mac)
}

/// Run the command a shortcut the person set names for this press. Returns true when there is one.
fn rebound(app: &mut SoundApp, key: Key, mods: Modifiers, mac: bool) -> bool {
    let Some(id) = rebound_for(key, mods, mac) else { return false };
    run_shortcut(app, id);
    true
}

/// The transport command [`fixed`] runs for a Space chord: Space plays or stops, Shift+Space plays at half speed and
/// Cmd+Space records, while the command has those keys. Alt+Space without Cmd runs none of them.
fn space_command(m: Modifiers, mac: bool) -> Option<&'static str> {
    let (keys, id) = if m.command {
        (Modifiers::COMMAND, "transport.record")
    } else if m.alt {
        return None;
    } else if m.shift {
        (Modifiers::SHIFT, "transport.half_speed")
    } else {
        (Modifiers::NONE, "transport.toggle")
    };
    (!released(Key::Space, keys, mac)).then_some(id)
}

/// The transport command Space, with Shift or Ctrl (Cmd) or alone, runs from a plugin's editor: by the keys the person set,
/// else by the defaults. Like a plugin window ([`transport_key`]), an editor passes on nothing but transport commands.
pub(crate) fn editor_space_command(shift: bool, command: bool) -> Option<&'static str> {
    let mac = cfg!(target_os = "macos");
    let mods = Modifiers { shift, command, ctrl: command && !mac, mac_cmd: command && mac, alt: false };
    match rebound_for(Key::Space, mods, mac) {
        Some(id) => TRANSPORT.contains(&id).then_some(id),
        None => space_command(mods, mac),
    }
}

/// Whether a press of Space with these modifiers runs a command: the same match [`handle`] dispatches it by
/// ([`fixed`], then the registry and UI shortcuts).
fn space_runs_a_command(mods: Modifiers, mac: bool) -> bool {
    rebound_for(Key::Space, mods, mac).is_some()
        || space_command(mods, mac).is_some()
        || command_for(Key::Space, mods, mac).is_some()
        || ui_command_for(Key::Space, mods, mac).is_some()
}

/// The key a shortcut names for a Shift chord the layout reports by its shifted character. With
/// Shift held the platform reports the `/` key as `?` (and `\` as `|`, `[` as `{`, ...), so
/// "Shift+/" never matched a real press, only a scripted one built from the shortcut string. The key's
/// position (`physical_key`, named after the US layout) gives the key back. Only punctuation: a letter
/// or digit position must not stand in for a symbol another layout types there.
pub(crate) fn shifted_symbol_base(key: Key, physical: Option<Key>, mods: Modifiers) -> Option<Key> {
    let shifted = matches!(key, Key::Questionmark | Key::Pipe | Key::OpenCurlyBracket | Key::CloseCurlyBracket | Key::Colon | Key::Plus);
    physical.filter(|p| {
        mods.shift
            && shifted
            && matches!(
                p,
                Key::Slash
                    | Key::Backslash
                    | Key::OpenBracket
                    | Key::CloseBracket
                    | Key::Semicolon
                    | Key::Equals
                    | Key::Comma
                    | Key::Period
                    | Key::Quote
                    | Key::Minus
                    | Key::Backtick
            )
    })
}

/// The bracket key a Cmd or Ctrl chord is meant for on a layout that types + in its place (#1441).
/// egui names a key by the character it types when it has a [`Key`] for it, else by its place on a
/// US keyboard. On German, Spanish and Italian keyboards the key in ]'s place types +, so Cmd+]
/// (Zoom In) never fired there, while ü, è or a dead key in ['s place already arrives as [. A
/// command of Cmd++'s own comes first.
fn bracket_typing_plus(key: Key, physical: Option<Key>, mods: Modifiers, mac: bool) -> Option<Key> {
    physical
        .filter(|p| key == Key::Plus && mods.command && matches!(p, Key::OpenBracket | Key::CloseBracket))
        .filter(|_| rebound_for(key, mods, mac).is_none() && command_for(key, mods, mac).is_none() && ui_command_for(key, mods, mac).is_none())
}

/// The command a host auto-repeat of this chord runs: whatever [`zoom_key`] gives, else a registry
/// command that is one of [`REPEATING`]. A repeat resolves its chord the way a press falls through to
/// these zooms ([`zoom_key`], then the registry) without the earlier [`fixed`] / [`fixed_more`] arms,
/// so an arm added there for one of these chords must keep the two paths in agreement.
fn repeating_command(key: Key, mods: Modifiers, mac: bool) -> Option<(&'static str, serde_json::Value)> {
    // A chord the person gave a command is that command's alone: its auto-repeat runs it when it is one of
    // the repeating zooms, and nothing otherwise.
    if let Some(id) = rebound_for(key, mods, mac) {
        return REPEATING.contains(&id).then(|| (id, json!({})));
    }
    let own = if released(key, mods, mac) { None } else { zoom_key(key, mods, mac) };
    own.or_else(|| command_for(key, mods, mac).filter(|id| REPEATING.contains(id)).map(|id| (id, json!({}))))
}

fn command_for(key: Key, mods: Modifiers, mac: bool) -> Option<&'static str> {
    crate::keymap::on_platform(mac, || {
        soundcraft_engine::command_specs()
            .iter()
            .filter(|c| keeps_default(c.id))
            .find(|c| {
                crate::keymap::platform_default(c.id, c.shortcut, mac).and_then(parse).is_some_and(|(m, k)| k == key && mods_match(m, mods, mac))
            })
            .map(|c| c.id)
    })
}

/// Keys with context-dependent meaning. Returns true when handled. A key that only runs a command which also has a
/// shortcut (F12 records, as Cmd+Space does) goes with that shortcut: a command given other keys, or none, no longer
/// runs by it. Delete and Backspace, and the single keys of Commands Keyboard Focus, do more than the command they can
/// end in, and stay.
fn fixed(app: &mut SoundApp, key: Key, m: Modifiers, mac: bool) -> bool {
    if key == Key::Space
        && let Some(id) = space_command(m, mac)
    {
        // Record from the window asks about takes over edit-locked clips.
        let _ = if id == "transport.record" { app.record_from_window() } else { app.run(id, json!({})) };
        return true;
    }
    let plain = !m.command && !m.alt && !m.ctrl && !m.shift;
    match key {
        Key::S if search_chord(m, mac) && keeps_default("window.search") => {
            let _ = app.run("window.search", json!({}));
            true
        }
        Key::Equals if m.command && !(mac && m.ctrl) && !released(key, Modifiers::COMMAND, mac) => {
            let _ = app.run("window.toggle_mix_edit", json!({}));
            true
        }
        Key::Enter if go_to_end_chord(m, mac) && keeps_default("transport.go_to_end") => {
            let _ = app.run("transport.go_to_end", json!({}));
            true
        }
        // The add-marker key opens the memory-location dialog; the location is added on its OK.
        Key::Enter if plain => {
            let _ = crate::menus::invoke_shortcut_dialog(app, "markers.add");
            true
        }
        // Pro Tools' Delete (Backspace on a Mac laptop) is Clear, as Edit › Clear (Cmd+B) is. In the
        // Edit window only (the one actually drawn), and not while the MIDI editor has a valid target
        // with notes selected: it deletes those.
        Key::Delete | Key::Backspace if plain && edit_has_keys(app) => {
            if crate::panels::midi_editor::target_clip(app).is_none() {
                // No MIDI target can consume the notes any more: drop the stale selection.
                app.midi.selected.clear();
            }
            if notes_take_keys(app) && !app.midi.selected.is_empty() {
                return false;
            }
            run_shortcut(app, "edit.clear");
            true
        }
        // +/- nudge the notes selected in the MIDI editor, not the clips. With an audio clip selected since, the editor
        // has no clip and its old note selection counts for nothing.
        Key::Plus | Key::Equals | Key::Minus
            if plain && notes_take_keys(app) && !app.midi.selected.is_empty() && crate::panels::midi_editor::target_clip(app).is_some() =>
        {
            true
        }
        // I and O set the range's ends while the pointer is over the piano roll.
        Key::I | Key::O if plain && notes_take_keys(app) && roll_has_pointer(app) => true,
        // Shift+=/- step the Grid value and Alt+Shift+=/- the Nudge value; macOS sends Alt+Shift+= as =, not +.
        Key::Plus | Key::Equals | Key::Minus if m.shift && !m.command && !m.ctrl && edit_has_keys(app) => {
            let step = if key == Key::Minus { -1 } else { 1 };
            let _ = app.run(if m.alt { "view.nudge" } else { "view.grid" }, json!({"step": step}));
            true
        }
        // Preferences › MIDI › Use F11 for Wait for Note.
        Key::F11 if plain && app.ui.f11_wait_for_note => {
            let _ = app.run("options.wait_for_note", json!({}));
            true
        }
        Key::F12 if plain && keeps_default("transport.record") => {
            let _ = app.record_from_window();
            true
        }
        Key::F1 | Key::F2 | Key::F3 | Key::F4 if plain => {
            edit_mode_key(app, key);
            true
        }
        Key::Num1 | Key::Num2 | Key::Num3 | Key::Num4 if m.alt && !m.command && !m.ctrl && !m.shift => {
            let f = match key {
                Key::Num1 => Key::F1,
                Key::Num2 => Key::F2,
                Key::Num3 => Key::F3,
                _ => Key::F4,
            };
            edit_mode_key(app, f);
            true
        }
        Key::Backtick if plain => {
            cycle_edit_mode(app);
            true
        }
        Key::F5 if plain => {
            zoom_tool_key(app);
            true
        }
        // F10 is not a tool key: it is the menu bar's key on Windows and Linux (#2164). Pencil is Cmd+6.
        Key::F6 | Key::F7 | Key::F8 | Key::F9 if plain => {
            let _ = app.run("edit.tool", json!({"tool": tool_key(app, key)}));
            true
        }
        // Cmd+6 / Cmd+7 (Ctrl off macOS) are Pencil and the Smart Tool. Cmd+1–5 keep their window and Session
        // keys: egui reports the numeric keypad's digits as the main keyboard's, so the two can't be told apart.
        Key::Num6 | Key::Num7 if mods_match(Modifiers::COMMAND, m, mac) => {
            let tool = if key == Key::Num6 { "pencil" } else { "smart" };
            let _ = app.run("edit.tool", json!({"tool": tool}));
            true
        }
        _ => fixed_more(app, key, m, mac),
    }
}

/// Audition chords use Command on macOS and Control on other platforms.
fn audition_part(key: Key, mods: Modifiers, mac: bool) -> Option<&'static str> {
    if mods.shift || (mac && mods.ctrl) {
        return None;
    }
    match (key, mods.alt, mods.command) {
        (Key::ArrowLeft, true, false) => Some("pre_roll"),
        (Key::ArrowRight, false, true) => Some("post_roll"),
        (Key::ArrowLeft, false, true) => Some("start"),
        (Key::ArrowLeft, true, true) => Some("start_with_pre_roll"),
        (Key::ArrowRight, true, false) => Some("end"),
        (Key::ArrowRight, true, true) => Some("end_with_post_roll"),
        _ => None,
    }
}

/// The rest of [`fixed`]'s keys.
fn fixed_more(app: &mut SoundApp, key: Key, m: Modifiers, mac: bool) -> bool {
    if let Some(part) = audition_part(key, m, mac) {
        // Alt+Left and Alt+Right change the length of the notes selected in the MIDI editor, as +/- nudge them: the
        // editor acts on the press when it is drawn, and it must not also start an audition.
        if matches!(part, "pre_roll" | "end")
            && notes_take_keys(app)
            && !app.midi.selected.is_empty()
            && crate::panels::midi_editor::target_clip(app).is_some()
        {
            return true;
        }
        let _ = app.run("transport.audition", json!({"part": part}));
        return true;
    }
    let plain = !m.command && !m.alt && !m.ctrl && !m.shift;
    match key {
        // `=` is what a bare press of the unlabeled +/- key reports (it has no shift held, so it
        // can never be `Key::Plus`); `Key::Plus` is kept for a keyboard that does send it (e.g. a
        // numpad +). `!m.alt` leaves Alt+= to `window.event_list`'s registered shortcut.
        Key::Plus | Key::Equals | Key::Minus if !m.command && !m.alt && edit_has_keys(app) => {
            let dir = if key == Key::Minus { -1 } else { 1 };
            let _ = app.run("edit.nudge", json!({"direction": dir}));
            true
        }
        // Alt+Tab goes back (off macOS the desktop takes Alt+Tab, so Ctrl+Tab does) and Shift extends the selection.
        // Cmd+Alt+Tab is Tab to Transient, and the Mac's Control+Tab is Pro Tools' Go to Next Clip.
        Key::Tab if !(m.command && (mac || m.alt)) && !(mac && m.ctrl) => {
            let _ = app.run("edit.tab", json!({"back": m.alt || (!mac && m.ctrl), "extend": m.shift}));
            true
        }
        // The registry's key families "Cmd+Alt+0-5" and "Cmd+Ctrl+1-5", which `parse` can't read ("Cmd+Alt+[ / ]" is in `zoom_key`).
        Key::Num0 | Key::Num1 | Key::Num2 | Key::Num3 | Key::Num4 | Key::Num5 if mods_match(Modifiers::COMMAND | Modifiers::ALT, m, mac) => {
            let _ = app.run("clip.rating", json!({"rating": digit(key)}));
            true
        }
        Key::Num1 | Key::Num2 | Key::Num3 | Key::Num4 | Key::Num5 if mods_match(Modifiers::COMMAND | Modifiers::CTRL, m, mac) => {
            let _ = app.run("view.zoom_preset", json!({"preset": digit(key)}));
            true
        }
        // Pro Tools' Control+Up/Down track height, on Ctrl off macOS too (its Start key isn't available there).
        Key::ArrowUp | Key::ArrowDown if m.ctrl && (m.alt || !m.shift) => {
            let id = if key == Key::ArrowUp { "track.height_up" } else { "track.height_down" };
            // Off macOS these keys are not the registry's chord, so `released` does not know them.
            if !keeps_default(id) {
                return false;
            }
            let s = app.engine.session();
            let tracks = crate::edit_window::height_targets(s, m, &s.edit.selected_tracks);
            let _ = app.run(id, if tracks.is_empty() { json!({}) } else { json!({"tracks": tracks}) });
            true
        }
        // Extend Edit Down is Control+Shift+;, which macOS sends as Control+: (so `released` does not know it).
        Key::Semicolon | Key::Colon if mac && m.ctrl && m.shift && !m.alt && !m.command && keeps_default("edit.extend_selection_down") => {
            let _ = app.run("edit.extend_selection_down", json!({}));
            true
        }
        // Ctrl+Shift+Up/Down nudge clip gain off macOS too (the registry's Ctrl is the Mac Control key).
        Key::ArrowUp | Key::ArrowDown if !mac && m.ctrl && m.shift && !m.alt => {
            let id = if key == Key::ArrowUp { "clip.gain_nudge_up" } else { "clip.gain_nudge_down" };
            if !keeps_default(id) {
                return false;
            }
            let _ = app.run(id, json!({}));
            true
        }
        // Down/Up put the left/right locator at the playhead, playing or stopped (#1969).
        // Over the piano roll the arrows transpose its notes instead.
        Key::ArrowUp | Key::ArrowDown if plain && edit_has_keys(app) && !piano_roll_has_pointer(app) => {
            let id = if key == Key::ArrowDown { "edit.left_locator_at_playhead" } else { "edit.right_locator_at_playhead" };
            let _ = app.run(id, json!({}));
            true
        }
        // Left/Right centre the Edit window on the left/right locator (#1969), or on the edit selection's
        // start/end while that locator was never set. Over the piano roll the arrows move its notes instead.
        Key::ArrowLeft | Key::ArrowRight if plain && edit_has_keys(app) && !piano_roll_has_pointer(app) => {
            centre_on_locator(app, key == Key::ArrowRight)
        }
        // Previous and next pattern are the MIDI Editor's: with it out of sight the keys do nothing, rather than
        // move the edit selection to another clip.
        Key::ArrowUp | Key::ArrowDown if mods_match(Modifiers::ALT, m, mac) => !midi_editor_front(app),
        // Commands Keyboard Focus: single-key editing (Edit window only).
        k if !m.command
            && !m.alt
            && !m.ctrl
            && edit_has_keys(app)
            && app.engine.session().edit.keyboard_focus == "commands"
            && commands_focus(app, k, m.shift) =>
        {
            true
        }
        _ => match zoom_key(key, m, mac) {
            Some((id, params)) => {
                let _ = app.run(id, params);
                true
            }
            None => false,
        },
    }
}

/// Select Zoom, or cycle its mode when the shortcut is pressed again. The keyboard lock keeps the
/// current mode but does not prevent selecting Zoom from another tool.
fn zoom_tool_key(app: &mut SoundApp) {
    let edit = &app.engine.session().edit;
    if edit.tool != soundcraft_model::Tool::Zoom {
        let _ = app.run("edit.tool", json!({"tool": "zoom"}));
    } else if !edit.flag("options.edit_tool_mode_keyboard_lock") {
        let mode = match app.engine.zoom_mode() {
            soundcraft_engine::ZoomMode::Normal => "single",
            soundcraft_engine::ZoomMode::Single => "normal",
        };
        let _ = app.run("edit.zoom_mode", json!({"mode": mode}));
    }
}

/// The zoom keys [`fixed`] handles, shared with [`repeating_command`]: T / R zoom the timeline in / out
/// (Commands Focus style) and the registry's "Cmd+Alt+[ / ]", which `parse` can't read, steps the waveform zoom.
fn zoom_key(key: Key, m: Modifiers, mac: bool) -> Option<(&'static str, serde_json::Value)> {
    let plain = !m.command && !m.alt && !m.ctrl && !m.shift;
    match key {
        Key::R | Key::T if plain => {
            let id = if key == Key::T { "view.zoom_in" } else { "view.zoom_out" };
            keeps_default(id).then(|| (id, json!({})))
        }
        Key::OpenBracket | Key::CloseBracket if mods_match(Modifiers::COMMAND | Modifiers::ALT, m, mac) => {
            Some(("view.waveform_zoom", json!({"factor": if key == Key::CloseBracket { 2.0 } else { 0.5 }})))
        }
        Key::OpenBracket | Key::CloseBracket | Key::OpenCurlyBracket | Key::CloseCurlyBracket
            if mods_match(Modifiers::COMMAND | Modifiers::SHIFT, m, mac) =>
        {
            let zoom_in = matches!(key, Key::CloseBracket | Key::CloseCurlyBracket);
            Some(("view.midi_zoom", json!({"factor": if zoom_in { 2.0 } else { 0.5 }})))
        }
        _ => None,
    }
}

/// The MIDI Editor's zoom command a press runs with the pointer over the piano roll: the one that does there what the
/// Edit window's command on these keys does elsewhere. It goes by the keys the zoom commands have now, as [`note_key`]
/// does for the note commands, so keys given to another command run that one.
fn roll_zoom(app: &SoundApp, Press { key, physical, mods }: Press, mac: bool) -> Option<&'static str> {
    if !roll_zooms(app) {
        return None;
    }
    let key = bracket_typing_plus(key, physical, mods, mac).unwrap_or_else(|| rebound_key(key, physical, mods, mac));
    let (id, params) = match rebound_for(key, mods, mac) {
        Some(id) => (id, json!({})),
        None => {
            let own = if released(key, mods, mac) { None } else { zoom_key(key, mods, mac) };
            own.or_else(|| command_for(key, mods, mac).map(|id| (id, json!({}))))?
        }
    };
    match id {
        "view.zoom_in" => Some("ui.midi_zoom_in"),
        "view.zoom_out" => Some("ui.midi_zoom_out"),
        "view.zoom_fit" => Some("ui.midi_fit"),
        // The vertical zooms' keys change the height of the rows.
        "view.waveform_zoom" | "view.midi_zoom" => {
            Some(if params["factor"].as_f64().is_some_and(|f| f < 1.0) { "ui.midi_zoom_out_vertical" } else { "ui.midi_zoom_in_vertical" })
        }
        _ => None,
    }
}

/// Whether the zoom keys are the piano roll's: it is drawn with a clip, and the pointer is over it and not over a
/// window that floats above it.
fn roll_zooms(app: &SoundApp) -> bool {
    midi_editor_drawn(app)
        && piano_roll_has_pointer(app)
        && app
            .docking_context
            .as_ref()
            .is_some_and(|c| c.pointer_hover_pos().and_then(|p| c.layer_id_at(p)).is_none_or(|layer| layer.order == egui::Order::Background))
        && crate::panels::midi_editor::target_clip(app).is_some()
}

/// F1–F4 (and Alt+1–4) choose Shuffle, Slip, Spot and Grid; F4 in Grid switches between Absolute and
/// Relative unless Edit/Tool Mode Keyboard Lock is on. Holding F4 with F1–F3, in either order, adds Snap to Grid.
fn edit_mode_key(app: &mut SoundApp, pressed: Key) {
    let ctx = app.docking_context.clone();
    let held = |k: Key| ctx.as_ref().is_some_and(|c| c.input(|i| i.key_down(k)));
    let (key, snap) = match [Key::F1, Key::F2, Key::F3].into_iter().find(|k| *k != pressed && held(*k)) {
        Some(k) if pressed == Key::F4 => (k, true),
        _ => (pressed, pressed != Key::F4 && held(Key::F4)),
    };
    let ed = &app.engine.session().edit;
    let keep_grid = ed.edit_mode.is_grid() && ed.flag("options.edit_tool_mode_keyboard_lock");
    // F4 pressed first in an F4+F1–F3 chord switched the Grid mode on its own; put that back.
    let flipped = egui::Id::unique("edit_mode_key_grid_before_f4");
    let before =
        (ed.edit_mode.is_grid() && !keep_grid).then(|| if ed.flag(soundcraft_engine::edit::RELATIVE_GRID) { "relative_grid" } else { "grid" });
    let restore = match &ctx {
        Some(c) if pressed == Key::F4 => {
            c.data_mut(|d| d.insert_temp(flipped, before));
            None
        }
        Some(c) if snap => c.data_mut(|d| d.remove_temp::<Option<&'static str>>(flipped)).flatten(),
        _ => None,
    };
    let mode = match key {
        Key::F1 => "shuffle",
        Key::F2 => "slip",
        Key::F3 => "spot",
        _ if keep_grid => return,
        _ => grid_mode(app),
    };
    if let Some(grid) = restore {
        let _ = app.run("edit.mode", json!({"mode": grid}));
    }
    let _ = app.run("edit.mode", json!({"mode": mode, "snap_to_grid": snap}));
}

/// F6–F9 choose the Edit tools; F7 with F6 or F8 held, in either order, chooses the Smart Tool.
fn tool_key(app: &SoundApp, pressed: Key) -> &'static str {
    let ctx = app.docking_context.as_ref();
    let held = |k: Key| ctx.is_some_and(|c| c.input(|i| i.key_down(k)));
    match pressed {
        Key::F6 | Key::F8 if held(Key::F7) => "smart",
        Key::F7 if held(Key::F6) || held(Key::F8) => "smart",
        Key::F6 => "trim",
        Key::F7 => "selector",
        Key::F8 => "grabber",
        // F9.
        _ => "scrubber",
    }
}

/// The key shown after an Edit tool's name: its function key, or Cmd+6 for Pencil, which has none (F10 is the
/// menu bar's, #2164). None once that key was given to another command.
pub fn tool_shortcut(tool: soundcraft_model::Tool) -> Option<&'static str> {
    let key = match tool {
        soundcraft_model::Tool::Pencil => Some("Cmd+6"),
        _ => tool.fkey(),
    };
    key.filter(|key| !crate::keymap::given_away(key))
}

/// What choosing Grid picks: in Grid the other Grid mode, from another mode the one used last.
pub(crate) fn grid_mode(app: &SoundApp) -> &'static str {
    use soundcraft_model::EditMode;
    let ed = &app.engine.session().edit;
    match ed.edit_mode {
        EditMode::Grid => "relative_grid",
        EditMode::GridRelative => "grid",
        _ if ed.flag(soundcraft_engine::edit::RELATIVE_GRID) => "relative_grid",
        _ => "grid",
    }
}

/// ` steps through the Edit modes in F-key order, past a locked Shuffle.
fn cycle_edit_mode(app: &mut SoundApp) {
    use soundcraft_model::EditMode;
    let ed = &app.engine.session().edit;
    let mode = match ed.edit_mode {
        EditMode::Shuffle => "slip",
        EditMode::Slip => "spot",
        EditMode::Spot => grid_mode(app),
        _ if ed.flag(soundcraft_engine::edit::SHUFFLE_LOCK) => "slip",
        _ => "shuffle",
    };
    let _ = app.run("edit.mode", json!({"mode": mode}));
}

/// Single-key commands. Returns true when `key` was handled.
pub(crate) fn commands_focus(app: &mut SoundApp, key: Key, shift: bool) -> bool {
    let id = match key {
        Key::Z if shift => "edit.redo",
        Key::P if shift => "edit.extend_selection_up",
        Key::Semicolon | Key::Colon if shift => "edit.extend_selection_down",
        _ if shift => return false,
        Key::A => "edit.trim_start_to_insertion",
        Key::S => "edit.trim_end_to_insertion",
        Key::D => "edit.fade_to_start",
        Key::G => "edit.fade_to_end",
        Key::F => "edit.fades_create",
        Key::Comma | Key::Period | Key::M | Key::Slash => {
            let direction = if matches!(key, Key::Period | Key::Slash) { 1 } else { -1 };
            let _ = app.run("edit.nudge", json!({"direction": direction, "next": matches!(key, Key::M | Key::Slash)}));
            return true;
        }
        Key::Num0 => "edit.timeline_to_selection",
        Key::O => "edit.selection_to_timeline",
        Key::OpenBracket => "transport.play_selection",
        Key::CloseBracket => "edit.play_timeline",
        Key::B => "edit.separate",
        Key::X => "edit.cut",
        Key::C => "edit.copy",
        Key::V => "edit.paste",
        Key::Z => "edit.undo",
        Key::N => "options.insertion_follows_playback",
        Key::Num1 | Key::Num2 | Key::Num3 | Key::Num4 | Key::Num5 => {
            let _ = app.run("view.zoom_preset", json!({"preset": digit(key)}));
            return true;
        }
        Key::P => {
            move_selection_track(app, -1);
            return true;
        }
        Key::Semicolon => {
            move_selection_track(app, 1);
            return true;
        }
        Key::L | Key::Quote => {
            tab_clip(app, key == Key::L);
            return true;
        }
        Key::E => {
            crate::edit_window::zoom_toggle(app);
            return true;
        }
        _ => return false,
    };
    if !edit_open_midi_clip(app, id) {
        app.run_chosen(id, json!({}));
    }
    true
}

/// Move the edit selection to the track above/below (P / ;).
fn move_selection_track(app: &mut SoundApp, dir: i64) {
    let s = app.engine.session();
    let visible: Vec<u64> = s.tracks.iter().filter(|t| !t.hidden).map(|t| t.id.0).collect();
    let Some(cur) = s.edit.selected_tracks.first().map(|t| t.0) else { return };
    let Some(i) = visible.iter().position(|t| *t == cur) else { return };
    let j = (i as i64 + dir).clamp(0, visible.len() as i64 - 1) as usize;
    if let Some(t) = visible.get(j) {
        let sel = s.edit.selection;
        let _ = app.run("edit.select", json!({"tracks": [t], "start": sel.start, "end": sel.end, "exact": true}));
    }
}

/// Tab to the previous/next clip boundary on the selected tracks (L / '). It moves the insertion as
/// Tab does: during a record pass recording goes on, and the insertion applies after Stop.
pub(crate) fn tab_clip(app: &mut SoundApp, back: bool) {
    let s = app.engine.session();
    let at = s.edit.selection.start;
    let mut edges: Vec<i64> =
        s.tracks.iter().filter(|t| s.edit.selected_tracks.contains(&t.id)).flat_map(|t| t.clips().iter().flat_map(|c| [c.start, c.end()])).collect();
    edges.sort_unstable();
    let next = if back { edges.iter().rev().find(|e| **e < at).copied() } else { edges.iter().find(|e| **e > at).copied() };
    if let Some(n) = next {
        app.move_insertion(n);
    }
}

/// Scroll the Edit window so the left locator (or the `right` one) is in its middle. While that locator was never set,
/// the edit selection's start (or end) goes there instead; returns false then, leaving the key unhandled, when there
/// is only an insertion point.
fn centre_on_locator(app: &mut SoundApp, right: bool) -> bool {
    let s = app.engine.session();
    let selection = s.edit.selection;
    let [l_value, r_value] = soundcraft_engine::cmd::locator_values(&s.edit);
    let set = if right { r_value } else { l_value }.is_some();
    let at = if set {
        let (l, r) = soundcraft_engine::cmd::locators(&s.edit);
        if right { r } else { l }
    } else if selection.start < selection.end {
        if right { selection.end } else { selection.start }
    } else {
        return false;
    };
    let half = timeline_half_width(app) * s.edit.zoom.samples_per_px.max(0.01);
    if app.run("view.scroll", json!({"to": at.saturating_sub(soundcraft_time::to_samples(half)).max(0)})).is_ok() {
        // Zoom keeps a locator brought here in the middle, as long as the edit selection stays what it is now.
        app.edit_layout.centred_locator = set.then_some((at, selection.start, selection.end));
    }
    true
}

fn timeline_half_width(app: &SoundApp) -> f64 {
    let [x0, _, x1, _] = app.edit_layout.timeline;
    f64::from((x1 - x0).max(0.0)) / 2.0
}

/// Whether a key pressed now is the Edit window's: it comes from the main window, showing Edit, as it always does beside
/// a Mix window of its own. The keys that change what only Edit shows (Delete, nudge, the single keys) go by this.
fn edit_has_keys(app: &SoundApp) -> bool {
    !crate::mix_window::pass_is_separate(app) && (app.ui.mix_separate || app.ui.window == MainWindow::Edit)
}

/// Whether the MIDI editor's body was drawn on the last frame, and is still in front: docking
/// records its rect only when it draws the body (shortcuts run before the panels draw), and a
/// layout change since, such as a tab moved over it, has not redrawn the dock yet. Open behind
/// another tab, its notes aren't on screen and its keys aren't read, so Delete is the Edit
/// window's Clear there (#1627).
pub(crate) fn midi_editor_drawn(app: &SoundApp) -> bool {
    // A key pressed in a Mix window of its own never reaches the editor.
    piano_roll_shown(app) && edit_has_keys(app) && midi_editor_front(app)
}

/// Whether a key can mean the notes selected in the piano roll: it is on screen, and the key isn't for something else
/// ([`keys_are_elsewhere`]).
fn notes_take_keys(app: &SoundApp) -> bool {
    midi_editor_drawn(app) && !keys_are_elsewhere(app)
}

/// Whether a key now is not for the notes selected in the piano roll: the editor stays on a clip the selection has
/// left, the pointer isn't over the editor, and no note in the roll has the keyboard.
pub(crate) fn keys_are_elsewhere(app: &SoundApp) -> bool {
    use crate::panels::midi_editor::{selected_clip, target_clip};
    let over_editor =
        midi_dock_has_pointer(app) && !window_has_pointer(app, crate::panels::windows::EVENT_LIST) && !window_has_pointer(app, "Score Editor");
    let focused = app.docking_context.as_ref().is_some_and(crate::panels::roll_has_keyboard);
    selected_clip(app) != target_clip(app) && !over_editor && !focused
}

/// Whether the MIDI editor is on screen, in any of its views. The Mix window has none, and leaves the rect as it was.
fn midi_editor_front(app: &SoundApp) -> bool {
    (app.ui.mix_separate || app.ui.window == MainWindow::Edit) && midi_dock_drawn(app)
}

/// Whether the MIDI editor's dock drew it, in any of its views.
fn midi_dock_drawn(app: &SoundApp) -> bool {
    app.ui.show_midi_editor
        && app.ui.docking.layout().panel_state(&crate::docking::Panel::Midi) == craft_behavior::dock::PanelState::Front
        && app.docking_context.as_ref().is_some_and(|c| c.data(|d| d.get_temp::<egui::Rect>(egui::Id::unique("soundcraft-midi-body"))).is_some())
}

/// What the MIDI editor does with its notes on the keys of an Edit command, which works on clips elsewhere.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NoteKey {
    Cut,
    Copy,
    Paste,
    Duplicate,
    Split,
    Join,
}

/// The note command a press stands for, by the keys the Edit commands have now: a shortcut the person set works on notes
/// as it does on clips, and keys that were taken from a command do so on neither.
pub(crate) fn note_key(Press { key, physical, mods }: Press, mac: bool, windows: bool) -> Option<NoteKey> {
    let given = rebound_for(rebound_key(key, physical, mods, mac), mods, mac);
    // On a Mac, Cmd+Ctrl+X is Cut Clip Gain, not Cut.
    let clipboard = || clipboard_command(key, mods, windows).filter(|_| !(mac && mods.ctrl));
    match given.or_else(clipboard).or_else(|| command_for(key, mods, mac))? {
        "edit.cut" => Some(NoteKey::Cut),
        "edit.copy" => Some(NoteKey::Copy),
        "edit.paste" => Some(NoteKey::Paste),
        "edit.duplicate" => Some(NoteKey::Duplicate),
        "edit.separate" => Some(NoteKey::Split),
        "edit.heal" => Some(NoteKey::Join),
        _ => None,
    }
}

/// Whether a press deletes the notes selected in the MIDI editor: plain Delete or Backspace (Shift+Delete is Windows' Cut
/// chord, #1473), unless the person gave it to a command other than Clear.
pub(crate) fn deletes_notes(Press { key, mods, .. }: Press, mac: bool) -> bool {
    mods.is_none() && matches!(key, Key::Delete | Key::Backspace) && rebound_for(key, mods, mac).is_none_or(|id| id == "edit.clear")
}

/// Whether the person gave these keys to a command. They run only that then, and the MIDI editor leaves them.
fn given_to_command(Press { key, physical, mods }: Press, mac: bool) -> bool {
    rebound_for(rebound_key(key, physical, mods, mac), mods, mac).is_some()
}

/// The modifiers `key` was pressed with in this pass, auto-repeats included, if they fit and the keys were not given to a
/// command. The pass's own modifiers are those at its end: a quick Shift+Up can have let go of Shift by then.
pub(crate) fn pressed_for_itself(i: &egui::InputState, key: Key, mac: bool, fits: impl Fn(Modifiers) -> bool) -> Option<Modifiers> {
    let own = |(press, _): (Press, bool)| (press.key == key && fits(press.mods) && !given_to_command(press, mac)).then_some(press.mods);
    i.events.iter().filter_map(Press::of).find_map(own)
}

/// Whether the MIDI editor takes this press for its notes: paste and split with the pointer on the roll, as that is where
/// they work, and the others wherever it is.
fn notes_take(app: &SoundApp, press: Press, mac: bool, windows: bool) -> bool {
    let Some(action) = note_key(press, mac, windows) else { return false };
    notes_take_keys(app)
        && match action {
            NoteKey::Paste => roll_has_pointer(app) && !app.engine.note_clipboard.is_empty(),
            NoteKey::Split => roll_has_pointer(app) && !app.midi.selected.is_empty(),
            NoteKey::Cut | NoteKey::Copy | NoteKey::Duplicate | NoteKey::Join => editor_has_notes(app),
        }
}

/// Whether the MIDI editor is open on a clip with notes selected.
fn editor_has_notes(app: &SoundApp) -> bool {
    midi_editor_drawn(app) && !app.midi.selected.is_empty() && crate::panels::midi_editor::target_clip(app).is_some()
}

/// Whether the MIDI editor, drawn now, can take this chord for its notes, wherever the pointer is: copy, cut,
/// duplicate, join and split with notes selected, and paste with notes copied, on the keys these commands
/// have now ([`note_key`]). The pointer decides only what the key does once it arrives ([`roll_pointer_decides`]),
/// so it is left out here: the macOS menu bar reads this a few times a second, and the key can come before
/// the next time. The menu bar keeps an item with such a key equivalent enabled, as AppKit would otherwise
/// take the key of a disabled item and no window would see it. The session's own check for that item (a
/// clip on the clipboard, an edit selection) knows nothing about the notes.
pub fn midi_editor_takes_chord(app: &SoundApp, key: Key, mods: Modifiers, mac: bool) -> bool {
    midi_editor_drawn(app)
        && match note_key(Press { key, physical: None, mods }, mac, false) {
            Some(NoteKey::Cut | NoteKey::Copy | NoteKey::Duplicate | NoteKey::Join) => editor_has_notes(app),
            Some(NoteKey::Paste) => !app.engine.note_clipboard.is_empty(),
            Some(NoteKey::Split) => !app.midi.selected.is_empty(),
            None => false,
        }
}

/// Whether a chord edits notes while the piano roll has the keyboard. Copy, Cut, Duplicate and Join need no selection
/// there: they take the focused note. Split and Paste go by the pointer, so without it on the roll they are the session's.
fn focused_roll_edits(app: &SoundApp, press: Press, mac: bool, windows: bool) -> bool {
    match note_key(press, mac, windows) {
        Some(NoteKey::Cut | NoteKey::Copy | NoteKey::Duplicate | NoteKey::Join) => true,
        Some(NoteKey::Paste) => roll_has_pointer(app) && !app.engine.note_clipboard.is_empty(),
        Some(NoteKey::Split) => roll_has_pointer(app),
        None => false,
    }
}

/// Whether the pointer is on the piano roll itself, not the keys, header or velocity lane.
fn roll_has_pointer(app: &SoundApp) -> bool {
    piano_roll_has_pointer(app)
        && app.docking_context.as_ref().is_some_and(|c| {
            let roll = c.data(|d| d.get_temp::<egui::Rect>(egui::Id::unique("soundcraft-midi-roll")));
            c.pointer_hover_pos().zip(roll).is_some_and(|(p, r)| r.contains(p))
        })
}

/// Whether the pointer is over the MIDI editor, whose piano roll moves the selected notes with the arrow keys.
fn piano_roll_has_pointer(app: &SoundApp) -> bool {
    piano_roll_shown(app) && midi_dock_has_pointer(app)
}

/// Whether the pointer is over the docked MIDI editor, in any of its views. The dock is in the main window, and so not
/// under a pointer in a Mix window of its own.
fn midi_dock_has_pointer(app: &SoundApp) -> bool {
    app.ui.show_midi_editor
        && !crate::mix_window::pass_is_separate(app)
        && app.docking_context.as_ref().is_some_and(|c| {
            let body = c.data(|d| d.get_temp::<egui::Rect>(egui::Id::unique("soundcraft-midi-body")));
            c.pointer_hover_pos().zip(body).is_some_and(|(p, r)| r.contains(p))
        })
}

/// Whether the pointer is over the MIDI Event List window.
fn event_list_has_pointer(app: &SoundApp) -> bool {
    app.ui.show_event_list && window_has_pointer(app, crate::panels::windows::EVENT_LIST)
}

/// Whether the pointer is over the floating window with this id.
fn window_has_pointer(app: &SoundApp, id: &str) -> bool {
    app.docking_context.as_ref().is_some_and(|c| c.pointer_hover_pos().and_then(|p| c.layer_id_at(p)).is_some_and(|l| l.id == egui::Id::unique(id)))
}

/// The MIDI editor is open on the piano roll: the Step Sequencer view has no notes to select or move.
fn piano_roll_shown(app: &SoundApp) -> bool {
    app.ui.show_midi_editor
        && soundcraft_engine::cmd::MidiEditorView::current(app.engine.session()) == soundcraft_engine::cmd::MidiEditorView::PianoRoll
}

fn digit(key: Key) -> u8 {
    key.name().parse().unwrap_or(0)
}

/// Shortcut text for display. The registry stores macOS-style strings ("Cmd+N"); off macOS the Cmd
/// modifier is the Ctrl key. Mac-only Control chords ("Cmd+Ctrl+S") have no key there, so they show nothing.
pub fn shortcut_label(s: &str, mac: bool) -> String {
    if s.contains(", ") {
        // The keys of a command with several, each as it is by itself.
        return s.split(", ").map(|keys| shortcut_label(keys, mac)).filter(|keys| !keys.is_empty()).collect::<Vec<_>>().join(", ");
    }
    let has = |m: &str| s.split('+').any(|p| p == m);
    if mac || (!has("Cmd") && !has("Ctrl")) || parse(s).is_some_and(|(m, k)| ctrl_arrow(m, k)) {
        return s.to_string();
    }
    if has("Ctrl") {
        return String::new();
    }
    s.split('+').map(|p| if p == "Cmd" { "Ctrl" } else { p }).collect::<Vec<_>>().join("+")
}

/// The label shown for a shortcut: the key names are translated, so "Space" can read as the
/// local name of that key.
pub fn display_shortcut(s: &str, mac: bool) -> String {
    let shown = |part: &str| {
        let key = format!("key:{part}");
        let translated = crate::localization::text(&key);
        if translated == key { part.to_owned() } else { translated.to_owned() }
    };
    let keys = |keys: &str| keys.split('+').map(shown).collect::<Vec<_>>().join("+");
    shortcut_label(s, mac).split(", ").map(keys).collect::<Vec<_>>().join(", ")
}

#[cfg(test)]
mod label_tests {
    use super::shortcut_label;

    #[test]
    fn cmd_becomes_ctrl_off_mac() {
        assert_eq!(shortcut_label("Cmd+N", false), "Ctrl+N");
        assert_eq!(shortcut_label("Cmd+Shift+W", false), "Ctrl+Shift+W");
        assert_eq!(shortcut_label("Cmd+Alt+B", false), "Ctrl+Alt+B");
        assert_eq!(shortcut_label("Cmd+,", false), "Ctrl+,");
        assert_eq!(shortcut_label("Shift+R", false), "Shift+R");
        assert_eq!(shortcut_label("Cmd+Ctrl+S", false), "");
        assert_eq!(shortcut_label("", false), "");
        assert_eq!(shortcut_label("Ctrl+Up", false), "Ctrl+Up");
        assert_eq!(shortcut_label("Ctrl+Shift+Down", false), "Ctrl+Shift+Down");
        assert_eq!(shortcut_label("Ctrl+Shift+P", false), "");
        assert_eq!(shortcut_label("Ctrl+Alt+L", false), "");
    }

    #[test]
    fn unchanged_on_mac() {
        for s in ["Cmd+N", "Cmd+Shift+W", "Cmd+Alt+B", "Shift+R", "Cmd+Ctrl+S"] {
            assert_eq!(shortcut_label(s, true), s);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Clip, clipboard_chord, clipboard_keys, command_for, ctrl_arrow, legacy_clipboard_command, mods_match, parse, search_chord, shortcut_label,
        ui_command_for,
    };
    use egui::{Key, Modifiers};

    /// Ctrl held on Windows or Linux, as egui reports it.
    const PC_CTRL: Modifiers = Modifiers { ctrl: true, command: true, ..Modifiers::NONE };
    /// Cmd held on macOS.
    const MAC_CMD: Modifiers = Modifiers { mac_cmd: true, command: true, ..Modifiers::NONE };

    fn want(s: &str) -> Modifiers {
        parse(s).map(|(m, _)| m).unwrap()
    }

    #[test]
    fn clipboard_chords_are_the_platform_ones() {
        for (key, clip) in [(Key::X, Clip::Cut), (Key::C, Clip::Copy), (Key::V, Clip::Paste)] {
            assert_eq!(clipboard_chord(key, PC_CTRL, true), Some(clip));
            assert_eq!(clipboard_chord(key, MAC_CMD, false), Some(clip));
            assert_eq!(clipboard_chord(key, Modifiers::NONE, true), None, "a bare letter is a single-key command");
            assert_eq!(clipboard_chord(key, Modifiers { shift: true, ..PC_CTRL }, true), None, "Cmd+Shift+V is Paste Special");
        }
        let shift = Modifiers { shift: true, ..Modifiers::NONE };
        assert_eq!(clipboard_chord(Key::Delete, shift, true), Some(Clip::Cut));
        assert_eq!(clipboard_chord(Key::Insert, PC_CTRL, true), Some(Clip::Copy));
        assert_eq!(clipboard_chord(Key::Insert, shift, true), Some(Clip::Paste));
        assert_eq!(clipboard_chord(Key::Delete, shift, false), None, "Shift+Delete is a Windows chord");
        assert_eq!(clipboard_chord(Key::Insert, shift, false), None);
        assert_eq!(clipboard_chord(Key::Copy, Modifiers::NONE, false), Some(Clip::Copy));
    }

    /// One pass over a focused single-line field holding `text`, with `events` as host input.
    fn field_pass(ctx: &egui::Context, text: &mut String, events: Vec<egui::Event>) -> Vec<egui::Event> {
        let mut seen = Vec::new();
        let input = egui::RawInput { events, ..Default::default() };
        let mut out = ctx.run_ui(input, |ui| {
            clipboard_keys(ui.ctx(), &[]);
            seen = ui.ctx().input(|i| i.events.clone());
            ui.add(egui::TextEdit::singleline(text)).request_focus();
        });
        out.textures_delta.clear();
        seen
    }

    fn press(key: Key, modifiers: Modifiers) -> egui::Event {
        egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }
    }

    #[test]
    fn a_focused_text_field_gets_clipboard_chords_as_clipboard_events() {
        let ctx = egui::Context::default();
        let mut text = String::from("tempo");
        field_pass(&ctx, &mut text, Vec::new());
        field_pass(&ctx, &mut text, Vec::new());
        assert!(ctx.egui_wants_keyboard_input(), "the field is editing");
        field_pass(&ctx, &mut text, vec![press(Key::A, PC_CTRL)]);
        // Copy leaves the text; cut removes the selection. Both keys reach the field as events.
        let seen = field_pass(&ctx, &mut text, vec![press(Key::C, PC_CTRL)]);
        assert!(matches!(seen.as_slice(), [egui::Event::Copy]), "{seen:?}");
        assert_eq!(text, "tempo");
        let seen = field_pass(&ctx, &mut text, vec![press(Key::X, PC_CTRL)]);
        assert!(matches!(seen.as_slice(), [egui::Event::Cut]), "{seen:?}");
        assert_eq!(text, "", "Ctrl+X cut the selected text");
        // A paste keeps its key (the text comes from the window in the next pass).
        let seen = field_pass(&ctx, &mut text, vec![press(Key::V, PC_CTRL)]);
        assert!(matches!(seen.as_slice(), [egui::Event::Key { key: Key::V, .. }]), "{seen:?}");
    }

    /// What a tool window in an OS window of its own leaves to the session goes by what has the keyboard in it.
    #[test]
    fn a_tool_window_keeps_the_keys_its_focused_control_uses() {
        let (field, button) = (egui::Id::unique("field"), egui::Id::unique("button"));
        let left = |focus: Option<egui::Id>, keys: &[(Key, Modifiers)]| {
            let ctx = egui::Context::default();
            let mut text = String::new();
            let mut pass = |events: Vec<egui::Event>| {
                let mut out = ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| {
                    super::leave_keys_to_session(ui.ctx());
                    if let Some(id) = focus {
                        ui.memory_mut(|m| m.request_focus(id));
                    }
                    ui.add(egui::TextEdit::singleline(&mut text).id(field));
                    ui.interact(egui::Rect::from_min_size(egui::pos2(0.0, 60.0), egui::vec2(20.0, 20.0)), button, egui::Sense::click());
                });
                out.textures_delta.clear();
            };
            // The focus is there before the keys come.
            pass(Vec::new());
            pass(Vec::new());
            pass(keys.iter().map(|(key, mods)| press(*key, *mods)).collect());
            let left = ctx.data_mut(|d| d.remove_temp::<super::ToolKeys>(super::keys_from_tool_windows_id())).unwrap_or_default().events;
            left.iter().filter_map(|e| if let egui::Event::Key { key, .. } = e { Some(*key) } else { None }).collect::<Vec<_>>()
        };
        let none = Modifiers::NONE;
        let keys = [(Key::Space, none), (Key::Backspace, none), (Key::ArrowLeft, none), (Key::S, MAC_CMD)];
        assert!(left(Some(field), &keys).is_empty(), "a text field keeps every key");
        assert_eq!(left(Some(button), &keys), [Key::S], "a control keeps the keys it acts on itself");
        assert_eq!(left(None, &keys), keys.map(|(key, _)| key), "with nothing focused they are the session's");
        assert_eq!(left(None, &[(Key::Escape, none), (Key::Tab, none), (Key::Space, none)]), [Key::Space], "Escape and Tab are the window's");
    }

    #[test]
    fn without_a_text_field_clipboard_chords_stay_keys_for_the_clip_commands() {
        let ctx = egui::Context::default();
        let pass = |events: Vec<egui::Event>| {
            let mut seen = Vec::new();
            let mut out = ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| {
                clipboard_keys(ui.ctx(), &[]);
                seen = ui.ctx().input(|i| i.events.clone());
            });
            out.textures_delta.clear();
            seen
        };
        for key in [Key::X, Key::V] {
            let seen = pass(vec![press(key, PC_CTRL)]);
            assert!(matches!(seen.as_slice(), [egui::Event::Key { key: k, .. }] if *k == key), "{seen:?}");
            assert_eq!(command_for(key, PC_CTRL, false), Some(if key == Key::X { "edit.cut" } else { "edit.paste" }));
        }
        // Copy keeps its key for Edit › Copy and is also offered to selected label text.
        let seen = pass(vec![press(Key::C, PC_CTRL)]);
        assert!(matches!(seen.as_slice(), [egui::Event::Key { key: Key::C, .. }, egui::Event::Copy]), "{seen:?}");
        assert_eq!(command_for(Key::C, PC_CTRL, false), Some("edit.copy"));
    }

    #[test]
    fn only_the_platforms_own_clipboard_chords_reach_the_system_clipboard() {
        let ctx = egui::Context::default();
        let at = |x: f32| egui::pos2(x, 6.0);
        let button = |x: f32, pressed: bool| egui::Event::PointerButton {
            pos: at(x),
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        // One pass over a selectable label; returns the clipboard text the finished pass sends out.
        let pass = |events: Vec<egui::Event>, scripted: &[usize]| {
            let mut out = ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| {
                clipboard_keys(ui.ctx(), scripted);
                ui.label("selected label text");
            });
            out.textures_delta.clear();
            out.platform_output
                .commands
                .into_iter()
                .filter_map(|c| match c {
                    egui::OutputCommand::CopyText(text) => Some(text),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        pass(Vec::new(), &[]);
        // Drag across the label to select its text.
        pass(vec![egui::Event::PointerMoved(at(1.0)), button(1.0, true)], &[]);
        pass(vec![egui::Event::PointerMoved(at(400.0))], &[]);
        pass(vec![button(400.0, false)], &[]);
        assert!(pass(vec![press(Key::C, PC_CTRL)], &[]).iter().any(|t| t.contains("label")), "a user's Ctrl+C copies the selection");
        assert_eq!(pass(vec![press(Key::C, PC_CTRL)], &[0]), Vec::<String>::new(), "a scripted Ctrl+C copies nothing");
        // In a text field a scripted chord stays a key: no clipboard event, and the text is untouched.
        let mut text = String::from("tempo");
        field_pass(&ctx, &mut text, Vec::new());
        field_pass(&ctx, &mut text, Vec::new());
        field_pass(&ctx, &mut text, vec![press(Key::A, PC_CTRL)]);
        let mut seen = Vec::new();
        for key in [Key::C, Key::X, Key::V] {
            let mut out = ctx.run_ui(egui::RawInput { events: vec![press(key, PC_CTRL)], ..Default::default() }, |ui| {
                clipboard_keys(ui.ctx(), &[0]);
                seen.extend(ui.ctx().input(|i| i.events.clone()));
                ui.add(egui::TextEdit::singleline(&mut text)).request_focus();
            });
            out.textures_delta.clear();
            assert!(!out.platform_output.commands.iter().any(|c| matches!(c, egui::OutputCommand::CopyText(_))), "scripted {key:?}");
        }
        assert!(seen.iter().all(|e| matches!(e, egui::Event::Key { .. })), "{seen:?}");
        assert_eq!(text, "tempo", "the scripted cut left the field alone");
    }

    #[test]
    fn a_focused_session_view_leaves_clipboard_chords_to_the_clip_commands() {
        let ctx = egui::Context::default();
        let view = crate::framework::session_view_id(true);
        let pass = |events: Vec<egui::Event>| {
            let mut seen = Vec::new();
            let mut out = ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| {
                clipboard_keys(ui.ctx(), &[]);
                seen = ui.ctx().input(|i| i.events.clone());
                let rect = ui.available_rect_before_wrap();
                ui.interact(rect, view, egui::Sense::click()).request_focus();
            });
            out.textures_delta.clear();
            seen
        };
        pass(Vec::new());
        pass(Vec::new());
        assert_eq!(ctx.memory(|m| m.focused()), Some(view), "the session view has the keyboard");
        for key in [Key::X, Key::C, Key::V] {
            let seen = pass(vec![press(key, PC_CTRL)]);
            assert!(
                matches!(seen.first(), Some(egui::Event::Key { key: k, .. }) if *k == key),
                "the chord still reaches the shortcut handler as a key: {seen:?}"
            );
            assert!(!seen.iter().any(|e| matches!(e, egui::Event::Cut | egui::Event::Paste(_))), "{seen:?}");
        }
    }

    #[test]
    fn a_paste_for_a_field_the_keyboard_left_is_dropped() {
        let ctx = egui::Context::default();
        let (mut a, mut b) = (String::new(), String::new());
        // One pass over two fields; `click` moves the keyboard to field 'a' or 'b' after the input.
        let mut pass = |events: Vec<egui::Event>, click: Option<char>| {
            let mut out = ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| {
                clipboard_keys(ui.ctx(), &[]);
                let ra = ui.add(egui::TextEdit::singleline(&mut a));
                let rb = ui.add(egui::TextEdit::singleline(&mut b));
                match click {
                    Some('a') => ra.request_focus(),
                    Some('b') => rb.request_focus(),
                    _ => {}
                }
            });
            out.textures_delta.clear();
        };
        let paste = |text: &str| vec![egui::Event::Paste(text.into())];
        pass(Vec::new(), Some('a'));
        pass(Vec::new(), Some('a'));
        // Ctrl+V in `a`, and the window's text arrives in the next pass: `a` gets it.
        pass(vec![press(Key::V, PC_CTRL)], None);
        pass(paste("one"), None);
        // Ctrl+V in `a`, then a click on `b` in the same pass: the text is for neither field now.
        pass(vec![press(Key::V, PC_CTRL)], Some('b'));
        pass(paste("two"), None);
        // Wayland reads the clipboard asynchronously, so the text can arrive passes later: it
        // still goes to `a` if `a` kept the keyboard, and nowhere if the keyboard moved.
        pass(Vec::new(), Some('a'));
        pass(vec![press(Key::V, PC_CTRL)], None);
        pass(Vec::new(), None);
        pass(Vec::new(), None);
        pass(paste("three"), None);
        pass(vec![press(Key::V, PC_CTRL)], Some('b'));
        pass(Vec::new(), None);
        pass(Vec::new(), None);
        pass(paste("four"), None);
        drop(pass);
        assert_eq!(a, "onethree");
        assert_eq!(b, "", "the pastes asked for in the other field");
    }

    #[test]
    fn a_dropped_paste_leaves_a_later_scripted_chord_a_key() {
        let ctx = egui::Context::default();
        let (mut a, mut b) = (String::new(), String::from("tempo"));
        let mut pass = |events: Vec<egui::Event>, scripted: &[usize], click: Option<char>| {
            let mut out = ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| {
                clipboard_keys(ui.ctx(), scripted);
                let ra = ui.add(egui::TextEdit::singleline(&mut a));
                let rb = ui.add(egui::TextEdit::singleline(&mut b));
                match click {
                    Some('a') => ra.request_focus(),
                    Some('b') => rb.request_focus(),
                    _ => {}
                }
            });
            out.textures_delta.clear();
        };
        pass(Vec::new(), &[], Some('a'));
        pass(Vec::new(), &[], Some('a'));
        // Ctrl+V in `a`, then the keyboard moves to `b`, where everything gets selected.
        pass(vec![press(Key::V, PC_CTRL)], &[], Some('b'));
        pass(vec![press(Key::A, PC_CTRL)], &[], None);
        // The text for `a` arrives together with a scripted Ctrl+X behind it.
        pass(vec![egui::Event::Paste("one".into()), press(Key::X, PC_CTRL)], &[1], None);
        drop(pass);
        assert_eq!(a, "", "the paste was for a field that lost the keyboard");
        assert_eq!(b, "tempo", "the scripted Ctrl+X stayed a key and cut nothing");
    }

    #[test]
    fn take_key_removes_only_the_press_that_ran_and_its_text() {
        let click =
            egui::Event::PointerButton { pos: egui::pos2(1.0, 1.0), button: egui::PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE };
        let down = || press(Key::Z, PC_CTRL);
        let text = || egui::Event::Text("z".into());
        // Released in between, or egui would take the second press for an auto-repeat.
        let up = egui::Event::Key { key: Key::Z, physical_key: None, pressed: false, repeat: false, modifiers: PC_CTRL };
        let events = vec![down(), text(), up.clone(), click.clone(), down(), text()];
        for (kept, left) in
            [(0, vec![up.clone(), click.clone(), down(), text()]), (1, vec![down(), text(), up.clone(), click.clone()]), (2, events.clone())]
        {
            // A new context each time: egui keeps the keys held across passes.
            let ctx = egui::Context::default();
            let mut seen = Vec::new();
            let mut out = ctx.run_ui(egui::RawInput { events: events.clone(), ..Default::default() }, |ui| {
                super::take_key(ui.ctx(), Key::Z, PC_CTRL, kept);
                seen = ui.ctx().input(|i| i.events.clone());
            });
            out.textures_delta.clear();
            assert_eq!(seen, left, "{kept}");
        }
    }

    #[test]
    fn ctrl_is_cmd_off_macos() {
        assert!(mods_match(want("Cmd+S"), PC_CTRL, false));
        assert!(mods_match(want("Cmd+Shift+N"), Modifiers { shift: true, ..PC_CTRL }, false));
        assert!(mods_match(want("Cmd+X"), PC_CTRL, false));
        assert!(!mods_match(want("Cmd+Ctrl+X"), PC_CTRL, false));
        assert!(!mods_match(want("Cmd+S"), Modifiers::NONE, false));
        assert!(!search_chord(PC_CTRL, false));
    }

    #[test]
    fn comma_follows_the_runtime_platform_and_rebindings() {
        use crate::keymap::{Rebinds, on_platform, sync};
        for mac in [true, false] {
            on_platform(mac, || {
                let mut shortcuts = Rebinds::default();
                let mods = if mac { MAC_CMD } else { PC_CTRL };
                sync(&shortcuts);
                assert_eq!(command_for(Key::Comma, mods, mac), Some(if mac { "setup.preferences" } else { "clip.identify_sync_point" }));
                shortcuts.set("setup.preferences", Some("Cmd+Alt+F9")).unwrap();
                sync(&shortcuts);
                assert_ne!(command_for(Key::Comma, mods, mac), Some("setup.preferences"));
                shortcuts.set("setup.preferences", None).unwrap();
                sync(&shortcuts);
                assert_ne!(command_for(Key::Comma, mods, mac), Some("setup.preferences"));
                shortcuts.reset(Some("setup.preferences"));
                sync(&shortcuts);
                assert_eq!(command_for(Key::Comma, mods, mac), Some(if mac { "setup.preferences" } else { "clip.identify_sync_point" }));
                sync(&Rebinds::default());
            });
        }
    }

    #[test]
    fn clearing_settings_in_the_shortcuts_dialog_releases_the_key() {
        use super::{Press, dispatch};
        use crate::keymap::{Rebinds, on_platform, sync};
        on_platform(true, || {
            let mut app = crate::SoundApp::new(soundcraft_engine::demo::demo_engine(), None, crate::Services::default());
            let mut shortcuts = Rebinds::default();
            let press = Press { key: Key::Comma, physical: Some(Key::Comma), mods: MAC_CMD };
            sync(&shortcuts);
            assert!(dispatch(&mut app, press, true, false));
            assert!(app.ui.show_preferences);
            app.ui.show_preferences = false;

            let mut dialog = shortcuts.shared(true);
            dialog.clear(&"setup.preferences".into());
            shortcuts.follow(&dialog);
            sync(&shortcuts);
            assert_eq!(shortcuts.shortcut_of("setup.preferences"), None);
            assert!(!dispatch(&mut app, press, true, false));
            assert!(!app.ui.show_preferences);

            dialog.reset(&"setup.preferences".into());
            shortcuts.follow(&dialog);
            sync(&shortcuts);
            assert!(dispatch(&mut app, press, true, false));
            assert!(app.ui.show_preferences);
            sync(&Rebinds::default());
        });
    }

    #[test]
    fn cmd_and_ctrl_stay_apart_on_macos() {
        assert!(mods_match(want("Cmd+S"), MAC_CMD, true));
        assert!(!mods_match(want("Cmd+S"), Modifiers::CTRL, true));
        assert!(mods_match(want("Cmd+Ctrl+X"), Modifiers { ctrl: true, ..MAC_CMD }, true));
        assert!(!mods_match(want("Cmd+X"), Modifiers { ctrl: true, ..MAC_CMD }, true), "Cmd+Ctrl+X is not Cut");
        assert!(!search_chord(MAC_CMD, true));
        assert!(search_chord(Modifiers { ctrl: true, ..MAC_CMD }, true));
    }

    #[test]
    fn the_menu_bar_takes_only_command_and_control_chords() {
        use super::menu_key_equivalent;
        assert_eq!(menu_key_equivalent("Cmd+C"), Some((Modifiers::COMMAND, Key::C)));
        assert_eq!(menu_key_equivalent("Cmd+Shift+Z"), Some((Modifiers::COMMAND | Modifiers::SHIFT, Key::Z)));
        assert_eq!(menu_key_equivalent("Cmd+Ctrl+S"), Some((Modifiers::COMMAND | Modifiers::CTRL, Key::S)));
        assert_eq!(menu_key_equivalent("Ctrl+Up"), Some((Modifiers::CTRL, Key::ArrowUp)));
        // These type text in a text field, so AppKit must never take them.
        for typed in ["Shift+R", "Alt+R", "Alt+Shift+3", "A", "Space", "Shift+Space", "Enter"] {
            assert_eq!(menu_key_equivalent(typed), None, "{typed}");
        }
        // Key families the dispatcher reads in `fixed`, not through `parse`.
        for family in ["Cmd+Alt+[ / ]", "Cmd+Ctrl+1-5", "Cmd+Alt+0-5", ""] {
            assert_eq!(menu_key_equivalent(family), None, "{family}");
        }
    }

    #[test]
    fn text_navigation_keys_are_the_ones_a_field_moves_and_deletes_with() {
        use super::text_navigation_chord;
        let cmd_shift = MAC_CMD | Modifiers::SHIFT;
        for k in [Key::ArrowRight, Key::ArrowUp, Key::Home, Key::End, Key::PageDown, Key::Backspace, Key::Delete] {
            assert!(text_navigation_chord(k, MAC_CMD), "{k:?}");
            assert!(text_navigation_chord(k, cmd_shift), "{k:?}");
        }
        for k in [Key::C, Key::Z, Key::Enter, Key::Tab, Key::Space, Key::OpenBracket] {
            assert!(!text_navigation_chord(k, MAC_CMD), "{k:?}");
            assert!(!text_navigation_chord(k, Modifiers::CTRL), "{k:?}");
        }
        // ⌃ with a letter: egui's text fields move with ⌃P, N, B, F, A and E (not with Shift), and
        // delete with ⌃H, K, U and W, also with ⌘ held.
        let cmd_ctrl = MAC_CMD | Modifiers::CTRL;
        for k in [Key::P, Key::N, Key::B, Key::F, Key::A, Key::E, Key::H, Key::K, Key::U, Key::W] {
            assert!(text_navigation_chord(k, Modifiers::CTRL), "{k:?}");
            assert!(text_navigation_chord(k, cmd_ctrl), "{k:?}");
            assert!(!text_navigation_chord(k, MAC_CMD), "{k:?} without ⌃");
        }
        for k in [Key::P, Key::N, Key::B, Key::F, Key::A, Key::E] {
            assert!(!text_navigation_chord(k, Modifiers::CTRL | Modifiers::SHIFT), "{k:?} with Shift");
        }
        assert!(text_navigation_chord(Key::W, Modifiers::CTRL | Modifiers::SHIFT));
    }

    #[test]
    fn a_key_equivalent_is_the_press_and_release_of_its_key() {
        use super::key_equivalent_input;
        let key = |key, pressed, modifiers| egui::Event::Key { key, physical_key: Some(key), pressed, repeat: false, modifiers };
        // The clipboard chords too: the window sends them as keys, and `clipboard_keys` decides who gets them.
        for k in [Key::S, Key::X, Key::C, Key::V] {
            assert_eq!(key_equivalent_input(k, MAC_CMD), [key(k, true, MAC_CMD), key(k, false, MAC_CMD)]);
        }
        let ctrl = Modifiers { ctrl: true, ..MAC_CMD };
        assert_eq!(key_equivalent_input(Key::X, ctrl), [key(Key::X, true, ctrl), key(Key::X, false, ctrl)]);
        assert_eq!(command_for(Key::X, ctrl, true), Some("edit.cut_clip_gain"));
    }

    /// A key equivalent pressed twice runs its shortcut twice: egui must see each press released,
    /// or it takes the second press for an auto-repeat.
    #[test]
    fn a_key_equivalent_runs_its_shortcut_once_per_press() {
        let ctx = egui::Context::default();
        // The framework runtime a test window has (the Mix window's dock reads its commands from it).
        crate::framework::install_headless(&ctx);
        let mut app = crate::SoundApp::new(soundcraft_engine::demo::demo_engine(), None, crate::Services::default());
        let mut frame = |events: Vec<egui::Event>| {
            let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0));
            let mut raw = egui::RawInput { screen_rect: Some(rect), events, ..Default::default() };
            app.raw_input_hook(&ctx, &mut raw);
            let mut out = ctx.run_ui(raw, |ui| {
                app.logic(ui.ctx());
                app.ui(ui);
            });
            out.textures_delta.clear();
            app.ui.window
        };
        for _ in 0..4 {
            frame(Vec::new());
        }
        let toggle = super::key_equivalent_input(Key::Equals, MAC_CMD).to_vec();
        let start = frame(Vec::new());
        let once = frame(toggle.clone());
        assert_ne!(once, start, "Cmd+= switches between the Mix and Edit windows");
        assert_eq!(frame(toggle), start, "the second Cmd+= switches back");
    }

    #[test]
    fn shift_cmd_k_prompts_for_a_folder_to_export_clips() {
        assert_eq!(command_for(Key::K, Modifiers { shift: true, ..MAC_CMD }, true), Some("file.export_clips"));
        assert_eq!(command_for(Key::K, Modifiers { shift: true, ..PC_CTRL }, false), Some("file.export_clips"));
        assert!(crate::dialogs::takes_path("file.export_clips"));
    }

    /// The keys that a menu shows run the command they stand beside, and not one that shows the same keys, on macOS and
    /// off it. Space and Cmd+= are shared on purpose: they switch between the commands that show them. A Mac-only Control
    /// chord runs neither its command nor any that needs Control off macOS.
    #[test]
    fn the_keys_of_a_command_run_that_command() {
        // The texts that stand for several keys; those have code of their own.
        const SEVERAL_KEYS: [&str; 10] = [
            "F1-F4, Alt+1-4, `",
            "Cmd+Alt+0-5",
            "Cmd+Ctrl+1-5",
            "Cmd+Alt+[ / ]",
            "Cmd+Shift+[ / ]",
            "Shift+=/-",
            "Alt+Shift+=/-",
            "Plus/Minus",
            "F5-F9, F6+F7, F7+F8, Cmd+6-7",
            "Period + n + Period",
        ];
        // None for one of those. Any other text has to name a key.
        let parse = |shortcut| {
            let keys = parse(shortcut);
            assert!(keys.is_some() || SEVERAL_KEYS.contains(&shortcut), "{shortcut:?} names no key");
            keys
        };
        // What egui reports as held: off macOS Ctrl, which stands for Cmd, is both `ctrl` and `command`.
        let held = |want: Modifiers, mac: bool| {
            if !mac && (want.command || want.ctrl) { Modifiers { ctrl: true, command: true, ..want } } else { want }
        };
        // Whether the command with this id has a shortcut without Ctrl, the Mac Control key.
        let without_ctrl = |id: &str| {
            let shortcut = crate::keymap::default_for(id, false);
            shortcut.and_then(parse).is_some_and(|(m, _)| !m.ctrl)
        };
        for mac in [true, false] {
            let shown = |shortcut: &&str| !shortcut_label(shortcut, mac).is_empty();
            for command in soundcraft_engine::command_specs() {
                let Some(shortcut) = crate::keymap::default_for(command.id, mac) else { continue };
                let Some((want, key)) = parse(shortcut).filter(|keys| *keys != (Modifiers::NONE, Key::Space)) else { continue };
                let modifiers = held(want, mac);
                if !shown(&shortcut) {
                    // A Mac-only Control chord has no key off macOS: the same keys are the chord's Cmd, and run
                    // what that is, never this command, and no command that needs Control either.
                    let found = command_for(key, modifiers, mac);
                    assert_ne!(found, Some(command.id), "{shortcut:?}, mac: {mac}");
                    assert!(found.is_none_or(without_ctrl), "{shortcut:?} ran {found:?}, mac: {mac}");
                    let mut app = app_with_selection();
                    app.engine.journal.clear();
                    super::fixed(&mut app, key, modifiers, mac);
                    assert_ne!(app.engine.journal.back().map(|(id, _)| id.as_str()), Some(command.id), "{shortcut:?}, mac: {mac}");
                    continue;
                }
                // Off macOS a shortcut's Ctrl matches nothing in the list, so only code of its own can run these.
                let not_from_list = !mac && ctrl_arrow(want, key);
                if !not_from_list {
                    assert_eq!(command_for(key, modifiers, mac), Some(command.id), "{shortcut:?}, mac: {mac}");
                }
                // Keys with code of their own are asked first, Windows' older clipboard chords before the rest.
                // (Enter opens the window of a new memory location.)
                assert!(mac || legacy_clipboard_command(key, modifiers, true).is_none_or(|id| id == command.id), "{shortcut:?}");
                let mut app = app_with_selection();
                app.engine.journal.clear();
                let taken = super::fixed(&mut app, key, modifiers, mac);
                assert!(taken || !not_from_list, "{shortcut:?}, mac: {mac}");
                if let Some(opened) = &app.dialogs.open {
                    // The dialog is the one the command's own menu item opens.
                    let mut asked = app_with_selection();
                    assert!(crate::menus::invoke_shortcut_dialog(&mut asked, command.id), "{shortcut:?}, mac: {mac}");
                    let asked = asked.dialogs.open.as_ref().map(std::mem::discriminant);
                    assert_eq!(Some(std::mem::discriminant(opened)), asked, "{shortcut:?} opened {opened:?}, mac: {mac}");
                } else if taken {
                    // The pattern keys do nothing while the MIDI Editor is out of sight, as it is here.
                    let ran = (!command.id.starts_with("midi.pattern_")).then_some(command.id);
                    assert_eq!(app.engine.journal.back().map(|(id, _)| id.as_str()), ran, "{shortcut:?}, mac: {mac}");
                }
            }
            for (id, _, _, _) in crate::menus::UI_COMMANDS {
                let Some(shortcut) = crate::keymap::default_for(id, mac).filter(|s| *s != "Cmd+=") else { continue };
                let Some((want, key)) = parse(shortcut) else { continue };
                let modifiers = held(want, mac);
                let found = command_for(key, modifiers, mac).or_else(|| ui_command_for(key, modifiers, mac));
                if !shown(&shortcut) {
                    // As for the engine's commands: no key of its own off macOS, and none that needs Control.
                    assert_ne!(found, Some(*id), "{shortcut:?}, mac: {mac}");
                    assert!(found.is_none_or(without_ctrl), "{shortcut:?} ran {found:?}, mac: {mac}");
                    if *id == "window.search" {
                        let mut app = app_with_selection();
                        super::fixed(&mut app, key, modifiers, mac);
                        assert!(!app.ui.show_search, "{shortcut:?}, mac: {mac}");
                    }
                    continue;
                }
                assert_eq!(found, Some(*id), "{shortcut:?}, mac: {mac}");
                assert!(mac || legacy_clipboard_command(key, modifiers, true).is_none(), "{shortcut:?}");
                let mut app = app_with_selection();
                let taken = super::fixed(&mut app, key, modifiers, mac);
                if *id == "window.search" {
                    // Search is the one window command run by code of its own: it shows the Search window.
                    assert!(taken && app.ui.show_search, "{shortcut:?}, mac: {mac}");
                } else {
                    assert!(!taken, "{shortcut:?}, mac: {mac}");
                }
            }
        }
    }

    /// The keys [`the_keys_of_a_command_run_that_command`] leaves out, as commands share them on purpose: another command
    /// with them would show keys that never run it.
    #[test]
    fn no_other_command_joins_the_keys_that_are_shared_on_purpose() {
        for (keys, sharing) in
            [("Space", ["transport.play", "transport.stop", "transport.toggle"]), ("Cmd+=", ["window.mix", "window.edit", "window.toggle_mix_edit"])]
        {
            let with_keys = crate::keymap::commands().filter(|c| c.3.is_some_and(|k| crate::keymap::same_chord(k, keys)));
            assert_eq!(with_keys.map(|c| c.0).collect::<Vec<_>>(), sharing, "{keys}");
        }
    }

    /// An Edit window 100 px wide at 10 samples/px, with L at 2000, R at 4000 and an edit selection between them.
    fn app_with_selection() -> crate::SoundApp {
        let mut app = crate::SoundApp::new(soundcraft_engine::demo::demo_engine(), None, crate::Services::default());
        app.ui.window = crate::MainWindow::Edit;
        app.edit_layout.timeline = [0.0, 0.0, 100.0, 100.0];
        app.run("view.zoom_set", serde_json::json!({"samples_per_px": 10.0})).unwrap();
        for (at, id) in [(2000, "edit.left_locator_at_playhead"), (4000, "edit.right_locator_at_playhead")] {
            app.run("edit.select", serde_json::json!({"start": at})).unwrap();
            app.run(id, serde_json::json!({})).unwrap();
        }
        app.run("edit.select", serde_json::json!({"start": 2000, "end": 4000})).unwrap();
        app
    }

    #[test]
    fn plain_arrows_centre_selection_and_unbound_arrow_chords_do_nothing() {
        for (mac, command) in [(false, PC_CTRL), (true, MAC_CMD)] {
            let mut app = app_with_selection();
            for (key, expected) in [(Key::ArrowLeft, 1500), (Key::ArrowRight, 3500)] {
                assert!(super::fixed_more(&mut app, key, Modifiers::NONE, mac));
                assert_eq!(app.engine.session().edit.zoom.scroll, expected);
                app.run("view.scroll", serde_json::json!({"to": 123})).unwrap();
                for modifiers in
                    [Modifiers::SHIFT, Modifiers::CTRL, Modifiers { shift: true, ..Modifiers::ALT }, Modifiers { shift: true, ..command }]
                {
                    assert!(!super::fixed_more(&mut app, key, modifiers, mac), "{key:?} {modifiers:?}");
                }
                if mac {
                    assert!(!super::fixed_more(&mut app, key, Modifiers { ctrl: true, ..MAC_CMD }, mac));
                    assert!(!super::fixed_more(&mut app, key, Modifiers { ctrl: true, ..Modifiers::ALT }, mac));
                }
                assert_eq!(app.engine.session().edit.zoom.scroll, 123);
                assert!(app.engine.transport_requests.is_empty());
            }
        }
    }

    #[test]
    fn audition_in_mix_ignores_the_last_edit_piano_roll_bounds() {
        let ctx = egui::Context::default();
        let mut app = app_with_selection();
        app.ui.show_midi_editor = true;
        app.docking_context = Some(ctx.clone());
        let body = egui::Rect::from_min_max(egui::pos2(10.0, 10.0), egui::pos2(100.0, 100.0));
        ctx.data_mut(|d| d.insert_temp(egui::Id::unique("soundcraft-midi-body"), body));
        app.engine.session_mut().edit.post_roll = 20;
        app.ui.window = crate::MainWindow::Mix;
        let mut output = ctx.run_ui(egui::RawInput { events: vec![egui::Event::PointerMoved(body.center())], ..Default::default() }, |_| {
            assert!(super::piano_roll_has_pointer(&app), "the last Edit bounds still contain the pointer");
            assert!(super::fixed_more(&mut app, Key::ArrowRight, PC_CTRL, false));
            assert_eq!(app.engine.transport_requests, [soundcraft_engine::TransportRequest::AuditionRange(soundcraft_time::Range::new(4000, 4020))]);
            assert_eq!(app.engine.session().edit.zoom.scroll, 0);
        });
        output.textures_delta.clear();
    }

    #[test]
    fn batch_rename_shortcut_maps_on_mac_and_pc() {
        let mods = Modifiers { alt: true, shift: true, ..Modifiers::NONE };
        assert_eq!(command_for(Key::R, mods, true), Some("track.batch_rename"));
        assert_eq!(command_for(Key::R, mods, false), Some("track.batch_rename"));
    }

    /// A locator never set leaves its arrow on the edit selection's edge, and unhandled with only an insertion point.
    /// Each arrow goes by its own locator, and one set at 0 counts as set.
    #[test]
    fn arrows_of_unset_locators_centre_the_edit_selection() {
        let mut app = crate::SoundApp::new(soundcraft_engine::demo::demo_engine(), None, crate::Services::default());
        app.ui.window = crate::MainWindow::Edit;
        app.edit_layout.timeline = [0.0, 0.0, 100.0, 100.0];
        app.run("view.zoom_set", serde_json::json!({"samples_per_px": 10.0})).unwrap();
        // The view is 100 px wide at 10 samples/px: centring on a point scrolls to 500 before it.
        app.run("edit.select", serde_json::json!({"start": 2000, "end": 4000})).unwrap();
        for (key, scroll) in [(Key::ArrowLeft, 1500), (Key::ArrowRight, 3500)] {
            assert!(super::fixed_more(&mut app, key, Modifiers::NONE, false));
            assert_eq!(app.engine.session().edit.zoom.scroll, scroll, "{key:?}");
        }
        app.run("edit.select", serde_json::json!({"start": 2000})).unwrap();
        app.run("view.scroll", serde_json::json!({"to": 123})).unwrap();
        for key in [Key::ArrowLeft, Key::ArrowRight] {
            assert!(!super::fixed_more(&mut app, key, Modifiers::NONE, false));
            assert_eq!(app.engine.session().edit.zoom.scroll, 123, "{key:?}");
        }

        app.run("edit.select", serde_json::json!({"start": 0})).unwrap();
        app.run("edit.left_locator_at_playhead", serde_json::json!({})).unwrap();
        app.run("edit.select", serde_json::json!({"start": 2000, "end": 4000})).unwrap();
        for (key, scroll) in [(Key::ArrowLeft, 0), (Key::ArrowRight, 3500)] {
            assert!(super::fixed_more(&mut app, key, Modifiers::NONE, false));
            assert_eq!(app.engine.session().edit.zoom.scroll, scroll, "only L set: {key:?}");
        }
    }

    #[test]
    fn locator_arrows_do_not_scroll_the_mix_window() {
        for key in [Key::ArrowLeft, Key::ArrowRight] {
            let mut app = app_with_selection();
            app.ui.window = crate::MainWindow::Mix;
            assert!(!super::fixed_more(&mut app, key, Modifiers::NONE, false));
            assert_eq!(app.engine.session().edit.zoom.scroll, 0);
        }
    }

    /// A pass of `viewport` with the given events: the main window's, or another viewport's such as the Video window's.
    fn viewport_pass(ctx: &egui::Context, viewport: egui::ViewportId, events: Vec<egui::Event>, mut run: impl FnMut(&egui::Context)) {
        let windows = [egui::ViewportId::ROOT, viewport].into_iter().map(|id| (id, egui::ViewportInfo::default())).collect();
        let raw = egui::RawInput { viewport_id: viewport, viewports: windows, events, ..Default::default() };
        ctx.run_ui(raw, |ui| run(ui.ctx())).textures_delta.clear();
    }

    /// The main window's held presses wait for `run_after_panels` across another viewport's pass, which runs its own
    /// presses at once and leaves the main window's alone.
    #[test]
    fn another_viewports_pass_leaves_the_held_presses_of_the_main_window() {
        for (os, split) in [(egui::os::OperatingSystem::Nix, PC_CTRL), (egui::os::OperatingSystem::Mac, MAC_CMD)] {
            let ctx = egui::Context::default();
            ctx.set_os(os);
            let mut app = app_with_selection();
            app.ui.show_midi_editor = true;
            app.docking_context = Some(ctx.clone());
            let body = egui::Rect::from_min_max(egui::pos2(10.0, 10.0), egui::pos2(100.0, 100.0));
            ctx.data_mut(|d| d.insert_temp(egui::Id::unique("soundcraft-midi-body"), body));
            app.midi.selected = vec![0];
            let video = egui::ViewportId::from_hash_of("video");
            let split = vec![press(Key::E, split)];

            viewport_pass(&ctx, egui::ViewportId::ROOT, split.clone(), |ctx| super::handle(&mut app, ctx));
            assert_eq!(app.presses_after_panels.len(), 1, "Split waits for the panels in the main window's pass");
            viewport_pass(&ctx, video, Vec::new(), |ctx| super::handle(&mut app, ctx));
            assert_eq!(app.presses_after_panels.len(), 1, "another viewport's pass keeps the main window's press");
            viewport_pass(&ctx, video, split, |ctx| super::handle(&mut app, ctx));
            assert_eq!(app.presses_after_panels.len(), 1, "another viewport's own press does not wait");
            viewport_pass(&ctx, egui::ViewportId::ROOT, Vec::new(), |ctx| super::run_after_panels(&mut app, ctx));
            assert!(app.presses_after_panels.is_empty(), "the main window's press ran after its panels");
        }
    }

    /// The MIDI editor's keys count wherever the pointer is, and only while the editor is drawn and has
    /// notes for them: the macOS menu bar keeps their items enabled by this.
    #[test]
    fn the_midi_editor_takes_the_chords_of_its_notes_wherever_the_pointer_is() {
        use super::midi_editor_takes_chord;
        let ctx = egui::Context::default();
        let mut app = app_with_selection();
        app.docking_context = Some(ctx.clone());
        let body = egui::Rect::from_min_max(egui::pos2(10.0, 10.0), egui::pos2(100.0, 100.0));
        ctx.data_mut(|d| d.insert_temp(egui::Id::unique("soundcraft-midi-body"), body));
        let split = |app: &crate::SoundApp| midi_editor_takes_chord(app, Key::E, MAC_CMD, true);
        let paste = |app: &crate::SoundApp| midi_editor_takes_chord(app, Key::V, MAC_CMD, true);

        app.ui.show_midi_editor = false;
        app.midi.selected = vec![0];
        assert!(!split(&app), "the editor is not open");
        app.ui.show_midi_editor = true;
        assert!(split(&app), "⌘E with notes selected, the pointer nowhere");
        assert!(!midi_editor_takes_chord(&app, Key::E, Modifiers::NONE, true), "a bare E is no chord of the menu");
        assert!(!midi_editor_takes_chord(&app, Key::S, MAC_CMD, true), "⌘S is not a note key");
        app.midi.selected.clear();
        assert!(!split(&app), "nothing selected");

        assert!(!paste(&app), "no notes copied");
        app.engine.note_clipboard.notes.push(soundcraft_midi::Note {
            pitch: 60,
            velocity: 100,
            release_velocity: 64,
            channel: 0,
            start: 0,
            length: 480,
        });
        assert!(paste(&app), "⌘V with notes copied, the pointer nowhere");
        let cmd_ctrl = Modifiers { ctrl: true, ..MAC_CMD };
        assert!(!midi_editor_takes_chord(&app, Key::V, cmd_ctrl, true), "⌘⌃V is not Paste");
    }

    #[test]
    fn selection_arrows_leave_the_piano_roll_in_control_under_its_pointer() {
        let ctx = egui::Context::default();
        let mut app = app_with_selection();
        app.ui.show_midi_editor = true;
        app.docking_context = Some(ctx.clone());
        let body = egui::Rect::from_min_max(egui::pos2(10.0, 10.0), egui::pos2(100.0, 100.0));
        ctx.data_mut(|d| d.insert_temp(egui::Id::unique("soundcraft-midi-body"), body));
        for (pointer, handled) in [(body.center(), false), (egui::pos2(200.0, 200.0), true)] {
            let mut output = ctx.run_ui(egui::RawInput { events: vec![egui::Event::PointerMoved(pointer)], ..Default::default() }, |_| {
                for key in [Key::ArrowLeft, Key::ArrowRight] {
                    app.run("view.scroll", serde_json::json!({"to": 0})).unwrap();
                    assert_eq!(super::fixed_more(&mut app, key, Modifiers::NONE, false), handled);
                    assert_eq!(app.engine.session().edit.zoom.scroll > 0, handled);
                }
            });
            output.textures_delta.clear();
        }
    }

    /// Record from a key bound to it (a rebound key, or one a plugin window or the Step Sequencer forwards) asks about
    /// a take over an edit-locked clip, as the Record button does.
    #[test]
    fn a_record_shortcut_asks_about_edit_locked_clips() {
        let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.run("track.new", serde_json::json!({"count": 1})).unwrap();
        super::run_shortcut(&mut app, "transport.record");
        assert_eq!(
            app.engine.transport_requests.last(),
            Some(&soundcraft_engine::TransportRequest::Record(soundcraft_engine::io::OverEditLocked::Ask))
        );
    }

    /// #1969: Down puts the left locator and Up the right one at the playhead, stopped (where Play
    /// starts) or playing (the play position), and the edit selection never moves.
    #[test]
    fn down_and_up_put_the_locators_at_the_playhead_without_touching_the_edit_selection() {
        let mut app = app_with_selection();
        let edit = app.engine.session().edit.selection;
        app.run("edit.select", serde_json::json!({"start": 1000})).unwrap();
        assert!(super::fixed_more(&mut app, Key::ArrowDown, Modifiers::NONE, true));
        assert_eq!(soundcraft_engine::cmd::locators(&app.engine.session().edit), (1000, 4000), "stopped, L goes to the insertion point");
        app.run("edit.select", serde_json::json!({"start": edit.start, "end": edit.end})).unwrap();

        app.engine.transport.playing = true;
        app.engine.transport.position = 30_000;
        assert!(super::fixed_more(&mut app, Key::ArrowUp, Modifiers::NONE, true));
        app.engine.transport.playing = false;
        assert_eq!(soundcraft_engine::cmd::locators(&app.engine.session().edit), (1000, 30_000), "playing, R goes to the play position");
        assert_eq!(app.engine.session().edit.selection, edit, "the edit selection is not the locators");
    }

    /// #1969: Left/Right centre the view on L/R, whatever the edit selection (linked to the timeline)
    /// is, and still do so while the locators are inverted (L after R).
    #[test]
    fn left_and_right_centre_on_the_locators() {
        // The view is 100 px wide at 10 samples/px: centring on a point scrolls to 500 before it.
        for (l, r) in [(20_000, 30_000), (30_000, 20_000)] {
            let mut app = app_with_selection();
            for (at, id) in [(l, "edit.left_locator_at_playhead"), (r, "edit.right_locator_at_playhead")] {
                app.run("edit.select", serde_json::json!({"start": at})).unwrap();
                app.run(id, serde_json::json!({})).unwrap();
            }
            app.run("edit.select", serde_json::json!({"start": 2000, "end": 4000})).unwrap();
            assert!(super::fixed_more(&mut app, Key::ArrowLeft, Modifiers::NONE, true));
            assert_eq!(app.engine.session().edit.zoom.scroll, l - 500, "Left centres on L ({l}, {r})");
            assert!(super::fixed_more(&mut app, Key::ArrowRight, Modifiers::NONE, true));
            assert_eq!(app.engine.session().edit.zoom.scroll, r - 500, "Right centres on R ({l}, {r})");
        }
    }

    #[test]
    fn midi_zoom_keys_accept_brackets_and_curly_brackets() {
        for (mac, mods) in [(true, Modifiers { shift: true, ..MAC_CMD }), (false, Modifiers { shift: true, ..PC_CTRL })] {
            for (in_key, out_key) in [(Key::CloseBracket, Key::OpenBracket), (Key::CloseCurlyBracket, Key::OpenCurlyBracket)] {
                let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
                assert_eq!(soundcraft_engine::midi_zoom(&app.engine.session().edit), 1.0);
                let (id, params) = super::zoom_key(in_key, mods, mac).expect("zoom in key");
                assert_eq!(id, "view.midi_zoom");
                app.run(id, params).unwrap();
                assert_eq!(soundcraft_engine::midi_zoom(&app.engine.session().edit), 2.0);
                let (id, params) = super::zoom_key(out_key, mods, mac).expect("zoom out key");
                assert_eq!(id, "view.midi_zoom");
                app.run(id, params).unwrap();
                assert_eq!(soundcraft_engine::midi_zoom(&app.engine.session().edit), 1.0);
            }
        }
    }
}
