//! Transcribe: the words of a clip, written under it in the Transcription Lane. A neural network hears them on this computer
//! (`soundcraft-transcribe`), off the UI thread; its files are downloaded once.

use crate::SoundApp;
use crate::localization::text;
use craft_update::http::{Stop, Transfer, finished};
use serde_json::{Value, json};
use soundcraft_engine::cmd::unmix::{ClipSound, clip_sound};
use soundcraft_model::ClipId;
use soundcraft_transcribe::{Error, LANGUAGES, LONGEST, Model, Phrase, Progress, transcribe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, mpsc};

/// The languages offered by name; the command takes all of [`LANGUAGES`].
const NAMED: [(&str, &str); 14] = [
    ("fr", "French"),
    ("en", "English"),
    ("es", "Spanish"),
    ("it", "Italian"),
    ("pt", "Portuguese"),
    ("de", "German"),
    ("nl", "Dutch"),
    ("pl", "Polish"),
    ("ru", "Russian"),
    ("ar", "Arabic"),
    ("tr", "Turkish"),
    ("zh", "Chinese"),
    ("ja", "Japanese"),
    ("ko", "Korean"),
];

#[derive(Default)]
pub struct Transcriber {
    pub(crate) open: bool,
    clip: Option<ClipId>,
    model: Model,
    /// None: the network finds it out.
    language: Option<&'static str>,
    running: Option<Running>,
    pub(crate) said: Option<String>,
}

type Found = Result<soundcraft_transcribe::Transcript, String>;

struct Running {
    clip: ClipId,
    name: String,
    session: u64,
    progress: Arc<Shared>,
    answer: mpsc::Receiver<Found>,
    /// Kept while a recording holds the session.
    found: Option<Found>,
}

#[derive(Default)]
struct Shared {
    download: Stop,
    fetched: AtomicU64,
    listen: Progress,
}

/// What it is doing, 0 to 1.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Stage {
    Downloading(f32),
    Listening(f32),
}

impl Running {
    fn stage(&self, model: Model) -> Stage {
        let of = self.progress.listen.of.load(Ordering::Relaxed);
        let fetched = self.progress.fetched.load(Ordering::Relaxed);
        if of > 0 {
            Stage::Listening(self.progress.listen.done.load(Ordering::Relaxed) as f32 / of as f32)
        } else if fetched >= model.bytes() {
            Stage::Listening(0.0)
        } else {
            Stage::Downloading(fetched as f32 / model.bytes() as f32)
        }
    }
}

/// The worker: gets the network's files that aren't there yet, then listens.
fn work(folder: &Path, model: Model, language: Option<&str>, sound: &ClipSound, shared: &Shared) -> Found {
    let mut before = 0;
    for f in model.files() {
        let file = folder.join(f.name);
        if !finished(&file, f.bytes) {
            let http = craft_update::Http::new(&format!("Orion-Studio/{}", env!("CARGO_PKG_VERSION")))?;
            let mut progress = |t: Transfer| {
                if let Transfer::Bytes { done, .. } = t {
                    // The last byte is only counted once the file is checked.
                    shared.fetched.store(before + done.min(f.bytes - 1), Ordering::Relaxed);
                }
            };
            http.download(f.url, &file, f.bytes, f.sha256, &shared.download, &mut progress).map_err(|why| {
                log::warn!("{}: {why}", f.url);
                if shared.listen.stop.load(Ordering::Relaxed) {
                    Error::Stopped.to_string()
                } else {
                    "the transcription model could not be downloaded: check the Internet connection, then try again".to_owned()
                }
            })?;
        }
        before += f.bytes;
        shared.fetched.store(before, Ordering::Relaxed);
    }
    transcribe(folder, model, &sound.channels, sound.rate, language, &shared.listen).map_err(|e| {
        if let Error::Model(why) = &e {
            log::warn!("transcription: {why}");
        }
        e.to_string()
    })
}

fn language_name(code: &str) -> &str {
    NAMED.iter().find(|(c, _)| *c == code).map_or(code, |(_, name)| text(name))
}

