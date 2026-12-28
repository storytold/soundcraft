//! View › Mix Window Views › Delay Compensation: how late each track's plug-ins make it, and how long it waits for the
//! latest one. The mixer measures both while it plays.

use super::{StripCtx, inset, section_label};
use crate::SoundApp;
use crate::localization::text;
use crate::theme::{Tokens, mono, regular};
use egui::{Align2, Color32, Rect, Sense, Ui, pos2, vec2};
use soundcraft_mix::Delay;
use soundcraft_model::{TrackId, TrackKind};

const HEIGHT: f32 = 46.0;
/// The track the others wait for.
const LATEST: Color32 = Color32::from_rgb(255, 176, 64);

/// The delays of `track` as last played.
fn of(app: &SoundApp, track: TrackId) -> Option<Delay> {
    app.meter_snapshot.tracks.get(&track).map(|m| m.delay)
}

fn shown(app: &SoundApp, samples: usize) -> String {
    if !app.ui.delays_in_ms {
        return samples.to_string();
    }
    let ms = samples as f64 * 1000.0 / app.engine.session().sample_rate.as_f64().max(1.0);
    crate::localized_format!("{ms} ms", ms = format!("{ms:.2}"))
}

/// The section, where the mixer shows it; every strip keeps its height, so that the faders stay level.
pub(super) fn section(app: &mut SoundApp, ui: &mut Ui, cx: &StripCtx<'_>, y: f32) -> f32 {
    if !cx.shows("delays") {
        return y;
    }
    let StripCtx { track, id, x0, inner_w, narrow, .. } = *cx;
    // A master fader delays the whole mix, and a VCA nothing.
    if !track.kind.is_audio_path() || track.kind == TrackKind::Master {
        return y + HEIGHT + 4.0;
    }
    let t = Tokens::current();
    let r = Rect::from_min_size(pos2(x0, y), vec2(inner_w, HEIGHT));
    inset(ui.painter(), r, t.strip_section);
    section_label(ui, r, "DELAY", narrow);
    let delay = of(app, id);
    let latest = app.meter_snapshot.tracks.values().map(|m| m.delay.plugins).max().unwrap_or(0);
    let plugins = delay.map_or_else(|| "–".to_owned(), |d| shown(app, d.plugins));
    let on = app.engine.session().edit.delay_compensation;
    let added = match delay {
        _ if !on => text("off").to_owned(),
        Some(d) => format!("+{}", shown(app, d.added)),
        None => "–".to_owned(),
    };
    let holds_up = delay.is_some_and(|d| d.plugins > 0 && d.plugins == latest);
    for (i, (name, value, color)) in
        [("dly", &plugins, if holds_up { LATEST } else { t.counter_text }), ("cmp", &added, t.counter_text)].into_iter().enumerate()
    {
        let row = Rect::from_min_size(pos2(x0 + 2.0, y + 15.0 + 15.0 * i as f32), vec2(inner_w - 4.0, 14.0));
        inset(ui.painter(), row, t.counter_bg);
        if !narrow {
            ui.painter().text(row.left_center() + vec2(3.0, 0.0), Align2::LEFT_CENTER, text(name), regular(8.5), t.text_dim);
        }
        ui.painter().text(row.right_center() - vec2(3.0, 0.0), Align2::RIGHT_CENTER, value, mono(9.5), color);
    }
    let resp = ui.interact(r, ui.scope_id().with(("delays", id.0)), Sense::click());
    let said =
        crate::localized_format!("Delay of {track}: plug-ins {plugins}, compensation {added}", track = track.name, plugins = plugins, added = added);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &said));
    crate::widgets::show_focus(ui.painter(), r, &resp);
    let hint =
        text("dly: how late the plug-ins make the track. cmp: how long it waits for the latest one, in orange. Click: samples or milliseconds");
    if resp.on_hover_text(hint).clicked() {
        app.ui.delays_in_ms = !app.ui.delays_in_ms;
    }
    y + HEIGHT + 4.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::kittest::Queryable;
    use serde_json::json;

    #[test]
    fn the_delay_compensation_view_shows_the_delays_in_samples_or_milliseconds() {
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, crate::Services::default());
        app.run("window.mix", json!({})).unwrap();
        app.run("view.mix_section", json!({"section": "delays"})).unwrap();
        let kick = app.engine.session().tracks.iter().find(|t| t.name == "Kick").unwrap().id;
        app.meter_snapshot.tracks.entry(kick).or_default().delay = Delay { plugins: 480, added: 96 };
        let mut h =
            egui_kittest::Harness::builder().with_context_setup(crate::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
                |ui, app: &mut SoundApp| {
                    let ctx = ui.ctx().clone();
                    app.logic(&ctx);
                    app.ui(ui);
                },
                app,
            );
        h.run_steps(4);
        h.get_by_label("Delay of Kick: plug-ins 480, compensation +96").click();
        h.run_steps(3);
        h.get_by_label_contains("Delay of Kick: plug-ins 10.");
    }
}
