//! Speech to text in the app: Setup › Speech Models… lists the speech models with their size,
//! source and licence and downloads or removes them; Clip › Transcription › Transcribe Clips hears
//! the selected clips on a thread of its own behind a progress window that can stop it.
//!
//! Both run the engine's own jobs (`transcript.download_model`, `transcript.clips`), so the app does
//! what an agent's command does, without freezing while a model downloads or a long clip is heard.

use crate::SoundApp;
use crate::theme::{Tokens, bold};
use serde_json::{Value, json};
use soundcraft_engine::cmd::transcript::{DownloadJob, TranscribeJob, download_job, transcribe_job};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError};

/// The engine command Transcribe Clips runs, on a thread of its own.
const TRANSCRIBE_COMMAND: &str = "transcript.clips";

/// A job running on its own thread and the channel its result comes back on.
struct Running<J> {
    job: Arc<J>,
    done: Receiver<Result<Value, String>>,
}

#[derive(Default)]
pub struct TranscriptionState {
    /// Setup › Speech Models… is open.
    pub show_models: bool,
    /// What `transcript.models` said when the window last read it.
    models: Option<Result<Value, String>>,
    download: Option<Running<DownloadJob>>,
    transcribe: Option<Running<TranscribeJob>>,
    /// Where the keyboard focus was before the progress window or Speech Models took it, given
    /// back when they close; `Some(None)` when nothing had it.
    focus_before: Option<Option<egui::Id>>,
    /// The Speech Models window has taken the focus since it opened.
    models_focused: bool,
    /// How the last job ended, spoken through a live region while the status line still says it.
    said: Option<String>,
}

impl TranscriptionState {
    /// True while a transcription runs.
    pub fn transcribing(&self) -> bool {
        self.transcribe.is_some()
    }
}

/// Runs `work` on a thread of its own and returns the job and the channel its result comes back
/// on. The browser has no threads: there it runs on this one.
/// The windows that show a running job ask for frames until it ends, so its result is collected.
fn spawn<J: Send + Sync + 'static>(name: &str, job: J, work: fn(&J) -> soundcraft_engine::Result<Value>) -> Running<J> {
    let job = Arc::new(job);
    let (tx, rx) = std::sync::mpsc::channel();
    let worker = Arc::clone(&job);
    let run = move || {
        let _ = tx.send(work(&worker).map_err(|e| e.to_string()));
    };
    #[cfg(not(target_arch = "wasm32"))]
    if let Err(e) = std::thread::Builder::new().name(name.into()).spawn(run) {
        let (tx, rx) = std::sync::mpsc::channel();
        let _ = tx.send(Err(e.to_string()));
        return Running { job, done: rx };
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = name;
        run();
    }
    Running { job, done: rx }
}

/// UI commands handled here: `window.speech_models` (opens the window) and `ui.transcribe_clips`
/// (Clip › Transcription › Transcribe Clips: `transcript.clips` for the selected clips, on a
/// thread of its own).
pub fn run(app: &mut SoundApp, id: &str, p: &Value) -> Option<Result<Value, String>> {
    match id {
        "window.speech_models" => {
            let t = &mut app.transcription;
            t.show_models = p.get("value").and_then(Value::as_bool).unwrap_or(!t.show_models);
            t.models = None;
            Some(Ok(json!({"value": t.show_models})))
        }
        "ui.transcribe_clips" => Some(start_transcribing(app, p)),
        _ => None,
    }
}

fn start_transcribing(app: &mut SoundApp, p: &Value) -> Result<Value, String> {
    if app.transcription.transcribe.is_some() {
        let message = crate::localization::text("A transcription is already running").to_owned();
        app.ui.status = message.clone();
        return Err(message);
    }
    if let Some(Err(why)) = soundcraft_engine::find_command(TRANSCRIBE_COMMAND).map(|c| (c.enabled)(&app.engine)) {
        app.ui.status = crate::localization::error_text(&why.to_string());
        return Err(app.ui.status.clone());
    }
    match transcribe_job(&app.engine, p) {
        Ok(job) => {
            let clips = job.clip_count();
            app.transcription.transcribe = Some(spawn("transcribe-clips", job, TranscribeJob::run));
            Ok(json!({"started": true, "clips": clips}))
        }
        Err(e) => {
            let message = crate::localization::error_text(&e.to_string());
            app.ui.status = message.clone();
            Err(message)
        }
    }
}

