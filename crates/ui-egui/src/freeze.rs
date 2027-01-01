//! Track > Freeze renders a slice per frame behind a progress window, as Bounce Mix does. The tracks
//! change only when all of them are rendered, in one undo step, so Cancel leaves them as they were.

use crate::SoundApp;
use crate::controls::EditorUi as _;
use crate::theme::{Tokens, bold};
use serde_json::{Value, json};

const FREEZE: &str = "track.freeze";

/// Freezes or unfreezes what `track.freeze` would for `params` (`tracks`, or the selected ones).
/// Unfreezing is done at once; a render is started here and done by [`step`].
pub(crate) fn start(app: &mut SoundApp, params: Value) {
    if crate::bounce::refuses_session_switch(app) {
        return;
    }
    // What was asked for goes by what the snowflake shows now, not after the states are read.
    let params = soundcraft_engine::freeze::with_value(&app.engine, params);
    // Third-party plugins keep state the session can't see: store it first, for the render.
    if let Err(e) = app.capture_plugin_states_to_freeze(&params) {
        app.ui.say(e);
        return;
    }
    match soundcraft_engine::freeze::FreezeJob::new(&app.engine, &params) {
        Ok(Some(job)) => {
            app.freeze = Some((job, params));
            app.freeze_unasked = app.unasked_settings_status();
        }
        Ok(None) => {
            let _ = app.run(FREEZE, params);
        }
        Err(e) => app.ui.say(crate::localization::error_text(&e.to_string())),
    }
}

/// Says which tracks were unfrozen and why: one sentence for each plugin that may have changed, and
/// one for the edits.
fn unfrozen_text(unfrozen: &[soundcraft_engine::Unfrozen]) -> String {
    let mut plugins: Vec<Option<&str>> = Vec::new();
    for u in unfrozen {
        if !plugins.contains(&u.plugin.as_deref()) {
            plugins.push(u.plugin.as_deref());
        }
    }
    let sentence = |plugin: Option<&str>| {
        let tracks: Vec<&str> = unfrozen.iter().filter(|u| u.plugin.as_deref() == plugin).map(|u| u.track.as_str()).collect();
        let tracks = tracks.join(", ");
        match plugin {
            Some(plugin) => {
                crate::localized_format!("Unfrozen, because {} may have changed in its own window or while you played it: {}", plugin, tracks)
            }
            None => crate::localized_format!("Unfrozen, because what they play changed: {}", tracks),
        }
    };
    plugins.into_iter().map(sentence).collect::<Vec<_>>().join(". ")
}

/// Renders the running freeze for a moment, from `logic` like [`crate::bounce::step`].
pub(crate) fn step(app: &mut SoundApp, ctx: &egui::Context) {
    let unfrozen = app.engine.take_unfrozen();
    if !unfrozen.is_empty() {
        app.ui.say(unfrozen_text(&unfrozen));
    }
    let Some((job, params)) = &mut app.freeze else { return };
    let rendered = match job.step(crate::bounce::slice()) {
        Ok(None) => {
            ctx.request_repaint();
            return;
        }
        Ok(Some(rendered)) => rendered,
        Err(e) => {
            app.freeze = None;
            app.ui.say(crate::localization::error_text(&e.to_string()));
            return;
        }
    };
    // What to do was decided when the render began.
    let mut params = params.clone();
    if let Some(p) = params.as_object_mut() {
        p.insert("tracks".into(), json!(rendered.asked()));
        p.insert("value".into(), json!(true));
    }
    app.engine.offer_freeze(rendered);
    // The plugins' states are not read again for it, so they are the ones rendered.
    app.freeze_storing = true;
    let done = app.run(FREEZE, params);
    app.freeze_storing = false;
    app.freeze = None;
    if let Ok(r) = done {
        let tracks = r["tracks"].as_array().map_or(0, Vec::len);
        let said = crate::localized_format!("Frozen tracks: {}", tracks);
        app.ui.say(app.freeze_unasked.take().map_or(said.clone(), |old| format!("{said} {old}")));
    }
}

/// Shows how far the running freeze got, with Cancel (or Esc).
pub(crate) fn show(app: &mut SoundApp, ctx: &egui::Context) {
    let Some((job, _)) = &app.freeze else { return };
    let mut cancel = crate::framework::escape_pressed(ctx);
    egui::Modal::new(egui::Id::unique("freeze_progress")).show(ctx, |ui| {
        ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
        ui.set_width(320.0);
        let title = ui.caption(egui::RichText::new(crate::localized_format!("Freezing {name}", name = job.track_name())).font(bold(13.0)));
        ui.progress(job.progress()).labelled_by(title.id);
        ui.horizontal(|ui| {
            cancel |= ui.action(crate::localization::text("Cancel")).clicked();
            ui.caption(egui::RichText::new(format!("{:.0}%", job.progress() * 100.0)).color(Tokens::current().text_dim));
        });
    });
    if cancel {
        app.freeze = None;
        app.ui.say(crate::localization::text("Freeze cancelled").to_string());
    }
}
