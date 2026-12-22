//! A clip-local timeline. All sample changes go through the engine command so
//! the original media, undo history, and other clips stay independent.
use crate::{
    SoundApp,
    localization::text,
    theme::{Tokens, regular},
};
use egui::{Align2, Color32, Rect, Sense, Stroke, Ui, pos2, vec2};
use serde_json::{Value, json};
use soundcraft_dsp::spectral_edit::{Analysis, SIZE};
use soundcraft_model::{ClipContent, ClipId, SourceId};
use std::ops::Range;

use soundcraft_engine::cmd::waveform::files::{self, PAGE};
mod arrange;
mod batch;
mod essential;
mod lab;
pub(crate) use lab::MasterDelivery;
#[cfg(any(windows, unix))]
mod manager;
#[cfg(any(windows, unix))]
pub(crate) use manager::KaraokeDelivery;
mod master;
mod rack;
mod rhythm;
mod stems;
mod studio;
mod tools;
mod tune;
mod unmix;
mod voice;
mod word_cuts;
use tools::{Mode, Tools};

const WIDTH: usize = 1024;
const HEIGHT: usize = 288;
const FLOOR: f32 = -96.0;

type EditedAudio = ((SourceId, i64, i64), std::sync::Weak<soundcraft_model::SourceAudio>);
pub(crate) struct Editor {
    studio: studio::Studio,
    page: usize,
    timeline_start: i64,
    import_pending: bool,
    path: String,
    tools: Tools,
    clip: ClipId,
    key: (SourceId, i64, i64),
    displayed: std::sync::Weak<soundcraft_model::SourceAudio>,
    local_edit: Option<EditedAudio>,
    rhythm: rhythm::Rhythm,
    audio: Vec<Vec<f32>>,
    selection: Range<usize>,
    view: Range<usize>,
    band: Option<(f32, f32)>,
    db: f32,
    attempts: u64,
    anchor_sample: usize,
    anchor: Option<egui::Pos2>,
    spectrum: Option<egui::TextureHandle>,
    analysis: Analysis,
    column: usize,
    peaks: Vec<Vec<(f32, f32)>>,
    message: String,
}

fn scaled(i: usize, len: usize, steps: usize) -> usize {
    (i as u64 * len as u64 / steps as u64) as usize
}

// Keep adjacent Hann windows at most half a transform apart. A single
// transform per pixel can otherwise miss short sounds in long recordings.
fn windows_per_column(samples: usize) -> usize {
    samples.div_ceil(WIDTH * (SIZE / 2)).max(1)
}

fn column_peaks(analysis: &mut Analysis, audio: &[Vec<f32>], view: &Range<usize>, column: usize) -> [f32; SIZE / 2 + 1] {
    let windows = windows_per_column(view.len());
    let mut peaks = [0.0_f32; SIZE / 2 + 1];
    for i in 0..windows {
        let frame = view.start + scaled(2 * (column * windows + i) + 1, view.len(), 2 * WIDTH * windows);
        for (peak, amplitude) in peaks.iter_mut().zip(analysis.magnitudes(audio, frame)) {
            *peak = peak.max(amplitude);
        }
    }
    peaks
}

fn key(app: &SoundApp, id: ClipId) -> Option<(SourceId, i64, i64)> {
    let (_, clip) = app.engine.session().find_clip(id)?;
    let ClipContent::Audio { source, offset } = clip.content else { return None };
    (clip.stretch == 1.0).then_some((source, offset, clip.length))
}

impl Editor {
    // Retain the range only on the exact audio installed by this editor.
    fn remember_edit(&mut self, app: &SoundApp) {
        self.local_edit = key(app, self.clip).and_then(|current| {
            let audio = app.engine.session().pool.get(current.0)?;
            Some((current, std::sync::Arc::downgrade(audio)))
        });
    }
    fn edit(&mut self, app: &mut SoundApp, p: Value) -> Result<Value, String> {
        let v = app.run("clip.waveform_edit", p)?;
        if v["unchanged"] != true {
            self.remember_edit(app);
        }
        Ok(v)
    }
    pub(crate) fn valid_for_picker(&self, app: &SoundApp) -> bool {
        key(app, self.clip).is_some()
    }
    fn matches_audio(&self, app: &SoundApp) -> bool {
        app.engine.session().pool.get(self.key.0).is_some_and(|a| std::ptr::eq(std::sync::Arc::as_ptr(a), self.displayed.as_ptr()))
    }
}
pub(crate) use batch::Delivery;
pub(crate) fn stop_batch(app: &mut SoundApp) {
    if let Some(mut ed) = app.wave_editor.take() {
        ed.close_queues(app);
        app.wave_editor = Some(ed);
    }
}
pub(crate) fn import_finished(app: &mut SoundApp, owner: Option<u64>) {
    if owner != Some(app.wave_generation) {
        return;
    }
    if let Some(ed) = app.wave_editor.as_mut()
        && ed.import_pending
    {
        ed.import_pending = false;
        ed.message.clone_from(&app.ui.status);
    }
}
pub(crate) fn open(app: &mut SoundApp, p: &Value) -> Result<Value, String> {
    if soundcraft_engine::file_access::current().is_some_and(|r| !r.is_local()) {
        return Err(text("Open the waveform editor locally").to_owned());
    }
    if p["value"] == false {
        app.wave_generation = app.wave_generation.wrapping_add(1);
        if app.wave_origin.is_some() {
            app.stop_play();
        }
        stop_batch(app);
        app.wave_editor = None;
        return Ok(json!({"value":false}));
    }
    let s = app.engine.session();
    let id = if let Some(v) = p.get("clip") {
        ClipId(v.as_u64().ok_or_else(|| text("Invalid clip ID").to_owned())?)
    } else if let [id] = s.edit.selected_clips.as_slice() {
        *id
    } else {
        let mut audio = s.tracks.iter().flat_map(|t| t.clips()).filter(|c| c.is_audio());
        let Some(only) = audio.next().filter(|_| audio.next().is_none() && s.edit.selected_clips.is_empty()) else {
            return Err(text("Select one audio clip").to_owned());
        };
        only.id
    };
    if let Some(ed) = &app.wave_editor
        && ed.clip == id
        && key(app, id) == Some(ed.key)
        && ed.matches_audio(app)
    {
        return Ok(json!({"value":true,"clip":id.0,"frames":ed.audio[0].len()}));
    }
    if app.wave_editor.as_ref().is_some_and(|ed| ed.studio.job.is_some() || ed.studio.manager_running()) {
        return Err(text("Finish or cancel separation before switching clips").to_owned());
    }
    let mut editor = Editor::new(app, id)?;
    if app.wave_origin.is_some() {
        app.stop_play();
    }
    if let Some(old) = app.wave_editor.as_mut() {
        editor.studio.rack = std::mem::take(&mut old.studio.rack);
        editor.studio.voice = std::mem::take(&mut old.studio.voice);
        editor.studio.batch = std::mem::take(&mut old.studio.batch);
        editor.studio.unmix = std::mem::take(&mut old.studio.unmix);
    }
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(old) = app.wave_editor.as_mut() {
        editor.studio.hum = old.studio.hum.take();
    }
    let n = editor.view.end;
    app.wave_generation = app.wave_generation.wrapping_add(1);
    app.wave_editor = Some(editor);
    Ok(json!({"value":true,"clip":id.0,"frames":n}))
}

