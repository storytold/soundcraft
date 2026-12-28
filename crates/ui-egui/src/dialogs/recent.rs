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
//! seconds while the menu is open, on a thread of its own: a session on a network share costs a round
//! trip, and on one that can't be reached the answer can take minutes.

use crate::SoundApp;
use serde_json::json;
use std::ffi::OsStr;
use std::path::Path;

/// How many sessions the menu keeps.
pub const MAX_RECENT: usize = 10;
/// How long an existence check stays fresh while the menu is open.
const EXISTS_TTL: std::time::Duration = std::time::Duration::from_secs(3);
/// How long a frame waits for the first answer about a path. A local disk answers well within it, so a missing session
/// isn't shown as there first.
const FIRST_ANSWER_WAIT: std::time::Duration = std::time::Duration::from_millis(20);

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
        let Some(p) = self.recent_seen.clone() else { return };
        if note(&mut self.ui.recent_sessions, &p) {
            self.recent_changed = true;
        }
        // It was opened or saved just now, so what an earlier look said of it no longer counts.
        if let Some((_, list, exists)) = &mut self.recent_checked {
            list.iter().zip(exists).filter(|(of, _)| **of == p).for_each(|(_, answer)| *answer = None);
        }
        if self.recent_checking.is_some() {
            self.recent_opened_since.push(p);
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
    ///
    /// Until a check answers, the last answer stands, and a path without one counts as there; a session opened or saved
    /// has none again, not even from a check that was running then. The latest `ctx` given, by this call or an earlier
    /// one, is repainted (its viewport as read here) when the answer is in; with none given yet, the next frame takes the
    /// answer in. Where no thread can be started for the check, the same answers stand until one can; only the browser,
    /// which has no threads, checks on this one.
    pub(crate) fn recent_exists(&mut self, ctx: Option<&egui::Context>) -> Vec<bool> {
        // Before the answer is looked for, so an answer sent meanwhile is either repainted for or taken just below. The
        // viewport is read here, on the UI thread: from the worker it would be whichever one is drawing then.
        if let Some(ctx) = ctx
            && let Ok(mut repaint) = self.recent_repaint.lock()
        {
            *repaint = Some((ctx.clone(), ctx.viewport_id()));
        }
        self.take_recent_check(std::time::Duration::ZERO);
        if self.ui.recent_sessions.is_empty() {
            self.recent_checked = None;
            return Vec::new();
        }
        let now = self.clock_now();
        let stale = self
            .recent_checked
            .as_ref()
            .is_none_or(|(at, list, _)| now.saturating_duration_since(*at) > EXISTS_TTL || *list != self.ui.recent_sessions);
        // One check at a time: a share that doesn't answer holds one thread, not one more every few seconds.
        if stale && self.recent_checking.is_none() {
            let (tx, rx) = std::sync::mpsc::channel();
            let (list, repaint) = (self.ui.recent_sessions.clone(), self.recent_repaint.clone());
            let work = move || {
                let exists = list.iter().map(|p| Path::new(p).is_file()).collect();
                let _ = tx.send((list, exists));
                // After the send, and read now: a caller that came while the check ran has given its context since.
                let target = repaint.lock().ok().and_then(|r| r.clone());
                if let Some((ctx, viewport)) = target {
                    ctx.request_repaint_of(viewport);
                }
            };
            self.recent_checking = Some(rx);
            self.recent_opened_since.clear();
            if std::thread::Builder::new().name("recent-sessions".into()).spawn(work.clone()).is_err() {
                if cfg!(target_arch = "wasm32") {
                    // The browser has no threads: it is checked on this one.
                    work();
                    self.take_recent_check(std::time::Duration::ZERO);
                } else {
                    // No thread to spare, and checking on this one could hold the window. The answers stand, dated now so
                    // the next try is after [`EXISTS_TTL`], not on every frame.
                    self.recent_checking = None;
                    let standing = self.ui.recent_sessions.iter().map(|p| self.recent_answer(p)).collect();
                    self.recent_checked = Some((now, self.ui.recent_sessions.clone(), standing));
                }
            } else if self.ui.recent_sessions.iter().any(|p| self.recent_answer(p).is_none()) {
                self.take_recent_check(FIRST_ANSWER_WAIT);
            }
        }
        self.ui.recent_sessions.iter().map(|p| self.recent_answer(p).unwrap_or(true)).collect()
    }

    /// What the last check said of `path`, if it looked for it.
    fn recent_answer(&self, path: &str) -> Option<bool> {
        let (_, list, exists) = self.recent_checked.as_ref()?;
        exists.get(list.iter().position(|p| p == path)?).copied().flatten()
    }

    /// Take in the running check's answer if it comes within `wait`.
    fn take_recent_check(&mut self, wait: std::time::Duration) {
        use std::sync::mpsc::{RecvTimeoutError, TryRecvError};
        let Some(rx) = &self.recent_checking else { return };
        let answer = if wait.is_zero() {
            rx.try_recv().map_err(|e| e == TryRecvError::Empty)
        } else {
            rx.recv_timeout(wait).map_err(|e| e == RecvTimeoutError::Timeout)
        };
        match answer {
            Ok((list, exists)) => {
                let answers = list.iter().zip(exists).map(|(p, there)| (!self.recent_opened_since.contains(p)).then_some(there)).collect();
                self.recent_checked = Some((self.clock_now(), list, answers));
            }
            Err(running) if running => return,
            Err(_) => {}
        }
        self.recent_checking = None;
    }

    /// Test hook: check the list if that is due, and wait for the answer however long it takes.
    #[cfg(test)]
    pub(crate) fn finish_recent_check(&mut self) {
        self.recent_exists(None);
        self.take_recent_check(std::time::Duration::from_secs(60));
        assert!(self.recent_checking.is_none(), "the check answered");
        assert!(self.recent_checked.as_ref().is_some_and(|(_, list, _)| *list == self.ui.recent_sessions), "for the list as it is");
    }
}

