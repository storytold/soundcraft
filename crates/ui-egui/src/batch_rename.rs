//! Batch track and clip naming controls; all planning and mutation live in engine commands.

use crate::SoundApp;
use crate::controls::EditorUi as _;
use crate::dialogs::Dialog;
use crate::localization::{error_text, text};
use crate::theme::Tokens;
use serde_json::{Value, json};
use soundcraft_engine::Engine;
use soundcraft_model::{ClipId, TrackId};
use std::collections::HashSet;

/// Preview rows drawn at most for clips: a batch can hold tens of thousands of them. Names that stop the batch come first.
/// A batch of tracks holds at most 4,096, and every one is drawn.
const MAX_SHOWN_CLIPS: usize = 500;

/// What a batch names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Target {
    Tracks,
    Clips,
}

impl Target {
    fn command(self) -> &'static str {
        match self {
            Self::Tracks => "track.batch_rename",
            Self::Clips => "clip.batch_rename",
        }
    }

    /// How many preview rows the window draws at most.
    fn max_shown(self) -> usize {
        match self {
            Self::Tracks => usize::MAX,
            Self::Clips => MAX_SHOWN_CLIPS,
        }
    }

    fn preview_command(self) -> &'static str {
        match self {
            Self::Tracks => "track.batch_rename_preview",
            Self::Clips => "clip.batch_rename_preview",
        }
    }
}

#[derive(Debug, Clone)]
pub struct BatchRename {
    target: Target,
    ids: Vec<u64>,
    revision: u64,
    replace: bool,
    clear: bool,
    find: String,
    replacement: String,
    trim: bool,
    beginning: u64,
    end: u64,
    add: bool,
    prefix: String,
    suffix: String,
    numbering: bool,
    at_end: bool,
    start: u64,
    increment: u64,
    places: usize,
    separator: String,
    preview_params: Value,
    preview: Value,
    /// The preview rows drawn, and the first name error: found once per preview, not every frame.
    shown: Vec<usize>,
    row_error: String,
    error: String,
    announced_error: String,
}

impl BatchRename {
    pub fn new(e: &Engine) -> Option<Self> {
        let s = e.session();
        let tracks: Vec<_> = s.tracks.iter().filter(|t| s.edit.selected_tracks.contains(&t.id)).take(4097).map(|t| t.id.0).collect();
        if tracks.is_empty() || tracks.len() > 4096 {
            return None;
        }
        Some(Self::with_targets(e, Target::Tracks, tracks))
    }

    /// For the `clips` still in the session; None when there are none. The command numbers them in its own order.
    pub fn for_clips(e: &Engine, clips: &[ClipId]) -> Option<Self> {
        let wanted: HashSet<ClipId> = clips.iter().copied().collect();
        let ids: Vec<_> = e.session().tracks.iter().flat_map(|t| t.clips()).filter(|c| wanted.contains(&c.id)).map(|c| c.id.0).collect();
        (!ids.is_empty()).then(|| Self::with_targets(e, Target::Clips, ids))
    }

    fn with_targets(e: &Engine, target: Target, ids: Vec<u64>) -> Self {
        Self {
            target,
            ids,
            revision: e.revision,
            replace: false,
            clear: false,
            find: String::new(),
            replacement: String::new(),
            trim: false,
            beginning: 0,
            end: 0,
            add: false,
            prefix: String::new(),
            suffix: String::new(),
            numbering: false,
            at_end: false,
            start: 1,
            increment: 1,
            places: 2,
            separator: "_".into(),
            preview_params: Value::Null,
            preview: Value::Null,
            shown: Vec::new(),
            row_error: String::new(),
            error: String::new(),
            announced_error: String::new(),
        }
    }

    pub(crate) fn is_clips(&self) -> bool {
        self.target == Target::Clips
    }

