//! Keyboard shortcuts. Most come from the command registry's `shortcut` strings; a few
//! context-sensitive keys (Space, Enter, F-keys, nudge, Tab) are handled here.

use crate::{MainWindow, SoundApp};
use egui::{Key, Modifiers};
use serde_json::json;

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

/// Whether the held modifiers `got` fire a shortcut that asks for `want`.
fn mods_match(want: Modifiers, got: Modifiers, mac: bool) -> bool {
    // Off macOS egui reports Ctrl as both `ctrl` and `command`: Ctrl is the shortcut's Cmd, and a shortcut's
    // Ctrl (the Mac Control key) has no key of its own there, so Ctrl+X is Cut, not Cmd+Ctrl+X.
    let ctrl = if mac { want.ctrl == got.ctrl } else { !want.ctrl };
    want.command == got.command && want.shift == got.shift && want.alt == got.alt && ctrl
}

/// Cmd+Ctrl+S opens Search. Off macOS Ctrl+S is Save (Cmd+S), so Search is reached from the Window menu.
fn search_chord(m: Modifiers, mac: bool) -> bool {
    mac && m.command && m.ctrl
}

/// Commands a host auto-repeat runs again, so holding a zoom key keeps zooming (#1377). Every other
/// shortcut ignores auto-repeats (#1063): holding Cmd+Z undoes once. Decided by the command a chord
/// resolves to, not by its keys.
const REPEATING: [&str; 3] = ["view.zoom_in", "view.zoom_out", "view.waveform_zoom"];

/// Whether a dialog that holds back the shortcuts is open.
fn dialog_open(app: &SoundApp) -> bool {
    app.dialogs.open.is_some() || app.ui.show_preferences
}

/// Whether Tab has something to do in the focused session view: the shortcuts run and `edit.tab` has a stop ahead.
pub(crate) fn tab_has_work(app: &SoundApp) -> bool {
    !dialog_open(app) && soundcraft_engine::cmd::tab_stop_ahead(app.engine.session())
}

/// The current shortcut, using the registered default when there is no valid override.
pub(crate) fn binding<'a>(state: &'a crate::UiState, id: &str) -> Option<&'a str> {
    override_binding(state, id).or_else(|| crate::menus::shortcut_for(id))
}

pub(crate) fn override_binding<'a>(state: &'a crate::UiState, id: &str) -> Option<&'a str> {
    if !customizable(id) {
        return None;
    }
    state.shortcut_overrides.get(id).map(String::as_str).filter(|chord| available(chord))
}

/// Commands whose dispatch supports a shortcut override.
pub(crate) fn customizable(id: &str) -> bool {
    id == "help.open"
}

/// Custom shortcuts use the primary modifier, Shift or Alt, and a letter. These combinations
/// avoid the hard-coded non-letter shortcuts and leave single-key editing and transport alone.
pub(crate) fn available(chord: &str) -> bool {
    let Some((mods, key)) = parse(chord) else { return false };
    // Keep saved choices portable. macOS reserves these for logout or window/Dock actions.
    if (key == Key::Q && mods.shift) || (matches!(key, Key::D | Key::H | Key::M) && mods.alt && !mods.shift) {
        return false;
    }
    mods.command
        && !mods.ctrl
        && (mods.shift || mods.alt)
        && key.name().len() == 1
        && key.name().as_bytes().iter().all(u8::is_ascii_uppercase)
        && command_for(None, key, mods, true).is_none()
        && !crate::menus::UI_COMMANDS.iter().any(|c| c.3.and_then(parse) == Some((mods, key)))
}

/// The customizable Help command retains both question-mark spellings for its default binding.
/// Cmd+? opens Help: Cmd (Ctrl off macOS) with `?`, or with Shift and `/`; not with Alt or the Mac
/// Control key, which belong to other chords.
fn help_chord(app: &SoundApp, key: Key, m: Modifiers, mac: bool) -> bool {
    if let Some((want, bound_key)) = override_binding(&app.ui, "help.open").and_then(parse) {
        return key == bound_key && mods_match(want, m, mac);
    }
    m.command && !m.alt && !(mac && m.ctrl) && (key == Key::Questionmark || (key == Key::Slash && m.shift))
}