/// Collects a finished job's result. Called once per host frame.
pub fn step(app: &mut SoundApp) {
    if let Some(r) = app.transcription.transcribe.as_ref().and_then(|r| finished(&r.done)) {
        app.transcription.transcribe = None;
        app.ui.status = match r {
            Ok(v) => heard(&v),
            Err(e) => crate::localization::error_text(&e),
        };
        app.transcription.said = Some(app.ui.status.clone());
    }
    if let Some(r) = app.transcription.download.as_ref().and_then(|r| finished(&r.done)) {
        let name = app.transcription.download.as_ref().map_or("", |d| d.job.name());
        app.ui.status = match r {
            Ok(_) => crate::localized_format!("{name} is downloaded", name = name),
            Err(e) => crate::localization::error_text(&e),
        };
        app.transcription.said = Some(app.ui.status.clone());
        app.transcription.download = None;
        app.transcription.models = None;
    }
}

/// Speaks how the last job ended through a live region, so a screen reader hears it wherever the
/// focus is. The status line keeps the words on screen to be read again; once it says something
/// else, the region goes.
fn announce(app: &mut SoundApp, ctx: &egui::Context) {
    let t = &mut app.transcription;
    let Some(words) = t.said.as_ref().filter(|w| **w == app.ui.status) else {
        t.said = None;
        return;
    };
    egui::Area::new(egui::Id::unique("transcription_said")).fixed_pos(egui::Pos2::ZERO).interactable(false).show(ctx, |ui| {
        let said = ui.allocate_response(egui::Vec2::ZERO, egui::Sense::hover());
        ui.ctx().accesskit_node_builder(said.id, |node| {
            node.set_role(egui::accesskit::Role::Status);
            node.set_label(words.clone());
            node.set_live(egui::accesskit::Live::Polite);
        });
    });
}

/// Takes the keyboard focus for a window that opens, remembering where it was.
fn take_focus(t: &mut TranscriptionState, ctx: &egui::Context, to: &egui::Response) {
    if t.focus_before.is_none() {
        t.focus_before = Some(ctx.memory(|m| m.focused()));
    }
    to.request_focus();
}

/// Gives the focus back to where it was before a window took it, once nothing of this module is open.
fn give_focus_back(t: &mut TranscriptionState, ctx: &egui::Context) {
    if t.transcribe.is_some() || t.show_models {
        return;
    }
    match t.focus_before.take() {
        Some(Some(id)) => ctx.memory_mut(|m| m.request_focus(id)),
        Some(None) => ctx.memory_mut(|m| m.surrender_focus(m.focused().unwrap_or(egui::Id::NULL))),
        None => {}
    }
}

/// Whether a button was pressed by the pointer or a fresh Enter or Space. egui presses a focused
/// button on a repeated key too, so an Enter still held from the menu that started the job would
/// otherwise press it at once.
fn pressed_on_purpose(ui: &egui::Ui, button: &egui::Response) -> bool {
    if !button.clicked() || button.clicked_by(egui::PointerButton::Primary) {
        return button.clicked();
    }
    ui.input(|i| {
        i.events.iter().any(|e| matches!(e, egui::Event::Key { key: egui::Key::Enter | egui::Key::Space, pressed: true, repeat: false, .. }))
    })
}

fn finished(rx: &Receiver<Result<Value, String>>) -> Option<Result<Value, String>> {
    match rx.try_recv() {
        Ok(r) => Some(r),
        Err(TryRecvError::Empty) => None,
        Err(TryRecvError::Disconnected) => Some(Err(crate::localization::text("the job stopped without a result").into())),
    }
}

/// The status line after a transcription: how many words were heard in how many clips.
fn heard(v: &Value) -> String {
    let clips = v["clips"].as_array().map_or(0, Vec::len);
    let words: usize = v["clips"].as_array().map_or(0, |c| c.iter().map(|c| c["words"].as_array().map_or(0, Vec::len)).sum());
    crate::localized_format!(
        "Heard {words} words in {clips} clips. This version does not keep them with the session yet.",
        words = words,
        clips = clips
    )
}