impl SoundApp {
    /// Opens the window for `clip`, or for the selected one.
    pub(crate) fn open_transcribe(&mut self, clip: Option<ClipId>) {
        let clip = clip.or_else(|| crate::dialogs::selected_audio_clip(&self.engine));
        self.transcriber.open = true;
        if self.transcriber.running.is_none() {
            self.transcriber.said = None;
            self.transcriber.clip = clip;
            // As it was last chosen in this session.
            if let Ok(set) = self.engine.execute("setup.transcription_settings", &json!({})) {
                self.transcriber.language = set["language"].as_str().and_then(|l| LANGUAGES.iter().find(|x| **x == l).copied());
            }
        }
    }

    fn begin_transcribe(&mut self, clip: ClipId) -> Result<(), String> {
        if self.transcriber.running.is_some() {
            return Err(text("A clip is being transcribed already").into());
        }
        let folder: PathBuf =
            self.unmix.folder.clone().ok_or_else(|| text("There is no settings folder to keep the transcription model in").to_owned())?;
        let s = self.engine.session();
        if s.find_clip(clip).and_then(|(t, _)| s.track(t)).is_some_and(|t| t.channels() > 2) {
            return Err(text("Only mono and stereo sound can be transcribed").into());
        }
        let sound = clip_sound(s, clip, LONGEST).map_err(|e| {
            let why = e.to_string();
            crate::localization::error_text(why.strip_prefix("bad parameters for `ui.unmix`: ").unwrap_or(&why))
        })?;
        let name = s.find_clip(clip).map(|(_, c)| c.name.clone()).unwrap_or_default();
        let (tx, answer) = mpsc::channel();
        let progress = Arc::new(Shared::default());
        let shared = Arc::clone(&progress);
        let (model, language) = (self.transcriber.model, self.transcriber.language);
        let run = move || {
            let _ = tx.send(work(&folder, model, language, &sound, &shared));
        };
        std::thread::Builder::new().name("transcribe".into()).spawn(run).map_err(|e| e.to_string())?;
        (self.transcriber.said, self.transcriber.clip) = (None, Some(clip));
        let session = self.engine.session_serial();
        self.transcriber.running = Some(Running { clip, name, session, progress, answer, found: None });
        Ok(())
    }

    fn cancel_transcribe(&mut self) {
        // The worker stops soon and what it sends goes nowhere.
        if let Some(r) = self.transcriber.running.take() {
            r.progress.listen.stop.store(true, Ordering::Relaxed);
            // What was downloaded stays, for the next time.
            r.progress.download.pause();
            self.transcriber.said = Some(text("Cancelled").into());
        }
    }

    /// Follows the worker, once a frame.
    pub(crate) fn follow_transcribe(&mut self, ctx: &egui::Context) {
        let Some(r) = &mut self.transcriber.running else { return };
        ctx.request_repaint_after_secs(0.2);
        if r.session != self.engine.session_serial() {
            self.cancel_transcribe();
            self.transcriber.said = None;
            return;
        }
        if r.found.is_none() {
            r.found = match r.answer.try_recv() {
                Ok(found) => Some(found),
                Err(mpsc::TryRecvError::Empty) => return,
                Err(mpsc::TryRecvError::Disconnected) => Some(Err("the transcription stopped".into())),
            };
        }
        if self.engine.transport.recording || self.take_tail.is_some() {
            return;
        }
        let Some(r) = self.transcriber.running.take() else { return };
        let said = match r.found {
            Some(Ok(t)) if t.phrases.is_empty() => crate::localized_format!("No words were heard in “{name}”.", name = r.name),
            Some(Ok(t)) => match self.place_transcript(r.clip, &t.phrases) {
                Ok(()) => crate::localized_format!(
                    "“{name}”: {n} phrases, in {language}.",
                    name = r.name,
                    n = t.phrases.len(),
                    language = language_name(t.language)
                ),
                Err(why) => why,
            },
            Some(Err(why)) => crate::localization::error_text(&why),
            None => return,
        };
        self.ui.say(said.clone());
        self.transcriber.said = Some(said);
    }

