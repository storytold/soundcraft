//! File › Open Recent: the sessions last opened or saved, newest first.
//!
//! The list lives in [`crate::UiState::recent_sessions`], so it is saved with the rest of the UI
//! state in `ui.json`. A desktop host saves that only on a clean exit, and a list kept only until
//! then is lost by exactly the crash that sends someone looking for their last session, so a
//! change raises [`crate::SoundApp::recent_changed`] for the host to save it straight away.
//!
//! Entries are recorded from the engine's session path whenever it changes (open, save as), not
//! from the commands themselves, so every way a session gets a path (menu, control channel, MCP,
//! a file dropped on the window) is covered by one rule. A file that has gone missing is shown
//! greyed out instead of failing on click; whether each one exists is checked at most every few
//! seconds while the menu is open, because a session on a network share costs a round trip.

use crate::SoundApp;
use serde_json::json;
use std::ffi::OsStr;
use std::path::Path;

/// How many sessions the menu keeps.
pub const MAX_RECENT: usize = 10;
/// How long an existence check stays fresh while the menu is open.
const EXISTS_TTL: std::time::Duration = std::time::Duration::from_secs(3);

/// The same file? On Windows paths are case-insensitive and take either separator.
fn same(a: &str, b: &str) -> bool {
    if cfg!(windows) {
        let norm = |s: &str| s.replace('/', "\\").to_lowercase();
        norm(a) == norm(b)
    } else {
        a == b
    }
}

/// Moves `path` to the front of `list` (adding it if new) and keeps at most [`MAX_RECENT`].
/// Returns whether the list changed.
pub fn note(list: &mut Vec<String>, path: &str) -> bool {
    if path.is_empty() || list.first().is_some_and(|p| p == path) {
        return false;
    }
    list.retain(|p| !same(p, path));
    list.insert(0, path.to_string());
    list.truncate(MAX_RECENT);
    true
}

/// "name — folder" for a session path.
pub(crate) fn label(path: &str) -> String {
    let p = Path::new(path);
    let name = p.file_stem().and_then(OsStr::to_str).unwrap_or(path);
    match p.parent().and_then(Path::file_name).and_then(OsStr::to_str) {
        Some(folder) => format!("{name}  —  {folder}"),
        None => name.to_string(),
    }
}

impl SoundApp {
    /// Records the session path if it changed since the last frame (see the module docs).
    pub(crate) fn note_recent_session(&mut self) {
        if self.engine.path == self.recent_seen {
            return;
        }
        self.recent_seen.clone_from(&self.engine.path);
        if let Some(p) = self.recent_seen.clone()
            && note(&mut self.ui.recent_sessions, &p)
        {
            self.recent_changed = true;
        }
    }

    /// For the desktop host: whether the recent list or the Media Folders changed since the last call (save
    /// them now: a crash must not lose them).
    pub fn take_recent_changed(&mut self) -> bool {
        std::mem::take(&mut self.recent_changed)
    }

    /// Whether each recent session still exists, re-checked at most every [`EXISTS_TTL`]. Timed by
    /// the app's monotonic clock, not egui's input time, which stands still on the logic-only
    /// ticks of a hidden window, when the macOS menu bar still reads this.
    pub(crate) fn recent_exists(&mut self) -> Vec<bool> {
        let now = self.clock_now();
        let stale = self
            .recent_checked
            .as_ref()
            .is_none_or(|(at, list, _)| now.saturating_duration_since(*at) > EXISTS_TTL || *list != self.ui.recent_sessions);
        if stale {
            let exists = self.ui.recent_sessions.iter().map(|p| Path::new(p).is_file()).collect();
            self.recent_checked = Some((now, self.ui.recent_sessions.clone(), exists));
        }
        self.recent_checked.as_ref().map(|(_, _, e)| e.clone()).unwrap_or_default()
    }
}

/// The File › Open Recent submenu. During a pass its sessions are greyed out, as Open Session is.
pub fn menu(app: &mut SoundApp, ui: &mut egui::Ui) {
    ui.menu_button(crate::localization::text("Open Recent"), |ui| {
        if app.ui.recent_sessions.is_empty() {
            ui.add_enabled(false, egui::Button::new(crate::localization::text("No Recent Sessions")));
            return;
        }
        let exists = app.recent_exists();
        let waits = app.engine.blocked_while_recording("session.open");
        let mut open = None;
        for (i, path) in app.ui.recent_sessions.iter().enumerate() {
            let here = exists.get(i).copied().unwrap_or(true);
            let text = if here { label(path) } else { crate::localized_format!("{}  (missing)", label(path)) };
            let why_not = if here {
                format!("{path}\n{}", crate::localization::text("stop recording first"))
            } else {
                crate::localized_format!("{path}\nnot found", path = path)
            };
            let r = ui.add_enabled(here && !waits, egui::Button::new(text)).on_hover_text(path.as_str()).on_disabled_hover_text(why_not);
            if r.clicked() {
                open = Some(path.clone());
            }
        }
        ui.separator();
        if ui.button(crate::localization::text("Clear Recent")).clicked() {
            clear(app);
            ui.close();
        }
        if let Some(path) = open {
            ui.close();
            open_session(app, &path);
        }
    });
}

