//! Bounce Mix renders a slice per frame behind a progress window, so the app keeps drawing and the
//! bounce can be cancelled.

use crate::SoundApp;
use crate::theme::{Tokens, bold};
use serde_json::Value;

/// Starts the bounce `file.bounce_mix` runs for `params`; [`step`] renders it.
pub fn start(app: &mut SoundApp, params: &Value) {
    if app.bounce.is_some() {
        app.ui.status = crate::localization::text("A bounce is already running").into();
        return;
    }
    // Third-party plugins keep state the session can't see: store it first.
    app.capture_plugin_states();
    match soundcraft_engine::cmd::bounce_job(&app.engine, params) {
        Ok(job) => app.bounce = Some(job),
        Err(e) => app.ui.status = crate::localization::error_text(&e.to_string()),
    }
}

/// Renders the running bounce for a moment. Called from `logic`, which eframe keeps calling while
/// the window is hidden as long as a repaint is requested, so a bounce doesn't pause then.
pub fn step(app: &mut SoundApp, ctx: &egui::Context) {
    let Some(job) = &mut app.bounce else { return };
    app.ui.status = match job.step(slice()) {
        Ok(None) => {
            ctx.request_repaint();
            return;
        }
        Ok(Some(done)) => {
            let bounced = crate::localized_format!(
                "Bounced {} (peak {:.1} dBFS, {:.1} LUFS)",
                job.path().file_name().unwrap_or_default().to_string_lossy(),
                done.peak_db,
                done.lufs
            );
            let missing: Vec<(&str, &str)> = done.missing_audio.iter().map(|m| (m.audio.as_str(), m.track.as_str())).collect();
            let failed: Vec<(&str, &str)> = done.failed_plugins.iter().map(|f| (f.plugin.as_str(), f.track.as_str())).collect();
            // First, so a narrow window doesn't cut it off.
            [missing_audio(&missing), failed_plugins(&failed), Some(bounced)].into_iter().flatten().collect::<Vec<_>>().join(" ")
        }
        Err(e) => crate::localization::error_text(&e.to_string()),
    };
    app.ui.announce_status();
    app.bounce = None;
}

/// The status line about plugins (each with its track) that dropped out of a bounce or a Commit.
fn failed_plugins(failed: &[(&str, &str)]) -> Option<String> {
    match failed {
        [] => None,
        [(name, track)] => Some(crate::localized_format!(
            "{name} on {track} put out invalid audio, so the rest was rendered without it.",
            name = name,
            track = track
        )),
        many => {
            let names: Vec<String> =
                many.iter().map(|(name, track)| crate::localized_format!("{name} on {track}", name = name, track = track)).collect();
            Some(crate::localized_format!(
                "{count} plugins put out invalid audio, so the rest was rendered without them: {names}.",
                count = many.len(),
                names = names.join(", ")
            ))
        }
    }
}

/// The status line about audio (each with its track) that a bounce was rendered without.
fn missing_audio(missing: &[(&str, &str)]) -> Option<String> {
    match missing {
        [] => None,
        [(name, track)] => Some(crate::localized_format!(
            "The audio file of {name} on {track} is missing, so this was rendered without it.",
            name = name,
            track = track
        )),
        many => {
            let named = many.iter().take(soundcraft_engine::io::NAMED_MISSING_AUDIO);
            let names: Vec<String> = named.map(|(name, track)| crate::localized_format!("{name} on {track}", name = name, track = track)).collect();
            let more = many.len().saturating_sub(names.len());
            let mut names = names.join(", ");
            if more > 0 {
                names = crate::localized_format!("{names} and {count} more", names = names, count = more);
            }
            Some(crate::localized_format!(
                "{count} audio files are missing, so this was rendered without them: {names}.",
                count = many.len(),
                names = names
            ))
        }
    }
}

/// Puts what a command's `reply` says is missing from what it rendered on the status line.
pub(crate) fn explain_what_is_missing(app: &mut SoundApp, reply: &Value) {
    let listed = |list: &str, name: &str| -> Vec<(&str, &str)> {
        let all = reply[list].as_array().into_iter().flatten();
        all.filter_map(|x| Some((x[name].as_str()?, x["track"].as_str()?))).collect()
    };
    let missing = missing_audio(&listed("missing_audio", "audio"));
    let failed = failed_plugins(&listed("failed_plugins", "plugin"));
    let status: Vec<String> = [missing, failed].into_iter().flatten().collect();
    if !status.is_empty() {
        app.ui.say(status.join(" "));
    }
}

/// Refuses to replace the session while a bounce holds its own copy: two large sessions could run
/// out of memory. True when refused; the status line says why.
pub fn refuses_session_switch(app: &mut SoundApp) -> bool {
    if app.bounce.is_some() {
        app.ui.status = crate::localization::text("Finish or cancel the bounce first").into();
    }
    app.bounce.is_some()
}

/// Whether to render another block in this call: for 30 ms.
#[cfg(not(target_arch = "wasm32"))]
fn slice() -> impl FnMut() -> bool {
    let until = std::time::Instant::now() + std::time::Duration::from_millis(30);
    move || std::time::Instant::now() < until
}

/// The browser has no `Instant` (it panics there), so a call renders 32 blocks.
#[cfg(target_arch = "wasm32")]
fn slice() -> impl FnMut() -> bool {
    let mut blocks = 32;
    move || {
        blocks -= 1;
        blocks > 0
    }
}

/// Shows how far the running bounce got, with Cancel (or Esc).
pub fn show(app: &mut SoundApp, ctx: &egui::Context) {
    let Some(job) = &app.bounce else { return };
    let mut cancel = crate::framework::escape_pressed(ctx);
    egui::Modal::new(egui::Id::unique("bounce_progress")).show(ctx, |ui| {
        ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
        ui.set_width(320.0);
        let name = job.path().file_name().unwrap_or_default().to_string_lossy();
        ui.label(egui::RichText::new(crate::localized_format!("Bouncing {name}", name = name)).font(bold(13.0)));
        ui.add(egui::ProgressBar::new(job.progress()));
        ui.horizontal(|ui| {
            cancel |= ui.button(crate::localization::text("Cancel")).clicked();
            ui.label(egui::RichText::new(format!("{:.0}%", job.progress() * 100.0)).color(Tokens::current().text_dim));
        });
    });
    if cancel {
        app.bounce = None;
        app.ui.status = crate::localization::text("Bounce cancelled").into();
    }
}
