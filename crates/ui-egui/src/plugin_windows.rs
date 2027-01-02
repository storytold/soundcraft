//! Plugin windows (#2242): one reusable window, which a plain click on a used insert or instrument
//! slot shows its plugin in, and kept windows, which stay open while the reusable one changes.
//!
//! Every request to show, keep or close a plugin window goes through [`SoundApp::show_plugin_window`]
//! and its neighbours here, from the slots, their menus and the `window.plugin*` commands alike, so
//! the rules live in one place. A hosted plugin's own editor can take the same route later.

use crate::SoundApp;
use crate::panels::plugin_header;
use serde_json::{Value, json};
use soundcraft_model::TrackId;

/// A plugin window's slot: (track, insert index or `soundcraft_mix::INSTRUMENT_SLOT`).
pub type Slot = (TrackId, usize);

/// What an open plugin window does when another insert is clicked.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Role {
    /// Shows the next plugin a plain click asks for. At most one window has this role.
    Reusable,
    /// Stays open, showing its plugin, until it is closed.
    Kept,
}

impl Role {
    /// The role's name in command replies.
    pub fn id(self) -> &'static str {
        match self {
            Role::Reusable => "reusable",
            Role::Kept => "kept",
        }
    }
}

/// Focus moves for plugin windows, carried out when they are next drawn.
#[derive(Debug, Clone, Default)]
pub struct FocusRequests {
    /// The window to bring to the front and move focus into.
    pub into: Option<Slot>,
    /// The reusable window now shows `.0`: draw it where `.1`'s window stood. Swaps queued before
    /// a frame draws keep the first window's place.
    pub replaced: Option<(Slot, Slot)>,
    /// The slot widget focus goes back to, when that slot is next drawn: the one a window just
    /// closed was opened from. The slot asks for focus itself, in whichever window it is drawn.
    pub back: Option<egui::Id>,
    /// The slot `back` belongs to. Another copy of it drawn (an instrument insert also shows in
    /// its Inserts row) takes the focus instead when a whole pass draws no `back`, so the request
    /// can't wait for a hidden row and fire when it shows again.
    pub back_slot: Option<Slot>,
    /// The copy of `back_slot` seen while waiting, in each viewport that drew one: the viewport,
    /// the widget and the pass it was drawn in. Each viewport counts its own passes.
    pub back_stand_in: Vec<(egui::ViewportId, egui::Id, u64)>,
    /// The slot widget each open window was opened from, for `back`.
    pub openers: Vec<(Slot, egui::Id)>,
    /// The slot whose menu was open last, so a window opened from that menu returns focus there.
    pub menu_slot: Option<(Slot, egui::Id)>,
    /// A change to another window than the one with focus, spoken from the window that has it:
    /// (the window showing it, the words, when it was made in app uptime seconds).
    pub announce: Option<(Slot, String, f64)>,
    /// The window keyboard focus was in when the windows were last drawn.
    pub holder: Option<Slot>,
}

impl FocusRequests {
    /// Send focus back to `at`'s widget `.1` when it is next drawn, or nowhere.
    fn set_back(&mut self, at: Option<(Slot, egui::Id)>) {
        self.back = at.map(|(_, id)| id);
        self.back_slot = at.map(|(slot, _)| slot);
        self.back_stand_in.clear();
    }
}

/// How long a window's announcement shows as its Keep toggle's tooltip: long enough for a screen
/// reader to speak it and for a sighted user to read it (#2635).
pub(crate) const ANNOUNCEMENT_SECS: f64 = 6.0;

/// The egui id of a slot's plugin window. It stays with the slot, whatever the window's role.
pub fn window_id(at: Slot) -> egui::Id {
    egui::Id::unique(("plugin", at.0.0, at.1))
}

/// The letter of an insert slot.
pub(crate) fn slot_letter(slot: usize) -> char {
    char::from(b'A'.saturating_add(slot as u8))
}

