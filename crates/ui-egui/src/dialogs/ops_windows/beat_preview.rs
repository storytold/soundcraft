//! The Beat Analysis form's transient edit-point preview.

use crate::{SoundApp, controls::EditorUi as _, localization::text};
use serde_json::{Value, json};
use soundcraft_engine::cmd::BEAT_ANALYSIS_PREVIEW_LIMIT;
use soundcraft_model::TrackId;
use soundcraft_time::Samples;
use std::collections::BTreeSet;

type Bounds = (Samples, Samples);
const PAGE_LEN: usize = 12;
const KEYBOARD_QUIET_SECONDS: f64 = 0.15;

#[derive(PartialEq, Eq)]
enum Refresh {
    None,
    Immediate,
    AfterWindow,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PreviewSource {
    bounds: Bounds,
    tracks: Vec<TrackId>,
    session_serial: u64,
    revision: u64,
    capture: u32,
    subdivision: String,
    /// Set Tempo with a Subdivision: the cuts then lie on the detected tempo's lines, not the session's.
    set_tempo_grid: bool,
}

impl PreviewSource {
    fn current(app: &SoundApp, bounds: Bounds) -> Self {
        Self {
            bounds,
            tracks: app.engine.target_tracks(),
            session_serial: app.engine.session_serial(),
            revision: app.engine.revision,
            capture: app.ops.beat_capture_count,
            subdivision: app.ops.beat_subdivision.clone(),
            set_tempo_grid: app.ops.beat_set_tempo && !app.ops.beat_subdivision.is_empty(),
        }
    }

    /// Whether `other` is this source after only the engine revision moved on, as when the playhead or selection moves.
    fn same_but_revision(&self, other: &Self) -> bool {
        Self { revision: other.revision, ..self.clone() } == *other
    }
}

#[derive(Debug, Clone)]
pub(super) struct BeatPreview {
    source: PreviewSource,
    sensitivity: f32,
    detected: BTreeSet<Samples>,
    added: BTreeSet<Samples>,
    removed: BTreeSet<Samples>,
    points: Vec<Samples>,
    detected_count: usize,
    context: Option<Value>,
    keyboard_refresh_at: Option<f64>,
    page: usize,
    selected: Option<Samples>,
    draft: Samples,
}

impl BeatPreview {
    fn new(source: PreviewSource, sensitivity: f32) -> Self {
        let draft = source.bounds.0;
        Self {
            source,
            sensitivity,
            detected: BTreeSet::new(),
            added: BTreeSet::new(),
            removed: BTreeSet::new(),
            points: Vec::new(),
            detected_count: 0,
            context: None,
            keyboard_refresh_at: None,
            page: 0,
            selected: None,
            draft,
        }
    }

    fn read(&mut self, sensitivity: f32, result: &Value) {
        self.sensitivity = sensitivity;
        self.detected = result["beats"].as_array().into_iter().flatten().filter_map(Value::as_i64).collect();
        self.detected_count = result["count"].as_u64().unwrap_or_default() as usize;
        self.update_points();
    }

    pub(super) fn cancel_keyboard_refresh(&mut self) {
        self.keyboard_refresh_at = None;
    }

    /// `typed` is a change made from the keyboard (arrows, Up and Down, or typed digits in the number box).
    fn sensitivity_refresh(
        &mut self,
        ui: &egui::Ui,
        slider: &egui::Response,
        lost_focus: bool,
        adjusting: bool,
        arrow_released: bool,
        typed: bool,
    ) -> Refresh {
        if adjusting {
            return Refresh::None;
        }
        if slider.drag_stopped() || !arrow_released && !typed && (slider.changed() || lost_focus && self.keyboard_refresh_at.is_none()) {
            return Refresh::Immediate;
        }
        let now = ui.input(|input| input.time);
        if arrow_released || typed {
            // A later key extends the quiet period without running another analysis.
            self.keyboard_refresh_at = Some(now + KEYBOARD_QUIET_SECONDS);
        }
        let Some(deadline) = self.keyboard_refresh_at else { return Refresh::None };
        if now >= deadline {
            return Refresh::AfterWindow;
        }
        ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(deadline - now));
        Refresh::None
    }

