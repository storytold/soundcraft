use super::{Dialog, SoundApp, Value, json};

/// When `id` would close a session with unsaved changes, ask first; true when the question is
/// open instead. What was last changed in a plugin's own window counts as a change: Save reads its state, and closing
/// without the question would drop it with the autosave. During a pass there is nothing to ask: `id` is refused, and
/// the take goes on.
pub fn ask_to_save(app: &mut SoundApp, id: &str, params: &Value) -> bool {
    if !matches!(id, "session.new" | "session.open" | "session.close" | "session.revert" | "app.quit" | OPEN_PENDING)
        || soundcraft_engine::find_command(id).is_some_and(|c| (c.enabled)(&app.engine).is_err())
    {
        return false;
    }
    if id == "app.quit" {
        crate::work::cancel(app);
    } else if app.opening.busy() || (app.remote_request && app.opening.pending()) {
        // Refused while another session is being opened: the command says so, there is nothing to ask.
        return false;
    }
    // Refused during a pass, by the command or by who asks: the question would end the take.
    if app.engine.transport.recording {
        return false;
    }
    app.settle_take_tail();
    app.finish_waiting_pass();
    if !app.engine.is_dirty() {
        // Without a player there is nothing left to read a waiting change from: it counts as it is.
        let unreadable = app.player.is_none() && !app.editor_states.is_empty();
        // An insert edit an export held back, or one not polled yet, reaches the session first.
        app.apply_last_editor_edits();
        if !app.engine.is_dirty() && (app.has_unsaved_changes() || !app.unstored_plugins.is_empty()) {
            // A plugin changed in its own window: the session takes that change now. One that can't be read is asked about.
            // (Another plugin that can't be read but reported no change isn't a reason to ask.)
            app.capture_plugin_states();
        }
        if !app.engine.is_dirty() && app.unstored_plugins.is_empty() && !unreadable {
            app.editor_states.clear();
            return false;
        }
    }
    // An armed transport would start a pass behind the question, at the first note with Wait for
    // Note on, and the command would then replace the session without placing the take: it is
    // disarmed first, and says so.
    app.disarm_record_ready("Record Ready off: a question about unsaved changes opened.");
    // A Quit waiting for a running clip export was answered before: asking again takes that answer back, so the
    // export finishing can't close the window while this question is open. Its answer quits anew.
    #[cfg(not(target_arch = "wasm32"))]
    if id == "app.quit" {
        app.clip_export.cancel_deferred_quit();
    }
    app.dialogs.set(Dialog::SaveChanges { then: (id.into(), params.clone()) });
    true
}

/// Runs `id`, unless it asks to save first (`ask_to_save`) or waits for the take being recorded.
pub fn run_or_ask(app: &mut SoundApp, id: &str, params: Value) -> Result<Value, String> {
    // The in-window application menu uses this path rather than invoke_menu.
    if id == "app.quit" && crate::bounce::defer_close(app) {
        return Ok(Value::Null);
    }
    if let Some(result) = crate::bounce::publication_command(app, id) {
        return result;
    }
    if let Some(why) = crate::menus::refuse_while_recording(app, id) {
        return Err(why);
    }
    if ask_to_save(app, id, &params) {
        return Ok(Value::Null);
    }
    crate::opening::run(app, id, params)
}

/// A path the engine needs as text (its commands take `"path": string`) that is not valid Unicode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotUnicode(pub std::path::PathBuf);

impl std::fmt::Display for NotUnicode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?} is not valid Unicode", self.0)
    }
}

impl std::error::Error for NotUnicode {}

/// `path` as the text the engine's commands take. Convert only where a command gets the path:
/// a lossy rendering would name another file.
pub fn unicode(path: &std::path::Path) -> Result<&str, NotUnicode> {
    path.to_str().ok_or_else(|| NotUnicode(path.to_path_buf()))
}

