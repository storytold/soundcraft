//! Speech to text in the app: Setup › Speech Models… lists the speech models with their size,
//! source and licence and downloads or removes them; Clip › Transcription › Transcribe Clips hears
//! the selected clips on a thread of its own behind a progress window that can stop it.
//!
//! Both run the engine's own jobs (`transcript.download_model`, `transcript.clips`), so the app does
//! what an agent's command does, without freezing while a model downloads or a long clip is heard.

use crate::SoundApp;
use crate::theme::{Tokens, bold};
use serde_json::{Value, json};
use soundcraft_engine::cmd::transcript::{DownloadJob, TranscribeJob, download_job, model_list, transcribe_job};
use std::path::PathBuf;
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
    /// The model list being read on a thread of its own: finding which models are installed
    /// hashes their files, hundreds of MB each, which would freeze the window.
    listing: Option<Running<Option<PathBuf>>>,
    download: Option<Running<DownloadJob>>,
    transcribe: Option<Running<TranscribeJob>>,
    /// Where the keyboard focus was before the progress window or Speech Models took it, given
    /// back when they close; `Some(None)` when nothing had it.
    focus_before: Option<Option<egui::Id>>,
    /// The Speech Models window has taken the focus since it opened.
    models_focused: bool,
    /// The progress window has given Stop the focus since the transcription started. Kept apart
    /// from `focus_before`, which Speech Models may already have set.
    progress_focused: bool,
    /// How the last job ended, spoken through a live region while the status line still says it.
    said: Option<String>,
}

impl TranscriptionState {
    /// True while a transcription runs.
    pub fn transcribing(&self) -> bool {
        self.transcribe.is_some()
    }

    /// The session was replaced: stops a transcription of the old one and lets go of it, so the
    /// new session neither waits for it nor is told how it ended. The worker ends by itself at the
    /// job's next step.
    pub(crate) fn session_replaced(&mut self) {
        if let Some(r) = self.transcribe.take() {
            r.job.stop();
            // Speech Models, if it is still open, takes the focus back
            self.models_focused = false;
        }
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
            app.transcription.progress_focused = false;
            Ok(json!({"started": true, "clips": clips}))
        }
        Err(e) => {
            let message = crate::localization::error_text(&e.to_string());
            app.ui.status = message.clone();
            Err(message)
        }
    }
}