/// "Insert A": what a window's title calls its slot.
pub(crate) fn slot_name(slot: usize) -> String {
    if slot == soundcraft_mix::INSTRUMENT_SLOT {
        crate::localization::text("Instrument").to_string()
    } else {
        crate::localized_format!("Insert {letter}", letter = slot_letter(slot))
    }
}

impl SoundApp {
    /// The role of `at`'s plugin window, if it is open.
    pub fn plugin_window_role(&self, at: Slot) -> Option<Role> {
        self.ui.plugin_windows.contains(&at).then(|| if self.ui.reusable_plugin_window == Some(at) { Role::Reusable } else { Role::Kept })
    }

    /// The reusable window's slot, if that window is open.
    pub(crate) fn reusable_plugin_window(&self) -> Option<Slot> {
        self.ui.reusable_plugin_window.filter(|r| self.ui.plugin_windows.contains(r))
    }

    /// Shows `at`'s plugin window and moves focus into it. A window already open for `at` comes to
    /// the front as it is, except that `keep` turns the reusable window into a kept one. Otherwise
    /// `keep` opens a kept window, and without it the reusable window shows `at`, replacing the
    /// plugin it showed (returned), or opens if there is none. A plugin's own editor goes with its
    /// slot's window: it opens with the window, closes when the slot leaves the window and comes forward with it.
    pub fn show_plugin_window(&mut self, at: Slot, keep: bool) -> (Role, Option<Slot>) {
        let reusable = self.reusable_plugin_window();
        let focus = &mut self.ui.plugin_window_focus;
        focus.into = Some(at);
        focus.set_back(None);
        // An announcement spoke of the roles before this change.
        focus.announce = None;
        if let Some((slot, id)) = focus.menu_slot.take()
            && slot == at
            && !focus.openers.iter().any(|(s, _)| *s == at)
        {
            focus.openers.push((at, id));
        }
        if self.ui.plugin_windows.contains(&at) {
            if keep && reusable == Some(at) {
                self.ui.reusable_plugin_window = None;
            }
            if self.slot_instance_outdated(at) {
                // The editor open now may be the replaced plugin's: the new one's opens instead.
                self.open_slot_editor(at);
            } else if let Some(p) = &self.player
                && p.editor_open(at.0, at.1)
            {
                // Opening an open editor raises it.
                let _ = p.open_editor(at.0, at.1);
            }
            return (self.plugin_window_role(at).unwrap_or(Role::Kept), None);
        }
        if keep {
            self.ui.plugin_windows.push(at);
            self.open_slot_editor(at);
            return (Role::Kept, None);
        }
        self.ui.reusable_plugin_window = Some(at);
        match reusable.and_then(|old| self.ui.plugin_windows.iter().position(|w| *w == old).map(|i| (i, old))) {
            Some((i, old)) => {
                self.ui.plugin_windows[i] = at;
                self.slot_left_window(old);
                let focus = &mut self.ui.plugin_window_focus;
                // `old` may not have been drawn yet: then the place is still its predecessor's.
                let place = match focus.replaced {
                    Some((pending, first)) if pending == old => first,
                    _ => old,
                };
                focus.replaced = Some((at, place));
                self.open_slot_editor(at);
                (Role::Reusable, Some(old))
            }
            None => {
                self.ui.plugin_windows.push(at);
                self.open_slot_editor(at);
                (Role::Reusable, None)
            }
        }
    }

    /// Shows `at`'s plugin in the open window of `old`, which stays where it is and as it was, kept or reusable. When `at`
    /// has a window already, that one comes to the front instead. `None` when `old` has no window.
    fn switch_plugin_window(&mut self, old: Slot, at: Slot) -> Option<(Role, Option<Slot>)> {
        let role = self.plugin_window_role(old)?;
        if self.ui.plugin_windows.contains(&at) {
            return Some(self.show_plugin_window(at, false));
        }
        let reusable = self.ui.reusable_plugin_window.replace(old);
        let shown = self.show_plugin_window(at, false);
        if role == Role::Kept {
            self.ui.reusable_plugin_window = reusable;
        }
        Some((role, shown.1))
    }