/// Help gives way only to text entry and modal windows, SoundCraft's own or the framework's (such
/// as Check for Updates). A focused button or tab has no use for Cmd+?, and egui keeps a clicked
/// menu item focused until the next frame drops it, so blocking on any focus would swallow the
/// first press after a menu click.
fn help_blocked(app: &SoundApp, ctx: &egui::Context) -> bool {
    ctx.text_edit_focused() || dialog_open(app) || ctx.memory(|m| m.top_modal_layer()).is_some()
}

/// Whether this pass holds a fresh press of the Help chord.
fn help_pressed(app: &SoundApp, ctx: &egui::Context) -> bool {
    let mac = ctx.os().is_mac();
    ctx.input(|i| {
        i.events.iter().any(|event| {
            matches!(event,
                egui::Event::Key { key, pressed: true, repeat: false, modifiers, .. }
                    if help_chord(app, *key, *modifiers, mac)
            )
        })
    })
}

/// Handle Help in the native Mix viewport, whose key events never reach the main-window handler.
/// Keep text entry and dialogs in control of their keys, and ignore native key repeats.
pub(crate) fn handle_mix_help(app: &mut SoundApp, ctx: &egui::Context) {
    if help_blocked(app, ctx) {
        return;
    }
    if help_pressed(app, ctx) {
        let _ = app.run("help.open", json!({}));
        app.ui.help.go(crate::help::Page::Command("window.mix".into()));
        // Help belongs to the main viewport: bring it in front of the native Mix window.
        // Sending the focus command also requests a repaint of that viewport.
        ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Focus);
    }
}

/// Dispatch global keyboard shortcuts once no text field or dialog wants input, ignoring non-scripted auto-repeats
/// (except the [`REPEATING`] zoom commands) while still running a host press alongside a scripted one.
pub fn handle(app: &mut SoundApp, ctx: &egui::Context) {
    // Cmd+= and Cmd+0 are Mix/Edit and Quantize to Grid, not egui's built-in interface zoom.
    ctx.options_mut(|o| o.zoom_with_keyboard = false);
    if crate::framework::widget_has_keyboard(ctx) || dialog_open(app) {
        if !help_blocked(app, ctx) && help_pressed(app, ctx) {
            crate::help::open_here(app, ctx);
        }
        return;
    }
    // A scripted press is identified by its exact position in this pass's events, not by matching
    // key/modifier values. A fresh host press with the same chord must still run its own action in
    // addition to the scripted one, while a host auto-repeat runs only a zoom command: egui rewrites
    // an event's `repeat` flag from the physical key state, which says nothing about whether that
    // particular event was injected.
    let scripted = app.scripted_key_press_indices();
    let events: Vec<(Key, Option<Key>, Modifiers, bool)> = ctx.input(|i| {
        i.events
            .iter()
            .enumerate()
            .filter_map(|(index, e)| match e {
                egui::Event::Key { key, physical_key, pressed: true, repeat, modifiers } => {
                    Some((*key, *physical_key, *modifiers, *repeat && !scripted.contains(&index)))
                }
                _ => None,
            })
            .collect()
    });
    // Cmd and Ctrl are separate keys only on macOS (asked at runtime so the web build in a Mac browser agrees).
    let mac = ctx.os() == egui::os::OperatingSystem::Mac;
    for (key, physical, mods, repeat) in events {
        if repeat {
            if let Some((id, params)) = repeating_command(&app.ui, key, mods, mac) {
                let _ = app.run(id, params);
            }
            continue;
        }
        // A modal window keeps the Help chord too, so no other command runs on it either.
        if help_chord(app, key, mods, mac) {
            if !help_blocked(app, ctx) {
                crate::help::open_here(app, ctx);
            }
            continue;
        }
        if fixed(app, key, mods, mac) {
            continue;
        }
        if !registered(app, key, mods, mac)
            && let Some(base) = shifted_symbol_base(key, physical, mods)
        {
            registered(app, base, mods, mac);
        }
    }
}

