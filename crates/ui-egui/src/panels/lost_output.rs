//! The notice across the top of the Edit and the Mix window while the audio output is lost. The status line says it
//! once, until the next message; this stays until an output runs again.

use egui::{Button, Frame, Margin, Panel, RichText, Ui};
use serde_json::json;

use crate::SoundApp;
use crate::theme::Tokens;

/// Whether the notice is up. A device that asked to be reopened is, on the next frame: no notice that comes and goes.
pub(crate) fn shown(app: &SoundApp) -> bool {
    let none = app.lost_output && app.player().is_some_and(|p| p.silent);
    (app.output_missing() || none) && app.reopen_pending.is_none()
}

/// Shows the notice in the window being drawn, `window` telling the two apart, when there is something to say.
pub(crate) fn show(app: &mut SoundApp, ui: &mut Ui, window: crate::MainWindow) {
    if !shown(app) {
        return;
    }
    let lost = app.output_missing();
    let said = match app.player() {
        Some(player) if lost => crate::localized_format!("No sound: the audio output “{name}” is not running.", name = player.device_name),
        // Reconnect found nothing to open: the session plays, on a clock of its own.
        _ => crate::localization::text("No sound: no audio output is open.").to_owned(),
    };
    let t = Tokens::current();
    let frame = Frame::NONE.fill(t.toolbar_bg).inner_margin(Margin::symmetric(10, 5));
    let (mut reconnect, mut choose) = (false, false);
    Panel::top(egui::Id::unique(("lost_output", window == crate::MainWindow::Mix))).frame(frame).show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            // Text on the program's own colours; the sign in front is what stands out.
            ui.label(RichText::new("⚠").color(ui.visuals().warn_fg_color));
            ui.label(RichText::new(said).color(t.text));
            // Reopening the devices would end the take, so the command that changes them refuses it too. Playback on the
            // silent clock has to be stopped first, as for the same button in the Playback Engine window.
            let free = !app.engine.transport.recording && app.timing_reconnect_allowed();
            reconnect = ui
                .add_enabled(free, Button::new(crate::localization::text("Reconnect audio device")))
                .on_disabled_hover_text(crate::localization::text("Stop playback or recording before reconnecting this output."))
                .clicked();
            choose = ui.button(crate::localization::text("Playback Engine...")).clicked();
        });
    });
    if reconnect {
        app.reconnect_audio();
    }
    if choose {
        let _ = app.run("window.playback_engine", json!({"value": true}));
        // It opens in the Edit window, which a Mix window of its own may cover.
        if window == crate::MainWindow::Mix {
            crate::mix_window::bring_forward(app, crate::MainWindow::Edit);
        }
    }
}