/// Opens a dropped, picked or command-line file by its extension: a session opens (asking to save
/// first), an AAF or OMF opens the Session Data window, MIDI imports, a movie imports as File ›
/// Import › Video does (its picture on the Video track and its audio, #2237), and anything else
/// imports as audio. Movies and audio are read in the background so a long file doesn't freeze the
/// window (#597, #2252). While a session is being opened, the file waits for it. A name that is not
/// valid Unicode goes on the status line.
/// While a notice about a plugin that crashed is up, the file waits until it is closed, and then for a session being opened.
/// False when the file could not be opened or imported (the failure is logged); true when it was,
/// when the question to save first is open instead, when it waits, or when an audio file was queued to import.
pub fn open_path(app: &mut SoundApp, path: &std::path::Path) -> bool {
    // First: a session that opens drops the files that wait for the notice.
    if app.opening.hold(path) {
        return true;
    }
    if super::plugin_crash::asking(app) {
        app.open_after_crash_notice.push((path.to_path_buf(), soundcraft_engine::file_access::current()));
        return true;
    }
    let p = match unicode(path) {
        Ok(p) => p,
        Err(e) => {
            log::warn!("{e}");
            app.ui.say(crate::localization::error_text(&e.to_string()));
            return false;
        }
    };
    let lower = p.to_ascii_lowercase();
    let r = if lower.ends_with(".scraft") {
        run_or_ask(app, "session.open", json!({"path": p}))
    } else if lower.ends_with(".aaf") || lower.ends_with(".omf") {
        app.run("window.import_aaf", json!({"path": p}))
    } else if lower.ends_with(".dawproject") {
        crate::import::open_dawproject(app, json!({"path": p}));
        Ok(Value::Null)
    } else if lower.ends_with(".mid") || lower.ends_with(".midi") || lower.ends_with(".smf") {
        app.run("file.import_midi", json!({"path": p}))
    } else if crate::edit_window::file_drop::is_movie(path) {
        let at = app.engine.session().edit.selection.start;
        crate::import::open_movie(app, json!({"path": p, "at": at}));
        Ok(Value::Null)
    } else {
        let at = app.engine.session().edit.selection.start;
        crate::import::start(app, json!({"path": p, "at": at}));
        Ok(Value::Null)
    };
    if let Err(e) = &r {
        log::warn!("{p}: {e}");
    }
    r.is_ok()
}

/// Whether `open_path` opens `path` as a session (by its extension), rather than importing it.
pub fn opens_session(path: &std::path::Path) -> bool {
    path.to_str().is_some_and(|p| p.to_ascii_lowercase().ends_with(".scraft"))
}

/// Opens the dropped files the window did not take ([`SoundApp::take_dropped_files`]), each as [`open_path`] does. For
/// the desktop shell, after [`SoundApp::logic`].
pub fn open_dropped_files(app: &mut SoundApp) {
    let files = app.take_dropped_files();
    if files.is_empty() {
        return;
    }
    for f in files {
        if !f.path().as_os_str().is_empty() {
            open_path(app, f.path());
        }
    }
    crate::import::drop_opened(app);
}

/// What `SaveChanges` carries on with to open the session the browser read.
pub(super) const OPEN_PENDING: &str = "ui.open_pending_session";

/// Opens a session the browser read as bytes (picked or dropped), asking first when the open one
/// has changes. The read finishes later than the pick, so the question is asked only now.
pub fn open_session_bytes(app: &mut SoundApp, name: String, bytes: Vec<u8>) {
    if crate::bounce::refuses_session_switch(app) {
        return;
    }
    app.dialogs.pending_session = Some((name, bytes));
    if !ask_to_save(app, OPEN_PENDING, &json!({})) {
        open_pending_session(app);
    }
}

