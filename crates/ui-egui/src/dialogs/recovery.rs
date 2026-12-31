//! The offer to recover unsaved work an earlier run left in the autosave folder.

use crate::SoundApp;
use crate::controls::EditorUi as _;
use crate::theme::bold;
use egui::{Align2, vec2};

/// How long the buttons wait when another session comes up, in seconds.
const SETTLE: f64 = 0.5;

/// Offer the newest leftover autosave, one at a time. One that another SoundCraft recovered or
/// discarded since the launch is no longer offered.
pub fn show(app: &mut SoundApp, ctx: &egui::Context) {
    while app.leftovers.first().is_some_and(|l| l.gone()) {
        app.leftovers.remove(0);
    }
    // Recovering loads the session's plugins again: first say which one was running at the crash.
    if !app.plugin_crash_notices.is_empty() {
        return;
    }
    let Some(left) = app.leftovers.first().cloned() else { return };
    // A click meant for the work shown before must not land on this one, so its buttons wait a moment.
    let (key, now) = (egui::Id::unique("Recovery offer"), ctx.input(|i| i.time));
    let shown = ctx.data(|d| d.get_temp(key)).filter(|(dir, _): &(std::path::PathBuf, f64)| *dir == left.dir);
    let since = shown.map_or(now, |(_, since)| since);
    ctx.data_mut(|d| d.insert_temp(key, (left.dir.clone(), since)));
    let ready = now - since >= SETTLE;
    ctx.request_repaint_after(std::time::Duration::from_secs_f64(if ready { 1.0 } else { SETTLE }));
    let newer = soundcraft_engine::autosave::origin_saved_after(&left);
    let mut open = true;
    let mut recover = None;
    let mut open_later = false;
    let mut selected = &left;
    let confirm = egui::Id::unique(("discard recovery", &left.dir));
    let mut deleting = ctx.data_mut(|d| d.get_temp::<bool>(confirm).unwrap_or_default());
    // The question holds the keyboard while it is the only thing in the way. The mouse still reaches the session behind it,
    // so an outside press returns focus to the session. Tab can still bring the user back to a specific answer.
    let aside_id = egui::Id::unique("recover_unsaved_work_aside");
    let layer = egui::LayerId::new(egui::Order::Middle, egui::Id::unique("Recover Unsaved Work"));
    let mut aside = ctx.data(|d| d.get_temp::<bool>(aside_id).unwrap_or(false));
    // Work begun without a press in the window sets it aside too: a file dropped on it or opened from the file manager, a
    // pick in the macOS menu bar, a take. Recover would replace that work, and Discard erases the other.
    if !aside && begun(app) {
        aside = true;
        set_aside(ctx, aside_id, layer);
    }
    // Nor does it hold it while a file is dragged over the window: the Edit window takes no file from under a modal layer,
    // so it would land at the edit selection instead of where it is let go.
    let holds = !aside && ctx.input(|i| i.raw.hovered_files.is_empty());
    // Escape closes the question for now, as the window's close button does: the autosave stays for the next run.
    let native = !aside && crate::os_dialog::native(ctx);
    if !native && holds && crate::framework::escape_pressed(ctx) {
        open = false;
    }
    let window = egui::Window::new(egui::RichText::new(crate::localization::text("Recover Unsaved Work")).font(bold(13.0)))
        .id(egui::Id::unique("Recover Unsaved Work"))
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, vec2(0.0, -80.0));
    let mut escape = false;
    let body = |ui: &mut egui::Ui| {
        if native && holds && crate::framework::escape_pressed(ui.ctx()) {
            escape = true;
            return;
        }
        let age = saved_age(left.saved);
        let what = crate::localization::text(if left.recording { "unsaved changes and an unfinished recording" } else { "unsaved changes" });
        ui.add(crate::controls::report_text(crate::localized_format!(
            "“{name}” has {what} from an earlier run, autosaved {age}.",
            name = left.name,
            what = what,
            age = age
        )));
        if let Some(u) = left.unanswered() {
            ui.add(crate::controls::report_text(crate::app::unanswered_note(u)));
        }
        // Warn before the user chooses the latest or an earlier version.
        if newer {
            ui.caption(crate::localization::text(
                "Its session file was saved after this autosave and may hold newer work. Recovering opens this older copy as a new session: save it under another name to keep both.",
            ));
        } else if left.is_copy() {
            ui.caption(crate::localization::text("Recovery will open a copy to protect the original."));
        }
        if !left.earlier().is_empty() {
            ui.caption(crate::localized_format!("Latest usable version {n}", n = left.number()));
            ui.collapsing(crate::localization::text("Earlier versions"), |ui| {
                ui.caption(crate::localization::text("Earlier versions open as copies."));
                for version in left.earlier() {
                    let label = crate::localized_format!("Open version {n} · {age}", n = version.number(), age = saved_age(version.saved));
                    let version_button = ui.add_enabled_control(ready && !app.engine.transport.recording, crate::controls::Action::new(label));
                    if answers(ui, &version_button) {
                        selected = version;
                        recover = Some(true);
                    }
                }
            });
        }
        ui.rule();
        ui.horizontal(|ui| {
            if !ready {
                ui.disable();
            }
            if deleting {
                if answer_button(ui, "Delete all recovery versions") {
                    recover = Some(false);
                }
                if answer_button(ui, "Cancel") {
                    deleting = false;
                }
            } else if answer_button(ui, "Discard") {
                deleting = true;
            }
            if answer_button(ui, "Later") {
                open_later = true;
            }
            let recover_button = crate::widgets::primary_button(crate::localization::text("Recover"));
            let recording = app.engine.transport.recording;
            let mut recover_resp = ui.add_enabled_control(!recording, recover_button);
            if recording {
                recover_resp = recover_resp.on_disabled_hover_text(crate::localization::text("Stop recording first"));
            }
            // The question starts on Recover, its default. Only while the focus is outside the window, so Tab can still
            // reach its close button.
            if holds && !crate::dialogs::focus_is_on_layer(ui.ctx(), ui.layer_id()) {
                recover_resp.request_focus();
            }
            if answers(ui, &recover_resp) {
                recover = Some(true);
            }
        });
    };
    let window = if native {
        let closed = crate::os_dialog::show(ctx, window, "Recover Unsaved Work", true, crate::os_dialog::Size::Content, body);
        if closed || escape {
            open = false;
            recover = None;
        }
        None
    } else {
        window.open(&mut open).show(ctx, body)
    };
    // Set aside, it is closed by Escape as the other floating windows are.
    crate::panels::escape::window(ctx, &window, &mut open);
    if let Some(window) = &window {
        // It interrupts the start with a question about the user's work, so it is an alert.
        let role = egui::accesskit::Role::AlertDialog;
        let pressed_at = ctx.input(|i| i.pointer.any_pressed().then(|| i.pointer.interact_pos()).flatten());
        // The layer alone doesn't tell: while the question is modal, egui gives it every position behind it.
        let r = &window.response;
        let pressed_outside = pressed_at.is_some_and(|pos| !r.rect.contains(pos) || ctx.layer_id_at(pos) != Some(r.layer_id));
        if holds && !pressed_outside {
            crate::dialogs::modal(ctx, &window.response, role);
        } else {
            ctx.accesskit_node_builder(window.response.id, |b| b.set_role(role));
        }
        if pressed_outside {
            // A key that comes with the press is the session's as well.
            recover = None;
            open_later = false;
            deleting = ctx.data(|d| d.get_temp::<bool>(confirm).unwrap_or_default());
            if !aside {
                set_aside(ctx, aside_id, layer);
            }
        }
    }
    let mut dismiss = !open || open_later;
    if let Some(recover) = recover {
        let chosen = if recover { selected } else { &left };
        match soundcraft_engine::autosave::claim(chosen) {
            // Another SoundCraft was faster, also when it has let go since this frame began: the next one offers
            // what is left.
            _ if left.gone() => {}
            Ok(claim) if recover => {
                let epoch = app.doc_epoch;
                // The status line says how it went; work that wasn't recovered stays on offer.
                let _ = app.recover_claimed(chosen, claim, false);
                dismiss = app.doc_epoch != epoch;
                app.ui.announcement.clone_from(&app.ui.status);
                app.ui.announcements += 1;
            }
            Ok(claim) => match claim.remove() {
                Ok(()) => dismiss = true,
                Err(err) => {
                    dismiss = false;
                    app.ui.status = crate::localization::error_text(&err.to_string());
                    app.ui.announcement.clone_from(&app.ui.status);
                    app.ui.announcements += 1;
                }
            },
            // It is still offered, as the other SoundCraft may crash before it has recovered it.
            Err(_) => {
                dismiss = false;
                app.ui.say(crate::localized_format!("Another SoundCraft is using “{name}” right now.", name = left.name));
            }
        }
    }
    ctx.data_mut(|d| d.insert_temp(confirm, deleting && !dismiss));
    if dismiss {
        ctx.data_mut(|d| d.remove::<bool>(aside_id));
        app.leftovers.retain(|l| *l != left);
    }
}

