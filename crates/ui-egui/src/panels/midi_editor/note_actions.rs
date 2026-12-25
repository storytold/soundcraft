//! Editing the selected notes: the roll's right-click menu and its keys.
//!
//! Every action is one engine command, so it is one undo step and the CLI and MCP can do the same.

use super::Roll;
use super::properties;
use super::range::{self, RangeAction};
use crate::SoundApp;
use crate::shortcuts::{Clip, mods_match, note_clipboard_chord};
use egui::Ui;
use serde_json::{Value, json};
use soundcraft_model::ClipId;

/// Velocities offered by the menu.
const VELOCITIES: [u8; 4] = [40, 64, 100, 127];
/// Relative velocity steps offered by the menu, in percent of each note's own velocity.
const VELOCITY_PERCENT: [(&str, i64); 2] = [("−20%", 80), ("+20%", 120)];

/// The two ends of the menu's velocity ramps.
const RAMP: (u8, u8) = (40, 120);

#[derive(Clone, Copy)]
enum Action {
    Cut,
    Copy,
    /// Paste with the first copied note on this tick.
    Paste(i64),
    Duplicate,
    Delete,
    /// Split the selected notes at this tick.
    SplitAt(i64),
    SplitOnGrid,
    Join,
    FixOverlaps,
    Velocity(u8),
    VelocityPercent(i64),
    /// From one velocity on the earliest selected note to another on the latest.
    VelocityRamp(u8, u8),
    Range(RangeAction),
    Properties,
    /// Change every selected note's length by this many ticks.
    Lengthen(i64),
    /// Move the start by that many ticks; the end stays.
    MoveStart(i64),
    /// Move the selected notes by this many ticks.
    Move(i64),
}

/// The grid line at or before the pointer: where a paste lands.
fn paste_tick(g: &Roll<'_>, x: f32) -> i64 {
    let tick = ((x - g.roll.min.x) / g.px_per_tick).max(0.0) as i64;
    tick - tick % g.grid_ticks.max(1)
}

/// Where a split at the pointer cuts: the nearest grid line if that falls inside the note under
/// the pointer, otherwise the pointer's own tick.
fn split_tick(g: &Roll<'_>, pos: egui::Pos2) -> i64 {
    let raw = (pos.x - g.roll.min.x) / g.px_per_tick;
    let line = g.snap(raw);
    match g.hit(pos).and_then(|(i, _)| g.sequence.notes.get(i)) {
        Some(n) if line <= n.start || line >= n.start.saturating_add(n.length) => raw as i64,
        _ => line,
    }
}

/// How far a duplicate goes: the selection's span, rounded up to whole grid steps.
fn duplicate_offset(g: &Roll<'_>, selected: &[usize]) -> i64 {
    let notes = || selected.iter().filter_map(|&i| g.sequence.notes.get(i));
    let start = notes().map(|n| n.start).min().unwrap_or(0);
    let end = notes().map(|n| n.start.saturating_add(n.length)).max().unwrap_or(start);
    let grid = g.grid_ticks.max(1);
    let span = end.saturating_sub(start).max(1);
    (span.saturating_add(grid - 1) / grid).saturating_mul(grid)
}

/// Says so when a command left notes past the clip's end, where they are kept but not heard.
pub(super) fn say_past_end(app: &mut SoundApp, reply: &Value) {
    let words = match reply.get("past_end").and_then(Value::as_u64) {
        None | Some(0) => return,
        Some(1) => crate::localization::text("1 note is past the clip's end and won't play until the clip is extended.").to_string(),
        Some(n) => crate::localized_format!("{n} notes are past the clip's end and won't play until the clip is extended.", n = n),
    };
    app.ui.status.clone_from(&words);
    super::announce(app, words);
}