/// Open the session bytes read by the browser after the save prompt, stopping transport first. During a pass it is
/// refused, as Open Session is, and the take goes on. A successful open marks the document replaced so pending captures
/// cancel and reports any missing media.
pub(super) fn open_pending_session(app: &mut SoundApp) {
    let Some((name, bytes)) = app.dialogs.pending_session.take() else { return };
    if crate::bounce::refuses_session_switch(app) {
        return;
    }
    if crate::menus::refuse_while_recording(app, "session.open").is_some() {
        return;
    }
    // Stopped here, not by a queued request: that would run after a failed open and replace its
    // error on the status line.
    app.stop_play();
    // A punch still in its tail is placed first, so its live plan isn't kept as one still waiting.
    app.settle_take_tail();
    app.finish_waiting_pass();
    let waiting_take = app.take_plan.clone();
    let Ok((keep_take, take_note)) = app.preserve_unplaced_take() else { return };
    match soundcraft_engine::io::open_session_bytes(&mut app.engine, &name, &bytes) {
        Ok(missing) => {
            // This path replaces the document without going through `SoundApp::run`.
            if keep_take {
                app.release_autosave(true);
            }
            app.document_replaced();
            app.ui.say(opened(&name, missing.len(), take_note));
        }
        Err(e) => {
            // The open session stays, and so does the take waiting to be placed in it.
            app.take_plan = waiting_take;
            app.ui.say(crate::localization::error_text(&e.to_string()));
        }
    }
}

/// What the status line says of an opened session, `missing` of whose files are missing or cut off. The `take_note` that a
/// take of the session before it won't be placed goes after it.
pub(crate) fn opened(name: &str, missing: usize, take_note: Option<String>) -> String {
    let opened = if missing == 0 {
        crate::localized_format!("Opened {name}", name = name)
    } else {
        crate::localized_format!("Opened {name} ({missing} missing media)", name = name, missing = missing)
    };
    match take_note {
        Some(note) => format!("{opened}. {note}"),
        None => opened,
    }
}

/// A path prompt for any command whose parameters start with a required `path` or `dir` (plus Print
/// Score and Session Info as Text, whose path is optional), with a default file name from the command.
pub fn takes_path(id: &str) -> bool {
    path_key(id).is_some()
}

fn path_key(id: &str) -> Option<&'static str> {
    let spec = soundcraft_engine::command_specs().iter().find(|c| c.id == id)?;
    if spec.params.starts_with("{path?") && !matches!(id, "file.print_score" | "file.export_session_text") {
        None
    } else if spec.params.starts_with("{path") {
        Some("path")
    } else if spec.params.starts_with("{dir") {
        Some("dir")
    } else {
        None
    }
}

pub(super) fn path_dialog(id: &str, home: &str, name: &str) -> Option<Dialog> {
    let spec = soundcraft_engine::command_specs().iter().find(|c| c.id == id)?;
    let key = path_key(id)?;
    let importing = id.contains("import") || id.contains("open");
    let ext = match id {
        "file.export_midi" => ".mid",
        "file.export_sibelius" => ".musicxml",
        "file.print_score" => ".svg",
        "file.export_clip_groups" => ".scgrp",
        "file.export_session_text" => ".txt",
        _ if id.contains("session") => ".scraft",
        _ => "",
    };
    let path = if importing || key == "dir" { format!("{home}/") } else { format!("{home}/{name}{ext}") };
    let title = format!("{} — {}", spec.menu.last().copied().unwrap_or("File"), spec.label.trim_end_matches("..."));
    Some(Dialog::PathPrompt { cmd: id.into(), title, path, key: key.into() })
}

/// The templates folder `dir` as text, made when it isn't there yet and the write root allows it; `None` when it can't
/// be made or its name isn't Unicode, so Save As Template starts where it did before.
pub(super) fn templates_folder(dir: &std::path::Path) -> Option<String> {
    // Before making it: a folder whose name isn't Unicode would be made and then not used.
    let text = dir.to_str()?.to_owned();
    if !soundcraft_engine::io::folder_found(dir) {
        soundcraft_engine::file_access::check_write(dir).ok()?;
        std::fs::create_dir_all(dir).ok()?;
    }
    Some(text)
}

pub(crate) fn default_dir() -> String {
    #[cfg(not(target_arch = "wasm32"))]
    {
        std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")).unwrap_or_else(|_| ".".into())
    }
    #[cfg(target_arch = "wasm32")]
    {
        String::new()
    }
}
