//! Unmix to Tracks: a clip's vocals, drums, bass and other instruments on tracks of their own. A neural network finds them
//! on this computer (`soundcraft-unmix`), off the UI thread; its file is downloaded once.

use crate::SoundApp;
use crate::localization::text;
use craft_update::http::{Stop, Transfer, finished};
use serde_json::{Value, json};
use soundcraft_engine::cmd::unmix::{ClipSound, UnmixedClip, clip_sound};
use soundcraft_model::ClipId;
use soundcraft_unmix::{Channels, Error, LONGEST, Model, Part, Progress, separate};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, mpsc};

#[derive(Default)]
pub struct Unmix {
    /// Where the networks are kept: beside the settings.
    pub folder: Option<PathBuf>,
    pub(crate) open: bool,
    /// The clip the window is about.
    clip: Option<ClipId>,
    model: Model,
    keep_sound: bool,
    running: Option<Running>,
    /// What came of the last one.
    pub(crate) said: Option<String>,
}

type Found = Result<Vec<(Part, Channels)>, String>;

struct Running {
    /// Without its sound, which the worker has.
    clip: ClipSound,
    name: String,
    mute: bool,
    session: u64,
    progress: Arc<Shared>,
    answer: mpsc::Receiver<Found>,
    /// Kept while a recording holds the session.
    found: Option<Found>,
    /// When the network began, by the app's clock.
    began: Option<f64>,
}

#[derive(Default)]
struct Shared {
    download: Stop,
    fetched: AtomicU64,
    unmix: Progress,
}

/// What it is doing, 0 to 1.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Stage {
    Downloading(f32),
    Unmixing(f32),
}

impl Running {
    fn stage(&self, model: Model) -> Stage {
        let of = self.progress.unmix.of.load(Ordering::Relaxed);
        if of > 0 {
            Stage::Unmixing(self.progress.unmix.done.load(Ordering::Relaxed) as f32 / of as f32)
        } else {
            let fetched = self.progress.fetched.load(Ordering::Relaxed);
            if fetched >= model.bytes() { Stage::Unmixing(0.0) } else { Stage::Downloading(fetched as f32 / model.bytes() as f32) }
        }
    }
}

fn part_name(part: Part) -> &'static str {
    // "Other" alone says something else elsewhere.
    text(if part == Part::Other { "Other instruments" } else { part.name() })
}

fn megabytes(model: Model) -> u64 {
    model.bytes() / 1_000_000
}

/// The worker: gets the network if it isn't there yet, then unmixes.
fn work(folder: &Path, model: Model, sound: &ClipSound, shared: &Shared) -> Found {
    let file = folder.join(model.file());
    if !finished(&file, model.bytes()) {
        let http = craft_update::Http::new(&format!("Orion-Studio/{}", env!("CARGO_PKG_VERSION")))?;
        let mut progress = |t: Transfer| {
            if let Transfer::Bytes { done, .. } = t {
                // The last byte is only counted once the file is checked.
                shared.fetched.store(done.min(model.bytes() - 1), Ordering::Relaxed);
            }
        };
        http.download(model.url(), &file, model.bytes(), model.sha256(), &shared.download, &mut progress).map_err(|why| {
            log::warn!("{}: {why}", model.url());
            if shared.unmix.stop.load(Ordering::Relaxed) {
                Error::Stopped.to_string()
            } else {
                "the separation model could not be downloaded: check the Internet connection, then try again".to_owned()
            }
        })?;
    }
    shared.fetched.store(model.bytes(), Ordering::Relaxed);
    separate(&file, model, &sound.channels, sound.rate, &shared.unmix).map_err(|e| {
        if let Error::Model(why) = &e {
            log::warn!("{}: {why}", file.display());
        }
        e.to_string()
    })
}

impl SoundApp {
    /// Opens the window for `clip`, or for the selected one.
    pub(crate) fn open_unmix(&mut self, clip: Option<ClipId>) {
        let clip = clip.or_else(|| crate::dialogs::selected_audio_clip(&self.engine));
        self.unmix.open = true;
        if self.unmix.running.is_none() {
            self.unmix.said = None;
            self.unmix.clip = clip;
        }
    }

