//! The Convolution Reverb in its plugin window: the row that says which impulse response it plays, with the
//! buttons that load one from an audio file and take it away. An audio file dropped on the window loads too, and Previous and Next go through a
//! folder of responses. All of it goes through `mix.impulse_load`, `mix.impulse_step` and
//! `mix.impulse_clear`, so it undoes and scripts like any edit.

use crate::SoundApp;
use crate::theme::{Tokens, bold, regular};
use egui::{Align2, Rect, Sense, Stroke, StrokeKind, Ui, vec2};
use serde_json::json;
use soundcraft_model::{Insert, TrackId};
use std::path::Path;

/// The built-in Convolution Reverb's plugin id.
pub const REVERB: &str = "ir_reverb";

/// What the window says about the response in `ins` on track `tid`: its name, length, width and
/// rate, that its audio is missing, or that there is none.
pub fn response_line(app: &SoundApp, tid: TrackId, ins: &Insert) -> String {
    let s = app.engine.session();
    let main = soundcraft_mix::main_channels(s);
    let stereo_track = s.track(tid).is_some_and(|t| soundcraft_mix::strip_processing_format(t, main).channels() == 2);
    let source = ins.sample.and_then(|id| s.source(id));
    let audio = ins.sample.and_then(|id| s.pool.get(id));
    match (source, audio) {
        (Some(src), Some(a)) => {
            let rate = a.buffer.sample_rate.max(1);
            let secs = a.frames() as f64 / f64::from(rate);
            let width = match a.buffer.num_channels() {
                1 => "mono".to_string(),
                2 => "stereo".to_string(),
                4 if stereo_track => crate::localization::text("true stereo (LL, LR, RL, RR)").to_string(),
                4 => crate::localization::text("true stereo, which only a stereo track plays in full").to_string(),
                n => format!("{n} ch"),
            };
            format!("{} · {secs:.2} s · {width} · {:.1} kHz", src.name, f64::from(rate) / 1000.0)
        }
        (Some(src), None) => format!("{}: missing", src.name),
        _ => crate::localization::text("No impulse response: the track passes unchanged").to_string(),
    }
}

/// The height of the row and of what stands in it.
const ROW: f32 = 22.0;

/// A button that shows `shown` and is called `name`.
fn button(ui: &mut Ui, enabled: bool, shown: &str, name: &'static str) -> egui::Response {
    let resp = ui.add_enabled(enabled, egui::Button::new(crate::localization::text(shown)));
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, crate::localization::text(name)));
    resp
}