    fn place_transcript(&mut self, clip: ClipId, phrases: &[Phrase]) -> Result<(), String> {
        let phrases: Vec<Value> = phrases.iter().map(|p| json!({"start": p.start, "end": p.end, "text": p.text})).collect();
        self.run("clip.transcript_place", json!({"clip": clip.0, "phrases": phrases})).map(|_| ())
    }
}

/// `ui.transcribe`: `{clip?, model?: "fast" | "accurate", language?: "auto" or a code}` begins to transcribe a clip (default: the
/// selected one); `{cancel: true}` ends that; `{}` says how it stands: `{running, stage, progress, said}`.
pub(crate) fn command(app: &mut SoundApp, p: &Value) -> Result<Value, String> {
    if p.get("cancel").and_then(Value::as_bool) == Some(true) {
        app.cancel_transcribe();
    } else if ["clip", "model", "language"].iter().any(|k| p.get(k).is_some()) {
        let clip = p.get("clip").and_then(Value::as_u64).map(ClipId).or_else(|| crate::dialogs::selected_audio_clip(&app.engine));
        let clip = clip.ok_or("select an audio clip")?;
        if let Some(l) = p.get("language").and_then(Value::as_str) {
            let known = LANGUAGES.iter().find(|x| **x == l).copied();
            app.transcriber.language = if l == "auto" { None } else { Some(known.ok_or_else(|| Error::Language.to_string())?) };
        }
        match p.get("model").and_then(Value::as_str) {
            None => {}
            Some("fast") => app.transcriber.model = Model::Fast,
            Some("accurate") => app.transcriber.model = Model::Accurate,
            Some(_) => return Err("`model` must be fast or accurate".into()),
        }
        app.begin_transcribe(clip)?;
    }
    let (stage, progress) = match app.transcriber.running.as_ref().map(|r| r.stage(app.transcriber.model)) {
        Some(Stage::Downloading(p)) => (json!("downloading"), json!(p)),
        Some(Stage::Listening(p)) => (json!("listening"), json!(p)),
        None => (Value::Null, Value::Null),
    };
    Ok(json!({"running": app.transcriber.running.is_some(), "stage": stage, "progress": progress, "said": app.transcriber.said}))
}

pub(crate) fn show(app: &mut SoundApp, ctx: &egui::Context) {
    let mut open = app.transcriber.open;
    if !open {
        return;
    }
    let window =
        crate::window_style::window(text("Transcribe")).id(egui::Id::unique("Transcribe")).open(&mut open).default_width(400.0).resizable(false);
    let shown = window.show(ctx, |ui| body(app, ui));
    crate::panels::escape_window(ctx, &shown, &mut open);
    app.transcriber.open = open;
}

