//! The Convolution Reverb in its plugin window: which impulse response it plays, and the buttons
//! that load one from an audio file and take it away. Both go through `mix.impulse_load` and
//! `mix.impulse_clear`, so they undo and script like any edit.

use crate::SoundApp;
use crate::theme::{Tokens, mono};
use egui::Ui;
use serde_json::json;
use soundcraft_model::{Insert, TrackId};

/// The built-in Convolution Reverb's plugin id.
pub const REVERB: &str = "convolution_reverb";

/// What the window says about the response in `ins`: its name, length, width and rate, that its
/// audio is missing, or that there is none.
pub fn response_line(app: &SoundApp, ins: &Insert) -> String {
    let s = app.engine.session();
    let source = ins.sample.and_then(|id| s.source(id));
    let audio = ins.sample.and_then(|id| s.pool.get(id));
    match (source, audio) {
        (Some(src), Some(a)) => {
            let rate = a.buffer.sample_rate.max(1);
            let secs = a.frames() as f64 / f64::from(rate);
            let width = match a.buffer.num_channels() {
                1 => "mono".to_string(),
                2 => "stereo".to_string(),
                n => format!("{n} ch"),
            };
            format!("{} · {secs:.2} s · {width} · {:.1} kHz", src.name, f64::from(rate) / 1000.0)
        }
        (Some(src), None) => format!("{}: missing", src.name),
        _ => crate::localization::text("No impulse response: the track passes unchanged").to_string(),
    }
}

/// The response line and its buttons, shown above the reverb's parameters.
pub fn impulse_strip(app: &mut SoundApp, ui: &mut Ui, tid: TrackId, slot: usize, ins: &Insert) {
    ui.horizontal(|ui| {
        let can_pick = app.services.pick_open.is_some();
        let load = ui.add_enabled(can_pick, egui::Button::new(crate::localization::text("Load Impulse Response…")));
        let load = if can_pick {
            load
        } else {
            load.on_disabled_hover_text(crate::localization::text("No file chooser here: load a response with the mix.impulse_load command"))
        };
        if load.clicked()
            && let Some(pick) = &app.services.pick_open
            && let Some(path) = pick("mix.impulse_load", craft_audio::DECODE_EXTENSIONS)
        {
            match crate::dialogs::unicode(&path) {
                Ok(path) => {
                    let _ = app.run("mix.impulse_load", json!({"track": tid.0, "slot": slot, "path": path}));
                }
                Err(e) => app.ui.status = crate::localization::error_text(&e.to_string()),
            }
        }
        if ins.sample.is_some() && ui.button(crate::localization::text("Clear Impulse Response")).clicked() {
            let _ = app.run("mix.impulse_clear", json!({"track": tid.0, "slot": slot}));
        }
    });
    let line = response_line(app, ins);
    let said = ui.label(egui::RichText::new(line).font(mono(11.0)).color(Tokens::current().text_dim));
    // A screen reader hears the new response when one is loaded or cleared.
    ui.ctx().accesskit_node_builder(said.id, |node| node.set_live(egui::accesskit::Live::Polite));
}
