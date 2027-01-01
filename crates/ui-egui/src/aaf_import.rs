//! Session-data import UI. File parsing goes through engine commands; successful insertion is
//! a single undoable command. Nothing in this window replaces or saves the active document.
use crate::SoundApp;
use crate::controls::EditorUi as _;
use egui::{RichText, ScrollArea};
use serde_json::{Value, json};
use soundcraft_engine::aaf::{AafImport, AafRead};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};

pub struct ImportState {
    pub open: bool,
    pub path: String,
    pub media_dir: String,
    /// CompositionMob to read when the AAF holds several; empty lets the reader require one.
    composition: String,
    /// (name, MobID) choices reported by the reader for a multi-composition AAF.
    compositions: Vec<(String, String)>,
    preview: Option<Value>,
    selected: Vec<bool>,
    filter: String,
    absolute: bool,
    /// Bring in the composition's markers, when it has any.
    markers: bool,
    offset: String,
    error: Option<String>,
    busy: Option<Receiver<Result<Value, String>>>,
    /// Boxed: it holds a whole session, and this window's state is part of the app, which is built on the stack.
    importing: Option<Box<Importing>>,
    /// Import or Stop was pressed with the keyboard, and the other one takes its place.
    move_focus: bool,
    report: Option<Value>,
}

/// An import whose audio is being read, for the session that was open when it began.
struct Importing {
    params: Value,
    session: u64,
    stop: Arc<AtomicBool>,
    rx: Receiver<Result<AafRead, String>>,
    /// The audio is read, and playback or a drag has to end first.
    read: Option<AafRead>,
}

