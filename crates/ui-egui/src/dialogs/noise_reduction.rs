//! AudioSuite › Noise Reduction: learn the background noise from a selected passage, then remove
//! it into a copy of the track (or of the selected part of it), after listening to it.
use crate::SoundApp;
use egui::{Pos2, Stroke, vec2};
use serde_json::{Value, json};
use soundcraft_dsp::denoise::{BINS, FFT_SIZE, NoiseProfile};
use soundcraft_model::TrackId;
use soundcraft_time::Range;

/// Keeps the engine's profile and the one saved with the settings in step. At start-up a saved
/// profile goes back to the engine, once; after that the saved one follows the engine, so a
/// profile learned, set or forgotten another way (an agent, the command line) is saved as it is.
pub(crate) fn sync_profile(app: &mut SoundApp) {
    if !app.noise_profile_restored {
        app.noise_profile_restored = true;
        if app.engine.noise_profile.is_none()
            && let Some(saved) = app.ui.noise_profile.as_ref().filter(|p| p.is_valid())
        {
            app.engine.noise_profile = Some(saved.clone());
            return;
        }
    }
    if app.ui.noise_profile != app.engine.noise_profile {
        app.ui.noise_profile = app.engine.noise_profile.clone();
    }
}

/// What Apply and Preview work on, as `audiosuite.noise_reduce` parameters: the selected audio
/// tracks over the edit selection, or else the selected audio clips (just those, whole).
fn targets(app: &SoundApp) -> Option<Value> {
    let s = app.engine.session();
    let audio = |t: &TrackId| s.track(*t).is_some_and(|t| t.kind == soundcraft_model::TrackKind::Audio);
    let sel = s.edit.selection;
    if !sel.is_empty() {
        let tracks: Vec<u64> = s.edit.selected_tracks.iter().filter(|t| audio(t)).map(|t| t.0).collect();
        if !tracks.is_empty() {
            return Some(json!({"tracks": tracks, "start": sel.start, "end": sel.end}));
        }
    }
    let clips: Vec<u64> = s.edit.selected_clips.iter().filter(|id| s.find_clip(**id).is_some_and(|(_, c)| c.is_audio())).map(|id| id.0).collect();
    (!clips.is_empty()).then(|| json!({"clips": clips}))
}

/// The recommended settings (reduction, sensitivity, smoothing): the DSP's defaults.
pub(crate) fn recommended() -> [f32; 3] {
    let d = soundcraft_dsp::denoise::ReduceSettings::default();
    [d.reduction_db, d.sensitivity_db, d.smoothing]
}

/// A running preview: the targets it was started on (kept, so a refresh after a setting change
/// cleans the same audio the loop plays), and the settings and profile it plays.
#[derive(Clone, PartialEq)]
struct Preview {
    targets: Value,
    settings: [f32; 3],
    profile: Option<NoiseProfile>,
}

/// `targets` with the current settings.
fn with_settings(app: &SoundApp, targets: &Value) -> Value {
    let [reduction, sensitivity, smoothing] = app.ui.noise_settings;
    let mut p = targets.clone();
    if let Some(o) = p.as_object_mut() {
        o.insert("reduction_db".into(), json!(reduction));
        o.insert("sensitivity_db".into(), json!(sensitivity));
        o.insert("smoothing".into(), json!(smoothing));
    }
    p
}

fn no_targets() -> String {
    crate::localization::text("Select the clips to clean, or a range on audio tracks, first.").to_string()
}

fn stop_recording_first() -> String {
    crate::localization::text("Stop recording first.").to_string()
}

/// What a [`Job`] does with the audio once it is cleaned.
#[derive(Clone)]
enum Then {
    /// Loop it as this preview; when the flag is set, swap it into the preview already playing.
    Preview(Preview, bool),
    /// Run `audiosuite.noise_reduce` with these parameters.
    Apply(Value),
}

/// Cleaning off the UI thread, so a long selection does not freeze the window. The command it
/// prepares runs on the UI thread once the audio is ready, and uses that audio only if the clips,
/// profile and settings are still the ones it was cleaned from ([`soundcraft_engine::Engine::offer_noise`]).
pub(crate) struct Job {
    then: Then,
    /// `audiosuite.noise_reduce` parameters, settings included.
    params: Value,
    /// Share done, in millionths.
    progress: std::sync::Arc<std::sync::atomic::AtomicU32>,
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    rx: std::sync::mpsc::Receiver<Result<Option<soundcraft_engine::cmd::CleanedNoise>, String>>,
}

impl Job {
    fn progress(&self) -> f32 {
        self.progress.load(std::sync::atomic::Ordering::Relaxed) as f32 / 1e6
    }

    fn previews(&self) -> Option<&Preview> {
        match &self.then {
            Then::Preview(pv, _) => Some(pv),
            Then::Apply(_) => None,
        }
    }
}