pub(crate) fn show(app: &mut SoundApp, ctx: &egui::Context) {
    let before = app.ui.announcements;
    show_wave(app, ctx);
    if soundcraft_engine::file_access::current().is_none_or(|r| r.is_local()) {
        #[cfg(any(windows, unix))]
        manager::poll_delivery(app, ctx, before);
        batch::poll_deliveries(app, ctx, before);
    }
}
fn show_wave(app: &mut SoundApp, ctx: &egui::Context) {
    // Defer the whole editor, including local completions, to an unscoped pass.
    if app.wave_editor.is_some() && soundcraft_engine::file_access::current().is_some_and(|r| !r.is_local()) {
        ctx.request_repaint();
        return;
    }
    #[cfg(any(windows, unix))]
    manager::poll_setup(app, ctx);
    if soundcraft_engine::file_access::current().is_none_or(|roots| roots.is_local())
        && let Some((owner, delivery)) = app.master_delivery.take()
    {
        let (next, msg) = delivery.poll(ctx);
        app.master_delivery = next.map(|delivery| (owner, delivery));
        if let Some(msg) = msg {
            app.local_master_status.clone_from(&msg);
            if let Some(ed) = app.wave_editor.as_mut() {
                if app.master_delivery.is_none() {
                    ed.studio.lab.export = None;
                }
                if owner == app.wave_generation {
                    ed.message = msg.clone();
                }
            }
            app.ui.status = msg;
            app.ui.announce_status();
        }
    }
    show_editor(app, ctx);
    if let Some((p, _)) = &app.live_rack
        && !app.wave_editor.as_ref().is_some_and(|ed| {
            ed.studio.visible
                && ed.params(if p["operation"] == "tune" { "tune" } else { "rack" }) == *p
                && ed.band.is_none()
                && ed.tools.mode == Mode::Rectangle
        })
    {
        app.stop_play();
    }
}
fn show_editor(app: &mut SoundApp, ctx: &egui::Context) {
    let Some(mut ed) = app.wave_editor.take() else { return };
    let Some(current) = key(app, ed.clip) else {
        app.wave_generation = app.wave_generation.wrapping_add(1);
        ed.import_pending = false;
        if !ed.studio.batch.invalidation_sent {
            ed.studio.batch.invalidation_sent = true;
            app.ui.status = text("Waveform clip is missing or stretched").to_owned();
            app.ui.announcement.clone_from(&app.ui.status);
            app.ui.announcements += 1;
        }
        ed.invalidated(ctx, app);
        if app.wave_origin.is_some() {
            app.stop_play();
        }
        return;
    };
    if current.0 == ed.key.0
        && current.1 == ed.key.1
        && let Some((_, clip)) = app.engine.session().find_clip(ed.clip)
    {
        ed.timeline_start = clip.start.saturating_add((ed.page * PAGE) as i64);
    }
    let replaced = current == ed.key && !ed.matches_audio(app);
    if current != ed.key || replaced {
        let start = app.engine.session().find_clip(ed.clip).map_or(0, |(_, c)| c.start);
        let anchor = if current.0 == ed.key.0 {
            ed.key.1.saturating_add((ed.page * PAGE) as i64).saturating_sub(current.1)
        } else {
            ed.timeline_start.saturating_sub(start)
        };
        let page = if (0..current.2).contains(&anchor) { anchor as usize / PAGE } else { 0 };
        match Editor::at_page(app, ed.clip, page) {
            Ok(mut fresh) => {
                let installed = ed.local_edit.as_ref().is_some_and(|(k, a)| *k == current && a.ptr_eq(&fresh.displayed));
                let same_samples = current.0 == ed.key.0
                    && fresh.displayed.ptr_eq(&ed.displayed)
                    && current.1.saturating_add((fresh.page * PAGE) as i64) == ed.key.1.saturating_add((ed.page * PAGE) as i64);
                if (same_samples || (installed && fresh.timeline_start == ed.timeline_start))
                    && fresh.audio.len() == ed.audio.len()
                    && fresh.audio[0].len() == ed.audio[0].len()
                {
                    fresh.selection = ed.selection;
                    fresh.view = ed.view;
                    fresh.band = ed.band;
                    fresh.tools = ed.tools;
                } else if fresh.selection != ed.selection || ed.band.is_some() || ed.tools.mode != Mode::Rectangle || ed.tools.channel != "both" {
                    app.ui.status =
                        crate::localized_format!("Selection reset to all channels, samples {} to {}", fresh.selection.start, fresh.selection.end);
                    app.ui.announce_status();
                }
                fresh.path = ed.path;
                fresh.import_pending = ed.import_pending;
                fresh.studio = ed.studio;
                if fresh.studio.unmix.reference["clip"] == fresh.clip.0 {
                    fresh.studio.unmix.clear_reference();
                }
                fresh.studio.lab.reset_results();
                if fresh.studio.lab.config["master"]["reference"] == fresh.clip.0 {
                    fresh.studio.lab.config["master"]["reference"] = json!(0);
                }
                fresh.studio.scan = Value::Null;
                fresh.db = ed.db;
                ed = fresh;
                if replaced {
                    app.wave_editor = Some(ed);
                    ctx.request_repaint();
                    return;
                }
            }
            Err(msg) => {
                if !ed.studio.batch.invalidation_sent {
                    ed.studio.batch.invalidation_sent = true;
                    app.ui.announcement = msg.clone();
                    app.ui.announcements += 1;
                    app.ui.status = msg;
                }
                app.wave_generation = app.wave_generation.wrapping_add(1);
                ed.import_pending = false;
                ed.invalidated(ctx, app);
                return;
            }
        }
    }
    ed.studio.batch.invalidation_sent = false;
    let prior_page = ed.page;
    let attempts = ed.attempts;
    let before = (ed.selection.clone(), ed.band, ed.message.clone(), ed.tools.more.len(), ed.tools.points.clone());
    let mut visible = true;
    egui::Window::new(text("Waveform Editor"))
        .id(egui::Id::unique("waveform_editor"))
        .open(&mut visible)
        .default_size(vec2(940.0, 565.0))
        .min_size(vec2(520.0, 400.0))
        .resizable(true)
        .show(ctx, |ui| ed.draw(ui, app));
    if visible {
        if ed.selection != before.0 && ed.message == before.2 && ed.rhythm.bar_message.as_ref() == Some(&ed.message) {
            ed.message.clear();
        }
        let prior_status = app.ui.announcements;
        ed.studio_window(app, ctx);
        if ed.selection != before.0 && ed.message == before.2 && ed.rhythm.bar_message.as_ref() == Some(&ed.message) {
            ed.message.clear();
        }
        if (attempts != ed.attempts || before.2 != ed.message) && !ed.message.is_empty() {
            if app.ui.announcements == prior_status || app.ui.status != ed.message {
                app.ui.status =
                    if app.ui.announcements != prior_status { format!("{} · {}", app.ui.status, ed.message) } else { ed.message.clone() };
                app.ui.announce_status();
            }
        } else if app.ui.announcements != prior_status { /* Preserve batch completion. */
        } else if prior_page != ed.page
            || before.0 != ed.selection
            || before.1 != ed.band
            || before.3 != ed.tools.more.len()
            || before.4 != ed.tools.points
        {
            let mut msg =
                crate::localized_format!("Waveform and spectrogram, page {}, samples {} to {}", ed.page + 1, ed.selection.start, ed.selection.end);
            if let Some((lo, hi)) = ed.band {
                msg.push_str(&format!(", {lo:.0} - {hi:.0} Hz"));
            }
            if !ed.tools.more.is_empty() || !ed.tools.points.is_empty() {
                msg.push_str(&crate::localized_format!(" Kept areas {}, active points {}", ed.tools.more.len(), ed.tools.points.len()));
            }
            app.ui.status.clone_from(&msg);
            app.ui.announcement = msg;
            app.ui.announcements += 1;
        }
        app.wave_editor = Some(ed);
    } else {
        ed.close_queues(app);
        app.wave_generation = app.wave_generation.wrapping_add(1);
    }
}