impl Drop for Importing {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl Default for ImportState {
    fn default() -> Self {
        Self {
            open: false,
            path: String::new(),
            media_dir: String::new(),
            composition: String::new(),
            compositions: Vec::new(),
            preview: None,
            selected: Vec::new(),
            filter: String::new(),
            absolute: true,
            markers: true,
            offset: "0".into(),
            error: None,
            busy: None,
            importing: None,
            move_focus: false,
            report: None,
        }
    }
}
impl ImportState {
    pub fn set_path(&mut self, path: String) {
        self.media_dir = std::path::Path::new(&path).parent().map_or(String::new(), |p| p.display().to_string());
        self.path = path;
        self.markers = true;
        self.composition.clear();
        self.compositions.clear();
        self.invalidate();
    }
    /// A typed path is a different file: forget its compositions, and follow it with the media
    /// folder unless the user pointed that folder somewhere other than the previous AAF's folder.
    fn path_edited(&mut self, previous: &str) {
        let parent = |p: &str| std::path::Path::new(p).parent().map_or(String::new(), |d| d.display().to_string());
        if self.media_dir == parent(previous) {
            self.media_dir = parent(&self.path);
        }
        self.composition.clear();
        self.compositions.clear();
        self.markers = true;
        self.invalidate();
    }
    /// Drops the current preview and any analysis still running, whose plan would belong to the
    /// previous file or folder. The worker's late result goes to a closed channel.
    fn invalidate(&mut self) {
        self.preview = None;
        self.busy = None;
        self.importing = None;
        self.error = None;
    }
    fn idle(&self) -> bool {
        self.busy.is_none() && self.importing.is_none()
    }
    pub fn inspect(&self) -> Value {
        json!({"open":self.open,"path":self.path,"media_dir":self.media_dir,"busy":self.busy.is_some(),"importing":self.importing.is_some(),"preview":self.preview,"selected":self.selected,"markers":self.markers,"error":self.error,"report":self.report})
    }
    #[cfg(not(target_arch = "wasm32"))]
    fn analyze(&mut self, ctx: &egui::Context, engine: &soundcraft_engine::Engine) {
        if self.busy.is_some() {
            return;
        }
        self.error = None;
        self.preview = None;
        let path = self.path.clone();
        let media = self.media_dir.clone();
        let mut params = json!({"path":path,"media_dir":media});
        if !self.composition.is_empty() {
            params["composition"] = json!(self.composition);
        }
        let roots = soundcraft_engine::file_access::current();
        // With the session, whose sample rate the plan goes by when something is in it.
        let mut reader = soundcraft_engine::Engine::new(engine.session().clone());
        #[cfg(any(unix, windows))]
        {
            reader.set_media_catalog(engine.media_catalog.clone());
            reader.catalog_index = engine.catalog_index.clone();
        }
        let ctx = ctx.clone();
        let (tx, rx) = mpsc::channel();
        self.busy = Some(rx);
        std::thread::spawn(move || {
            let result =
                soundcraft_engine::file_access::confine(roots.as_ref(), || reader.execute("file.preview_aaf", &params).map_err(|e| e.to_string()));
            let _ = tx.send(result);
            ctx.request_repaint();
        });
    }
    #[cfg(target_arch = "wasm32")]
    fn analyze(&mut self, _: &egui::Context, _: &soundcraft_engine::Engine) {
        self.error = Some("AAF import needs the desktop app: its media files are read from a local folder".into());
    }
}

pub fn command(app: &mut SoundApp, p: &Value) -> Result<Value, String> {
    if let Some(path) = p.get("path").and_then(Value::as_str) {
        app.aaf_import.set_path(path.to_string());
    }
    if let Some(dir) = p.get("media_dir").and_then(Value::as_str) {
        app.aaf_import.media_dir = dir.to_string();
        app.aaf_import.invalidate();
    }
    app.aaf_import.open = true;
    Ok(app.aaf_import.inspect())
}

/// Checks the import, then reads its audio off the UI thread. [`finish_import`] adds the tracks.
fn start_import(state: &mut ImportState, app: &mut SoundApp, ctx: &egui::Context) {
    let indices: Vec<_> = state.selected.iter().enumerate().filter_map(|(i, on)| on.then_some(i)).collect();
    let params = json!({"plan":state.preview.as_ref().and_then(|v|v.get("plan")),"media_dir":state.media_dir,"selected":indices,"media":"copy","mapping":if state.absolute{"absolute"}else{"relative"},"offset_samples":state.offset.parse::<i64>().ok(),"markers":state.markers});
    state.error = None;
    let import = match AafImport::new(&app.engine, &params) {
        Ok(import) => import,
        Err(e) => {
            state.error = Some(e.to_string());
            return;
        }
    };
    let (tx, rx) = mpsc::channel();
    let stop = Arc::new(AtomicBool::new(false));
    let (stopped, ctx) = (Arc::clone(&stop), ctx.clone());
    let work = move || {
        let _ = tx.send(import.run(|| stopped.load(Ordering::Relaxed)).map_err(|e| e.to_string()));
        ctx.request_repaint();
    };
    match std::thread::Builder::new().name("aaf-import".into()).spawn(work) {
        Ok(_) => state.importing = Some(Box::new(Importing { params, session: app.engine.session_serial(), stop, rx, read: None })),
        // No thread to spare: import the old way rather than not at all.
        Err(_) => add_tracks(state, app, params),
    }
}

/// Adds the tracks of an import whose audio is read.
fn finish_import(state: &mut ImportState, app: &mut SoundApp) {
    let Some(importing) = &mut state.importing else { return };
    if importing.session != app.engine.session_serial() {
        state.importing = None;
        state.error = Some(crate::localization::text("Another session was opened, so nothing was imported.").to_owned());
        return;
    }
    if importing.read.is_none() {
        match importing.rx.try_recv() {
            Ok(Ok(read)) => importing.read = Some(read),
            Err(TryRecvError::Empty) => return,
            Ok(Err(e)) => {
                state.importing = None;
                state.error = Some(e);
                return;
            }
            Err(TryRecvError::Disconnected) => {
                state.importing = None;
                state.error = Some("AAF reader stopped unexpectedly".into());
                return;
            }
        }
    }
    // A drag holds the session as it was when it began, for Undo. A command in the background and a bounce refuse other
    // commands, and a session being opened takes this one's place: let them all end first.
    let held = app.gesture.is_some() || app.work.busy() || crate::bounce::under_way(app) || app.opening.pending();
    if held || app.engine.transport.playing || app.engine.transport.recording {
        return;
    }
    let Some(read) = importing.read.take() else { return };
    let params = std::mem::take(&mut importing.params);
    state.importing = None;
    app.engine.offer_aaf(read);
    add_tracks(state, app, params);
}

fn add_tracks(state: &mut ImportState, app: &mut SoundApp, params: Value) {
    let imported = app.run("file.import_aaf", params);
    // A refused import leaves its audio with the engine.
    app.engine.drop_offered_imports();
    match imported {
        Ok(v) => {
            state.report = Some(v);
            state.open = false;
            let offline = offline(state.report.as_ref()).len();
            app.ui.say(if offline > 0 {
                crate::localized_format!("AAF imported, with {n} recording(s) offline.", n = offline)
            } else {
                crate::localization::text("AAF imported as new editable tracks. Save the session to collect copied media.").to_owned()
            });
        }
        Err(e) => state.error = Some(e),
    }
}

/// Gives up an import that is reading. Nothing was added to the session yet.
fn stop_import(state: &mut ImportState, app: &mut SoundApp) {
    if state.importing.take().is_some() {
        app.ui.say(crate::localization::text("AAF import stopped. Nothing was added.").to_owned());
    }
}

pub fn show(app: &mut SoundApp, ctx: &egui::Context) {
    let mut state = std::mem::take(&mut app.aaf_import);
    if let Some(rx) = &state.busy {
        let result = rx.try_recv();
        match result {
            Ok(Ok(preview)) => {
                state.selected = importable(&preview);
                state.preview = Some(preview);
                state.busy = None;
            }
            Ok(Err(e)) => {
                let choices = composition_choices(&e);
                if !choices.is_empty() {
                    state.compositions = choices;
                }
                state.error = Some(e);
                state.busy = None;
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                state.error = Some("AAF reader stopped unexpectedly".into());
                state.busy = None;
            }
            Err(mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(std::time::Duration::from_millis(50));
            }
        }
    }
    if state.open {
        let mut open = true;
        let window = egui::Window::new(crate::localization::text("Import Session Data — AAF"))
            .id(egui::Id::unique("import_aaf"))
            .default_size([1080.0, 690.0])
            .min_size([850.0, 560.0]);
        crate::os_dialog::tool(
            ctx,
            window,
            &mut open,
            "Import Session Data — AAF",
            crate::os_dialog::Size::Free(egui::vec2(1080., 690.), egui::vec2(850., 560.)),
            |ui| {
                ui.horizontal(|ui| {
                    let label = ui.caption(crate::localization::text("AAF file"));
                    let before = state.path.clone();
                    let edited = ui
                        .add_enabled_control(
                            state.idle(),
                            crate::controls::Input::new(&mut state.path).desired_width((ui.available_width() - 200.0).max(200.0)),
                        )
                        .labelled_by(label.id)
                        .changed();
                    if edited {
                        state.path_edited(&before);
                    }
                    if ui.add_enabled_control(state.idle(), crate::controls::Action::new(crate::localization::text("Browse…"))).clicked()
                        && let Some(path) = app.services.pick_open.as_ref().and_then(|pick| pick("file.import_aaf", &["aaf", "omf"]))
                    {
                        match crate::dialogs::unicode(&path) {
                            Ok(p) => state.set_path(p.to_string()),
                            Err(e) => state.error = Some(e.to_string()),
                        }
                    }
                    if ui
                        .add_enabled_control(
                            state.idle() && !state.path.is_empty() && !state.media_dir.is_empty(),
                            crate::controls::Action::new(crate::localization::text("Analyze AAF")),
                        )
                        .clicked()
                    {
                        state.analyze(ctx, &app.engine);
                    }
                });
                if state.busy.is_some() {
                    ui.horizontal(|ui| {
                        ui.busy();
                        ui.caption(crate::localization::text("Reading source properties and locating media…"));
                    });
                }
                if !state.compositions.is_empty() {
                    ui.horizontal(|ui| {
                        let label = ui.caption(crate::localization::text("Composition"));
                        let current = state
                            .compositions
                            .iter()
                            .find(|(_, id)| *id == state.composition)
                            .map_or(crate::localization::text("Choose one…").to_string(), |(n, _)| n.clone());
                        // Locked while analyzing, so a finished analysis always matches the selection.
                        crate::controls::enabled_ui(ui, state.idle(), |ui| {
                            crate::controls::Picker::new("aaf_composition")
                                .selected_text(current)
                                .show_ui(ui, |ui| {
                                    for (name, id) in &state.compositions {
                                        if ui.choice(state.composition == *id, format!("{name}  ({id})")).clicked() {
                                            state.composition = id.clone();
                                            state.preview = None;
                                        }
                                    }
                                })
                                .response
                                .labelled_by(label.id);
                        });
                    });
                }
                if let Some(error) = &state.error {
                    ui.add(crate::controls::report_text(
                        egui::RichText::new(crate::localization::error_text(error)).color(ui.visuals().error_fg_color),
                    ));
                }
                ui.rule();
                let preview = state.preview.clone();
                let embedded = preview.as_ref().is_some_and(|p| p["plan"].get("embedded_aaf").is_some());
                let linked = preview.as_ref().and_then(|p| p["linked"].as_u64()).unwrap_or(0);
                // A song with audio inside the AAF may have the rest of it in files, which can need another folder.
                let has_files = !embedded || preview.as_ref().is_some_and(|p| p["separate_files"] == true);
                // The import that is running was started with what is chosen here; the compatibility report stays readable.
                ui.horizontal_top(|ui| {
                crate::controls::enabled_ui(ui, state.importing.is_none(), |ui| {
                ui.vertical(|ui| {
                    ui.set_width(300.0);
                    ui.group(|ui| {
                        ui.caption(RichText::new(crate::localization::text("Source Properties")).strong());
                        if let Some(p)=&preview {
                            ui.add(crate::controls::report_text(crate::localized_format!("Name: {}",p["name"].as_str().unwrap_or(""))));
                            ui.add(crate::controls::report_text(crate::localization::text(if embedded&&p["format"]=="omf" {"OMF with embedded audio"} else if embedded {"AAF with embedded audio"} else if linked>0 {"Type: AAF • external MXF recordings"} else {"Type: AAF • external PCM WAV"})));
                            ui.add(crate::controls::report_text(crate::localized_format!("Start: {}",p["start_timecode"].as_str().unwrap_or(""))));
                            ui.add(crate::controls::report_text(crate::localized_format!("Frame rate: {} fps",p["frame_rate"].as_str().unwrap_or(""))));
                            ui.add(crate::controls::report_text(crate::localized_format!("Sample rate: {} Hz",p["sample_rate"])));
                            ui.add(crate::controls::report_text(crate::localized_format!("Source files: {}",p["sources"])));
                        } else { ui.caption(crate::localization::text("Choose an AAF and analyze it to preview the montage.")); }
                    });
                    ui.add_space(8.0);
                    ui.group(|ui| {
                        ui.caption(RichText::new(crate::localization::text("Media Options")).strong());
                        if has_files {
                        let label=ui.caption(if linked>0 {crate::localization::text("Locate source files in:")} else {crate::localization::text("Locate source WAV files in:")});
                        if ui.add_enabled_control(state.idle(),crate::controls::Input::new(&mut state.media_dir).desired_width(275.0)).labelled_by(label.id).changed(){state.preview=None;}
                        if ui.add_enabled_control(state.idle(),crate::controls::Action::new(crate::localization::text("Choose media folder…"))).clicked()
                            && let Some(dir)=app.services.pick_folder.as_ref().and_then(|pick|pick(std::path::Path::new(&state.media_dir))){
                            match crate::dialogs::unicode(&dir) { Ok(d)=>{state.media_dir=d.to_string();state.invalidate();} Err(e)=>state.error=Some(e.to_string()) }
                        }
                        }
                        ui.caption(crate::localization::text("Copy full sources when saving"));
                        ui.caption(RichText::new(crate::localization::text("Save the session before moving or removing original files.")).small());
                        if linked>0 { ui.caption(RichText::new(crate::localization::text("MXF recordings are not copied. They play from where they are, and are found in the Media Folders by their file package.")).small()); }
                        ui.caption(RichText::new(crate::localization::text("Clips retain all available audio before and after each edit.")).small());
                    });
                    ui.add_space(8.0);
                    ui.group(|ui| {
                        ui.caption(RichText::new(crate::localization::text("Timecode Mapping")).strong());
                        crate::controls::options(ui,"Timecode Mapping",&mut state.absolute,[(true,crate::localization::text("Maintain absolute timecode")),(false,crate::localization::text("Relative to session start"))]);
                        ui.horizontal(|ui|{let label=ui.caption(crate::localization::text("Offset (samples)"));ui.add(crate::controls::Input::new(&mut state.offset).desired_width(110.0)).labelled_by(label.id);});
                        ui.add(crate::controls::report_text(RichText::new(crate::localized_format!("Destination: {} Hz • {} fps",app.engine.session().sample_rate.hz(),app.engine.session().frame_rate.label())).small()));
                        ui.caption(RichText::new(crate::localization::text("An empty destination adopts the source rate and timecode. Files at another rate are converted.")).small());
                    });
                    ui.add_space(8.0);
                    ui.caption(RichText::new(crate::localization::text("Initial import scope")).strong());
                    if embedded { ui.caption(RichText::new(crate::localization::text("Clip gain, gain lines, fades and markers are transferred. See the import warnings for effects and approximations.")).small()); } else { ui.caption(RichText::new(crate::localization::text("New tracks and editable clips. The compatibility and media report says which clip levels are transferred. Automation other than level envelopes on edits, parametric fades, video, plugins and routing are not. Existing playlists are not replaced.")).small()); }
                });
                });
                ui.add_space(12.0);
                ui.vertical(|ui| {
                    ui.set_min_width(450.0);
                    crate::controls::enabled_ui(ui, state.importing.is_none(), |ui| {
                    ui.horizontal(|ui|{
                        let label=ui.caption(crate::localization::text("Tracks"));ui.add(crate::controls::Input::new(&mut state.filter)).labelled_by(label.id);
                        if ui.action(crate::localization::text("All")).clicked() && let Some(p)=&state.preview {state.selected=importable(p);}
                        if ui.action(crate::localization::text("Clear")).clicked(){state.selected.fill(false);}
                    });
                    ui.rule();
                    ScrollArea::vertical().id_salt("aaf_tracks").max_height(400.0).show(ui,|ui| {
                        egui::Grid::new("aaf_track_table").striped(true).min_col_width(120.0).show(ui,|ui|{
                            ui.caption(egui::RichText::new(crate::localization::text("Import / Source")).strong());ui.caption(egui::RichText::new(crate::localization::text("Clips")).strong());ui.caption(egui::RichText::new(crate::localization::text("Destination")).strong());ui.end_row();
                            if let Some(tracks)=preview.as_ref().and_then(|p|p["tracks"].as_array()) {
                                for (i,t) in tracks.iter().enumerate() {
                                    let name=t["name"].as_str().unwrap_or("");
                                    if !name.to_lowercase().contains(&state.filter.to_lowercase()){continue;}
                                    let label=format!("{} ({})",name,match t["channels"].as_u64(){Some(1)=>crate::localization::text("Mono"),Some(2)=>crate::localization::text("Stereo"),Some(_)=>crate::localization::text("Multichannel"),None=>crate::localization::text("Unspecified")});
                                    // A track the import would refuse is listed but cannot be selected.
                                    let ok=t["importable"].as_bool().unwrap_or(true);
                                    if let Some(on)=state.selected.get_mut(i){ *on&=ok; crate::widgets::checkbox_enabled(ui,ok,on,&label); }else{ui.caption(label);}
                                    ui.caption(t["clips"].to_string());
                                    if ok {ui.caption(crate::localization::text("New Track"));} else {
                                        let reason=crate::localization::error_text(t["problem"].as_str().unwrap_or(""));
                                        ui.add(crate::controls::report_text(egui::RichText::new(crate::localized_format!("Cannot import: {}",reason)).color(ui.visuals().warn_fg_color)));
                                    }
                                    ui.end_row();
                                }
                            }
                        });
                    });
                    });
                    ui.rule();
                    let warnings=preview.as_ref().and_then(|p|p["warnings"].as_array());
                    egui::CollapsingHeader::new(crate::localized_format!("Compatibility and media report ({} notices)",warnings.map_or(0,Vec::len))).id_salt("aaf_compatibility_report").show(ui,|ui|{
                        ScrollArea::vertical().id_salt("aaf_warnings").max_height(130.0).show(ui,|ui|{
                            if let Some(warnings)=warnings {for w in warnings{ui.add(crate::controls::report_text(RichText::new(w.as_str().unwrap_or("")).small()));}}
                        });
                    });
                    crate::controls::enabled_ui(ui, state.importing.is_none(), |ui| {
                    ui.caption(crate::localized_format!("{} tracks selected",state.selected.iter().filter(|x|**x).count()));
                    if let Some(n)=preview.as_ref().and_then(|p|p["markers"].as_u64()).filter(|n|*n>0) {
                        crate::widgets::checkbox(ui, &mut state.markers,&crate::localized_format!("Import markers ({n})",n=n));
                    }
                    });
                });
            });
                ui.rule();
                ui.horizontal(|ui| {
                    if ui.action(crate::localization::text("Cancel")).clicked() {
                        stop_import(&mut state, app);
                        state.open = false;
                    }
                    let stopped = !app.engine.transport.playing && !app.engine.transport.recording;
                    let ready = state.preview.is_some()
                        && state.idle()
                        && state.selected.iter().any(|x| *x)
                        && state.offset.parse::<i64>().is_ok()
                        && stopped;
                    let import = ui.add_enabled_control(ready, crate::controls::Action::new(crate::localization::text("Import")));
                    if import.clicked() {
                        state.move_focus = import.has_focus();
                        start_import(&mut state, app, ctx);
                    } else if ready && std::mem::take(&mut state.move_focus) {
                        import.request_focus();
                    }
                    if state.importing.is_some() {
                        ui.busy();
                        let note = ui.caption(crate::localization::text("Preparing media and new tracks…"));
                        ui.ctx().accesskit_node_builder(note.id, |node| node.set_live(egui::accesskit::Live::Polite));
                        let stop = ui.action(crate::localization::text("Stop"));
                        if stop.clicked() {
                            state.move_focus = stop.has_focus();
                            stop_import(&mut state, app);
                        } else if std::mem::take(&mut state.move_focus) {
                            stop.request_focus();
                        }
                    }
                    // Last, so it comes and goes without taking the focus from Stop.
                    if !stopped {
                        ui.caption(crate::localization::text("Stop transport before importing."));
                    }
                });
            },
        );
        if !open {
            stop_import(&mut state, app);
            state.open = false;
        }
    }
    // After the window, so Stop or Cancel pressed in the frame the audio is read in still counts.
    if state.importing.is_some() {
        finish_import(&mut state, app);
        ctx.request_repaint_after(std::time::Duration::from_millis(if state.importing.is_some() { 50 } else { 0 }));
    }
    if let Some(report) = &state.report {
        let mut open = true;
        let window =
            egui::Window::new(crate::localization::text("AAF Import Report")).id(egui::Id::unique("aaf_import_report")).default_size([640.0, 400.0]);
        crate::os_dialog::tool(
            ctx,
            window,
            &mut open,
            "AAF Import Report",
            crate::os_dialog::Size::Free(egui::Vec2::from([640.0, 400.0]), egui::Vec2::ZERO),
            |ui| {
                ui.caption(egui::RichText::new(crate::localization::text("Session data imported")).heading());
                ui.add(crate::controls::report_text(crate::localized_format!(
                    "{tracks} new tracks • {sources} audio sources",
                    tracks = report["tracks"].as_array().map_or(0, Vec::len),
                    sources = report["sources"].as_u64().unwrap_or(0)
                )));
                if let Some(n) = report["markers"].as_u64().filter(|n| *n > 0) {
                    ui.add(crate::controls::report_text(crate::localized_format!("Markers: {n}", n = n)));
                }
                ui.caption(crate::localization::text("Clips remain editable. Use Save Session to collect copied media."));
                if ui.action(crate::localization::text("Go to first imported clip")).clicked()
                    && let Some(at) = report["first_clip_sample"].as_i64()
                {
                    let _ = app.run("transport.locate", json!({"at":at}));
                }
                if ui.action(crate::localization::text("Copy complete report")).clicked() {
                    ctx.copy_text(serde_json::to_string_pretty(report).unwrap_or_default());
                }
                ScrollArea::vertical().max_height(300.0).show(ui, |ui| {
                    for why in offline(Some(report)) {
                        ui.add(crate::controls::report_text(egui::RichText::new(why).color(ui.visuals().warn_fg_color)));
                    }
                    if let Some(warnings) = report["warnings"].as_array() {
                        for w in warnings {
                            ui.add(crate::controls::report_text(w.as_str().unwrap_or("")));
                        }
                    }
                });
            },
        );
        if !open {
            state.report = None;
        }
    }
    app.aaf_import = state;
}

/// The recordings an import didn't find, each with why.
fn offline(report: Option<&Value>) -> Vec<&str> {
    report.and_then(|r| r["offline"].as_array()).map_or_else(Vec::new, |o| o.iter().filter_map(Value::as_str).collect())
}

/// Which of the preview's tracks can be imported: each one the preview does not flag. These are the
/// tracks selected after analysis and by "All".
fn importable(preview: &Value) -> Vec<bool> {
    preview["tracks"].as_array().map_or_else(Vec::new, |tracks| tracks.iter().map(|t| t["importable"].as_bool().unwrap_or(true)).collect())
}

/// (name, MobID) pairs from the reader's "Choose exactly one composition" error, so the window
/// can offer a choice instead of asking for an ID it gives no way to enter.
fn composition_choices(error: &str) -> Vec<(String, String)> {
    let Some(list) = error.split_once("Choose exactly one composition by MobID: ").map(|(_, l)| l) else { return Vec::new() };
    list.split("(\"")
        .filter_map(|entry| {
            let (name, rest) = entry.split_once("\", \"")?;
            let id = rest.split('"').next()?;
            // An AAF names its compositions by MobID; an OMF's are numbered by the engine (`omf-composition-1`).
            let omf = id.strip_prefix("omf-composition-").is_some_and(|n| !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit()));
            (id.starts_with("urn:smpte:umid:") || (id.len() == 64 && id.bytes().all(|c| c.is_ascii_hexdigit())) || omf)
                .then(|| (name.to_string(), id.to_string()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn several_compositions_become_choices() {
        let e = r#"io: interchange: Choose exactly one composition by MobID: [("Reel 1", "urn:smpte:umid:060a2b34.01"), ("Alt cut", "urn:smpte:umid:060a2b34.02")]"#;
        assert_eq!(
            composition_choices(e),
            [("Reel 1".to_string(), "urn:smpte:umid:060a2b34.01".to_string()), ("Alt cut".to_string(), "urn:smpte:umid:060a2b34.02".to_string())]
        );
        assert!(composition_choices("Missing media: x.wav").is_empty());
        // The ids the engine gives an OMF's compositions are offered too.
        let omf = r#"io: interchange: Choose exactly one composition by MobID: [("Reel 1", "omf-composition-1"), ("Reel 2", "omf-composition-2"), ("Odd", "omf-composition-x")]"#;
        let ids: Vec<String> = composition_choices(omf).into_iter().map(|(_, id)| id).collect();
        assert_eq!(ids, ["omf-composition-1", "omf-composition-2"]);
    }
    #[test]
    fn a_new_file_discards_the_analysis_still_running_for_the_previous_one() {
        let mut state = ImportState::default();
        let (tx, rx) = mpsc::channel();
        state.set_path("/a/first.aaf".into());
        state.busy = Some(rx);
        state.set_path("/b/second.aaf".into());
        assert!(state.busy.is_none());
        assert!(tx.send(Ok(json!({"plan": {}}))).is_err());
        assert!(state.preview.is_none());
        assert_eq!(state.media_dir, "/b");
    }
    #[test]
    fn a_typed_path_moves_the_derived_media_folder_but_keeps_a_chosen_one() {
        let mut state = ImportState::default();
        state.set_path("/a/first.aaf".into());
        state.composition = "urn:smpte:umid:01".into();
        state.path = "/b/second.aaf".into();
        state.path_edited("/a/first.aaf");
        assert_eq!(state.media_dir, "/b");
        assert!(state.composition.is_empty());
        state.media_dir = "/media/elsewhere".into();
        state.path = "/c/third.aaf".into();
        state.path_edited("/b/second.aaf");
        assert_eq!(state.media_dir, "/media/elsewhere");
    }
    /// The list of compositions shows only for a file with several, and has its name as the window's other inputs do.
    #[test]
    fn every_input_of_the_window_has_a_name_with_several_compositions_too() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.aaf_import.open = true;
        app.aaf_import.compositions = ["Reel 1", "Alt cut"].map(|name| (name.to_string(), format!("urn:smpte:umid:{name}"))).to_vec();
        let mut h = egui_kittest::Harness::builder()
            .with_context_setup(crate::framework::install_headless)
            .with_size(egui::vec2(1400.0, 900.0))
            .build_ui_state(|ui, app: &mut SoundApp| show(app, ui.ctx()), app);
        h.run_steps(2);
        assert!(h.unnamed_widgets().is_empty(), "{}", h.unnamed_widgets().join("\n"));
    }
    /// A track the preview flags is listed but not selected after analysis, and a selection that
    /// names it anyway is dropped when the list is drawn, so Import never sends it.
    #[test]
    fn a_track_the_preview_cannot_import_is_listed_but_not_selected() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        let ctx = egui::Context::default();
        crate::framework::install_headless(&ctx);
        let frame = |app: &mut SoundApp| {
            let raw =
                egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0))), ..Default::default() };
            ctx.run_ui(raw, |ui| show(app, ui.ctx())).textures_delta.clear();
        };
        let (tx, rx) = mpsc::channel();
        app.aaf_import.open = true;
        app.aaf_import.busy = Some(rx);
        let track = |name: &str, importable: bool| json!({"name": name, "channels": 1, "clips": 1, "importable": importable, "problem": "nested sequence needs multiple edits or gaps"});
        tx.send(Ok(json!({"plan": {"embedded_aaf": {}}, "tracks": [track("A1", true), track("A2", false), track("A3", true)]}))).unwrap();
        frame(&mut app);
        assert_eq!(app.aaf_import.selected, [true, false, true]);
        app.aaf_import.selected = vec![true; 3];
        frame(&mut app);
        assert_eq!(app.aaf_import.selected, [true, false, true]);
    }
    /// The window offers the markers only when the AAF has some, and imports them unless told not to.
    #[test]
    fn markers_are_offered_when_the_aaf_has_some() {
        use egui_kittest::kittest::Queryable;
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.aaf_import.open = true;
        app.aaf_import.preview = Some(json!({"plan": {"embedded_aaf": {}}, "markers": 0}));
        let mut h = egui_kittest::Harness::builder()
            .with_context_setup(crate::framework::install_headless)
            .with_size([1400.0, 900.0])
            // The window's text fields have no names yet (#2980).
            .with_accessibility_check(false)
            .build_ui_state(|ui, app: &mut SoundApp| show(app, ui.ctx()), app);
        h.run_steps(3);
        assert!(h.query_by_label("Import markers (0)").is_none());
        h.state_mut().aaf_import.preview = Some(json!({"plan": {"embedded_aaf": {}}, "markers": 2}));
        h.run_steps(3);
        assert!(h.state().aaf_import.markers, "on unless told not to");
        h.get_by_label("Import markers (2)").click();
        h.run_steps(3);
        assert!(!h.state().aaf_import.markers);
    }
    /// The folder of the separate files can be chosen for a song that has some, whatever else is inside its AAF.
    #[test]
    fn the_media_folder_can_be_chosen_when_the_song_has_separate_files() {
        use egui_kittest::kittest::Queryable;
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.aaf_import.open = true;
        let mut h = egui_kittest::Harness::builder()
            .with_context_setup(crate::framework::install_headless)
            .with_size([1400.0, 900.0])
            // The window's text fields have no names yet (#2980).
            .with_accessibility_check(false)
            .build_ui_state(|ui, app: &mut SoundApp| show(app, ui.ctx()), app);
        let mut offered = |separate_files: bool| {
            let track = json!({"name": "Vocal", "channels": 1, "clips": 1, "importable": false, "problem": "cut short"});
            h.state_mut().aaf_import.selected = vec![true];
            h.state_mut().aaf_import.preview = Some(json!({"plan": {"embedded_aaf": {}}, "separate_files": separate_files, "tracks": [track]}));
            h.run_steps(3);
            h.query_by_label("Choose media folder…").is_some()
        };
        assert!(!offered(false), "all of it is inside");
        assert!(offered(true), "also when no track can come in");
    }
    /// Import leaves the window working while the audio is read. Stop gives it up; otherwise the tracks come
    /// in once playback has stopped, or not at all when another session was opened meanwhile.
    #[test]
    fn an_import_reads_in_the_background_and_can_be_stopped() {
        use egui_kittest::kittest::Queryable;
        let dir = tempfile::tempdir().unwrap();
        let wav = dir.path().join("Take.wav");
        let audio = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 48_000]] };
        let options = craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav);
        std::fs::write(&wav, craft_audio::encode(&audio, &options).unwrap()).unwrap();
        let plan = json!({"schema_version":1,"name":"Song","sample_rate":48000,"timecode_start":[0,1],"frame_rate":{"rate":[25,1],"drop":false},"warnings":[],
            "sources":[{"key":"take","name":"Take","path":std::fs::canonicalize(&wav).unwrap(),"channels":1,"frames":48000,"sample_rate":48000}],
            "tracks":[{"name":"Vocal","channels":1,"clips":[{"name":"Take","source":"take","start":[0,1],"end":[1,1],"offset":[0,1]}]}]});
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.aaf_import.open = true;
        app.aaf_import.media_dir = dir.path().display().to_string();
        app.aaf_import.preview = Some(json!({"plan": plan, "tracks": [{"name": "Vocal", "channels": 1, "clips": 1}]}));
        app.aaf_import.selected = vec![true];
        let mut h = egui_kittest::Harness::builder()
            .with_context_setup(crate::framework::install_headless)
            .with_size(egui::vec2(1400.0, 900.0))
            .build_ui_state(|ui, app: &mut SoundApp| show(app, ui.ctx()), app);
        let settle = |h: &mut egui_kittest::Harness<SoundApp>, until: &dyn Fn(&SoundApp) -> bool| {
            let begun = std::time::Instant::now();
            while !until(h.state()) {
                assert!(begun.elapsed().as_secs() < 60, "never got there");
                std::thread::sleep(std::time::Duration::from_millis(5));
                h.step();
            }
        };
        let drag = || Some(crate::Gesture::SendFader { track: soundcraft_model::TrackId(1), slot: 0 });
        h.run_steps(2);
        // Held back by a drag, or playback, the import stays where Stop can be pressed.
        h.state_mut().gesture = drag();
        h.get_by_label("Import").focus();
        h.step();
        h.key_press(egui::Key::Enter);
        h.step();
        settle(&mut h, &|app| app.aaf_import.importing.as_ref().is_some_and(|i| i.read.is_some()));
        h.state_mut().gesture = None;
        h.state_mut().engine.transport.playing = true;
        h.run_steps(2);
        assert!(h.unnamed_widgets().is_empty(), "{}", h.unnamed_widgets().join("\n"));
        assert!(h.get_by_label("Stop").is_focused(), "the keyboard follows the button");
        assert!(h.state().engine.session().tracks.is_empty());
        // Pressed in the very frame in which the tracks could come in.
        h.state_mut().engine.transport.playing = false;
        h.key_press(egui::Key::Enter);
        h.run_steps(2);
        assert!(h.state().aaf_import.importing.is_none() && h.state().aaf_import.open);
        assert!(h.state().ui.status.contains("stopped"), "{}", h.state().ui.status);
        h.run_steps(2);
        assert!(h.state().engine.session().tracks.is_empty() && h.get_by_label("Import").is_focused());

        // Another session was opened while it read.
        h.state_mut().gesture = drag();
        h.state_mut().aaf_import.markers = false;
        h.get_by_label("Import").click();
        h.step();
        assert_eq!(h.state().aaf_import.importing.as_ref().unwrap().params["markers"], json!(false), "left out when not wanted");
        h.state_mut().engine = soundcraft_engine::Engine::default();
        h.state_mut().gesture = None;
        settle(&mut h, &|app| app.aaf_import.importing.is_none());
        assert!(h.state().engine.session().tracks.is_empty() && h.state().aaf_import.error.is_some());

        h.step();
        h.get_by_label("Import").click();
        h.step();
        settle(&mut h, &|app| !app.aaf_import.open);
        assert_eq!(h.state().engine.session().tracks[0].name, "Vocal");
        assert!(h.state().aaf_import.report.is_some());
    }
    /// A command that works in the background keeps the session as it is, and refuses others: an import whose audio is
    /// read meanwhile waits for it, and then comes in.
    #[test]
    fn an_import_waits_for_a_command_in_the_background() {
        let dir = tempfile::tempdir().unwrap();
        let wav = dir.path().join("Take.wav");
        let audio = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 48_000]] };
        std::fs::write(&wav, craft_audio::encode(&audio, &craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav)).unwrap()).unwrap();
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.run("file.import_audio", json!({"path": wav})).unwrap();
        app.run("edit.select_all", json!({})).unwrap();
        let undo = app.engine.undo_history().len();
        let plan = json!({"schema_version":1,"name":"Song","sample_rate":48000,"timecode_start":[0,1],"frame_rate":{"rate":[25,1],"drop":false},"warnings":[],
            "sources":[{"key":"take","name":"Take","path":std::fs::canonicalize(&wav).unwrap(),"channels":1,"frames":48000,"sample_rate":48000}],
            "tracks":[{"name":"Vocal","channels":1,"clips":[{"name":"Take","source":"take","start":[0,1],"end":[1,1],"offset":[0,1]}]}]});
        let params = json!({"plan": plan, "media_dir": dir.path(), "selected": [0]});
        let read = AafImport::new(&app.engine, &params).unwrap().run(|| false).unwrap();
        let (_tx, rx) = mpsc::channel();
        let importing = Importing { params, session: app.engine.session_serial(), stop: Arc::default(), rx, read: Some(read) };
        let mut state = ImportState { open: true, importing: Some(Box::new(importing)), ..Default::default() };

        app.work.wait = std::time::Duration::ZERO;
        crate::work::run(&mut app, "audiosuite.process", json!({"process": "reverse"})).unwrap();
        assert!(app.work.busy(), "{}", app.ui.status);
        finish_import(&mut state, &mut app);
        assert!(state.importing.is_some(), "{:?}", state.error);
        while app.work.busy() {
            std::thread::sleep(std::time::Duration::from_millis(5));
            crate::work::step(&mut app, &egui::Context::default());
        }
        finish_import(&mut state, &mut app);
        assert_eq!((state.error, app.engine.session().tracks.len(), app.engine.undo_history().len()), (None, 2, undo + 2));
    }
    #[test]
    fn menu_opens_preview_but_programmatic_import_does_not_open_a_dialog() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        assert!(app.run("file.import_aaf", json!({})).is_err());
        assert!(!app.aaf_import.open);
        crate::menus::invoke_menu(&mut app, "file.import_aaf", "File > Import > Session Data...");
        assert!(app.aaf_import.open);
        assert!(app.engine.session().tracks.is_empty());
    }

    /// A 48 kHz session with a track in it takes a song whose files are mostly at 44.1 kHz.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_song_analyzed_in_the_window_goes_by_the_sample_rate_of_the_session() {
        use craft_aaf::model::{CClip, CItem, CKind, CTrack, Composition, Document, Source};
        use craft_aaf::time::{FrameRate, Tick};
        use egui_kittest::kittest::Queryable;
        use soundcraft_model::{ChannelFormat, Session, TrackKind};
        let dir = tempfile::tempdir().unwrap();
        let (mut sources, mut tracks) = (Vec::new(), Vec::new());
        for (i, rate) in [44_100u32, 44_100, 48_000].into_iter().enumerate() {
            let path = dir.path().join(format!("Take {i}.wav"));
            let audio = craft_audio::AudioBuffer { sample_rate: rate, channels: vec![vec![0.25; rate as usize]] };
            std::fs::write(&path, craft_audio::encode(&audio, &craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav)).unwrap()).unwrap();
            sources.push(Source {
                key: format!("item:{i}"),
                name: format!("Take {i}"),
                kind: CKind::Sound,
                path: Some(path.display().to_string()),
                channel: None,
                channels: 1,
                file_channels: 1,
                width: 0,
                height: 0,
                frame_rate: FrameRate::FPS_25,
                sample_rate: rate,
                bits: 24,
                length: Tick::from_units(1, 1),
                offset: Tick::ZERO,
                start_tc: None,
                tc_rate: FrameRate::FPS_25,
                markers: Vec::new(),
                embedded: None,
                nested: None,
            });
            let clip = CClip { len: Tick::from_units(10, 25), source: i, start: Tick::ZERO, gain: None, name: String::new() };
            let number = i as u32 + 1;
            tracks.push(CTrack { kind: CKind::Sound, name: format!("A{number}"), number, channels: 1, items: vec![CItem::Clip(clip)] });
        }
        let song = Composition {
            name: "Song".into(),
            aaf_mob_id: None,
            rate: FrameRate::FPS_25,
            sample_rate: 48_000,
            width: 1920,
            height: 1080,
            start_tc: 0,
            drop: false,
            tracks,
            markers: Vec::new(),
        };
        let identity = craft_aaf::Identity { company: "Craft", product: "soundcraft tests", version: "1", platform: "test", product_id: [1; 16] };
        let options = craft_aaf::aaf::WriteOptions { identity, small_sectors: false };
        let doc = Document { compositions: vec![song], sources, ..Default::default() };
        let file = dir.path().join("Song.aaf");
        std::fs::write(&file, craft_aaf::aaf::write(&doc, &options, &mut craft_aaf::Report::default()).unwrap()).unwrap();

        let mut session = Session::new("Mix", soundcraft_time::SampleRate::HZ_48000);
        session.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Guide"));
        let mut app = SoundApp::new(soundcraft_engine::Engine::new(session), None, crate::Services::default());
        command(&mut app, &json!({"path": file, "media_dir": dir.path()})).unwrap();
        let mut h = egui_kittest::Harness::builder()
            .with_context_setup(crate::framework::install_headless)
            .with_size(egui::vec2(1400.0, 900.0))
            .build_ui_state(|ui, app: &mut SoundApp| show(app, ui.ctx()), app);
        h.run_steps(2);
        h.get_by_label("Analyze AAF").click();
        let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
        loop {
            h.run_steps(1);
            if h.state().aaf_import.preview.is_some() || h.state().aaf_import.error.is_some() || std::time::Instant::now() > until {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(h.state().aaf_import.preview.as_ref().map(|p| p["sample_rate"].clone()), Some(json!(48_000)), "{:?}", h.state().aaf_import.error);
        h.run_steps(1);
        h.get_by_label("Import").click();
        h.run_steps(2);
        while h.state().aaf_import.importing.is_some() && std::time::Instant::now() < until {
            std::thread::sleep(std::time::Duration::from_millis(5));
            h.run_steps(1);
        }
        let app = h.state();
        assert_eq!((app.aaf_import.error.as_deref(), app.engine.session().tracks.len()), (None, 4));
    }

    #[test]
    fn compatibility_report_can_be_opened_while_import_is_running() {
        use egui_kittest::kittest::Queryable;
        let (_tx, rx) = std::sync::mpsc::channel();
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.aaf_import.open = true;
        app.aaf_import.preview = Some(json!({
            "plan": {"embedded_aaf": {}},
            "tracks": [{"name": "Vocal", "channels": 1, "clips": 1}],
            "warnings": ["Clip gain approximated on 1 edit"],
        }));
        app.aaf_import.selected = vec![true];
        let session = app.engine.session_serial();
        app.aaf_import.importing = Some(Box::new(Importing { params: json!({}), session, stop: Arc::new(AtomicBool::new(false)), rx, read: None }));
        let mut h = egui_kittest::Harness::builder()
            .with_context_setup(crate::framework::install_headless)
            .with_size(egui::vec2(1400.0, 900.0))
            .build_ui_state(|ui, app: &mut SoundApp| show(app, ui.ctx()), app);
        h.run_steps(3);
        assert!(h.state().aaf_import.importing.is_some(), "the import is still running");
        assert!(h.query_by_label("Clip gain approximated on 1 edit").is_none(), "collapsed by default");
        h.get_by_label("Compatibility and media report (1 notices)").click();
        h.run_steps(3);
        assert!(h.query_by_label("Clip gain approximated on 1 edit").is_some(), "report opens and shows its notices during an active import");
        assert!(h.state().aaf_import.importing.is_some(), "the import is still running");
    }
}
