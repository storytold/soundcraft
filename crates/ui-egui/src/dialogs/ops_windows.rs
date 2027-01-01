//! Event-menu operation windows: Beat Analysis, Tempo Operations, Time Operations, MIDI
//! Operations, MIDI Real-Time Properties and MIDI Track Offsets. Each is a small form over engine commands.

use crate::SoundApp;
use crate::controls::EditorUi as _;
use crate::theme::Tokens;
use egui::vec2;
use serde_json::{Value, json};
use soundcraft_engine::cmd::{BEAT_ANALYSIS_MAX_MINUTES, MIDI_OFFSET_SECONDS, MidiEditorView};
use soundcraft_time::{MAX_POSITION, SampleRate, Samples, TICKS_PER_QUARTER};

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct OpsState {
    pub beat_sensitivity: f32,
    /// The note value whose lines keep a hit, as `event.beat_detective` takes it; empty keeps every hit.
    pub beat_subdivision: String,
    pub beat_separate: bool,
    pub beat_set_tempo: bool,
    pub beat_result: String,
    #[serde(skip)]
    beat_start: String,
    #[serde(skip)]
    beat_end: String,
    /// The last Capture Selection outcome, kept as data so the live text follows the interface language.
    #[serde(skip)]
    beat_capture: Option<Result<(Samples, Samples), BeatRangeError>>,
    /// How many captures this window has made; its parity picks the live node, so a repeated
    /// capture with an unchanged message is still announced.
    #[serde(skip)]
    beat_capture_count: u32,
    #[serde(skip)]
    beat_range_initialized: bool,
    /// Whether the window was drawn last frame, to tell when it has just opened.
    #[serde(skip)]
    beat_window_shown: bool,
    pub tempo_curve: String,
    pub tempo_start: f64,
    pub tempo_end: f64,
    pub time_op: String,
    pub time_seconds: f64,
    pub meter_num: u32,
    pub meter_den: u32,
    pub midi_op: String,
    pub quant_grid: String,
    pub quant_strength: f64,
    pub quant_swing: f64,
    pub transpose: i64,
    pub velocity_add: i64,
    /// Humanize: how far each property may move either way (velocity steps, timing ticks, duration %
    /// of each note's length; 0 leaves it alone), and the seed the preview and the next Apply use.
    pub humanize_velocity: i64,
    pub humanize_timing: i64,
    pub humanize_duration: i64,
    pub humanize_seed: u64,
    /// Change Duration: which way ("scale", "set" or "legato"), and the value of each.
    pub duration_mode: String,
    pub duration_scale: f64,
    pub duration_note: String,
    pub duration_gap: i64,
    pub rtp_velocity: i64,
    pub rtp_transpose: i64,
    pub rtp_duration: f64,
    pub rtp_delay: i64,
    /// The MIDI tracks the Real-Time Properties form was last filled from, and the values it read:
    /// the form re-reads the tracks when either changes (#444).
    pub rtp_targets: Vec<soundcraft_model::TrackId>,
    pub rtp_loaded: Option<RtpValues>,
    pub identify_bars: u32,
    /// Select/Split Notes: which criteria are on, each one's inclusive range (pitch, velocity,
    /// duration in ticks), and whether to pick the notes outside them instead.
    pub split_by_pitch: bool,
    pub split_pitch: (i64, i64),
    pub split_by_velocity: bool,
    pub split_velocity: (i64, i64),
    pub split_by_length: bool,
    pub split_length: (i64, i64),
    pub split_invert: bool,
    /// What the last Select/Split Notes action did, in words.
    pub split_result: String,
    /// A Select/Split Notes bound being typed whose text doesn't read as one: the field, its name
    /// and the text. Its number stays as it was, so the actions wait until the text reads, or
    /// until the field gives it up and shows its number again or stops being drawn.
    #[serde(skip)]
    pub split_unreadable: Option<(egui::Id, String, String)>,
    pub identify_beats: u32,
    pub identify_meter_num: u32,
    pub identify_meter_den: u32,
    /// The span's start and the session meter the meter fields were last read from.
    pub identify_meter_sel: Option<(i64, u32, u32)>,
    /// The MIDI Track Offset being dragged and its value so far: the track gets it on release, so
    /// playback jumps once instead of at every step of the drag.
    #[serde(skip)]
    offset_drag: Option<(soundcraft_model::TrackId, Samples)>,
    /// A drag whose offset was dropped is still held: egui goes on dragging the field, so it is ignored until the
    /// pointer is let go.
    #[serde(skip)]
    offset_drag_void: bool,
}

impl Default for OpsState {
    fn default() -> Self {
        OpsState {
            beat_sensitivity: 0.5,
            beat_subdivision: String::new(),
            beat_separate: true,
            beat_set_tempo: false,
            beat_result: String::new(),
            beat_start: String::new(),
            beat_end: String::new(),
            beat_capture: None,
            beat_capture_count: 0,
            beat_range_initialized: false,
            beat_window_shown: false,
            tempo_curve: "linear".into(),
            tempo_start: 100.0,
            tempo_end: 120.0,
            time_op: "insert".into(),
            time_seconds: 4.0,
            meter_num: 4,
            meter_den: 4,
            midi_op: "quantize".into(),
            quant_grid: "1/16".into(),
            quant_strength: 100.0,
            quant_swing: 0.0,
            transpose: 12,
            velocity_add: 10,
            humanize_velocity: 10,
            humanize_timing: 0,
            humanize_duration: 10,
            humanize_seed: 0,
            duration_mode: "scale".into(),
            duration_scale: 50.0,
            duration_note: "1/16".into(),
            duration_gap: 0,
            rtp_velocity: 0,
            rtp_transpose: 0,
            rtp_duration: 100.0,
            rtp_delay: 0,
            rtp_targets: Vec::new(),
            rtp_loaded: None,
            identify_bars: 1,
            split_by_pitch: false,
            split_pitch: (0, 127),
            split_by_velocity: true,
            split_velocity: (100, 127),
            split_by_length: false,
            split_length: (0, TICKS_PER_QUARTER),
            split_invert: false,
            split_result: String::new(),
            split_unreadable: None,
            identify_beats: 0,
            identify_meter_num: 4,
            identify_meter_den: 4,
            identify_meter_sel: None,
            offset_drag: None,
            offset_drag_void: false,
        }
    }
}

/// The MIDI Operations window's Select/Split Notes operation.
pub const SELECT_SPLIT: &str = "select/split notes";

/// Open the MIDI Operations window on Select/Split Notes.
pub fn open_select_split(app: &mut SoundApp) {
    app.ops.midi_op = SELECT_SPLIT.into();
    let _ = app.run("window.midi_ops", json!({"value": true}));
}

/// `s` cut to `max` chars, with an ellipsis when it was longer; cutting by chars never splits a multibyte one.
fn clip(mut s: String, max: usize) -> String {
    let len = s.len();
    soundcraft_model::truncate_chars(&mut s, max);
    if s.len() < len {
        s.push('…');
    }
    s
}

fn result_line(ui: &mut egui::Ui, r: &Result<Value, String>) {
    match r {
        Ok(v) => {
            let s = v.to_string();
            ui.add(crate::controls::report_text(egui::RichText::new(clip(s, 160)).small().color(Tokens::current().counter_text)));
        }
        Err(e) => {
            ui.add(crate::controls::report_text(egui::RichText::new(e).small().color(Tokens::current().rec)));
        }
    }
}

pub fn show(app: &mut SoundApp, ctx: &egui::Context) {
    beat_detective(app, ctx);
    tempo_ops(app, ctx);
    time_ops(app, ctx);
    midi_ops(app, ctx);
    crate::input_quantize::window(app, ctx);
    rtp(app, ctx);
    midi_track_offsets(app, ctx);
}

impl OpsState {
    /// Forget a Change Meter draft read from the session that was just replaced. Returns whether
    /// the Time Operations window was showing it, so the caller can close that window.
    pub(crate) fn discard_meter_draft(&mut self) -> bool {
        let defaults = OpsState::default();
        self.meter_num = defaults.meter_num;
        self.meter_den = defaults.meter_den;
        let showing = self.time_op == "change meter";
        if showing {
            self.time_op = defaults.time_op;
        }
        showing
    }

    /// An offset being dragged belongs to the old session's track (the new one can have the same id), or to a track
    /// Undo or Redo may have replaced by another with its id. The drag itself goes on until the pointer is let go,
    /// but it sets nothing.
    pub(crate) fn forget_offset_drag(&mut self) {
        self.offset_drag_void |= self.offset_drag.take().is_some();
    }

    pub(crate) fn clear_beat_analysis_range(&mut self) {
        self.beat_start.clear();
        self.beat_end.clear();
        self.beat_capture = None;
        self.beat_result.clear();
        self.beat_range_initialized = false;
    }

    fn set_beat_analysis_bounds(&mut self, start: Samples, end: Samples) {
        self.beat_start = start.to_string();
        self.beat_end = end.to_string();
        self.beat_result.clear();
    }
}

