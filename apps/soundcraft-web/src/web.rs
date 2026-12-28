//! The browser shell: the eframe web runner around [`SoundApp`].

use soundcraft_engine::{Engine, io};
use soundcraft_ui_egui::dialogs::Dialog;
use soundcraft_ui_egui::localization::{self, Language};
use soundcraft_ui_egui::localized_format;
use soundcraft_ui_egui::sampler_window::SampleRead;
use soundcraft_ui_egui::{Services, SoundApp, provider_ui};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use wasm_bindgen::JsCast as _;

const CANVAS_ID: &str = "soundcraft_canvas";
const LOADING_ID: &str = "soundcraft_loading";

/// The language the browser asks for, for text shown before or outside a running app.
fn browser_language() -> Language {
    web_sys::window().and_then(|w| w.navigator().language()).and_then(|tag| Language::parse(&tag)).unwrap_or_default()
}

pub fn start() {
    eframe::WebLogger::init(log::LevelFilter::Info).ok();
    io::set_deliver(download);
    wasm_bindgen_futures::spawn_local(async {
        let _language = localization::enter(browser_language());
        if let Some(el) = web_sys::window().and_then(|w| w.document()).and_then(|d| d.get_element_by_id(LOADING_ID)) {
            el.set_text_content(Some(localization::text("Loading SoundCraft…")));
        }
        let Some(document) = web_sys::window().and_then(|w| w.document()) else {
            log::error!("no document");
            return;
        };
        let Some(canvas) = document.get_element_by_id(CANVAS_ID).and_then(|e| e.dyn_into::<web_sys::HtmlCanvasElement>().ok()) else {
            log::error!("missing <canvas id=\"{CANVAS_ID}\">");
            return;
        };
        let mut options = eframe::WebOptions::default();
        if query().contains("webgl")
            && let eframe::egui_wgpu::WgpuSetup::CreateNew(create) = &mut options.wgpu_options.wgpu_setup
        {
            create.instance_descriptor.backends = eframe::wgpu::Backends::GL;
        }
        let result = eframe::WebRunner::new()
            .start(
                canvas,
                options,
                Box::new(move |cc| {
                    if let Some(rs) = &cc.wgpu_render_state {
                        log::info!("soundcraft-web: wgpu backend {:?}", rs.adapter.get_info().backend);
                    }
                    soundcraft_ui_egui::framework::install_headless(&cc.egui_ctx);
                    let engine = if query().contains("empty") { Engine::default() } else { soundcraft_engine::demo::demo_engine() };
                    let player = soundcraft_playback::Player::new(Arc::new(engine.session().clone()));
                    let app = SoundApp::new(engine, Some(player), Services::default()).with_control(crate::api::install(cc.egui_ctx.clone()));
                    // The provider API is optional: without it the local editor still runs.
                    if let Err(e) = crate::file_providers::install(app.services.file_providers.clone(), cc.egui_ctx.clone()) {
                        log::error!("soundcraft-web: file provider API unavailable: {e:?}");
                    }
                    Ok(Box::new(WebShell { app, providers: Default::default(), inbox: Rc::default(), samples: Rc::default() }))
                }),
            )
            .await;
        if let Some(el) = document.get_element_by_id(LOADING_ID) {
            match result {
                Ok(()) => el.remove(),
                Err(e) => el.set_text_content(Some(&format!(
                    "{} {}",
                    localized_format!("SoundCraft failed to start: {}", format!("{e:?}")),
                    localization::text("A browser with WebGPU or WebGL2 is required.")
                ))),
            }
        }
    });
}

fn query() -> String {
    web_sys::window().and_then(|w| w.location().search().ok()).unwrap_or_default()
}

/// What a file read from the browser is for.
#[derive(Debug, Clone, Copy)]
enum Purpose {
    Session,
    Audio,
    Midi,
}

const SESSION_EXTS: &[&str] = &[io::BUNDLE_EXTENSION, soundcraft_model::SESSION_EXTENSION];
const MIDI_EXTS: &[&str] = &["mid", "midi", "smf"];

impl Purpose {
    /// A dropped file goes where its extension says: sessions open, MIDI and audio import.
    fn of(name: &str) -> Self {
        let ext = name.rsplit_once('.').map(|(_, x)| x.to_ascii_lowercase()).unwrap_or_default();
        if SESSION_EXTS.contains(&ext.as_str()) {
            Self::Session
        } else if MIDI_EXTS.contains(&ext.as_str()) {
            Self::Midi
        } else {
            Self::Audio
        }
    }