    /// Begins to unmix `clip`. An error says why it can't.
    fn begin_unmix(&mut self, clip: ClipId, model: Model, mute: bool) -> Result<(), String> {
        if self.unmix.running.is_some() {
            return Err(text("A clip is being unmixed already").into());
        }
        let folder = self.unmix.folder.clone().ok_or_else(|| text("There is no settings folder to keep the separation model in").to_owned())?;
        let sound = clip_sound(self.engine.session(), clip, LONGEST).map_err(|e| {
            let why = e.to_string();
            crate::localization::error_text(why.strip_prefix("bad parameters for `ui.unmix`: ").unwrap_or(&why))
        })?;
        let name = self.engine.session().find_clip(clip).map(|(_, c)| c.name.clone()).unwrap_or_default();
        let kept = ClipSound { channels: Vec::new(), ..sound.clone() };
        let (tx, answer) = mpsc::channel();
        let progress = Arc::new(Shared::default());
        let shared = Arc::clone(&progress);
        let run = move || {
            let _ = tx.send(work(&folder, model, &sound, &shared));
        };
        std::thread::Builder::new().name("unmix".into()).spawn(run).map_err(|e| e.to_string())?;
        (self.unmix.said, self.unmix.model, self.unmix.clip) = (None, model, Some(clip));
        let session = self.engine.session_serial();
        self.unmix.running = Some(Running { clip: kept, name, mute, session, progress, answer, found: None, began: None });
        Ok(())
    }

    fn cancel_unmix(&mut self) {
        // The worker stops within a few seconds and what it sends goes nowhere.
        if let Some(r) = self.unmix.running.take() {
            r.progress.unmix.stop.store(true, Ordering::Relaxed);
            // What was downloaded stays, for the next time.
            r.progress.download.pause();
            self.unmix.said = Some(text("Cancelled").into());
        }
    }

    /// Follows the worker, once a frame.
    pub(crate) fn follow_unmix(&mut self, ctx: &egui::Context) {
        let Some(r) = &mut self.unmix.running else { return };
        ctx.request_repaint_after_secs(0.2);
        if r.session != self.engine.session_serial() {
            self.cancel_unmix();
            self.unmix.said = None;
            return;
        }
        if r.began.is_none() && r.progress.unmix.of.load(Ordering::Relaxed) > 0 {
            r.began = Some(self.uptime);
        }
        if r.found.is_none() {
            r.found = match r.answer.try_recv() {
                Ok(found) => Some(found),
                Err(mpsc::TryRecvError::Empty) => return,
                Err(mpsc::TryRecvError::Disconnected) => Some(Err("the separation stopped".into())),
            };
        }
        if self.engine.transport.recording || self.take_tail.is_some() {
            return;
        }
        let Some(r) = self.unmix.running.take() else { return };
        let said = match r.found {
            Some(Ok(parts)) => {
                let names: Vec<&str> = parts.iter().map(|(p, _)| part_name(*p)).collect();
                let missing: Vec<&str> =
                    self.unmix.model.parts().iter().filter(|p| parts.iter().all(|(x, _)| x != *p)).map(|p| part_name(*p)).collect();
                let mut said =
                    crate::localized_format!("“{name}” is on {n} tracks: {names}.", name = r.name, n = names.len(), names = names.join(", "));
                if !missing.is_empty() {
                    said = format!("{said} {}", crate::localized_format!("Not found in it: {names}.", names = missing.join(", ")));
                }
                let parts = parts.into_iter().map(|(p, sound)| (part_name(p).to_owned(), sound)).collect();
                let ClipSound { clip, track, range, rate, .. } = r.clip;
                self.engine.offer_unmixed(UnmixedClip { clip, track, range, rate, parts });
                match self.run("clip.unmix_place", json!({"mute": r.mute})) {
                    Ok(_) => said,
                    Err(why) => why,
                }
            }
            Some(Err(why)) => crate::localization::error_text(&why),
            None => return,
        };
        self.ui.say(said.clone());
        self.unmix.said = Some(said);
    }
}

/// `ui.unmix`: `{clip?, tracks?: 4 or 6, mute?: true}` begins to unmix a clip (default: the selected one); `{cancel: true}`
/// ends that; `{}` says how it stands: `{running, stage, progress, said}`.
pub(crate) fn command(app: &mut SoundApp, p: &Value) -> Result<Value, String> {
    if p.get("cancel").and_then(Value::as_bool) == Some(true) {
        app.cancel_unmix();
    } else if ["clip", "tracks", "mute"].iter().any(|k| p.get(k).is_some()) {
        let clip = p.get("clip").and_then(Value::as_u64).map(ClipId).or_else(|| crate::dialogs::selected_audio_clip(&app.engine));
        let clip = clip.ok_or("select an audio clip")?;
        let tracks = p.get("tracks").map_or(Some(4), Value::as_u64);
        let model = tracks.and_then(Model::with_parts).ok_or("`tracks` must be 4 or 6")?;
        app.begin_unmix(clip, model, p.get("mute").and_then(Value::as_bool).unwrap_or(true))?;
    }
    let stage = app.unmix.running.as_ref().map(|r| r.stage(app.unmix.model));
    let (stage, progress) = match stage {
        Some(Stage::Downloading(p)) => (json!("downloading"), json!(p)),
        Some(Stage::Unmixing(p)) => (json!("unmixing"), json!(p)),
        None => (Value::Null, Value::Null),
    };
    Ok(json!({"running": app.unmix.running.is_some(), "stage": stage, "progress": progress, "said": app.unmix.said}))
}