/// Read the edited bounds in samples so changing the counter, tempo, or timeline selection
/// cannot move a captured range.
fn beat_analysis_range(ui: &mut egui::Ui, app: &mut SoundApp) -> Option<(Samples, Samples)> {
    let captured = ui
        .horizontal(|ui| {
            let captured = ui.action(crate::localization::text("Capture Selection")).clicked();
            if captured {
                let selection = app.engine.session().edit.selection;
                app.ops.set_beat_analysis_bounds(selection.start, selection.end);
                app.ops.beat_range_initialized = true;
            }
            ui.caption(crate::localization::text("Samples"));
            captured
        })
        .inner;
    for (label, value) in [("Start", &mut app.ops.beat_start), ("End", &mut app.ops.beat_end)] {
        let changed = ui
            .horizontal(|ui| {
                let label = ui.caption(crate::localization::text(label));
                ui.add(crate::controls::Input::new(value).desired_width(120.0)).labelled_by(label.id).changed()
            })
            .inner;
        if changed {
            app.ops.beat_range_initialized = true;
            app.ops.beat_result.clear();
            app.ops.beat_capture = None;
        }
    }

    let bounds = app.ops.beat_start.trim().parse::<Samples>().ok().zip(app.ops.beat_end.trim().parse::<Samples>().ok());
    let range = checked_beat_analysis_range(bounds, app.engine.session().sample_rate);
    if captured {
        app.ops.beat_capture = Some(range);
        app.ops.beat_capture_count = app.ops.beat_capture_count.wrapping_add(1);
    }
    // Keep one live node with the same text on idle frames, without moving keyboard focus. Each
    // capture moves it to the other of two ids: a node that is new to the tree counts as a change,
    // while an unchanged label on the same node would not be announced again.
    let status = match app.ops.beat_capture {
        Some(Ok((start, end))) => crate::localized_format!("Captured analysis range from {start} to {end} samples.", start = start, end = end),
        Some(Err(error)) => error.guidance(),
        None => String::new(),
    };
    let id = ui.scope_id().with(("beat_capture_status", app.ops.beat_capture_count % 2));
    ui.ctx().register_accesskit_parent(id, ui.unique_id());
    ui.ctx().accesskit_node_builder(id, |node| {
        node.set_role(egui::accesskit::Role::Label);
        node.set_label(status);
        node.set_live(egui::accesskit::Live::Polite);
    });
    match range {
        Ok(range) => Some(range),
        Err(error) => {
            ui.add(crate::controls::report_text(error.guidance()));
            None
        }
    }
}

/// Why the Start and End fields do not give a range Beat Analysis can use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BeatRangeError {
    /// A field is empty or not a whole number of samples.
    Missing,
    NegativeStart,
    EndNotAfterStart,
    EndBeyondMax,
    TooLong,
}

impl BeatRangeError {
    fn guidance(self) -> String {
        match self {
            BeatRangeError::Missing | BeatRangeError::EndNotAfterStart => {
                crate::localization::text("Enter a start and an end in samples, with the end after the start.").to_owned()
            }
            BeatRangeError::NegativeStart => crate::localization::text("The start cannot be negative.").to_owned(),
            BeatRangeError::EndBeyondMax => crate::localized_format!("The end cannot be beyond {max} samples.", max = MAX_POSITION),
            BeatRangeError::TooLong => crate::localized_format!("Analyze at most {minutes} minutes at a time.", minutes = BEAT_ANALYSIS_MAX_MINUTES),
        }
    }
}

fn checked_beat_analysis_range(bounds: Option<(Samples, Samples)>, sample_rate: SampleRate) -> Result<(Samples, Samples), BeatRangeError> {
    let (start, end) = bounds.ok_or(BeatRangeError::Missing)?;
    if start < 0 {
        return Err(BeatRangeError::NegativeStart);
    }
    if end <= start {
        return Err(BeatRangeError::EndNotAfterStart);
    }
    if end > MAX_POSITION {
        return Err(BeatRangeError::EndBeyondMax);
    }
    if end - start > sample_rate.samples(f64::from(BEAT_ANALYSIS_MAX_MINUTES) * 60.0) {
        return Err(BeatRangeError::TooLong);
    }
    Ok((start, end))
}

/// Beat Analysis window: sensitivity, separate and set-tempo options, Analyze and Apply results, and Identify Beat.
fn beat_detective(app: &mut SoundApp, ctx: &egui::Context) {
    let mut open = app.ui.show_beat_detective;
    if !open {
        app.ops.beat_capture = None;
        app.ops.beat_window_shown = false;
        return;
    }
    // Seed once for this document, when the window opens on a valid selection. Once a field holds
    // text or was filled, empty fields may be a deliberate edit and stay empty.
    let just_opened = !std::mem::replace(&mut app.ops.beat_window_shown, true);
    if just_opened && !app.ops.beat_range_initialized {
        if !app.ops.beat_start.is_empty() || !app.ops.beat_end.is_empty() {
            app.ops.beat_range_initialized = true;
        } else {
            let session = app.engine.session();
            let selection = session.edit.selection;
            if let Ok((start, end)) = checked_beat_analysis_range(Some((selection.start, selection.end)), session.sample_rate) {
                app.ops.set_beat_analysis_bounds(start, end);
                app.ops.beat_range_initialized = true;
            }
        }
    }
    let window = egui::Window::new(crate::localization::text("Beat Analysis")).id(egui::Id::unique("Beat Analysis")).default_size(vec2(360.0, 220.0));
    crate::os_dialog::tool(ctx, window, &mut open, "Beat Analysis", crate::os_dialog::Size::Free(vec2(360.0, 220.0), egui::Vec2::ZERO), |ui| {
        ui.caption(crate::localization::text("Analyses the captured range on the selected tracks."));
        let range = beat_analysis_range(ui, app);
        if crate::controls::slider(ui, &mut app.ops.beat_sensitivity, 0.0..=1.0, crate::localization::text("Sensitivity")).changed() {
            app.ops.beat_result.clear();
        }
        if subdivision_menu(ui, &mut app.ops.beat_subdivision) {
            app.ops.beat_result.clear();
        }
        crate::widgets::checkbox(ui, &mut app.ops.beat_separate, crate::localization::text("Separate clips at detected beats"));
        crate::widgets::checkbox(ui, &mut app.ops.beat_set_tempo, crate::localization::text("Set the session tempo from the beats"));
        ui.horizontal(|ui| {
            let analyze = ui.add_enabled_control(range.is_some(), crate::controls::Action::new(crate::localization::text("Analyze"))).clicked();
            let apply = ui
                .add_enabled_control(range.is_some(), crate::controls::Action::new(egui::RichText::new(crate::localization::text("Apply")).strong()))
                .clicked();
            if let Some((start, end)) = range.filter(|_| analyze || apply) {
                let mut p = json!({
                    "start": start, "end": end, "sensitivity": app.ops.beat_sensitivity,
                    "separate": apply && app.ops.beat_separate, "set_tempo": apply && app.ops.beat_set_tempo,
                });
                if !app.ops.beat_subdivision.is_empty() {
                    p["subdivision"] = json!(app.ops.beat_subdivision);
                }
                let r = app.run("event.beat_detective", p);
                app.ops.beat_result = r.map_or_else(|e| e, |v| v.to_string());
            }
        });
        ui.rule();
        // The meter fields mirror the meter where the measured span starts (on open and whenever
        // that start or that meter changes), so untouched controls send the meter already
        // there and Set Tempo writes no redundant meter event.
        let (span_start, meter_num, meter_den) = identify_meter(app);
        sync_identify_meter_fields(&mut app.ops, span_start, meter_num, meter_den);
        ui.horizontal(|ui| {
            ui.caption(crate::localization::text("Identify Beat: selection (or up to the cursor) is"));
            ui.add(crate::controls::Number::new(&mut app.ops.identify_bars).range(0..=999))
                .accessible_name(crate::localization::text("Identify beat bars"));
            ui.caption(crate::localization::text("bar(s)"));
            ui.add(crate::controls::Number::new(&mut app.ops.identify_beats).range(0..=63))
                .accessible_name(crate::localization::text("Identify beat beats"));
            ui.caption(crate::localization::text("beat(s) at"));
            ui.add(crate::controls::Number::new(&mut app.ops.identify_meter_num).range(1..=64))
                .accessible_name(crate::localization::text("Identify meter numerator"));
            ui.caption(crate::localization::text("/"));
            let den = crate::controls::Picker::new("identify_den").selected_text(app.ops.identify_meter_den.to_string()).show_ui(ui, |ui| {
                for d in [2u32, 4, 8, 16] {
                    ui.choose(&mut app.ops.identify_meter_den, d, d.to_string());
                }
            });
            den.response.accessible_name(crate::localization::text("Identify meter denominator"));
            if ui.action(crate::localization::text("Set Tempo")).clicked() {
                let mut p = json!({"bars": app.ops.identify_bars, "beats": app.ops.identify_beats});
                if app.ops.identify_meter_num != meter_num || app.ops.identify_meter_den != meter_den {
                    p["numerator"] = json!(app.ops.identify_meter_num);
                    p["denominator"] = json!(app.ops.identify_meter_den);
                }
                let r = app.run("event.identify_beat", p);
                app.ops.beat_result = r.map_or_else(|e| e, |v| v.to_string());
            }
        });
        if !app.ops.beat_result.is_empty() {
            let s = app.ops.beat_result.clone();
            ui.add(crate::controls::report_text(egui::RichText::new(clip(s, 300)).small()));
        }
    });
    app.ui.show_beat_detective = open;
}

/// Which hits Beat Analysis keeps: every one, or those on a note value, straight, dotted or triplet.
fn subdivision_menu(ui: &mut egui::Ui, value: &mut String) -> bool {
    use crate::localization::text;
    use crate::toolbar::{note_value_id, note_value_name};
    use soundcraft_time::NoteValue;
    let notes = [NoteValue::Quarter, NoteValue::Eighth, NoteValue::Sixteenth, NoteValue::ThirtySecond];
    let options = notes.into_iter().flat_map(|note| {
        let name = note_value_name(note);
        [
            (note_value_id(note).to_owned(), name.to_owned()),
            (format!("{}.", note_value_id(note)), crate::localized_format!("{value}, dotted", value = name)),
            (format!("{}t", note_value_id(note)), crate::localized_format!("{value}, triplet", value = name)),
        ]
    });
    let options: Vec<(String, String)> = std::iter::once((String::new(), text("Every hit").to_owned())).chain(options).collect();
    let shown = options.iter().find(|(id, _)| id == value).or(options.first()).map(|(_, name)| name.clone()).unwrap_or_default();
    let mut changed = false;
    ui.horizontal(|ui| {
        let label = ui.caption(text("Subdivision"));
        ui.spacing_mut().combo_height = 320.0;
        let menu = crate::controls::Picker::new("beat_subdivision").width(140.0).selected_text(shown).show_ui(ui, |ui| {
            for (id, name) in options {
                if ui.choose(value, id, name).changed() {
                    changed = true;
                }
            }
        });
        menu.response.labelled_by(label.id).on_hover_text(text("Keeps the hit nearest each line of this note value, by the session's tempo"));
    });
    changed
}