fn saved_age(saved: std::time::SystemTime) -> String {
    saved.elapsed().map_or_else(|_| crate::localization::text("recently").to_owned(), |d| ago(d.as_secs()))
}

/// Whether there is work in the open session or on its way into it, or something else that needs the keyboard.
fn begun(app: &SoundApp) -> bool {
    app.dialogs.open.is_some()
        || app.ui.show_preferences
        || app.ui.show_search
        || app.engine.transport.recording
        || app.engine.transport.playing
        || app.engine.path.is_some()
        || app.imports.busy()
        || app.opening.pending()
        || !app.pending_drops.is_empty()
        || app.has_unsaved_changes()
}

/// Release focus without preventing an explicit return by Tab.
fn set_aside(ctx: &egui::Context, aside_id: egui::Id, layer: egui::LayerId) {
    ctx.data_mut(|d| d.insert_temp(aside_id, true));
    if let Some(id) = ctx.memory(|m| m.focused())
        && crate::dialogs::focus_is_on_layer(ctx, layer)
    {
        ctx.memory_mut(|m| m.surrender_focus(id));
    }
}

fn answer_button(ui: &mut egui::Ui, label: &'static str) -> bool {
    let button = ui.action(crate::localization::text(label));
    answers(ui, &button)
}

/// Whether `button` was pressed by the pointer, assistive technology or a fresh key: an Enter still held from the last
/// question doesn't answer this one.
fn answers(ui: &egui::Ui, button: &egui::Response) -> bool {
    let assistive = ui.input(|i| i.has_accesskit_action_request(button.id, egui::accesskit::Action::Click));
    // Craft can deliver a key from the start of the pass after a drop moved focus to the session.
    // Check focus again here. Tab can still return to the question once it is set aside.
    button.clicked()
        && (button.clicked_by(egui::PointerButton::Primary)
            || assistive
            || (button.has_focus() && ui.input(|i| i.raw.hovered_files.is_empty()) && !crate::dialogs::only_key_repeats(ui)))
}

fn ago(secs: u64) -> String {
    // Whole phrases per unit and number: a language cannot make its plurals by appending a suffix.
    let (n, one, many) = match secs {
        0..60 => return crate::localization::text("less than a minute ago").to_owned(),
        60..3_600 => (secs / 60, "{n} minute ago", "{n} minutes ago"),
        3_600..86_400 => (secs / 3_600, "{n} hour ago", "{n} hours ago"),
        _ => (secs / 86_400, "{n} day ago", "{n} days ago"),
    };
    crate::localization::format_named(if n == 1 { one } else { many }, &[("n", crate::localization::Arg::new(&n))])
}