/// Run the registry or UI command whose shortcut is this chord. Returns whether one matched.
/// Help's chord, default or rebound, is handled before this, so `help.open` never matches here: a
/// rebound Help leaves its default chord doing nothing.
fn registered(app: &mut SoundApp, key: Key, mods: Modifiers, mac: bool) -> bool {
    if let Some(id) = command_for(Some(&app.ui), key, mods, mac) {
        if !crate::menus::invoke_shortcut_dialog(app, id) {
            let _ = app.run(id, json!({}));
        }
        true
    } else if let Some(c) = crate::menus::UI_COMMANDS.iter().find(|c| {
        c.0 != "help.open" && override_binding(&app.ui, c.0).or(c.3).and_then(parse).is_some_and(|(m, k)| k == key && mods_match(m, mods, mac))
    }) {
        let _ = app.run(c.0, json!({}));
        true
    } else {
        false
    }
}

/// The key a shortcut names for a Shift chord the layout reports by its shifted character. With
/// Shift held the platform reports the `/` key as `?` (and `\` as `|`, `[` as `{`, ...), so
/// "Shift+/" never matched a real press, only a scripted one built from the shortcut string. The key's
/// position (`physical_key`, named after the US layout) gives the key back. Only punctuation: a letter
/// or digit position must not stand in for a symbol another layout types there.
fn shifted_symbol_base(key: Key, physical: Option<Key>, mods: Modifiers) -> Option<Key> {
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

/// The command a host auto-repeat of this chord runs, if it is one of [`REPEATING`]. A repeat
/// resolves its chord the way a press falls through to these zooms ([`zoom_key`], then the
/// registry) without the earlier [`fixed`] / [`fixed_more`] arms, so an arm added there for one of
/// these chords must keep the two paths in agreement.
fn repeating_command(state: &crate::UiState, key: Key, mods: Modifiers, mac: bool) -> Option<(&'static str, serde_json::Value)> {
    zoom_key(key, mods, mac).or_else(|| command_for(Some(state), key, mods, mac).map(|id| (id, json!({})))).filter(|(id, _)| REPEATING.contains(id))
}

/// Resolves engine shortcuts. With no UI state, only defaults are checked for conflicts.
fn command_for(state: Option<&crate::UiState>, key: Key, mods: Modifiers, mac: bool) -> Option<&'static str> {
    soundcraft_engine::command_specs()
        .iter()
        .find(|c| {
            state
                .and_then(|state| override_binding(state, c.id))
                .or(c.shortcut)
                .and_then(parse)
                .is_some_and(|(m, k)| k == key && mods_match(m, mods, mac))
        })
        .map(|c| c.id)
}

