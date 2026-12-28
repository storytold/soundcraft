//! The notice across the top of the Edit and the Mix window while the audio output is lost. The status line says it
//! once, until the next message; this stays until an output runs again.

use egui::{Button, Frame, Margin, Panel, RichText, Ui};
use serde_json::json;

use crate::SoundApp;
use crate::theme::Tokens;

/// Shows the notice in the window being drawn, `window` telling the two apart, when there is something to say.
pub(crate) fn show(app: &mut SoundApp, ui: &mut Ui, window: crate::MainWindow) {
    let Some(player) = app.player() else { return };
    let lost = player.lost();
    if lost {
        app.lost_output = true;
    } else if !player.silent {
        app.lost_output = false;
    }
    if !app.lost_output {
        return;
    }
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
            // Reopening the devices would end the take, so the command that changes them refuses it too.
            let free = !app.engine.transport.recording;
            reconnect = ui.add_enabled(free, Button::new(crate::localization::text("Reconnect audio device"))).clicked();
            choose = ui.button(crate::localization::text("Playback Engine...")).clicked();
        });
    });
    if reconnect {
        app.reconnect_audio();
    }
    if choose {
        let _ = app.run("window.playback_engine", json!({"value": true}));
    }
}
