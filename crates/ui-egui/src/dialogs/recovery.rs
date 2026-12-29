//! The offer to recover unsaved work an earlier run left in the autosave folder.

use crate::SoundApp;
use crate::theme::bold;
use egui::{Align2, vec2};

/// Offer the newest leftover autosave, one at a time.
pub fn show(app: &mut SoundApp, ctx: &egui::Context) {
    // Recovering loads the session's plugins again: first say which one was running at the crash.
    if !app.plugin_crash_notices.is_empty() {
        return;
    }
    let Some(left) = app.leftovers.first().cloned() else { return };
    let newer = soundcraft_engine::autosave::origin_saved_after(&left);
    let mut open = true;
    let mut recover = None;
    // The question holds the keyboard while it is the only thing in the way. The mouse still reaches the session behind it,
    // so a press outside the window sets the question aside until it is answered: from then on Space and Enter are the
    // session's again, not Recover's, which would replace what is open. An open dialog comes first too.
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
        let age = left.saved.elapsed().map_or_else(|_| crate::localization::text("recently").to_owned(), |d| ago(d.as_secs()));
        let what = crate::localization::text(if left.recording { "unsaved changes and an unfinished recording" } else { "unsaved changes" });
        ui.label(crate::localized_format!("“{name}” has {what} from an earlier run, autosaved {age}.", name = left.name, what = what, age = age));
        // Said before Recover can be pressed: this copy is older than what was saved.
        if newer {
            ui.label(crate::localization::text(
                "Its session file was saved after this autosave and may hold newer work. Recovering opens this older copy as a new session: save it under another name to keep both.",
            ));
        }
        ui.separator();
        ui.horizontal(|ui| {
            let discard = ui.button(crate::localization::text("Discard"));
            if answers(ui, &discard) {
                recover = Some(false);
            }
            let recover_button = crate::widgets::primary_button(crate::localization::text("Recover"));
            let can_recover = !app.engine.transport.recording;
            let recover_resp = ui.add_enabled(can_recover, recover_button).on_disabled_hover_text(crate::localization::text("Stop recording first"));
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
            if !aside {
                set_aside(ctx, aside_id, layer);
            }
        }
    }
    if !open || recover.is_some() {
        app.leftovers.retain(|l| *l != left);
        ctx.data_mut(|d| d.remove::<bool>(aside_id));
    }
    match recover {
        Some(true) => app.recover(&left),
        Some(false) => match soundcraft_engine::autosave::claim(&left).map(soundcraft_engine::autosave::Claim::discard) {
            Ok(true) => {}
            Ok(false) => app.ui.status = crate::localized_format!("Couldn't delete all of “{name}”.", name = left.name),
            // Nothing was deleted: another SoundCraft has it, or it is gone already.
            Err(e) => app.ui.status = crate::localization::error_text(&e.to_string()),
        },
        None => {}
    }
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

/// From now on the keyboard is the session's again.
fn set_aside(ctx: &egui::Context, aside_id: egui::Id, layer: egui::LayerId) {
    ctx.data_mut(|d| d.insert_temp(aside_id, true));
    if let Some(id) = ctx.memory(|m| m.focused())
        && crate::dialogs::focus_is_on_layer(ctx, layer)
    {
        ctx.memory_mut(|m| m.surrender_focus(id));
    }
}

/// Whether `button` was pressed by the pointer, assistive technology or a fresh key: an Enter still held from the last
/// question doesn't answer this one.
fn answers(ui: &egui::Ui, button: &egui::Response) -> bool {
    let assistive = ui.input(|i| i.has_accesskit_action_request(button.id, egui::accesskit::Action::Click));
    button.clicked() && (button.clicked_by(egui::PointerButton::Primary) || assistive || !crate::dialogs::only_key_repeats(ui))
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