    /// Opens the own editor of the hosted plugin in `at`, if it has one, as its window opens. A
    /// failure goes to the status line. When a command just changed the session, the player
    /// doesn't have the change yet (it takes the session after the commands of a frame) and may
    /// replace the slot's instance with it: the editor then opens once the player has caught up
    /// (see `open_pending_editors`).
    pub(crate) fn open_slot_editor(&mut self, at: Slot) {
        if self.player_behind() {
            if !self.pending_editors.contains(&at) {
                self.pending_editors.push(at);
            }
            return;
        }
        self.open_editor_now(at);
    }

    /// A loaded preset gives its slots new instances, whose editors start closed: those open now open again.
    pub(crate) fn reopen_loaded_editors(&mut self, id: &str, params: &Value) {
        for at in self.engine.plugin_slots_moved(id, params) {
            if self.player.as_ref().is_some_and(|p| p.editor_open(at.0, at.1)) {
                self.reopening.push(self.deferred(at, false, false));
            }
        }
    }

    /// Whether `at`'s editor opens again once its new instance is there.
    pub(crate) fn reopens(&self, at: Slot) -> bool {
        self.reopening.iter().any(|d| d.key == at)
    }

    pub(crate) fn reopen_editors(&mut self) {
        for d in std::mem::take(&mut self.reopening) {
            if self.still_holds(&d) {
                self.open_editor_now(d.key);
            }
        }
    }

    /// Opens the editors that waited for the player to take the session, each only if its slot
    /// still has a window.
    pub(crate) fn open_pending_editors(&mut self) {
        for at in std::mem::take(&mut self.pending_editors) {
            if self.plugin_window_role(at).is_some() {
                self.open_editor_now(at);
            }
        }
    }

    /// Whether the player has yet to take the session, so its instance in `at` may not be the one
    /// the session now holds there. A change that keeps the slot's state generation can still
    /// replace the instance (a track's width, another document), so only the player being up to
    /// date, not the generations alone, tells that the instance is the session's.
    fn player_behind(&self) -> bool {
        self.player.is_some()
            && (self.engine.revision != self.last_rev
                || self.engine.state_generation_count() != self.last_gen_count
                || soundcraft_dsp::plugin_activity::releases() != self.last_releases)
    }

    /// Whether the player's instance in `at` is one it drops or replaces when it takes the
    /// session: the slot's plugin, channel count or state generation changed since it last did.
    /// A change elsewhere in the session leaves it alone, so an editor the user closed stays
    /// closed.
    fn slot_instance_outdated(&self, at: Slot) -> bool {
        let Some(p) = &self.player else { return false };
        if !self.player_behind() {
            return false;
        }
        let specs = soundcraft_mix::instance_specs(self.engine.session());
        let spec = specs.iter().find(|s| (s.track, s.slot) == at);
        let spec = spec.map(|s| (s.id.as_str(), s.ch, self.engine.state_generation(at.0, at.1)));
        !p.holds_instance(at.0, at.1, spec)
    }

    /// Opens the plugin's own editor in `at` because the user asks for it: inside the slot's window, which opens with
    /// it, or where one window can't go inside another, in a window of its own.
    pub(crate) fn open_own_editor(&mut self, at: Slot) -> Result<(), String> {
        let Some(p) = &self.player else { return Err("there is no audio engine to run the plugin".into()) };
        if self.services.native_window.is_none() || p.editor_open(at.0, at.1) {
            return p.open_editor(at.0, at.1);
        }
        if !self.ui.plugin_windows.contains(&at) {
            self.ui.plugin_windows.push(at);
        }
        self.plugin_docks.wants(at);
        Ok(())
    }

    fn open_editor_now(&mut self, at: Slot) {
        let Some(p) = &self.player else { return };
        // A change in it would let a save replace a stored state the plugin refused: that waits for the user to ask.
        if !p.has_editor(at.0, at.1) || p.state_refused(at.0, at.1) {
            return;
        }
        let Err(e) = self.open_own_editor(at) else { return };
        let reason = crate::localization::error_text(&e.to_string());
        let plugin = slot_plugin(self, at).unwrap_or_default();
        let name = crate::mix_window::plugin_info(&plugin).map_or(plugin.as_str(), |info| info.name);
        let status = format!("{name}: {reason}");
        self.ui.say(status);
    }