/// Keys with context-dependent meaning. Returns true when handled.
fn fixed(app: &mut SoundApp, key: Key, m: Modifiers, mac: bool) -> bool {
    let plain = !m.command && !m.alt && !m.ctrl && !m.shift;
    match key {
        Key::Space if !m.command && !m.alt => {
            let id = if m.shift { "transport.half_speed" } else { "transport.toggle" };
            let _ = app.run(id, json!({}));
            true
        }
        Key::Space if m.command => {
            let _ = app.run("transport.record", json!({}));
            true
        }
        Key::S if search_chord(m, mac) => {
            let _ = app.run("window.search", json!({}));
            true
        }
        Key::Equals if m.command && !(mac && m.ctrl) => {
            let _ = app.run("window.toggle_mix_edit", json!({}));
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
        Key::Delete | Key::Backspace if plain && (app.ui.mix_separate || app.ui.window == MainWindow::Edit) => {
            if crate::panels::midi_editor::target_clip(app).is_none() {
                // No MIDI target can consume the notes any more: drop the stale selection.
                app.midi.selected.clear();
            }
            if midi_editor_drawn(app) && !app.midi.selected.is_empty() {
                return false;
            }
            let _ = app.run("edit.clear", json!({}));
            true
        }
        // Shift+=/- step the Grid value and Alt+Shift+=/- the Nudge value; macOS sends Alt+Shift+= as =, not +.
        Key::Plus | Key::Equals | Key::Minus if m.shift && !m.command && !m.ctrl && app.ui.window == MainWindow::Edit => {
            let step = if key == Key::Minus { -1 } else { 1 };
            let _ = app.run(if m.alt { "view.nudge" } else { "view.grid" }, json!({"step": step}));
            true
        }
        Key::F12 if plain => {
            let _ = app.run("transport.record", json!({}));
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
        // F10 is not a tool key: it is the menu bar's key on Windows and Linux (#2164). Pencil is Cmd+6.
        Key::F5 | Key::F6 | Key::F7 | Key::F8 | Key::F9 if plain => {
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

/// The rest of [`fixed`]'s keys.
fn fixed_more(app: &mut SoundApp, key: Key, m: Modifiers, mac: bool) -> bool {
    let plain = !m.command && !m.alt && !m.ctrl && !m.shift;
    match key {
        // `=` is what a bare press of the unlabeled +/- key reports (it has no shift held, so it
        // can never be `Key::Plus`); `Key::Plus` is kept for a keyboard that does send it (e.g. a
        // numpad +). `!m.alt` leaves Alt+= to `window.event_list`'s registered shortcut.
        Key::Plus | Key::Equals | Key::Minus if !m.command && !m.alt && app.ui.window == MainWindow::Edit => {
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
            let s = app.engine.session();
            let tracks = crate::edit_window::height_targets(s, m, &s.edit.selected_tracks);
            let id = if key == Key::ArrowUp { "track.height_up" } else { "track.height_down" };
            let _ = app.run(id, if tracks.is_empty() { json!({}) } else { json!({"tracks": tracks}) });
            true
        }
        // Extend Edit Down is Control+Shift+;, which macOS sends as Control+:.
        Key::Semicolon | Key::Colon if mac && m.ctrl && m.shift && !m.alt && !m.command => {
            let _ = app.run("edit.extend_selection_down", json!({}));
            true
        }
        // Ctrl+Shift+Up/Down nudge clip gain off macOS too (the registry's Ctrl is the Mac Control key).
        Key::ArrowUp | Key::ArrowDown if !mac && m.ctrl && m.shift && !m.alt => {
            let id = if key == Key::ArrowUp { "clip.gain_nudge_up" } else { "clip.gain_nudge_down" };
            let _ = app.run(id, json!({}));
            true
        }
        // With an edit selection (a selected clip makes one), Left/Right centre the Edit window on its start/end.
        // Over the piano roll the arrows move its notes instead.
        Key::ArrowLeft | Key::ArrowRight if plain && app.ui.window == MainWindow::Edit && !piano_roll_has_pointer(app) => {
            centre_on_selection(app, key == Key::ArrowRight)
        }
        // Commands Keyboard Focus: single-key editing (Edit window only).
        k if !m.command
            && !m.alt
            && !m.ctrl
            && app.ui.window == MainWindow::Edit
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

/// The zoom keys [`fixed`] handles, shared with [`repeating_command`]: T / R zoom the timeline in / out
/// (Commands Focus style) and the registry's "Cmd+Alt+[ / ]", which `parse` can't read, steps the waveform zoom.
fn zoom_key(key: Key, m: Modifiers, mac: bool) -> Option<(&'static str, serde_json::Value)> {
    let plain = !m.command && !m.alt && !m.ctrl && !m.shift;
    match key {
        Key::R | Key::T if plain => Some((if key == Key::T { "view.zoom_in" } else { "view.zoom_out" }, json!({}))),
        Key::OpenBracket | Key::CloseBracket if mods_match(Modifiers::COMMAND | Modifiers::ALT, m, mac) => {
            Some(("view.waveform_zoom", json!({"factor": if key == Key::CloseBracket { 2.0 } else { 0.5 }})))
        }
        _ => None,
    }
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

/// F5–F9 choose the Edit tools; F7 with F6 or F8 held, in either order, chooses the Smart Tool.
fn tool_key(app: &SoundApp, pressed: Key) -> &'static str {
    let ctx = app.docking_context.as_ref();
    let held = |k: Key| ctx.is_some_and(|c| c.input(|i| i.key_down(k)));
    match pressed {
        Key::F6 | Key::F8 if held(Key::F7) => "smart",
        Key::F7 if held(Key::F6) || held(Key::F8) => "smart",
        Key::F5 => "zoom",
        Key::F6 => "trim",
        Key::F7 => "selector",
        Key::F8 => "grabber",
        // F9.
        _ => "scrubber",
    }
}

/// The key shown after an Edit tool's name: its function key, or Cmd+6 for Pencil, which has none (F10 is the
/// menu bar's, #2164).
pub fn tool_shortcut(tool: soundcraft_model::Tool) -> Option<&'static str> {
    match tool {
        soundcraft_model::Tool::Pencil => Some("Cmd+6"),
        _ => tool.fkey(),
    }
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
fn commands_focus(app: &mut SoundApp, key: Key, shift: bool) -> bool {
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
    let _ = app.run(id, json!({}));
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

/// Tab to the previous/next clip boundary on the selected tracks (L / ').
fn tab_clip(app: &mut SoundApp, back: bool) {
    let s = app.engine.session();
    let at = s.edit.selection.start;
    let mut edges: Vec<i64> =
        s.tracks.iter().filter(|t| s.edit.selected_tracks.contains(&t.id)).flat_map(|t| t.clips().iter().flat_map(|c| [c.start, c.end()])).collect();
    edges.sort_unstable();
    let next = if back { edges.iter().rev().find(|e| **e < at).copied() } else { edges.iter().find(|e| **e > at).copied() };
    if let Some(n) = next {
        let _ = app.run("transport.locate", json!({"at": n}));
    }
}

/// Scroll the Edit window so the edit selection's start (or `end`) is in its middle. Returns false, leaving
/// the key unhandled, when there is only an insertion point.
fn centre_on_selection(app: &mut SoundApp, end: bool) -> bool {
    let s = app.engine.session();
    let sel = s.edit.selection;
    if sel.start >= sel.end {
        return false;
    }
    let [x0, _, x1, _] = app.edit_layout.timeline;
    let half = f64::from((x1 - x0).max(0.0)) / 2.0 * s.edit.zoom.samples_per_px.max(0.01);
    let at = if end { sel.end } else { sel.start };
    let _ = app.run("view.scroll", json!({"to": at.saturating_sub(soundcraft_time::to_samples(half)).max(0)}));
    true
}

/// Whether the MIDI editor's body was drawn on the last frame, and is still in front: docking
/// records its rect only when it draws the body (shortcuts run before the panels draw), and a
/// layout change since, such as a tab moved over it, has not redrawn the dock yet. Open behind
/// another tab, its notes aren't on screen and its keys aren't read, so Delete is the Edit
/// window's Clear there (#1627).
fn midi_editor_drawn(app: &SoundApp) -> bool {
    app.ui.show_midi_editor
        && app.ui.docking.layout().panel_state(&crate::docking::Panel::Midi) == craft_behavior::dock::PanelState::Front
        && app.docking_context.as_ref().is_some_and(|c| c.data(|d| d.get_temp::<egui::Rect>(egui::Id::unique("soundcraft-midi-body"))).is_some())
}

/// Whether the pointer is over the MIDI editor, whose piano roll moves the selected notes with the arrow keys.
fn piano_roll_has_pointer(app: &SoundApp) -> bool {
    app.ui.show_midi_editor
        && app.docking_context.as_ref().is_some_and(|c| {
            let body = c.data(|d| d.get_temp::<egui::Rect>(egui::Id::unique("soundcraft-midi-body")));
            c.pointer_hover_pos().zip(body).is_some_and(|(p, r)| r.contains(p))
        })
}

fn digit(key: Key) -> u8 {
    key.name().parse().unwrap_or(0)
}

/// Shortcut text for display. The registry stores macOS-style strings ("Cmd+N"); off macOS the Cmd
/// modifier is the Ctrl key. Mac-only Control chords ("Cmd+Ctrl+S") have no key there, so they show nothing.
pub fn shortcut_label(s: &str, mac: bool) -> String {
    let has = |m: &str| s.split('+').any(|p| p == m);
    if mac || (!has("Cmd") && !has("Ctrl")) || PC_CTRL_CHORDS.contains(&s) {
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
    shortcut_label(s, mac)
        .split('+')
        .map(|part| {
            let key = format!("key:{part}");
            let translated = crate::localization::text(&key);
            if translated == key { part.to_owned() } else { translated.to_owned() }
        })
        .collect::<Vec<_>>()
        .join("+")
}

/// Mac Control chords that `fixed` also maps to Ctrl off macOS.
const PC_CTRL_CHORDS: [&str; 4] = ["Ctrl+Up", "Ctrl+Down", "Ctrl+Shift+Up", "Ctrl+Shift+Down"];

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
    use super::{command_for, mods_match, parse, search_chord};
    use egui::{Key, Modifiers};

    /// Ctrl held on Windows or Linux, as egui reports it.
    const PC_CTRL: Modifiers = Modifiers { ctrl: true, command: true, ..Modifiers::NONE };
    /// Cmd held on macOS.
    const MAC_CMD: Modifiers = Modifiers { mac_cmd: true, command: true, ..Modifiers::NONE };

    fn want(s: &str) -> Modifiers {
        parse(s).map(|(m, _)| m).unwrap()
    }

    #[test]
    fn custom_shortcuts_exclude_reserved_or_unsafe_chords() {
        assert!(super::available("Cmd+Shift+A"));
        for chord in ["A", "Cmd+A", "Cmd+Shift+N", "Cmd+Shift+Q", "Cmd+Alt+Shift+Q", "Cmd+Alt+D", "Cmd+Shift+/", "invalid"] {
            assert!(!super::available(chord), "{chord}");
        }
    }

    /// A custom binding needs an exact chord and only opens Help on the initial press.
    #[test]
    fn rebound_help_shortcut_ignores_repeat_and_extra_modifiers() {
        for dispatch in [super::handle, super::handle_mix_help] {
            let ctx = egui::Context::default();
            ctx.set_os(egui::os::OperatingSystem::Nix);
            let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            app.ui.shortcut_overrides.insert("help.open".into(), "Cmd+Shift+A".into());
            let chord = PC_CTRL | Modifiers::SHIFT;
            let press = |app: &mut crate::SoundApp, pressed, modifiers| {
                let events = vec![egui::Event::Key { key: Key::A, physical_key: None, pressed, repeat: false, modifiers }];
                ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| dispatch(app, ui.ctx())).textures_delta.clear();
            };
            press(&mut app, true, chord | Modifiers::ALT);
            assert!(!app.ui.show_help);
            press(&mut app, false, chord);
            press(&mut app, true, chord);
            assert!(app.ui.show_help);
            app.ui.show_help = false;
            press(&mut app, true, chord); // egui marks the held key as a repeat.
            assert!(!app.ui.show_help);
            press(&mut app, false, chord);
            app.ui.show_preferences = true;
            press(&mut app, true, chord);
            assert!(!app.ui.show_help);
        }
    }

    /// Help from either viewport leaves Preferences, dialogs and focused text edits in control.
    #[test]
    fn help_shortcuts_respect_modal_preferences() {
        for dispatch in [super::handle, super::handle_mix_help] {
            for owner in ["preferences", "dialog", "text", "modal"] {
                let ctx = egui::Context::default();
                ctx.set_os(egui::os::OperatingSystem::Nix);
                let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
                match owner {
                    "preferences" => app.ui.show_preferences = true,
                    "dialog" => {
                        crate::menus::invoke_menu(&mut app, "session.new", "File > New Session...");
                        assert_eq!(app.dialogs.open_name(), Some("new_session"));
                    }
                    "text" => {
                        ctx.run_ui(egui::RawInput::default(), |ui| {
                            ui.text_edit_singleline(&mut String::new()).request_focus();
                        })
                        .textures_delta
                        .clear();
                        assert!(ctx.text_edit_focused());
                    }
                    // A framework dialog such as Check for Updates is an egui modal.
                    _ => {
                        ctx.run_ui(egui::RawInput::default(), |ui| {
                            egui::Modal::new(egui::Id::unique("modal")).show(ui.ctx(), |ui| ui.label("Modal"));
                        })
                        .textures_delta
                        .clear();
                        assert!(ctx.memory(|m| m.top_modal_layer()).is_some());
                    }
                }
                let modifiers = PC_CTRL | Modifiers::SHIFT;
                let events = vec![egui::Event::Key { key: Key::Slash, physical_key: None, pressed: true, repeat: false, modifiers }];
                ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| dispatch(&mut app, ui.ctx())).textures_delta.clear();
                assert!(!app.ui.show_help, "Help bypassed {owner}");
            }
        }
    }

    /// A widget left focused by a click (a menu item, a button, a tab) does not swallow Cmd+?:
    /// only text entry and modal windows keep it. Other shortcuts still wait for the focus to go.
    #[test]
    fn help_opens_while_a_button_has_focus() {
        for dispatch in [super::handle, super::handle_mix_help] {
            let ctx = egui::Context::default();
            ctx.set_os(egui::os::OperatingSystem::Nix);
            let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            ctx.run_ui(egui::RawInput::default(), |ui| {
                ui.button("Clicked").request_focus();
            })
            .textures_delta
            .clear();
            assert!(ctx.egui_wants_keyboard_input() && !ctx.text_edit_focused());
            let modifiers = PC_CTRL | Modifiers::SHIFT;
            let events = vec![egui::Event::Key { key: Key::Slash, physical_key: None, pressed: true, repeat: false, modifiers }];
            ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| dispatch(&mut app, ui.ctx())).textures_delta.clear();
            assert!(app.ui.show_help, "a focused button swallowed Cmd+?");
        }
        // Other shortcuts, such as Cmd+= (Mix/Edit), still wait while the button has focus.
        for focused in [true, false] {
            let ctx = egui::Context::default();
            ctx.set_os(egui::os::OperatingSystem::Nix);
            let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            let before = app.ui.window;
            ctx.run_ui(egui::RawInput::default(), |ui| {
                let button = ui.button("Clicked");
                if focused {
                    button.request_focus();
                }
            })
            .textures_delta
            .clear();
            let events = vec![egui::Event::Key { key: Key::Equals, physical_key: None, pressed: true, repeat: false, modifiers: PC_CTRL }];
            ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| super::handle(&mut app, ui.ctx())).textures_delta.clear();
            assert_eq!(app.ui.window == before, focused, "focused={focused}");
        }
    }

    /// A rebound Help chord also gets past a focused button, and the default chord stops opening Help.
    #[test]
    fn rebound_help_opens_while_a_button_has_focus() {
        for dispatch in [super::handle, super::handle_mix_help] {
            for (key, modifiers, opens) in [(Key::Slash, PC_CTRL | Modifiers::SHIFT, false), (Key::A, PC_CTRL | Modifiers::SHIFT, true)] {
                let ctx = egui::Context::default();
                ctx.set_os(egui::os::OperatingSystem::Nix);
                let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
                app.ui.shortcut_overrides.insert("help.open".into(), "Cmd+Shift+A".into());
                ctx.run_ui(egui::RawInput::default(), |ui| {
                    ui.button("Clicked").request_focus();
                })
                .textures_delta
                .clear();
                assert!(ctx.egui_wants_keyboard_input() && !ctx.text_edit_focused());
                let events = vec![egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }];
                ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| dispatch(&mut app, ui.ctx())).textures_delta.clear();
                assert_eq!(app.ui.show_help, opens, "{key:?}");
            }
        }
    }

    /// The Search palette shows the rebound Help chord, not the default: the runtime's keymap takes
    /// the user's choice with the app's own overrides.
    #[test]
    fn the_runtime_keymap_shows_the_rebound_help_chord() {
        use craft_ui::runtime::commands::bindings;
        let help = craft_keymap::CommandRef::new("help.open");
        let shown = |overridden: bool| {
            let ctx = egui::Context::default();
            ctx.set_os(egui::os::OperatingSystem::Nix);
            crate::framework::install_headless(&ctx);
            let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            if overridden {
                app.ui.shortcut_overrides.insert("help.open".into(), "Cmd+Shift+A".into());
            }
            for _ in 0..3 {
                app.before_input(&ctx);
                ctx.run_ui(egui::RawInput::default(), |ui| {
                    app.logic(ui.ctx());
                    app.ui(ui);
                })
                .textures_delta
                .clear();
            }
            bindings(&ctx, &help).iter().map(ToString::to_string).collect::<Vec<_>>()
        };
        let default = shown(false);
        let rebound = shown(true);
        assert!(!default.is_empty(), "Help has its default chord");
        assert_ne!(rebound, default, "the rebound chord replaces the default");
        assert!(rebound.iter().any(|b| b.contains('A')), "{rebound:?}");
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
    fn cmd_and_ctrl_stay_apart_on_macos() {
        assert!(mods_match(want("Cmd+S"), MAC_CMD, true));
        assert!(!mods_match(want("Cmd+S"), Modifiers::CTRL, true));
        assert!(mods_match(want("Cmd+Ctrl+X"), Modifiers { ctrl: true, ..MAC_CMD }, true));
        assert!(!mods_match(want("Cmd+X"), Modifiers { ctrl: true, ..MAC_CMD }, true), "Cmd+Ctrl+X is not Cut");
        assert!(!search_chord(MAC_CMD, true));
        assert!(search_chord(Modifiers { ctrl: true, ..MAC_CMD }, true));
    }

    #[test]
    fn shift_cmd_k_prompts_for_a_folder_to_export_clips() {
        assert_eq!(command_for(None, Key::K, Modifiers { shift: true, ..MAC_CMD }, true), Some("file.export_clips"));
        assert_eq!(command_for(None, Key::K, Modifiers { shift: true, ..PC_CTRL }, false), Some("file.export_clips"));
        assert!(crate::dialogs::takes_path("file.export_clips"));
    }

    fn app_with_selection() -> crate::SoundApp {
        let mut app = crate::SoundApp::new(soundcraft_engine::demo::demo_engine(), None, crate::Services::default());
        app.ui.window = crate::MainWindow::Edit;
        app.edit_layout.timeline = [0.0, 0.0, 100.0, 100.0];
        app.run("view.zoom_set", serde_json::json!({"samples_per_px": 10.0})).unwrap();
        app.run("edit.select", serde_json::json!({"start": 2000, "end": 4000})).unwrap();
        app
    }

    #[test]
    fn plain_arrows_centre_selection_but_modified_arrows_do_not() {
        for mac in [false, true] {
            for (key, expected) in [(Key::ArrowLeft, 1500), (Key::ArrowRight, 3500)] {
                let mut app = app_with_selection();
                assert!(super::fixed_more(&mut app, key, Modifiers::NONE, mac));
                assert_eq!(app.engine.session().edit.zoom.scroll, expected);
                for modifiers in [Modifiers::SHIFT, Modifiers::ALT, Modifiers::CTRL, Modifiers::COMMAND, PC_CTRL, MAC_CMD] {
                    app.run("view.scroll", serde_json::json!({"to": 123})).unwrap();
                    assert!(!super::fixed_more(&mut app, key, modifiers, mac));
                    assert_eq!(app.engine.session().edit.zoom.scroll, 123, "{key:?} {modifiers:?}");
                }
            }
        }
    }

    #[test]
    fn selection_arrows_do_not_scroll_the_mix_window_or_an_insertion_point() {
        for key in [Key::ArrowLeft, Key::ArrowRight] {
            let mut app = app_with_selection();
            app.ui.window = crate::MainWindow::Mix;
            assert!(!super::fixed_more(&mut app, key, Modifiers::NONE, false));
            assert_eq!(app.engine.session().edit.zoom.scroll, 0);
            app.ui.window = crate::MainWindow::Edit;
            app.run("edit.select", serde_json::json!({"start": 2000, "end": 2000})).unwrap();
            assert!(!super::fixed_more(&mut app, key, Modifiers::NONE, false));
            assert_eq!(app.engine.session().edit.zoom.scroll, 0);
        }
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
}