impl Editor {
    fn close_queues(&mut self, app: &mut SoundApp) {
        #[cfg(any(windows, unix))]
        let prior = app.ui.announcements;
        self.studio.batch.close(app);
        #[cfg(any(windows, unix))]
        if let Some(msg) = self.studio.manager.cancel_remaining() {
            app.ui.status = if app.ui.announcements != prior { format!("{} · {msg}", app.ui.status) } else { msg };
            app.local_batch_status.clone_from(&app.ui.status);
            app.ui.announce_status();
        }
    }

    fn invalidated(mut self, ctx: &egui::Context, app: &mut SoundApp) {
        let old = std::mem::take(&mut self.studio);
        self.studio.rack = old.rack;
        self.studio.voice = old.voice;
        self.studio.batch = old.batch;
        let keep = self.studio.batch.invalidated(ctx, app);
        #[cfg(any(windows, unix))]
        if old.manager.running() {
            // The displayed clip can disappear while other clips are being separated.
            self.studio.manager = old.manager;
            self.poll_detached_manager(ctx, app);
        }
        if keep || self.studio.manager_running() {
            app.wave_editor = Some(self);
        }
    }

    fn new(app: &SoundApp, clip: ClipId) -> Result<Self, String> {
        Self::at_page(app, clip, 0)
    }
    fn at_page(app: &SoundApp, clip: ClipId, page: usize) -> Result<Self, String> {
        if soundcraft_engine::file_access::current().is_some_and(|r| !r.is_local()) {
            return Err(text("Open the waveform editor locally").to_owned());
        }
        let key = key(app, clip).ok_or_else(|| {
            if app.engine.session().find_clip(clip).is_some_and(|(_, c)| c.is_audio() && c.stretch != 1.) {
                text("Consolidate stretched audio before editing its samples").to_owned()
            } else {
                text("Select one audio clip").to_owned()
            }
        })?;
        let view = files::browse(app.engine.session(), clip, page).map_err(|e| e.to_string())?;
        let audio = soundcraft_engine::cmd::waveform::samples(&view, clip).map_err(|e| e.to_string())?;
        let n = audio[0].len();
        Ok(Self {
            clip,
            studio: studio::Studio::default(),
            page,
            timeline_start: app.engine.session().find_clip(clip).map_or(0, |(_, c)| c.start).saturating_add((page * PAGE) as i64),
            import_pending: false,
            path: String::new(),
            tools: Tools::default(),
            local_edit: None,
            displayed: std::sync::Arc::downgrade(app.engine.session().pool.get(key.0).ok_or_else(|| text("Missing audio").to_owned())?),
            key,
            rhythm: Default::default(),
            audio,
            selection: 0..n,
            view: 0..n,
            band: None,
            db: -12.0,
            attempts: 0,
            anchor_sample: 0,
            anchor: None,
            spectrum: None,
            analysis: Analysis::default(),
            column: 0,
            peaks: Vec::new(),
            message: String::new(),
        })
    }