pub fn show(app: &mut SoundApp, ctx: &egui::Context) {
    progress(app, ctx);
    models_window(app, ctx);
    give_focus_back(&mut app.transcription, ctx);
    announce(app, ctx);
}

/// While clips are heard: how far it got, with Stop (or Esc). Stop takes the focus, so the
/// keyboard is in the window and a screen reader says where it is.
fn progress(app: &mut SoundApp, ctx: &egui::Context) {
    let Some(r) = &app.transcription.transcribe else { return };
    let job = Arc::clone(&r.job);
    let mut stop = crate::framework::escape_pressed(ctx);
    let t = &mut app.transcription;
    egui::Modal::new(egui::Id::unique("transcribe_progress")).show(ctx, |ui| {
        ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
        ui.set_width(320.0);
        let title = crate::localized_format!("Transcribing {n} clips", n = job.clip_count());
        ui.label(egui::RichText::new(&title).font(bold(13.0)));
        let bar = ui.add(egui::ProgressBar::new(job.progress()));
        bar.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ProgressIndicator, true, &title));
        ui.horizontal(|ui| {
            let button = ui.button(crate::localization::text("Stop"));
            if t.focus_before.is_none() {
                take_focus(t, ctx, &button);
            }
            stop |= pressed_on_purpose(ui, &button);
            ui.label(egui::RichText::new(format!("{:.0}%", job.progress() * 100.0)).color(Tokens::current().text_dim));
        });
    });
    ctx.request_repaint_after(std::time::Duration::from_millis(250));
    if stop {
        // The job says it stopped; its result arrives on the next frames and closes this.
        job.stop();
    }
}