/// Collects a finished job's result. Called once per host frame. When both jobs end in the same
/// frame, the status line and the announcement say both.
pub fn step(app: &mut SoundApp) {
    let mut said = Vec::new();
    if let Some(r) = app.transcription.transcribe.as_ref().and_then(|r| finished(&r.done)) {
        app.transcription.transcribe = None;
        said.push(match r {
            Ok(v) => heard(&v),
            Err(e) => crate::localization::error_text(&e),
        });
        // Speech Models, if it is still open, takes the focus back from the closed progress window
        app.transcription.models_focused = false;
    }
    if let Some(r) = app.transcription.download.as_ref().and_then(|r| finished(&r.done)) {
        let name = app.transcription.download.as_ref().map_or("", |d| d.job.name());
        said.push(match r {
            Ok(_) => crate::localized_format!("{name} is downloaded", name = name),
            Err(e) => crate::localization::error_text(&e),
        });
        app.transcription.download = None;
        app.transcription.models = None;
        // a list still being read may have looked before the model was there
        app.transcription.listing = None;
    }
    if let Some(r) = app.transcription.listing.as_ref().and_then(|r| finished(&r.done)) {
        app.transcription.listing = None;
        app.transcription.models = Some(r);
    }
    if !said.is_empty() {
        app.ui.status = said.join(" ");
        app.transcription.said = Some(app.ui.status.clone());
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

/// Whether a button was pressed by the pointer, an accessibility action (a screen reader's click)
/// or a fresh Enter or Space. egui presses a focused
/// button on a repeated key too, so an Enter still held from the menu that started the job would
/// otherwise press it at once (Stop, and Download, Remove or Close as Speech Models opens).
fn pressed_on_purpose(ui: &egui::Ui, button: &egui::Response) -> bool {
    if !button.clicked() || button.clicked_by(egui::PointerButton::Primary) {
        return button.clicked();
    }
    ui.input(|i| {
        i.has_accesskit_action_request(button.id, egui::accesskit::Action::Click)
            || i.events.iter().any(|e| matches!(e, egui::Event::Key { key: egui::Key::Enter | egui::Key::Space, pressed: true, repeat: false, .. }))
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
        // what was heard is counted, not the model's check and load or a clip's render: say so meanwhile
        let preparing = job.preparing();
        let bar = ui.add(egui::ProgressBar::new(job.progress()).animate(preparing));
        bar.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ProgressIndicator, true, &title));
        ui.horizontal(|ui| {
            let button = ui.button(crate::localization::text("Stop"));
            if !t.progress_focused {
                take_focus(t, ctx, &button);
                t.progress_focused = true;
            }
            stop |= pressed_on_purpose(ui, &button);
            let at = if preparing { crate::localization::text("Preparing…").to_owned() } else { format!("{:.0}%", job.progress() * 100.0) };
            ui.label(egui::RichText::new(at).color(Tokens::current().text_dim));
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
    if app.transcription.models.is_none() && app.transcription.listing.is_none() {
        // what `transcript.models` reports, read off this thread
        let dir = app.engine.speech_models.clone();
        app.transcription.listing = Some(spawn("speech-model-list", dir, |dir| Ok(model_list(dir.clone()))));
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
                    None => {
                        ui.label(egui::RichText::new(crate::localization::text("Checking the downloaded models…")).color(dim));
                        return;
                    }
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
                                if pressed_on_purpose(ui, &remove) {
                                    action = Some(("transcript.remove_model", id.clone()));
                                }
                            });
                        }
                        _ => {
                            let download = ui.add_enabled(can_download && busy.is_none(), egui::Button::new(crate::localization::text("Download")));
                            if download.enabled() {
                                first.get_or_insert_with(|| download.clone());
                            }
                            if pressed_on_purpose(ui, &download) {
                                action = Some(("transcript.download_model", id.clone()));
                            }
                        }
                    }
                }
            });
            ui.separator();
            let close = ui.button(crate::localization::text("Close"));
            first.get_or_insert_with(|| close.clone());
            if pressed_on_purpose(ui, &close) {
                closed = true;
            }
        });
    let open = open && !closed;
    app.transcription.show_models = open;
    // once the list is there: the buttons above Close change its id when the list arrives, so a
    // focus given while it is read would be lost. While clips are heard the focus is Stop's.
    let ready = app.transcription.models.is_some() && app.transcription.transcribe.is_none();
    if let Some(first) = first.filter(|_| open && ready && !app.transcription.models_focused) {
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
    if app.transcription.download.is_some() || app.transcription.listing.is_some() {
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
        until_listed(&mut h);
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

    /// Steps frames until Speech Models has its list (read on a thread of its own).
    fn until_listed(h: &mut Harness<'static, SoundApp>) {
        for _ in 0..500 {
            if h.state().transcription.models.is_some() {
                return;
            }
            h.step();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("the model list did not arrive");
    }

    /// Enter still held from the menu that opened Speech Models repeats; the repeats must not press
    /// the button that took the focus (Download, Remove or Close).
    #[test]
    fn a_held_enter_does_not_press_a_speech_models_button() {
        let mut h = harness(false);
        h.run_steps(2);
        let enter = |repeat| egui::Event::Key { key: egui::Key::Enter, physical_key: None, pressed: true, repeat, modifiers: egui::Modifiers::NONE };
        h.get_by_label("Setup").click();
        h.run_steps(3);
        h.get_by_label_contains("Speech Models...").focus();
        h.run_steps(1);
        // the Enter that chooses the menu item opens the window, and stays down
        h.event(enter(false));
        h.run_steps(1);
        assert!(h.state().transcription.show_models, "Enter on the menu item opens the window");
        until_listed(&mut h);
        h.run_steps(3);
        let focused = h.ctx.memory(|m| m.focused());
        assert!(focused.is_some(), "a button of the window has the focus, so a held key could press it");
        let status = h.state().ui.status.clone();
        for _ in 0..3 {
            h.event(enter(true));
            h.run_steps(1);
        }
        let t = &h.state().transcription;
        assert!(t.show_models, "a held key closed the window");
        assert!(t.download.is_none(), "a held key started a download");
        assert_eq!(h.state().ui.status, status, "a held key ran a model command");
    }

    /// A transcription and a download that end in the same frame are both said.
    #[test]
    fn two_jobs_ending_together_are_both_said() {
        let mut h = harness(false);
        h.run_steps(2);
        let app = h.state_mut();
        // a folder that is never written: the download job is made, not run
        app.engine.speech_models = Some(std::env::temp_dir().join("soundcraft-speech-models-unused"));
        let download = download_job(&app.engine, &serde_json::json!({})).unwrap();
        let transcribe = transcribe_job(&app.engine, &serde_json::json!({})).unwrap();
        let ended = |v: Value| {
            let (tx, rx) = std::sync::mpsc::channel();
            tx.send(Ok(v)).unwrap();
            rx
        };
        app.transcription.transcribe =
            Some(Running { job: Arc::new(transcribe), done: ended(serde_json::json!({"clips": [{"words": [{"text": "hello"}]}]})) });
        app.transcription.download = Some(Running { job: Arc::new(download), done: ended(serde_json::json!({})) });
        step(app);
        let status = app.ui.status.clone();
        assert!(status.contains("Heard 1 words") && status.contains("is downloaded"), "{status}");
        assert_eq!(app.transcription.said.as_deref(), Some(status.as_str()), "the announcement says both");
    }

    /// With Speech Models already open, Stop still takes the focus when a transcription starts, and
    /// Speech Models has it again when the transcription ends.
    #[test]
    fn stop_takes_the_focus_over_speech_models_and_gives_it_back() {
        use egui_kittest::kittest::NodeT;
        let mut h = harness(true);
        h.run_steps(2);
        h.state_mut().run("window.speech_models", serde_json::json!({"value": true})).unwrap();
        until_listed(&mut h);
        h.run_steps(3);
        h.state_mut().run("ui.transcribe_clips", serde_json::json!({})).unwrap();
        h.run_steps(3);
        assert!(h.get_by_label("Stop").is_focused(), "Stop takes the focus");
        h.key_press(egui::Key::Escape);
        until_done(&mut h);
        h.run_steps(3);
        assert!(h.state().transcription.show_models, "Speech Models is still open");
        let inside = h.get_all_by_role(egui::accesskit::Role::Button).any(|b| {
            let name = b.accesskit_node().label().unwrap_or_default();
            b.is_focused() && ["Download", "Remove", "Close"].iter().any(|l| name.starts_with(l))
        });
        assert!(inside, "a button of Speech Models has the focus again");
    }

    /// Whether a button of Speech Models (the first Download or Remove, or else Close) has the focus.
    fn speech_models_has_the_focus(h: &Harness<'static, SoundApp>) -> bool {
        use egui_kittest::kittest::NodeT;
        h.get_all_by_role(egui::accesskit::Role::Button).any(|b| {
            let name = b.accesskit_node().label().unwrap_or_default();
            b.is_focused() && ["Download", "Remove", "Close"].iter().any(|l| name.starts_with(l))
        })
    }

    /// A list being read when a transcription starts arrives behind the progress window: Stop keeps
    /// the focus, and Speech Models takes it once the transcription ends.
    #[test]
    fn a_model_list_that_arrives_late_leaves_the_focus_on_stop() {
        let mut h = harness(true);
        h.run_steps(2);
        let (tx, rx) = std::sync::mpsc::channel();
        h.state_mut().transcription.listing = Some(Running { job: Arc::new(None), done: rx });
        h.state_mut().run("window.speech_models", serde_json::json!({"value": true})).unwrap();
        h.state_mut().run("ui.transcribe_clips", serde_json::json!({})).unwrap();
        h.run_steps(3);
        assert!(h.get_by_label("Stop").is_focused(), "Stop takes the focus");
        tx.send(Ok(model_list(None))).unwrap();
        until_listed(&mut h);
        h.run_steps(3);
        assert!(h.get_by_label("Stop").is_focused(), "the list took the focus from Stop");
        h.key_press(egui::Key::Escape);
        until_done(&mut h);
        h.run_steps(3);
        assert!(speech_models_has_the_focus(&h), "Speech Models has the focus after the transcription");
    }

    /// A list read before a download ended does not know the model is there: it is dropped.
    #[test]
    fn a_model_list_older_than_a_finished_download_is_dropped() {
        let mut h = harness(false);
        h.run_steps(2);
        let app = h.state_mut();
        app.engine.speech_models = Some(std::env::temp_dir().join("soundcraft-speech-models-unused"));
        let download = download_job(&app.engine, &serde_json::json!({})).unwrap();
        let (downloaded, done) = std::sync::mpsc::channel();
        app.transcription.download = Some(Running { job: Arc::new(download), done });
        let (listed, done) = std::sync::mpsc::channel();
        app.transcription.listing = Some(Running { job: Arc::new(None), done });
        downloaded.send(Ok(serde_json::json!({}))).unwrap();
        step(app);
        // the old list may also arrive after the download's end was collected
        let _ = listed.send(Ok(serde_json::json!({"models": []})));
        step(app);
        assert!(app.transcription.models.is_none(), "the old list was kept");
        assert!(app.transcription.listing.is_none(), "a new list can be read");
    }

    /// A screen reader presses a button with an accessibility action: no pointer and no key.
    #[test]
    fn an_accessibility_click_presses_stop_and_close() {
        let mut h = harness(true);
        h.run_steps(2);
        h.state_mut().run("ui.transcribe_clips", serde_json::json!({})).unwrap();
        h.run_steps(3);
        h.get_by_label("Stop").click_accesskit();
        until_done(&mut h);
        h.state_mut().run("window.speech_models", serde_json::json!({"value": true})).unwrap();
        until_listed(&mut h);
        h.run_steps(3);
        let close = h.get_all_by_role_and_label(egui::accesskit::Role::Button, "Close").last().unwrap();
        close.click_accesskit();
        h.run_steps(2);
        assert!(!h.state().transcription.show_models, "Close did nothing");
    }

    /// Until the recogniser hears a clip there is no share of it to show, so the window says it is
    /// preparing instead of standing at a percentage.
    #[test]
    fn the_progress_window_says_when_it_prepares() {
        let mut h = harness(true);
        h.run_steps(2);
        let app = h.state_mut();
        // a job that is made but not run is still preparing
        let job = transcribe_job(&app.engine, &serde_json::json!({})).unwrap();
        let (tx, done) = std::sync::mpsc::channel();
        app.transcription.transcribe = Some(Running { job: Arc::new(job), done });
        h.run_steps(2);
        assert!(h.query_by_label("Preparing…").is_some(), "nothing says the audio is being prepared");
        tx.send(Err("stopped".into())).unwrap();
        until_done(&mut h);
        h.state_mut().run("ui.transcribe_clips", serde_json::json!({})).unwrap();
        for _ in 0..500 {
            h.step();
            if h.query_by_label("Preparing…").is_none() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(h.state().transcription.transcribing(), "the stand-in is still hearing the clip");
        assert!(h.query_by_label("Preparing…").is_none(), "it still says preparing while a clip is heard");
        h.key_press(egui::Key::Escape);
        until_done(&mut h);
    }

    /// A transcription belongs to the session it was started in: replacing that session stops it,
    /// and the new session neither waits for it nor hears how it ended.
    #[test]
    fn a_replaced_session_stops_its_transcription() {
        let mut h = harness(true);
        h.run_steps(2);
        h.state_mut().run("ui.transcribe_clips", serde_json::json!({})).unwrap();
        h.run_steps(2);
        let job = Arc::downgrade(&h.state().transcription.transcribe.as_ref().unwrap().job);
        h.state_mut().document_replaced();
        assert!(!h.state().transcription.transcribing(), "the new session waits for the old one's job");
        for _ in 0..500 {
            if job.strong_count() == 0 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(job.strong_count(), 0, "the old session's job still runs");
        h.run_steps(2);
        assert!(h.query_by_label("Stop").is_none(), "the progress window is still open");
        assert!(!h.state().ui.status.contains("stopped"), "{}", h.state().ui.status);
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