fn run(app: &mut SoundApp, g: &Roll<'_>, cid: ClipId, action: Action) {
    if let Action::Range(action) = action {
        range::run(app, g, cid, action);
        return;
    }
    if let Action::Properties = action {
        properties::open(app, g);
        return;
    }
    let clip = cid.0;
    let indices = app.midi.selected.clone();
    let (id, params) = match action {
        Action::Cut => ("midi.notes_cut", json!({"clip": clip, "indices": indices})),
        Action::Copy => ("midi.notes_copy", json!({"clip": clip, "indices": indices})),
        Action::Paste(at) => ("midi.notes_paste", json!({"clip": clip, "at_ticks": at})),
        Action::Duplicate => ("midi.notes_duplicate", json!({"clip": clip, "indices": indices, "ticks": duplicate_offset(g, &indices)})),
        Action::Delete => ("midi.note_delete", json!({"clip": clip, "indices": indices})),
        Action::SplitAt(at) => ("midi.notes_split", json!({"clip": clip, "indices": indices, "at_ticks": at})),
        Action::SplitOnGrid => ("midi.notes_split", json!({"clip": clip, "indices": indices, "grid_ticks": g.grid_ticks})),
        Action::Join => ("midi.notes_join", json!({"clip": clip, "indices": indices})),
        Action::FixOverlaps => ("midi.notes_fix_overlaps", json!({"clip": clip, "indices": indices})),
        Action::Velocity(v) => ("midi.notes_set", json!({"clip": clip, "indices": indices, "velocity": v})),
        Action::VelocityPercent(p) => ("midi.notes_set", json!({"clip": clip, "indices": indices, "velocity_percent": p})),
        Action::VelocityRamp(from, to) => ("midi.notes_set", json!({"clip": clip, "indices": indices, "velocity_ramp": [from, to]})),
        Action::Range(_) | Action::Properties => return,
        Action::Lengthen(by) => ("midi.notes_set", json!({"clip": clip, "indices": indices, "length_add": by})),
        Action::MoveStart(by) => ("midi.notes_set", json!({"clip": clip, "indices": indices, "start_add": by})),
        Action::Move(by) => ("midi.notes_move", json!({"clip": clip, "indices": indices, "ticks": by})),
    };
    let Ok(result) = app.run(id, params) else { return };
    say_past_end(app, &result);
    match action {
        Action::Copy => {}
        Action::Cut | Action::Delete => app.midi.selected.clear(),
        // The engine re-sorts the notes: follow the ones it names.
        _ => app.midi.selected = result.get("indices").and_then(|v: &Value| serde_json::from_value(v.clone()).ok()).unwrap_or_default(),
    }
}

/// The Edit window's Nudge value as note ticks, where the edited clip starts.
fn nudge_ticks(app: &SoundApp, cid: ClipId) -> i64 {
    let s = app.engine.session();
    let Some((_, clip)) = s.find_clip(cid) else { return 0 };
    let step = s.edit.nudge.step_samples(clip.start, s.sample_rate, &s.tempo, s.frame_rate);
    let tick = |at| s.tempo.samples_to_ticks(at, s.sample_rate);
    // A nudge value finer than a tick still moves by one.
    (tick(clip.start.saturating_add(step)) - tick(clip.start)).max(1)
}