    fn set_view(&mut self, view: Range<usize>) {
        if !view.is_empty() && view != self.view && view.end <= self.audio[0].len() {
            self.view = view;
            self.spectrum = None;
            self.column = 0;
            self.peaks.clear();
        }
    }

    fn zoom(&mut self, factor: f32, pivot: f32) {
        let n = self.audio[0].len();
        let width = ((self.view.len() as f32 * factor).round() as usize).max(16).min(n);
        let x = self.view.start as f32 + (self.view.len() as f32 - width as f32) * pivot;
        let start = (x.round() as usize).min(n - width);
        self.set_view(start..start + width);
    }

    fn draw(&mut self, ui: &mut Ui, app: &mut SoundApp) {
        let s = app.engine.session_arc();
        let Some((track, c)) = s.find_clip(self.clip) else { return };
        let rate = s.sample_rate.hz() as f32;
        let n = self.audio[0].len();
        let busy = app.engine.transport.recording;
        if self.file_controls(ui, app) {
            return;
        }
        let base = c.start.saturating_add((self.page * PAGE) as i64);
        ui.horizontal_wrapped(|ui| {
            ui.toggle_value(&mut self.studio.visible, text("Audio tools"));
            ui.strong(&c.name);
            ui.weak(format!("{} Hz  /  {} ch  /  {:.3} s", rate, self.audio.len(), n as f32 / rate));
            ui.separator();
            let playing = app.is_playing();
            if ui.add_enabled(!busy, egui::Button::new(text(if playing { "Stop" } else { "Play in mix" }))).clicked() {
                if playing {
                    app.stop_play();
                } else {
                    let start = base.saturating_add(self.selection.start as i64);
                    let end = base.saturating_add(self.selection.end as i64);
                    match app.run("edit.select", json!({"tracks":[track.0],"start":start,"end":end})) {
                        Ok(_) => app.play_from_selection(),
                        Err(e) => self.message = e,
                    }
                }
            }
            for (id, label, enabled) in [("edit.undo", "Undo", app.engine.can_undo()), ("edit.redo", "Redo", app.engine.can_redo())] {
                if ui.add_enabled(enabled && !busy, egui::Button::new(text(label))).clicked()
                    && let Err(e) = app.run(id, json!({}))
                {
                    self.message = e;
                }
            }
            ui.separator();
            if ui.button(text("Zoom in")).clicked() {
                self.zoom(0.5, 0.5);
            }
            if ui.button(text("Zoom out")).clicked() {
                self.zoom(2.0, 0.5);
            }
            if ui.button(text("Fit selection")).clicked() {
                self.set_view(self.selection.clone());
            }
            if ui.button(text("Fit clip")).clicked() {
                self.set_view(0..n);
            }
        });
        if key(app, self.clip) != Some(self.key) || !self.matches_audio(app) {
            ui.ctx().request_repaint();
            return;
        }
        let width = self.view.len();
        if width < n {
            let mut first = self.view.start;
            ui.horizontal(|ui| {
                ui.spacing_mut().slider_width = (ui.available_width() - 120.0).max(100.0);
                if ui.add(egui::Slider::new(&mut first, 0..=n - width).show_value(false).text(text("Scroll"))).changed() {
                    self.set_view(first..first + width);
                }
            });
        }
        self.toolbar(ui, rate);
        let h = (ui.available_height() - 133.0).max(200.0);
        self.plot(ui, rate, app.position().saturating_sub(base), h, app.synthetic_pointer_active);
        let shaped = self.tools.mode != Mode::Rectangle;
        let brush = self.tools.mode == Mode::Brush;
        if shaped {
            self.path_fields(ui, rate);
            self.path_bounds(rate);
        } else {
            ui.horizontal_wrapped(|ui| {
                let label = ui.label(text("Start sample"));
                ui.add(egui::DragValue::new(&mut self.selection.start).range(0..=self.selection.end - 1)).labelled_by(label.id);
                let label = ui.label(text("End sample"));
                ui.add(egui::DragValue::new(&mut self.selection.end).range(self.selection.start + 1..=n)).labelled_by(label.id);
                ui.weak(format!("{:.4} – {:.4} s", self.selection.start as f64 / rate as f64, self.selection.end as f64 / rate as f64));
                if ui.button(text("Select all")).clicked() {
                    self.selection = 0..n;
                    self.band = None;
                }
                if self.band.is_none() && ui.button(text("Select frequency band")).clicked() {
                    self.band = Some((0.0, rate * 0.5));
                }
                if let Some((lo, hi)) = &mut self.band {
                    let low = ui.label(text("Low"));
                    ui.add(egui::DragValue::new(lo).range(0.0..=(*hi - 1.0).max(0.0)).suffix(" Hz")).labelled_by(low.id);
                    let high = ui.label(text("High"));
                    ui.add(egui::DragValue::new(hi).range((*lo + 1.0)..=rate * 0.5).suffix(" Hz")).labelled_by(high.id);
                    if ui.button(text("Full band")).clicked() {
                        self.band = None;
                    }
                }
            });
        }
        ui.separator();
        let mut op = None;
        let ready = match self.tools.mode {
            Mode::Rectangle => true,
            Mode::Lasso => self.tools.points.len() >= 3 || (self.tools.points.is_empty() && !self.tools.more.is_empty()),
            Mode::Brush => !self.tools.points.is_empty(),
        };
        self.monitor_controls(ui, app, ready && !busy, shaped || self.band.is_some(), brush);
        let editable = !soundcraft_engine::edit::locked(c);
        ui.add_enabled_ui(ready && !busy, |ui| {
            ui.horizontal_wrapped(|ui| {
                if shaped || self.band.is_some() {
                    let r = ui.label(text("Repair strength"));
                    ui.add(egui::DragValue::new(&mut self.tools.strength).range(1.0..=100.0).suffix(" %")).labelled_by(r.id);
                    if ui.add_enabled(editable, egui::Button::new(text("Repair selection"))).clicked() {
                        op = Some("repair");
                    }
                    ui.separator();
                }
                if brush {
                    return;
                }
                let label = ui.label(text("Gain"));
                ui.add(egui::DragValue::new(&mut self.db).speed(0.25).range(-96.0..=24.0).suffix(" dB")).labelled_by(label.id);
                if !editable {
                    return;
                }
                if ui.button(text(if shaped || self.band.is_some() { "Apply band gain" } else { "Apply gain" })).clicked() {
                    op = Some(if shaped || self.band.is_some() { "band" } else { "gain" });
                }
                if !shaped && self.band.is_none() {
                    for (id, name) in [
                        ("silence", "Silence"),
                        ("fade_in", "Fade In"),
                        ("fade_out", "Fade Out"),
                        ("reverse", "Reverse"),
                        ("trim", "Trim to selection (all channels)"),
                    ] {
                        if ui.button(text(name)).clicked() {
                            op = Some(id);
                        }
                    }
                }
            });
        });
        if let Some(operation) = op {
            let mut p =
                json!({"clip":self.clip.0,"page":self.page,"start":self.selection.start,"end":self.selection.end,"operation":operation,"db":self.db});
            if let Some((lo, hi)) = self.band {
                p["low_hz"] = json!(lo);
                p["high_hz"] = json!(hi);
            }
            self.tools.params(&mut p);
            self.attempts = self.attempts.wrapping_add(1);
            self.message = self
                .edit(app, p)
                .map_or_else(|e| e, |v| if v["unchanged"] == true { text("No change").to_string() } else { text("Applied").to_string() });
            ui.ctx().request_repaint();
        }
        let note = if busy || soundcraft_engine::edit::locked(c) {
            "Stop recording and unlock the clip to edit"
        } else if brush {
            "Paint over the noise, then choose Repair selection. Leave clean audio before or after the stroke."
        } else if shaped {
            "Trace a closed area in the spectrum or add at least three points. Apply gain or repair the selection."
        } else {
            "Drag on the waveform for time or on the spectrum for time and frequency. Scroll to zoom."
        };
        crate::control::report_pixels(app, ui.ctx(), &self.message);
        ui.small(if self.message.is_empty() { text(note) } else { &self.message });
    }