    pub(crate) fn id(&self) -> &'static str {
        match self.target {
            Target::Tracks => "batch_rename_tracks",
            Target::Clips => "batch_rename_clips",
        }
    }

    pub(crate) fn title(&self) -> &'static str {
        match self.target {
            Target::Tracks => "Batch Rename Tracks",
            Target::Clips => "Batch Rename Clips",
        }
    }

    fn params(&self) -> Value {
        let mut p = json!({"expected_revision":self.revision});
        p[if self.target == Target::Tracks { "tracks" } else { "clips" }] = json!(self.ids);
        if self.replace {
            p["replace"] = json!({"clear":self.clear,"find":self.find,"with":self.replacement});
        }
        if self.trim {
            p["trim"] = json!({"beginning":self.beginning,"end":self.end});
        }
        if self.add {
            p["add"] = json!({"prefix":self.prefix,"suffix":self.suffix});
        }
        if self.numbering {
            p["numbering"] = json!({"position":if self.at_end {"end"} else {"beginning"},"start":self.start,"increment":self.increment,"places":self.places,"separator":self.separator});
        }
        p
    }

    fn refresh(&mut self, e: &mut Engine) {
        if e.revision != self.revision {
            self.error = match self.target {
                Target::Tracks => text("Session changed. Reopen Batch Rename to review the current tracks."),
                Target::Clips => text("Session changed. Reopen Batch Rename to review the current clips."),
            }
            .into();
            self.set_preview(Value::Null);
            return;
        }
        let params = self.params();
        if params != self.preview_params {
            self.preview_params = params.clone();
            match e.execute(self.target.preview_command(), &params) {
                Ok(value) => {
                    self.set_preview(value);
                    self.error.clear();
                }
                Err(err) => {
                    self.set_preview(Value::Null);
                    self.error = err.to_string();
                }
            }
        }
    }

    fn set_preview(&mut self, preview: Value) {
        self.preview = preview;
        let rows = self.preview["rows"].as_array().map_or(&[][..], Vec::as_slice);
        let error = |i: &usize| rows.get(*i).and_then(|row| row["error"].as_str());
        self.row_error = (0..rows.len()).find_map(|i| error(&i)).unwrap_or_default().to_owned();
        // The names that keep Apply off come first, where they are seen without scrolling, then the names that change,
        // then those that stay. Each group keeps the plan's order, which numbering follows.
        let changed = |i: &usize| rows.get(*i).is_some_and(|row| row["name"] != row["old"]);
        let bad = (0..rows.len()).filter(|i| error(i).is_some());
        let renamed = (0..rows.len()).filter(|i| error(i).is_none() && changed(i));
        let kept = (0..rows.len()).filter(|i| error(i).is_none() && !changed(i));
        self.shown = bad.chain(renamed).chain(kept).take(self.target.max_shown()).collect();
    }

    /// Returns whether the dialog stays open. The modal owns pointer and keyboard focus.
    pub(crate) fn modal(&mut self, app: &mut SoundApp, ctx: &egui::Context, first_frame: bool) -> bool {
        if crate::framework::escape_pressed(ctx) {
            return false;
        }
        let result = egui::Modal::new(egui::Id::unique(self.id())).show(ctx, |ui| {
            // Leave room for the modal's own margins inside a narrow window.
            ui.set_width((ui.ctx().content_rect().width() - 32.0).clamp(230.0, 620.0));
            ui.heading(text(self.title()));
            self.show(ui, &mut app.engine, first_frame)
        });
        let (cancel, apply) = result.inner;
        if cancel {
            return false;
        }
        if let Some(params) = apply {
            match app.run(self.target.command(), params) {
                Ok(_) => return false,
                Err(err) => {
                    self.error = err;
                    self.set_preview(Value::Null);
                }
            }
        }
        self.announce_error(ctx);
        true
    }

    fn announce_error(&mut self, ctx: &egui::Context) {
        let message = if !self.error.is_empty() { error_text(&self.error) } else { row_error_text(&self.row_error) };
        if message != self.announced_error {
            if !message.is_empty() {
                craft_ui::runtime::access::announce(ctx, &message, craft_ui::runtime::access::Politeness::Polite);
            } else if !self.announced_error.is_empty() {
                let ready = self.error.is_empty() && self.preview["valid"] == true && self.preview["changed"].as_u64().unwrap_or_default() > 0;
                let note = if ready { text("Names are valid. Apply is ready.") } else { text("Names are valid.") };
                craft_ui::runtime::access::announce(ctx, note, craft_ui::runtime::access::Politeness::Polite);
            }
            self.announced_error = message;
        }
    }

    /// Returns Cancel and the captured Apply parameters, respectively.
    fn show(&mut self, ui: &mut egui::Ui, e: &mut Engine, first_frame: bool) -> (bool, Option<Value>) {
        // The stages and the preview scroll together on a short window, so Cancel and Apply stay on screen.
        let height = (ui.ctx().content_rect().height() - 160.0).max(80.0);
        egui::ScrollArea::vertical().id_salt("batch_rename_body").min_scrolled_height(height).max_height(height).show(ui, |ui| {
            ui.label(match self.target {
                Target::Tracks => crate::localized_format!("{} selected tracks · numbered in session order", self.ids.len()),
                Target::Clips => crate::localized_format!("Clips to rename: {} · numbered track by track, in time order", self.ids.len()),
            });
            self.stages(ui, first_frame);
            self.refresh(e);
            ui.separator();
            ui.strong(text("Name preview"));
            self.name_preview(ui);
        });
        ui.small(match self.target {
            Target::Tracks => text("Names must be unique and contain 1–64 Unicode scalars. Apply creates one Undo step."),
            Target::Clips => text("Clips can share a name. Apply creates one Undo step."),
        });
        let ready = self.error.is_empty() && self.preview["valid"] == true && self.preview["changed"].as_u64().unwrap_or_default() > 0;
        let mut apply = None;
        ui.separator();
        let cancel = ui
            .horizontal(|ui| {
                let cancel = ui.button(text("Cancel")).clicked();
                if ui.add_enabled(ready, egui::Button::new(egui::RichText::new(text("Apply")).strong())).clicked() {
                    apply = Some(self.params());
                }
                cancel
            })
            .inner;
        (cancel, apply)
    }

    fn stages(&mut self, ui: &mut egui::Ui, first_frame: bool) {
        // Two columns of stages, or one where they do not fit side by side.
        let count_of_columns = if ui.available_width() < 520.0 { 1 } else { 2 };
        ui.columns(count_of_columns, |columns| {
            let last = columns.len() - 1;
            columns[0].group(|ui| {
                let replace = ui.checkbox(&mut self.replace, text("1. Replace"));
                if first_frame {
                    replace.request_focus();
                }
                ui.add_enabled_ui(self.replace, |ui| {
                    ui.checkbox(&mut self.clear, text("Clear existing name"));
                    ui.add_enabled_ui(!self.clear, |ui| {
                        field(ui, "Find", &mut self.find);
                        field(ui, "Replace with", &mut self.replacement);
                    });
                });
            });
            columns[0].group(|ui| {
                ui.checkbox(&mut self.trim, text("2. Trim"));
                ui.add_enabled_ui(self.trim, |ui| {
                    count(ui, "From beginning", &mut self.beginning, 1024);
                    count(ui, "From end", &mut self.end, 1024);
                    ui.small(text("Counts Unicode scalars, including spaces."));
                });
            });
            columns[last].group(|ui| {
                ui.checkbox(&mut self.add, text("3. Add"));
                ui.add_enabled_ui(self.add, |ui| {
                    field(ui, "Prefix", &mut self.prefix);
                    field(ui, "Suffix", &mut self.suffix);
                });
            });
            columns[last].group(|ui| {
                ui.checkbox(&mut self.numbering, text("4. Numbering"));
                ui.add_enabled_ui(self.numbering, |ui| {
                    ui.horizontal(|ui| {
                        ui.visuals_mut().selection.stroke.color = Tokens::current().on_selection;
                        ui.selectable_value(&mut self.at_end, false, text("Beginning"));
                        ui.selectable_value(&mut self.at_end, true, text("End"));
                    });
                    count(ui, "Start", &mut self.start, u64::MAX);
                    count(ui, "Increment", &mut self.increment, u64::MAX);
                    ui.horizontal(|ui| {
                        let label = ui.label(text("Places"));
                        ui.add(crate::widgets::value_box(egui::DragValue::new(&mut self.places)).range(1..=20)).labelled_by(label.id);
                    });
                    field(ui, "Separator", &mut self.separator);
                });
            });
        });
    }

    fn name_preview(&self, ui: &mut egui::Ui) {
        let error_ink = Tokens::current().error_ink();
        // One height whatever the preview shows, so ticking a stage never moves the controls.
        let area =
            egui::ScrollArea::vertical().id_salt("batch_track_preview").min_scrolled_height(180.0).max_height(180.0).auto_shrink([true, false]);
        area.show(ui, |ui| {
            if !self.error.is_empty() {
                ui.colored_label(error_ink, error_text(&self.error));
            }
            // Both columns stay in view on a narrow window: they shrink, and long names wrap.
            let half = (ui.available_width() - ui.spacing().item_spacing.x) / 2.0;
            let (min, max) = if half < 230.0 { (half, half) } else { (230.0, 280.0) };
            egui::Grid::new("batch_track_names").striped(true).min_col_width(min).max_col_width(max).show(ui, |ui| {
                ui.strong(text("Current name"));
                ui.strong(text("Proposed name"));
                ui.end_row();
                if let Some(rows) = self.preview.get("rows").and_then(Value::as_array) {
                    for row in self.shown.iter().filter_map(|i| rows.get(*i)) {
                        ui.add(egui::Label::new(row.get("old").and_then(Value::as_str).unwrap_or_default()).wrap());
                        ui.vertical(|ui| {
                            ui.add(egui::Label::new(row.get("name").and_then(Value::as_str).unwrap_or_default()).wrap());
                            if let Some(err) = row.get("error").and_then(Value::as_str) {
                                ui.add(egui::Label::new(egui::RichText::new(row_error_text(err)).color(error_ink)).wrap());
                            }
                        });
                        ui.end_row();
                    }
                }
            });
            let hidden = self.preview["rows"].as_array().map_or(0, Vec::len).saturating_sub(self.shown.len());
            if hidden > 0 {
                ui.small(match self.target {
                    Target::Tracks => crate::localized_format!("More tracks not shown: {}", hidden),
                    Target::Clips => crate::localized_format!("More clips not shown: {}", hidden),
                });
            }
        });
    }
}