pub(crate) fn show(app: &mut SoundApp, ctx: &egui::Context) {
    let mut open = app.unmix.open;
    if !open {
        return;
    }
    let shown = crate::window_style::window(text("Unmix to Tracks"))
        .id(egui::Id::unique("Unmix to Tracks"))
        .open(&mut open)
        .default_width(400.0)
        .resizable(false);
    let shown = shown.show(ctx, |ui| body(app, ui));
    crate::panels::escape_window(ctx, &shown, &mut open);
    app.unmix.open = open;
}

fn body(app: &mut SoundApp, ui: &mut egui::Ui) {
    if app.unmix.running.is_some() {
        running(app, ui);
        return;
    }
    let clip = app.unmix.clip.filter(|c| crate::dialogs::audio_clip(app.engine.session(), *c).is_some());
    let clip = clip.or_else(|| crate::dialogs::selected_audio_clip(&app.engine));
    let name = clip.and_then(|c| app.engine.session().find_clip(c)).map(|(_, c)| c.name.clone());
    match &name {
        Some(name) => ui.strong(name),
        None => ui.label(text("Select an audio clip.")),
    };
    ui.add_space(6.0);
    for model in Model::ALL {
        let names: Vec<&str> = model.parts().iter().map(|p| part_name(*p)).collect();
        let label = crate::localized_format!("{n} tracks: {names}", n = names.len(), names = names.join(", "));
        ui.radio_value(&mut app.unmix.model, model, label);
    }
    let mut mute = !app.unmix.keep_sound;
    crate::widgets::checkbox(ui, &mut mute, text("Mute the original clip"));
    app.unmix.keep_sound = !mute;
    ui.add_space(6.0);
    let model = app.unmix.model;
    let there = app.unmix.folder.as_ref().is_some_and(|f| finished(&f.join(model.file()), model.bytes()));
    if !there {
        let note = crate::localized_format!("The first time, {n} MB are downloaded. After that it works without the Internet.", n = megabytes(model));
        ui.label(egui::RichText::new(note).small());
    }
    if ui.add_enabled(clip.is_some(), egui::Button::new(text("Unmix"))).clicked()
        && let Some(clip) = clip
        && let Err(why) = app.begin_unmix(clip, model, mute)
    {
        app.unmix.said = Some(why);
    }
    if let Some(said) = &app.unmix.said {
        ui.label(said);
    }
}

fn running(app: &mut SoundApp, ui: &mut egui::Ui) {
    let (model, now) = (app.unmix.model, app.uptime);
    let Some(r) = &app.unmix.running else { return };
    ui.strong(&r.name);
    let (done, label) = match r.stage(model) {
        Stage::Downloading(p) => (p, crate::localized_format!("Downloading the separation model, this once ({n} MB)...", n = megabytes(model))),
        Stage::Unmixing(p) => (p, left(p, r.began.map_or(0.0, |b| now - b))),
    };
    ui.add(egui::ProgressBar::new(done).show_percentage());
    ui.label(label);
    ui.label(egui::RichText::new(text("You can go on working meanwhile, also with this window closed.")).small());
    if ui.button(text("Cancel")).clicked() {
        app.cancel_unmix();
    }
}

/// How long it still takes, once a few pieces are done.
fn left(done: f32, since: f64) -> String {
    if done <= 0.0 || since < 3.0 {
        return text("Unmixing...").into();
    }
    let seconds = since * f64::from((1.0 - done) / done);
    if seconds < 60.0 {
        text("Unmixing: less than a minute left").into()
    } else {
        crate::localized_format!("Unmixing: about {n} min left", n = (seconds / 60.0).ceil() as u64)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::Services;

    #[test]
    fn the_time_left_is_said_once_it_is_known() {
        let _english = crate::localization::enter(crate::localization::Language::English);
        assert_eq!(left(0.0, 100.0), "Unmixing...");
        assert_eq!(left(0.5, 30.0), "Unmixing: less than a minute left");
        assert_eq!(left(0.25, 60.0), "Unmixing: about 3 min left");
    }

    #[test]
    fn nothing_begins_without_a_clip_or_a_folder() {
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
        assert_eq!(command(&mut app, &json!({})).unwrap()["running"], false);
        assert!(command(&mut app, &json!({"tracks": 5, "clip": 1})).is_err());
        let clip = app.engine.session().tracks.iter().flat_map(|t| t.clips()).find(|c| c.is_audio()).unwrap().id;
        assert!(command(&mut app, &json!({"clip": clip.0})).unwrap_err().contains("folder"));
        assert!(app.unmix.running.is_none());
    }
}