/// Where Identify Beat's span starts, in ticks, and the session meter there. With only a cursor that is the last
/// tempo change before it, not the cursor.
fn identify_meter(app: &SoundApp) -> (i64, u32, u32) {
    let s = app.engine.session();
    let start = soundcraft_engine::cmd::identify_start_tick(&app.engine)
        .unwrap_or_else(|| s.tempo.samples_to_ticks(s.edit.selection.start.max(0), s.sample_rate));
    let m = s.tempo.meter_at_tick(start);
    (start, m.numerator, m.denominator)
}

/// Reload the Identify Beat meter only when the span's start or the session meter there
/// changes; otherwise a user's edits survive frames and closing/reopening the window.
fn sync_identify_meter_fields(ops: &mut OpsState, span_start: i64, meter_num: u32, meter_den: u32) {
    let key = (span_start, meter_num, meter_den);
    if ops.identify_meter_sel != Some(key) {
        ops.identify_meter_num = meter_num;
        ops.identify_meter_den = meter_den;
        ops.identify_meter_sel = Some(key);
    }
}

/// Command the Tempo Operations Apply button sends. Stretch uses `factor = start / end`
/// so a lower end BPM lengthens the selection (`event.tempo_stretch` has no `end_bpm`).
pub(crate) fn tempo_ops_apply(curve: &str, start_bpm: f64, end_bpm: f64) -> (&'static str, Value) {
    let start = if start_bpm.is_finite() { start_bpm.max(1.0) } else { 1.0 };
    let end = if end_bpm.is_finite() { end_bpm.max(1.0) } else { 1.0 };
    match curve {
        "constant" => ("event.tempo_constant", json!({"bpm": start_bpm})),
        "parabolic" => ("event.tempo_parabolic", json!({"start_bpm": start_bpm, "end_bpm": end_bpm})),
        "s-curve" => ("event.tempo_s_curve", json!({"start_bpm": start_bpm, "end_bpm": end_bpm})),
        "scale" => ("event.tempo_scale", json!({"factor": end / start})),
        "stretch" => ("event.tempo_stretch", json!({"factor": start / end})),
        _ => ("event.tempo_linear", json!({"start_bpm": start_bpm, "end_bpm": end_bpm})),
    }
}

/// Tempo Operations window: choose a curve and start/end tempo, then dispatch its command using the edit selection.
/// Constant sends only the start BPM; without a nonempty range, its command defaults to sample zero.
fn tempo_ops(app: &mut SoundApp, ctx: &egui::Context) {
    let mut open = app.ui.show_tempo_ops;
    if !open {
        return;
    }
    let window =
        egui::Window::new(crate::localization::text("Tempo Operations")).id(egui::Id::unique("Tempo Operations")).default_size(vec2(360.0, 200.0));
    crate::os_dialog::tool(ctx, window, &mut open, "Tempo Operations", crate::os_dialog::Size::Free(vec2(360.0, 200.0), egui::Vec2::ZERO), |ui| {
        crate::controls::Picker::from_label(crate::localization::text("Curve"))
            .selected_text(crate::localization::text(&app.ops.tempo_curve))
            .show_ui(ui, |ui| {
                for c in ["constant", "linear", "parabolic", "s-curve", "scale", "stretch"] {
                    ui.choose(&mut app.ops.tempo_curve, c.to_string(), crate::localization::text(c));
                }
            });
        ui.horizontal(|ui| {
            let label = ui.caption(crate::localization::text("start bpm "));
            ui.add(crate::controls::Number::new(&mut app.ops.tempo_start).range(5.0..=999.0)).labelled_by(label.id)
        })
        .inner
        .accessible_name(crate::localization::text("Start tempo (BPM)"));
        ui.horizontal(|ui| {
            let label = ui.caption(crate::localization::text("end bpm "));
            ui.add(crate::controls::Number::new(&mut app.ops.tempo_end).range(5.0..=999.0)).labelled_by(label.id)
        })
        .inner
        .accessible_name(crate::localization::text("End tempo (BPM)"));
        ui.caption(
            egui::RichText::new(crate::localization::text(
                "Applies across the edit selection (constant: at the insertion point; scale: factor = end / start; stretch: factor = start / end).",
            ))
            .small(),
        );
        if app.ops.tempo_curve == "scale" && app.engine.session().edit.selection.is_empty() {
            ui.caption(egui::RichText::new(crate::localization::text("Nothing is selected: changes every tempo of the session.")).small());
        }
        if ui.action(egui::RichText::new(crate::localization::text("Apply")).strong()).clicked() {
            let (id, p) = tempo_ops_apply(&app.ops.tempo_curve, app.ops.tempo_start, app.ops.tempo_end);
            let r = app.run(id, p);
            result_line(ui, &r);
        }
    });
    app.ui.show_tempo_ops = open;
}

/// Time Operations window: insert a duration in seconds at the selection start, cut the edit selection, change the
/// meter, or move the song start to the selection start.
fn time_ops(app: &mut SoundApp, ctx: &egui::Context) {
    let mut open = app.ui.show_time_ops;
    if !open {
        return;
    }
    let window =
        egui::Window::new(crate::localization::text("Time Operations")).id(egui::Id::unique("Time Operations")).default_size(vec2(360.0, 200.0));
    crate::os_dialog::tool(ctx, window, &mut open, "Time Operations", crate::os_dialog::Size::Free(vec2(360.0, 200.0), egui::Vec2::ZERO), |ui| {
        crate::controls::Picker::from_label(crate::localization::text("Operation"))
            .selected_text(crate::localization::text(&app.ops.time_op))
            .show_ui(ui, |ui| {
                for c in ["insert", "cut", "change meter", "move song start"] {
                    ui.choose(&mut app.ops.time_op, c.to_string(), crate::localization::text(c));
                }
            });
        match app.ops.time_op.as_str() {
            "change meter" => {
                ui.horizontal(|ui| {
                    ui.add(crate::controls::Number::new(&mut app.ops.meter_num).range(1..=64))
                        .accessible_name(crate::localization::text("Meter numerator"));
                    ui.caption(crate::localization::text("/"));
                    let den = crate::controls::Picker::new("den").selected_text(app.ops.meter_den.to_string()).show_ui(ui, |ui| {
                        for d in [2u32, 4, 8, 16] {
                            ui.choose(&mut app.ops.meter_den, d, d.to_string());
                        }
                    });
                    den.response.accessible_name(crate::localization::text("Meter denominator"));
                });
            }
            "insert" => {
                ui.add(crate::controls::Number::new(&mut app.ops.time_seconds).range(0.0..=3600.0).unit(" s"))
                    .accessible_name(crate::localization::text("Time (seconds)"));
            }
            _ => {
                ui.caption(egui::RichText::new(crate::localization::text("Uses the edit selection.")).small());
            }
        }
        if ui.action(egui::RichText::new(crate::localization::text("Apply")).strong()).clicked() {
            let at = app.engine.session().edit.selection.start;
            let r = match app.ops.time_op.as_str() {
                "insert" => app.run("event.insert_time", json!({"start": at, "length": {"seconds": app.ops.time_seconds}})),
                "cut" => app.run("event.cut_time", json!({})),
                "change meter" => app.run("event.meter", json!({"numerator": app.ops.meter_num, "denominator": app.ops.meter_den, "at": at})),
                _ => app.run("event.move_song_start", json!({"to": at})),
            };
            result_line(ui, &r);
        }
    });
    app.ui.show_time_ops = open;
}

/// The ways Change Duration sets the lengths, each with its name in the window.
const DURATION_MODES: [(&str, &str); 3] = [("scale", "scale"), ("set", "set length"), ("legato", "extend to next note")];

/// The lengths Change Duration sets, in ticks (960 per quarter note).
const NOTE_LENGTHS: [(&str, i64); 7] = [("1/1", 3840), ("1/2", 1920), ("1/4", 960), ("1/8", 480), ("1/8t", 320), ("1/16", 240), ("1/32", 120)];

/// The parameters of `event.change_duration` for what the window shows.
fn duration_params(ops: &OpsState) -> Value {
    match ops.duration_mode.as_str() {
        "set" => json!({"set": NOTE_LENGTHS.iter().find(|(note, _)| *note == ops.duration_note).map_or(240, |(_, ticks)| *ticks)}),
        "legato" => json!({"legato": ops.duration_gap}),
        _ => json!({"scale": ops.duration_scale / 100.0}),
    }
}

