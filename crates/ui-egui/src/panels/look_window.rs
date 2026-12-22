//! Window › UI Customization (also Setup › Appearance): the sections of the look in a sidebar, and for the one
//! selected a live preview with its controls under it. Every change goes through a command (`ui.theme.*`, and the
//! appearance commands General already had), so the control channel can do whatever the window does.

use crate::SoundApp;
use crate::localization::text;
use crate::look::{LookSection, SECTIONS, hex, token_color};
use crate::theme::{Tokens, bold, mono, regular};
use craft_theme::{ColorToken, Mode};
use craft_ui::runtime::access::{Politeness, announce};
use egui::{Align2, CornerRadius, Rect, RichText, Sense, Stroke, StrokeKind, pos2, vec2};
use serde_json::json;
use std::collections::BTreeMap;

/// What the window keeps between frames: the section on show, colours being typed and the last refusal.
#[derive(Debug, Clone, Default)]
pub struct LookWindowState {
    section: usize,
    /// Hex text typed into a colour's field and not yet applied, by the mode it was typed for and token path, so a
    /// draft applies to the mode whose field took it even after the mode on show changes.
    drafts: BTreeMap<(DraftMode, &'static str), String>,
    /// The last colour or file the look refused, and why.
    error: Option<String>,
}

/// The mode a draft was typed for (`Mode` is not ordered).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum DraftMode {
    Dark,
    Light,
}

impl DraftMode {
    fn of(mode: Mode) -> Self {
        if mode == Mode::Light { Self::Light } else { Self::Dark }
    }

    fn mode(self) -> Mode {
        if self == Self::Light { Mode::Light } else { Mode::Dark }
    }
}

/// `window.ui_customization {value, section}`: opens, closes or toggles the window, and with `section` (an id of
/// `look::SECTIONS`) shows that section.
pub(crate) fn command(app: &mut SoundApp, p: &serde_json::Value) -> Result<serde_json::Value, String> {
    let section = match crate::look::optional_str(p, "section")? {
        None => None,
        Some(id) => Some(SECTIONS.iter().position(|s| s.id == id).ok_or_else(|| {
            let ids: Vec<&str> = SECTIONS.iter().map(|s| s.id).collect();
            format!("unknown section `{id}` ({})", ids.join(", "))
        })?),
    };
    let value = match p.get("value") {
        None => None,
        Some(serde_json::Value::Bool(b)) => Some(*b),
        Some(other) => return Err(format!("`value` must be true or false, not {other}")),
    };
    let open = &mut app.extra.show_ui_customization;
    *open = value.unwrap_or(section.is_some() || !*open);
    if let Some(i) = section {
        app.extra.look.section = i;
        app.extra.look.error = None;
    }
    let shown = SECTIONS[app.extra.look.section.min(SECTIONS.len() - 1)].id;
    Ok(json!({"value": app.extra.show_ui_customization, "section": shown}))
}

pub(crate) fn show(app: &mut SoundApp, ctx: &egui::Context) {
    let mut open = app.extra.show_ui_customization;
    if !open {
        return;
    }
    egui::Window::new(RichText::new(text("Appearance")).font(bold(13.0)))
        .id(egui::Id::unique("Appearance"))
        .open(&mut open)
        .default_size(vec2(700.0, 540.0))
        .min_size(vec2(520.0, 380.0))
        .resizable(true)
        .show(ctx, |ui| body(app, ui));
    app.extra.show_ui_customization = open;
}

fn body(app: &mut SoundApp, ui: &mut egui::Ui) {
    let section = app.extra.look.section.min(SECTIONS.len() - 1);
    egui::Panel::bottom("look_footer").show(ui, |ui| footer(app, ui, &SECTIONS[section]));
    egui::Panel::left("look_sections").resizable(false).exact_size(150.0).show(ui, |ui| sidebar(app, ui, section));
    egui::CentralPanel::default().show(ui, |ui| {
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| section_body(app, ui, &SECTIONS[section]));
    });
}

fn sidebar(app: &mut SoundApp, ui: &mut egui::Ui, current: usize) {
    ui.add_space(4.0);
    ui.with_layout(egui::Layout::top_down_justified(egui::Align::Min), |ui| {
        for (i, s) in SECTIONS.iter().enumerate() {
            if ui.selectable_label(i == current, text(s.label)).clicked() {
                app.extra.look.section = i;
                app.extra.look.error = None;
            }
        }
    });
}

