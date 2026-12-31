//! The Media Catalog: Preferences' Media Folders, searching them in the background, and the Clips
//! panel's list of what was found.

use crate::SoundApp;
use crate::controls::EditorUi as _;
use crate::localization::text;
use crate::theme::Tokens;
use serde_json::json;
use soundcraft_engine::file_access;
use soundcraft_engine::managed::{MediaFile, Refresh, Refreshed, Settings};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, channel};

/// What the Media Folders hold, and the search running now.
#[derive(Default)]
pub struct MediaCatalog {
    /// The folders as edited in Preferences and not applied yet.
    draft: Option<(Settings, Settings, ExplicitChoices)>,
    page: usize,
    pub(crate) announcement: String,
    scan: Option<Scan>,
    /// A session was opened, or an AAF imported: search when it is missing recordings the folders may hold.
    look_for_missing: Option<PendingSearch>,
    /// The audio files found, by path.
    files: Vec<MediaFile>,
    /// What the last search couldn't read: folders not connected, and broken files.
    problems: Vec<String>,
}

#[derive(Default, Clone)]
struct ExplicitChoices {
    preferred: bool,
    record: bool,
    /// The folders removed in this visit, whether or not they are added again: whatever drive one
    /// was on is forgotten at Apply, also a drive that was learned after the visit began.
    removed: Vec<PathBuf>,
}

struct PendingSearch {
    roots: Option<Arc<file_access::AutomationRoots>>,
}

struct Scan {
    stop: Arc<AtomicBool>,
    rx: Receiver<Result<Refreshed, String>>,
}

impl Drop for Scan {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl MediaCatalog {
    pub fn scanning(&self) -> bool {
        self.scan.is_some()
    }

    pub(crate) fn discard_draft(&mut self) {
        self.draft = None;
    }

    /// The folders changed: what was found in the old ones doesn't stand.
    pub(crate) fn forget(&mut self) {
        self.announcement.clear();
        (self.scan, self.files, self.problems, self.page) = (None, Vec::new(), Vec::new(), 0);
    }

    pub(crate) fn search_after_load(&mut self) {
        self.scan = None;
        self.look_for_missing = Some(PendingSearch { roots: file_access::current() });
    }