/// A row's error, translated whether it is one fixed text or one with a number in it.
fn row_error_text(error: &str) -> String {
    let fixed = text(error);
    if fixed == error { error_text(error) } else { fixed.to_owned() }
}

fn field(ui: &mut egui::Ui, label: &str, value: &mut String) {
    ui.horizontal(|ui| {
        let label = text(label);
        ui.label(label);
        crate::widgets::named_text_field(ui.add(egui::TextEdit::singleline(value).desired_width(150.0).char_limit(256)), label);
    });
}

fn count(ui: &mut egui::Ui, label: &str, value: &mut u64, max: u64) {
    ui.horizontal(|ui| {
        let label = text(label);
        let lbl = ui.label(label);
        ui.add(crate::widgets::value_box(egui::DragValue::new(value)).range(0..=max)).labelled_by(lbl.id);
    });
}

/// Context actions retain a selected group; clicking outside the group explicitly selects one. Of the selection, only
/// the tracks in `selected` are renamed: the Mix window leaves out those Find or Spill keeps off screen.
pub fn open_for_track(app: &mut SoundApp, id: TrackId, selected: &[TrackId]) -> bool {
    if app.engine.session().track(id).is_none() {
        return false;
    }
    if !app.engine.session().edit.selected_tracks.contains(&id) && app.run("edit.select", json!({"tracks":[id.0],"exact":true})).is_err() {
        return false;
    }
    let opened = app.dialogs.open_for_command(&app.engine, "track.batch_rename");
    if opened && let Some(Dialog::BatchRenameTracks(dialog)) = &mut app.dialogs.open {
        dialog.ids.retain(|&t| t == id.0 || selected.contains(&TrackId(t)));
    }
    opened
}