/// The File › Open Recent submenu. During a pass its sessions are greyed out, as Open Session is.
pub fn menu(app: &mut SoundApp, ui: &mut egui::Ui) {
    ui.menu_button(crate::localization::text("Open Recent"), |ui| {
        if app.ui.recent_sessions.is_empty() {
            ui.add_enabled(false, egui::Button::new(crate::localization::text("No Recent Sessions")));
            return;
        }
        let exists = app.recent_exists(Some(ui.ctx()));
        let waits = app.engine.blocked_while_recording("session.open");
        let mut open = None;
        for (i, path) in app.ui.recent_sessions.iter().enumerate() {
            let here = exists.get(i).copied().unwrap_or(true);
            let text = if here { label(path) } else { crate::localized_format!("{}  (missing)", label(path)) };
            let why_not = if here {
                format!("{path}\n{}", crate::localization::text("Stop recording first"))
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
    let exists = app.recent_exists(None);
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

    /// A share that doesn't answer doesn't hold the window: the last answer stands, a new path counts as there, and no
    /// second check starts meanwhile. The answer is used when it comes, and checks go on after it.
    #[test]
    fn a_check_that_does_not_answer_leaves_the_last_answer_standing() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.advance_test_clock(std::time::Duration::ZERO);
        let paths = |names: &[&str]| names.iter().map(|n| format!("/nowhere/{n}.scraft")).collect::<Vec<_>>();
        app.ui.recent_sessions = paths(&["a", "b"]);
        app.finish_recent_check();
        assert_eq!(app.recent_exists(None), [false, false]);

        let (answer, hung) = std::sync::mpsc::channel();
        app.recent_checking = Some(hung);
        app.advance_test_clock(std::time::Duration::from_secs(60));
        app.ui.recent_sessions = paths(&["new", "a", "b"]);
        for _ in 0..3 {
            assert_eq!(app.recent_exists(None), [true, false, false]);
        }
        answer.send((paths(&["new", "a", "b"]), vec![true, true, false])).expect("the check is still the one waited for");
        assert_eq!(app.recent_exists(None), [true, true, false], "the late answer counts");
        app.advance_test_clock(std::time::Duration::from_secs(60));
        app.finish_recent_check();
        assert_eq!(app.recent_exists(None), [false; 3], "and the next check runs as before");
        app.ui.recent_sessions.clear();
        assert!(app.recent_exists(None).is_empty() && app.recent_checking.is_none(), "nothing to look for, no check");
    }

    /// What was found of a session before it was opened again isn't held against it, whether that answer was already in
    /// or its check was still running, here across Clear Recent. Later checks count as before.
    #[test]
    fn an_answer_from_before_a_session_was_opened_is_not_held_against_it() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.advance_test_clock(std::time::Duration::ZERO);
        let path = "/nowhere/a.scraft".to_string();
        let open = |app: &mut SoundApp, path: Option<&String>| {
            app.engine.path = path.cloned();
            app.note_recent_session();
        };
        app.ui.recent_sessions = vec![path.clone()];
        app.finish_recent_check();
        assert_eq!(app.recent_exists(None), [false]);
        open(&mut app, Some(&path));
        assert_eq!(app.recent_exists(None), [true], "the answer that was in");

        let (answer, running) = std::sync::mpsc::channel();
        app.recent_checking = Some(running);
        clear(&mut app);
        assert!(app.recent_exists(None).is_empty());
        open(&mut app, None);
        open(&mut app, Some(&path));
        answer.send((vec![path.clone()], vec![false])).expect("the check is still waited for");
        assert_eq!(app.recent_exists(None), [true], "the answer of the check that was running");

        app.advance_test_clock(std::time::Duration::from_secs(60));
        app.finish_recent_check();
        assert_eq!(app.recent_exists(None), [false]);
    }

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