impl Drop for Job {
    /// A job no one waits for stops cleaning.
    fn drop(&mut self) {
        self.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Starts cleaning for `then`, replacing (and stopping) any job already running. A problem found
/// before cleaning starts is returned at once.
fn start_job(app: &mut SoundApp, then: Then, params: Value, ctx: &egui::Context) -> Result<(), String> {
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    app.noise_job = None;
    let preview = matches!(then, Then::Preview(..));
    let job = if preview {
        soundcraft_engine::cmd::noise_reduction_preview_job(&app.engine, &params)
    } else {
        soundcraft_engine::cmd::noise_reduction_job(&app.engine, &params)
    }
    .map_err(|e| crate::localization::error_text(&e.to_string()))?;
    let progress = std::sync::Arc::new(AtomicU32::new(0));
    let cancel = std::sync::Arc::new(AtomicBool::new(false));
    let (tx, rx) = std::sync::mpsc::channel();
    let work = {
        let (progress, cancel, ctx) = (progress.clone(), cancel.clone(), ctx.clone());
        move || {
            let mut tick = |f: f32| {
                progress.store((f.clamp(0.0, 1.0) * 1e6) as u32, Ordering::Relaxed);
                ctx.request_repaint();
                !cancel.load(Ordering::Relaxed)
            };
            let _ = tx.send(job.run(&mut tick).map_err(|e| crate::localization::error_text(&e.to_string())));
            ctx.request_repaint();
        }
    };
    // No threads on the web, and none to spare: clean here, as before.
    let work = std::sync::Arc::new(std::sync::Mutex::new(Some(work)));
    let take = |w: &std::sync::Mutex<Option<_>>| w.lock().ok().and_then(|mut w| w.take());
    #[cfg(not(target_arch = "wasm32"))]
    let spawned = {
        let on_thread = work.clone();
        std::thread::Builder::new()
            .name("noise-reduction".into())
            .spawn(move || {
                if let Some(work) = take(&on_thread) {
                    work();
                }
            })
            .is_ok()
    };
    #[cfg(target_arch = "wasm32")]
    let spawned = false;
    if !spawned && let Some(work) = take(&work) {
        work();
    }
    app.noise_job = Some(Job { then, params, progress, cancel, rx });
    Ok(())
}

/// Starts a preview of the current targets and settings.
fn start_preview(app: &mut SoundApp, ctx: &egui::Context) -> Result<(), String> {
    // Checked before cleaning anything, which could take a while for nothing.
    if app.engine.transport.recording {
        return Err(stop_recording_first());
    }
    let targets = targets(app).ok_or_else(no_targets)?;
    let pv = Preview { targets: targets.clone(), settings: app.ui.noise_settings, profile: app.engine.noise_profile.clone() };
    let params = with_settings(app, &targets);
    start_job(app, Then::Preview(pv, false), params, ctx)
}

/// Cleans a running preview again with the current settings and profile, on the targets it started
/// with; it goes on playing what it played until the new audio is ready.
fn refresh_preview(app: &mut SoundApp, pv: &Preview, ctx: &egui::Context) -> Result<(), String> {
    let next = Preview { targets: pv.targets.clone(), settings: app.ui.noise_settings, profile: app.engine.noise_profile.clone() };
    let params = with_settings(app, &pv.targets);
    start_job(app, Then::Preview(next, true), params, ctx)
}

/// Takes the result of a finished job and does what it was for. Returns the preview now playing,
/// if this started or refreshed one, and a message for the window.
fn finish_job(app: &mut SoundApp, ctx: &egui::Context) -> Option<(Option<Preview>, String)> {
    let job = app.noise_job.as_ref()?;
    let done = match job.rx.try_recv() {
        Ok(done) => done,
        Err(std::sync::mpsc::TryRecvError::Empty) => return None,
        Err(std::sync::mpsc::TryRecvError::Disconnected) => Err(crate::localization::text("The cleaning stopped.").to_string()),
    };
    let job = app.noise_job.take()?;
    let (then, params) = (job.then.clone(), job.params.clone());
    let preview = matches!(then, Then::Preview(..));
    let cleaned = match done {
        Ok(Some(c)) => c,
        // Stopped on purpose: nothing to say.
        Ok(None) => return Some((None, String::new())),
        Err(e) => {
            if matches!(then, Then::Preview(_, true)) {
                // The loop would go on playing settings that are no longer the ones shown.
                app.stop_audition();
            }
            return Some((None, e));
        }
    };
    // The clips changed while cleaning: clean them again rather than place stale audio.
    if !app.engine.noise_offer_fits(&cleaned, &params, preview) {
        return match start_job(app, then, params, ctx) {
            Ok(()) => None,
            Err(e) => Some((None, e)),
        };
    }
    app.engine.offer_noise(cleaned);
    match then {
        Then::Preview(pv, refresh) => {
            let r = soundcraft_engine::cmd::noise_reduction_preview(&mut app.engine, &params);
            let r = r.map_err(|e| crate::localization::error_text(&e.to_string()));
            match r {
                // Ended meanwhile (Play, an edit, a stop): it stays ended.
                Ok(_) if refresh && !app.auditioning() => Some((None, String::new())),
                Ok((session, _)) if refresh => {
                    app.update_preview(session);
                    Some((Some(pv), String::new()))
                }
                // Something else started playing meanwhile: leave it be.
                Ok(_) if app.is_playing() && !app.auditioning() => Some((None, String::new())),
                Ok((session, range)) => match app.loop_preview(session, range) {
                    Ok(()) => Some((Some(pv), String::new())),
                    Err(e) => Some((None, e)),
                },
                Err(e) => {
                    if refresh {
                        app.stop_audition();
                    }
                    Some((None, e))
                }
            }
        }
        Then::Apply(p) => {
            app.stop_audition();
            let msg = match app.run("audiosuite.noise_reduce", p) {
                Ok(v) => crate::localized_format!("Cleaned {n} clip(s) into a copy of the track.", n = v["processed"].as_u64().unwrap_or(0)),
                Err(e) => e,
            };
            Some((None, msg))
        }
    }
}

/// Closes the window's work: its preview or Original stops, and so does any cleaning.
pub(crate) fn close(app: &mut SoundApp) {
    app.noise_job = None;
    app.stop_audition();
}

/// The loop range Original plays for the current targets: the same range Preview would loop.
fn original_range(app: &SoundApp) -> Result<Range, String> {
    let targets = targets(app).ok_or_else(no_targets)?;
    soundcraft_engine::cmd::noise_reduction_preview_range(&app.engine, &targets).map_err(|e| crate::localization::error_text(&e.to_string()))
}

pub fn show(app: &mut SoundApp, ctx: &egui::Context) {
    sync_profile(app);
    let mut open = app.ui.show_noise_reduction;
    let key = egui::Id::unique("noise_reduction_result");
    let pkey = egui::Id::unique("noise_reduction_preview");
    // The preview's state lasts only while its own audition plays: Play, a stop or an edit ends it.
    let mut previewing: Option<Preview> = ctx.data(|d| d.get_temp(pkey)).flatten().filter(|_| app.auditioning());
    // A refresh for a preview that has ended meanwhile is no longer wanted.
    if previewing.is_none() && app.noise_job.as_ref().is_some_and(|j| matches!(j.then, Then::Preview(_, true))) {
        app.noise_job = None;
    }
    if let Some((started, msg)) = finish_job(app, ctx) {
        if started.is_some() {
            previewing = started;
        } else if !app.auditioning() {
            previewing = None;
        }
        ctx.data_mut(|d| d.insert_temp(key, msg));
    }
    // A setting or the profile changed while the preview plays: hear the new one once the slider
    // is let go (a profile forgotten ends the preview).
    if let Some(pv) = previewing.clone()
        && (pv.settings != app.ui.noise_settings || pv.profile != app.engine.noise_profile)
        && !ctx.input(|i| i.pointer.any_down())
    {
        let wanted = |j: &Job| j.previews().is_some_and(|q| q.settings == app.ui.noise_settings && q.profile == app.engine.noise_profile);
        if app.engine.noise_profile.is_none() {
            close(app);
            previewing = None;
        } else if !app.noise_job.as_ref().is_some_and(wanted)
            && let Err(e) = refresh_preview(app, &pv, ctx)
        {
            // The loop would go on playing settings that are no longer the ones shown: stop it
            // and say why, rather than pass it off as the new settings.
            app.stop_audition();
            previewing = None;
            ctx.data_mut(|d| d.insert_temp(key, e));
        }
    }
    if !open {
        if previewing.take().is_some() || app.noise_job.is_some() {
            close(app);
        }
        ctx.data_mut(|d| d.insert_temp(pkey, previewing));
        return;
    }
    egui::Window::new(crate::localization::text("Noise Reduction"))
        .id(egui::Id::unique("Noise Reduction"))
        .open(&mut open)
        .default_width(380.0)
        .show(ctx, |ui| {
            ui.label(egui::RichText::new(crate::localization::text("1. Learn the noise")).strong());
            ui.label(crate::localization::text("Select a passage that holds only the background noise (a silence between phrases), then click Learn."));
            ui.horizontal(|ui| {
                if ui.button(crate::localization::text("Learn")).clicked() {
                    let r = app.run("audiosuite.noise_learn", json!({}));
                    if r.is_ok() {
                        app.ui.noise_profile = app.engine.noise_profile.clone();
                    }
                    ui.ctx().data_mut(|d| d.insert_temp(key, r.map_or_else(|e| e, |_| String::new())));
                }
                let forget = ui.add_enabled(app.engine.noise_profile.is_some(), egui::Button::new(crate::localization::text("Forget")));
                if forget.clicked() {
                    let _ = app.run("audiosuite.noise_profile_set", json!({"profile": null}));
                    app.ui.noise_profile = None;
                }
            });
            match &app.engine.noise_profile {
                Some(p) => {
                    ui.label(crate::localized_format!(
                        "Noise profile: {secs:.2} s, {channels} channel(s), {rate} Hz",
                        secs = p.seconds(),
                        channels = p.channels(),
                        rate = p.sample_rate
                    ));
                    spectrum(ui, p);
                }
                None => {
                    ui.label(egui::RichText::new(crate::localization::text("No noise profile learned yet.")).weak());
                }
            }
            ui.separator();
            ui.label(egui::RichText::new(crate::localization::text("2. Remove it")).strong());
            ui.label(crate::localization::text(
                "Select the clips to clean, or a range on the tracks to clean only that part. The cleaned audio goes on a copy of the track; the original is kept.",
            ));
            let [reduction, sensitivity, smoothing] = &mut app.ui.noise_settings;
            let slider = |ui: &mut egui::Ui, v: &mut f32, range: std::ops::RangeInclusive<f64>, label: &str, default: f64| {
                let mut wide = f64::from(*v);
                crate::widgets::FineSlider::new(&mut wide, range).text(crate::localization::text(label)).default_value(default).show(ui);
                *v = wide as f32;
            };
            let [d_reduction, d_sensitivity, d_smoothing] = recommended().map(f64::from);
            slider(ui, reduction, 0.0..=48.0, "Reduction (dB)", d_reduction);
            slider(ui, sensitivity, 0.0..=24.0, "Sensitivity (dB)", d_sensitivity);
            slider(ui, smoothing, 0.0..=1.0, "Smoothing", d_smoothing);
            ui.label(
                egui::RichText::new(crate::localization::text(
                    "More reduction or sensitivity removes more noise; too much makes the sound hollow or watery.",
                ))
                .small(),
            );
            let has = app.engine.noise_profile.is_some();
            ui.horizontal(|ui| {
                ui.label(crate::localization::text("Listen:"));
                if ui.add_enabled(has, egui::Button::new(crate::localization::text("Preview"))).clicked() {
                    let msg = start_preview(app, ui.ctx()).err().unwrap_or_default();
                    ui.ctx().data_mut(|d| d.insert_temp(key, msg));
                }
                if ui.button(crate::localization::text("Original")).clicked() {
                    // Starting the original ends the preview; failing to start leaves it as it is.
                    let msg = match original_range(app).and_then(|r| app.loop_original(r)) {
                        Ok(()) => {
                            previewing = None;
                            if app.noise_job.as_ref().is_some_and(|j| j.previews().is_some()) {
                                app.noise_job = None;
                            }
                            String::new()
                        }
                        Err(e) => e,
                    };
                    ui.ctx().data_mut(|d| d.insert_temp(key, msg));
                }
                // A running preview picks the new values up like a slider move.
                let reset = ui.add_enabled(app.ui.noise_settings != recommended(), egui::Button::new(crate::localization::text("Reset")));
                if reset.on_hover_text(crate::localization::text("Back to the recommended settings")).clicked() {
                    app.ui.noise_settings = recommended();
                }
            });
            ui.label(
                egui::RichText::new(if previewing.is_some() {
                    crate::localization::text("Playing the cleaned audio. Move a slider to hear the change.")
                } else {
                    crate::localization::text("Preview loops the cleaned selection (its first 30 s); Original loops it untouched.")
                })
                .small(),
            );
            ui.separator();
            crate::widgets::checkbox(ui, &mut app.ui.noise_mute_original, crate::localization::text("Mute the original track"));
            if ui.add_enabled(has, egui::Button::new(egui::RichText::new(crate::localization::text("Apply")).strong())).clicked() {
                // The same targets the preview played, when it still plays; else the selection.
                // Without either nothing is sent: the command would fall back on the clip under
                // the insertion, which the window never offered.
                let msg = match previewing.as_ref().map(|pv| pv.targets.clone()).or_else(|| targets(app)) {
                    None => no_targets(),
                    Some(on) => {
                        let mut p = with_settings(app, &on);
                        p["mute_original"] = json!(app.ui.noise_mute_original);
                        start_job(app, Then::Apply(p.clone()), p, ui.ctx()).err().unwrap_or_default()
                    }
                };
                ui.ctx().data_mut(|d| d.insert_temp(key, msg));
            }
            if let Some(job) = &app.noise_job {
                let what = if job.previews().is_some() {
                    crate::localization::text("Cleaning the preview…")
                } else {
                    crate::localization::text("Cleaning…")
                };
                let mut stop = false;
                ui.horizontal(|ui| {
                    let bar = egui::ProgressBar::new(job.progress()).desired_width((ui.available_width() - 80.0).max(80.0)).show_percentage().text(what);
                    ui.add(bar);
                    stop = ui.button(crate::localization::text("Cancel")).clicked();
                });
                if stop {
                    app.noise_job = None;
                }
            }
            let msg: String = ui.ctx().data(|d| d.get_temp(key)).unwrap_or_default();
            if !msg.is_empty() {
                ui.label(egui::RichText::new(msg).small());
            }
        });
    if !open {
        previewing = None;
        close(app);
    }
    ctx.data_mut(|d| d.insert_temp(pkey, previewing));
    app.ui.show_noise_reduction = open;
}

/// The learned noise level over frequency, on a log scale from 20 Hz to Nyquist, −120..0 dBFS.
/// A screen reader hears what the picture shows ([`spectrum_description`]).
fn spectrum(ui: &mut egui::Ui, p: &NoiseProfile) {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width().max(200.0), 80.0), egui::Sense::hover());
    let db = p.spectrum_db();
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, spectrum_description(p, &db)));
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 2.0, ui.visuals().extreme_bg_color);
    let nyquist = (p.sample_rate as f32 / 2.0).max(40.0);
    let (lo, hi) = (20f32.ln(), nyquist.ln());
    let points: Vec<Pos2> = (1..BINS)
        .filter_map(|k| {
            let hz = k as f32 * p.sample_rate as f32 / FFT_SIZE as f32;
            let x = (hz.max(20.0).ln() - lo) / (hi - lo);
            let y = (db.get(k).copied().unwrap_or(-120.0).clamp(-120.0, 0.0) + 120.0) / 120.0;
            (hz >= 20.0).then(|| Pos2::new(rect.left() + x * rect.width(), rect.bottom() - y * rect.height()))
        })
        .collect();
    painter.add(egui::Shape::line(points, Stroke::new(1.5, ui.visuals().selection.bg_fill)));
    let dim = ui.visuals().weak_text_color();
    for (hz, label) in [(100.0f32, "100"), (1000.0, "1k"), (10_000.0, "10k")] {
        if hz < nyquist {
            let x = rect.left() + (hz.ln() - lo) / (hi - lo) * rect.width();
            painter.line_segment([Pos2::new(x, rect.top()), Pos2::new(x, rect.bottom())], Stroke::new(0.5, dim.gamma_multiply(0.4)));
            painter.text(Pos2::new(x + 2.0, rect.bottom() - 2.0), egui::Align2::LEFT_BOTTOM, label, egui::FontId::proportional(9.0), dim);
        }
    }
}