    fn complete(&self) -> bool {
        self.all_detected_points_listed() && self.points.len() <= BEAT_ANALYSIS_PREVIEW_LIMIT
    }

    fn all_detected_points_listed(&self) -> bool {
        self.detected_count == self.detected.len()
    }

    fn update_points(&mut self) {
        self.points = self.detected.union(&self.added).filter(|&at| !self.removed.contains(at)).copied().collect();
        self.page = self.page.min(self.points.len().saturating_sub(1) / PAGE_LEN);
        // Remove and Move act on the selection, so it must be a row of the visible page.
        let page = self.page;
        if self.selected.is_some_and(|at| !self.points.binary_search(&at).is_ok_and(|index| index / PAGE_LEN == page)) {
            self.selected = None;
        }
    }

    fn remove(&mut self, at: Samples) {
        self.added.remove(&at);
        self.removed.insert(at);
    }

    fn add(&mut self, at: Samples) {
        self.removed.remove(&at);
        self.added.insert(at);
        self.update_points();
        if let Ok(index) = self.points.binary_search(&at) {
            self.page = index / PAGE_LEN;
            self.selected = Some(at);
        }
    }
}

pub(super) fn controls(ui: &mut egui::Ui, app: &mut SoundApp, range: Option<Bounds>) -> bool {
    let (track, field) = crate::controls::slider_parts(ui, &mut app.ops.beat_sensitivity, 0.0..=1.0, text("Sensitivity"));
    // The keyboard can be in the drag track or in the number box, whose text has a focus of its own.
    let focused = craft_ui::runtime::focus::has(ui.ctx(), track.id) || craft_ui::runtime::focus::has(ui.ctx(), field.id);
    let lost_focus = track.lost_focus() || field.lost_focus();
    let sensitivity = track.union(field);
    if sensitivity.changed() {
        app.ops.beat_result.clear();
    }
    if super::subdivision_menu(ui, &mut app.ops.beat_subdivision) {
        app.ops.beat_result.clear();
    }
    crate::widgets::checkbox(ui, &mut app.ops.beat_separate, text("Separate clips at detected beats"));
    crate::widgets::checkbox(ui, &mut app.ops.beat_set_tempo, text("Set the session tempo from the beats"));

    if let Some(bounds) = range {
        let source = PreviewSource::current(app, bounds);
        let value = app.ops.beat_sensitivity;
        let (arrow_down, arrow_released) = ui.input(|input| {
            // Up and Down step the number box, so a held one is as much an adjustment as Left and Right.
            // The first repeat can come later than the quiet period, which must not end while a key is down.
            let arrows = [egui::Key::ArrowLeft, egui::Key::ArrowRight, egui::Key::ArrowUp, egui::Key::ArrowDown];
            (arrows.iter().any(|&key| input.key_down(key)), arrows.iter().any(|&key| input.key_released(key)))
        });
        let pointer =
            sensitivity.dragged() || sensitivity.drag_stopped() || ui.input(|input| input.pointer.any_down() || input.pointer.any_released());
        let typed = sensitivity.changed() && (focused || lost_focus) && !pointer;
        let adjusting = sensitivity.dragged() || focused && arrow_down;
        let refresh = app.ops.beat_preview.as_mut().map_or(Refresh::None, |preview| {
            if preview.source != source || preview.sensitivity == value {
                preview.cancel_keyboard_refresh();
                return Refresh::None;
            }
            preview.sensitivity_refresh(ui, &sensitivity, lost_focus, adjusting, focused && arrow_released, typed)
        });
        let current = |preview: &BeatPreview| preview.context.is_some() && preview.source == source && preview.sensitivity == value;
        let mut analyze = false;
        let mut apply = false;
        ui.horizontal(|ui| {
            analyze = ui.add_enabled_control(true, crate::controls::Action::new(text("Analyze"))).clicked();
            // Only cutting uses the preview's points; setting the tempo alone detects the beats again.
            let can_apply =
                app.ops.beat_preview.as_ref().is_none_or(|preview| !adjusting && (!app.ops.beat_separate || current(preview) && preview.complete()));
            apply = ui.add_enabled_control(can_apply, crate::controls::Action::new(egui::RichText::new(text("Apply")).strong())).clicked();
        });
        if analyze || refresh == Refresh::Immediate {
            run_analysis(app, &source, value);
        } else if apply {
            let mut params = params(&source, value);
            params["separate"] = json!(app.ops.beat_separate);
            params["set_tempo"] = json!(app.ops.beat_set_tempo);
            // With no points from a preview, every detected beat is cut, and the preview's point limit does not apply.
            let mut command = "event.beat_detective";
            if app.ops.beat_separate
                && let Some(preview) = &app.ops.beat_preview
            {
                params["separation_points"] = json!(preview.points);
                params["preview_context"] = json!(preview.context);
                command = "event.beat_detective_apply";
            }
            app.ops.beat_result = app.run(command, params).map_or_else(|e| e, |v| v.to_string());
        }
        if let Some(preview) = &mut app.ops.beat_preview {
            if adjusting && preview.source == source {
                ui.caption(text("Release the sensitivity control to refresh edit points."));
            } else if current(preview) {
                edit_points(ui, preview);
            } else if preview.keyboard_refresh_at.is_none() {
                ui.caption(text("Analyze again to edit or apply points for the current range and tracks."));
            }
        }
        refresh == Refresh::AfterWindow && !analyze
    } else {
        app.ops.cancel_beat_preview_refresh();
        ui.horizontal(|ui| {
            ui.add_enabled_control(false, crate::controls::Action::new(text("Analyze")));
            ui.add_enabled_control(false, crate::controls::Action::new(egui::RichText::new(text("Apply")).strong()));
        });
        false
    }
}