fn midi_ops(app: &mut SoundApp, ctx: &egui::Context) {
    let mut open = app.ui.show_midi_ops;
    if !open {
        return;
    }
    let window =
        egui::Window::new(crate::localization::text("MIDI Operations")).id(egui::Id::unique("MIDI Operations")).default_size(vec2(360.0, 220.0));
    crate::os_dialog::tool(ctx, window, &mut open, "MIDI Operations", crate::os_dialog::Size::Free(vec2(360.0, 220.0), egui::Vec2::ZERO), |ui| {
        crate::controls::Picker::from_label(crate::localization::text("Operation"))
            .selected_text(crate::localization::text(&app.ops.midi_op))
            .show_ui(ui, |ui| {
                for c in [
                    "quantize",
                    "transpose",
                    "change velocity",
                    "change duration",
                    "humanize",
                    SELECT_SPLIT,
                    "flatten performance",
                    "restore performance",
                ] {
                    ui.choose(&mut app.ops.midi_op, c.to_string(), crate::localization::text(c));
                }
            });
        if app.ops.midi_op == SELECT_SPLIT {
            select_split(app, ui);
            return;
        }
        match app.ops.midi_op.as_str() {
            "quantize" => {
                crate::controls::Picker::from_label(crate::localization::text("Grid")).selected_text(app.ops.quant_grid.clone()).show_ui(ui, |ui| {
                    for g in ["1/4", "1/8", "1/8t", "1/16", "1/16t", "1/32"] {
                        ui.choose(&mut app.ops.quant_grid, g.to_string(), g);
                    }
                });
                crate::controls::slider(ui, &mut app.ops.quant_strength, 0.0..=100.0, crate::localization::text("Strength %"));
                crate::controls::slider(ui, &mut app.ops.quant_swing, 0.0..=100.0, crate::localization::text("Swing %"));
            }
            "transpose" => {
                crate::controls::slider(ui, &mut app.ops.transpose, -48..=48, crate::localization::text("Semitones"));
            }
            "change velocity" => {
                crate::controls::slider(ui, &mut app.ops.velocity_add, -127..=127, crate::localization::text("Add"));
            }
            "change duration" => {
                let current = DURATION_MODES.iter().find(|(mode, _)| *mode == app.ops.duration_mode).unwrap_or(&DURATION_MODES[0]).1;
                crate::controls::Picker::from_label(crate::localization::text("Change")).selected_text(crate::localization::text(current)).show_ui(
                    ui,
                    |ui| {
                        for (mode, label) in DURATION_MODES {
                            ui.choose(&mut app.ops.duration_mode, mode.to_string(), crate::localization::text(label));
                        }
                    },
                );
                match app.ops.duration_mode.as_str() {
                    "set" => {
                        crate::controls::Picker::from_label(crate::localization::text("Length"))
                            .selected_text(app.ops.duration_note.clone())
                            .show_ui(ui, |ui| {
                                for (note, _) in NOTE_LENGTHS {
                                    ui.choose(&mut app.ops.duration_note, note.to_string(), note);
                                }
                            });
                    }
                    "legato" => {
                        crate::controls::slider(ui, &mut app.ops.duration_gap, 0..=480, crate::localization::text("Gap (ticks)"));
                    }
                    _ => {
                        crate::controls::duration_slider(ui, &mut app.ops.duration_scale, 10.0..=400.0, crate::localization::text("Length %"));
                    }
                }
            }
            "humanize" => {
                humanize_controls(ui, &mut app.ops);
            }
            _ => {}
        }
        ui.caption(egui::RichText::new(crate::localization::text("Applies to the selected MIDI clips (or those under the selection).")).small());
        if ui.action(egui::RichText::new(crate::localization::text("Apply")).strong()).clicked() {
            let r = match app.ops.midi_op.as_str() {
                "quantize" => {
                    app.run("event.quantize", json!({"grid": app.ops.quant_grid, "strength": app.ops.quant_strength, "swing": app.ops.quant_swing}))
                }
                "transpose" => app.run("event.transpose", json!({"semitones": app.ops.transpose})),
                "change velocity" => app.run("event.change_velocity", json!({"add": app.ops.velocity_add})),
                "humanize" => apply_humanize(app, ctx, None),
                "change duration" => app.run("event.change_duration", duration_params(&app.ops)),
                "flatten performance" => app.run("event.flatten_performance", json!({})),
                _ => app.run("event.restore_performance", json!({})),
            };
            result_line(ui, &r);
        }
    });
    app.ui.show_midi_ops = open;
}

/// How one Select/Split Notes criterion's fields show and read their numbers.
struct BoundFormat<F, P> {
    /// Sets the field's range and how it shows its number.
    field: F,
    /// Reads typed text as a number, or `None`.
    parse: P,
}