/// The response's row above the display: the buttons that step through a folder of responses, what is loaded, the
/// buttons that load and clear, how long it rings, and the Advanced switch.
pub fn impulse_strip(app: &mut SoundApp, ui: &mut Ui, tid: TrackId, slot: usize, ins: &Insert) {
    ui.horizontal(|ui| {
        // As the row above it.
        let font = if app.ui.plugin_skins.of(REVERB) == crate::skin::Look::Flat { bold(12.5) } else { regular(11.5) };
        ui.style_mut().text_styles.insert(egui::TextStyle::Body, font);
        // Without a folder chooser (the browser, which has no folders to read) a folder may still have been set.
        let chosen = !app.ui.impulse_folder.is_empty();
        for (label, by, way) in [("Previous Response", -1, -1.0), ("Next Response", 1, 1.0)] {
            let step_button = ui.add_enabled(chosen, egui::Button::new("").min_size(vec2(24.0, ROW)));
            step_button.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, chosen, crate::localization::text(label)));
            let t = Tokens::current();
            let ink = if chosen { t.text } else { t.text.gamma_multiply(0.4) };
            let c = step_button.rect.center();
            let arrow = vec![c + vec2(-2.0 * way, -4.0), c + vec2(2.0 * way, 0.0), c + vec2(-2.0 * way, 4.0)];
            ui.painter().add(egui::Shape::line(arrow, Stroke::new(1.6, ink)));
            let step_button = step_button.on_hover_text(crate::localization::text(label));
            if step_button.on_disabled_hover_text(crate::localization::text("Choose a folder of impulse responses first")).clicked() {
                step(app, tid, slot, by);
            }
        }
        // What the buttons further on change shows in the next pass.
        let (field, _) = ui.allocate_exact_size(vec2(290.0, ROW), Sense::hover());
        let can_pick = app.services.pick_open.is_some();
        // Like Bypass, leave Space for the transport before the focused button can act.
        let load = button(ui, can_pick, "Load", "Load Impulse Response…");
        let load = if can_pick {
            load.on_hover_text(crate::localization::text("Load Impulse Response…"))
        } else {
            load.on_disabled_hover_text(crate::localization::text("No file chooser here: load a response with the mix.impulse_load command"))
        };
        let key = egui::Id::unique(("mix.impulse_load", tid.0, slot));
        if crate::panels::plugin_native::file_dialog_due(app, ui.ctx(), key, load.clicked())
            && let Some(pick) = &app.services.pick_open
            && let Some(path) = pick("mix.impulse_load", craft_audio::DECODE_EXTENSIONS)
        {
            match crate::dialogs::unicode(&path) {
                Ok(path) => {
                    let _ = app.run("mix.impulse_load", json!({"track": tid.0, "slot": slot, "path": path}));
                }
                Err(e) => app.ui.say(crate::localization::error_text(&e.to_string())),
            }
        }
        if app.services.pick_folder.is_some() {
            let folder = button(ui, true, "Folder", "Response Folder…");
            let hint = if chosen { app.ui.impulse_folder.clone() } else { crate::localization::text("Response Folder…").to_owned() };
            let key = egui::Id::unique(("impulse_folder", tid.0, slot));
            if crate::panels::plugin_native::file_dialog_due(app, ui.ctx(), key, folder.on_hover_text(hint).clicked())
                && let Some(pick) = &app.services.pick_folder
                && let Some(folder) = pick(Path::new(&app.ui.impulse_folder))
            {
                match crate::dialogs::unicode(&folder) {
                    Ok(folder) => app.ui.impulse_folder = folder.to_string(),
                    Err(e) => app.ui.status = crate::localization::error_text(&e.to_string()),
                }
            }
        }
        if ins.sample.is_some() && button(ui, true, "Clear", "Clear Impulse Response").clicked() {
            let _ = app.run("mix.impulse_clear", json!({"track": tid.0, "slot": slot}));
        }
        // The buttons may have changed what the slot plays: from here on it is about what it plays now.
        let now = app.engine.session().track(tid).and_then(|t| t.mixer.inserts.get(slot)?.clone());
        let ins = now.as_ref().unwrap_or(ins);
        response_field(app, ui, field, tid, ins);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            advanced(app, ui);
            if let Some(info) = soundcraft_dsp::plugin_info(REVERB)
                && let Some(line) = super::convolution_panel::ring_line(&super::convolution_display::heard(app, ui, info, ins))
            {
                ui.add_space(12.0);
                ui.add(egui::Label::new(egui::RichText::new(line).font(regular(11.5)).color(Tokens::current().text)).truncate());
            }
        });
    });
}

/// What the reverb plays, in the box `field`: its name, and which of the folder it is.
fn response_field(app: &SoundApp, ui: &mut Ui, field: Rect, tid: TrackId, ins: &Insert) {
    let t = Tokens::current();
    let mut line = response_line(app, tid, ins);
    let place = ins.sample.and_then(|id| app.engine.impulse_place(id, Path::new(&app.ui.impulse_folder)));
    if let Some((place, of)) = place {
        line.push_str(&crate::localized_format!(" · {place} of {of}", place = place, of = of));
    }
    let p = ui.painter_at(field);
    p.rect(field, 3.0, t.slot_bg, Stroke::new(1.0, t.button_border), StrokeKind::Inside);
    let mut room = field.shrink2(vec2(10.0, 0.0));
    if let Some((place, of)) = place {
        let words = crate::localized_format!("{place} of {of}", place = place, of = of);
        let drawn = p.text(room.right_center(), Align2::RIGHT_CENTER, words, regular(11.5), t.text);
        room.max.x = drawn.left() - 10.0;
    }
    let loaded = ins.sample.filter(|id| app.engine.session().pool.get(*id).is_some()).and_then(|id| app.engine.session().source(id));
    let (words, font) = loaded.map_or_else(|| (line.clone(), regular(11.5)), |s| (s.name.clone(), bold(11.5)));
    let mut inside = ui.new_child(egui::UiBuilder::new().max_rect(room).layout(egui::Layout::left_to_right(egui::Align::Center)));
    // Its words can be selected and copied.
    let said = inside.add(crate::controls::report_text(egui::RichText::new(words).font(font).color(t.text)).truncate());
    said.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &line));
    // A screen reader hears the new response when one is loaded or cleared.
    ui.ctx().accesskit_node_builder(said.id, |node| node.set_live(egui::accesskit::Live::Polite));
    said.on_hover_text(line);
}