fn footer(app: &mut SoundApp, ui: &mut egui::Ui, section: &LookSection) {
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        if ui.button(text("Import…")).clicked()
            && commit_drafts(app, ui.ctx())
            && let Some(pick) = &app.services.pick_open
            && let Some(path) = pick("ui.theme.import", &["json"])
        {
            let result = app.run("ui.theme.import", json!({"path": path.display().to_string()}));
            report(app, ui.ctx(), result, "Look imported");
        }
        if ui.button(text("Export…")).clicked()
            && commit_drafts(app, ui.ctx())
            && let Some(pick) = &app.services.pick_save
            && let Some(path) = pick("ui.theme.export", std::path::Path::new("SoundCraft look.json"))
        {
            let result = app.run("ui.theme.export", json!({"path": path.display().to_string()}));
            report(app, ui.ctx(), result, "Look exported");
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button(text("Reset all")).clicked() && commit_drafts(app, ui.ctx()) {
                let result = app.run("ui.theme.reset", json!({}));
                reset_general_settings(app);
                report(app, ui.ctx(), result, "Every section reset");
            }
            if ui.button(text("Reset section")).clicked() && commit_drafts(app, ui.ctx()) {
                let result = app.run("ui.theme.reset", json!({"section": section.id}));
                if section.id == "general" {
                    reset_general_settings(app);
                }
                let done = crate::localized_format!("{} reset", text(section.label));
                report(app, ui.ctx(), result, &done);
            }
        });
    });
    ui.add_space(2.0);
}

/// Apply every colour typed but not yet entered, before a footer action reads or replaces the look: the footer is
/// drawn before the fields, so a field that loses focus to a footer click would otherwise apply after the action.
/// False when one is refused; the action then does not run, and the refusal shows.
fn commit_drafts(app: &mut SoundApp, ctx: &egui::Context) -> bool {
    commit_drafts_where(app, ctx, |_| true)
}

/// Apply the drafts whose mode `which` picks, each to the mode it was typed for; the others stay drafts.
fn commit_drafts_where(app: &mut SoundApp, ctx: &egui::Context, which: impl Fn(DraftMode) -> bool) -> bool {
    let (picked, kept): (BTreeMap<_, _>, BTreeMap<_, _>) = std::mem::take(&mut app.extra.look.drafts).into_iter().partition(|((m, _), _)| which(*m));
    app.extra.look.drafts = kept;
    // The first refusal is the one kept on show: a later draft that applies clears the error, and must not hide why
    // the batch, and the footer action waiting on it, stopped.
    let mut refusal = None;
    for ((draft_mode, path), draft) in picked {
        let Some(token) = ColorToken::from_path(path) else { continue };
        let mode = draft_mode.mode();
        if hex(crate::look::effective(&app.ui.custom_look, mode, token)) != draft.trim()
            && !set(app, ctx, mode, token, Some(draft))
            && refusal.is_none()
        {
            refusal = app.extra.look.error.clone();
        }
    }
    let ok = refusal.is_none();
    if refusal.is_some() {
        app.extra.look.error = refusal;
    }
    ok
}

/// General's settings back to their defaults, as the window's Reset did before it had sections.
fn reset_general_settings(app: &mut SoundApp) {
    let _ = app.run("ui.interface_scale", json!({"scale": 1.0}));
    let _ = app.run("ui.reduce_visual_effects", json!({"mode": "never"}));
    let _ = app.run("ui.theme", json!({"mode": crate::theme::ThemeMode::default().id()}));
}

/// Announce a change the user did not make in a focused field, or keep the refusal to show it.
fn report(app: &mut SoundApp, ctx: &egui::Context, result: Result<serde_json::Value, String>, done: &str) {
    app.extra.look.drafts.clear();
    match result {
        Ok(_) => {
            app.extra.look.error = None;
            announce(ctx, text(done), Politeness::Polite);
        }
        Err(e) => {
            announce(ctx, e.clone(), Politeness::Assertive);
            app.extra.look.error = Some(e);
        }
    }
}

