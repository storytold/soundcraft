//! Window › UI Customization (also Setup › Appearance): the sections of the look in a sidebar, and for the one
//! selected a live preview with its controls under it. Every change goes through a command (`ui.theme.*`, and the
//! appearance commands General already had), so the control channel can do whatever the window does.

use crate::SoundApp;
use crate::controls::EditorUi as _;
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
    section: Option<usize>,
    raise: bool,
    reset_all_focus: Option<(egui::Id, bool)>,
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
/// `look::SECTIONS`, or `basics`) shows that section.
pub(crate) fn command(app: &mut SoundApp, p: &serde_json::Value) -> Result<serde_json::Value, String> {
    let requested = crate::look::optional_str(p, "section")?;
    let section = requested
        .filter(|id| *id != "basics")
        .map(|id| SECTIONS.iter().position(|s| s.id == id).ok_or_else(|| format!("unknown section `{id}` (basics, general, edit)")))
        .transpose()?;
    let value = match p.get("value") {
        None => None,
        Some(serde_json::Value::Bool(b)) => Some(*b),
        Some(other) => return Err(format!("`value` must be true or false, not {other}")),
    };
    let open = &mut app.extra.show_ui_customization;
    *open = value.unwrap_or(requested.is_some() || !*open);
    app.extra.look.raise = *open;
    if requested.is_some() {
        app.extra.look.section = section;
        app.extra.look.error = None;
    }
    let shown = app.extra.look.section.map_or("basics", |i| SECTIONS[i].id);
    Ok(json!({"value": app.extra.show_ui_customization, "section": shown}))
}

/// Returns whether the pointer is still held in Appearance, which can have a window of its own (`os_dialog`): the
/// interface scale waits for its release.
pub(crate) fn show(app: &mut SoundApp, ctx: &egui::Context) -> bool {
    let mut open = app.extra.show_ui_customization;
    if !open {
        app.extra.look.reset_all_focus = None;
        return false;
    }
    let mut held = false;
    ctx.data_mut(|d| d.insert_temp(egui::Id::unique("appearance-pinned"), app.ui.pin_appearance));
    let (size, min) = (vec2(700.0, 540.0), vec2(520.0, 380.0));
    let window = egui::Window::new(RichText::new(text("Appearance")).font(bold(13.0)))
        .id(egui::Id::unique("Appearance"))
        .default_size(size)
        .min_size(min)
        .resizable(true);
    let raise = std::mem::take(&mut app.extra.look.raise);
    let native = crate::os_dialog::native(ctx);
    if raise && !native {
        ctx.move_to_top(egui::LayerId::new(egui::Order::Middle, egui::Id::unique("Appearance")));
    }
    let pinned = app.ui.pin_appearance;
    let window = if pinned && !native { window.order(egui::Order::Foreground) } else { window };
    crate::os_dialog::tool(ctx, window, &mut open, "Appearance", crate::os_dialog::Size::Free(size, min), |ui| {
        if native && raise {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Focus);
        }
        held = ui.input(|i| i.focused && i.pointer.any_down());
        body(app, ui);
    });
    app.extra.show_ui_customization = open;
    open && held
}

fn body(app: &mut SoundApp, ui: &mut egui::Ui) {
    let mut section = app.extra.look.section;
    if let Some((focus, first_frame)) = app.extra.look.reset_all_focus {
        app.extra.look.reset_all_focus = Some((focus, false));
        let modal = egui::Modal::new(ui.scope_id().with("reset_appearance")).show(ui.ctx(), |ui| {
            *ui.visuals_mut() = crate::theme::builtin_visuals(crate::look::showing());
            ui.heading(text("Reset all appearance settings?"));
            ui.label(text("This clears the saved custom colors and resets the Dark and Light looks and appearance settings."));
            ui.horizontal(|ui| {
                let cancel = ui.button(text("Cancel"));
                if first_frame {
                    cancel.request_focus();
                }
                let reset = ui.button(text("Reset appearance"));
                (cancel.clicked(), reset.clicked())
            })
            .inner
        });
        let (cancel, reset) = modal.inner;
        if reset || cancel || crate::framework::take_escape(ui.ctx()) || modal.should_close() {
            app.extra.look.reset_all_focus = None;
            ui.memory_mut(|m| m.request_focus(focus));
        }
        if reset {
            let result = app.run("ui.theme.reset", json!({"settings": true}));
            report(app, ui.ctx(), result, "Every section reset");
        }
    }
    // The sidebar, the footer and the colour rows are the way back from a look that is hard to read, so they keep
    // SoundCraft's own colours; the preview, General's settings and the rest of the app show the look.
    let own = crate::theme::builtin_visuals(crate::look::showing());
    let own_panel = egui::Frame::side_top_panel(ui.style()).fill(own.panel_fill);
    egui::Panel::bottom("look_footer").frame(own_panel).show(ui, |ui| {
        *ui.visuals_mut() = own.clone();
        footer(app, ui, section.map(|i| &SECTIONS[i]));
    });
    egui::Panel::left("look_sections").resizable(false).exact_size(150.0).frame(own_panel).show(ui, |ui| {
        *ui.visuals_mut() = own.clone();
        sidebar(app, ui, section);
    });
    section = app.extra.look.section;
    egui::CentralPanel::default().show(ui, |ui| {
        egui::ScrollArea::vertical().id_salt(("appearance", section)).auto_shrink([false, false]).show(ui, |ui| {
            if let Some(i) = section {
                section_body(app, ui, &SECTIONS[i]);
            } else {
                *ui.visuals_mut() = own;
                basic_settings(app, ui);
            }
        });
    });
}

fn sidebar(app: &mut SoundApp, ui: &mut egui::Ui, current: Option<usize>) {
    ui.add_space(4.0);
    ui.checkbox(&mut app.ui.pin_appearance, text("Keep on top"));
    ui.separator();
    ui.with_layout(egui::Layout::top_down_justified(egui::Align::Min), |ui| {
        if ui.selectable_label(current.is_none(), text("Basic adjustments")).clicked() && commit_drafts(app, ui.ctx()) {
            app.extra.look.section = None;
            app.extra.look.error = None;
        }
        ui.add_space(6.0);
        ui.label(text("Advanced"));
        for (i, s) in SECTIONS.iter().enumerate() {
            if ui.selectable_label(current == Some(i), text(s.label)).clicked() {
                app.extra.look.section = Some(i);
                app.extra.look.error = None;
            }
        }
    });
}