pub fn context_menu(app: &mut SoundApp, ui: &mut egui::Ui, id: TrackId, opener: egui::Id, selected: &[TrackId]) {
    if ui.action(text("Batch Rename Tracks…")).clicked() {
        if open_for_track(app, id, selected) {
            app.dialogs.return_focus_to(opener);
        }
        ui.close();
    }
}

/// A clip's menu item, for `clips`: the selected ones when the clicked clip is one of them, otherwise that clip.
/// `opener` takes the keyboard focus back when the window closes.
pub fn clip_menu_item(app: &mut SoundApp, ui: &mut egui::Ui, opener: Option<egui::Id>, clips: impl FnOnce(&Engine) -> Vec<ClipId>) {
    if ui.action(text("Batch Rename Clips…")).clicked() {
        let clips = clips(&app.engine);
        if app.dialogs.open_batch_rename_clips(&app.engine, &clips)
            && let Some(opener) = opener
        {
            app.dialogs.return_focus_to(opener);
        }
        ui.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Services;
    use soundcraft_model::{ChannelFormat, Session, TrackKind};

    fn app() -> SoundApp {
        let mut s = Session::default();
        for name in ["Kick", "Snare", "Bass"] {
            s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some(name));
        }
        s.edit.selected_tracks = s.tracks.iter().take(2).map(|t| t.id).collect();
        SoundApp::new(Engine::new(s), None, Services::default())
    }

    #[test]
    fn batch_rename_context_captures_selected_group_or_clicked_track() {
        let mut app = app();
        let ids: Vec<_> = app.engine.session().tracks.iter().map(|t| t.id).collect();
        assert!(open_for_track(&mut app, ids[1], &ids[..2]));
        let Some(Dialog::BatchRenameTracks(d)) = &app.dialogs.open else { panic!("missing dialog") };
        assert_eq!(d.ids, vec![ids[0].0, ids[1].0]);
        assert!(open_for_track(&mut app, ids[2], &ids[..2]));
        let Some(Dialog::BatchRenameTracks(d)) = &app.dialogs.open else { panic!("missing dialog") };
        assert_eq!(d.ids, vec![ids[2].0]);
    }

    #[test]
    fn batch_rename_preview_and_apply_use_captured_ids_and_one_undo() {
        let mut app = app();
        let mut d = BatchRename::new(&app.engine).unwrap();
        d.add = true;
        d.prefix = "Drums_".into();
        d.refresh(&mut app.engine);
        assert_eq!(d.preview["changed"], 2);
        assert!(!app.engine.is_dirty());
        assert!(app.engine.journal.is_empty());
        app.run("track.batch_rename", d.params()).unwrap();
        assert_eq!(app.engine.session().tracks[0].name, "Drums_Kick");
        assert_eq!(app.engine.session().tracks[2].name, "Bass");
        app.run("edit.undo", json!({})).unwrap();
        assert_eq!(app.engine.session().tracks[0].name, "Kick");
        assert!(app.engine.undo_label().is_none());
    }

    /// The name that keeps Apply off is at the top of the preview, not somewhere down a long list.
    #[test]
    fn a_name_in_the_way_is_shown_first() {
        let mut app = app();
        let mut d = BatchRename::new(&app.engine).unwrap();
        d.ids = app.engine.session().tracks.iter().skip(1).map(|t| t.id.0).collect();
        (d.trim, d.beginning) = (true, 4);
        d.refresh(&mut app.engine);
        assert_eq!(d.preview["rows"][1]["old"], "Bass");
        assert!(d.preview["rows"][1]["error"].is_string());
        assert_eq!(d.shown, [1, 0]);
    }

    /// Clips are listed up to a limit; a batch of tracks is shown whole, so the last proposed name can be reviewed.
    #[test]
    fn every_track_is_listed_however_many_clips_would_be() {
        let mut session = Session::default();
        for i in 0..MAX_SHOWN_CLIPS + 1 {
            session.add_track(TrackKind::Audio, ChannelFormat::Mono, Some(&format!("T{i}")));
        }
        session.edit.selected_tracks = session.tracks.iter().map(|t| t.id).collect();
        let mut engine = Engine::new(session);
        let mut d = BatchRename::new(&engine).unwrap();
        d.add = true;
        d.prefix = "X".into();
        d.refresh(&mut engine);
        assert_eq!(d.shown.len(), MAX_SHOWN_CLIPS + 1);
        assert_eq!(d.shown.last(), Some(&MAX_SHOWN_CLIPS));
        d.target = Target::Clips;
        d.set_preview(d.preview.clone());
        assert_eq!(d.shown.len(), MAX_SHOWN_CLIPS);
    }

    #[test]
    fn batch_rename_stale_preview_and_invalid_names_disable_apply() {
        let mut app = app();
        assert!(app.dialogs.open_for_command(&app.engine, "track.batch_rename"));
        let mut d = BatchRename::new(&app.engine).unwrap();
        d.replace = true;
        d.clear = true;
        d.add = true;
        d.prefix = "same".into();
        d.refresh(&mut app.engine);
        assert_eq!(d.preview["valid"], false);
        app.run("track.comments", json!({"track":"Kick","comments":"edited"})).unwrap();
        d.refresh(&mut app.engine);
        assert!(!d.error.is_empty());
        assert!(d.preview.is_null());
        assert!(app.run("track.batch_rename", d.params()).is_err());
        assert!(app.dialogs.batch_rename_open());
        assert_eq!(app.engine.session().tracks[0].name, "Kick");
    }

    fn harness(mut app: SoundApp) -> egui_kittest::Harness<'static, SoundApp> {
        assert!(app.dialogs.open_for_command(&app.engine, "track.batch_rename"));
        window(app)
    }

    fn window(app: SoundApp) -> egui_kittest::Harness<'static, SoundApp> {
        let mut h = egui_kittest::Harness::builder()
            .with_context_setup(crate::framework::install_headless)
            .with_size(egui::vec2(1200.0, 900.0))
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

    #[test]
    fn track_list_keyboard_menu_returns_focus_after_escape_and_batch_rename() {
        use egui::accesskit::Role;
        use egui::{Key, Modifiers};
        use egui_kittest::kittest::Queryable;

        let mut h = window(app());
        let selected = h.state().engine.session().edit.selected_tracks.clone();
        h.get_by_role_and_label(Role::Button, "Snare").focus();
        h.run_steps(1);
        for key in [Key::Escape, Key::Enter] {
            h.key_press_modifiers(Modifiers::SHIFT, Key::F10);
            h.run_steps(3);
            assert!(h.get_by_label("Batch Rename Tracks…").is_focused());
            h.key_press(key);
            h.run_steps(3);
            if key == Key::Enter {
                assert!(h.get_by_label("1. Replace").is_focused());
                let Some(Dialog::BatchRenameTracks(d)) = &h.state().dialogs.open else { panic!("missing dialog") };
                assert_eq!(d.ids.len(), 2);
                h.key_press(Key::Escape);
                h.run_steps(3);
            }
            assert!(h.query_by_label("Batch Rename Tracks…").is_none());
            assert!(h.get_by_role_and_label(Role::Button, "Snare").is_focused());
            let session = h.state().engine.session();
            assert_eq!(session.edit.selected_tracks, selected);
            assert!(session.tracks.iter().map(|t| t.name.as_str()).eq(["Kick", "Snare", "Bass"]));
        }
    }

    #[test]
    fn track_context_menu_lists_batch_rename_after_rename() {
        use egui_kittest::kittest::Queryable;
        let app = app();
        let id = app.engine.session().tracks[0].id;
        let mut h = egui_kittest::Harness::builder().with_context_setup(crate::framework::install_headless).build_ui_state(
            move |ui, app: &mut SoundApp| crate::edit_window::track_context_menu_among(app, ui, id, egui::Id::unique("track-menu-order"), &[id]),
            app,
        );
        h.run();
        let tops = ["Rename...", "Batch Rename Tracks…", "Duplicate..."].map(|label| h.get_by_label(label).rect().top());
        assert!(tops[0] < tops[1] && tops[1] < tops[2], "{tops:?}");
    }

    fn frame(ctx: &egui::Context, input: egui::RawInput, draw: impl FnMut(&mut egui::Ui)) {
        let mut output = ctx.run_ui(input, draw);
        // These CPU-only input checks deliberately do not render textures.
        output.textures_delta.clear();
    }

    #[test]
    fn batch_rename_ui_preview_apply_and_invalid_button() {
        use egui_kittest::kittest::Queryable;
        let mut h = harness(app());
        h.get_by_label("3. Add").click();
        h.run_steps(3);
        h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Prefix").click();
        h.run_steps(2);
        h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Prefix").type_text("Drums_");
        h.run_steps(3);
        let Some(Dialog::BatchRenameTracks(d)) = &h.state().dialogs.open else { panic!("missing dialog") };
        assert_eq!(d.preview["changed"], 2);
        assert_eq!(d.preview["rows"][0]["name"], "Drums_Kick");
        h.get_by_label("Apply").click();
        h.run_steps(3);
        assert!(h.state().dialogs.open.is_none());
        assert_eq!(h.state().engine.session().tracks[0].name, "Drums_Kick");
        h.state_mut().run("edit.undo", json!({})).unwrap();
        assert_eq!(h.state().engine.session().tracks[0].name, "Kick");
        assert!(h.state().engine.undo_label().is_none());

        let mut h = harness(app());
        let Some(Dialog::BatchRenameTracks(d)) = &mut h.state_mut().dialogs.open else { panic!("missing dialog") };
        d.replace = true;
        d.clear = true;
        d.add = true;
        d.prefix = "same".into();
        h.run_steps(3);
        let before = h.state().engine.session_arc();
        h.get_by_label("Apply").click();
        h.run_steps(3);
        assert!(h.state().dialogs.batch_rename_open());
        assert!(std::sync::Arc::ptr_eq(&before, &h.state().engine.session_arc()));
        assert!(h.state().engine.undo_label().is_none());
        h.get_by_label("Cancel").click();
        h.run_steps(3);
        assert!(h.state().dialogs.open.is_none());
    }

    #[test]
    fn batch_rename_fits_a_narrow_short_window() {
        use egui_kittest::kittest::Queryable;
        for (size, invalid) in [(egui::vec2(320.0, 480.0), false), (egui::vec2(640.0, 400.0), true)] {
            let mut h = harness(app());
            if invalid {
                let Some(Dialog::BatchRenameTracks(d)) = &mut h.state_mut().dialogs.open else { panic!("missing dialog") };
                d.replace = true;
                d.clear = true;
            }
            h.set_size(size);
            h.run_steps(4);
            let screen = h.ctx.content_rect();
            for label in ["Cancel", "Apply"] {
                assert!(screen.contains_rect(h.get_by_label(label).rect()), "{size:?} invalid={invalid}: {label}");
            }
            for label in ["1. Replace", "4. Numbering", "Current name", "Proposed name"] {
                let rect = h.get_by_label(label).rect();
                assert!(rect.left() >= screen.left() && rect.right() <= screen.right(), "{size:?} invalid={invalid}: {label}: {rect:?}");
            }
        }
    }

    #[test]
    fn batch_rename_session_lifecycle_clears_only_on_successful_replacement() {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let dir = std::env::temp_dir().join(format!("soundcraft-batch-rename-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        let path = dir.join("session.scraft");
        let mut app = app();
        app.run("session.save_as", json!({"path":path,"replace":true})).unwrap();
        for (cmd, params) in [
            ("session.save", json!({})),
            ("session.save_as", json!({"path":path,"replace":true})),
            ("session.save_copy", json!({"path":dir.join("copy.scraft")})),
            ("session.open", json!({"path":dir.join("missing.scraft")})),
            ("session.new", json!({"sample_rate":0})),
        ] {
            assert!(app.dialogs.open_for_command(&app.engine, "track.batch_rename"));
            let result = app.run(cmd, params);
            assert_eq!(result.is_ok(), cmd.starts_with("session.save"), "{cmd}: {result:?}");
            assert!(app.dialogs.batch_rename_open(), "{cmd}");
        }
        app.engine.path = Some(dir.join("missing.scraft").to_string_lossy().into_owned());
        assert!(app.run("session.revert", json!({})).is_err());
        assert!(app.dialogs.batch_rename_open());
        for (cmd, params) in
            [("session.new", json!({})), ("session.open", json!({"path":path})), ("session.close", json!({})), ("session.revert", json!({}))]
        {
            app.run("session.open", json!({"path":path})).unwrap();
            assert!(app.dialogs.open_for_command(&app.engine, "track.batch_rename"));
            app.run(cmd, params).unwrap();
            assert!(!app.dialogs.batch_rename_open(), "{cmd}");
        }
        app.run("session.open", json!({"path":path})).unwrap();
        let id = app.engine.session().tracks[0].id;
        app.dialogs.open_rename_track(id, "Kick");
        app.run("session.new", json!({})).unwrap();
        assert_eq!(app.dialogs.open_name(), None);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn batch_rename_shortcut_opens_dialog_and_escape_cancels_without_edits() {
        let mut app = app();
        assert!(crate::menus::tree().iter().find(|n| n.label == "Track").unwrap().children.iter().any(|n| n.path == "Track > Batch Rename Tracks"));
        assert_eq!(crate::menus::command_for_path("Track > Batch Rename Tracks", &[]), Some("track.batch_rename".into()));
        assert!(crate::menus::invoke_shortcut_dialog(&mut app, "track.batch_rename"));
        let opener = egui::Id::unique("batch-rename-opener");
        app.dialogs.return_focus_to(opener);
        let before = app.engine.session_arc();
        let ctx = egui::Context::default();
        crate::fonts::install(&ctx, false);
        frame(&ctx, egui::RawInput::default(), |_| {});
        let input = egui::RawInput {
            events: vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 900.0))),
            ..Default::default()
        };
        frame(&ctx, input, |ui| crate::dialogs::show(&mut app, ui));
        assert!(app.dialogs.open.is_none());
        assert_eq!(ctx.memory(|m| m.focused()), Some(opener));
        assert!(std::sync::Arc::ptr_eq(&before, &app.engine.session_arc()));
        assert!(!app.engine.is_dirty());
        assert!(app.engine.undo_label().is_none());
    }

    #[test]
    fn batch_rename_dialog_blocks_midi_backspace_without_text_focus() {
        let mut app = app();
        app.run("track.new", json!({"kind":"midi","name":"Keys"})).unwrap();
        let clip = app.run("midi.new_clip", json!({"track":"Keys"})).unwrap()["clip"].as_u64().unwrap();
        app.run("midi.note_add", json!({"clip":clip,"pitch":60,"start_ticks":0})).unwrap();
        // Note indices belong to the active clip; switching clips now clears stale selection.
        app.midi.clip = Some(soundcraft_model::ClipId(clip));
        app.midi.selected = vec![0];
        assert!(app.dialogs.open_for_command(&app.engine, "track.batch_rename"));
        let before = app.engine.session_arc();
        let ctx = egui::Context::default();
        crate::fonts::install(&ctx, false);
        frame(&ctx, egui::RawInput::default(), |_| {});
        for key in [egui::Key::Backspace, egui::Key::Delete, egui::Key::ArrowUp] {
            let input = egui::RawInput {
                events: vec![egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE }],
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 900.0))),
                ..Default::default()
            };
            frame(&ctx, input, |ui| crate::panels::midi_editor::show(&mut app, ui));
        }
        assert!(std::sync::Arc::ptr_eq(&before, &app.engine.session_arc()));
        assert_eq!(app.midi.selected, vec![0]);
    }
}