fn section_body(app: &mut SoundApp, ui: &mut egui::Ui, section: &LookSection) {
    let t = Tokens::current();
    ui.label(RichText::new(text(section.label)).font(bold(15.0)).color(t.text));
    ui.add_space(4.0);
    preview(ui, section, &t);
    ui.add_space(6.0);
    if section.id == "general" {
        general_settings(app, ui);
        ui.separator();
    }
    let mode = crate::look::showing();
    // A field typed into for the other mode lost its row when the mode changed: apply it to that mode, as leaving the
    // field would have.
    let _ = commit_drafts_where(app, ui.ctx(), |m| m != DraftMode::of(mode));
    let note =
        if mode == Mode::Light { "Editing the Light look. Dark keeps its own colors." } else { "Editing the Dark look. Light keeps its own colors." };
    ui.label(RichText::new(text(note)).font(regular(11.0)).color(t.text_dim));
    ui.add_space(2.0);
    // Read before the grid, whose own width follows its rows.
    let right = ui.max_rect().right();
    egui::Grid::new(("look_colors", section.id)).num_columns(4).spacing(vec2(10.0, 6.0)).show(ui, |ui| {
        for &(token, label) in section.colors {
            color_row(app, ui, &t, mode, token, label, right);
        }
    });
    if let Some(e) = &app.extra.look.error {
        ui.add_space(4.0);
        ui.label(RichText::new(crate::localized_format!("Not applied: {}", e)).color(t.text));
    }
}

/// One colour: its label, a swatch that opens a picker, the hex field (the keyboard's way in) and, when the user has
/// changed it, the word Custom and a Reset. Warnings under it wrap at `right`.
fn color_row(app: &mut SoundApp, ui: &mut egui::Ui, t: &Tokens, mode: Mode, token: ColorToken, label: &'static str, right: f32) {
    let Some(current) = token_color(t, token) else { return };
    let name = text(label);
    ui.label(RichText::new(name).color(t.text));
    let mut picked = current;
    let swatch = ui.color_edit_button_srgba(&mut picked);
    let swatch_name = crate::localized_format!("{} color", name);
    let _ = swatch.ctx.accesskit_node_builder(swatch.id, |node| node.set_label(swatch_name.as_str()));
    // Only a change the user made: showing a translucent colour can round-trip it through the picker's own colour
    // model a little differently, and that must not make it custom.
    if swatch.changed() && picked != current {
        set(app, ui.ctx(), mode, token, Some(hex(picked)));
    }
    let key = (DraftMode::of(mode), token.path());
    let mut typed = app.extra.look.drafts.get(&key).cloned().unwrap_or_else(|| hex(current));
    let field =
        egui::TextEdit::singleline(&mut typed).desired_width(96.0).min_size(vec2(96.0, 0.0)).clip_text(false).font(mono(12.0)).hint_text("#rrggbb");
    let field = crate::widgets::named_text_field(ui.add(field), &crate::localized_format!("{}, hex color", name));
    if field.changed() {
        app.extra.look.drafts.insert(key, typed);
    }
    if field.lost_focus() {
        let cancelled = ui.input(|i| i.key_pressed(egui::Key::Escape));
        if let Some(draft) = app.extra.look.drafts.remove(&key)
            && !cancelled
            && draft.trim() != hex(current)
        {
            set(app, ui.ctx(), mode, token, Some(draft));
        }
    }
    ui.horizontal(|ui| {
        if app.ui.custom_look.color(mode, token).is_some() {
            ui.label(RichText::new(text("Custom")).font(regular(11.0)).color(t.text_dim));
            let reset = ui.button(text("Reset")).on_hover_text(text("Go back to SoundCraft's color"));
            // Every changed row has a Reset, so each one's name says which color it is for, after the word it shows.
            let reset_name = format!("{}, {swatch_name}", text("Reset"));
            reset.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), reset_name.as_str()));
            if reset.clicked() {
                set(app, ui.ctx(), mode, token, None);
                announce(ui.ctx(), crate::localized_format!("{} reset", name), Politeness::Polite);
            }
        }
    });
    ui.end_row();
    // A pair the look makes hard to read is said in words under the colour; the colour is still applied. The
    // words use SoundCraft's own text and panel colours, so the look being warned about cannot hide them.
    let warnings = crate::theme::look_warnings(mode);
    let own = crate::theme::builtin_tokens(mode);
    for (other, w) in crate::look::warnings_for(token, &warnings) {
        ui.label("");
        let (ratio, minimum) = (format!("{:.1}", w.ratio), format!("{:.1}", w.minimum));
        let words = crate::localized_format!("Low contrast with {}: {} to 1, needs {} to 1", text(crate::look::label_of(other)), ratio, minimum);
        // Drawn across the columns to the right, and only its height given to the grid: as an ordinary cell it would
        // widen the swatch column, and the window with it.
        let at = ui.cursor().min;
        let room = Rect::from_min_max(at, pos2(right.max(at.x), f32::INFINITY));
        let mut line = ui
            .new_child(egui::UiBuilder::new().id_salt((token.path(), other.path())).max_rect(room).layout(egui::Layout::top_down(egui::Align::Min)));
        egui::Frame::new().fill(own.panel_bg).stroke(egui::Stroke::new(1.0, own.border)).inner_margin(vec2(6.0, 2.0)).show(&mut line, |ui| {
            ui.label(RichText::new(words).font(regular(11.0)).color(own.text));
        });
        ui.allocate_space(vec2(0.0, line.min_rect().height()));
        ui.end_row();
    }
}