pub(super) fn refresh_keyboard(app: &mut SoundApp) {
    let Some(preview) = &app.ops.beat_preview else { return };
    let source = PreviewSource::current(app, preview.source.bounds);
    if preview.source == source {
        let value = app.ops.beat_sensitivity;
        run_analysis(app, &source, value);
    } else {
        app.ops.cancel_beat_preview_refresh();
    }
}

fn run_analysis(app: &mut SoundApp, source: &PreviewSource, value: f32) {
    app.ops.cancel_beat_preview_refresh();
    let previous = app.ops.beat_preview.take();
    let mut request = params(source, value);
    if source.set_tempo_grid {
        // Apply will cut on the new tempo's lines, so the points listed must come from them too.
        request["preview_set_tempo"] = json!(true);
    }
    match app.run("event.beat_detective_apply", request) {
        Ok(mut result) => {
            // Edits survive a changed revision (the playhead or selection moving) when nothing else differs.
            let mut preview = match previous {
                Some(mut kept) if kept.source.same_but_revision(source) => {
                    kept.source = source.clone();
                    kept
                }
                _ => BeatPreview::new(source.clone(), value),
            };
            preview.context = result.as_object_mut().and_then(|result| result.remove("preview_context"));
            preview.read(value, &result);
            let count = preview.detected_count;
            app.ops.beat_preview = Some(preview);
            app.ops.beat_result = result.to_string();
            app.ui.status = crate::localized_format!("Detected edit points: {count}", count = count);
            app.ui.announce_status();
        }
        Err(error) => {
            let mut preview = previous.unwrap_or_else(|| BeatPreview::new(source.clone(), value));
            preview.context = None;
            app.ops.beat_preview = Some(preview);
            app.ops.beat_result = error;
        }
    }
}