    /// What became of the own editor of the plugin in `at`, for a command's reply: a word, and the
    /// reason when it isn't open for a cause the user didn't choose. In English, as command
    /// replies are.
    pub(crate) fn editor_report(&self, at: Slot) -> (&'static str, Option<String>) {
        let Some(p) = &self.player else { return ("unavailable", Some("there is no audio engine to run the plugin".into())) };
        let hosted = slot_plugin(self, at).is_some_and(|plugin| soundcraft_mix::is_third_party(&plugin));
        if self.plugin_docks.waits(at) {
            return ("pending", Some("its window is opening; ask again in a moment".into()));
        }
        if self.pending_editors.contains(&at) {
            // Until then the player may still hold the replaced plugin's editor.
            return if hosted {
                ("pending", Some("the audio engine is still taking the last change; ask again in a moment".into()))
            } else {
                ("none", Some("the plugin has no editor of its own".into()))
            };
        }
        if p.editor_open(at.0, at.1) {
            return ("open", None);
        }
        let (error, refused) = (p.editor_error(at.0, at.1), p.state_refused(at.0, at.1));
        // A plugin that turned out to have no view when the user asked for it still holds its settings back.
        if !p.has_editor(at.0, at.1) && !(refused && error.is_some()) {
            // The player keeps no record of most built-in plugins, which always load.
            return if hosted && p.state_generation(at.0, at.1).is_none() {
                ("unavailable", Some("the plugin is not loaded".into()))
            } else {
                ("none", Some("the plugin has no editor of its own".into()))
            };
        }
        // Before a failure: the editor stays shut until the user asks for it, whatever became of the last try.
        if refused {
            let mut reason = "the plugin refused its saved settings, and opening its editor could replace them".to_string();
            if let Some(error) = error {
                reason.push_str("; it didn't open when asked to: ");
                reason.push_str(&error);
            }
            return ("held", Some(reason));
        }
        if let Some(reason) = error {
            return ("failed", Some(reason));
        }
        ("closed", None)
    }

    /// Closes `at`'s plugin window, if open, and sends focus back to the slot it was opened from.
    pub fn close_plugin_window(&mut self, at: Slot) -> bool {
        let open = self.ui.plugin_windows.contains(&at);
        self.ui.plugin_windows.retain(|w| *w != at);
        if self.ui.reusable_plugin_window == Some(at) {
            self.ui.reusable_plugin_window = None;
        }
        if open {
            let focus = &mut self.ui.plugin_window_focus;
            focus.announce = None;
            if let Some(&(slot, id)) = focus.openers.iter().find(|(s, _)| *s == at) {
                focus.set_back(Some((slot, id)));
            }
            if focus.into == Some(at) {
                focus.into = None;
            }
            self.slot_left_window(at);
        }
        open
    }

    /// Closes every plugin window and the plugins' own editors with them (Hide All Floating
    /// Windows, Close Window). Focus goes back to the slot the window that had it was opened from.
    pub fn close_all_plugin_windows(&mut self) {
        let windows = std::mem::take(&mut self.ui.plugin_windows);
        let focus = &mut self.ui.plugin_window_focus;
        let had_focus = focus.into.or(focus.holder).or(self.ui.reusable_plugin_window);
        if let Some(&(slot, id)) = had_focus.and_then(|w| focus.openers.iter().find(|(s, _)| *s == w)) {
            focus.set_back(Some((slot, id)));
        }
        focus.into = None;
        focus.replaced = None;
        focus.announce = None;
        focus.holder = None;
        self.ui.reusable_plugin_window = None;
        for at in windows {
            self.slot_left_window(at);
        }
    }

