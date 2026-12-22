//! Window menu extras: the Renderer (speaker layout of the main output with live levels and the
//! object tracks' positions), Loudness (the main mix's loudness and true peak during playback),
//! UI Customization, and auto-updating the active window configuration.

use crate::SoundApp;
use crate::theme::{Tokens, bold, regular};
use egui::{Align2, Color32, Sense, Stroke, pos2, vec2};
use serde_json::{Value, json};
use soundcraft_mix::Loudness;
use soundcraft_model::{Speaker, TrackKind};

/// How often an auto-updating configuration is refreshed (seconds).
const AUTO_UPDATE_SECS: f64 = 2.0;

#[derive(Debug, Clone)]
pub struct ExtraState {
    pub show_renderer: bool,
    pub show_loudness: bool,
    pub show_ui_customization: bool,
    pub auto_update_config: bool,
    pub ui_scale: f32,
    pub tooltips: bool,
    last_auto_update: f64,
    applied: Option<(f32, bool)>,
}

impl Default for ExtraState {
    fn default() -> Self {
        Self {
            show_renderer: false,
            show_loudness: false,
            show_ui_customization: false,
            auto_update_config: false,
            ui_scale: 1.0,
            tooltips: true,
            last_auto_update: 0.0,
            applied: None,
        }
    }
}

impl ExtraState {
    /// The interface scale applied to the context last; 1 until one is applied.
    pub(crate) fn applied_scale(&self) -> f32 {
        self.applied.map_or(1.0, |(scale, _)| scale)
    }
}

/// UI commands handled here (`window.renderer`, `window.loudness`, `meters.loudness`,
/// `meters.loudness_reset`, `window.ui_customization`, `window.config_auto_update`).
pub fn run(app: &mut SoundApp, id: &str, p: &Value) -> Option<Value> {
    let flag = |v: &mut bool| {
        *v = p.get("value").and_then(Value::as_bool).unwrap_or(!*v);
        json!({"value": *v})
    };
    Some(match id {
        "window.renderer" => flag(&mut app.extra.show_renderer),
        "window.loudness" => flag(&mut app.extra.show_loudness),
        "meters.loudness" => loudness_json(app.player.as_ref().map(soundcraft_playback::Player::loudness)),
        "meters.loudness_reset" => {
            reset_loudness(app);
            loudness_json(app.player.is_some().then(Loudness::default))
        }
        "window.ui_customization" => flag(&mut app.extra.show_ui_customization),
        "window.config_auto_update" => flag(&mut app.extra.auto_update_config),
        _ => return None,
    })
}

pub fn show(app: &mut SoundApp, ctx: &egui::Context) {
    auto_update(app, ctx);
    renderer(app, ctx);
    loudness(app, ctx);
    ui_customization(app, ctx);
    apply_customization(app, ctx);
}

fn apply_customization(app: &mut SoundApp, ctx: &egui::Context) {
    let reduce = match app.ui.reduce_visual_effects {
        crate::preferences::ReduceVisualEffects::Never => false,
        crate::preferences::ReduceVisualEffects::Playback => app.is_playing(),
        crate::preferences::ReduceVisualEffects::Always => true,
    };
    let want = (app.extra.ui_scale.clamp(0.75, 1.5), reduce);
    // Rescaling mid-drag would move the Interface scale slider out from under the pointer.
    if app.extra.applied == Some(want) || ctx.input(|i| i.pointer.any_down()) {
        return;
    }
    // Only touch the zoom once the user has changed it, so platform scaling stays untouched.
    if app.extra.applied.is_some() || (want.0 - 1.0).abs() > f32::EPSILON {
        ctx.set_zoom_factor(want.0);
    }
    ctx.global_style_mut(|s| s.animation_time = if want.1 { 0.0 } else { 1.0 / 12.0 });
    app.extra.applied = Some(want);
}

fn auto_update(app: &mut SoundApp, ctx: &egui::Context) {
    if !app.extra.auto_update_config || app.ui.configurations.is_empty() {
        return;
    }
    let now = ctx.input(|i| i.time);
    if now - app.extra.last_auto_update >= AUTO_UPDATE_SECS {
        app.extra.last_auto_update = now;
        let _ = crate::menus::run_ui_command(app, "window.config_update", &json!({}));
    }
}