    fn file_controls(&mut self, ui: &mut Ui, app: &mut SoundApp) -> bool {
        let mut switch = None;
        let s = app.engine.session_arc();
        let pages = (self.key.2 as usize).div_ceil(PAGE);
        if pages > 1 {
            ui.horizontal_wrapped(|ui| {
                if ui.add_enabled(self.page > 0, egui::Button::new(text("Previous page"))).clicked() {
                    switch = Some((self.clip, self.page - 1));
                }
                ui.label(crate::localized_format!("Page {} of {}", self.page + 1, pages));
                if ui.add_enabled(self.page + 1 < pages, egui::Button::new(text("Next page"))).clicked() {
                    switch = Some((self.clip, self.page + 1));
                }
                ui.weak(text("Editing splits out the current page. Times are page-relative."));
            });
        }
        ui.collapsing(text("Files and clipboard"),|ui|{
            egui::ScrollArea::horizontal().id_salt("wave-tabs").show(ui,|ui|{
                ui.horizontal(|ui|{
                    for c in s.tracks.iter().flat_map(|t|t.clips()).filter(|c|c.is_audio()){
                        if ui.selectable_label(self.clip==c.id,format!("{} #{}",c.name,c.id.0)).clicked() && c.id!=self.clip{switch=Some((c.id,0));}
                    }
                });
            });
            ui.horizontal_wrapped(|ui|{
                let r=ui.label(text("File path"));
                ui.text_edit_singleline(&mut self.path).labelled_by(r.id);
                #[cfg(target_arch="wasm32")]
                if ui.add_enabled(app.master_delivery.is_none(),egui::Button::new(text("Import file"))).clicked(){app.wave_picker=true;crate::menus::invoke_menu(app,"file.import_audio","");}
                #[cfg(not(target_arch="wasm32"))]
                if ui.add_enabled(app.master_delivery.is_none(),egui::Button::new(text("Import file"))).clicked(){
                    app.wave_generation=app.wave_generation.wrapping_add(1);
                    crate::import::queue_wave(app,json!({"path":self.path,"wave_editor_epoch":app.doc_epoch,"wave_generation":app.wave_generation}));
                    self.import_pending=true;self.message=text("Import queued").to_string();
                }
                ui.add_enabled_ui(self.band.is_none() && self.tools.mode==Mode::Rectangle && !app.engine.transport.recording,|ui|{
                    ui.horizontal_wrapped(|ui|{
                        ui.label(text("Sample clipboard and splices use both channels"));for (action,label) in [("file.wave_save","Save selection as WAV"),("clip.wave_copy","Copy samples"),("cut","Cut samples"),("delete","Delete samples"),("paste","Replace with paste")]{
                            if ui.button(text(label)).clicked(){
                                self.attempts=self.attempts.wrapping_add(1);let id=if action.contains('.') {action}else{"clip.waveform_edit"};
                                let p=json!({"clip":self.clip.0,"start":self.selection.start,"page":self.page,"end":self.selection.end,"operation":action,"path":self.path});
                                self.message=match if id=="clip.waveform_edit" {self.edit(app,p)}else{app.run(id,p)} {Ok(v) if v["download_requested"]==true=>text("Download requested").to_owned(),Ok(v)=>v["export_warning"].as_str().map_or_else(||text("Done").to_owned(),str::to_owned),Err(e)=>e};
                            }
                        }
                    });
                });
            });
        });
        if let Some((id, page)) = switch {
            match Self::at_page(app, id, page) {
                Ok(mut fresh) => {
                    fresh.path.clone_from(&self.path);
                    fresh.studio = std::mem::take(&mut self.studio);
                    fresh.studio.lab.reset_results();
                    if fresh.studio.lab.config["master"]["reference"] == fresh.clip.0 {
                        fresh.studio.lab.config["master"]["reference"] = json!(0);
                    }
                    fresh.studio.scan = Value::Null;
                    app.wave_generation = app.wave_generation.wrapping_add(1);
                    if app.wave_origin.is_some() {
                        app.stop_play();
                    }
                    fresh.message = crate::localized_format!("Page {}", page + 1);
                    fresh.attempts = self.attempts.wrapping_add(1);
                    *self = fresh;
                }
                Err(msg) => self.message = msg,
            }
            ui.ctx().request_repaint();
            return true;
        }
        false
    }