fn body(app: &mut SoundApp, ui: &mut egui::Ui) {
    if app.transcriber.running.is_some() {
        running(app, ui);
        return;
    }
    let s = app.engine.session();
    let clip = app.transcriber.clip.filter(|c| crate::dialogs::audio_clip(s, *c).is_some());
    let clip = clip.or_else(|| crate::dialogs::selected_audio_clip(&app.engine));
    let found = clip.and_then(|c| s.find_clip(c)).map(|(_, c)| (c.name.clone(), soundcraft_engine::cmd::transcript::of_clip(s, c)));
    match &found {
        Some((name, _)) => ui.strong(name),
        None => ui.label(text("Select an audio clip.")),
    };
    ui.add_space(6.0);
    let all = |l: Option<&'static str>| l.map_or_else(|| text("Found automatically"), language_name);
    ui.horizontal(|ui| {
        let label = ui.label(text("Language"));
        let shown = egui::ComboBox::from_id_salt("transcribe-language").selected_text(all(app.transcriber.language)).show_ui(ui, |ui| {
            for l in std::iter::once(None).chain(NAMED.iter().map(|(c, _)| Some(*c))) {
                if ui.selectable_value(&mut app.transcriber.language, l, all(l)).clicked() {
                    let _ = app.run("setup.transcription_settings", json!({"language": l.unwrap_or("auto")}));
                }
            }
        });
        shown.response.labelled_by(label.id);
    });
    for (model, label) in [(Model::Accurate, "Accurate: fewer mistakes"), (Model::Fast, "Fast: about twice as quick")] {
        ui.radio_value(&mut app.transcriber.model, model, text(label));
    }
    ui.add_space(6.0);
    ui.label(egui::RichText::new(text("For a song, unmix it first and transcribe its vocals: many more words are right.")).small());
    let model = app.transcriber.model;
    let there = app.unmix.folder.as_ref().is_some_and(|d| model.files().iter().all(|f| finished(&d.join(f.name), f.bytes)));
    if !there {
        let n = model.bytes() / 1_000_000;
        let note = crate::localized_format!("The first time, {n} MB are downloaded. After that it works without the Internet.", n = n);
        ui.label(egui::RichText::new(note).small());
    }
    let said = found.map(|(_, said)| said).unwrap_or_default();
    ui.horizontal(|ui| {
        if ui.add_enabled(clip.is_some(), egui::Button::new(text("Transcribe"))).clicked()
            && let Some(clip) = clip
            && let Err(why) = app.begin_transcribe(clip)
        {
            app.transcriber.said = Some(why);
        }
        if said.is_empty() {
            return;
        }
        if ui.button(text("Copy the text")).clicked() {
            ui.ctx().copy_text(said.iter().map(|(_, p)| p.text.as_str()).collect::<Vec<_>>().join("\n"));
        }
        if app.services.pick_save.is_some()
            && ui.button(text("Export...")).on_hover_text(text("Subtitles (.srt), lyrics (.lrc) or text (.txt)")).clicked()
        {
            export(app, clip);
        }
    });
    if let Some(said) = &app.transcriber.said {
        ui.label(said);
    }
}

fn export(app: &mut SoundApp, clip: Option<ClipId>) {
    let (Some(clip), Some(pick)) = (clip, &app.services.pick_save) else { return };
    let name = app.engine.session().find_clip(clip).map(|(_, c)| c.name.clone()).unwrap_or_default();
    let name: String = name.chars().map(|c| if c.is_alphanumeric() || " -_".contains(c) { c } else { '_' }).collect();
    let Some(path) = pick(text("Export..."), Path::new(&format!("{name}.srt"))) else { return };
    let path = if path.extension().is_none() { path.with_extension("srt") } else { path };
    app.transcriber.said = Some(match app.run("file.export_transcript", json!({"path": path, "clips": [clip.0]})) {
        Ok(_) => crate::localized_format!("Written to {path}", path = path.display()),
        Err(why) => why,
    });
}

fn running(app: &mut SoundApp, ui: &mut egui::Ui) {
    let model = app.transcriber.model;
    let Some(r) = &app.transcriber.running else { return };
    ui.strong(&r.name);
    let (done, label) = match r.stage(model) {
        Stage::Downloading(p) => {
            (p, crate::localized_format!("Downloading the transcription model, this once ({n} MB)...", n = model.bytes() / 1_000_000))
        }
        Stage::Listening(p) => (p, text("Transcribing...").to_owned()),
    };
    ui.add(egui::ProgressBar::new(done).show_percentage());
    ui.label(label);
    ui.label(egui::RichText::new(text("You can go on working meanwhile, also with this window closed.")).small());
    if ui.button(text("Cancel")).clicked() {
        app.cancel_transcribe();
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::Services;

    #[test]
    fn nothing_begins_without_a_clip_a_language_or_a_folder() {
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
        assert_eq!(command(&mut app, &json!({})).unwrap()["running"], false);
        let clip = app.engine.session().tracks.iter().flat_map(|t| t.clips()).find(|c| c.is_audio()).unwrap().id;
        assert!(command(&mut app, &json!({"clip": clip.0, "language": "xx"})).is_err());
        assert!(command(&mut app, &json!({"clip": clip.0, "model": "huge"})).is_err());
        assert!(command(&mut app, &json!({"clip": clip.0, "language": "fr"})).unwrap_err().contains("folder"));
        assert!(app.transcriber.running.is_none());
        assert!(NAMED.iter().all(|(c, _)| LANGUAGES.contains(c)));
    }
}