fn renderer(app: &mut SoundApp, ctx: &egui::Context) {
    let mut open = app.extra.show_renderer;
    if !open {
        return;
    }
    let t = Tokens::current();
    let fmt = app.engine.session().main_format();
    let peaks: Vec<f32> = if app.player.is_some() { app.meter_snapshot.main.peaks.clone() } else { Vec::new() };
    let objects: Vec<(String, f32, f32, f32)> = app
        .engine
        .session()
        .tracks
        .iter()
        .filter(|tr| tr.kind != TrackKind::Master && app.engine.session().edit.flag(&format!("object.{}", tr.id.0)))
        .map(|tr| {
            let sp = tr.mixer.surround.unwrap_or_default();
            (tr.name.clone(), sp.x, sp.y, sp.z)
        })
        .collect();
    egui::Window::new(egui::RichText::new(crate::localization::text("Renderer")).font(bold(13.0)))
        .id(egui::Id::unique("Renderer"))
        .open(&mut open)
        .default_size(vec2(380.0, 440.0))
        .resizable(true)
        .show(ctx, |ui| {
            ui.label(egui::RichText::new(crate::localized_format!("Main output: {}", fmt.label())).font(regular(11.0)).color(t.text));
            let side = ui.available_width().min(360.0);
            let (r, _) = ui.allocate_exact_size(vec2(side, side), Sense::hover());
            let p = ui.painter_at(r);
            p.rect_filled(r, 6.0, Color32::from_rgb(16, 19, 23));
            let c = r.center();
            let rad = side * 0.40;
            p.circle_stroke(c, rad, Stroke::new(1.0, Color32::from_rgb(60, 68, 78)));
            p.circle_stroke(c, rad * 0.55, Stroke::new(1.0, Color32::from_rgb(44, 50, 58)));
            p.text(pos2(c.x, r.min.y + 8.0), Align2::CENTER_TOP, crate::localization::text("front"), regular(9.0), t.text_dim);
            for (i, sp) in fmt.speakers().iter().enumerate() {
                let level = peaks.get(i).copied().unwrap_or(0.0).clamp(0.0, 1.0);
                let ring = if sp.is_height() { rad * 0.55 } else { rad };
                let a = sp.azimuth().to_radians();
                let pos = if *sp == Speaker::Lfe { pos2(c.x, c.y + rad * 0.2) } else { pos2(c.x + ring * a.sin(), c.y - ring * a.cos()) };
                let glow = Color32::from_rgb(40 + (level * 60.0) as u8, 90 + (level * 140.0) as u8, 70 + (level * 40.0) as u8);
                p.circle_filled(pos, 9.0 + level * 6.0, glow);
                p.circle_stroke(pos, 9.0, Stroke::new(1.0, Color32::from_rgb(150, 160, 170)));
                p.text(pos, Align2::CENTER_CENTER, format!("{sp:?}"), bold(8.0), Color32::WHITE);
            }
            for (name, x, y, z) in &objects {
                let pos = pos2(c.x + x.clamp(-1.0, 1.0) * rad, c.y - y.clamp(-1.0, 1.0) * rad);
                p.circle_filled(pos, 5.0 + z.clamp(0.0, 1.0) * 3.0, Color32::from_rgb(240, 180, 60));
                p.text(pos2(pos.x + 8.0, pos.y), Align2::LEFT_CENTER, name, regular(9.0), Color32::from_rgb(240, 200, 120));
            }
            ui.add_space(4.0);
            if objects.is_empty() {
                ui.label(
                    egui::RichText::new(crate::localization::text("No object tracks. Object routing isn't available yet.")).small().color(t.text_dim),
                );
            } else {
                ui.label(egui::RichText::new(crate::localized_format!("{} object track(s)", objects.len())).small().color(t.text_dim));
            }
        });
    app.extra.show_renderer = open;
}

/// A measured level, or `None` while there is nothing to report: the meter reads its floor
/// (`MIN_DB`) until it has measured something.
fn measured(db: f32) -> Option<f32> {
    (db.is_finite() && db > soundcraft_dsp::MIN_DB).then_some(db)
}

/// What `meters.loudness` answers: each value in LUFS (the true peak in dBTP), `null` until it
/// has been measured, and `measured_secs`, how much programme they cover (the seconds played since
/// the last reset). `available` is false when there is no audio engine to measure with.
fn loudness_json(l: Option<Loudness>) -> Value {
    let v = l.unwrap_or_default();
    json!({
        "available": l.is_some(),
        "momentary_lufs": measured(v.momentary_lufs),
        "short_term_lufs": measured(v.short_term_lufs),
        "integrated_lufs": measured(v.integrated_lufs),
        "max_momentary_lufs": measured(v.max_momentary_lufs),
        "true_peak_db": measured(v.true_peak_db),
        "measured_secs": v.measured_secs,
    })
}