/// The note-editing keys. The Edit window's shortcuts yield these (see `shortcuts`).
pub(super) fn keys(app: &mut SoundApp, ui: &mut Ui, g: &Roll<'_>, cid: ClipId) {
    if super::note_keys_held(app, ui) {
        return;
    }
    // The part of the roll on screen: a small editor scrolls it, and the shortcuts go by what shows.
    let shown = g.roll.intersect(ui.clip_rect());
    let pointer = ui.input(|i| i.pointer.hover_pos()).filter(|p| shown.contains(*p));
    let windows = ui.ctx().os() == egui::os::OperatingSystem::Windows;
    let mac = ui.ctx().os() == egui::os::OperatingSystem::Mac;
    // The browser reports Cut, Copy and Paste as their own events; the desktop as key presses.
    let (cut, copy, paste, duplicate, split, join) = ui.input(|i| {
        let chord = |key| {
            i.events.iter().any(|e| {
                matches!(e, egui::Event::Key { key: k, pressed: true, repeat: false, modifiers: m, .. }
                    if *k == key && mods_match(egui::Modifiers::COMMAND, *m, mac))
            })
        };
        let event = |f: fn(&egui::Event) -> bool| i.events.iter().any(f);
        let clipboard = |clip| {
            i.events.iter().any(|e| {
                matches!(e, egui::Event::Key { key, pressed: true, repeat: false, modifiers, .. }
                    if note_clipboard_chord(*key, *modifiers, windows, mac) == Some(clip))
            })
        };
        (
            event(|e| matches!(e, egui::Event::Cut)) || clipboard(Clip::Cut),
            event(|e| matches!(e, egui::Event::Copy)) || clipboard(Clip::Copy),
            event(|e| matches!(e, egui::Event::Paste(_))) || clipboard(Clip::Paste),
            chord(egui::Key::D),
            chord(egui::Key::E),
            chord(egui::Key::H),
        )
    });
    let (range_start, range_end, open_menu) = ui.input(|i| {
        let m = i.modifiers;
        let plain = !m.command && !m.alt && !m.ctrl && !m.shift;
        (
            plain && i.key_pressed(egui::Key::I),
            plain && i.key_pressed(egui::Key::O),
            (plain && i.key_pressed(egui::Key::Menu)) || (m.shift && !m.command && !m.alt && i.key_pressed(egui::Key::F10)),
        )
    });
    // I and O set the range's ends at the pointer.
    if let Some(p) = pointer
        && (range_start || range_end)
    {
        let action = if range_start { RangeAction::Start(paste_tick(g, p.x)) } else { RangeAction::End(split_tick(g, p)) };
        run(app, g, cid, Action::Range(action));
        return;
    }
    // With none selected, the keys of the focused roll edit the note the focus is on.
    let on_focused = app.midi.selected.is_empty() && !g.sequence.notes.is_empty() && super::roll_focus::has_keyboard(ui.ctx());
    if open_menu {
        if on_focused {
            app.midi.selected = app.midi.edited_notes(g.sequence.notes.len());
        }
        // At the pointer, else at the first selected note, else in the middle of the roll.
        let note = app.midi.selected.iter().min().and_then(|&i| g.sequence.notes.get(i));
        let at_note = note.map(|n| egui::pos2(g.x_of(n.start), g.y_of(i32::from(n.pitch))));
        let at = pointer.or(at_note.filter(|p| g.roll.contains(*p))).unwrap_or(g.roll.center());
        app.midi.menu_at = Some(at);
        app.midi.open_menu = true;
        ui.ctx().request_repaint();
        return;
    }
    if paste
        && let Some(p) = pointer
        && !app.engine.note_clipboard.is_empty()
    {
        run(app, g, cid, Action::Paste(paste_tick(g, p.x)));
        return;
    }
    if app.midi.selected.is_empty() && !on_focused {
        return;
    }
    // Alt+Left/Right moves the notes' ends by a grid step, with Shift their starts; +/- move the
    // notes by the Edit window's Nudge value.
    let (start_earlier, start_later) = ui.input(|i| {
        let m = i.modifiers;
        let both = m.alt && m.shift && !m.command && !m.ctrl;
        (both && i.key_pressed(egui::Key::ArrowLeft), both && i.key_pressed(egui::Key::ArrowRight))
    });
    let (shorter, longer, back, forward) = ui.input(|i| {
        let m = i.modifiers;
        let alt = m.alt && !m.command && !m.shift;
        let plain = !m.alt && !m.command && !m.ctrl && !m.shift;
        (
            alt && i.key_pressed(egui::Key::ArrowLeft),
            alt && i.key_pressed(egui::Key::ArrowRight),
            plain && i.key_pressed(egui::Key::Minus),
            plain && (i.key_pressed(egui::Key::Plus) || i.key_pressed(egui::Key::Equals)),
        )
    });
    let action = if start_earlier {
        Action::MoveStart(-g.grid_ticks)
    } else if start_later {
        Action::MoveStart(g.grid_ticks)
    } else if shorter {
        Action::Lengthen(-g.grid_ticks)
    } else if longer {
        Action::Lengthen(g.grid_ticks)
    } else if back {
        Action::Move(-nudge_ticks(app, cid))
    } else if forward {
        Action::Move(nudge_ticks(app, cid))
    } else if cut {
        Action::Cut
    } else if copy {
        Action::Copy
    } else if duplicate {
        Action::Duplicate
    } else if let Some(p) = pointer.filter(|_| split) {
        Action::SplitAt(split_tick(g, p))
    } else if join {
        Action::Join
    } else {
        return;
    };
    if on_focused {
        app.midi.selected = app.midi.edited_notes(g.sequence.notes.len());
    }
    run(app, g, cid, action);
}