/// Set or clear one colour through `ui.theme.color`; false when it is refused (the refusal is announced and shown).
fn set(app: &mut SoundApp, ctx: &egui::Context, mode: Mode, token: ColorToken, color: Option<String>) -> bool {
    let mode = if mode == Mode::Light { "light" } else { "dark" };
    match app.run("ui.theme.color", json!({"token": token.path(), "mode": mode, "color": color})) {
        Ok(_) => {
            app.extra.look.error = None;
            true
        }
        Err(e) => {
            announce(ctx, e.clone(), Politeness::Assertive);
            app.extra.look.error = Some(e);
            false
        }
    }
}

/// The settings the window had before it had sections: interface scale, reduce visual effects, language, theme and
/// auto-update configuration. Each control carries its own visible label, which is also its accessible name.
fn general_settings(app: &mut SoundApp, ui: &mut egui::Ui) {
    let language = app.ui.language;
    let mut scale = app.extra.ui_scale;
    let slider = ui.add(
        egui::Slider::new(&mut scale, 0.75..=1.5).step_by(0.05).custom_formatter(|v, _| format!("{:.0} %", v * 100.0)).text(text("Interface scale")),
    );
    if slider.changed() {
        let _ = app.run("ui.interface_scale", json!({"scale": scale}));
    }
    let mut chosen_effects = None;
    egui::ComboBox::from_label(text("Reduce visual effects")).selected_text(text(app.ui.reduce_visual_effects.label())).show_ui(ui, |ui| {
        for mode in crate::preferences::ReduceVisualEffects::ALL {
            if ui.selectable_label(app.ui.reduce_visual_effects == mode, text(mode.label())).clicked() {
                chosen_effects = Some(mode);
            }
        }
    });
    if let Some(mode) = chosen_effects {
        let _ = app.run("ui.reduce_visual_effects", json!({"mode": mode.id()}));
    }
    let mut selected_language = None;
    egui::ComboBox::from_label(text("Language")).selected_text(text(language.native_name())).show_ui(ui, |ui| {
        for choice in crate::localization::Language::ALL {
            if ui.selectable_label(language == choice, text(choice.native_name())).clicked() {
                selected_language = Some(choice);
            }
        }
    });
    if let Some(choice) = selected_language {
        let _ = app.run("ui.language", json!({"language": choice.id()}));
    }
    let mut chosen = None;
    egui::ComboBox::from_label(text("Theme")).selected_text(text(app.ui.theme.label())).show_ui(ui, |ui| {
        for mode in crate::theme::ThemeMode::ALL {
            if ui.selectable_label(app.ui.theme == mode, text(mode.label())).clicked() {
                chosen = Some(mode);
            }
        }
    });
    if let Some(mode) = chosen {
        let _ = app.run("ui.theme", json!({"mode": mode.id()}));
    }
    crate::widgets::checkbox(ui, &mut app.extra.auto_update_config, text("Auto-update configuration"));
}

/// A small picture of the section's area in the colours in force, so a change shows as it is made.
fn preview(ui: &mut egui::Ui, section: &LookSection, t: &Tokens) {
    let width = ui.available_width().clamp(200.0, 520.0);
    let (r, resp) = ui.allocate_exact_size(vec2(width, 132.0), Sense::hover());
    let name = crate::localized_format!("Preview of {}", text(section.label));
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, name.as_str()));
    let p = ui.painter_at(r);
    p.rect_filled(r, CornerRadius::same(4), t.window_bg);
    p.rect_stroke(r, CornerRadius::same(4), Stroke::new(1.0, t.border), StrokeKind::Inside);
    match section.id {
        "edit" => preview_edit(&p, r.shrink(8.0), t),
        _ => preview_general(&p, r.shrink(8.0), t),
    }
}