    /// The command whose path prompt this replaces in the browser.
    fn for_command(cmd: &str) -> Option<Self> {
        match cmd {
            "session.open" => Some(Self::Session),
            "file.import_audio" => Some(Self::Audio),
            "file.import_midi" => Some(Self::Midi),
            _ => None,
        }
    }

    fn filter(self) -> (String, Vec<&'static str>) {
        match self {
            Self::Session => (localization::text("SoundCraft Session").to_owned(), SESSION_EXTS.to_vec()),
            Self::Audio => (localization::text("Audio").to_owned(), craft_audio::DECODE_EXTENSIONS.to_vec()),
            Self::Midi => (localization::text("MIDI").to_owned(), MIDI_EXTS.to_vec()),
        }
    }
}

/// Files picked or dropped, read asynchronously (browsers can only read files that way) and
/// handled on the next frame. The browser has no paths: files travel as bytes.
type Inbox = Rc<RefCell<Vec<(u64, Purpose, String, Vec<u8>)>>>;

/// Audio dropped on an instrument track or a Sampler window, its bytes read, waiting for the
/// next frame to load into that track's sampler.
type SampleInbox = Rc<RefCell<Vec<(u64, SampleRead, Result<Vec<u8>, String>)>>>;

struct WebShell {
    providers: crate::provider_storage::Runtime,
    app: SoundApp,
    inbox: Inbox,
    samples: SampleInbox,
}

impl WebShell {
    /// File > Open Session… / Import > Audio… / MIDI… would show a text box for a path, which the
    /// browser can't read (#63, #64). Show the browser's file picker instead.
    fn take_path_prompt(&mut self, ctx: &egui::Context) {
        let purpose = match &self.app.dialogs.open {
            Some(Dialog::PathPrompt { cmd, .. }) => Purpose::for_command(cmd),
            _ => None,
        };
        let Some(purpose) = purpose else { return };
        self.app.dialogs.open = None;
        let document = provider_ui::document_id(&self.app);
        let (inbox, ctx) = (self.inbox.clone(), ctx.clone());
        let (label, exts) = {
            let _language = localization::enter(self.app.ui.language);
            purpose.filter()
        };
        wasm_bindgen_futures::spawn_local(async move {
            let Some(file) = rfd::AsyncFileDialog::new().add_filter(&label, &exts).pick_file().await else { return };
            let bytes = file.read().await;
            inbox.borrow_mut().push((document, purpose, file.file_name(), bytes));
            ctx.request_repaint();
        });
    }