/// What a screen reader is told for one reading: the visible label, then the value, or that
/// nothing has been measured (the dash shown says nothing when read aloud).
fn reading_name(label: &str, db: f32, unit: &str) -> String {
    let label = crate::localization::text(label);
    match measured(db) {
        Some(v) => format!("{label}: {v:.1} {unit}"),
        None => format!("{label}: {}", crate::localization::text("not measured")),
    }
}

/// Start the loudness measurement of the main mix again from nothing.
fn reset_loudness(app: &mut SoundApp) {
    if let Some(p) = &app.player {
        p.reset_loudness();
    }
    // Shown at once: the audio thread answers with its next callback.
    app.meter_snapshot.loudness = Loudness::default();
}

/// The quietest level the Loudness window's bars show; full scale is 0.
const LOUDNESS_BAR_FLOOR_DB: f32 = -60.0;

/// Loudness window: momentary, short-term and integrated loudness, the highest momentary
/// loudness and the true peak of the main mix, each as a number and a bar, measured during
/// playback after the master fader and without the metronome, like a bounce of the same range.
/// Reset starts the integrated loudness, the highest momentary loudness and the true peak again.
/// The Window menu follows a fixed catalog, so the window opens from Search (`window.loudness`).
fn loudness(app: &mut SoundApp, ctx: &egui::Context) {
    let mut open = app.extra.show_loudness;
    if !open {
        return;
    }
    let t = Tokens::current();
    let l = if app.player.is_some() { app.meter_snapshot.loudness } else { Loudness::default() };
    let mut reset = false;
    egui::Window::new(egui::RichText::new(crate::localization::text("Loudness")).font(bold(13.0)))
        .id(egui::Id::unique("Loudness"))
        .open(&mut open)
        .default_size(vec2(300.0, 150.0))
        .resizable(false)
        .show(ctx, |ui| {
            let value = |db: f32, unit: &str| measured(db).map_or_else(|| format!("– {unit}"), |v| format!("{v:.1} {unit}"));
            egui::Grid::new("loudness_values").num_columns(3).spacing(vec2(12.0, 4.0)).show(ui, |ui| {
                for (label, db, unit) in [
                    ("Momentary", l.momentary_lufs, "LUFS"),
                    ("Short-term", l.short_term_lufs, "LUFS"),
                    ("Integrated", l.integrated_lufs, "LUFS"),
                    ("Max momentary", l.max_momentary_lufs, "LUFS"),
                    ("True peak", l.true_peak_db, "dBTP"),
                ] {
                    ui.label(egui::RichText::new(crate::localization::text(label)).font(regular(11.0)).color(t.text_dim));
                    // The number beside it says the same to a screen reader: the bar is decoration.
                    let (bar, _) = ui.allocate_exact_size(vec2(96.0, 8.0), Sense::hover());
                    ui.painter().rect_filled(bar, 2.0, t.counter_bg);
                    let filled = measured(db).map_or(0.0, |v| ((v - LOUDNESS_BAR_FLOOR_DB) / -LOUDNESS_BAR_FLOOR_DB).clamp(0.0, 1.0));
                    if filled > 0.0 {
                        let mut lit = bar;
                        lit.set_width(bar.width() * filled);
                        ui.painter().rect_filled(lit, 2.0, t.accent);
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let shown = ui.label(egui::RichText::new(value(db, unit)).font(bold(12.0)).color(t.text));
                        // One name for the reading: its label, then the value ("Momentary: -23.0 LUFS").
                        shown.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, reading_name(label, db, unit)));
                    });
                    ui.end_row();
                }
            });
            ui.add_space(4.0);
            reset = ui.button(crate::localization::text("Reset")).clicked();
        });
    if reset {
        // Through the registered command, like any other caller.
        let _ = app.run("meters.loudness_reset", json!({}));
    }
    app.extra.show_loudness = open;
}