fn preview_general(p: &egui::Painter, r: Rect, t: &Tokens) {
    let bar = Rect::from_min_size(r.min, vec2(r.width(), 22.0));
    p.rect_filled(bar, CornerRadius::same(3), t.toolbar_bg);
    let pill = Rect::from_min_size(pos2(bar.min.x + 6.0, bar.min.y + 4.0), vec2(44.0, 14.0));
    p.rect_filled(pill, CornerRadius::same(3), t.accent);
    p.text(pill.center(), Align2::CENTER_CENTER, text("Accent"), regular(9.0), t.mode_on_text);
    let panel = Rect::from_min_max(pos2(r.min.x, bar.max.y + 6.0), r.max);
    p.rect_filled(panel, CornerRadius::same(3), t.panel_bg);
    p.rect_stroke(panel, CornerRadius::same(3), Stroke::new(1.0, t.border), StrokeKind::Inside);
    p.text(pos2(panel.min.x + 10.0, panel.min.y + 14.0), Align2::LEFT_CENTER, text("Text"), regular(12.0), t.text);
    p.text(pos2(panel.min.x + 10.0, panel.min.y + 32.0), Align2::LEFT_CENTER, text("Dim text"), regular(11.0), t.text_dim);
    let card = Rect::from_min_max(pos2(panel.center().x, panel.min.y + 8.0), pos2(panel.max.x - 8.0, panel.max.y - 8.0));
    p.rect_filled(card, CornerRadius::same(3), t.panel_bg2);
    p.rect_stroke(card, CornerRadius::same(3), Stroke::new(1.0, t.border), StrokeKind::Inside);
    p.text(card.center(), Align2::CENTER_CENTER, text("Raised panel"), regular(11.0), t.text);
}

fn preview_edit(p: &egui::Painter, r: Rect, t: &Tokens) {
    let header_w = 84.0;
    let rows = 3;
    let row_h = r.height() / rows as f32;
    for i in 0..rows {
        let row = Rect::from_min_size(pos2(r.min.x, r.min.y + row_h * i as f32), vec2(r.width(), row_h));
        let selected = i == 1;
        let header = Rect::from_min_size(row.min, vec2(header_w, row_h - 1.0));
        let lane = Rect::from_min_max(pos2(header.max.x + 1.0, row.min.y), pos2(row.max.x, row.max.y - 1.0));
        p.rect_filled(header, 0.0, if selected { t.row_selected } else { t.panel_bg2 });
        p.rect_filled(lane, 0.0, if selected { t.playlist_alt } else { t.playlist_bg });
        let track = crate::localized_format!("Track {}", i + 1);
        p.text(pos2(header.min.x + 6.0, header.center().y), Align2::LEFT_CENTER, track, regular(10.0), t.text);
        p.line_segment([pos2(r.min.x, row.max.y - 0.5), pos2(r.max.x, row.max.y - 0.5)], Stroke::new(1.0, t.border));
    }
    let lanes = Rect::from_min_max(pos2(r.min.x + header_w + 1.0, r.min.y), r.max);
    let mut x = lanes.min.x + 24.0;
    while x < lanes.max.x {
        p.line_segment([pos2(x, lanes.min.y), pos2(x, lanes.max.y)], Stroke::new(1.0, t.grid_line));
        x += 48.0;
    }
    let caret = lanes.min.x + lanes.width() * 0.42;
    p.line_segment([pos2(caret, lanes.min.y), pos2(caret, lanes.max.y)], Stroke::new(1.5, t.insertion));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Services;
    use crate::theme::lock_test_palette;

    /// SoundCraft's own colours back in force when the test ends, even a failing one. Declare it after the lock.
    struct BuiltinAfter;

    impl Drop for BuiltinAfter {
        fn drop(&mut self) {
            crate::theme::set_custom_look(&crate::look::CustomLook::default());
        }
    }

    #[test]
    fn a_refused_draft_stays_shown_when_a_later_draft_in_the_batch_applies() {
        let _palette = lock_test_palette();
        let _builtin = BuiltinAfter;
        let ctx = egui::Context::default();
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        // Drafts apply in key order: the refused one comes first, the accepted one after it.
        app.extra.look.drafts.insert((DraftMode::Dark, ColorToken::SurfacePanel.path()), "#gg3456".into());
        app.extra.look.drafts.insert((DraftMode::Dark, ColorToken::TextNormal.path()), "#e0e0e0".into());
        assert!(!commit_drafts(&mut app, &ctx), "a refused draft stops the footer action");
        assert!(app.extra.look.error.is_some(), "so its refusal must still be on show");
        assert!(app.ui.custom_look.color(Mode::Dark, ColorToken::TextNormal).is_some(), "the accepted draft still applies");
    }
}