    /// Makes `at`'s open window kept, or the reusable one (the reusable window before it becomes
    /// kept, which is announced from `at`'s window). `None` when no window is open for `at`.
    pub fn set_plugin_window_kept(&mut self, at: Slot, kept: bool) -> Option<Role> {
        self.plugin_window_role(at)?;
        // Only the change just made is announced: an older announcement no longer holds.
        self.ui.plugin_window_focus.announce = None;
        if kept {
            if self.ui.reusable_plugin_window == Some(at) {
                self.ui.reusable_plugin_window = None;
            }
        } else {
            if let Some(old) = self.reusable_plugin_window().filter(|old| *old != at) {
                let words = crate::localized_format!("{place} is now a kept window", place = self.slot_place(old));
                self.ui.plugin_window_focus.announce = Some((at, words, self.last_frame.unwrap_or_default()));
            }
            self.ui.reusable_plugin_window = Some(at);
        }
        self.plugin_window_role(at)
    }

    /// "Vox · Insert A": the track and slot a window shows, as its title starts.
    pub(crate) fn slot_place(&self, at: Slot) -> String {
        let track = self.engine.session().track(at.0).map(|t| t.name.clone()).unwrap_or_default();
        format!("{track} · {}", slot_name(at.1))
    }

    /// `at` no longer has a window: forget where it was opened from, and close the plugin's own
    /// editor, which belongs to that window.
    fn slot_left_window(&mut self, at: Slot) {
        self.reopening.retain(|d| d.key != at);
        self.plugin_docks.left(at);
        let focus = &mut self.ui.plugin_window_focus;
        focus.openers.retain(|(s, _)| *s != at);
        if focus.announce.as_ref().is_some_and(|(s, ..)| *s == at) {
            focus.announce = None;
        }
        if focus.holder == Some(at) {
            focus.holder = None;
        }
        if let Some(p) = &self.player {
            p.close_editor(at.0, at.1);
        }
    }
}

/// A click on a used insert or instrument slot: with `keep` (Shift, see
/// `mix_window::modifiers::OPEN_EXTRA_WINDOW`) its plugin opens in a kept window; a plain click
/// shows it in the reusable window, or closes that window when it already shows this slot. A
/// kept window comes to the front. `opener` is the slot's widget, which focus returns to.
pub(crate) fn slot_click(app: &mut SoundApp, at: Slot, keep: bool, opener: egui::Id) {
    if let Some(name) = slot_plugin(app, at).and_then(|p| crate::mix_window::held_name(&p)) {
        app.ui.say(crate::mix_window::held_text(&name));
        return;
    }
    let p = json!({"track": at.0.0, "slot": slot_value(at.1), "keep": keep});
    let r = if !keep && app.plugin_window_role(at) == Some(Role::Reusable) {
        app.run("window.plugin_close", p)
    } else {
        app.ui.plugin_window_focus.menu_slot = Some((at, opener));
        app.run("window.plugin", p)
    };
    if let Err(e) = r {
        app.ui.say(crate::localization::error_text(&e));
    }
}

/// Every frame a used slot `at` is drawn: takes focus back when its window just closed. When the
/// widget the window was opened from isn't drawn for a whole pass (its row was hidden), the first
/// other copy of `at` drawn in that pass takes it in the next.
pub(crate) fn slot_drawn(app: &mut SoundApp, at: Slot, resp: &egui::Response) {
    let focus = &mut app.ui.plugin_window_focus;
    if focus.back.is_none() {
        return;
    }
    let take = if focus.back == Some(resp.id) {
        true
    } else if focus.back_slot == Some(at) {
        let (viewport, pass) = (resp.ctx.viewport_id(), resp.ctx.cumulative_pass_nr());
        match focus.back_stand_in.iter_mut().find(|(v, ..)| *v == viewport) {
            Some(&mut (_, id, p)) if p < pass && id == resp.id => true,
            // Another copy already stands in for this pass.
            Some(&mut (_, _, p)) if p == pass => false,
            Some(seen) => {
                *seen = (viewport, resp.id, pass);
                false
            }
            None => {
                focus.back_stand_in.push((viewport, resp.id, pass));
                false
            }
        }
    } else {
        false
    };
    if take {
        focus.set_back(None);
        resp.request_focus();
    }
}