/// The roll's right-click menu. A right-click on a note outside the selection selects it first. Opened from the
/// keyboard, its first enabled item takes the focus.
pub(super) fn menu(app: &mut SoundApp, resp: &egui::Response, g: &Roll<'_>, cid: ClipId) {
    let focus_first = egui::Popup::default_response_id(resp).with("focus_first");
    if resp.secondary_clicked()
        && let Some(p) = resp.interact_pointer_pos()
    {
        if let Some((i, _)) = g.hit(p)
            && !app.midi.selected.contains(&i)
        {
            app.midi.selected = vec![i];
        }
        app.midi.menu_at = Some(p);
        // A menu the pointer opens takes no focus, whatever an earlier one left pending.
        resp.ctx.data_mut(|d| d.remove::<bool>(focus_first));
    }
    let Some(at) = app.midi.menu_at else { return };
    let selected = !app.midi.selected.is_empty();
    let copied = !app.engine.note_clipboard.is_empty();
    let ranged = range::ticks(app, g, cid).is_some();
    let mut chosen = None;
    let mut popup = egui::Popup::context_menu(resp);
    if std::mem::take(&mut app.midi.open_menu) {
        popup = popup.open_memory(Some(egui::SetOpenCommand::Bool(true)));
        resp.ctx.data_mut(|d| d.insert_temp(focus_first, true));
    }
    let shown = popup.at_position(at).show(|ui| {
        let mut item = |ui: &mut Ui, enabled: bool, label: &str, key: &str, action: Action| {
            let mut button = egui::Button::new(label);
            if !key.is_empty() {
                let command = if ui.ctx().os() == egui::os::OperatingSystem::Mac { "⌘" } else { "Ctrl+" };
                button = button.shortcut_text(format!("{command}{key}"));
            }
            if ui.add_enabled(enabled, button).clicked() {
                chosen = Some(action);
                ui.close();
            }
        };
        item(ui, selected, crate::localization::text("Cut"), "X", Action::Cut);
        item(ui, selected, crate::localization::text("Copy"), "C", Action::Copy);
        item(ui, copied, crate::localization::text("Paste Here"), "V", Action::Paste(paste_tick(g, at.x)));
        item(ui, selected, crate::localization::text("Duplicate"), "D", Action::Duplicate);
        item(ui, selected, crate::localization::text("Delete"), "", Action::Delete);
        ui.separator();
        item(ui, selected, crate::localization::text("Split Here"), "E", Action::SplitAt(split_tick(g, at)));
        item(ui, selected, crate::localization::text("Split on Grid"), "", Action::SplitOnGrid);
        item(ui, selected, crate::localization::text("Join Notes"), "H", Action::Join);
        item(ui, selected, crate::localization::text("Fix Overlaps"), "", Action::FixOverlaps);
        ui.separator();
        ui.menu_button(crate::localization::text("Time Range"), |ui| {
            let here = Action::Range(RangeAction::Start(paste_tick(g, at.x)));
            item(ui, true, crate::localization::text("Start Range Here"), "", here);
            let here = Action::Range(RangeAction::End(split_tick(g, at)));
            item(ui, true, crate::localization::text("End Range Here"), "", here);
            item(ui, ranged, crate::localization::text("Select Notes in Range"), "", Action::Range(RangeAction::SelectNotes));
            item(ui, ranged, crate::localization::text("Delete Range"), "", Action::Range(RangeAction::Delete));
            item(ui, ranged, crate::localization::text("Copy Range"), "", Action::Range(RangeAction::Copy));
            item(ui, ranged, crate::localization::text("Cut Range"), "", Action::Range(RangeAction::Cut));
            item(ui, ranged, crate::localization::text("Delete Range and Close Gap"), "", Action::Range(RangeAction::CloseGap));
            item(ui, ranged, crate::localization::text("Insert Space"), "", Action::Range(RangeAction::InsertSpace));
            item(ui, ranged, crate::localization::text("Trim Clip to Range"), "", Action::Range(RangeAction::TrimClip));
            item(ui, true, crate::localization::text("Extend Clip Start"), "", Action::Range(RangeAction::ExtendStart));
            item(ui, true, crate::localization::text("Extend Clip End"), "", Action::Range(RangeAction::ExtendEnd));
        });
        ui.add_enabled_ui(selected, |ui| {
            ui.menu_button(crate::localization::text("Velocity"), |ui| {
                for v in VELOCITIES {
                    item(ui, true, &v.to_string(), "", Action::Velocity(v));
                }
                for (label, percent) in VELOCITY_PERCENT {
                    item(ui, true, label, "", Action::VelocityPercent(percent));
                }
                item(ui, true, crate::localization::text("Ramp Up"), "", Action::VelocityRamp(RAMP.0, RAMP.1));
                item(ui, true, crate::localization::text("Ramp Down"), "", Action::VelocityRamp(RAMP.1, RAMP.0));
            });
        });
        item(ui, selected, crate::localization::text("Note Properties"), "", Action::Properties);
    });
    match shown {
        Some(shown) => crate::widgets::focus_first_item(&shown.response, focus_first),
        None => resp.ctx.data_mut(|d| d.remove::<bool>(focus_first)),
    }
    if let Some(action) = chosen {
        run(app, g, cid, action);
    }
}