/// One Select/Split Notes criterion: a checkbox that turns it on, then the range it picks, each
/// field shown and read as `format` says. Returns the checkbox.
fn criterion<F, P>(
    ui: &mut egui::Ui,
    on: &mut bool,
    names: [&str; 3],
    range: &mut (i64, i64),
    format: &BoundFormat<F, P>,
    unreadable: &mut Option<(egui::Id, String, String)>,
) -> egui::Response
where
    F: Fn(egui::DragValue<'_>) -> egui::DragValue<'_>,
    P: Fn(&str) -> Option<f64>,
{
    let [label, from, to] = names.map(crate::localization::text);
    ui.horizontal(|ui| {
        let checkbox = crate::widgets::checkbox(ui, on, label);
        ui.add_enabled_ui(*on, |ui| {
            bound_field(ui, &mut range.0, from, format, unreadable);
            ui.caption(crate::localization::text("to"));
            bound_field(ui, &mut range.1, to, format, unreadable);
        });
        checkbox
    })
    .inner
}

/// One bound's field. Typed text that doesn't read as a number leaves the number as it was, as
/// egui's field does. While the field holds that text it is kept in `unreadable`, so the actions
/// don't run on a number the field doesn't show; once the field gives the text up and shows its
/// number again, it is dropped.
fn bound_field<F, P>(ui: &mut egui::Ui, value: &mut i64, name: &str, format: &BoundFormat<F, P>, unreadable: &mut Option<(egui::Id, String, String)>)
where
    F: Fn(egui::DragValue<'_>) -> egui::DragValue<'_>,
    P: Fn(&str) -> Option<f64>,
{
    // The text the field read in this pass, if it read any, and whether it made a number.
    let read: std::cell::Cell<Option<(String, bool)>> = Default::default();
    let parse = |t: &str| {
        let v = (format.parse)(t);
        read.replace(Some((t.to_owned(), v.is_some())));
        v
    };
    let r = ui.add(crate::widgets::value_box((format.field)(egui::DragValue::new(value)).custom_parser(parse))).accessible_name(name);
    let mine = unreadable.as_ref().is_some_and(|(id, ..)| *id == r.id);
    match read.into_inner() {
        Some((text, false)) if r.has_focus() => *unreadable = Some((r.id, name.to_owned(), text)),
        Some(_) if mine => *unreadable = None,
        _ if mine && !r.has_focus() => *unreadable = None,
        _ => {}
    }
}

/// Typed text as a number, as egui's own field reads it: spaces ignored.
fn number_text(t: &str) -> Option<f64> {
    t.split_whitespace().collect::<String>().parse().ok()
}

/// A velocity field.
fn velocity_field(d: egui::DragValue<'_>) -> egui::DragValue<'_> {
    d.range(0..=127)
}

/// A pitch field: the number and its note name ("60 C3"). Typing a number alone works too.
fn pitch_field(d: egui::DragValue<'_>) -> egui::DragValue<'_> {
    d.range(0..=127).custom_formatter(|v, _| format!("{v:.0} {}", soundcraft_midi::note_name(v.clamp(0.0, 127.0) as u8)))
}

/// What a pitch field reads: its number, before the note name it shows.
fn pitch_text(t: &str) -> Option<f64> {
    t.split_whitespace().next()?.parse().ok()
}

/// A duration field: the ticks, and the note value they make exactly ("960 ticks (1/4)").
fn duration_field(d: egui::DragValue<'_>) -> egui::DragValue<'_> {
    let ticks = crate::localization::text("ticks");
    d.range(0..=TICKS_PER_QUARTER * 64).custom_formatter(move |v, _| {
        let t = v.round() as i64;
        match soundcraft_engine::cmd::note_value_name(t) {
            Some(value) => format!("{t} {ticks} ({value})"),
            None => format!("{t} {ticks}"),
        }
    })
}

/// What a duration field reads: ticks or a note value ("1/16", "1/8t"), as
/// `event.select_split_notes` does. The ` ticks (1/4)` the field shows after the number is
/// dropped, and spaces are ignored as in `number_text`, so "1 / 16" and "1/8 t" read as typed.
fn duration_text(t: &str) -> Option<f64> {
    let typed = t.split('(').next().unwrap_or(t);
    let ticks = crate::localization::text("ticks").to_lowercase();
    let joined: String = typed.split_whitespace().collect::<String>().to_lowercase();
    let word = ticks.split_whitespace().collect::<String>();
    let joined = [word.as_str(), "ticks", "tick"].into_iter().filter(|w| !w.is_empty()).find_map(|w| joined.strip_suffix(w)).unwrap_or(&joined);
    joined.parse().ok().or_else(|| soundcraft_engine::cmd::note_value_ticks(joined).map(|t| t as f64))
}

/// The Select/Split Notes criteria, shared by the MIDI Operations window and the MIDI Editor's
/// Select… popup: pitch, velocity and duration ranges, each turned on by its checkbox, and Invert
/// selection, which picks the notes outside them. Both show it, as they share its state. Returns
/// the first checkbox, so a caller can move the focus into the form.
pub(crate) fn select_split_controls(ui: &mut egui::Ui, o: &mut OpsState) -> egui::Response {
    // A field holds unreadable text only while it has the focus. One that stopped drawing, as the
    // popup closed or the editor hid, lost the focus with it and no longer shows the text, so it
    // can't keep the actions here off.
    if o.split_unreadable.as_ref().is_some_and(|(id, ..)| !ui.memory(|m| m.has_focus(*id))) {
        o.split_unreadable = None;
    }
    let u = &mut o.split_unreadable;
    let pitch = BoundFormat { field: pitch_field, parse: pitch_text };
    let first = criterion(ui, &mut o.split_by_pitch, ["Pitch", "Pitch from", "Pitch to"], &mut o.split_pitch, &pitch, u);
    let velocity = BoundFormat { field: velocity_field, parse: number_text };
    criterion(ui, &mut o.split_by_velocity, ["Velocity", "Velocity from", "Velocity to"], &mut o.split_velocity, &velocity, u);
    let duration = BoundFormat { field: duration_field, parse: duration_text };
    criterion(ui, &mut o.split_by_length, ["Duration", "Duration from", "Duration to"], &mut o.split_length, &duration, u);
    let hint = crate::localization::text("Type a duration in ticks or as a note value, such as 1/16 or 1/8t.");
    ui.caption(egui::RichText::new(hint).small());
    crate::widgets::checkbox(ui, &mut o.split_invert, crate::localization::text("Invert selection"))
        .on_hover_text(crate::localization::text("Pick the notes outside the ranges instead"));
    first
}

/// Why the Select/Split Notes actions can't run as the form stands: a bound's typed text doesn't
/// read, so they would run on the number it had before; or no criterion is on, so every note would
/// match, and Delete or Move would take the whole clip.
pub(crate) fn select_split_refusal(o: &OpsState) -> Option<String> {
    if let Some((_, field, text)) = &o.split_unreadable {
        return Some(if text.trim().is_empty() {
            crate::localized_format!("{field}: type a value.", field = field)
        } else {
            crate::localized_format!("{field}: can't read “{text}”.", field = field, text = text)
        });
    }
    let any = o.split_by_pitch || o.split_by_velocity || o.split_by_length;
    (!any).then(|| crate::localization::text("Turn on Pitch, Velocity or Duration to pick notes.").to_owned())
}

/// The Select/Split Notes action buttons: Select, Delete, Move to New Track and Copy to New Track.
/// Returns the clicked one's `action`. Given a reason in `disabled`, they are greyed out and say it.
pub(crate) fn select_split_actions(ui: &mut egui::Ui, disabled: Option<&str>) -> Option<&'static str> {
    let mut action = None;
    ui.horizontal_wrapped(|ui| {
        for (name, act) in [("Select", "select"), ("Delete", "delete"), ("Move to New Track", "split"), ("Copy to New Track", "copy")] {
            let button = ui.add_enabled_control(disabled.is_none(), crate::controls::Action::new(crate::localization::text(name)));
            if button.on_disabled_hover_text(disabled.unwrap_or_default()).clicked() {
                action = Some(act);
            }
        }
    });
    action
}

/// Runs Select/Split Notes `action` with the form's criteria, on `target`'s `clips` when given,
/// else on the selected MIDI clips. Returns what it did, in words, or why it failed.
pub(crate) fn run_select_split(app: &mut SoundApp, action: &str, target: Option<Value>) -> Result<String, String> {
    let mut p = select_split_params(&app.ops, action);
    if let (Some(Value::Object(t)), Some(p)) = (target, p.as_object_mut()) {
        p.extend(t);
    }
    match app.run("event.select_split_notes", p) {
        Ok(v) => Ok(select_split_done(app, action, &v)),
        Err(e) => Err(crate::localization::error_text(&e)),
    }
}

/// Select/Split Notes: pick the notes inside every range that is on, then select them in the MIDI
/// Editor, delete them, or move or copy them to a new instrument track.
fn select_split(app: &mut SoundApp, ui: &mut egui::Ui) {
    select_split_controls(ui, &mut app.ops);
    ui.caption(egui::RichText::new(crate::localization::text("Applies to the selected MIDI clips (or those under the selection).")).small());
    let refused = select_split_refusal(&app.ops);
    if let Some(why) = &refused {
        // The actions grey out away from the checkbox that did it: say why.
        let said = ui.caption(egui::RichText::new(why).small());
        ui.ctx().accesskit_node_builder(said.id, |node| node.set_live(egui::accesskit::Live::Polite));
    }
    if let Some(act) = select_split_actions(ui, refused.as_deref()) {
        let (Ok(said) | Err(said)) = run_select_split(app, act, None);
        app.ops.split_result = said;
    }
    if !app.ops.split_result.is_empty() {
        let said = ui.caption(egui::RichText::new(&app.ops.split_result).small().color(Tokens::current().text_dim));
        ui.ctx().accesskit_node_builder(said.id, |node| node.set_live(egui::accesskit::Live::Polite));
    }
}

/// The `event.select_split_notes` params for `action`, with only the criteria that are on.
pub(crate) fn select_split_params(o: &OpsState, action: &str) -> Value {
    let mut p = json!({"action": action});
    let ranges = [
        (o.split_by_pitch, "pitch", o.split_pitch),
        (o.split_by_velocity, "velocity", o.split_velocity),
        (o.split_by_length, "length", o.split_length),
    ];
    for (_, key, (from, to)) in ranges.into_iter().filter(|r| r.0) {
        p[format!("{key}_from")] = json!(from);
        p[format!("{key}_to")] = json!(to);
    }
    if o.split_invert {
        p["invert"] = json!(true);
    }
    p
}

/// The indices an `event.select_split_notes` result `v` gives for the notes that matched in
/// `clip`, as they were before the action ran.
fn matched_in(v: &Value, clip: soundcraft_model::ClipId) -> Vec<usize> {
    v["clips"]
        .as_array()
        .and_then(|cs| cs.iter().find(|c| c["clip"].as_u64() == Some(clip.0)))
        .and_then(|c| serde_json::from_value(c["indices"].clone()).ok())
        .unwrap_or_default()
}

/// That `count` notes moved to the new `tracks`.
pub(crate) fn moved_words(count: u64, tracks: &str) -> String {
    match count {
        1 => crate::localized_format!("Moved 1 note to {tracks}.", tracks = tracks),
        _ => crate::localized_format!("Moved {count} notes to {tracks}.", count = count, tracks = tracks),
    }
}

/// After a Select/Split Notes action: show a selection in the MIDI Editor, and say what happened.
/// An action that removed notes from the editor's clip has already dropped the selection there
/// (`follow_notes`).
fn select_split_done(app: &mut SoundApp, action: &str, v: &Value) -> String {
    let matched = v["matched"].as_u64().unwrap_or(0);
    if matched == 0 {
        return crate::localization::text("No notes match.").into();
    }
    match action {
        "select" => {
            let target = crate::panels::midi_editor::target_clip(app);
            let shown = target.map(|t| matched_in(v, t)).unwrap_or_default();
            if let Some(t) = target {
                // Only the piano roll shows a note selection. In the other views it would be out of
                // sight, and Delete there is Edit › Clear, which takes the whole clip.
                if MidiEditorView::current(app.engine.session()) != MidiEditorView::PianoRoll {
                    let _ = app.run("midi.editor_view", json!({"view": MidiEditorView::PianoRoll.id()}));
                }
                app.midi.select_notes(t, shown.clone());
            }
            let _ = app.run("window.midi_front", json!({}));
            if shown.len() as u64 != matched {
                crate::localized_format!(
                    "Matching notes: {count} in the selected clips, {shown} selected in the MIDI Editor.",
                    count = matched,
                    shown = shown.len()
                )
            } else if matched == 1 {
                crate::localized_format!("1 note selected.")
            } else {
                crate::localized_format!("{count} notes selected.", count = matched)
            }
        }
        "delete" if matched == 1 => crate::localized_format!("Deleted 1 note."),
        "delete" => crate::localized_format!("Deleted {count} notes.", count = matched),
        _ => {
            let s = app.engine.session();
            let names: Vec<String> = v["tracks"]
                .as_array()
                .map(|ts| ts.iter().filter_map(|t| s.track(soundcraft_model::TrackId(t.as_u64()?))).map(|t| t.name.clone()).collect())
                .unwrap_or_default();
            let tracks = names.join(", ");
            match (action, matched) {
                ("copy", 1) => crate::localized_format!("Copied 1 note to {tracks}.", tracks = tracks),
                ("copy", _) => crate::localized_format!("Copied {count} notes to {tracks}.", count = matched, tracks = tracks),
                _ => moved_words(matched, &tracks),
            }
        }
    }
}

/// The Humanize form shared by the MIDI Operations window and the MIDI Editor's toolbar: per
/// property, how far it may move either way, where 0 leaves it alone. Returns the first slider, so a
/// caller can move the focus into the form.
pub(crate) fn humanize_controls(ui: &mut egui::Ui, ops: &mut OpsState) -> egui::Response {
    egui::Grid::new("humanize_controls")
        .num_columns(2)
        .spacing([8.0, 6.0])
        .show(ui, |ui| {
            ui.caption(crate::localization::text("Velocity"));
            let first =
                ui.add(egui::Slider::new(&mut ops.humanize_velocity, 0..=64).prefix("± ")).accessible_name(crate::localization::text("Velocity"));
            ui.end_row();
            ui.caption(crate::localization::text("Timing"));
            ui.add(egui::Slider::new(&mut ops.humanize_timing, 0..=120).prefix("± ").suffix(crate::localization::text(" ticks")))
                .accessible_name(crate::localization::text("Timing"))
                .on_hover_text(crate::localization::text("960 ticks = one quarter note"));
            ui.end_row();
            ui.caption(crate::localization::text("Duration"));
            ui.add(egui::Slider::new(&mut ops.humanize_duration, 0..=50).prefix("± ").suffix(" %"))
                .accessible_name(crate::localization::text("Duration"));
            ui.end_row();
            first
        })
        .inner
}

/// The `event.humanize` parameters for the form, plus `target` (`clip`, `indices`) when given: only
/// the amounts above 0, or `None` when every one is 0 (so nothing would change).
pub(crate) fn humanize_params(ops: &OpsState, target: Option<Value>) -> Option<Value> {
    let mut p = serde_json::Map::new();
    for (key, amount) in [("velocity", ops.humanize_velocity), ("timing", ops.humanize_timing), ("duration", ops.humanize_duration)] {
        if amount > 0 {
            p.insert(key.into(), json!(amount));
        }
    }
    if p.is_empty() {
        return None;
    }
    p.insert("seed".into(), json!(ops.humanize_seed));
    if let Some(Value::Object(t)) = target {
        p.extend(t);
    }
    Some(Value::Object(p))
}

/// Runs Humanize with the form's settings, on `target` (`clip`, `indices`) when given, else on the
/// selected MIDI clips. A success moves the seed on, so Undo then Apply gives a new variation, and
/// is announced rather than written to the status line: the change is in the notes, away from the
/// focus, and a status-line message would stay after a later Humanize elsewhere or an Undo. A
/// refusal goes to the status line until Humanize next succeeds, as [`SoundApp::run`] reports a
/// command's errors.
pub(crate) fn apply_humanize(app: &mut SoundApp, ctx: &egui::Context, target: Option<Value>) -> Result<Value, String> {
    let Some(p) = humanize_params(&app.ops, target) else {
        let e = crate::localization::text("Set velocity, timing or duration above 0.").to_string();
        app.show_command_error_text("event.humanize", e.clone());
        return Err(e);
    };
    let r = app.run("event.humanize", p);
    if let Ok(v) = &r {
        app.ops.humanize_seed = app.ops.humanize_seed.wrapping_add(1);
        let done = if v["notes"] == 1 {
            crate::localization::text("Humanized 1 note.").to_string()
        } else {
            crate::localized_format!("Humanized {n} notes.", n = v["notes"])
        };
        craft_ui::runtime::access::announce(ctx, done, craft_ui::runtime::access::Politeness::Polite);
    }
    r
}

fn rtp(app: &mut SoundApp, ctx: &egui::Context) {
    let mut open = app.ui.show_rtp;
    if !open {
        return;
    }
    let targets = app.engine.target_tracks();
    sync_rtp_form(&mut app.ops, app.engine.session(), targets, ctx.dragged_id().is_some());
    let window = egui::Window::new(crate::localization::text("MIDI Real-Time Properties"))
        .id(egui::Id::unique("MIDI Real-Time Properties"))
        .default_size(vec2(340.0, 200.0));
    crate::os_dialog::tool(
        ctx,
        window,
        &mut open,
        "MIDI Real-Time Properties",
        crate::os_dialog::Size::Free(vec2(340.0, 200.0), egui::Vec2::ZERO),
        |ui| {
            ui.caption(crate::localization::text("Non-destructive, applied at playback to the selected MIDI tracks."));
            let mut changed = RtpChanged::default();
            changed.velocity = crate::controls::slider(ui, &mut app.ops.rtp_velocity, -127..=127, crate::localization::text("Velocity +")).changed();
            changed.transpose = crate::controls::slider(ui, &mut app.ops.rtp_transpose, -48..=48, crate::localization::text("Transpose")).changed();
            changed.duration =
                crate::controls::duration_slider(ui, &mut app.ops.rtp_duration, 1.0..=400.0, crate::localization::text("Duration %")).changed();
            changed.delay = crate::controls::slider(ui, &mut app.ops.rtp_delay, -960..=960, crate::localization::text("Delay (ticks)")).changed();
            if let Some(p) = rtp_params(changed, &app.ops) {
                let _ = app.engine.execute_merged("event.midi_rtp", &p, "rtp");
            }
            ui.horizontal(|ui| {
                if ui.action(crate::localization::text("Write to Notes")).clicked() {
                    let _ = app.run("track.write_midi_rtp", json!({}));
                }
                if ui.action(crate::localization::text("Clear")).clicked() {
                    let _ = app.run("event.midi_rtp", json!({"clear": true}));
                    app.ops.rtp_velocity = 0;
                    app.ops.rtp_transpose = 0;
                    app.ops.rtp_duration = 100.0;
                    app.ops.rtp_delay = 0;
                }
            });
        },
    );
    app.ui.show_rtp = open;
}

/// MIDI Track Offsets window: how much later (or earlier) each MIDI and instrument track plays, in
/// samples, with the same in milliseconds beside it.
fn midi_track_offsets(app: &mut SoundApp, ctx: &egui::Context) {
    let mut open = app.ui.show_midi_offsets;
    // A dropped drag is over once the pointer is let go.
    if !ctx.input(|i| i.pointer.any_down()) {
        app.ops.offset_drag_void = false;
    }
    if !open {
        app.ops.forget_offset_drag();
        return;
    }
    let s = app.engine.session();
    let rate = s.sample_rate;
    let rows: Vec<_> = s
        .tracks
        .iter()
        .filter(|t| t.kind.is_midi())
        .map(|t| (t.id, t.name.clone(), s.edit.value(&format!("midi.offset.{}", t.id.0), 0.0) as Samples))
        .collect();
    // Its track is gone: another one can get the same id later.
    if app.ops.offset_drag.is_some_and(|(track, _)| rows.iter().all(|(id, ..)| *id != track)) {
        app.ops.forget_offset_drag();
    }
    let shown = egui::Window::new(crate::localization::text("MIDI Track Offsets"))
        .id(egui::Id::unique("MIDI Track Offsets"))
        .open(&mut open)
        .default_size(vec2(400.0, 260.0))
        .show(ctx, |ui| {
            if rows.is_empty() {
                ui.caption(crate::localization::text("This session has no MIDI or instrument tracks."));
                return;
            }
            // An outline tells the fields and the button from the plain text, in the light theme above all.
            ui.visuals_mut().widgets.inactive.bg_stroke = egui::Stroke::new(1.0, Tokens::current().text_dim);
            ui.caption(crate::localization::text("A negative offset plays the track earlier, a positive one later."));
            let any = rows.iter().any(|(_, _, offset)| *offset != 0);
            let reset = ui.add_enabled_control(any, crate::controls::Action::new(crate::localization::text("Reset All"))).clicked();
            if reset {
                for (id, ..) in rows.iter().filter(|(_, _, offset)| *offset != 0) {
                    let _ = app.run("event.midi_track_offsets", json!({"track": id.0, "offset": 0}));
                }
            }
            ui.rule();
            egui::ScrollArea::vertical().auto_shrink([false, true]).show(ui, |ui| {
                egui::Grid::new("midi_track_offsets").num_columns(3).striped(true).spacing(vec2(16.0, 6.0)).show(ui, |ui| {
                    for heading in ["Track", "Samples", "Milliseconds"] {
                        ui.caption(egui::RichText::new(crate::localization::text(heading)).strong());
                    }
                    ui.end_row();
                    for (id, name, offset) in &rows {
                        let entered = midi_offset_row(ui, app, *id, name, *offset, rate);
                        // The click on Reset All also ends typing in a field: the reset wins.
                        if let Some(value) = entered.filter(|_| !reset) {
                            let _ = app.run("event.midi_track_offsets", json!({"track": id.0, "offset": value}));
                        }
                        ui.end_row();
                    }
                });
            });
        });
    crate::panels::escape_window(ctx, &shown, &mut open);
    app.ui.show_midi_offsets = open;
}

/// One track's row. Returns a newly typed or dragged offset for the track.
fn midi_offset_row(
    ui: &mut egui::Ui,
    app: &mut SoundApp,
    id: soundcraft_model::TrackId,
    name: &str,
    offset: Samples,
    rate: SampleRate,
) -> Option<Samples> {
    ui.scope(|ui| {
        ui.set_max_width(180.0);
        ui.add(crate::controls::Caption::new(name).truncate());
    });
    let dragged = app.ops.offset_drag.filter(|(track, _)| *track == id).map(|(_, value)| value);
    let mut value = dragged.unwrap_or(offset);
    let limit = rate.samples(MIDI_OFFSET_SECONDS);
    let field = ui
        .push_id(id.0, |ui| {
            let size = vec2(90.0, ui.spacing().interact_size.y);
            // The same layout as `add_sized`, so the field is the first widget of its own `Ui` and its id is known here.
            let layout = egui::Layout::centered_and_justified(ui.layout().main_dir());
            ui.allocate_ui_with_layout(size, layout, |ui| {
                // A drag of this field moves 1 ms in 4 points; an arrow key or a screen reader's step (which also
                // use the speed) moves one sample, even while another widget is being dragged.
                let own_drag = ui.ctx().is_being_dragged(ui.next_auto_id());
                let speed = if own_drag { rate.samples(0.001) as f64 / 4.0 } else { 1.0 };
                // An offset from a session file can lie outside the range: only one entered here is held to it.
                let field = egui::DragValue::new(&mut value).range(-limit..=limit).clamp_existing_to_range(false);
                ui.add(crate::widgets::value_box(field).speed(speed).update_while_editing(false))
            })
            .inner
        })
        .inner
        .accessible_name(crate::localized_format!("Offset in samples: {track}", track = name));
    // The drag was dropped (another session, or Undo or Redo): it sets nothing, and egui is told to end it.
    let voided = app.ops.offset_drag_void;
    if voided {
        if field.dragged() {
            ui.ctx().stop_dragging();
        }
        value = offset;
    }
    let dragging = !voided && field.dragged();
    if dragging {
        app.ops.offset_drag = Some((id, value));
    } else if dragged.is_some() {
        app.ops.offset_drag = None;
        // Escape ends a drag with the button still held: the offset stays as it was.
        if ui.input(|i| i.pointer.primary_down() || i.key_pressed(egui::Key::Escape)) {
            value = offset;
        }
    }
    ui.add(crate::controls::report_text(crate::localized_format!("{ms:.2} ms", ms = rate.seconds(value) * 1000.0)));
    (!dragging && value != offset).then_some(value)
}

/// Which of the form's controls the user changed this frame.
#[derive(Default, Clone, Copy)]
struct RtpChanged {
    velocity: bool,
    transpose: bool,
    duration: bool,
    delay: bool,
}

/// A form change submits only the properties the user touched: the command stores each key it is
/// sent, so sending untouched ones would overwrite the target's values with the form's (#444).
fn rtp_params(changed: RtpChanged, ops: &OpsState) -> Option<Value> {
    let mut p = serde_json::Map::new();
    if changed.velocity {
        p.insert("velocity".into(), json!(ops.rtp_velocity));
    }
    if changed.transpose {
        p.insert("transpose".into(), json!(ops.rtp_transpose));
    }
    if changed.duration {
        p.insert("duration".into(), json!(ops.rtp_duration));
    }
    if changed.delay {
        p.insert("delay".into(), json!(ops.rtp_delay));
    }
    (!p.is_empty()).then_some(Value::Object(p))
}

/// Velocity, transpose, duration % and delay, as the form shows them.
pub type RtpValues = (i64, i64, f64, i64);

/// Fills the form from the tracks it edits whenever the targets or their stored values change
/// (selection, undo, a command), so it never shows (and a control change never writes back) stale
/// values (#444). A slider being dragged keeps its value until it is released.
fn sync_rtp_form(ops: &mut OpsState, s: &soundcraft_model::Session, targets: Vec<soundcraft_model::TrackId>, dragging: bool) {
    let values = rtp_form_values(s, &targets);
    if ops.rtp_targets != targets || (ops.rtp_loaded != Some(values) && !dragging) {
        let (velocity, transpose, duration, delay) = values;
        ops.rtp_targets = targets;
        ops.rtp_loaded = Some(values);
        ops.rtp_velocity = velocity;
        ops.rtp_transpose = transpose;
        ops.rtp_duration = duration;
        ops.rtp_delay = delay;
    }
}

/// The values the form shows for `targets`: the first target's own Real-Time Properties, or the
/// neutral defaults when nothing is selected.
fn rtp_form_values(s: &soundcraft_model::Session, targets: &[soundcraft_model::TrackId]) -> RtpValues {
    let Some(&t) = targets.first() else { return (0, 0, 100.0, 0) };
    let value = |key: &str, d: f64| s.edit.value(&format!("rtp.{}.{key}", t.0), d);
    (
        value("velocity", 0.0).clamp(-127.0, 127.0) as i64,
        value("transpose", 0.0).clamp(-127.0, 127.0) as i64,
        value("duration", 100.0).clamp(1.0, 1000.0),
        value("delay", 0.0).clamp(-1e7, 1e7) as i64,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identify_meter_fields_follow_a_meter_change_at_the_same_selection() {
        let mut ops = OpsState::default();
        sync_identify_meter_fields(&mut ops, 48_000, 6, 8);
        assert_eq!((ops.identify_meter_num, ops.identify_meter_den), (6, 8));

        // Same selection and session meter: an edit is kept, including across close/reopen.
        ops.identify_meter_num = 5;
        sync_identify_meter_fields(&mut ops, 48_000, 6, 8);
        assert_eq!((ops.identify_meter_num, ops.identify_meter_den), (5, 8));

        // A meter edit or undo at the unchanged selection still refreshes the controls.
        sync_identify_meter_fields(&mut ops, 48_000, 7, 4);
        assert_eq!((ops.identify_meter_num, ops.identify_meter_den), (7, 4));
        sync_identify_meter_fields(&mut ops, 48_000, 6, 8);
        assert_eq!((ops.identify_meter_num, ops.identify_meter_den), (6, 8));
    }

    #[test]
    fn a_replacement_session_reloads_the_identify_meter_fields() {
        fn key(app: &SoundApp) -> (i64, u32, u32) {
            let s = app.engine.session();
            let sel_start = s.edit.selection.start;
            let t0 = s.tempo.samples_to_ticks(sel_start.max(0), s.sample_rate);
            let m = s.tempo.meter_at_tick(t0);
            (sel_start, m.numerator, m.denominator)
        }

        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        let first = key(&app);
        sync_identify_meter_fields(&mut app.ops, first.0, first.1, first.2);
        app.ops.identify_meter_num = 6;
        app.ops.identify_meter_den = 8;

        app.run("session.new", json!({})).unwrap();
        let replacement = key(&app);
        assert_eq!(replacement, first, "the regression needs the same selection and meter across the replacement");
        assert_eq!(app.ops.identify_meter_sel, None);

        sync_identify_meter_fields(&mut app.ops, replacement.0, replacement.1, replacement.2);
        assert_eq!((app.ops.identify_meter_num, app.ops.identify_meter_den), (replacement.1, replacement.2));
    }

    #[test]
    fn clip_does_not_split_a_multibyte_char() {
        // 'é' is 2 bytes, so byte 160 (and 300) falls inside one; slicing there used to panic.
        let s = format!("a{}", "é".repeat(400));
        for max in [160, 300] {
            let cut = clip(s.clone(), max);
            assert!(cut.len() < s.len() && cut.ends_with('…'), "{cut}");
            assert!(s.starts_with(cut.trim_end_matches('…')));
        }
        assert_eq!(clip("short".to_string(), 160), "short");
        assert_eq!(clip("é".repeat(160), 160), "é".repeat(160));
    }

    /// The menu item and its shortcut open the window on Change Duration, and only Apply changes the notes.
    #[test]
    fn change_duration_asks_before_it_changes_the_notes() {
        use egui_kittest::kittest::Queryable;
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.run("track.new", json!({"kind": "instrument"})).unwrap();
        let t = app.engine.session().tracks.last().unwrap().id;
        let notes = json!([{"pitch": 60, "start_ticks": 0, "length_ticks": 200}, {"pitch": 62, "start_ticks": 960, "length_ticks": 200}]);
        app.run("event.retrospective_record", json!({"track": t.0, "notes": notes})).unwrap();
        let clip = app.engine.session().track(t).unwrap().clips()[0].clone();
        app.run("edit.select", json!({"tracks": [t.0], "start": clip.start, "end": clip.end(), "clips": [clip.id.0]})).unwrap();
        let first_length = |app: &SoundApp| match &app.engine.session().track(t).unwrap().clips()[0].content {
            soundcraft_model::ClipContent::Midi { sequence } => sequence.notes[0].length,
            _ => panic!("a MIDI clip"),
        };
        let path = "Event > MIDI Operations > Change Duration...";
        let id = crate::menus::command_for_path(path, &crate::menus::ui_aliases()).unwrap();
        crate::menus::invoke_menu(&mut app, &id, path);
        assert!(std::mem::take(&mut app.ui.show_midi_ops), "from the menu");
        assert!(crate::menus::invoke_shortcut_dialog(&mut app, &id) && app.ui.show_midi_ops, "from its shortcut");
        assert_eq!(first_length(&app), 200, "nothing changes before Apply");
        let mut h = egui_kittest::Harness::builder()
            .with_context_setup(crate::framework::install_headless)
            .build_ui_state(|ui, app: &mut SoundApp| midi_ops(app, ui.ctx()), app);
        for (mode, length) in [("scale", 100), ("set", 480), ("legato", 950)] {
            let ops = &mut h.state_mut().ops;
            (ops.duration_mode, ops.duration_scale, ops.duration_note, ops.duration_gap) = (mode.into(), 50.0, "1/8".into(), 10);
            h.run_steps(2);
            h.get_by_label("Apply").click();
            h.run_steps(2);
            assert_eq!(first_length(h.state()), length, "{mode}");
        }
    }

    #[test]
    fn stretch_uses_start_over_end_and_scale_uses_end_over_start() {
        let (id, p) = tempo_ops_apply("stretch", 120.0, 60.0);
        assert_eq!(id, "event.tempo_stretch");
        assert!((p["factor"].as_f64().unwrap() - 2.0).abs() < 1e-9, "{p}");
        let (_, p) = tempo_ops_apply("stretch", 120.0, 120.0);
        assert!((p["factor"].as_f64().unwrap() - 1.0).abs() < 1e-9, "{p}");
        let (id, p) = tempo_ops_apply("scale", 120.0, 60.0);
        assert_eq!(id, "event.tempo_scale");
        assert!((p["factor"].as_f64().unwrap() - 0.5).abs() < 1e-9, "{p}");
        let (_, p) = tempo_ops_apply("stretch", f64::NAN, f64::INFINITY);
        assert!((p["factor"].as_f64().unwrap() - 1.0).abs() < 1e-9, "{p}");
        let (id, p) = tempo_ops_apply("linear", 100.0, 140.0);
        assert_eq!(id, "event.tempo_linear");
        assert_eq!(p["end_bpm"], 140.0);
    }

    /// Spaces in a typed duration don't change what it means, and the text the field shows reads
    /// back as the number it shows.
    #[test]
    fn a_duration_typed_with_spaces_reads_as_without() {
        let eighth_triplet = soundcraft_engine::cmd::note_value_ticks("1/8t").map(|t| t as f64);
        assert_eq!(duration_text("1/8 t"), eighth_triplet);
        assert_eq!(duration_text("1 / 16"), soundcraft_engine::cmd::note_value_ticks("1/16").map(|t| t as f64));
        assert_eq!(duration_text("960 ticks (1/4)"), Some(960.0));
        assert_eq!(duration_text("320 ticks (1/8t)"), Some(320.0));
        assert_eq!(duration_text("1 000"), Some(1000.0));
        assert_eq!(duration_text("soon"), None);
        assert_eq!(duration_text(""), None);
    }

    /// The menu item opens the window on Change Velocity, and only Apply changes the notes.
    #[test]
    fn change_velocity_from_the_menu_opens_the_window() {
        use egui_kittest::kittest::Queryable;
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.run("track.new", json!({"kind": "instrument"})).unwrap();
        let t = app.engine.session().tracks.last().unwrap().id;
        app.run("event.retrospective_record", json!({"track": t.0, "notes": [{"pitch": 60, "start_ticks": 0, "velocity": 50}]})).unwrap();
        let clip = app.engine.session().track(t).unwrap().clips()[0].clone();
        app.run("edit.select", json!({"tracks": [t.0], "start": clip.start, "end": clip.end(), "clips": [clip.id.0]})).unwrap();
        let before = app.engine.undo_history().len();
        let path = "Event > MIDI Operations > Change Velocity...";
        let id = crate::menus::command_for_path(path, &crate::menus::ui_aliases()).unwrap();
        crate::menus::invoke_menu(&mut app, &id, path);
        assert!(std::mem::take(&mut app.ui.show_midi_ops));
        assert!(crate::menus::invoke_shortcut_dialog(&mut app, &id) && app.ui.show_midi_ops, "from a shortcut");
        assert_eq!(app.engine.undo_history().len(), before, "nothing changes before Apply");
        app.ops.velocity_add = 20;
        let mut h = egui_kittest::Harness::builder()
            .with_context_setup(crate::framework::install_headless)
            .build_ui_state(|ui, app: &mut SoundApp| midi_ops(app, ui.ctx()), app);
        h.run_steps(2);
        h.get_by_label("Apply").click();
        h.run_steps(2);
        let soundcraft_model::ClipContent::Midi { sequence } = &h.state().engine.session().track(t).unwrap().clips()[0].content else { panic!() };
        assert_eq!(sequence.notes[0].velocity, 70);
    }

    /// Scale works on the edit selection, as the window says. Without one it changes the whole session, and the window
    /// says that too.
    #[test]
    fn scale_changes_the_selection_and_the_window_says_when_it_changes_everything() {
        use egui_kittest::kittest::Queryable;
        let app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        let mut h = egui_kittest::Harness::builder()
            .with_context_setup(crate::framework::install_headless)
            .build_ui_state(|ui, app: &mut SoundApp| tempo_ops(app, ui.ctx()), app);
        h.state_mut().ui.show_tempo_ops = true;
        let everything = "Nothing is selected: changes every tempo of the session.";
        for (curve, selection, said) in [("linear", 0..0, false), ("scale", 0..0, true), ("scale", 48_000..96_000, false)] {
            let app = h.state_mut();
            app.ops = OpsState { tempo_curve: curve.into(), tempo_start: 120.0, tempo_end: 60.0, ..OpsState::default() };
            app.engine.session_mut().edit.selection = soundcraft_time::Range::new(selection.start, selection.end);
            h.run_steps(2);
            assert_eq!(h.query_by_label(everything).is_some(), said, "{curve}, {selection:?}");
        }
        h.get_by_label("Apply").click();
        h.run_steps(2);
        let s = h.state().engine.session();
        let bpm = |at: i64| s.tempo.tempo_at_tick(s.tempo.samples_to_ticks(at, s.sample_rate));
        assert_eq!([bpm(0), bpm(48_000), bpm(480_000)], [120.0, 60.0, 120.0]);
    }

    /// Moving the song start back from the window says on the status line when changes went with the time, and only then.
    #[test]
    fn move_song_start_says_when_changes_went_with_the_time() {
        use egui_kittest::kittest::Queryable;
        for tempo_change in [false, true] {
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            app.run("event.move_song_start", json!({"to": 480_000})).unwrap();
            if tempo_change {
                app.run("event.tempo", json!({"bpm": 90, "at": 96_000})).unwrap();
            }
            app.engine.session_mut().edit.selection = soundcraft_time::Range::point(0);
            app.ops.time_op = "move song start".into();
            app.ui.show_time_ops = true;
            app.ui.status = String::new();
            let mut h = egui_kittest::Harness::builder()
                .with_context_setup(crate::framework::install_headless)
                .build_ui_state(|ui, app: &mut SoundApp| time_ops(app, ui.ctx()), app);
            h.run_steps(2);
            h.get_by_label("Apply").click();
            h.run_steps(2);
            assert_eq!(h.state().engine.session().edit.value("song.start", -1.0), 0.0);
            assert_eq!(h.state().ui.status.contains("Undo"), tempo_change, "{}", h.state().ui.status);
            if tempo_change {
                // Undo brings the changes back: the warning goes, and a status about something else stays.
                h.state_mut().run("edit.undo", json!({})).unwrap();
                assert!(h.state().ui.status.is_empty(), "{}", h.state().ui.status);
                h.state_mut().run("edit.redo", json!({})).unwrap();
                h.state_mut().ui.status = "Something else".into();
                h.state_mut().run("edit.undo", json!({})).unwrap();
                assert_eq!(h.state().ui.status, "Something else");
                // A later move that loses nothing clears the warning.
                h.state_mut().run("edit.redo", json!({})).unwrap();
                h.state_mut().ui.status = crate::localization::text(
                    "The time taken away had tempo, meter, key or automation changes in it, and they went with it. Undo brings them back.",
                )
                .into();
                h.state_mut().run("event.move_song_start", json!({"to": 0})).unwrap();
                assert!(h.state().ui.status.is_empty(), "{}", h.state().ui.status);
            }
        }
    }

    /// The changes-lost note says Undo brings them back, so it goes once another edit is the next Undo, and a status
    /// about something else stays.
    #[test]
    fn song_start_warning_goes_when_another_edit_follows_the_move() {
        for later_edit in [true, false] {
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            app.run("event.move_song_start", json!({"to": 480_000})).unwrap();
            app.run("event.tempo", json!({"bpm": 90, "at": 96_000})).unwrap();
            app.run("event.move_song_start", json!({"to": 0})).unwrap();
            assert!(app.ui.status.contains("Undo"), "{}", app.ui.status);
            if later_edit {
                app.run("event.tempo", json!({"bpm": 100, "at": 48_000})).unwrap();
                assert!(app.ui.status.is_empty(), "{}", app.ui.status);
            } else {
                // Not an edit: the move is still the next Undo.
                app.run("edit.select_all", json!({})).ok();
                assert!(app.ui.status.contains("Undo"), "{}", app.ui.status);
            }
        }
    }

    /// One control moved: only its property is submitted, so the command cannot overwrite the
    /// target's other Real-Time Properties with the form's values (#444).
    #[test]
    fn rtp_submits_only_the_property_that_changed() {
        let ops = OpsState { rtp_velocity: 12, rtp_transpose: 7, rtp_duration: 50.0, rtp_delay: 480, ..OpsState::default() };
        let only_velocity = RtpChanged { velocity: true, ..RtpChanged::default() };
        assert_eq!(rtp_params(only_velocity, &ops), Some(json!({"velocity": 12})));
        let only_duration = RtpChanged { duration: true, ..RtpChanged::default() };
        assert_eq!(rtp_params(only_duration, &ops), Some(json!({"duration": 50.0})));
        assert_eq!(rtp_params(RtpChanged::default(), &ops), None, "no control moved, no command");
    }

    /// Only amounts above 0 are sent. With all at 0 nothing is: a request with no amount at all
    /// would get the command's defaults (±10 each) instead of changing nothing.
    #[test]
    fn humanize_leaves_out_the_properties_at_zero() {
        let ops = OpsState { humanize_velocity: 0, humanize_timing: 20, humanize_duration: 5, ..OpsState::default() };
        let p = humanize_params(&ops, Some(json!({"clip": 3}))).unwrap();
        assert!(p.get("velocity").is_none() && p.get("timing").is_some() && p.get("duration").is_some() && p["clip"] == 3, "{p}");
        let none = OpsState { humanize_velocity: 0, humanize_timing: 0, humanize_duration: 0, ..OpsState::default() };
        assert_eq!(humanize_params(&none, None), None);
    }

    /// The menu items that need a value open the window on their own operation. Before, they ran without one and failed.
    #[test]
    fn time_operation_menu_items_open_the_window_on_their_operation() {
        use egui_kittest::kittest::Queryable;
        for (leaf, op) in [("Move Song Start...", "move song start"), ("Insert Time...", "insert")] {
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            // (something for the inserted time to move)
            app.run("markers.add", json!({"name": "Verse", "start": 144_000})).unwrap();
            app.run("track.new", json!({"kind": "audio"})).unwrap();
            app.engine.session_mut().edit.selection = soundcraft_time::Range::point(96_000);
            app.ops.time_op = "cut".into();
            let before = app.engine.undo_history();
            let path = format!("Event > Time Operations > {leaf}");
            let id = crate::menus::command_for_path(&path, &crate::menus::ui_aliases()).unwrap();
            crate::menus::invoke_menu(&mut app, &id, &path);
            assert!(std::mem::take(&mut app.ui.show_time_ops), "{leaf}");
            assert!(crate::menus::invoke_shortcut_dialog(&mut app, &id) && app.ui.show_time_ops, "{leaf} from a shortcut");
            assert_eq!(app.ops.time_op, op);
            assert_eq!(app.engine.undo_history(), before, "nothing changes before Apply");
            let mut h = egui_kittest::Harness::builder()
                .with_context_setup(crate::framework::install_headless)
                .build_ui_state(|ui, app: &mut SoundApp| time_ops(app, ui.ctx()), app);
            h.run_steps(2);
            h.get_by_label("Apply").click();
            h.run_steps(2);
            assert_eq!(h.state().engine.undo_history().len(), before.len() + 1, "{leaf}");
        }
    }

    /// With time selected, Insert Time knows how much to insert and does it at once.
    #[test]
    fn insert_time_from_the_menu_takes_the_selection() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.run("track.new", json!({"kind": "audio"})).unwrap();
        app.run("markers.add", json!({"name": "Verse", "start": 96_000})).unwrap();
        app.engine.session_mut().edit.selection = soundcraft_time::Range::new(0, 48_000);
        crate::menus::invoke_menu(&mut app, "event.insert_time", "Event > Time Operations > Insert Time...");
        assert!(!app.ui.show_time_ops);
        assert_eq!(app.engine.session().markers[0].start, 144_000);
    }

    /// The form reads the target's own values when the window opens or the selection changes.
    #[test]
    fn the_rtp_form_shows_the_target_tracks_values() {
        let mut e = soundcraft_engine::Engine::default();
        e.execute("track.new", &json!({"kind": "instrument", "name": "Synth"})).unwrap();
        let t = e.session().tracks.last().unwrap().id;
        e.execute("event.midi_rtp", &json!({"track": t.0, "velocity": -12, "transpose": 7, "duration": 50.0, "delay": 480})).unwrap();
        assert_eq!(rtp_form_values(e.session(), &[]), (0, 0, 100.0, 0), "no target: the neutral defaults");
        assert_eq!(rtp_form_values(e.session(), &[t]), (-12, 7, 50.0, 480));
    }

    /// Each menu item opens the window on its own operation, and Apply runs that one. Before, they ran without a tempo.
    #[test]
    fn tempo_operation_menu_items_open_the_window_on_their_operation() {
        use egui_kittest::kittest::Queryable;
        for (leaf, command) in [
            ("Constant...", "event.tempo_constant"),
            ("Linear...", "event.tempo_linear"),
            ("Parabolic...", "event.tempo_parabolic"),
            ("S-Curve...", "event.tempo_s_curve"),
            ("Scale...", "event.tempo_scale"),
            ("Stretch...", "event.tempo_stretch"),
        ] {
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            app.engine.session_mut().edit.selection = soundcraft_time::Range::new(96_000, 192_000);
            let before = app.engine.undo_history().len();
            let path = format!("Event > Tempo Operations > {leaf}");
            let id = crate::menus::command_for_path(&path, &crate::menus::ui_aliases()).unwrap();
            crate::menus::invoke_menu(&mut app, &id, &path);
            assert!(std::mem::take(&mut app.ui.show_tempo_ops), "{leaf}");
            assert!(crate::menus::invoke_shortcut_dialog(&mut app, &id) && app.ui.show_tempo_ops, "{leaf} from a shortcut");
            assert_eq!(tempo_ops_apply(&app.ops.tempo_curve, 100.0, 120.0).0, command);
            assert_eq!(app.engine.undo_history().len(), before, "nothing changes before Apply");
            let mut h = egui_kittest::Harness::builder()
                .with_context_setup(crate::framework::install_headless)
                .build_ui_state(|ui, app: &mut SoundApp| tempo_ops(app, ui.ctx()), app);
            h.run_steps(2);
            h.get_by_label("Apply").click();
            h.run_steps(2);
            assert_eq!(h.state().engine.undo_history().len(), before + 1, "{leaf}");
        }
    }

    /// Undo keeps the same targets but changes their stored values: the form follows.
    #[test]
    fn the_rtp_form_follows_an_undo_on_the_same_targets() {
        let mut e = soundcraft_engine::Engine::default();
        e.execute("track.new", &json!({"kind": "instrument", "name": "Synth"})).unwrap();
        let t = e.session().tracks.last().unwrap().id;
        let mut ops = OpsState::default();
        sync_rtp_form(&mut ops, e.session(), vec![t], false);
        e.execute("event.midi_rtp", &json!({"track": t.0, "velocity": -12})).unwrap();
        sync_rtp_form(&mut ops, e.session(), vec![t], false);
        assert_eq!(ops.rtp_velocity, -12);
        e.execute("edit.undo", &json!({})).unwrap();
        sync_rtp_form(&mut ops, e.session(), vec![t], false);
        assert_eq!(ops.rtp_velocity, 0, "the form kept the undone value");
    }
}