/// Setup › Speech Models…: each model with its size, source and licence, and Download or Remove.
/// Download is the consent the engine asks for: the window shows what will be fetched first.
fn models_window(app: &mut SoundApp, ctx: &egui::Context) {
    let mut open = app.transcription.show_models;
    if !open {
        app.transcription.models_focused = false;
        return;
    }
    // The progress window above it takes Escape while clips are heard.
    if app.transcription.transcribe.is_none() && !egui::Popup::is_any_open(ctx) && crate::framework::escape_pressed(ctx) {
        app.transcription.show_models = false;
        app.transcription.models_focused = false;
        return;
    }
    if app.transcription.models.is_none() {
        app.transcription.models = Some(app.engine.execute("transcript.models", &json!({})).map_err(|e| e.to_string()));
    }
    let mut action: Option<(&'static str, String)> = None;
    // The first Download or Remove button, or else Close, which takes the focus when the window opens.
    let mut first: Option<egui::Response> = None;
    let mut closed = false;
    egui::Window::new(crate::localization::text("Speech Models"))
        .id(egui::Id::unique("Speech Models"))
        .open(&mut open)
        .default_size(egui::vec2(460.0, 260.0))
        .show(ctx, |ui| {
            // The list returns early when the models cannot be read; Close stays below it.
            ui.scope(|ui| {
                let dim = Tokens::current().text_dim;
                ui.label(crate::localization::text("Transcription runs on this computer. The audio never leaves it."));
                let listed = match &app.transcription.models {
                    Some(Ok(v)) => v.clone(),
                    Some(Err(e)) => {
                        ui.label(crate::localization::error_text(e));
                        return;
                    }
                    None => return,
                };
                if listed["transcribe"] != true {
                    ui.label(crate::localization::text("This build cannot transcribe: it was built without a speech recogniser."));
                }
                let can_download = listed["download"] == true;
                let busy = app.transcription.download.as_ref().map(|d| (d.job.name(), d.job.progress()));
                for m in listed["models"].as_array().into_iter().flatten() {
                    let name = m["name"].as_str().unwrap_or_default();
                    let id = m["id"].as_str().unwrap_or_default().to_string();
                    let mb = m["size"].as_u64().unwrap_or(0) as f64 / 1_000_000.0;
                    ui.separator();
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new(name).font(bold(12.0)));
                        ui.label(egui::RichText::new(crate::localized_format!("{mb:.0} MB", mb = mb)).color(dim));
                    });
                    ui.label(
                        egui::RichText::new(crate::localized_format!(
                            "From {source} · by {author} · {licence}",
                            source = m["source"].as_str().unwrap_or_default(),
                            author = m["author"].as_str().unwrap_or_default(),
                            licence = m["licence"].as_str().or(m["license"].as_str()).unwrap_or_default()
                        ))
                        .small()
                        .color(dim),
                    );
                    match busy {
                        Some((downloading, part)) if downloading == name => {
                            ui.add(egui::ProgressBar::new(part).show_percentage());
                        }
                        _ if m["installed"] == true => {
                            ui.horizontal(|ui| {
                                ui.label(crate::localization::text("Downloaded"));
                                let remove = ui.button(crate::localization::text("Remove"));
                                first.get_or_insert_with(|| remove.clone());
                                if remove.clicked() {
                                    action = Some(("transcript.remove_model", id.clone()));
                                }
                            });
                        }
                        _ => {
                            let download = ui.add_enabled(can_download && busy.is_none(), egui::Button::new(crate::localization::text("Download")));
                            if download.enabled() {
                                first.get_or_insert_with(|| download.clone());
                            }
                            if download.clicked() {
                                action = Some(("transcript.download_model", id.clone()));
                            }
                        }
                    }
                }
            });
            ui.separator();
            let close = ui.button(crate::localization::text("Close"));
            first.get_or_insert_with(|| close.clone());
            if close.clicked() {
                closed = true;
            }
        });
    let open = open && !closed;
    app.transcription.show_models = open;
    if let Some(first) = first.filter(|_| open && !app.transcription.models_focused) {
        take_focus(&mut app.transcription, ctx, &first);
        app.transcription.models_focused = true;
    }
    match action {
        Some(("transcript.download_model", model)) => match download_job(&app.engine, &json!({"model": model})) {
            Ok(job) => app.transcription.download = Some(spawn("speech-model-download", job, DownloadJob::run)),
            Err(e) => app.ui.status = crate::localization::error_text(&e.to_string()),
        },
        Some((cmd, model)) => {
            if let Err(e) = app.engine.execute(cmd, &json!({"model": model})) {
                app.ui.status = crate::localization::error_text(&e.to_string());
            }
            app.transcription.models = None;
        }
        None => {}
    }
    if app.transcription.download.is_some() {
        ctx.request_repaint_after(std::time::Duration::from_millis(250));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Services;
    use craft_asr::transcribe::{Options, ProgressFn, SpeechError, Transcriber, Transcript, Word, seconds_tick};
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    /// Hears "hello" at the start of every clip; with `hold`, it keeps working until told to stop.
    struct StandIn {
        hold: bool,
    }

    impl Transcriber for StandIn {
        fn id(&self) -> String {
            "stand-in".into()
        }
        fn transcribe(&self, _: &[f32], _: &Options, progress: ProgressFn) -> Result<Transcript, SpeechError> {
            let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
            while self.hold && std::time::Instant::now() < until {
                if !progress(0.5, "Transcribing") {
                    return Err(SpeechError::Cancelled);
                }
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            let word = Word { text: "hello".into(), start: seconds_tick(0.1), end: seconds_tick(0.4), speaker: None, confidence: 0.9 };
            Ok(Transcript { language: "en".into(), source: String::new(), speakers: Vec::new(), words: vec![word] })
        }
    }

    /// The demo session with its clips selected and the stand-in as its recogniser.
    fn harness(hold: bool) -> Harness<'static, SoundApp> {
        let mut engine = soundcraft_engine::demo::demo_engine();
        engine.transcriber = Some(Arc::new(StandIn { hold }));
        let clips: Vec<_> = engine
            .session()
            .tracks
            .iter()
            .flat_map(|t| t.clips())
            .filter(|c| matches!(c.content, soundcraft_model::ClipContent::Audio { .. }))
            .take(2)
            .map(|c| c.id)
            .collect();
        engine.session_mut().edit.selected_clips = clips;
        let app = SoundApp::new(engine, None, Services::default());
        Harness::builder().with_context_setup(crate::framework::install_headless).with_size(egui::vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(ui.ctx());
                app.ui(ui);
            },
            app,
        )
    }

    /// Steps frames until the transcription ends (at most a few seconds).
    fn until_done(h: &mut Harness<'static, SoundApp>) {
        for _ in 0..500 {
            if !h.state().transcription.transcribing() {
                return;
            }
            h.step();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("the transcription did not end");
    }

    #[test]
    fn transcribe_clips_runs_off_the_ui_thread_and_says_what_it_heard() {
        let mut h = harness(false);
        h.run_steps(2);
        let started = h.state_mut().run("ui.transcribe_clips", serde_json::json!({})).unwrap();
        assert!(started["clips"].as_u64().is_some_and(|n| n > 0));
        until_done(&mut h);
        let status = h.state().ui.status.clone();
        assert!(status.contains("Heard") && !status.contains("Heard 0 words"), "{status}");
    }

    /// Stop takes the focus when the window opens, Escape stops the job, the focus goes back to
    /// the control that had it, and how it ended is spoken through a polite live region.
    #[test]
    fn the_progress_window_takes_the_focus_gives_it_back_and_says_how_it_ended() {
        use egui_kittest::kittest::NodeT;
        let mut h = harness(true);
        h.run_steps(2);
        h.key_press(egui::Key::Tab);
        h.run_steps(2);
        let before = h.ctx.memory(|m| m.focused());
        assert!(before.is_some(), "a control in the main window has the focus");
        h.state_mut().run("ui.transcribe_clips", serde_json::json!({})).unwrap();
        h.run_steps(3);
        assert!(h.get_by_label("Stop").is_focused(), "Stop takes the focus");
        h.key_press(egui::Key::Escape);
        until_done(&mut h);
        h.run_steps(3);
        assert_eq!(h.ctx.memory(|m| m.focused()), before, "the focus goes back where it was");
        let status = h.state().ui.status.clone();
        let said = h.get_all_by_role(egui::accesskit::Role::Status).find(|n| n.accesskit_node().label().is_some_and(|l| l == status));
        assert!(said.is_some_and(|n| n.accesskit_node().live() == egui::accesskit::Live::Polite), "how it ended is announced: {status}");
    }

    /// Speech Models takes the focus on its first button when it opens (Close, when this build
    /// cannot download), and Escape closes it and gives the focus back to the control that had it.
    #[test]
    fn speech_models_takes_the_focus_and_escape_gives_it_back() {
        use egui_kittest::kittest::NodeT;
        let mut h = harness(false);
        h.run_steps(2);
        h.key_press(egui::Key::Tab);
        h.run_steps(2);
        let before = h.ctx.memory(|m| m.focused());
        assert!(before.is_some(), "a control in the main window has the focus");
        h.state_mut().run("window.speech_models", serde_json::json!({"value": true})).unwrap();
        h.run_steps(3);
        let inside = h.get_all_by_role(egui::accesskit::Role::Button).any(|b| {
            let name = b.accesskit_node().label().unwrap_or_default();
            b.is_focused() && ["Download", "Remove", "Close"].iter().any(|l| name.starts_with(l))
        });
        assert!(inside, "a button of the window has the focus");
        h.key_press(egui::Key::Escape);
        h.run_steps(3);
        assert!(!h.state().transcription.show_models, "Escape closes the window");
        assert_eq!(h.ctx.memory(|m| m.focused()), before, "the focus goes back where it was");
    }

    #[test]
    fn stop_ends_a_running_transcription() {
        let mut h = harness(true);
        h.run_steps(2);
        h.state_mut().run("ui.transcribe_clips", serde_json::json!({})).unwrap();
        h.run_steps(2);
        assert!(h.state().transcription.transcribing(), "still hearing");
        assert!(h.state_mut().run("ui.transcribe_clips", serde_json::json!({})).is_err(), "one at a time");
        h.get_by_label("Stop").click();
        until_done(&mut h);
        let status = h.state().ui.status.clone();
        assert!(status.contains("stopped"), "{status}");
    }
}