fn basic_settings(app: &mut SoundApp, ui: &mut egui::Ui) {
    ui.spacing_mut().slider_width = 96.0;
    ui.heading(text("Track headers"));
    egui::Grid::new("track_header_settings").num_columns(3).max_col_width(184.0).spacing(vec2(12.0, 6.0)).show(ui, |ui| {
        adjustment_row(app, ui, "track_tint", "Track tint in the Edit window");
        adjustment_row(app, ui, "folder_indentation_and_spacing", "Folder indentation and spacing");
    });
    ui.separator();
    ui.heading(text("Timeline"));
    egui::Grid::new("basic_track_tint").num_columns(3).max_col_width(184.0).spacing(vec2(12.0, 6.0)).show(ui, |ui| {
        adjustment_row(app, ui, "custom_appearance", "Customize timeline and clips");
        adjustment_row(app, ui, "timeline_tint", "Timeline tint");
    });
    let customize = app.ui.waveform_appearance.appearance().is_some();
    ui.add_enabled_ui(customize, |ui| {
        egui::Grid::new("basic_timeline").num_columns(3).max_col_width(184.0).spacing(vec2(12.0, 6.0)).show(ui, |ui| {
            adjustment_row(app, ui, "folder_timeline_tint", "Use folder colors only");
            adjustment_row(app, ui, "timeline_color", "Timeline overlay color");
            adjustment_row(app, ui, "timeline_mix", "Timeline overlay strength");
            adjustment_row(app, ui, "timeline_brightness", "Timeline background brightness");
            adjustment_row(app, ui, "grid_opacity", "Grid line visibility");
            adjustment_row(app, ui, "bar_opacity", "Bar line visibility");
        });
    });
    egui::Grid::new("basic_grid_color").num_columns(3).max_col_width(184.0).spacing(vec2(12.0, 6.0)).show(ui, |ui| {
        adjustment_row(app, ui, "grid_color", "Grid color");
        adjustment_row(app, ui, "grid_opacity_on_clips", "Grid opacity on clips");
    });
    ui.add_enabled_ui(customize, |ui| {
        ui.separator();
        ui.heading(text("Clips"));
        egui::Grid::new("basic_clips").num_columns(3).max_col_width(184.0).spacing(vec2(12.0, 6.0)).show(ui, |ui| {
            adjustment_row(app, ui, "light_clip_inversion", "Invert clip colors in Light theme");
            adjustment_row(app, ui, "clip_tint", "Clip background color strength");
            adjustment_row(app, ui, "selected_clip_tint", "Selected background color strength");
            adjustment_row(app, ui, "clip_overlay_color", "Clip overlay color");
            adjustment_row(app, ui, "clip_overlay_mix", "Clip overlay strength");
            adjustment_row(app, ui, "waveform_tint", "Clip color on waveform");
            adjustment_row(app, ui, "clip_brightness", "Clip color brightness");
            adjustment_row(app, ui, "selected_clip_brightness", "Selected clip brightness");
            adjustment_row(app, ui, "selection_strength", "Selection inversion strength");
        });
    });
    ui.separator();
    ui.heading(text("Waveform Appearance"));
    egui::Grid::new("basic_waveform").num_columns(3).max_col_width(184.0).spacing(vec2(12.0, 6.0)).show(ui, |ui| {
        adjustment_row(app, ui, "original_rendering", "Use Original Rendering");
    });
    crate::waveform_appearance::WaveformAppearance::render_controls(app, ui, false);
    ui.separator();
    ui.heading(text("Mixer"));
    egui::Grid::new("basic_mixer").num_columns(3).spacing(vec2(12.0, 6.0)).show(ui, |ui| {
        adjustment_row(app, ui, "insert_tint", "Inserts and Sends background tint");
        adjustment_row(app, ui, "inserts_brightness", "Inserts and Sends background brightness");
        adjustment_row(app, ui, "active_slot_brightness", "Active insert and send brightness");
        adjustment_row(app, ui, "apply_active_brightness_to_tcp", "Apply active slot brightness to TCP controls");
        adjustment_row(app, ui, "empty_slot_brightness", "Empty insert and send brightness");
    });
    ui.separator();
    ui.heading(text("Backgrounds"));
    egui::Grid::new("basic_backgrounds").num_columns(3).max_col_width(184.0).spacing(vec2(12.0, 6.0)).show(ui, |ui| {
        adjustment_row(app, ui, "ruler_brightness", "Ruler brightness");
        adjustment_row(app, ui, "tcp_background_brightness", "Track panel brightness");
        adjustment_row(app, ui, "toolbar_background_brightness", "Transport and toolbar brightness");
    });
    for (id, title, keys) in [
        ("toolbar_palette", "Transport and toolbar", ["toolbar_hue", "toolbar_saturation", "toolbar_lightness", "toolbar_contrast"]),
        ("tcp_palette", "Track panel volume and pan", ["tcp_hue", "tcp_saturation", "tcp_lightness", "tcp_contrast"]),
    ] {
        ui.separator();
        ui.heading(text(title));
        egui::Grid::new(id).num_columns(3).spacing(vec2(12.0, 6.0)).show(ui, |ui| {
            for (setting, label) in keys.into_iter().zip(["Hue", "Saturation", "Lightness", "Contrast"]) {
                adjustment_row(app, ui, setting, label);
            }
        });
    }
}

pub(crate) fn adjustment_row(app: &mut SoundApp, ui: &mut egui::Ui, setting: &str, label: &'static str) {
    let name = text(label);
    let label = ui.label(name);
    let state = match crate::look::adjustment(app, setting, None) {
        Ok(state) => state,
        Err(error) => {
            report(app, ui.ctx(), Err(error), "");
            ui.end_row();
            return;
        }
    };
    let current = &state["value"];
    let value = if let (Some(mut number), Some(min), Some(max)) = (current.as_i64(), state["min"].as_i64(), state["max"].as_i64()) {
        let suffix = if setting.ends_with("_hue") { "°" } else { "%" };
        let response = ui.add(egui::Slider::new(&mut number, min..=max).suffix(suffix)).labelled_by(label.id);
        response.changed().then(|| json!(number))
    } else if let Some(mut on) = current.as_bool() {
        ui.checkbox(&mut on, "").labelled_by(label.id).changed().then(|| json!(on))
    } else if let Some(original) = current.as_str().and_then(crate::look::parse_color) {
        let mut color = original;
        let swatch = color_swatch(ui, &mut color, egui::color_picker::Alpha::Opaque).labelled_by(label.id);
        let _ = swatch.ctx.accesskit_node_builder(swatch.id, |node| node.set_label(name));
        (swatch.changed() && color != original).then(|| json!(hex(color)))
    } else {
        None
    };
    if let Some(value) = value
        && let Err(error) = app.run("ui.theme.adjust", json!({"setting": setting, "value": value}))
    {
        report(app, ui.ctx(), Err(error), "");
    }
    let reset = ui.button(text("Reset"));
    let reset_name = if setting.starts_with("toolbar_") {
        crate::localized_format!("Reset, {} for transport and toolbar", name)
    } else if setting.starts_with("tcp_") {
        crate::localized_format!("Reset, {} for track panel volume and pan", name)
    } else {
        crate::localized_format!("Reset, {}", name)
    };
    reset.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), &reset_name));
    if reset.clicked() {
        let result = app.run("ui.theme.adjust", json!({"setting": setting, "value": null}));
        report(app, ui.ctx(), result, &crate::localized_format!("{} reset", name));
    }
    ui.end_row();
}

fn footer(app: &mut SoundApp, ui: &mut egui::Ui, section: Option<&LookSection>) {
    ui.add_space(4.0);
    // Here rather than under the colours, where it could be scrolled out of sight.
    if let Some(e) = &app.extra.look.error {
        ui.add(crate::controls::report_text(crate::localized_format!("Not applied: {}", e)).wrap());
    }
    // A reset clears the mode on show and leaves the other mode's colours, as the note above the colours says.
    let mode = crate::look::showing();
    let reset_tip = if mode == Mode::Light {
        "Clears the Light look's colors. Dark keeps its own colors."
    } else {
        "Clears the Dark look's colors. Light keeps its own colors."
    };
    let general_tip = ["Also sets Interface scale to 100 % and Reduce visual effects to Never.", "Also shows Insert slots in sections of five."];
    let settings_tip = [reset_tip, general_tip[0], general_tip[1]].map(text).join("\n");
    let reset_all_tip = [
        "Clears the colors of both the Light and Dark looks.",
        general_tip[0],
        general_tip[1],
        "Also resets Basic adjustments, Waveform Appearance and Zoom and Scroll.",
    ]
    .map(text)
    .join("\n");
    ui.horizontal(|ui| {
        let import =
            file_button(ui, "Import…", app.services.pick_open.is_some(), "No file chooser here: import a look with the ui.theme.import command");
        if crate::panels::plugin_native::file_dialog_due(app, ui.ctx(), egui::Id::unique("ui.theme.import"), import.clicked())
            && commit_drafts(app, ui.ctx())
            && let Some(pick) = &app.services.pick_open
            && let Some(path) = pick("ui.theme.import", &["json"])
        {
            let result = app.run("ui.theme.import", json!({"path": path.display().to_string()}));
            report(app, ui.ctx(), result, "Look imported");
        }
        let export =
            file_button(ui, "Export…", app.services.pick_save.is_some(), "No file chooser here: export the look with the ui.theme.export command");
        if crate::panels::plugin_native::file_dialog_due(app, ui.ctx(), egui::Id::unique("ui.theme.export"), export.clicked())
            && commit_drafts(app, ui.ctx())
            && let Some(pick) = &app.services.pick_save
            && let Some(path) = pick("ui.theme.export", std::path::Path::new("SoundCraft skin.json"))
        {
            let result = app.run("ui.theme.export", json!({"path": path.display().to_string(), "colors_only": false}));
            report(app, ui.ctx(), result, "Look exported");
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let reset_all = ui.add(recovery_action(ui, text("Reset all"))).on_hover_text(&reset_all_tip);
            if reset_all.clicked() {
                app.extra.look.reset_all_focus = Some((reset_all.id, true));
                ui.ctx().request_repaint();
            }
            if let Some(section) = section {
                let section_tip = if section.id == "general" { &settings_tip } else { text(reset_tip) };
                if ui.add(recovery_action(ui, text("Reset section"))).on_hover_text(section_tip).clicked() && commit_drafts(app, ui.ctx()) {
                    let result = app.run(
                        "ui.theme.reset",
                        json!({
                            "section": section.id, "mode": crate::look::mode_id(mode), "settings": section.id == "general"
                        }),
                    );
                    let done = crate::localized_format!("{} reset", text(section.label));
                    report(app, ui.ctx(), result, &done);
                }
            }
        });
    });
    ui.add_space(2.0);
}