    fn monitor_controls(&mut self, ui: &mut Ui, app: &mut SoundApp, ready: bool, spectral: bool, brush: bool) {
        ui.horizontal_wrapped(|ui| {
            if self.audio.len() == 2 {
                for (id, label) in [("both", "Both channels"), ("left", "Left"), ("right", "Right")] {
                    ui.selectable_value(&mut self.tools.channel, id, text(label));
                }
                ui.separator();
            }
            if spectral && !brush {
                ui.checkbox(&mut self.tools.repair_preview, text("Preview repair"));
            }
            let op = if brush || (spectral && self.tools.repair_preview) {
                "repair"
            } else if spectral {
                "band"
            } else {
                "gain"
            };
            for (mode, label) in [("before", "A - Original"), ("after", "B - Processed"), ("difference", "Difference"), ("solo", "Solo spectrum")] {
                if ui.add_enabled(ready && (mode != "solo" || spectral), egui::Button::new(text(label))).clicked() {
                    let mut p = json!({"clip":self.clip.0,"page":self.page,"start":self.selection.start,"end":self.selection.end,"operation":op,"db":self.db});
                    if let Some((lo, hi)) = self.band {
                        p["low_hz"] = json!(lo);
                        p["high_hz"] = json!(hi);
                    }
                    self.tools.params(&mut p);
                    self.listen(app, &p, mode);
                }
            }
        });
    }

    fn listen(&mut self, app: &mut SoundApp, p: &Value, mode: &str) {
        self.attempts = self.attempts.wrapping_add(1);
        self.message = soundcraft_engine::cmd::waveform::audition(&app.engine, p, mode)
            .map_err(|e| e.to_string())
            .and_then(|(session, r)| {
                app.monitor_wave(session, r)?;
                app.rack_audition = p["operation"] == "rack";
                Ok(())
            })
            .map_or_else(|e| e, |_| text("Audition started").to_owned());
    }

    // Build the texture in strips, keeping work per frame independent of the clip duration.
    fn analyse(&mut self, ctx: &egui::Context) {
        if self.column >= WIDTH {
            return;
        }
        let tex = self.spectrum.get_or_insert_with(|| {
            ctx.load_texture("Clip spectrum", egui::ColorImage::filled([WIDTH, HEIGHT], ink(0.0)), egui::TextureOptions::LINEAR)
        });
        let count = (WIDTH - self.column).min((48 / windows_per_column(self.view.len())).max(1));
        let mut strip = egui::ColorImage::filled([count, HEIGHT], Color32::BLACK);
        for x in 0..count {
            let bins = column_peaks(&mut self.analysis, &self.audio, &self.view, self.column + x);
            let edge = |i: usize| ((i as f32 / HEIGHT as f32).powi(2) * (SIZE / 2) as f32) as usize;
            for y in 0..HEIGHT {
                let peak = bins[edge(y)..=edge(y + 1)].iter().copied().fold(0.0, f32::max);
                let db = soundcraft_dsp::gain_to_db(peak);
                strip.pixels[(HEIGHT - 1 - y) * count + x] = ink((1.0 - db / FLOOR).clamp(0.0, 1.0));
            }
        }
        tex.set_partial([self.column, 0], strip, egui::TextureOptions::LINEAR);
        self.column += count;
        if self.column < WIDTH {
            ctx.request_repaint();
        }
    }

    fn envelopes(&mut self) {
        if !self.peaks.is_empty() {
            return;
        }
        for ch in &self.audio {
            let part = &ch[self.view.clone()];
            let columns = part.len().min(WIDTH);
            self.peaks.push(
                (0..columns)
                    .map(|i| {
                        let mut lo = f32::INFINITY;
                        let mut hi = f32::NEG_INFINITY;
                        for &v in &part[scaled(i, part.len(), columns)..scaled(i + 1, part.len(), columns)] {
                            lo = lo.min(v);
                            hi = hi.max(v);
                        }
                        (lo, hi)
                    })
                    .collect(),
            );
        }
    }

    fn select(
        &mut self,
        res: &egui::Response,
        (wave, spec): (Rect, Rect),
        sample: impl Fn(f32) -> usize,
        frequency: impl Fn(f32) -> f32,
        nyquist: f32,
        scripted_drag: bool,
    ) {
        let (pressed, down, released, point) =
            res.ctx.input(|i| (i.pointer.primary_pressed(), i.pointer.primary_down(), i.pointer.primary_released(), i.pointer.interact_pos()));
        // A background window can receive an early pointer release from the host.
        // Keep the anchor until the control channel completes or cancels its drag.
        let down = down || scripted_drag;
        if pressed {
            self.anchor = point.filter(|p| res.contains_pointer() && (wave.contains(*p) || spec.contains(*p)));
            if let Some(pt) = self.anchor {
                self.anchor_sample = sample(pt.x);
            }
        }
        if self.tools.mode != Mode::Rectangle {
            if pressed && self.anchor.is_some_and(|p| spec.contains(p)) {
                self.tools.points.clear();
                self.message.clear();
            }
            if self.anchor.is_some_and(|p| spec.contains(p))
                && (down || released)
                && let Some(pt) = point
            {
                self.tools.push((sample(pt.x), frequency(pt.y)));
            }
            if !down {
                self.anchor = None;
            }
            return;
        }
        let end = self.view.end;
        if let (Some(origin), Some(pt)) = (self.anchor, point)
            && (down || released)
            && origin.distance(pt) > 2.0
        {
            let (a, b) = (self.anchor_sample, sample(pt.x));
            let limit = self.audio[0].len();
            let start = a.min(b).min(limit - 1);
            self.selection = start..a.max(b).max(start + 1).min(limit);
            self.band = spec.contains(origin).then(|| {
                let (f, v) = (frequency(origin.y), frequency(pt.y));
                let lo = f.min(v).min(nyquist - 1.0);
                (lo, f.max(v).max(lo + 1.0))
            });
        } else if res.clicked()
            && let Some(pt) = point
            && (wave.contains(pt) || spec.contains(pt))
        {
            self.selection = sample(pt.x).min(end - 1)..end;
            self.band = None;
        }
        if !down {
            self.anchor = None;
        }
    }