/// The spectrum plot in words: where the learned noise is loudest, and its level at 100 Hz, 1 kHz
/// and 10 kHz (those below Nyquist), as the plot's grid lines mark them.
fn spectrum_description(p: &NoiseProfile, db: &[f32]) -> String {
    let hz_of = |k: usize| k as f32 * p.sample_rate as f32 / FFT_SIZE as f32;
    let level = |hz: f32| {
        let k = (hz * FFT_SIZE as f32 / p.sample_rate.max(1) as f32).round() as usize;
        db.get(k).copied().unwrap_or(-120.0).clamp(-120.0, 0.0)
    };
    let loudest = (1..BINS)
        .filter(|k| hz_of(*k) >= 20.0)
        .filter_map(|k| db.get(k).map(|v| (k, *v)))
        .filter(|(_, v)| v.is_finite())
        .max_by(|a, b| a.1.total_cmp(&b.1));
    let Some((k, peak)) = loudest else { return crate::localization::text("Noise spectrum").to_string() };
    let nyquist = p.sample_rate as f32 / 2.0;
    let marks: Vec<String> = [(100.0f32, "100 Hz"), (1000.0, "1 kHz"), (10_000.0, "10 kHz")]
        .iter()
        .filter(|(hz, _)| *hz < nyquist)
        .map(|(hz, name)| format!("{name} {:.0} dBFS", level(*hz)))
        .collect();
    crate::localized_format!(
        "Noise spectrum: loudest near {hz:.0} Hz at {db:.0} dBFS; {marks}",
        hz = hz_of(k),
        db = peak.clamp(-120.0, 0.0),
        marks = marks.join(", ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Services;
    use craft_audio::AudioBuffer;
    use soundcraft_model::{ChannelFormat, Clip, FileFormat, Session, TrackKind};

    fn profile() -> NoiseProfile {
        let hiss: Vec<f32> = (0..4096).map(|i| ((i * 7919) % 101) as f32 / 1000.0 - 0.05).collect();
        NoiseProfile::learn(&[hiss], 48_000).unwrap()
    }

    /// An app with one mono track holding a one-second clip of hiss, its noise already learned.
    fn app_with_take() -> (SoundApp, TrackId, soundcraft_model::ClipId) {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Sax"));
        let hiss: Vec<f32> = (0..48_000).map(|i| ((i * 7919) % 101) as f32 / 1000.0 - 0.05).collect();
        let src = soundcraft_engine::io::add_source(&mut s, "take", AudioBuffer { sample_rate: 48_000, channels: vec![hiss] }, None, FileFormat::Wav);
        let id = s.new_clip_id();
        soundcraft_engine::edit::place_clip(&mut s, t, Clip::audio(id, "take", src, 0, 0, 48_000));
        let mut app = SoundApp::new(soundcraft_engine::Engine::new(s), None, Services::default());
        app.run("audiosuite.noise_learn", json!({"track": t.0, "start": 0, "end": 24_000})).unwrap();
        (app, t, id)
    }

    /// Waits for the running job and finishes it, as the window does on its next frame.
    fn settle(app: &mut SoundApp, ctx: &egui::Context) -> Option<(Option<Preview>, String)> {
        for _ in 0..4_000 {
            app.noise_job.as_ref()?;
            if let Some(done) = finish_job(app, ctx) {
                return Some(done);
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        panic!("the cleaning did not finish");
    }

    /// Starts a preview and waits for it to play.
    fn preview_now(app: &mut SoundApp) -> Result<Preview, String> {
        let ctx = egui::Context::default();
        start_preview(app, &ctx)?;
        match settle(app, &ctx) {
            Some((Some(pv), _)) => Ok(pv),
            Some((None, msg)) => Err(msg),
            None => Err("no job".into()),
        }
    }

    #[test]
    fn the_window_defaults_are_the_recommended_settings() {
        assert_eq!(crate::UiState::default().noise_settings, recommended());
    }

    #[test]
    fn a_saved_profile_returns_once_and_a_forgotten_one_stays_forgotten() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        app.ui.noise_profile = Some(profile());
        sync_profile(&mut app);
        assert_eq!(app.engine.noise_profile, app.ui.noise_profile, "restored at start-up");
        // Forgotten by a command, not the window: the saved copy follows instead of restoring it.
        app.run("audiosuite.noise_profile_set", json!({"profile": null})).unwrap();
        sync_profile(&mut app);
        sync_profile(&mut app);
        assert!(app.engine.noise_profile.is_none() && app.ui.noise_profile.is_none());
        // And one set by a command is saved.
        app.run("audiosuite.noise_profile_set", json!({"profile": serde_json::to_value(profile()).unwrap()})).unwrap();
        sync_profile(&mut app);
        assert!(app.ui.noise_profile.is_some());
    }

    #[test]
    fn preview_auditions_without_changing_the_session_and_play_ends_it() {
        let (mut app, t, _) = app_with_take();
        assert!(preview_now(&mut app).is_err(), "nothing selected");
        app.run("edit.select", json!({"tracks": [t.0], "start": 0, "end": 24_000})).unwrap();
        let rev = app.engine.revision;
        let pv = preview_now(&mut app).unwrap();
        assert!(app.auditioning());
        assert_eq!((app.engine.revision, app.engine.session().tracks.len()), (rev, 1));
        assert_eq!(pv.targets, json!({"tracks": [t.0], "start": 0, "end": 24_000}));
        // Original plays the document, still as an audition.
        app.loop_original(original_range(&app).unwrap()).unwrap();
        assert!(app.is_playing() && app.auditioning());
    }

    #[test]
    fn closing_a_preview_keeps_the_selection() {
        let (mut app, t, _) = app_with_take();
        app.engine.session_mut().edit.insertion_follows_playback = true;
        app.run("edit.select", json!({"tracks": [t.0], "start": 0, "end": 24_000})).unwrap();
        preview_now(&mut app).unwrap();
        app.engine.transport.position = 12_000;
        app.stop_audition();
        assert!(!app.is_playing());
        let sel = app.engine.session().edit.selection;
        assert_eq!((sel.start, sel.end), (0, 24_000));
    }

    #[test]
    fn selected_clips_are_previewed_and_applied_by_id() {
        let (mut app, t, id) = app_with_take();
        // A second clip on the same track, not selected.
        let src = match app.engine.session().find_clip(id).unwrap().1.content {
            soundcraft_model::ClipContent::Audio { source, .. } => source,
            _ => panic!("an audio clip"),
        };
        let other = app.engine.session_mut().new_clip_id();
        soundcraft_engine::edit::place_clip(app.engine.session_mut(), t, Clip::audio(other, "other", src, 0, 60_000, 24_000));
        app.engine.session_mut().edit.selection = Range::point(0);
        app.engine.session_mut().edit.selected_clips = vec![other];
        assert_eq!(targets(&app), Some(json!({"clips": [other.0]})));
        let pv = preview_now(&mut app).unwrap();
        assert_eq!(pv.targets, json!({"clips": [other.0]}));
    }

    #[test]
    fn no_audition_while_recording() {
        let (mut app, t, _) = app_with_take();
        app.run("edit.select", json!({"tracks": [t.0], "start": 0, "end": 24_000})).unwrap();
        app.engine.transport.recording = true;
        assert!(preview_now(&mut app).is_err());
        assert!(app.noise_job.is_none(), "cleaned for a preview that could not play");
        assert!(app.loop_range(Range::new(0, 24_000)).is_err());
        assert!(!app.auditioning());
    }

    #[test]
    fn an_audition_writes_no_automation() {
        let (mut app, t, _) = app_with_take();
        app.run("edit.select", json!({"tracks": [t.0], "start": 0, "end": 24_000})).unwrap();
        app.engine.session_mut().track_mut(t).unwrap().mixer.automation_mode = soundcraft_model::AutomationMode::Write;
        preview_now(&mut app).unwrap();
        let rev = app.engine.revision;
        for pos in [0, 4_800, 9_600] {
            app.engine.transport.position = pos;
            app.write_automation();
        }
        assert_eq!(app.engine.revision, rev, "the audition wrote automation");
        // Nor a last point once it stops.
        app.stop_audition();
        app.write_automation();
        app.write_automation();
        assert_eq!(app.engine.revision, rev, "stopping the audition wrote automation");
    }

    #[test]
    fn a_failed_refresh_stops_the_preview() {
        let (mut app, t, _) = app_with_take();
        app.run("edit.select", json!({"tracks": [t.0], "start": 0, "end": 24_000})).unwrap();
        let pv = preview_now(&mut app).unwrap();
        // The profile no longer matches the session's rate: the refresh cannot render.
        if let Some(p) = app.engine.noise_profile.as_mut() {
            p.sample_rate = 44_100;
        }
        app.ui.noise_settings = [24.0, 6.0, 0.5];
        let ctx = egui::Context::default();
        assert!(refresh_preview(&mut app, &pv, &ctx).is_err());
        app.ui.show_noise_reduction = true;
        ctx.data_mut(|d| d.insert_temp(egui::Id::unique("noise_reduction_preview"), Some(pv)));
        let mut out = ctx.run_ui(Default::default(), |ui| show(&mut app, ui.ctx()));
        out.textures_delta.clear();
        assert!(!app.auditioning(), "the stale preview kept playing");
    }

    #[test]
    fn a_new_profile_cleans_the_preview_again() {
        let (mut app, t, _) = app_with_take();
        app.run("edit.select", json!({"tracks": [t.0], "start": 0, "end": 24_000})).unwrap();
        let pv = preview_now(&mut app).unwrap();
        // An agent sets another profile while the preview plays.
        let other = NoiseProfile::learn(&[vec![0.2; 8192]], 48_000).unwrap();
        app.run("audiosuite.noise_profile_set", json!({"profile": serde_json::to_value(&other).unwrap()})).unwrap();
        let ctx = egui::Context::default();
        app.ui.show_noise_reduction = true;
        ctx.data_mut(|d| d.insert_temp(egui::Id::unique("noise_reduction_preview"), Some(pv)));
        let mut out = ctx.run_ui(Default::default(), |ui| show(&mut app, ui.ctx()));
        out.textures_delta.clear();
        assert!(app.noise_job.as_ref().and_then(Job::previews).is_some_and(|q| q.profile.as_ref() == Some(&other)), "no refresh for the new profile");
        let (now, _) = settle(&mut app, &ctx).unwrap();
        assert_eq!(now.unwrap().profile, Some(other));
        assert!(app.auditioning());
        // Forgotten: the preview stops.
        app.run("audiosuite.noise_profile_set", json!({"profile": null})).unwrap();
        let mut out = ctx.run_ui(Default::default(), |ui| show(&mut app, ui.ctx()));
        out.textures_delta.clear();
        assert!(!app.auditioning(), "a preview of a forgotten profile kept playing");
    }

    #[test]
    fn apply_cleans_off_the_ui_thread_and_needs_a_target() {
        let (mut app, t, id) = app_with_take();
        let ctx = egui::Context::default();
        // Only an insertion inside the clip: nothing to apply to, and nothing is sent.
        app.engine.session_mut().edit.selection = Range::point(12_000);
        app.engine.session_mut().edit.selected_clips.clear();
        app.engine.session_mut().edit.selected_tracks = vec![t];
        app.ui.show_noise_reduction = true;
        assert_eq!(targets(&app), None);
        let tracks = app.engine.session().tracks.len();
        let p = json!({"clips": [id.0], "mute_original": true});
        start_job(&mut app, Then::Apply(p.clone()), p, &ctx).unwrap();
        assert_eq!(app.engine.session().tracks.len(), tracks, "applied before the audio was ready");
        let (_, msg) = settle(&mut app, &ctx).unwrap();
        assert!(msg.contains('1'), "{msg}");
        assert_eq!(app.engine.session().tracks.len(), tracks + 1);
        // One undo removes the copy.
        app.run("edit.undo", json!({})).unwrap();
        assert_eq!(app.engine.session().tracks.len(), tracks);
    }

    #[test]
    fn cancelling_leaves_the_session_alone() {
        let (mut app, _, id) = app_with_take();
        let ctx = egui::Context::default();
        let tracks = app.engine.session().tracks.len();
        let p = json!({"clips": [id.0]});
        start_job(&mut app, Then::Apply(p.clone()), p, &ctx).unwrap();
        close(&mut app);
        assert!(app.noise_job.is_none());
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert_eq!(app.engine.session().tracks.len(), tracks);
    }

    #[test]
    fn an_edit_ends_an_audition_without_playing_the_document() {
        let (mut app, t, _) = app_with_take();
        app.run("edit.select", json!({"tracks": [t.0], "start": 0, "end": 24_000})).unwrap();
        preview_now(&mut app).unwrap();
        app.engine.session_mut().track_mut(t).unwrap().mixer.automation_mode = soundcraft_model::AutomationMode::Write;
        app.run("mix.volume", json!({"tracks": [t.0], "db": -3.0})).unwrap();
        let ctx = egui::Context::default();
        app.logic(&ctx);
        assert!(!app.is_playing(), "the edit left the loop playing the document");
        let rev = app.engine.revision;
        app.write_automation();
        assert_eq!(app.engine.revision, rev);
    }

    #[test]
    fn original_writes_no_automation_and_play_from_leaves_the_preview() {
        let (mut app, t, _) = app_with_take();
        app.run("edit.select", json!({"tracks": [t.0], "start": 0, "end": 24_000})).unwrap();
        app.engine.session_mut().track_mut(t).unwrap().mixer.automation_mode = soundcraft_model::AutomationMode::Write;
        app.loop_original(original_range(&app).unwrap()).unwrap();
        let rev = app.engine.revision;
        for pos in [0, 4_800, 9_600] {
            app.engine.transport.position = pos;
            app.write_automation();
        }
        assert_eq!(app.engine.revision, rev, "Original wrote automation");
        app.stop_audition();
        // Play From during a preview plays the document.
        app.engine.session_mut().track_mut(t).unwrap().mixer.automation_mode = soundcraft_model::AutomationMode::Read;
        preview_now(&mut app).unwrap();
        app.engine.transport_requests.push(crate::TransportRequest::PlayFrom(6_000));
        app.handle_transport(0.0);
        assert!(app.is_playing() && !app.auditioning());
    }

    #[test]
    fn the_spectrum_says_where_the_noise_is() {
        let p = profile();
        let text = spectrum_description(&p, &p.spectrum_db());
        assert!(text.starts_with("Noise spectrum: loudest near "), "{text}");
        assert!(text.contains("1 kHz") && text.contains("10 kHz"), "{text}");
    }

    #[test]
    fn the_menu_opens_the_window_and_hiding_floating_windows_closes_it() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        let path = "AudioSuite > Noise Reduction…";
        let id = crate::menus::command_for_path(path, &crate::menus::ui_aliases());
        assert_eq!(id.as_deref(), Some("window.noise_reduction"));
        for _ in 0..2 {
            crate::menus::invoke_menu(&mut app, "window.noise_reduction", path);
            assert!(app.ui.show_noise_reduction, "choosing the menu item again keeps the window open");
        }
        app.run("window.hide_floating", json!({})).unwrap();
        assert!(!app.ui.show_noise_reduction);
        // With a preview playing, hiding the window stops it, though no frame draws the window.
        let (mut app, t, _) = app_with_take();
        app.ui.show_noise_reduction = true;
        app.run("edit.select", json!({"tracks": [t.0], "start": 0, "end": 24_000})).unwrap();
        preview_now(&mut app).unwrap();
        app.run("window.hide_floating", json!({})).unwrap();
        assert!(!app.auditioning() && !app.is_playing());
    }

    #[test]
    fn record_never_punches_into_a_preview() {
        let (mut app, t, _) = app_with_take();
        app.run("edit.select", json!({"tracks": [t.0], "start": 0, "end": 24_000})).unwrap();
        preview_now(&mut app).unwrap();
        app.engine.session_mut().track_mut(t).unwrap().mixer.record_arm = true;
        app.engine.transport_requests.push(crate::TransportRequest::Record);
        app.handle_transport(0.0);
        assert!(!app.auditioning(), "recording started over the preview");
    }

    #[test]
    fn window_configurations_leave_the_profile_in_the_settings() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        app.ui.noise_profile = Some(profile());
        // A configuration as the window saves it, then a recall after the profile changed.
        let saved = crate::panels::windows::configuration_snapshot(&app.ui).unwrap();
        assert!(saved["noise_profile"].is_null());
        app.ui.noise_profile = None;
        crate::panels::windows::recall_configuration(&mut app, &saved).unwrap();
        assert!(app.ui.noise_profile.is_none(), "recall keeps the current profile");
        app.ui.noise_profile = Some(profile());
        crate::panels::windows::recall_configuration(&mut app, &saved).unwrap();
        assert!(app.ui.noise_profile.is_some(), "recall keeps the current profile");
        // Nor its settings: those are preferences, not layout.
        app.ui.noise_settings = [30.0, 3.0, 0.2];
        app.ui.noise_mute_original = false;
        crate::panels::windows::recall_configuration(&mut app, &saved).unwrap();
        assert_eq!((app.ui.noise_settings, app.ui.noise_mute_original), ([30.0, 3.0, 0.2], false));
    }
}