    /// Read files dropped on the browser window asynchronously: audio for an instrument track or a Sampler goes to
    /// that sampler, while other drops are classified by extension and handled on a later frame.
    fn take_drops(&mut self, ctx: &egui::Context) {
        // In the browser a dropped file's `path()` is only its name: read its bytes instead.
        // Audio dropped on an instrument track or a Sampler window goes to its sampler instead.
        let document = provider_ui::document_id(&self.app);
        let dropped = self.app.take_dropped_files();
        for read in self.app.take_sample_reads() {
            let (samples, ctx) = (self.samples.clone(), ctx.clone());
            wasm_bindgen_futures::spawn_local(async move {
                let bytes = read.file.bytes_async().await;
                samples.borrow_mut().push((document, read, bytes));
                ctx.request_repaint();
            });
        }
        for f in dropped {
            let name = f.path().file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "Audio.wav".into());
            let (inbox, ctx) = (self.inbox.clone(), ctx.clone());
            wasm_bindgen_futures::spawn_local(async move {
                match f.bytes_async().await {
                    Ok(bytes) => {
                        inbox.borrow_mut().push((document, Purpose::of(&name), name, bytes));
                        ctx.request_repaint();
                    }
                    Err(e) => log::error!("couldn't read dropped file {name}: {e}"),
                }
            });
        }
    }

    /// A file picker or dropped-file read can finish after a different session opens. Such a read
    /// is dropped, and the status line says so: the file must be picked or dropped again.
    fn finish_reads(&mut self) {
        let pending = std::mem::take(&mut *self.inbox.borrow_mut());
        let mut tempo_replaced = false;
        let mut warnings = Vec::new();
        for (document, purpose, name, bytes) in pending {
            if document == provider_ui::document_id(&self.app) {
                tempo_replaced |= self.handle(purpose, name, bytes, &mut warnings);
            } else {
                self.skipped(&name);
            }
        }
        if !warnings.is_empty() {
            // A later file of the batch must not hide what an earlier one could not do: the status line has the latest
            // file's, then the earlier warnings (compared whole: the name of one file can end like another's). It is said
            // as it now reads, for screen readers.
            let mut line = self.app.ui.status.clone();
            let mut said: Vec<&str> = Vec::new();
            for w in &warnings {
                if *w != self.app.ui.status && !said.contains(&w.as_str()) {
                    said.push(w);
                    line = format!("{line} · {w}");
                }
            }
            self.app.ui.say(line);
        }
        if tempo_replaced {
            // #1702: say so when a MIDI file's tempo or meter replaced the session's, as the desktop app does.
            // The notice goes first, so a long file name can't push it off the status bar, and once per batch,
            // so a later file in the same drop can't overwrite it.
            let _language = localization::enter(self.app.ui.language);
            // It is also announced through the status line's live region, for screen readers.
            let notice = format!("{} {}", soundcraft_ui_egui::import::midi_tempo_replaced(), self.app.ui.status);
            self.app.ui.say(notice);
        }
        let samples = std::mem::take(&mut *self.samples.borrow_mut());
        for (document, read, bytes) in samples {
            if document == provider_ui::document_id(&self.app) {
                self.app.load_sample_bytes(&read, bytes);
            } else {
                self.skipped(&read.name());
            }
        }
    }

    fn skipped(&mut self, name: &str) {
        let _language = localization::enter(self.app.ui.language);
        self.app.ui.status = localized_format!("{name} was not imported because the session changed", name = name);
    }

    /// Imports one file; true when it was MIDI whose tempo or meter replaced the session's. What an audio import could
    /// not do is added to `warnings`, for the caller to say once the whole batch is in.
    fn handle(&mut self, purpose: Purpose, name: String, bytes: Vec<u8>, warnings: &mut Vec<String>) -> bool {
        let _language = localization::enter(self.app.ui.language);
        let e = &mut self.app.engine;
        let at = e.session().edit.selection.start.max(0);
        let mut tempo_replaced = false;
        let result = match purpose {
            // Asks first when the open session has changes: the bytes wait for the answer.
            Purpose::Session => {
                soundcraft_ui_egui::dialogs::open_session_bytes(&mut self.app, name, bytes);
                return false;
            }
            // Imports are edits: one undo step each, like the import commands.
            Purpose::Audio => {
                let before = e.session_arc();
                io::import_audio_bytes(e, &name, &bytes, None, None, at).map(|placed| {
                    e.push_undo(localization::text("Import Audio"), before);
                    // What the import could not do, as the desktop app says it.
                    placed["warning"].as_str().map_or_else(
                        || localized_format!("Imported {name}", name = name),
                        |why| {
                            let why = localization::error_text(why);
                            warnings.push(why.clone());
                            why
                        },
                    )
                })
            }
            Purpose::Midi => {
                let before = e.session_arc();
                io::import_midi_bytes(e, &bytes, at, true).map(|_| {
                    tempo_replaced = e.session().tempo != before.tempo;
                    e.push_undo(localization::text("Import MIDI"), before);
                    localized_format!("Imported {name}", name = name)
                })
            }
        };
        self.app.ui.status = result.unwrap_or_else(|err| err.to_string());
        tempo_replaced
    }
}