    fn plot(&mut self, ui: &mut Ui, rate: f32, position: i64, height: f32, scripted_drag: bool) {
        let t = Tokens::current();
        let (rect, res) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click_and_drag());
        ui.ctx().data_mut(|d| d.insert_temp(egui::Id::unique("wave_canvas_focus"), res.id));
        if res.drag_started() || res.clicked() {
            res.request_focus();
        }
        res.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::Role::Canvas,
                true,
                crate::localized_format!("Waveform and spectrogram, samples {} to {}", self.selection.start, self.selection.end),
            )
        });
        let paint = ui.painter_at(rect);
        let left = rect.left() + 4.0;
        let right = rect.right() - 68.0;
        let area = Rect::from_min_max(pos2(left, rect.top() + 23.0), pos2(right, rect.bottom() - 4.0));
        let mid = area.top() + area.height() * 0.40;
        let wave = Rect::from_min_max(area.min, pos2(right, mid - 3.0));
        let spec = Rect::from_min_max(pos2(left, mid), area.max);
        let nyquist = rate * 0.5;
        let fraction = |x: f32| ((x - left) / area.width()).clamp(0.0, 1.0);
        let frequency = |y: f32| ((spec.bottom() - y) / spec.height()).clamp(0.0, 1.0).powi(2) * nyquist;
        if let Some(point) = res.hover_pos() {
            let wheel = ui.input(|i| i.smooth_scroll_delta.y);
            if wheel.abs() > 0.1 {
                self.zoom((-wheel * 0.008).exp().clamp(0.5, 2.0), fraction(point.x));
            }
        }
        let view = self.view.clone();
        let sample = |x: f32| view.start + (fraction(x) * view.len() as f32).round() as usize;
        let time_x = |i: usize| left + area.width() * ((i as f64 - view.start as f64) / view.len() as f64) as f32;
        let freq_y = |f: f32| spec.bottom() - (f / nyquist).sqrt() * spec.height();
        self.select(&res, (wave, spec), sample, frequency, nyquist, scripted_drag);
        self.envelopes();
        self.analyse(ui.ctx());
        let bg = Color32::from_rgb(10, 21, 30);
        let light = Color32::from_rgb(220, 237, 244);
        let line = Color32::from_white_alpha(44);
        paint.rect_filled(wave, 0.0, bg);
        if let Some(tex) = &self.spectrum {
            paint.image(tex.id(), spec, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
        }
        let steps = view.len().min((area.width() / 100.0).floor().max(3.0) as usize);
        for i in 0..=steps {
            let frame = view.start + view.len() * i / steps;
            let x = time_x(frame);
            let align = if i == 0 {
                Align2::LEFT_CENTER
            } else if i == steps {
                Align2::RIGHT_CENTER
            } else {
                Align2::CENTER_CENTER
            };
            let tick = if view.len() < rate as usize / 8 { frame.to_string() } else { format!("{:.3} s", frame as f64 / rate as f64) };
            paint.text(pos2(x, rect.top() + 11.0), align, tick, regular(11.0), t.text);
            paint.line_segment([pos2(x, wave.top()), pos2(x, spec.bottom())], Stroke::new(1.0, line));
        }
        for (i, ch) in self.peaks.iter().enumerate() {
            let half = wave.height() / self.peaks.len() as f32 * 0.5;
            let center = wave.top() + (2 * i + 1) as f32 * half;
            let y = |v: f32| center - v.clamp(-1.0, 1.0) * (half - 2.0);
            let color = if i == 0 { Color32::from_rgb(80, 224, 184) } else { Color32::from_rgb(92, 191, 255) };
            paint.line_segment([pos2(left, center), pos2(right, center)], Stroke::new(1.0, line));
            let name = if self.peaks.len() == 1 {
                "Mono"
            } else if i == 0 {
                "L"
            } else {
                "R"
            };
            paint.text(pos2(right + 7.0, center), Align2::LEFT_CENTER, name, regular(12.0), t.text);
            let dx = area.width() / ch.len() as f32;
            let mut last = None;
            for (j, &(lo, hi)) in ch.iter().enumerate() {
                let x = left + j as f32 * dx;
                let pt = pos2(x, y(hi));
                if let Some(old) = last {
                    paint.line_segment([old, pt], Stroke::new(1.0, color));
                }
                last = Some(pos2(x, y(lo)));
                paint.line_segment([pt, pos2(x, y(lo) + 0.4)], Stroke::new(dx.clamp(1.0, 2.0), color));
                if dx > 5.0 {
                    paint.circle_filled(pt, 2.0, color);
                }
            }
        }
        let mut previous = spec.top() - 30.0;
        for f in [nyquist, 20000.0, 15000.0, 10000.0, 5000.0, 2000.0, 1000.0, 500.0, 100.0, 0.0] {
            let y = freq_y(f);
            if f > nyquist || y - previous < 15.0 {
                continue;
            }
            previous = y;
            paint.line_segment([pos2(left, y), pos2(right, y)], Stroke::new(1.0, line));
            paint.text(pos2(right + 7.0, y.min(rect.bottom() - 8.0)), Align2::LEFT_CENTER, format!("{f:.0} Hz"), regular(11.0), t.text);
        }
        let (top, bottom) = self.band.map_or((area.top(), area.bottom()), |(lo, hi)| (freq_y(hi), freq_y(lo)));
        if let Some(g) = &self.rhythm.grid {
            for (i, &sample) in g.beats.iter().enumerate() {
                if view.contains(&sample) {
                    let bar = g.meter.is_some_and(|(first, m)| i % m == first);
                    paint.vline(
                        time_x(sample),
                        area.y_range(),
                        if bar { Stroke::new(2., Color32::from_rgb(90, 240, 200)) } else { Stroke::new(1., Color32::from_white_alpha(100)) },
                    );
                }
            }
        }
        let x1 = time_x(self.selection.start).max(left);
        let x2 = time_x(self.selection.end).min(right);
        if self.tools.mode != Mode::Rectangle {
            self.tools.paint(&paint, spec, rate, sample, time_x, freq_y);
        } else if x1 < x2 {
            let r = Rect::from_min_max(pos2(x1, top), pos2(x2, bottom));
            paint.rect_filled(r, 0.0, Color32::from_white_alpha(22));
            paint.rect_stroke(r, 0.0, Stroke::new(1.25, light), egui::StrokeKind::Inside);
        }
        if let Ok(pos) = usize::try_from(position)
            && view.contains(&pos)
        {
            paint.vline(time_x(pos), area.y_range(), Stroke::new(1.5, Color32::from_rgb(255, 215, 100)));
        }
        if let Some(pt) = res.hover_pos().filter(|pt| area.contains(*pt)) {
            paint.vline(pt.x, area.y_range(), Stroke::new(1.0, light));
            let i = sample(pt.x).min(view.end - 1);
            let value = if spec.contains(pt) {
                paint.hline(spec.x_range(), pt.y, Stroke::new(1.0, light));
                format!("{:.0} Hz", frequency(pt.y))
            } else {
                let ch = usize::from(self.audio.len() == 2 && pt.y > wave.center().y);
                format!("{:+.5}", self.audio[ch][i])
            };
            res.on_hover_text(format!("#{i}   {:.5} s   {value}", i as f64 / rate as f64));
        }
    }
}

