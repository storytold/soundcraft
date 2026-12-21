use super::{Dialog, SoundApp, Value, json};

/// When `id` would close a session with unsaved changes, ask first; true when the question is
/// open instead. A take in progress is stopped first, so it counts as a change.
pub fn ask_to_save(app: &mut SoundApp, id: &str, params: &Value) -> bool {
    if !matches!(id, "session.new" | "session.open" | "session.close" | "session.revert" | "app.quit" | OPEN_PENDING)
        || soundcraft_engine::find_command(id).is_some_and(|c| (c.enabled)(&app.engine).is_err())
    {
        return false;
    }
    if app.engine.transport.recording {
        app.stop_play();
    }
    if !app.engine.is_dirty() {
        return false;
    }
    app.dialogs.set(Dialog::SaveChanges { then: (id.into(), params.clone()) });
    true
}

/// Runs `id`, unless it asks to save first (`ask_to_save`).
pub fn run_or_ask(app: &mut SoundApp, id: &str, params: Value) -> Result<Value, String> {
    if ask_to_save(app, id, &params) {
        return Ok(Value::Null);
    }
    app.run(id, params)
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
/// first), an AAF opens the Session Data window, MIDI imports, and anything else imports as audio, decoded in the background so a long
/// file doesn't freeze the window (#597). A name that is not valid Unicode goes on the status line.
pub fn open_path(app: &mut SoundApp, path: &std::path::Path) {
    let p = match unicode(path) {
        Ok(p) => p,
        Err(e) => {
            log::warn!("{e}");
            app.ui.status = crate::localization::error_text(&e.to_string());
            return;
        }
    };
    let lower = p.to_ascii_lowercase();
    let r = if lower.ends_with(".scraft") {
        run_or_ask(app, "session.open", json!({"path": p}))
    } else if lower.ends_with(".aaf") {
        app.run("window.import_aaf", json!({"path": p}))
    } else if lower.ends_with(".mid") || lower.ends_with(".midi") || lower.ends_with(".smf") {
        app.run("file.import_midi", json!({"path": p}))
    } else {
        let at = app.engine.session().edit.selection.start;
        crate::import::start(app, json!({"path": p, "at": at}));
        Ok(Value::Null)
    };
    if let Err(e) = r {
        log::warn!("{p}: {e}");
    }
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

/// Open the session bytes read by the browser after the save prompt, stopping transport first. A successful open
/// marks the document replaced so pending captures cancel and reports any missing media.
pub(super) fn open_pending_session(app: &mut SoundApp) {
    let Some((name, bytes)) = app.dialogs.pending_session.take() else { return };
    if crate::bounce::refuses_session_switch(app) {
        return;
    }
    let _ = app.run("transport.stop", json!({}));
    app.ui.status = match soundcraft_engine::io::open_session_bytes(&mut app.engine, &name, &bytes) {
        Ok(missing) => {
            // This path replaces the document without going through `SoundApp::run`.
            app.document_replaced();
            if missing.is_empty() {
                crate::localized_format!("Opened {name}", name = name)
            } else {
                crate::localized_format!("Opened {name} ({missing} missing media)", name = name, missing = missing.len())
            }
        }
        Err(e) => crate::localization::error_text(&e.to_string()),
    };
}

/// A path prompt for any command whose parameters start with a required `path` or `dir` (plus
/// Print Score, whose path is optional), with a default file name from the command.
pub fn takes_path(id: &str) -> bool {
    path_key(id).is_some()
}

fn path_key(id: &str) -> Option<&'static str> {
    let spec = soundcraft_engine::command_specs().iter().find(|c| c.id == id)?;
    if spec.params.starts_with("{path?") && id != "file.print_score" {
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

pub(super) fn default_dir() -> String {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let home = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")).unwrap_or_else(|_| ".".into());
        if !in_flatpak() {
            return home;
        }
        let config = std::env::var("XDG_CONFIG_HOME").unwrap_or_else(|_| format!("{home}/.config"));
        let user_dirs = std::fs::read_to_string(std::path::Path::new(&config).join("user-dirs.dirs")).ok();
        default_dir_from(&home, user_dirs.as_deref(), true)
    }
    #[cfg(target_arch = "wasm32")]
    {
        String::new()
    }
}

fn in_flatpak() -> bool {
    cfg!(target_os = "linux") && (std::env::var_os("FLATPAK_ID").is_some() || std::path::Path::new("/.flatpak-info").exists())
}

fn default_dir_from(home: &str, user_dirs: Option<&str>, flatpak: bool) -> String {
    if !flatpak {
        return home.to_string();
    }
    user_dirs.and_then(|text| xdg_user_dir(text, "XDG_MUSIC_DIR", home)).unwrap_or_else(|| format!("{home}/Music"))
}

fn xdg_user_dir(text: &str, key: &str, home: &str) -> Option<String> {
    let prefix = format!("{key}=");
    let line = text.lines().map(str::trim).find(|line| line.starts_with(&prefix))?;
    let value = line.strip_prefix(key)?.strip_prefix('=')?.trim().strip_prefix('"')?.strip_suffix('"')?;
    let mut unescaped = String::new();
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c == '\\' && chars.clone().next().is_some_and(|next| matches!(next, '"' | '\\' | '$')) {
            unescaped.push(chars.next()?);
        } else {
            unescaped.push(c);
        }
    }
    if unescaped == "$HOME" {
        Some(home.to_string())
    } else if let Some(rest) = unescaped.strip_prefix("$HOME/") {
        Some(format!("{home}/{rest}"))
    } else if unescaped.starts_with('/') {
        Some(unescaped)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::default_dir_from;

    #[test]
    fn the_flatpak_default_is_the_configured_music_folder_not_home() {
        let dirs = "XDG_DOCUMENTS_DIR=\"$HOME/Documents\"\nXDG_MUSIC_DIR=\"$HOME/Musik\"\n";
        assert_eq!(default_dir_from("/home/me", Some(dirs), true), "/home/me/Musik");
        assert_eq!(default_dir_from("/home/me", Some("XDG_MUSIC_DIR=\"/mnt/audio/Music\""), true), "/mnt/audio/Music");
        assert_eq!(default_dir_from("/home/me", None, true), "/home/me/Music");
        assert_eq!(default_dir_from("/home/me", Some(dirs), false), "/home/me");
    }
}