/// The `slot` parameter for a slot: its insert index, or "instrument".
pub(crate) fn slot_value(slot: usize) -> Value {
    if slot == soundcraft_mix::INSTRUMENT_SLOT { json!("instrument") } else { json!(slot) }
}

/// The params doc of the `window.plugin` commands and `ui.plugin_thumbnail`.
pub(crate) fn params_doc(id: &str) -> Option<&'static str> {
    Some(match id {
        "window.plugin" => concat!(
            "{track: id|name, slot: 0..|\"a\"..|\"instrument\", keep?: bool, instead_of?: {track, slot}} — show the slot's plugin window: in the reusable ",
            "window (replacing what it showed, given as `replaced`), or with keep:true in a kept one, or with instead_of in the open window of another slot, which stays kept or reusable; ",
            "an open window comes to the front. Needs the open window. Reply: {track, slot, window: \"reusable\"|\"kept\", replaced, windows: [{track, slot, window}], ",
            "editor: \"open\"|\"none\" (the plugin has none)|\"failed\"|\"closed\" (the window was already open and its editor isn't: ",
            "the user closed it, or the plugin was loaded again; close the window and open it again to get it back)|\"pending\" (opens in a moment)|\"held\" ",
            "(it refused its saved settings)|\"unavailable\" (not loaded), editor_reason: string|null}"
        ),
        "window.plugin_close" => {
            "{track: id|name, slot} — close the slot's plugin window. Needs the open window. Reply: {track, slot, closed: bool, windows}"
        }
        "window.plugin_compare" => concat!(
            "{track: id|name, slot, side?: \"a\"|\"b\"} — switch a plugin between two sets of settings, A and B; B starts as a copy ",
            "of A, and without side it goes to the other one. The set that doesn't sound is kept until the session closes, not saved. ",
            "Needs the open window. Reply: {track, slot, side, windows}"
        ),
        "window.plugin_copy_settings" => {
            "{track: id|name, slot} — copy a plugin's settings. Needs the open window. Reply: {track, slot, plugin, windows}"
        }
        "window.plugin_paste_settings" => concat!(
            "{track: id|name, slot} — give a plugin the settings copied with window.plugin_copy_settings from one of its kind. ",
            "Needs the open window. Reply: {track, slot, plugin, windows}"
        ),
        "window.plugin_presets" => concat!(
            "{track: id|name, slot, show?: bool} — show or hide the list of presets in an open plugin window; without show, the other. ",
            "Needs the open window. Reply: {track, slot, shown: bool, windows}"
        ),
        "window.plugin_preset" => concat!(
            "{track: id|name, slot, preset?: name | step?: \"next\"|\"previous\"} — load one of the plugin's presets, or the one after or ",
            "before it (\"<factory default>\" first, then the user's own by name). Needs the open window. Reply: {track, slot, preset, windows}"
        ),
        "window.plugin_keep" => concat!(
            "{track: id|name, slot, kept: bool} — make an open plugin window kept, or the reusable one (the old reusable window ",
            "becomes kept). Needs the open window. Reply: {track, slot, window, windows}"
        ),
        "window.plugin_ask_again" => concat!(
            "{track: id|name, slot} — ask a plugin for its settings again after it once never came back from that. Until then a save, ",
            "bounce or move keeps the last ones known. It can hold SoundCraft up again. Needs the open window. ",
            "Reply: {track, slot, answered: bool, windows}"
        ),
        "ui.plugin_thumbnail" => concat!(
            "{track?: id|name, slot: 0..|\"instrument\"} — keep a picture of the slot's open plugin editor as that plugin's tile ",
            "(Windows only so far; track defaults to the selected one). Needs the open window. Reply: {plugin, thumbnail: path}"
        ),
        _ => return None,
    })
}