/// Appearance window: interface scale, reduce visual effects, theme, language, auto-update configuration and Reset.
fn ui_customization(app: &mut SoundApp, ctx: &egui::Context) {
    let mut open = app.extra.show_ui_customization;
    if !open {
        return;
    }
    let language = app.effective_language();
    egui::Window::new(egui::RichText::new(crate::localization::text("Appearance")).font(bold(13.0)))
        .id(egui::Id::unique("Appearance"))
        .open(&mut open)
        .default_size(vec2(320.0, 210.0))
        .resizable(false)
        .show(ctx, |ui| {
            // Each control carries its own visible label, which is also its accessible name. A
            // label in a neighbouring grid cell is only painted text: a screen reader (and the
            // kittest accessibility check) would see an unnamed slider, checkbox or combo box.
            ui.add(
                egui::Slider::new(&mut app.extra.ui_scale, 0.75..=1.5)
                    .step_by(0.05)
                    .custom_formatter(|v, _| format!("{:.0} %", v * 100.0))
                    .text(crate::localization::text("Interface scale")),
            );
            let mut chosen_effects = None;
            egui::ComboBox::from_label(crate::localization::text("Reduce visual effects"))
                .selected_text(crate::localization::text(app.ui.reduce_visual_effects.label()))
                .show_ui(ui, |ui| {
                    for mode in crate::preferences::ReduceVisualEffects::ALL {
                        if ui.selectable_label(app.ui.reduce_visual_effects == mode, crate::localization::text(mode.label())).clicked() {
                            chosen_effects = Some(mode);
                        }
                    }
                });
            if let Some(mode) = chosen_effects {
                let _ = app.run("ui.reduce_visual_effects", json!({"mode": mode.id()}));
            }
            let mut selected_language = None;
            egui::ComboBox::from_label(crate::localization::text("Language"))
                .selected_text(crate::localization::text(language.native_name()))
                .show_ui(ui, |ui| {
                    for choice in crate::localization::Language::supported_for(app.system_fonts()) {
                        if ui.selectable_label(language == choice, crate::localization::text(choice.native_name())).clicked() {
                            selected_language = Some(choice);
                        }
                    }
                });
            if let Some(choice) = selected_language {
                let _ = app.run("ui.language", json!({"language": choice.id()}));
            }
            if language != app.ui.language {
                let t = Tokens::current();
                ui.label(
                    egui::RichText::new("Saved Hebrew preference is unavailable without a Hebrew system font; showing English.")
                        .small()
                        .color(t.text_dim),
                );
            }
            let mut chosen = None;
            egui::ComboBox::from_label(crate::localization::text("Theme")).selected_text(crate::localization::text(app.ui.theme.label())).show_ui(
                ui,
                |ui| {
                    for mode in crate::theme::ThemeMode::ALL {
                        if ui.selectable_label(app.ui.theme == mode, crate::localization::text(mode.label())).clicked() {
                            chosen = Some(mode);
                        }
                    }
                },
            );
            if let Some(mode) = chosen {
                let _ = app.run("ui.theme", json!({"mode": mode.id()}));
            }
            crate::widgets::checkbox(ui, &mut app.extra.auto_update_config, crate::localization::text("Auto-update configuration"));
            ui.add_space(4.0);
            if ui.button(crate::localization::text("Reset")).clicked() {
                app.extra.ui_scale = 1.0;
                let _ = app.run("ui.reduce_visual_effects", json!({"mode": "never"}));
                let _ = app.run("ui.theme", json!({"mode": crate::theme::ThemeMode::default().id()}));
            }
        });
    app.extra.show_ui_customization = open;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loudness_answers_measured_values_and_null_for_the_rest() {
        let l = Loudness {
            momentary_lufs: -23.5,
            short_term_lufs: -24.0,
            integrated_lufs: -22.25,
            max_momentary_lufs: -18.0,
            measured_secs: 12.5,
            ..Loudness::default()
        };
        assert_eq!(
            loudness_json(Some(l)),
            json!({"available": true, "momentary_lufs": -23.5, "short_term_lufs": -24.0, "integrated_lufs": -22.25, "max_momentary_lufs": -18.0, "true_peak_db": null, "measured_secs": 12.5})
        );
        assert_eq!(loudness_json(None)["available"], json!(false));
    }

    #[test]
    fn a_reading_is_named_by_its_label_and_value() {
        assert_eq!(reading_name("Integrated", -22.25, "LUFS"), "Integrated: -22.2 LUFS");
        assert_eq!(reading_name("True peak", soundcraft_dsp::MIN_DB, "dBTP"), "True peak: not measured");
    }

    #[test]
    fn a_very_quiet_peak_above_the_meter_floor_is_still_a_reading() {
        assert_eq!(measured(-126.0), Some(-126.0));
        assert_eq!(measured(soundcraft_dsp::MIN_DB), None);
        assert_eq!(reading_name("True peak", -126.0, "dBTP"), "True peak: -126.0 dBTP");
    }
}