fn params(source: &PreviewSource, sensitivity: f32) -> Value {
    let mut params = json!({"start": source.bounds.0, "end": source.bounds.1, "tracks": source.tracks.iter().map(|track| track.0).collect::<Vec<_>>(), "sensitivity": sensitivity});
    if !source.subdivision.is_empty() {
        params["subdivision"] = json!(source.subdivision);
    }
    params
}

fn edit_points(ui: &mut egui::Ui, preview: &mut BeatPreview) {
    let count = preview.points.len();
    ui.caption(crate::localized_format!("Edit points: {count}", count = count));
    let complete_detection = preview.all_detected_points_listed();
    if !complete_detection {
        ui.caption(text("The edit-point list is incomplete. Analyze a shorter range before editing or separating these points."));
    } else if !preview.complete() {
        ui.caption(text("Remove edit points or analyze a shorter range before separating."));
    }
    let pages = count.div_ceil(PAGE_LEN).max(1);
    if pages > 1 {
        ui.horizontal(|ui| {
            if ui.add_enabled_control(preview.page > 0, crate::controls::Action::new(text("Previous edit-point page"))).clicked() {
                preview.page -= 1;
                preview.selected = None;
            }
            let page = preview.page + 1;
            ui.caption(crate::localized_format!("Page {page} of {pages}", page = page, pages = pages));
            if ui.add_enabled_control(page < pages, crate::controls::Action::new(text("Next edit-point page"))).clicked() {
                preview.page += 1;
                preview.selected = None;
            }
        });
    }
    for &at in preview.points.iter().skip(preview.page * PAGE_LEN).take(PAGE_LEN) {
        let label = crate::localized_format!("Edit point at sample {at}", at = at);
        if ui.choice(preview.selected == Some(at), label).clicked() {
            preview.selected = Some(at);
            preview.draft = at;
        }
    }
    if !complete_detection {
        return;
    }
    let (start, end) = preview.source.bounds;
    ui.horizontal(|ui| {
        let label = text("Edit point sample");
        ui.caption(label);
        ui.add(crate::controls::Number::new(&mut preview.draft).range(start..=end - 1).label(label));
    });
    ui.horizontal(|ui| {
        let draft = preview.draft;
        let new_point = preview.points.binary_search(&draft).is_err();
        if ui.add_enabled_control(new_point && count < BEAT_ANALYSIS_PREVIEW_LIMIT, crate::controls::Action::new(text("Add edit point"))).clicked() {
            preview.add(draft);
        }
        if ui.add_enabled_control(new_point && preview.selected.is_some(), crate::controls::Action::new(text("Move edit point"))).clicked()
            && let Some(selected) = preview.selected
        {
            preview.remove(selected);
            preview.add(draft);
        }
        if ui.add_enabled_control(preview.selected.is_some(), crate::controls::Action::new(text("Remove edit point"))).clicked()
            && let Some(selected) = preview.selected
        {
            preview.remove(selected);
            preview.update_points();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sensitivity_refresh_preserves_a_point_moved_to_a_removed_detection() {
        let source = PreviewSource {
            bounds: (0, 12_000),
            tracks: vec![TrackId(1)],
            session_serial: 1,
            revision: 0,
            capture: 0,
            subdivision: String::new(),
            set_tempo_grid: false,
        };
        let mut preview = BeatPreview::new(source, 0.7);
        let (p, q, retained) = (2_000, 4_000, 6_000);
        preview.read(0.7, &json!({"beats": [p, q, retained], "count": 3}));

        preview.remove(p);
        preview.update_points();
        assert_eq!(preview.points, [q, retained]);
        preview.remove(q);
        preview.add(p);
        assert_eq!(preview.points, [p, retained]);

        preview.read(0.4, &json!({"beats": [q, retained], "count": 2}));
        assert_eq!(preview.points, [p, retained], "both the explicit destination and the removed origin survive refresh");

        preview.remove(p);
        preview.update_points();
        assert_eq!(preview.points, [retained]);
        preview.read(0.7, &json!({"beats": [p, q, retained], "count": 3}));
        assert_eq!(preview.points, [retained], "removal also survives a detection reappearing");
    }
}