    /// *Import Session Data* added the files behind the first `before` to `s`. One of them that was only cut off is no
    /// reason to search, and none to stop a search that runs.
    pub(crate) fn search_after_import(&mut self, s: &soundcraft_model::Session, before: usize) {
        if s.sources.iter().skip(before).any(offline_recording) {
            self.search_after_load();
        }
    }
}

/// Searches the Media Folders off the UI thread.
pub fn start(app: &mut SoundApp, ctx: &egui::Context) {
    if crate::bounce::refuses_session_switch(app) {
        return;
    }
    let refresh = match Refresh::new(&app.engine) {
        Ok(refresh) => refresh,
        Err(e) => {
            app.ui.say(crate::localization::error_text(&e.to_string()));
            return;
        }
    };
    let (tx, rx) = channel();
    let stop = Arc::new(AtomicBool::new(false));
    let (stopped, ctx) = (Arc::clone(&stop), ctx.clone());
    let work = move || {
        let found = refresh.run(|| stopped.load(Ordering::Relaxed)).map_err(|e| e.to_string());
        let _ = tx.send(found);
        ctx.request_repaint();
    };
    match std::thread::Builder::new().name("media-folders".into()).spawn(work) {
        // Replacing a search that still runs stops it.
        Ok(_) => {
            app.media.announcement.clear();
            app.media.scan = Some(Scan { stop, rx });
        }
        Err(e) => app.ui.say(e.to_string()),
    }
}

/// Takes in a finished search. Called once a frame from `logic`.
pub(crate) fn step(app: &mut SoundApp, ctx: &egui::Context) {
    if crate::bounce::under_way(app) {
        return;
    }
    // A search that began before the session was opened didn't look for what it is missing.
    if !app.media.scanning()
        && let Some(search) = app.media.look_for_missing.take()
        && app.engine.media_catalog.enabled
        && app.engine.session().sources.iter().any(offline_recording)
    {
        file_access::confine(search.roots.as_ref(), || start(app, ctx));
    }
    // A drag holds the session as it was when it began, for Undo: let it end first.
    // So does a command rendering in the background.
    if app.gesture.is_some() || app.work.busy() {
        return;
    }
    let Some(scan) = &app.media.scan else { return };
    let found = match scan.rx.try_recv() {
        Ok(found) => found,
        Err(TryRecvError::Empty) => return,
        Err(TryRecvError::Disconnected) => Err(text("The search of the Media Folders stopped.").to_owned()),
    };
    app.media.scan = None;
    let found = match found {
        Ok(found) => found,
        Err(e) => {
            app.ui.status = crate::localization::error_text(&e);
            app.media.announcement.clone_from(&app.ui.status);
            return;
        }
    };
    let offline = found.offline.iter().map(|f| crate::localized_format!("Not connected: {folder}", folder = f.display()));
    app.media.page = 0;
    app.media.problems = offline.chain(found.rejected.iter().cloned()).collect();
    app.media.files = found.files.iter().filter(|f| f.audio).cloned().collect();
    app.engine.offer_refresh(found);
    let Ok(done) = app.run("media.refresh", json!({})) else { return };
    let online = done["brought_online"].as_array().map_or(0, Vec::len);
    app.ui.status = if online > 0 {
        crate::localized_format!("Brought {n} recording(s) online.", n = online)
    } else {
        crate::localized_format!("Found {n} recording(s) in the Media Folders.", n = app.media.files.len())
    };
    app.media.announcement.clone_from(&app.ui.status);
}

fn offline_recording(src: &soundcraft_model::Source) -> bool {
    src.media_identity.is_some() && matches!(src.reference.location, Some(Err(_)))
}

/// Whether a Preferences search names the Media Catalog section.
pub(crate) fn matches(search: &str, hit: impl Fn(&str, &str) -> bool) -> bool {
    SECTION.iter().any(|label| hit(label, search))
}

const SECTION: [&str; 4] = ["Media Catalog", "Enable Media Catalog", "Media Folders", "Add Media Folder…"];

/// The body of Preferences' Media Catalog section.
pub(crate) fn preferences(app: &mut SoundApp, ui: &mut egui::Ui) {
    let mut explicit = app.media.draft.as_ref().map(|(_, _, explicit)| explicit.clone()).unwrap_or_default();
    let mut media = app.media.draft.as_ref().map(|(_, edited, _)| edited.clone()).unwrap_or_else(|| app.engine.media_catalog.clone());
    let before = media.clone();
    crate::widgets::checkbox(ui, &mut media.enabled, text("Enable Media Catalog"))
        .on_hover_text(text("Find identified recordings in folders on this computer when they aren't where a session saved them."));
    crate::controls::enabled_ui(ui, media.enabled, |ui| {
        ui.caption(text("Media Folders"));
        let mut remove = None;
        egui::ScrollArea::vertical().id_salt("preferences_media_folders").max_height(120.0).show(ui, |ui| {
            for (i, folder) in media.folders.iter().enumerate() {
                let shown = folder.display().to_string();
                ui.horizontal(|ui| {
                    let mut preferred = media.preferred.as_ref() == Some(folder);
                    let label = crate::localized_format!("Prefer {folder}", folder = shown);
                    let check = crate::widgets::checkbox(ui, &mut preferred, text("Prefer"))
                        .on_hover_text(text("Play from this folder when several hold the same recording."));
                    if named(check, &label).changed() {
                        explicit.preferred = true;
                        media.preferred = preferred.then(|| folder.clone());
                    }
                    let mut record = media.record_to.as_ref() == Some(folder);
                    let label = crate::localized_format!("Record into {folder}", folder = shown);
                    let check = crate::widgets::checkbox(ui, &mut record, text("Record")).on_hover_text(text(
                        "Make new recordings in this folder instead of the session's. While it isn't connected, Record says so and doesn't start.",
                    ));
                    if named(check, &label).changed() {
                        explicit.record = true;
                        media.record_to = record.then(|| folder.clone());
                    }
                    if named(ui.compact_action(text("Remove")), &crate::localized_format!("Remove {folder}", folder = shown)).clicked() {
                        remove = Some(i);
                    }
                    ui.add(crate::controls::report_text(&shown).truncate()).on_hover_text(&shown);
                });
            }
        });
        if let Some(i) = remove {
            let gone = media.folders.remove(i);
            media.mounts.remove(&gone);
            if !explicit.removed.contains(&gone) {
                explicit.removed.push(gone.clone());
            }
            if media.preferred.as_ref() == Some(&gone) {
                media.preferred = None;
                explicit.preferred = false;
            }
            if media.record_to.as_ref() == Some(&gone) {
                media.record_to = None;
                explicit.record = false;
            }
        }
        if let Some(pick) = &app.services.pick_folder
            && ui.action(text("Add Media Folder…")).clicked()
            && let Some(folder) = pick(Path::new(""))
            && !media.folders.contains(&folder)
        {
            media.folders.push(folder);
        }
    });
    if media != before {
        let base = app.media.draft.take().map_or(before, |(base, _, _)| base);
        app.media.draft = Some((base, media, explicit));
    }
}

/// Applies the folders edited in Preferences. False when they were refused (the status line says why).
pub(crate) fn apply_draft(app: &mut SoundApp) -> bool {
    let Some((base, edited, explicit)) = app.media.draft.take() else { return true };
    // Apply only the edits made here. Automation may have changed other folders while the dialog was open.
    let mut current = app.engine.media_catalog.clone();
    if base.enabled != edited.enabled {
        current.enabled = edited.enabled;
    }
    current.folders.retain(|f| !base.folders.contains(f) || edited.folders.contains(f));
    for f in &edited.folders {
        if !base.folders.contains(f) && !current.folders.contains(f) {
            current.folders.push(f.clone());
        }
    }
    if explicit.record {
        current.record_to = edited.record_to.clone();
    }
    if current.record_to.as_ref().is_some_and(|p| !current.folders.contains(p)) {
        current.record_to = None;
    }
    if explicit.preferred {
        current.preferred = edited.preferred.clone();
    }
    if current.preferred.as_ref().is_some_and(|p| !current.folders.contains(p)) {
        current.preferred = None;
    }
    // A folder removed and added again is used as it is now, whatever drive it was on, also one
    // the engine learned after this visit began (`base` doesn't have it).
    let again: Vec<&PathBuf> = current.folders.iter().filter(|f| edited.folders.contains(*f) && explicit.removed.contains(*f)).collect();
    let mut params = json!(current);
    params["forget_drives"] = json!(again);
    if (current != app.engine.media_catalog || !again.is_empty()) && app.run("media.configure", params).is_err() {
        app.media.draft = Some((base, edited, explicit));
        return false;
    }
    true
}

/// The Clips panel's Linked Media section: where the session's linked audio is, and the recordings
/// in the Media Folders. `needle` is the panel's filter, in lower case.
pub(crate) fn panel(app: &mut SoundApp, ui: &mut egui::Ui, needle: &str) {
    let enabled = app.engine.media_catalog.enabled;
    let linked: Vec<usize> =
        app.engine.session().sources.iter().enumerate().filter(|(_, s)| s.reference.location.is_some()).map(|(i, _)| i).collect();
    if !enabled && linked.is_empty() {
        return;
    }
    let sources = &app.engine.session().sources;
    let title = match linked.iter().filter(|&&i| sources.get(i).is_some_and(|src| matches!(src.reference.location, Some(Err(_))))).count() {
        0 => text("Linked Media").to_owned(),
        n => crate::localized_format!("Linked Media ({n} offline)", n = n),
    };
    egui::CollapsingHeader::new(title).id_salt("clips_linked_media").show(ui, |ui| {
        if app.media.scanning() {
            ui.horizontal(|ui| {
                ui.busy();
                ui.caption(text("Scanning Media Folders…"));
                if ui.action(text("Stop")).clicked() {
                    app.media.scan = None;
                }
            });
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(250));
        } else if enabled && ui.action(text("Scan Media Folders")).clicked() {
            let ctx = ui.ctx().clone();
            start(app, &ctx);
        }
        let files: Vec<usize> = app
            .media
            .files
            .iter()
            .enumerate()
            .filter(|(_, f)| needle.is_empty() || file_name(&f.path).to_lowercase().contains(needle))
            .map(|(i, _)| i)
            .collect();
        let (heard, problems) = (linked.len(), app.media.problems.len());
        let mut link = None;
        // Keep every action on this page in the focus order, including rows below the viewport.
        const PAGE: usize = 6;
        let count = heard + problems + files.len();
        let last = count.saturating_sub(1) / PAGE;
        let page = &mut app.media.page;
        *page = (*page).min(last);
        if last > 0 {
            ui.horizontal_wrapped(|ui| {
                if ui.add_enabled_control(*page > 0, crate::controls::Action::new(text("Previous page"))).clicked() {
                    *page -= 1;
                }
                ui.caption(format!("{} / {}", *page + 1, last + 1));
                if ui.add_enabled_control(*page < last, crate::controls::Action::new(text("Next page"))).clicked() {
                    *page += 1;
                }
            });
        }
        let start = *page * PAGE;
        egui::ScrollArea::vertical().id_salt(("clips_linked_media_rows", start)).max_height(180.0).auto_shrink([false, true]).show(ui, |ui| {
            for row in start..count.min(start + PAGE) {
                ui.horizontal(|ui| {
                    ui.set_min_height(ui.spacing().interact_size.y);
                    if let Some(&i) = linked.get(row) {
                        source_row(app, ui, i);
                    } else if let Some(problem) = app.media.problems.get(row - heard) {
                        ui.add(crate::controls::report_text(problem).truncate()).on_hover_text(problem);
                    } else if let Some(file) = files.get(row - heard - problems).and_then(|&i| app.media.files.get(i)) {
                        let name = file_name(&file.path);
                        let label = crate::localized_format!("Link {name}", name = name);
                        if named(ui.compact_action(text("Link")), &label).clicked() {
                            link = Some(file.path.clone());
                        }
                        ui.add(crate::controls::report_text(name.as_str()).truncate()).on_hover_text(file.path.display().to_string());
                    }
                });
            }
        });
        if let Some(path) = link {
            match path.to_str() {
                Some(path) => crate::import::start(app, json!({"path": path, "link": true})),
                None => app.ui.say(crate::localized_format!("{path}: its name isn't valid Unicode", path = path.display())),
            }
        }
    });
}

fn source_row(app: &SoundApp, ui: &mut egui::Ui, index: usize) {
    let Some(src) = app.engine.session().sources.get(index) else { return };
    match &src.reference.location {
        Some(Err(why)) => {
            let label = crate::localized_format!("{name}: offline", name = src.name);
            let shown = ui.add(crate::controls::report_text(egui::RichText::new(&label).color(Tokens::current().text)).truncate()).on_hover_text(why);
            named(shown, &format!("{label}. {why}"));
        }
        Some(Ok(path))
            if app.engine.session().pool.get(src.id).and_then(|audio| soundcraft_mix::streamed(audio)).is_some_and(|s| s.playback_error()) =>
        {
            let label = crate::localized_format!("{name}: playback read failed", name = src.name);
            ui.add(crate::controls::report_text(label).truncate()).on_hover_text(path.display().to_string());
        }
        Some(Ok(path)) => {
            ui.add(crate::controls::report_text(&src.name).truncate()).on_hover_text(path.display().to_string());
        }
        None => {}
    }
}

fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned())
}

/// Names a control whose visible label is short for what it acts on.
fn named(resp: egui::Response, name: &str) -> egui::Response {
    crate::widgets::named_text_field(resp, name)
}