/// The `window.plugin` commands; `None` for other ids.
pub(crate) fn command(app: &mut SoundApp, id: &str, p: &Value) -> Option<Result<Value, String>> {
    if !soundcraft_engine::cmd::WINDOW_ONLY.contains(&id) {
        return None;
    }
    Some(run(app, id, p))
}

/// The reply about `at` with one more thing in it.
fn with(app: &SoundApp, at: Slot, key: &str, value: Value) -> Value {
    let mut v = reply(app, at, app.plugin_window_role(at));
    v[key] = value;
    v
}

fn run(app: &mut SoundApp, id: &str, p: &Value) -> Result<Value, String> {
    let at = slot_arg(app, id, p)?;
    match id {
        "window.plugin" => {
            let keep = match p.get("keep") {
                None | Some(Value::Null) => false,
                Some(v) => v.as_bool().ok_or_else(|| format!("{id}: `keep` must be true or false"))?,
            };
            let plugin = slot_plugin(app, at).ok_or_else(|| format!("{id}: no plugin in that slot"))?;
            // A window shows the plugin's parameters: without the plugin there is nothing to show.
            // A script waits here for its try, as for its other commands on a slot; the window's own thread doesn't.
            // Asked twice, as its try can end between the first answer and the reason for it.
            let mut again = true;
            while soundcraft_engine::cmd::plugin_info(&plugin).is_none() {
                if let Some(name) = crate::mix_window::held_name(&plugin) {
                    return Err(format!("{id}: `{name}` is switched off after a crash, so it has no window to show (plugins.load_again loads it)"));
                }
                if soundcraft_mix::plugin_trying(&plugin) {
                    return Err(format!("{id}: `{plugin}` has no window yet: it is still being tried or loaded before its first use"));
                }
                if let Some(why) = crate::mix_window::plugin_failure(&plugin) {
                    return Err(format!("{id}: `{plugin}` has no window to show: {why}"));
                }
                if !std::mem::take(&mut again) {
                    return Err(format!("{id}: `{plugin}` is not installed, so it has no window to show"));
                }
            }
            let (role, replaced) = match p.get("instead_of") {
                None | Some(Value::Null) => app.show_plugin_window(at, keep),
                Some(old) => {
                    let old = slot_arg(app, id, old)?;
                    app.switch_plugin_window(old, at).ok_or_else(|| format!("{id}: no plugin window is open for `instead_of`"))?
                }
            };
            let mut v = reply(app, at, Some(role));
            let (editor, reason) = app.editor_report(at);
            v["editor"] = json!(editor);
            v["editor_reason"] = json!(reason);
            v["replaced"] = replaced.map_or(Value::Null, |(t, s)| json!({"track": t.0, "slot": slot_value(s)}));
            Ok(v)
        }
        "window.plugin_close" => {
            let closed = app.close_plugin_window(at);
            let mut v = reply(app, at, None);
            v["closed"] = json!(closed);
            Ok(v)
        }
        "window.plugin_compare" => {
            let to_b = match p.get("side").map(Value::as_str) {
                None => None,
                Some(Some("a")) => Some(false),
                Some(Some("b")) => Some(true),
                Some(_) => return Err(format!("{id}: `side` must be \"a\" or \"b\"")),
            };
            let on_b = plugin_header::compare(app, at, to_b).map_err(|e| format!("{id}: {e}"))?;
            Ok(with(app, at, "side", json!(if on_b { "b" } else { "a" })))
        }
        "window.plugin_copy_settings" => {
            let plugin = plugin_header::copy(app, at).map_err(|e| format!("{id}: {e}"))?;
            Ok(with(app, at, "plugin", json!(plugin)))
        }
        "window.plugin_paste_settings" => {
            let plugin = plugin_header::paste(app, at).map_err(|e| format!("{id}: {e}"))?;
            Ok(with(app, at, "plugin", json!(plugin)))
        }
        "window.plugin_presets" => {
            if app.plugin_window_role(at).is_none() || at.1 == soundcraft_mix::INSTRUMENT_SLOT {
                return Err(format!("{id}: no insert's plugin window is open for that slot"));
            }
            let show = match p.get("show") {
                None | Some(Value::Null) => None,
                Some(v) => Some(v.as_bool().ok_or_else(|| format!("{id}: `show` must be true or false"))?),
            };
            let shown = plugin_header::show_list(app, at, show);
            Ok(with(app, at, "shown", json!(shown)))
        }
        "window.plugin_preset" => {
            let name = match (p.get("preset").and_then(Value::as_str), p.get("step").and_then(Value::as_str)) {
                (Some(name), None) => plugin_header::load(app, at, name).map(|()| name.to_owned()),
                (None, Some(step @ ("next" | "previous"))) => plugin_header::step(app, at, step == "next"),
                _ => Err("pass either `preset` (a name) or `step` (\"next\" or \"previous\")".into()),
            };
            let name = name.map_err(|e| format!("{id}: {e}"))?;
            Ok(with(app, at, "preset", json!(name)))
        }
        "window.plugin_ask_again" => {
            let plugin = slot_plugin(app, at).ok_or_else(|| format!("{id}: no plugin in that slot"))?;
            let answered = app.ask_plugin_again(at);
            let name = crate::mix_window::plugin_info(&plugin).map_or(plugin.as_str(), |p| p.name);
            app.ui.say(if answered {
                crate::localized_format!("{plugin} gave its settings", plugin = name)
            } else {
                crate::localized_format!("{plugin} has no settings to give now", plugin = name)
            });
            let mut v = reply(app, at, app.plugin_window_role(at));
            v["answered"] = json!(answered);
            Ok(v)
        }
        _ => {
            let kept = p.get("kept").and_then(Value::as_bool).ok_or_else(|| format!("{id}: `kept` (true or false) required"))?;
            let role = app.set_plugin_window_kept(at, kept).ok_or_else(|| format!("{id}: no plugin window is open for that slot"))?;
            Ok(reply(app, at, Some(role)))
        }
    }
}