// Quiet bins run from ink to violet, stronger partials from red to warm white.
fn ink(level: f32) -> Color32 {
    const STOPS: [[u8; 3]; 6] = [[6, 7, 23], [36, 19, 82], [109, 36, 148], [212, 49, 98], [251, 135, 49], [255, 245, 171]];
    let u = level * 5.0;
    let k = (u as usize).min(4);
    let at = |i: usize| (STOPS[k][i] as f32 + (STOPS[k + 1][i] as f32 - STOPS[k][i] as f32) * (u - k as f32)) as u8;
    Color32::from_rgb(at(0), at(1), at(2))
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::{Harness, kittest::Queryable};

    #[test]
    fn a_short_burst_between_sparse_fft_centers_is_visible() {
        let mut analysis = Analysis::default();
        let view = 0..WIDTH * SIZE * 2;
        let mut audio = vec![vec![0.0; view.len()]];
        // The first and second column starts both lie outside the burst's reach.
        for (sample, value) in audio[0].iter_mut().enumerate().take(SIZE).skip(SIZE * 3 / 4) {
            *value = (std::f32::consts::TAU * sample as f32 / 32.0).sin();
        }
        let loud = column_peaks(&mut analysis, &audio, &view, 0);
        let quiet = column_peaks(&mut analysis, &audio, &view, 1);
        assert!(loud[SIZE / 32] > quiet[SIZE / 32]);
    }

    #[test]
    fn waveform_editor_exposes_band_gain_and_undo_for_the_open_clip() {
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, crate::Services::default());
        let id = app.engine.session().tracks.iter().flat_map(|t| t.clips()).find(|c| c.is_audio()).unwrap().id;
        app.run("window.waveform_editor", json!({"clip":id.0})).unwrap();
        let initial = key(&app, id).unwrap();
        let mut h = Harness::builder()
            .with_size(vec2(1220.0, 820.0))
            .with_context_setup(crate::framework::install_headless)
            .build_ui_state(|ui, app: &mut SoundApp| show(app, ui.ctx()), app);
        h.run_steps(3);
        h.get_by_label("Select frequency band").click();
        h.run_steps(3);
        h.get_by_label("Zoom in").click();
        h.run_steps(3);
        let ed = h.state().wave_editor.as_ref().unwrap();
        assert!(ed.view.len() < ed.audio[0].len());
        let plot = h.get_by_label(&format!("Waveform and spectrogram, samples 0 to {}", ed.selection.end)).rect();
        let from = plot.center() + vec2(-80.0, 60.0);
        let to = from + vec2(160.0, 50.0);
        h.hover_at(from);
        h.drag_at(from);
        h.hover_at(to);
        h.drop_at(to);
        h.run_steps(4);
        let ed = h.state().wave_editor.as_ref().unwrap();
        assert!(ed.selection.start > ed.view.start && ed.selection.end < ed.view.end);
        let (lo, hi) = ed.band.unwrap();
        assert!(lo > 0.0 && hi > lo);
        let prior_range = ed.selection.clone();
        let prior_view = ed.view.clone();
        h.get_by_label("Apply band gain").click();
        h.run_steps(3);
        assert_ne!(key(h.state(), id).unwrap(), initial);
        let next = h.state().wave_editor.as_ref().unwrap();
        assert_eq!(next.selection, prior_range);
        assert_eq!(next.view, prior_view);
        assert_eq!(next.band, Some((lo, hi)));
        h.get_by_label("Undo").click();
        h.run_steps(3);
        assert_eq!(key(h.state(), id).unwrap(), initial);
        for (mode, action) in [("Freehand selection", "Apply band gain"), ("Repair brush", "Repair selection")] {
            h.get_by_label(mode).click();
            h.run_steps(3);
            h.hover_at(from);
            h.drag_at(from);
            h.hover_at(from + vec2(80.0, -22.0));
            h.hover_at(to);
            h.hover_at(to - vec2(100.0, 0.0));
            h.drop_at(from);
            h.run_steps(7);
            let ed = h.state().wave_editor.as_ref().unwrap();
            assert!(ed.tools.points.len() >= 4);
            h.get_by_label(action).click();
            h.run_steps(3);
            assert_ne!(key(h.state(), id).unwrap(), initial, "{mode}: {}", h.state().wave_editor.as_ref().unwrap().message);
            h.get_by_label("Undo").click();
            h.run_steps(3);
            assert_eq!(key(h.state(), id).unwrap(), initial);
        }
        h.state_mut().run("window.hide_floating", json!({})).unwrap();
        assert!(h.state().wave_editor.is_none());
    }
}