/// Recovery actions keep the built-in button face even when the draft makes
/// the rest of the interface unreadable. Craft chooses the ink on this face.
fn recovery_action(ui: &egui::Ui, label: &str) -> crate::controls::Action {
    crate::controls::Action::new(label).fill(ui.visuals().widgets.inactive.bg_fill)
}
/// A footer button that opens a file chooser. Shows `why_not` when the platform has none.
fn file_button(ui: &mut egui::Ui, label: &'static str, can_pick: bool, why_not: &'static str) -> egui::Response {
    ui.add_enabled_control(can_pick, recovery_action(ui, text(label))).on_disabled_hover_text(text(why_not))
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

/// Forget what is typed but not entered.
pub(crate) fn drop_drafts(app: &mut SoundApp) {
    app.extra.look.drafts.clear();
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
    ui.caption(RichText::new(text(section.label)).font(bold(15.0)).color(t.text));
    ui.add_space(4.0);
    preview(ui, section, &t);
    if section.id == "edit" {
        let preset_grid = crate::look::uses_preset_grid(app);
        ui.collapsing(text("Waveform Appearance"), |ui| crate::waveform_appearance::WaveformAppearance::controls(app, ui, preset_grid));
    }
    ui.add_space(6.0);
    if section.id == "general" {
        general_settings(app, ui);
        ui.rule();
    }
    let mode = crate::look::showing();
    // A field typed into for the other mode lost its row when the mode changed: apply it to that mode, as leaving the
    // field would have.
    let _ = commit_drafts_where(app, ui.ctx(), |m| m != DraftMode::of(mode));
    let note =
        if mode == Mode::Light { "Editing the Light look. Dark keeps its own colors." } else { "Editing the Dark look. Light keeps its own colors." };
    let own = crate::theme::builtin_tokens(mode);
    egui::Frame::new().fill(own.panel_bg).inner_margin(6.0).show(ui, |ui| {
        *ui.visuals_mut() = crate::theme::builtin_visuals(mode);
        ui.set_min_width(ui.available_width());
        ui.caption(RichText::new(text(note)).font(regular(11.0)).color(own.text_dim));
        ui.add_space(2.0);
        // Read before the grid, whose own width follows its rows.
        let right = ui.max_rect().right();
        egui::Grid::new(("look_colors", section.id)).num_columns(4).spacing(vec2(10.0, 6.0)).show(ui, |ui| {
            for &(token, label) in section.colors {
                color_row(app, ui, &t, mode, token, label, right);
            }
        });
    });
}

/// One colour: its label, a swatch that opens a picker, the hex field (the keyboard's way in) and, when the user has
/// changed it, the word Custom and a Reset. Warnings under it wrap at `right`. Its words use SoundCraft's own colours,
/// so no look can hide them.
fn color_row(app: &mut SoundApp, ui: &mut egui::Ui, t: &Tokens, mode: Mode, token: ColorToken, label: &'static str, right: f32) {
    let Some(current) = token_color(t, token) else { return };
    let own = crate::theme::builtin_tokens(mode);
    let name = text(label);
    ui.caption(RichText::new(name).color(own.text));
    let mut picked = current;
    // Explicit ids: egui's automatic ones count the widgets before them, so a warning that comes or goes under an
    // earlier colour would close this one's open picker and drop the keyboard focus.
    let row = egui::Id::unique(("look_color", token.path()));
    // No additive colors: a look is saved as `#rrggbbaa`, which can't hold one, so the color would vanish.
    let alpha = if crate::look::can_be_translucent(token) { egui::color_picker::Alpha::OnlyBlend } else { egui::color_picker::Alpha::Opaque };
    let swatch = ui.scope_builder(egui::UiBuilder::new().scope_id(row.with("swatch")), |ui| color_swatch(ui, &mut picked, alpha)).inner;
    let swatch_name = crate::localized_format!("{} color", name);
    let _ = swatch.ctx.accesskit_node_builder(swatch.id, |node| node.set_label(swatch_name.as_str()));
    // Only a change the user made: showing a translucent colour can round-trip it through the picker's own colour
    // model a little differently, and that must not make it custom.
    if swatch.changed() && picked != current {
        set(app, ui.ctx(), mode, token, Some(hex(picked)));
    }
    let key = (DraftMode::of(mode), token.path());
    let mut typed = app.extra.look.drafts.get(&key).cloned().unwrap_or_else(|| hex(current));
    let field = egui::TextEdit::singleline(&mut typed)
        .id(row.with("hex"))
        .desired_width(96.0)
        .min_size(vec2(96.0, 0.0))
        .clip_text(false)
        .font(mono(12.0))
        .hint_text("#rrggbb");
    let field = crate::widgets::named_text_field(ui.add(field), &crate::localized_format!("{}, hex color", name));
    if field.changed() {
        app.extra.look.drafts.insert(key, typed);
    }
    if field.lost_focus() && app.extra.look.reset_all_focus.is_none() {
        let cancelled = ui.input(|i| i.key_pressed(egui::Key::Escape));
        if let Some(draft) = app.extra.look.drafts.remove(&key)
            && !cancelled
            && draft.trim() != hex(current)
        {
            set(app, ui.ctx(), mode, token, Some(draft));
        }
    }
    ui.horizontal(|ui| {
        let custom = if token == ColorToken::OverlayGrid {
            crate::look::grid_color_override(app, mode).is_some()
        } else {
            app.ui.custom_look.color(mode, token).is_some()
        };
        if custom {
            ui.caption(RichText::new(text("Custom")).font(regular(11.0)).color(own.text_dim));
            let reset = ui.scope_builder(egui::UiBuilder::new().scope_id(row.with("reset")), |ui| ui.add(recovery_action(ui, text("Reset")))).inner;
            let reset = reset.on_hover_text(text("Go back to SoundCraft's color"));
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
    // A pair the look makes hard to read is said in words under the colour; the colour is still applied.
    let warnings = crate::theme::look_warnings(mode);
    for (other, w) in crate::look::warnings_for(token, &warnings) {
        ui.caption("");
        let (ratio, minimum) = (format!("{:.1}", w.ratio), format!("{:.1}", w.minimum));
        let words = crate::localized_format!("Low contrast with {}: {} to 1, needs {} to 1", text(crate::look::label_of(other)), ratio, minimum);
        // Drawn across the columns to the right, and only its height given to the grid: as an ordinary cell it would
        // widen the swatch column, and the window with it.
        let at = ui.cursor().min;
        let room = Rect::from_min_max(at, pos2(right.max(at.x), f32::INFINITY));
        let mut line = ui
            .new_child(egui::UiBuilder::new().id_salt((token.path(), other.path())).max_rect(room).layout(egui::Layout::top_down(egui::Align::Min)));
        egui::Frame::new().fill(own.panel_bg).stroke(egui::Stroke::new(1.0, own.border)).inner_margin(vec2(6.0, 2.0)).show(&mut line, |ui| {
            ui.caption(RichText::new(words).font(regular(11.0)).color(own.text));
        });
        ui.allocate_space(vec2(0.0, line.min_rect().height()));
        ui.end_row();
    }
}

/// egui's colour button, with a picker that stays where it opened. egui's own hangs from its button, and a warning that
/// comes or goes above moves the button: the picker would slide under the pointer that is dragging in it, and pick
/// another colour.
fn color_swatch(ui: &mut egui::Ui, color: &mut egui::Color32, alpha: egui::color_picker::Alpha) -> egui::Response {
    let (rect, mut swatch) = ui.allocate_exact_size(ui.spacing().interact_size, Sense::click());
    let popup = swatch.id.with("picker");
    let open = egui::Popup::is_id_open(ui.ctx(), popup);
    swatch.widget_info(|| {
        let mut info = egui::WidgetInfo::labeled(egui::Role::ColorWell, ui.is_enabled(), "Color");
        info.current_text_value = Some(hex(*color));
        info
    });
    if ui.is_rect_visible(rect) {
        let visuals = if open { ui.visuals().widgets.open } else { *ui.style().interact(&swatch) };
        let rect = rect.expand(visuals.expansion);
        if color.is_opaque() {
            ui.painter().rect_filled(rect, visuals.corner_radius, *color);
        } else {
            egui::color_picker::show_color_at(ui.painter(), *color, rect.shrink(1.0));
        }
        let edge = if open || swatch.has_focus() {
            crate::theme::focus_edge(ui.visuals())
        } else {
            Stroke::new(1.0, crate::theme::control_edge(ui.visuals()))
        };
        ui.painter().rect_stroke(rect, visuals.corner_radius, edge, StrokeKind::Inside);
    }
    let opened_at = popup.with("opened_at");
    let anchor = if open { ui.data(|d| d.get_temp::<Rect>(opened_at)) } else { None }.unwrap_or(rect);
    ui.data_mut(|d| d.insert_temp(opened_at, anchor));
    let shown = egui::Popup::menu(&swatch).id(popup).anchor(anchor).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
        ui.spacing_mut().slider_width = 275.0;
        egui::color_picker::color_picker_color32(ui, color, alpha)
    });
    if shown.is_some_and(|s| s.inner) {
        swatch.mark_changed();
    }
    swatch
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

/// The ready-made looks, each with its background, panel, text and accent in the mode on show.
fn look_picker(app: &mut SoundApp, ui: &mut egui::Ui) {
    const SHOWN: [ColorToken; 4] = [ColorToken::SurfaceBackground, ColorToken::SurfacePanel, ColorToken::TextNormal, ColorToken::AccentIndicator];
    const SWATCH: f32 = 12.0;
    let mode = crate::look::showing();
    let own = crate::theme::builtin_tokens(mode);
    let current = crate::look::chosen_look(app);
    let choices = crate::look::look_choices(app);
    // Only "Custom" is our word; the others are names.
    let shown = |id: &str, name: &'static str| if id == "custom" { text(name) } else { name };
    // What a reset left of a look still goes by its name.
    let left_of = || crate::look::taken_from(app).map_or(text("Custom"), |preset| preset.name);
    let selected = choices.iter().find(|(id, ..)| Some(*id) == current).map_or_else(left_of, |&(id, name, _)| shown(id, name));
    let mut chosen = None;
    let list = egui::ComboBox::from_label(text("Look")).width(230.0).selected_text(selected).show_ui(ui, |ui| {
        // Room for the longest name beside the colours.
        let name_width = |&(id, name, _): &(&str, &'static str, _)| {
            let name = egui::WidgetText::from(shown(id, name));
            name.into_galley(ui, Some(egui::TextWrapMode::Extend), f32::INFINITY, egui::TextStyle::Button).size().x
        };
        let widest = choices.iter().map(name_width).fold(0.0, f32::max);
        ui.set_min_width(widest + SHOWN.len() as f32 * (SWATCH + 4.0) + 24.0);
        for &(id, name, look) in &choices {
            let row = ui.selectable_label(current == Some(id), shown(id, name));
            for (i, token) in SHOWN.into_iter().rev().enumerate() {
                let at = row.rect.right_center() - vec2(4.0 + SWATCH / 2.0 + i as f32 * (SWATCH + 4.0), 0.0);
                let swatch = Rect::from_center_size(at, egui::Vec2::splat(SWATCH));
                let edge = Stroke::new(1.0, crate::theme::control_edge(ui.visuals()));
                if let Some(color) = look.color(mode, token).or_else(|| token_color(&own, token)) {
                    ui.painter().rect(swatch, 2.0, color, edge, StrokeKind::Inside);
                }
            }
            if row.clicked() {
                chosen = Some((id, shown(id, name)));
            }
        }
    });
    // One set only: changing a ready-made look and then choosing another replaces the colours kept before.
    list.response.on_hover_text(text("Custom is the last set of colors of your own."));
    // Colours of your own that are offered back stay as shown: one typed for the look in force would replace them first.
    if let Some((id, name)) = chosen
        && ((id == "custom" && current != Some(id)) || commit_drafts(app, ui.ctx()))
    {
        let result = app.run("ui.theme.look", json!({"id": id}));
        report(app, ui.ctx(), result, &crate::localized_format!("Look: {}", name));
    }
}

/// The settings the window had before it had sections: interface scale, reduce visual effects, language, theme and
/// auto-update configuration. Each control carries its own visible label, which is also its accessible name.
fn general_settings(app: &mut SoundApp, ui: &mut egui::Ui) {
    look_picker(app, ui);
    let language = app.ui.language;
    let mut scale = app.extra.ui_scale;
    let slider = crate::widgets::add_slider(
        ui,
        egui::Slider::new(&mut scale, 0.75..=1.5).step_by(0.05).custom_formatter(|v, _| format!("{:.0} %", v * 100.0)).text(text("Interface scale")),
    );
    if slider.changed() {
        let _ = app.run("ui.interface_scale", json!({"scale": scale}));
    }
    let mut chosen_effects = None;
    crate::controls::Picker::from_label(text("Reduce visual effects")).selected_text(text(app.ui.reduce_visual_effects.label())).show_ui(ui, |ui| {
        for mode in crate::preferences::ReduceVisualEffects::ALL {
            if ui.choice(app.ui.reduce_visual_effects == mode, text(mode.label())).clicked() {
                chosen_effects = Some(mode);
            }
        }
    });
    if let Some(mode) = chosen_effects {
        let _ = app.run("ui.reduce_visual_effects", json!({"mode": mode.id()}));
    }
    let mut selected_language = None;
    crate::controls::Picker::from_label(text("Language")).selected_text(text(language.native_name())).show_ui(ui, |ui| {
        for choice in crate::localization::Language::ALL {
            if ui.choice(language == choice, text(choice.native_name())).clicked() {
                selected_language = Some(choice);
            }
        }
    });
    if let Some(choice) = selected_language {
        let _ = app.run("ui.language", json!({"language": choice.id()}));
    }
    let mut chosen = None;
    crate::controls::Picker::from_label(text("Theme")).selected_text(text(app.ui.theme.label())).show_ui(ui, |ui| {
        for mode in crate::theme::ThemeMode::ALL {
            if ui.choice(app.ui.theme == mode, text(mode.label())).clicked() {
                chosen = Some(mode);
            }
        }
    });
    if let Some(mode) = chosen {
        let _ = app.run("ui.theme", json!({"mode": mode.id()}));
    }
    let mut layout = None;
    let choice = egui::ComboBox::from_label(text("Insert slots")).selected_text(text(app.ui.insert_slots.label())).show_ui(ui, |ui| {
        for choice in crate::mix_window::InsertLayout::ALL {
            if ui.selectable_label(app.ui.insert_slots == choice, text(choice.label())).clicked() {
                layout = Some(choice);
            }
        }
    });
    choice.response.on_hover_text(text(
        "The list scrolls when a track has more plugins than fit. Its size follows the insert sections shown in the View menu: ten rows in the Mix window for two sections or more, and a column for each in the Edit window.",
    ));
    if let Some(layout) = layout {
        let _ = app.run("ui.insert_slots", json!({"layout": layout.id()}));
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
    p.text(pill.center(), Align2::CENTER_CENTER, text("Accent"), regular(9.0), t.on_selection);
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

/// The Tracks list, where Selected rows shows, beside the track headers, where the selected
/// track has its name plate lit.
fn preview_edit(p: &egui::Painter, r: Rect, t: &Tokens) {
    let track = |i: usize| crate::localized_format!("Track {}", i + 1);
    let list = Rect::from_min_size(r.min, vec2(74.0, r.height()));
    p.rect_filled(list, 0.0, t.panel_bg);
    for i in 0..3 {
        let row = Rect::from_min_size(pos2(list.min.x, list.min.y + 18.0 * i as f32), vec2(list.width(), 18.0));
        if i == 1 {
            p.rect_filled(row, 0.0, t.row_selected);
        }
        p.text(
            pos2(row.min.x + 6.0, row.center().y),
            Align2::LEFT_CENTER,
            track(i),
            regular(10.0),
            if i == 1 { t.on_row(t.text, 4.5) } else { t.text },
        );
    }
    let r = Rect::from_min_max(pos2(list.max.x + 6.0, r.min.y), r.max);
    let header_w = 84.0;
    let rows = 3;
    let row_h = r.height() / rows as f32;
    for i in 0..rows {
        let row = Rect::from_min_size(pos2(r.min.x, r.min.y + row_h * i as f32), vec2(r.width(), row_h));
        let selected = i == 1;
        let header = Rect::from_min_size(row.min, vec2(header_w, row_h - 1.0));
        let lane = Rect::from_min_max(pos2(header.max.x + 1.0, row.min.y), pos2(row.max.x, row.max.y - 1.0));
        p.rect_filled(header, 0.0, t.track_head);
        p.rect_filled(lane, 0.0, t.playlist_bg);
        if selected {
            let plate = Rect::from_center_size(header.center(), vec2(header_w - 6.0, 15.0));
            p.rect(plate, CornerRadius::ZERO, t.name_field_sel, Stroke::new(1.0, t.border), StrokeKind::Inside);
        }
        p.text(
            pos2(header.min.x + 6.0, header.center().y),
            Align2::LEFT_CENTER,
            track(i),
            regular(10.0),
            if selected { t.name_sel_text } else { t.text },
        );
        p.line_segment([pos2(r.min.x, row.max.y - 0.5), pos2(r.max.x, row.max.y - 0.5)], Stroke::new(1.0, t.border));
    }
    let lanes = Rect::from_min_max(pos2(r.min.x + header_w + 1.0, r.min.y), r.max);
    let mut x = lanes.min.x + 24.0;
    while x < lanes.max.x {
        p.line_segment(
            [pos2(x, lanes.min.y), pos2(x, lanes.max.y)],
            Stroke::new(1.0, crate::edit_window::clips::grid_veil(t.grid_line, t.playlist_bg)),
        );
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
    use egui::accesskit::Role;
    use egui_kittest::Harness;
    use egui_kittest::kittest::{NodeT as _, Queryable as _};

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

    #[test]
    fn a_color_being_typed_does_not_reach_the_look_a_command_chooses() {
        let _palette = lock_test_palette();
        let _builtin = BuiltinAfter;
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        app.run("ui.theme.color", json!({"token": "accent.solid", "color": "#c04000", "mode": "dark"})).unwrap();
        let ours = app.ui.custom_look.clone();
        let panel = (DraftMode::Dark, ColorToken::SurfacePanel.path());
        app.extra.look.drafts.insert(panel, "#123456".into());
        assert!(app.run("ui.theme.look", json!({"id": "nowhere"})).is_err());
        assert!(app.extra.look.drafts.contains_key(&panel), "a refused choice leaves the field alone");
        app.run("ui.theme.look", json!({"id": "craft.nord"})).unwrap();
        assert_eq!(crate::look::chosen_look(&app), Some("craft.nord"));
        assert!(app.extra.look.drafts.is_empty());
        app.run("ui.theme.look", json!({"id": "custom"})).unwrap();
        assert_eq!(app.ui.custom_look, ours);
    }

    #[test]
    fn a_color_being_typed_does_not_reach_colors_that_ui_set_puts_in_force() {
        let _palette = lock_test_palette();
        let _builtin = BuiltinAfter;
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        let panel = (DraftMode::Dark, ColorToken::SurfacePanel.path());
        app.extra.look.drafts.insert(panel, "#123456".into());
        // Colours that stay as they are leave the field alone.
        app.run("ui.set", json!({"custom_look": app.ui.custom_look.clone()})).unwrap();
        assert!(app.extra.look.drafts.contains_key(&panel));
        let mut other = app.ui.custom_look.clone();
        other.set(Mode::Dark, ColorToken::AccentIndicator, Some(egui::Color32::from_rgb(1, 2, 3)));
        app.run("ui.set", json!({"custom_look": other})).unwrap();
        assert!(app.extra.look.drafts.is_empty());
    }

    /// The app with the window open, and the palette held by the caller for the whole test: other tests change the mode.
    fn customization_window(mut app: SoundApp) -> Harness<'static, SoundApp> {
        app.extra.show_ui_customization = true;
        if app.extra.look.section.is_none() {
            app.extra.look.section = Some(0);
        }
        let mut h = Harness::builder()
            .with_context_setup(crate::framework::install_headless)
            .with_size(vec2(1600.0, 1000.0))
            .with_pixels_per_point(1.0)
            .build_ui_state(
                |ui, app: &mut SoundApp| {
                    let ctx = ui.ctx().clone();
                    app.logic(&ctx);
                    app.ui(ui);
                },
                app,
            );
        h.run_steps(4);
        h
    }

    fn confirm_reset(h: &mut Harness<'_, SoundApp>) {
        h.run_steps(3);
        h.get_by_role_and_label(Role::Button, "Reset appearance").click();
        h.run_steps(3);
    }

    /// An app whose Dark and Light looks each have their own Panels and Track lanes colors.
    fn both_modes_customized() -> SoundApp {
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
        for (mode, color) in [("dark", "#203040"), ("light", "#d0e0f0")] {
            for token in ["surface.panel", "surface.lane"] {
                app.run("ui.theme.color", json!({"token": token, "color": color, "mode": mode})).unwrap();
            }
        }
        app
    }

    #[test]
    fn basic_adjustments_open_first_and_reset_only_the_named_setting() {
        let _palette = lock_test_palette();
        let _builtin = BuiltinAfter;
        let mut app = both_modes_customized();
        let opened = app.run("window.ui_customization", json!({"value": true})).unwrap();
        assert_eq!(opened["section"], "basics");
        app.run("ui.theme.adjust", json!({"setting": "custom_appearance", "value": true})).unwrap();
        let default_grid = app.run("ui.theme.adjust", json!({"setting": "grid_opacity"})).unwrap();
        let default_color = app.run("ui.theme.adjust", json!({"setting": "grid_color"})).unwrap();
        app.run("ui.theme.adjust", json!({"setting": "grid_color", "value": "#1294c0"})).unwrap();
        for (setting, value) in [("grid_opacity", 12), ("timeline_mix", 34)] {
            app.run("ui.theme.adjust", json!({"setting": setting, "value": value})).unwrap();
        }
        let layout = serde_json::to_value(&app.ui).unwrap();
        app.ui = serde_json::from_value(layout).unwrap();
        let mut h = customization_window(app);
        h.get_by_label("Basic adjustments").click();
        h.run_steps(3);
        let tint = h.get_by_role_and_label(Role::Slider, "Timeline tint").rect();
        let folder_only = h.get_by_role_and_label(Role::CheckBox, "Use folder colors only").rect();
        let overlay = h.get_by_role_and_label(Role::ColorWell, "Timeline overlay color").rect();
        assert!(tint.center().y < folder_only.center().y && folder_only.center().y < overlay.center().y);
        let grid_color = h.get_by_role_and_label(Role::ColorWell, "Grid color").rect();
        let bars = h.get_by_role_and_label(Role::Slider, "Bar line visibility").rect();
        assert!(grid_color.center().y > bars.center().y);
        h.get_by_role_and_label(Role::Button, "Reset, Grid color").click();
        h.run_steps(3);
        assert_eq!(h.state_mut().run("ui.theme.adjust", json!({"setting": "grid_color"})).unwrap(), default_color);
        assert_eq!(h.state_mut().run("ui.theme.adjust", json!({"setting": "grid_opacity"})).unwrap()["value"], 12);
        h.get_by_role_and_label(Role::Button, "Reset, Grid line visibility").click();
        h.run_steps(3);
        let app = h.state_mut();
        assert_eq!(app.run("ui.theme.adjust", json!({"setting": "grid_opacity"})).unwrap(), default_grid);
        assert_eq!(app.run("ui.theme.adjust", json!({"setting": "timeline_mix"})).unwrap()["value"], 34);
        app.run("ui.theme.adjust", json!({"setting": "insert_tint", "value": 72})).unwrap();
        app.ui.waveform_appearance = serde_json::from_value(json!({"original": true, "zoom": {"mode": "Coarse"}})).unwrap();
        h.run_steps(2);
        let before = serde_json::to_value(&h.state().ui).unwrap();
        h.get_by_role_and_label(Role::Button, "Reset all").click();
        h.run_steps(3);
        h.get_by_role_and_label(Role::Button, "Cancel").click();
        h.run_steps(3);
        let after = serde_json::to_value(&h.state().ui).unwrap();
        for key in ["custom_look", "theme_adjustments", "waveform_appearance", "kept_look"] {
            assert_eq!(before[key], after[key], "{key} survives Cancel");
        }
        h.get_by_role_and_label(Role::Button, "Reset all").click();
        confirm_reset(&mut h);
        let app = h.state_mut();
        assert_eq!(app.ui.custom_look, Default::default());
        assert_eq!(app.run("ui.theme.adjust", json!({"setting": "insert_tint"})).unwrap()["custom"], false);
        assert_eq!(
            serde_json::to_value(&app.ui.waveform_appearance).unwrap(),
            serde_json::to_value(crate::waveform_appearance::WaveformAppearance::default()).unwrap()
        );
    }

    #[test]
    fn appearance_menu_raises_an_open_window() {
        let _palette = lock_test_palette();
        let _builtin = BuiltinAfter;
        let mut app = both_modes_customized();
        for _ in 0..2 {
            crate::menus::invoke_menu(&mut app, "window.ui_customization", "Window > UI Customization");
            assert!(app.extra.show_ui_customization && app.extra.look.raise);
            app.extra.look.raise = false;
        }
        app.run("window.ui_customization", json!({"value":false})).unwrap();
        assert!(!app.extra.show_ui_customization);
    }
    #[test]
    fn waveform_controls_switch_renderers_without_changing_theme_colors() {
        let _palette = lock_test_palette();
        let _builtin = BuiltinAfter;
        let mut app = both_modes_customized();
        app.run("window.ui_customization", json!({"value":true,"section":"edit"})).unwrap();
        let colors = serde_json::to_value(&app.ui.custom_look).unwrap();
        let mut h = customization_window(app);
        h.get_by_label("Waveform Appearance").click();
        h.run_steps(5);
        for expected in [true, false] {
            h.get_by_role_and_label(Role::CheckBox, "Use Original Rendering").click();
            h.run_steps(3);
            assert_eq!(h.state().ui.waveform_appearance.render_style().is_some(), expected);
            assert!(h.state().ui.waveform_appearance.appearance().is_none());
            assert_eq!(serde_json::to_value(&h.state().ui.custom_look).unwrap(), colors);
        }
    }

    #[test]
    fn reset_section_keeps_the_other_mode_and_reset_all_clears_both() {
        let _palette = lock_test_palette();
        let _builtin = BuiltinAfter;
        for button in ["Reset section", "Reset all"] {
            for (shown, on_show_is_dark) in [("dark", true), ("light", false)] {
                let mut app = both_modes_customized();
                app.run("ui.theme", json!({"mode": shown})).unwrap();
                let before = app.ui.custom_look.clone();
                let mut h = customization_window(app);
                // Repeating either reset does not change its scope.
                for _ in 0..2 {
                    h.get_by_role_and_label(Role::Button, button).click();
                    if button == "Reset all" {
                        confirm_reset(&mut h);
                    } else {
                        h.run_steps(3);
                    }
                }
                let look = &h.state().ui.custom_look;
                let (cleared, kept, kept_before) =
                    if on_show_is_dark { (&look.dark, &look.light, &before.light) } else { (&look.light, &look.dark, &before.dark) };
                assert!(!cleared.contains_key("surface.panel"), "{button} in {shown} clears that mode's Panels");
                assert_eq!(cleared.is_empty(), button == "Reset all", "{button} in {shown}: only Reset all reaches the other section");
                if button == "Reset all" {
                    assert!(kept.is_empty(), "Reset all clears the other mode's colors too");
                } else {
                    assert_eq!(kept, kept_before, "Reset section keeps the other mode's colors");
                }
            }
        }
    }

    #[test]
    fn a_look_is_chosen_from_the_list_and_your_own_colors_come_back() {
        let _palette = lock_test_palette();
        let _builtin = BuiltinAfter;
        let mut app = both_modes_customized();
        app.run("ui.theme", json!({"mode": "dark"})).unwrap();
        let ours = app.ui.custom_look.clone();
        let mut h = customization_window(app);
        let choose = |h: &mut Harness<'_, SoundApp>, name: &str| {
            h.get_by_role_and_label(Role::ComboBox, "Look").scroll_to_me();
            h.run_steps(3);
            h.get_by_role_and_label(Role::ComboBox, "Look").click();
            h.run_steps(3);
            // The menu bar has a "SoundCraft" of its own, left of the window.
            let left = h.get_by_role_and_label(Role::ComboBox, "Look").rect().left() - 20.0;
            h.query_all_by_role_and_label(Role::Button, name).find(|n| n.rect().left() >= left).unwrap().scroll_to_me();
            h.run_steps(3);
            h.query_all_by_role_and_label(Role::Button, name).find(|n| n.rect().left() >= left).unwrap().click();
            h.run_steps(3);
        };
        choose(&mut h, "Nord");
        let nord = &crate::look::PRESETS.iter().find(|p| p.name == "Nord").unwrap().look;
        assert_ne!(*nord, ours);
        assert_eq!(h.state().ui.custom_look, *nord, "choosing a look puts its colors in force");
        choose(&mut h, "SoundCraft");
        assert_eq!(h.state().ui.custom_look, Default::default());
        // Typed for SoundCraft's look and not entered.
        h.state_mut().extra.look.drafts.insert((DraftMode::Dark, ColorToken::SurfacePanel.path()), "#123456".into());
        choose(&mut h, "Custom");
        assert_eq!(h.state().ui.custom_look, ours, "a color typed for another look does not replace yours");
        choose(&mut h, "Graphite");
        h.state_mut().run("ui.theme.reset", json!({"mode": "dark"})).unwrap();
        h.run_steps(3);
        let says = h.get_by_role_and_label(Role::ComboBox, "Look").value();
        assert_eq!(says.as_deref(), Some("Graphite"), "your own colors are not the ones in force");
    }

    #[test]
    fn a_reset_button_says_when_it_also_resets_settings() {
        let _palette = lock_test_palette();
        let _builtin = BuiltinAfter;
        for section in ["general", "edit"] {
            for button in ["Reset section", "Reset all"] {
                let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
                app.run("ui.reduce_visual_effects", json!({"mode": "always"})).unwrap();
                app.run("ui.insert_slots", json!({"layout": "list"})).unwrap();
                app.run("window.ui_customization", json!({"value": true, "section": section})).unwrap();
                let before = app.ui.reduce_visual_effects;
                let mut h = customization_window(app);
                h.get_by_role_and_label(Role::Button, button).hover();
                h.run_steps(60);
                let says = ["Reduce visual effects", "Insert slots"]
                    .map(|name| h.query_all_by_role(Role::Tooltip).any(|tip| tip.query_all_by_label_contains(name).count() > 0));
                h.get_by_role_and_label(Role::Button, button).click();
                if button == "Reset all" {
                    confirm_reset(&mut h);
                } else {
                    h.run_steps(3);
                }
                let resets = h.state().ui.reduce_visual_effects != before;
                assert_eq!(h.state().ui.insert_slots == crate::mix_window::InsertLayout::Sections, resets, "{button} in {section}: both settings");
                assert_eq!(says, [resets; 2], "{button} in {section}: the tooltip must say whether it resets settings too");
                assert_eq!(resets, section == "general" || button == "Reset all", "{button} in {section}");
            }
        }
    }

    #[test]
    fn a_warning_that_appears_keeps_the_open_picker_and_the_focus() {
        let _palette = lock_test_palette();
        let _builtin = BuiltinAfter;
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
        app.run("ui.theme", json!({"mode": "dark"})).unwrap();
        let mut h = customization_window(app);
        // A dark Text warns under Window background too, which comes first, so the Text row moves down.
        let set_text = |h: &mut Harness<'_, SoundApp>, color: &str| {
            h.state_mut().run("ui.theme.color", json!({"token": "text.normal", "color": color, "mode": "dark"})).unwrap();
            h.run_steps(3);
        };
        let warned = |h: &Harness<'_, SoundApp>| h.query_all_by_label_contains("Low contrast with Text").count() > 0;

        h.get_by_label("Text color").scroll_to_me();
        h.run_steps(3);
        h.get_by_label("Text color").click();
        h.run_steps(3);
        assert!(egui::Popup::is_any_open(&h.ctx), "the swatch opens its picker");
        assert!(!warned(&h));
        set_text(&mut h, "#3a3a3c");
        assert!(warned(&h), "the dark Text is warned about");
        assert!(egui::Popup::is_any_open(&h.ctx), "the warning must not close the picker");
        set_text(&mut h, "#e6e6e6");
        assert!(!warned(&h) && egui::Popup::is_any_open(&h.ctx), "nor must a warning that goes away");

        h.key_press(egui::Key::Escape);
        h.run_steps(3);
        h.get_by_label("Text, hex color").focus();
        h.run_steps(3);
        set_text(&mut h, "#3a3a3c");
        assert!(h.get_by_label("Text, hex color").is_focused(), "the warning must not take the focus from the field");
    }

    /// A swatch in the panel's own colour, which only its outline shows, at rest and with the keyboard on it.
    #[test]
    fn a_swatch_stands_out_from_a_panel_of_its_own_color_and_shows_the_focus() {
        let _palette = lock_test_palette();
        let _builtin = BuiltinAfter;
        for light in [false, true] {
            let ctx = egui::Context::default();
            crate::theme::apply(&ctx, light);
            let panel = Tokens::current().panel_bg;
            let edge = |focus: bool| {
                let mut edge = None;
                for _ in 0..2 {
                    let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                        let swatch = color_swatch(ui, &mut panel.clone(), egui::color_picker::Alpha::Opaque);
                        if focus {
                            swatch.request_focus();
                        }
                    });
                    out.textures_delta.clear();
                    edge = out.shapes.iter().find_map(|s| match &s.shape {
                        egui::Shape::Rect(r) if r.stroke.color.a() > 0 => Some(r.stroke.color),
                        _ => None,
                    });
                }
                edge.expect("the swatch's outline")
            };
            let (rest, focused) = (edge(false), edge(true));
            for (state, color) in [("at rest", rest), ("focused", focused)] {
                let ratio = crate::theme::contrast_ratio(color, panel);
                assert!(ratio >= 3.0, "{state}, light {light}: {ratio:.2}");
            }
            assert_ne!(rest, focused, "light {light}: the focus must show");
        }
    }

    #[test]
    fn dragging_in_the_picker_across_a_warning_follows_the_pointer() {
        let _palette = lock_test_palette();
        let _builtin = BuiltinAfter;
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
        app.run("ui.theme", json!({"mode": "dark"})).unwrap();
        let mut h = customization_window(app);
        h.get_by_label("Text color").scroll_to_me();
        h.run_steps(3);
        h.get_by_label("Text color").click();
        h.run_steps(3);
        // The field of shades starts under the copy button's row and the color itself.
        let copy = |h: &Harness<'_, SoundApp>| h.get_by_label("📋").rect();
        let opened_at = copy(&h);
        let x = opened_at.left();
        let (from, to) = (opened_at.bottom() + 40.0, opened_at.bottom() + 240.0);
        h.drag_at(pos2(x, from));
        h.step();
        let brightness = |h: &Harness<'_, SoundApp>| {
            let look = &h.state().ui.custom_look;
            look.color(Mode::Dark, ColorToken::TextNormal).map(|c| c.r())
        };
        let mut last = None;
        for i in 1..=40 {
            h.hover_at(pos2(x, from + (to - from) * i as f32 / 40.0));
            h.run_steps(2);
            assert_eq!(copy(&h), opened_at, "step {i}: the picker must not move under the pointer");
            let now = brightness(&h);
            assert!(last.is_none() || now < last, "step {i}: moving down must darken the color ({last:?} to {now:?})");
            last = now;
        }
        assert!(h.query_all_by_label_contains("Low contrast with Text").count() > 0, "the drag crossed the threshold");
        h.drop_at(pos2(x, to));
        h.run_steps(2);
        assert!(egui::Popup::is_any_open(&h.ctx), "letting go keeps the picker open");
    }

    #[test]
    fn the_picker_offers_no_color_the_look_cannot_hold() {
        let _palette = lock_test_palette();
        let _builtin = BuiltinAfter;
        for (section, color, translucent) in [("general", "Text", true), ("general", "Panels", false), ("edit", "Grid lines", true)] {
            let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
            app.run("window.ui_customization", json!({"section": section})).unwrap();
            let mut h = customization_window(app);
            let swatch = format!("{color} color");
            h.get_by_label(&swatch).scroll_to_me();
            h.run_steps(3);
            h.get_by_label(&swatch).click();
            h.run_steps(3);
            let picker = h.get_by_label("📋").rect();
            assert!(h.query_by_label("Additive").is_none(), "{color}: an additive color can't be saved");
            // The numbers beside the copy button: red, green, blue, and how opaque only where that can change.
            let numbers = h.query_all_by_role(Role::SpinButton).filter(|n| n.rect().y_range().contains(picker.center().y)).count();
            assert_eq!(numbers, if translucent { 4 } else { 3 }, "{color}");
        }
    }

    /// The color the text `words` is painted in inside `within`, and the fill of the smallest filled box around it.
    fn ink_and_fill(h: &Harness<'_, SoundApp>, words: &str, within: egui::Rect) -> (egui::Color32, egui::Color32) {
        fn walk<'a>(shape: &'a egui::Shape, out: &mut Vec<&'a egui::Shape>) {
            match shape {
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                s => out.push(s),
            }
        }
        let mut shapes = vec![];
        h.output().shapes.iter().for_each(|s| walk(&s.shape, &mut shapes));
        let (at, text) = shapes
            .iter()
            .enumerate()
            .find_map(|(i, s)| match s {
                egui::Shape::Text(t) if t.galley.text() == words && within.expand(2.0).contains_rect(t.visual_bounding_rect()) => Some((i, t)),
                _ => None,
            })
            .unwrap_or_else(|| panic!("`{words}` is not painted"));
        let ink = text.override_text_color.unwrap_or_else(|| {
            let own = text.galley.job.sections[0].format.color;
            if own == egui::Color32::PLACEHOLDER { text.fallback_color } else { own }
        });
        let center = text.visual_bounding_rect().center();
        // The last opaque box painted under the text is what it is read against.
        let fill = shapes[..at]
            .iter()
            .rev()
            .find_map(|s| match s {
                egui::Shape::Rect(r) if r.fill.is_opaque() && r.rect.contains(center) => Some(r.fill),
                _ => None,
            })
            .expect("a fill under the text");
        (ink, fill)
    }

    fn assert_reads(h: &Harness<'_, SoundApp>, words: &str, within: egui::Rect) {
        let (ink, fill) = ink_and_fill(h, words, within);
        let ratio = crate::theme::contrast_ratio(ink, fill);
        assert!(ratio >= 4.5, "`{words}` must read on what is under it: {ink:?} on {fill:?} is {ratio:.2} to 1");
    }

    #[test]
    fn no_text_or_panel_color_hides_the_way_back() {
        let _palette = lock_test_palette();
        let _builtin = BuiltinAfter;
        let services = Services { pick_open: Some(Box::new(|_, _| None)), pick_save: Some(Box::new(|_, _| None)), ..Services::default() };
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, services);
        app.run("window.ui_customization", json!({"section": "edit"})).unwrap();
        app.run("ui.theme.color", json!({"token": "surface.lane", "color": "#203040", "mode": "dark"})).unwrap();
        let mut h = customization_window(app);
        // Text in the buttons' own fill, then text and panels alike.
        for (text, panel) in [("#3a3a3c", None), ("#202020", Some("#202020")), ("#ffffff", Some("#ffffff"))] {
            for (token, color) in [("text.normal", Some(text)), ("surface.panel", panel)] {
                h.state_mut().run("ui.theme.color", json!({"token": token, "color": color, "mode": "dark"})).unwrap();
            }
            h.run_steps(4);
            for button in ["Import…", "Export…", "Reset section", "Reset all", "Reset, Track lanes color"] {
                let rect = h.get_by_role_and_label(Role::Button, button).rect();
                assert_reads(&h, button.split(',').next().unwrap(), rect);
            }
            let field = h.get_by_label("Track lanes, hex color").rect();
            let row = egui::Rect::from_x_y_ranges(field.left() - 250.0..=field.left(), field.y_range());
            assert_reads(&h, "Track lanes", row);
        }
    }

    #[test]
    fn the_selected_sidebar_entry_reads_in_every_look() {
        let _palette = lock_test_palette();
        let _builtin = BuiltinAfter;
        let mut h = customization_window(SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default()));
        for mode in ["dark", "light"] {
            h.state_mut().run("ui.theme", json!({"mode": mode})).unwrap();
            for accent in [None, Some("#101010"), Some("#f0f0f0")] {
                h.state_mut().run("ui.theme.color", json!({"token": "accent.solid", "color": accent, "mode": mode})).unwrap();
                h.run_steps(3);
                let entry = h.get_by_role_and_label(Role::Button, "General").rect();
                assert_reads(&h, "General", entry);
            }
        }
    }

    #[test]
    fn a_refused_import_is_said_where_it_shows_without_scrolling() {
        let _palette = lock_test_palette();
        let _builtin = BuiltinAfter;
        let services = Services { pick_open: Some(Box::new(|_, _| Some("no such look.json".into()))), ..Services::default() };
        let mut h = customization_window(SoundApp::new(soundcraft_engine::demo::demo_engine(), None, services));
        let edge = |h: &Harness<'_, SoundApp>| h.get_by_role_and_label(Role::Button, "Reset all").rect().right_bottom();
        let before = edge(&h);
        h.get_by_role_and_label(Role::Button, "Import…").click();
        h.run_steps(4);
        let refusal = h.get_by_label_contains("Not applied").rect();
        let import = h.get_by_role_and_label(Role::Button, "Import…").rect();
        assert!(
            refusal.bottom() <= import.top() && import.top() - refusal.bottom() < import.height(),
            "{refusal:?} must stand right above {import:?}"
        );
        assert_eq!(edge(&h), before, "and the window must keep its size");
    }

    #[test]
    fn import_and_export_are_off_only_without_a_file_chooser() {
        let _palette = lock_test_palette();
        let _builtin = BuiltinAfter;
        let picking = Services { pick_open: Some(Box::new(|_, _| None)), pick_save: Some(Box::new(|_, _| None)), ..Services::default() };
        for (services, off) in [(Services::default(), true), (picking, false)] {
            let h = customization_window(SoundApp::new(soundcraft_engine::demo::demo_engine(), None, services));
            for button in ["Import…", "Export…"] {
                assert_eq!(h.get_by_role_and_label(Role::Button, button).accesskit_node().is_disabled(), off, "{button}");
            }
        }
    }

    #[test]
    fn a_selected_track_and_an_active_group_read_in_the_classic_look() {
        let _palette = lock_test_palette();
        let _builtin = BuiltinAfter;
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
        let first = app.engine.session().tracks[0].clone();
        app.run("track.group", json!({"name": "Rhythm", "tracks": [first.id.0]})).unwrap();
        app.run("edit.select", json!({"tracks": [first.id.0], "exact": true})).unwrap();
        app.run("ui.theme.look", json!({"id": "craft.classic"})).unwrap();
        let mut h = customization_window(app);
        h.state_mut().extra.show_ui_customization = false;
        for mode in ["light", "dark"] {
            h.state_mut().run("ui.theme", json!({"mode": mode})).unwrap();
            h.run_steps(4);
            let row = crate::theme::Tokens::current().row_selected;
            for (role, name) in [(Role::Button, first.name.as_str()), (Role::CheckBox, "Rhythm")] {
                let rect = h.get_by_role_and_label(role, name).rect();
                assert_eq!(ink_and_fill(&h, name, rect).1, row, "{mode}: `{name}` is on a selected row");
                assert_reads(&h, name, rect);
            }
        }
    }

    #[test]
    fn the_edit_preview_shows_selected_rows_in_the_list_and_not_on_the_track_header() {
        let _palette = lock_test_palette();
        let _builtin = BuiltinAfter;
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
        app.run("window.ui_customization", json!({"section": "edit"})).unwrap();
        app.run("ui.theme.color", json!({"token": "state.selected", "color": "#a02060", "mode": "dark"})).unwrap();
        let h = customization_window(app);
        let preview = h.get_by_label("Preview of Edit window").rect();
        let list = egui::Rect::from_min_max(preview.min, pos2(preview.left() + 82.0, preview.bottom()));
        let tracks = egui::Rect::from_min_max(pos2(list.right(), preview.top()), preview.max);
        let custom = egui::Color32::from_rgb(0xa0, 0x20, 0x60);
        assert_eq!(ink_and_fill(&h, "Track 2", list).1, custom, "the Tracks list uses Selected rows");
        assert_ne!(ink_and_fill(&h, "Track 2", tracks).1, custom, "the selected track's header does not");
    }
}