/// The reply: the slot, its window's role (or null when closed) and every open plugin window.
fn reply(app: &SoundApp, at: Slot, role: Option<Role>) -> Value {
    let windows: Vec<Value> = app
        .ui
        .plugin_windows
        .iter()
        .map(|w| json!({"track": w.0.0, "slot": slot_value(w.1), "window": app.plugin_window_role(*w).map(Role::id)}))
        .collect();
    json!({"track": at.0.0, "slot": slot_value(at.1), "window": role.map(Role::id), "windows": windows})
}

/// `track` (id or name) and `slot`: an insert index from 0, its letter ("a" for the first), or
/// "instrument" for an instrument track's instrument.
fn slot_arg(app: &SoundApp, id: &str, p: &Value) -> Result<Slot, String> {
    let track = soundcraft_engine::cmd::track_param(&app.engine, id, p, "track")
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("{id}: `track` (id or name) required"))?;
    let slot = match p.get("slot") {
        Some(Value::Number(n)) => n.as_u64().and_then(|n| usize::try_from(n).ok()),
        Some(Value::String(s)) if s.eq_ignore_ascii_case("instrument") => Some(soundcraft_mix::INSTRUMENT_SLOT),
        Some(Value::String(s)) => match s.as_bytes() {
            [c] if c.is_ascii_alphabetic() => Some(usize::from(c.to_ascii_lowercase() - b'a')),
            _ => s.parse().ok(),
        },
        _ => None,
    };
    let slot = slot.ok_or_else(|| format!("{id}: `slot` must be an insert number from 0, its letter, or \"instrument\""))?;
    Ok((track, slot))
}

/// The plugin `at` holds, if any.
pub(crate) fn slot_plugin(app: &SoundApp, at: Slot) -> Option<String> {
    let t = app.engine.session().track(at.0)?;
    let ins = if at.1 == soundcraft_mix::INSTRUMENT_SLOT { t.instrument.as_ref() } else { t.mixer.inserts.get(at.1)?.as_ref() };
    ins.map(|i| i.plugin.clone())
}