/// File › Open Recent as data, for a menu bar the host draws (see `menus::dynamic`): the same
/// entries as [`menu`].
pub(crate) fn entries(app: &mut SoundApp) -> Vec<crate::menus::dynamic::Entry> {
    use crate::menus::dynamic::{Action, Entry};
    if app.ui.recent_sessions.is_empty() {
        return vec![Entry::disabled(crate::localization::text("No Recent Sessions"))];
    }
    let exists = app.recent_exists();
    let waits = app.engine.blocked_while_recording("session.open");
    let mut out: Vec<Entry> = app
        .ui
        .recent_sessions
        .iter()
        .enumerate()
        .map(|(i, path)| {
            let here = exists.get(i).copied().unwrap_or(true);
            let text = if here { label(path) } else { crate::localized_format!("{}  (missing)", label(path)) };
            Entry::Item { label: text, enabled: here && !waits, checked: false, action: Some(Action::OpenRecent(path.clone())) }
        })
        .collect();
    out.push(Entry::Separator);
    out.push(Entry::item(crate::localization::text("Clear Recent"), Action::ClearRecent));
    out
}

/// Empties the recent-sessions list.
pub(crate) fn clear(app: &mut SoundApp) {
    app.ui.recent_sessions.clear();
    app.recent_changed = true;
}

/// Opens a recent session through the dialog layer, so unsaved changes are asked about first. During a pass it is
/// refused before that question, which would stop the take: a host's menu can still show the entry as enabled.
pub(crate) fn open_session(app: &mut SoundApp, path: &str) {
    if crate::menus::refuse_while_recording(app, "session.open").is_some() {
        return;
    }
    if let Err(e) = crate::dialogs::run_or_ask(app, "session.open", json!({"path": path})) {
        log::warn!("{path}: {e}");
        app.ui.say(crate::localized_format!("Could not open {path}: {e}", path = path, e = crate::localization::error_text(&e)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newest_first_without_duplicates_and_capped() {
        let mut l = Vec::new();
        assert!(note(&mut l, "a.scraft"));
        assert!(note(&mut l, "b.scraft"));
        assert!(!note(&mut l, "b.scraft"), "already at the front");
        assert!(note(&mut l, "a.scraft"));
        assert_eq!(l, ["a.scraft", "b.scraft"]);
        for i in 0..20 {
            note(&mut l, &format!("{i}.scraft"));
        }
        assert_eq!(l.len(), MAX_RECENT);
        assert_eq!(l.first().map(String::as_str), Some("19.scraft"));
        assert!(!note(&mut l, ""), "an empty path is never recorded");
    }

    #[test]
    fn windows_paths_match_regardless_of_case_and_separator() {
        let mut l = vec![r"C:\Songs\Mix.scraft".to_string()];
        note(&mut l, "c:/songs/mix.scraft");
        assert_eq!(l.len(), if cfg!(windows) { 1 } else { 2 });
    }

    #[test]
    fn label_names_the_session_and_its_folder() {
        assert_eq!(label("/x/on the mob/on the mob.scraft"), "on the mob  —  on the mob");
        assert_eq!(label("solo.scraft"), "solo");
    }

    #[test]
    fn older_ui_json_without_the_list_still_loads() {
        let ui: crate::UiState = serde_json::from_str("{}").unwrap();
        assert!(ui.recent_sessions.is_empty());
    }

    /// A saved state with more entries than the menu keeps (a hand-edited `ui.json`) is cut to
    /// the newest [`MAX_RECENT`] on the first frame, and a list within the limit is left alone.
    /// Cutting it tells the host to save, so the file is corrected without waiting for a clean exit.
    #[test]
    fn an_oversized_saved_list_is_capped_on_the_first_frame() {
        let paths = |count: usize| (0..count).map(|i| format!("{i}.scraft")).collect::<Vec<_>>();
        for (saved, kept) in [(1000, MAX_RECENT), (MAX_RECENT + 1, MAX_RECENT), (MAX_RECENT, MAX_RECENT), (3, 3), (0, 0)] {
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            app.ui = serde_json::from_value(json!({"recent_sessions": paths(saved)})).unwrap();
            let mut harness = egui_kittest::Harness::builder().build_ui_state(|ui, app: &mut SoundApp| app.logic(&ui.ctx().clone()), app);
            assert_eq!(harness.state().ui.recent_sessions, paths(kept), "{saved} saved entries");
            assert_eq!(harness.state_mut().take_recent_changed(), saved > kept, "{saved} saved entries: save only when entries were cut");
        }
    }
}