/// The switch between the response's picture and the graph that adjusts it.
fn advanced(app: &mut SoundApp, ui: &mut Ui) {
    let t = Tokens::current();
    let on = app.ui.reverb_advanced;
    let words = ui.painter().layout_no_wrap(crate::localization::text("Advanced").to_owned(), regular(11.5), t.text);
    let (rect, resp) = ui.allocate_exact_size(vec2(words.size().x + 44.0, ROW), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, on, crate::localization::text("Advanced")));
    let p = ui.painter();
    p.galley(Align2::LEFT_CENTER.anchor_size(rect.left_center(), words.size()).min, words, t.text);
    let track = Rect::from_min_size(rect.right_center() - vec2(36.0, 9.0), vec2(34.0, 18.0));
    let fill = if on { t.eq_bands[2] } else { t.slot_bg };
    p.rect(track, 9.0, fill, Stroke::new(1.0, if on { fill } else { t.text_dim }), StrokeKind::Inside);
    let knob = track.center() + vec2(if on { 8.0 } else { -8.0 }, 0.0);
    p.circle_filled(knob, 6.0, if on { t.text_on(fill) } else { t.text });
    if resp.has_focus() {
        crate::widgets::focus_ring(p, rect.expand2(vec2(3.0, 0.0)));
    }
    if resp.clicked() {
        let _ = app.run("ui.reverb_advanced", json!({"value": !on}));
    }
    resp.on_hover_text(crate::localization::text("Show how long each band rings, to adjust it"));
}

/// Loads the next (`by` 1) or the previous (-1) response of the folder. The status line says when
/// there is none, and which files were passed over.
fn step(app: &mut SoundApp, tid: TrackId, slot: usize, by: i64) {
    let params = json!({"track": tid.0, "slot": slot, "folder": app.ui.impulse_folder, "by": by});
    let Ok(done) = app.run("mix.impulse_step", params) else { return };
    if let Some([first, more @ ..]) = done["skipped"].as_array().map(Vec::as_slice) {
        let first = crate::localization::error_text(first.as_str().unwrap_or_default());
        app.ui.say(match more.len() {
            0 => crate::localized_format!("Skipped {file}", file = first),
            n => crate::localized_format!("Skipped {file}, and {n} more", file = first, n = n),
        });
    } else if done["source"].is_null() {
        let end = if by > 0 { "This is the last impulse response in the folder" } else { "This is the first impulse response in the folder" };
        app.ui.say(crate::localization::text(end).to_string());
    }
}

/// The share of the response that the Length parameter of `ins` lets through, 0 to 1.
pub fn heard_share(ins: &Insert) -> f32 {
    let default = soundcraft_dsp::plugin_info(REVERB).and_then(|i| i.param("length")).map_or(100.0, |p| p.default);
    (ins.params.get("length").copied().unwrap_or(default) / 100.0).clamp(0.0, 1.0)
}

/// Remembers `r` as a place where a dropped audio file becomes the response of the Convolution Reverb in
/// `slot` of track `t`, and outlines it while files are dragged over it.
pub fn drop_target(app: &mut SoundApp, ctx: &egui::Context, layer: egui::LayerId, r: Rect, t: TrackId, slot: usize) {
    app.impulse_drop_targets.push((r, t, slot));
    app.impulse_drop_fronts.push(crate::sampler_window::front(ctx, layer));
    let over = ctx.input(|i| !i.raw.hovered_files.is_empty() && i.pointer.latest_pos().is_some_and(|p| r.contains(p)));
    if over {
        ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::unique(("impulse_drop", t.0, slot)))).rect_stroke(
            r,
            2.0,
            Stroke::new(2.0, Tokens::current().accent),
            StrokeKind::Inside,
        );
    }
}

impl SoundApp {
    /// The Convolution Reverb a drop at `pos` loads into: the window under the pointer. Without a position
    /// (some platforms report none during a drag), a single open Convolution Reverb window takes it.
    /// With it, how far to the front its window is drawn (0 without a position): of windows
    /// that overlap under the pointer, the one in front is taken.
    pub(crate) fn drop_reverb_in_front(&self, pos: Option<egui::Pos2>) -> Option<(TrackId, usize, usize)> {
        if let Some(p) = pos {
            let under = self.impulse_drop_targets.iter().zip(&self.impulse_drop_fronts).filter(|((r, ..), _)| r.contains(p));
            return under.max_by_key(|(_, front)| **front).map(|((_, t, slot), front)| (*t, *slot, *front));
        }
        let mut open = self.impulse_drop_targets.iter();
        match (open.next(), open.next()) {
            (Some((_, t, slot)), None) => Some((*t, *slot, 0)),
            _ => None,
        }
    }
}