impl eframe::App for WebShell {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.take_drops(ctx);
        self.take_path_prompt(ctx);
        self.finish_reads();
        self.app.logic(ctx);
        self.providers.tick(&mut self.app, ctx);
        // A prompt opened during this frame becomes a picker on the next one.
        self.take_path_prompt(ctx);
        self.app.close_path(ctx);
    }

    /// Forward raw input to the shared app hook so scripted gestures and host-key protection behave like the desktop
    /// shell.
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        self.app.raw_input_hook(ctx, raw);
        self.app.before_input(ctx, raw);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.app.ui(ui);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use soundcraft_ui_egui::file_providers::Resource;

    #[wasm_bindgen_test::wasm_bindgen_test]
    fn late_audio_read_cannot_import_into_a_replaced_provider_session() -> Result<(), String> {
        let app = SoundApp::new(Engine::default(), None, Services::default());
        let mut shell = WebShell { app, providers: Default::default(), inbox: Rc::default(), samples: Rc::default() };
        let old_document = provider_ui::document_id(&shell.app);
        let audio = craft_audio::AudioBuffer { sample_rate: shell.app.engine.session().sample_rate.hz(), channels: vec![vec![0.0, 0.25]] };
        let options = craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(craft_audio::BitDepth::Float32);
        let wav = craft_audio::encode(&audio, &options).map_err(|error| error.to_string())?;

        let name = "Incoming.scraftz";
        let incoming = soundcraft_model::Session { name: "Incoming".into(), ..Default::default() };
        let bundle = io::session_provider_bundle(&incoming).map_err(|error| error.to_string())?;
        let host = shell.app.services.file_providers.clone();
        host.set_session("0123456789abcdef0123456789abcdef".into())?;
        let connection = host.connect("host".into(), "Test".into(), "account".into())?;
        host.set_resources(&connection, vec![Resource { id: "incoming".into(), name: name.into(), updated_at: String::new() }])?;
        let open = host.request_open("incoming")?;
        host.open(open, name.into(), bundle)?;
        let ctx = egui::Context::default();
        ctx.run_ui(Default::default(), |ui| shell.providers.tick(&mut shell.app, ui.ctx())).drop_without_applying_deltas();
        let new_document = provider_ui::document_id(&shell.app);
        assert_ne!(new_document, old_document, "the provider must replace the session before the pending read completes");
        assert_eq!(shell.app.engine.session().name, "Incoming");

        shell.inbox.borrow_mut().push((old_document, Purpose::Audio, "Late.wav".into(), wav.clone()));
        shell.finish_reads();
        assert!(shell.app.engine.session().sources.is_empty());
        assert!(!shell.app.engine.is_dirty());

        shell.inbox.borrow_mut().push((new_document, Purpose::Audio, "Current.wav".into(), wav));
        shell.finish_reads();
        assert_eq!(shell.app.engine.session().sources.len(), 1, "the same bytes must import for the active session");
        assert!(shell.app.engine.is_dirty());
        Ok(())
    }
}

/// Hand a saved or exported file to the person as a download named `name` (the engine's delivery
/// hook on the web).
pub(crate) fn download(name: &str, bytes: &[u8]) -> Result<(), String> {
    let _language = localization::enter(browser_language());
    let js = |e: wasm_bindgen::JsValue| localized_format!("Download failed: {}", format!("{e:?}"));
    let window = web_sys::window().ok_or("no window")?;
    let document = window.document().ok_or("no document")?;
    let parts = js_sys::Array::of1(&js_sys::Uint8Array::from(bytes));
    let opts = web_sys::BlobPropertyBag::new();
    let ext = name.rsplit_once('.').map(|(_, x)| x.to_ascii_lowercase());
    opts.set_type(match ext.as_deref() {
        Some("scraftz") => "application/zip",
        Some("mid" | "midi") => "audio/midi",
        Some("svg") => "image/svg+xml",
        Some("txt") => "text/plain",
        Some("json" | "scraft") => "application/json",
        Some("musicxml") => "application/vnd.recordare.musicxml+xml",
        ext => ext.and_then(craft_audio::encode_format_for).map_or("application/octet-stream", craft_audio::EncodeFormat::mime_type),
    });
    let blob = web_sys::Blob::new_with_u8_array_sequence_and_options(&parts, &opts).map_err(js)?;
    let url = web_sys::Url::create_object_url_with_blob(&blob).map_err(js)?;
    let a: web_sys::HtmlAnchorElement = document.create_element("a").map_err(js)?.dyn_into().map_err(|_| "not an anchor")?;
    a.set_href(&url);
    a.set_download(name);
    a.style().set_property("display", "none").map_err(js)?;
    document.body().ok_or("no body")?.append_child(&a).map_err(js)?;
    a.click();
    a.remove();
    // Revoke after the click was dispatched; the download keeps its own reference.
    let revoke = wasm_bindgen::closure::Closure::once_into_js(move || {
        let _ = web_sys::Url::revoke_object_url(&url);
    });
    window.set_timeout_with_callback_and_timeout_and_arguments_0(revoke.unchecked_ref(), 10_000).map_err(js)?;
    Ok(())
}
