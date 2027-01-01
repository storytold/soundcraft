//! The AFL/PFL path row of I/O Setup, the AFL/PFL level window a Solo button opens, and the status
//! line of a Solo Mode change. The mixer side is `soundcraft_mix::listen`.

use crate::SoundApp;
use crate::controls::EditorUi as _;
use egui::vec2;
use serde_json::{Value, json};
use soundcraft_mix::{LISTEN_LEVEL_RANGE_DB, ListenMode};

/// The "AFL/PFL Path" row under the output paths: None or any output path, and "Unavailable" when
/// the chosen path does not fit the open device of `channels` outputs (0: none open).
pub(crate) fn afl_pfl_path_row(app: &mut SoundApp, ui: &mut egui::Ui, channels: usize) {
    let s = app.engine.session();
    let current = soundcraft_mix::afl_pfl_path_index(s);
    let paths: Vec<(String, soundcraft_model::ChannelFormat)> =
        s.outputs.iter().enumerate().map(|(i, p)| (p.name.clone(), if i == 0 { s.main_format() } else { p.format })).collect();
    let none = crate::localization::text("None").to_string();
    let shown = |i: usize| paths.get(i).map(|(name, fmt)| format!("{name} ({})", crate::localization::text(fmt.label())));
    let mut choice: Option<Value> = None;
    ui.horizontal(|ui| {
        let label = ui.label(crate::localization::text("AFL/PFL Path"));
        let combo =
            crate::controls::Picker::new("afl_pfl_path").selected_text(current.and_then(shown).unwrap_or_else(|| none.clone())).show_ui(ui, |ui| {
                if ui.choice(current.is_none(), &none).clicked() && current.is_some() {
                    choice = Some(Value::Null);
                }
                for (i, (name, _)) in paths.iter().enumerate() {
                    if ui.choice(current == Some(i), shown(i).unwrap_or_default()).clicked() && current != Some(i) {
                        choice = Some(json!(name));
                    }
                }
            });
        let combo = combo.response.labelled_by(label.id).on_hover_text(crate::localization::text("Where AFL and PFL solos are heard"));
        // Asked for by the AFL/PFL prompt's OK: the row comes into view with the keyboard focus.
        if std::mem::take(&mut app.focus_afl_pfl_path) {
            // I/O Setup may be a native window of its own, already open behind the main one: it comes forward.
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Focus);
            combo.request_focus();
            combo.scroll_to_me(Some(egui::Align::Center));
        }
        let unfit = current.is_some_and(|i| channels > 0 && !path_plays(app, i));
        if unfit {
            ui.label(crate::localization::text("Unavailable"));
        }
    });
    if let Some(path) = choice {
        // As every I/O Setup edit: a refusal is shown in the window, and success clears an older one.
        let ctx = ui.ctx().clone();
        let _ = super::windows::io_run(app, &ctx, "setup.afl_pfl_path", json!({"path": path}));
    }
}

/// Whether output path `i` has the device outputs it needs, and they can play: the main path always
/// does, and so does any path with no device open (nothing to judge by). An output of an added device that
/// is missing, stopped or not answering doesn't count, however many outputs it was given.
fn path_plays(app: &SoundApp, i: usize) -> bool {
    let Some(player) = app.player.as_ref().filter(|p| p.device_channels > 0) else { return true };
    let Some(p) = app.engine.session().outputs.get(i) else { return false };
    let first = usize::from(p.first_channel);
    i == 0 || (soundcraft_mix::output_path_fits(p, usize::from(player.device_channels)) && player.has_outputs(first..first + p.format.channels()))
}

/// A press on a Solo button with Command (Control on Windows and Linux) held, in AFL or PFL, while
/// the pointer is down and in the frame after it lets go.
#[derive(Debug, Clone, Copy)]
pub(crate) struct LevelPress {
    /// Where the press began (the pointer's height) and the level then; `None` for a press that
    /// only closed the window or set 0 dB, and opened nothing to follow.
    start: Option<(f32, f32)>,
    /// The pointer moved far enough to be a drag.
    dragged: bool,
    /// The native window the press was in: its pointer is the one followed.
    viewport: egui::ViewportId,
    /// Let go in an earlier frame: any further press is a new one.
    over: bool,
    /// The mode and the document the level was read in: a press outlives neither.
    mode: ListenMode,
    epoch: u64,
}

impl LevelPress {
    /// Its click is still to come: the press is held, or let go in this frame.
    pub(crate) fn owns_click(&self) -> bool {
        !self.over
    }
}

/// Points the pointer moves before a press counts as a drag.
const DRAG_FROM: f32 = 3.0;
/// How far the fader moves (0..1 of its travel) for each point the pointer is dragged.
const DRAG_PER_POINT: f32 = 0.003;

/// A press with Command (Control on Windows and Linux) on a Solo button in AFL or PFL, at `y`: the
/// level window opens there, and follows the pointer while it is held ([`listen_level`]). With
/// Control as well on macOS, or Shift elsewhere, it sets the level to 0 dB instead; on a window that
/// is open, it closes it. The solo itself never changes.
pub(crate) fn level_press(app: &mut SoundApp, mods: egui::Modifiers, at: egui::Pos2, viewport: egui::ViewportId, here: bool) {
    let Some(mode) = soundcraft_mix::listen_mode(app.engine.session()) else { return };
    let zero = if mods.mac_cmd { mods.ctrl } else { mods.shift };
    if zero {
        let _ = app.run("mix.afl_pfl_level", json!({"reset": true}));
        app.level_press = Some(LevelPress { start: None, dragged: false, viewport, over: false, mode, epoch: app.doc_epoch });
    } else if app.ui.show_listen_level || app.listen_level_closed_by_press {
        // Open (or closed by this very press, outside it): this press closes it.
        app.ui.show_listen_level = false;
        app.level_press = Some(LevelPress { start: None, dragged: false, viewport, over: false, mode, epoch: app.doc_epoch });
    } else {
        app.ui.show_listen_level = true;
        app.listen_level_at = here.then_some(at);
        let db = soundcraft_mix::listen_level_db(app.engine.session(), mode);
        app.level_press = Some(LevelPress { start: Some((at.y, db)), dragged: false, viewport, over: false, mode, epoch: app.doc_epoch });
    }
}

/// What the pointer does in this frame to a press [`level_press`] began: held, it drags the level
/// (up is louder); let go after a drag, the window closes; let go without one, it stays open for
/// the keys, until a click outside or Esc. The press is over in the first frame nothing is held or
/// let go.
pub(crate) fn level_follow(app: &mut SoundApp, down: bool, released: bool, at: Option<egui::Pos2>) {
    let Some(mut press) = app.level_press else { return };
    // Over once nothing is held or let go, or a press after the release is a new one.
    if (!down && !released) || (press.over && down) {
        app.level_press = None;
        return;
    }
    // The level it began from belongs to its mode and document: another mode, or another session, ends
    // the drag there, changing nothing.
    if soundcraft_mix::listen_mode(app.engine.session()) != Some(press.mode) || press.epoch != app.doc_epoch {
        press.start = None;
    }
    if let (Some((y, db)), Some(at)) = (press.start, at) {
        let dy = y - at.y;
        press.dragged |= dy.abs() > DRAG_FROM;
        // Also in the frame it lets go: a last move that came with the release counts.
        if press.dragged
            && (down || released)
            && let Some(mode) = soundcraft_mix::listen_mode(app.engine.session())
        {
            let (low, high) = LISTEN_LEVEL_RANGE_DB;
            let to = soundcraft_model::fader_pos_to_db(soundcraft_model::fader_db_to_pos(db) + dy * DRAG_PER_POINT).clamp(low, high);
            if (to - soundcraft_mix::listen_level_db(app.engine.session(), mode)).abs() > 0.01 {
                let _ = app.run("mix.afl_pfl_level", json!({"mode": mode.id(), "db": to}));
            }
        }
    }
    if released {
        if press.dragged {
            app.ui.show_listen_level = false;
        } else if press.start.is_some() {
            // Opened by a click: the keys go to its fader.
            app.focus_listen_level = true;
        }
        press.over = true;
    }
    app.level_press = Some(press);
}

/// Follows the press [`level_press`] began when it was in the native window `ctx` is drawing: the
/// main window, or the Mix window on its own, whose pointer only its own pass sees.
pub(crate) fn follow_press(app: &mut SoundApp, ctx: &egui::Context) {
    let here = ctx.viewport_id();
    let (pressed, down, released, at) =
        ctx.input(|i| (i.pointer.any_pressed(), i.pointer.any_down(), i.pointer.any_released(), i.pointer.interact_pos()));
    if here != egui::ViewportId::ROOT {
        // A press in the Mix window on its own that is not a Command-press on Solo is a press
        // outside the level window, which is in the main window.
        let own = app.level_press.is_some_and(|p| p.viewport == here && !p.over);
        if pressed && !own && app.ui.show_listen_level {
            app.ui.show_listen_level = false;
            app.listen_level_closed_by_press = true;
        }
    }
    if app.level_press.is_some_and(|p| p.viewport == here) {
        level_follow(app, down, released, at);
    }
    // Opened by a click there, or from the keyboard: the keys go to the main window, where its fader is.
    if here != egui::ViewportId::ROOT && app.focus_listen_level {
        ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Focus);
    }
}

/// The level window of the solo mode in effect, "AFL Level" or "PFL Level", while it is open: a
/// fader on the same dB taper as the mixer's faders, its value, the listen bus's held peak, and a
/// 0 dB button. It opens on the press of a Command-click on a Solo button and follows a drag from
/// there; let go after a drag, it closes, and after a plain click it stays open until a click
/// outside or Esc, so the keys and a screen reader can set it. It closes by itself in SIP.
pub(crate) fn listen_level(app: &mut SoundApp, ctx: &egui::Context) {
    // A press in the main window is followed here; one in the Mix window on its own, in its pass.
    follow_press(app, ctx);
    if app.level_press.is_some_and(|p| p.viewport != ctx.viewport_id()) && !app.ui.mix_separate {
        // That window went away with the press held.
        app.level_press = None;
    }
    let (down, released) = ctx.input(|i| (i.pointer.any_down(), i.pointer.any_released()));
    // The press that closed the window is over once nothing is held or let go in this frame.
    if !down && !released {
        app.listen_level_closed_by_press = false;
    }
    let was_open = egui::Id::unique("afl_pfl_level_was_open");
    let Some(mode) = soundcraft_mix::listen_mode(app.engine.session()).filter(|_| app.ui.show_listen_level) else {
        app.ui.show_listen_level = false;
        // No fader to give the keys to: no window asks for them again.
        app.focus_listen_level = false;
        ctx.data_mut(|d| d.insert_temp(was_open, false));
        return;
    };
    let mut open = true;
    let title = match mode {
        ListenMode::Afl => "AFL Level",
        ListenMode::Pfl => "PFL Level",
    };
    let db = soundcraft_mix::listen_level_db(app.engine.session(), mode);
    let (low, high) = LISTEN_LEVEL_RANGE_DB;
    let mut pos = soundcraft_model::fader_db_to_pos(db);
    // The held peak, as the mixer's meters hold theirs.
    let peak = app.listen_meter.hold.iter().fold(0.0f32, |m, x| m.max(*x));
    let shown_db = |db: f32| if db <= low { "-∞ dB".to_string() } else { format!("{db:+.1} dB") };
    let mut set: Option<Value> = None;
    let opened = !ctx.data(|d| d.get_temp::<bool>(was_open)).unwrap_or(false);
    let mut window = egui::Window::new(crate::localization::text(title))
        .id(egui::Id::unique(title))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .default_size(vec2(280.0, 80.0));
    if opened && let Some(at) = app.listen_level_at {
        // Beside the Solo button it opened from.
        window = window.current_pos(at + vec2(12.0, -40.0));
    }
    let focus = std::mem::take(&mut app.focus_listen_level);
    let fader_key = egui::Id::unique("afl_pfl_level_fader");
    let shown = window.show(ctx, |ui| {
        ui.horizontal(|ui| {
            // A screen reader sets the level in dB, not the fader's travel: its request is taken before
            // the slider reads it as travel. The slider's id is known from the pass before.
            let mut asked: Option<f32> = None;
            // Only the fader of this mode and session: a request queued for another's sets nothing,
            // and isn't left for the slider to read as travel either.
            let fader_of = (mode, app.doc_epoch);
            if let Some((fader_id, of)) = ui.data(|d| d.get_temp::<(egui::Id, (ListenMode, u64))>(fader_key)) {
                use egui::accesskit::{Action, ActionData};
                ui.input_mut(|i| {
                    i.events.retain(|e| match e {
                        egui::Event::AccessKitActionRequest(r) if r.action == Action::SetValue && r.target_node == fader_id.accesskit_id() => {
                            if let (true, Some(ActionData::NumericValue(v))) = (of == fader_of, &r.data)
                                && v.is_finite()
                            {
                                asked = Some((*v as f32).clamp(low, high));
                            }
                            false
                        }
                        _ => true,
                    });
                });
            }
            if let Some(db) = asked {
                pos = soundcraft_model::fader_db_to_pos(db);
                set = Some(json!({"mode": mode.id(), "db": db}));
            }
            let fader = ui.add(egui::Slider::new(&mut pos, 0.0..=soundcraft_model::fader_db_to_pos(high)).show_value(false));
            ui.data_mut(|d| d.insert_temp(fader_key, (fader.id, fader_of)));
            let name = crate::localization::text(title);
            let level = soundcraft_model::fader_pos_to_db(pos);
            fader.widget_info(|| egui::WidgetInfo::slider(true, f64::from(level), name));
            ui.ctx().accesskit_node_builder(fader.id, |n| {
                n.set_min_numeric_value(f64::from(low));
                n.set_max_numeric_value(f64::from(high));
                n.set_numeric_value(f64::from(level));
                n.clear_numeric_value_step();
            });
            if focus {
                fader.request_focus();
            }
            ui.label(shown_db(soundcraft_model::fader_pos_to_db(pos)));
            if fader.changed() && asked.is_none() {
                set = Some(json!({"mode": mode.id(), "db": soundcraft_model::fader_pos_to_db(pos)}));
            }
            if ui.button(crate::localization::text("0 dB")).clicked() {
                set = Some(json!({"mode": mode.id(), "reset": true}));
            }
        });
        let peak_db = if peak > 0.0 { 20.0 * peak.log10() } else { low };
        ui.label(crate::localized_format!("Peak: {level}", level = shown_db(peak_db)));
    });
    if opened {
        craft_ui::contract::announce(ctx, crate::localization::text(title).to_string(), craft_ui::contract::Politeness::Polite);
    }
    super::escape::window(ctx, &shown, &mut open);
    // A press outside closes it, once it has been shown and unless it is the press that opened it
    // (that press is followed above, not a click elsewhere).
    if !opened
        && app.level_press.is_none_or(|p| p.start.is_none())
        && let Some(rect) = shown.as_ref().map(|s| s.response.rect)
        && ctx.input(|i| i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|p| !rect.contains(p)))
    {
        open = false;
        app.listen_level_closed_by_press = true;
    }
    ctx.data_mut(|d| d.insert_temp(was_open, open));
    if let Some(p) = set {
        let _ = app.run("mix.afl_pfl_level", p);
    }
    app.ui.show_listen_level &= open;
}

/// A Command-click (Control-click on Windows and Linux) on a Solo button in AFL or PFL that no
/// press began, such as one from the keyboard or a screen reader: opens the level window, or
/// closes it, or with Control (Shift) as well sets 0 dB. A pointer click was handled on its press
/// ([`level_press`]), so its click does nothing more.
pub(crate) fn solo_level_click(app: &mut SoundApp, mods: egui::Modifiers) {
    if app.level_press.is_some() {
        return;
    }
    let zero = if mods.mac_cmd { mods.ctrl } else { mods.shift };
    if zero {
        let _ = app.run("mix.afl_pfl_level", json!({"reset": true}));
    } else if app.ui.show_listen_level {
        app.ui.show_listen_level = false;
    } else if !app.listen_level_closed_by_press {
        app.ui.show_listen_level = true;
        app.focus_listen_level = true;
        // Not beside a button an earlier press was on.
        app.listen_level_at = None;
    }
}

/// A Solo Mode menu leaf: switches the mode. The status line says what it switched to, as for
/// every other way the mode changes ([`SoundApp::follow_solo_mode`]).
pub(crate) fn solo_mode_menu(app: &mut SoundApp, id: &str, params: Value) {
    let _ = app.run(id, params);
}

/// The solo mode the status line last said (or found when the app started): the mode in effect and,
/// in AFL or PFL, the path (its place and name) and whether it is missing on the open device.
#[derive(Debug, Default)]
pub(crate) struct SoloSeen {
    mode: Option<ListenMode>,
    path: Option<usize>,
    name: String,
    lacking: bool,
}

/// The outputs of the device a player of `channels` plays on, if any: the silent clock that plays
/// with no audio device has none, and no device to judge the path by.
pub(crate) fn device_outputs(channels: Option<u16>) -> Option<usize> {
    channels.map(usize::from).filter(|channels| *channels > 0)
}

/// The commands whose `cleared` lists the solos a switch into PFL cleared.
fn clears_for_pfl(id: &str) -> bool {
    matches!(id, "options.solo_mode" | "options.solo_mode_pfl" | "setup.afl_pfl_path" | "setup.io" | "setup.main_format" | "file.import_session_data")
}

impl SoundApp {
    /// After the command `id` returned `result`: notes the solos a switch into PFL cleared, and says
    /// the solo mode if the command changed it ([`Self::follow_solo_mode`]).
    pub(crate) fn follow_solo_mode_after(&mut self, id: &str, result: &Value) {
        // (Undo and Redo clear the solos only where PFL stays in effect, which says nothing.)
        if clears_for_pfl(id) && result["cleared"].as_array().is_some_and(|c| !c.is_empty()) {
            self.solos_cleared = true;
        }
        let after_open = std::mem::take(&mut self.solo_after_open);
        // An I/O Setup edit, a main format change, or Undo or Redo of one, that leaves the path where
        // it was has renamed it: no news.
        self.follow_solo_mode(after_open, matches!(id, "setup.io" | "setup.main_format" | "edit.undo" | "edit.redo"));
    }

    /// Once a frame: what no command changed, such as a device with more or fewer outputs, or a
    /// session recovered. Said after a line said since the last frame (the device's, the
    /// recovery's), which is about the same news, rather than in its place.
    pub(crate) fn follow_solo_frame(&mut self) {
        // The mix hears the AFL/PFL path only where all of it plays, as [`path_plays`] says: it
        // learns which outputs can't, as further devices come and go.
        if let Some(player) = &self.player {
            player.refresh_unplayable_outputs();
        }
        self.follow_solo_mode(true, false);
        self.solo_frame_mark = self.ui.announcements;
    }

    /// The outputs of the open device, if any.
    fn solo_device(&self) -> Option<usize> {
        device_outputs(self.player.as_ref().map(|player| player.device_channels))
    }

    /// The solo mode in effect now: the mode, the path's place and name, and whether it is missing on
    /// the open device.
    fn solo_now(&self) -> (Option<ListenMode>, Option<usize>, &str, bool) {
        let s = self.engine.session();
        let mode = soundcraft_mix::listen_mode(s);
        let path = mode.and_then(|_| soundcraft_mix::afl_pfl_path_index(s));
        let output = path.and_then(|i| s.outputs.get(i));
        // The main path always plays; another needs its outputs on a device that can play them.
        let lacking = path.is_some_and(|i| self.solo_device().is_some() && !path_plays(self, i));
        (mode, path, output.map_or("", |p| p.name.as_str()), lacking)
    }

    /// Takes the solo mode in effect as said, saying nothing: when the app starts.
    pub(crate) fn take_solo_mode(&mut self) {
        let (mode, path, name, lacking) = self.solo_now();
        self.solo_seen = Some(SoloSeen { mode, path, name: name.to_owned(), lacking });
    }

    /// Says the solo mode in effect on the status line when it changes, whatever changed it: a menu, a
    /// command from anywhere, Undo or Redo, another session, its AFL/PFL path set or deleted, or a
    /// device with more or fewer outputs, which the path then fits or not. Once per change; nothing
    /// otherwise, so a newer line stays. A device gone says nothing (its own line says so), nor does a
    /// `rename` of the path. With `join`, the line goes after one said since the last frame (a session
    /// opened, a device found), never after its own or an older one. Allocates only when it changes.
    pub(crate) fn follow_solo_mode(&mut self, join: bool, rename: bool) {
        let cleared = std::mem::take(&mut self.solos_cleared);
        let device = self.solo_device();
        let (mode, path, name, lacking) = self.solo_now();
        let Some(seen) = &self.solo_seen else {
            self.take_solo_mode();
            return;
        };
        let same_place = seen.mode == mode && seen.path == path;
        if seen.mode == mode && seen.lacking == lacking && seen.name == name {
            // The same path, also when another output went or moved and its place in the list changed.
            if !same_place {
                self.take_solo_mode();
            }
            return;
        }
        // A device gone: what the line said last stays the news, until a device the path fits or not.
        // (Another name at the same place is another path, as in another session: news.)
        if same_place && device.is_none() && seen.name == name {
            return;
        }
        if same_place && rename && (seen.lacking == lacking || device.is_none()) {
            // With no device there is nothing new to judge the path by: what was last said of it stays.
            let was = seen.lacking;
            self.take_solo_mode();
            if let Some(seen) = &mut self.solo_seen {
                seen.lacking = was;
            }
            return;
        }
        let line = solo_mode_line(mode, name, lacking, cleared);
        self.take_solo_mode();
        let fresh = self.ui.announcements != self.solo_said_at && self.ui.announcements != self.solo_frame_mark;
        let before = self.ui.status.trim_end();
        let before = before.strip_suffix('.').unwrap_or(before);
        let said = if join && fresh && !before.is_empty() { format!("{before}. {line}") } else { line };
        self.ui.say(said);
        self.solo_said_at = self.ui.announcements;
    }
}

/// The status line for solo mode `mode` (`None`: SIP): where AFL and PFL are heard, on the path
/// `path`, or that the path is missing on the open device (`lacking`), so solos are heard nowhere;
/// and whether the switch into PFL cleared the solos.
fn solo_mode_line(mode: Option<ListenMode>, path: &str, lacking: bool, cleared: bool) -> String {
    let mode = match mode {
        Some(ListenMode::Pfl) => "PFL",
        Some(ListenMode::Afl) => "AFL",
        None => return crate::localization::text("Solo Mode: SIP").to_string(),
    };
    match (lacking, mode == "PFL" && cleared) {
        (true, true) => {
            crate::localized_format!("Solo Mode: {mode} ({path} unavailable: solos aren't heard), solos cleared", mode = mode, path = path)
        }
        (true, false) => crate::localized_format!("Solo Mode: {mode} ({path} unavailable: solos aren't heard)", mode = mode, path = path),
        (false, true) => crate::localized_format!("Solo Mode: {mode} (to {path}), solos cleared", mode = mode, path = path),
        (false, false) => crate::localized_format!("Solo Mode: {mode} (to {path})", mode = mode, path = path),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Services, SoundApp};
    use egui::Modifiers;

    /// An app with one track and a stereo "Phones" path on channels 3-4.
    fn app() -> SoundApp {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        app.run("track.new", json!({"kind": "audio", "name": "A"})).unwrap();
        app.run("setup.io", json!({"action": "create_output", "name": "Phones", "first_channel": 2, "format": "stereo"})).unwrap();
        app
    }

    #[test]
    fn the_status_line_words_each_solo_mode() {
        assert_eq!(solo_mode_line(Some(ListenMode::Afl), "Phones", false, false), "Solo Mode: AFL (to Phones)");
        assert_eq!(solo_mode_line(Some(ListenMode::Afl), "Phones", true, false), "Solo Mode: AFL (Phones unavailable: solos aren't heard)");
        assert_eq!(
            solo_mode_line(Some(ListenMode::Pfl), "Phones", true, true),
            "Solo Mode: PFL (Phones unavailable: solos aren't heard), solos cleared"
        );
        assert_eq!(solo_mode_line(Some(ListenMode::Pfl), "Phones", false, true), "Solo Mode: PFL (to Phones), solos cleared");
        assert_eq!(solo_mode_line(None, "", false, false), "Solo Mode: SIP");
    }

    /// A player on a device of `outputs` outputs (0: the silent clock).
    fn set_device(app: &mut SoundApp, outputs: u16) {
        let mut player = soundcraft_playback::Player::new(app.engine.session_arc());
        (player.device_channels, player.main_device_channels) = (outputs, outputs);
        app.player = Some(player);
    }

    /// An app on a device of `outputs` outputs, with "Phones" (channels 3-4) as the AFL/PFL path.
    fn on_device(outputs: u16) -> SoundApp {
        let mut app = app();
        set_device(&mut app, outputs);
        app.run("setup.afl_pfl_path", json!({"path": "Phones"})).unwrap();
        app
    }

    /// The control port's and agents' route: a command, not the menu, says the mode it set, once.
    #[test]
    fn a_solo_mode_command_says_the_mode_and_a_path_the_device_lacks() {
        let mut app = on_device(2);
        app.ui.say("an older line".into());
        app.run("options.solo_mode", json!({"mode": "afl"})).unwrap();
        assert_eq!(app.ui.status, "Solo Mode: AFL (Phones unavailable: solos aren't heard)");
        // Said once: a newer line stays, through more commands and frames that change nothing.
        app.ui.say("a newer line".into());
        app.run("options.solo_mode", json!({"mode": "afl"})).unwrap();
        app.follow_solo_frame();
        assert_eq!(app.ui.status, "a newer line");
        app.run("options.solo_mode_pfl", json!({})).unwrap();
        assert_eq!(app.ui.status, "Solo Mode: PFL (Phones unavailable: solos aren't heard)");
        app.run("mix.solo", json!({"tracks": ["A"], "value": true})).unwrap();
        app.run("options.solo_mode", json!({"mode": "sip"})).unwrap();
        assert_eq!(app.ui.status, "Solo Mode: SIP");
        app.run("options.solo_mode", json!({"mode": "pfl"})).unwrap();
        assert_eq!(app.ui.status, "Solo Mode: PFL (Phones unavailable: solos aren't heard), solos cleared");
    }

    #[test]
    fn undo_and_redo_say_the_mode_they_bring_back() {
        let mut app = on_device(4);
        app.run("options.solo_mode", json!({"mode": "afl"})).unwrap();
        assert_eq!(app.ui.status, "Solo Mode: AFL (to Phones)");
        app.run("setup.afl_pfl_path", json!({"path": "Out 1-2"})).unwrap();
        assert_eq!(app.ui.status, "Solo Mode: AFL (to Out 1-2)");
        app.run("edit.undo", json!({})).unwrap();
        assert_eq!(app.ui.status, "Solo Mode: AFL (to Phones)");
        app.run("edit.redo", json!({})).unwrap();
        assert_eq!(app.ui.status, "Solo Mode: AFL (to Out 1-2)");
    }

    #[test]
    fn deleting_the_path_says_sip() {
        let mut app = on_device(4);
        app.run("options.solo_mode", json!({"mode": "afl"})).unwrap();
        app.run("setup.io", json!({"action": "delete_output", "name": "Phones"})).unwrap();
        assert_eq!(app.ui.status, "Solo Mode: SIP");
        app.run("edit.undo", json!({})).unwrap();
        assert_eq!(app.ui.status, "Solo Mode: AFL (to Phones)");
        app.run("setup.afl_pfl_path", json!({"path": null})).unwrap();
        assert_eq!(app.ui.status, "Solo Mode: SIP");
    }

    /// Another session opened: its solo mode, where it differs, goes after what the opening says.
    #[test]
    fn opening_a_session_says_its_solo_mode_after_it() {
        let scratch = tempfile::tempdir().unwrap();
        let path = scratch.path().join("Listen.scraft");
        let mut app = on_device(2);
        app.run("options.solo_mode", json!({"mode": "afl"})).unwrap();
        app.run("session.save_as", json!({"path": path})).unwrap();
        app.run("session.new", json!({"force": true})).unwrap();
        assert_eq!(app.ui.status, "Solo Mode: SIP");
        app.run("session.open", json!({"path": path})).unwrap();
        assert_eq!(app.ui.status, "Opened Listen. Solo Mode: AFL (Phones unavailable: solos aren't heard)");
        // The same mode again says only what opening says.
        app.run("session.open", json!({"path": path})).unwrap();
        assert_eq!(app.ui.status, "Opened Listen");
    }

    /// A device with fewer or more outputs: said once when the path stops fitting, and again when it
    /// fits, after a line about the device said since the last frame, and in place of anything older
    /// or its own; frames in between, and a device gone, say nothing.
    #[test]
    fn a_device_channel_count_change_says_whether_the_path_fits() {
        let mut app = on_device(4);
        app.run("options.solo_mode", json!({"mode": "afl"})).unwrap();
        app.follow_solo_frame();
        app.ui.say("Audio output: Small is in use.".into());
        set_device(&mut app, 2);
        app.follow_solo_frame();
        assert_eq!(app.ui.status, "Audio output: Small is in use. Solo Mode: AFL (Phones unavailable: solos aren't heard)");
        app.ui.say("a newer line".into());
        app.follow_solo_frame();
        assert_eq!(app.ui.status, "a newer line");
        // No device, or the silent clock: nothing to judge by, and nothing said over the device's own line.
        app.ui.say("Audio output: Small is unavailable.".into());
        set_device(&mut app, 0);
        app.follow_solo_frame();
        app.player = None;
        app.follow_solo_frame();
        assert_eq!(app.ui.status, "Audio output: Small is unavailable.");
        // A device found with nothing said about it, under an old line: the line is replaced, not grown.
        set_device(&mut app, 8);
        app.follow_solo_frame();
        assert_eq!(app.ui.status, "Solo Mode: AFL (to Phones)");
        set_device(&mut app, 2);
        app.follow_solo_frame();
        assert_eq!(app.ui.status, "Solo Mode: AFL (Phones unavailable: solos aren't heard)", "not joined to its own line");
    }

    /// A command in the drain judges the path by the device open now, even one opened earlier in the
    /// same frame.
    #[test]
    fn a_command_judges_the_path_by_the_device_open_now() {
        let mut app = on_device(4);
        set_device(&mut app, 2);
        app.run("options.solo_mode", json!({"mode": "afl"})).unwrap();
        assert_eq!(app.ui.status, "Solo Mode: AFL (Phones unavailable: solos aren't heard)");
    }

    /// Another session whose path is another output at the same place: said.
    #[test]
    fn another_session_with_another_path_in_the_same_place_is_said() {
        let scratch = tempfile::tempdir().unwrap();
        let (a, b) = (scratch.path().join("A.scraft"), scratch.path().join("B.scraft"));
        let mut app = on_device(8);
        app.run("options.solo_mode", json!({"mode": "afl"})).unwrap();
        app.run("session.save_as", json!({"path": a})).unwrap();
        app.run("setup.io", json!({"action": "delete_output", "name": "Phones"})).unwrap();
        app.run("setup.io", json!({"action": "create_output", "name": "Cue", "first_channel": 2, "format": "stereo"})).unwrap();
        app.run("setup.afl_pfl_path", json!({"path": "Cue"})).unwrap();
        app.run("options.solo_mode", json!({"mode": "afl"})).unwrap();
        app.run("session.save_as", json!({"path": b})).unwrap();
        app.run("session.open", json!({"path": a})).unwrap();
        assert_eq!(app.ui.status, "Opened A. Solo Mode: AFL (to Phones)");
        app.run("session.open", json!({"path": b})).unwrap();
        assert_eq!(app.ui.status, "Opened B. Solo Mode: AFL (to Cue)");
        // With no device open the same: another session's path is news, not a device gone.
        app.player = None;
        app.run("session.open", json!({"path": a})).unwrap();
        assert_eq!(app.ui.status, "Opened A. Solo Mode: AFL (to Phones)", "no device");
        app.run("session.open", json!({"path": b})).unwrap();
        assert_eq!(app.ui.status, "Opened B. Solo Mode: AFL (to Cue)", "no device");
    }

    /// A rename of the path keeps the mode and where it is heard: nothing is said over a newer line.
    #[test]
    fn renaming_the_path_says_nothing() {
        let mut app = on_device(4);
        app.run("options.solo_mode", json!({"mode": "afl"})).unwrap();
        app.ui.say("a newer line".into());
        app.run("setup.io", json!({"action": "rename_output", "name": "Phones", "new_name": "Cans"})).unwrap();
        assert_eq!(app.ui.status, "a newer line");
        app.run("setup.afl_pfl_path", json!({"path": "Out 1-2"})).unwrap();
        app.run("setup.afl_pfl_path", json!({"path": "Cans"})).unwrap();
        assert_eq!(app.ui.status, "Solo Mode: AFL (to Cans)");
    }

    /// Undo and Redo of a rename of the path, and the main path renamed by a wider main format while
    /// it is the path, keep the mode and where it is heard: nothing is said over a newer line.
    #[test]
    fn undo_redo_and_a_main_format_rename_of_the_path_say_nothing() {
        let mut app = on_device(8);
        app.run("options.solo_mode", json!({"mode": "afl"})).unwrap();
        app.run("setup.io", json!({"action": "rename_output", "name": "Phones", "new_name": "Cans"})).unwrap();
        app.ui.say("a newer line".into());
        app.run("edit.undo", json!({})).unwrap();
        assert_eq!(app.ui.status, "a newer line", "undo");
        app.run("edit.redo", json!({})).unwrap();
        assert_eq!(app.ui.status, "a newer line", "redo");
        app.run("setup.afl_pfl_path", json!({"path": "Out 1-2"})).unwrap();
        app.ui.say("a newer line".into());
        app.run("setup.main_format", json!({"format": "5.1"})).unwrap();
        assert_eq!(app.engine.session().outputs[0].name, "Out 1-6");
        assert_eq!(app.ui.status, "a newer line", "the main path renamed");
    }

    /// As above, with no device open too, and Undo and Redo of the main format's rename (from
    /// autocraft-bot's bbd770ab7): nothing is said over a newer line.
    #[test]
    fn a_rename_undone_redone_or_made_by_the_main_format_says_nothing() {
        for outputs in [8, 0] {
            let mut app = on_device(outputs);
            app.run("options.solo_mode", json!({"mode": "afl"})).unwrap();
            app.run("setup.io", json!({"action": "rename_output", "name": "Phones", "new_name": "Cans"})).unwrap();
            for command in ["edit.undo", "edit.redo"] {
                app.ui.say("a newer line".into());
                app.run(command, json!({})).unwrap();
                assert!(!app.ui.status.contains("Solo Mode"), "{outputs} outputs, {command}: {}", app.ui.status);
            }
            app.run("setup.afl_pfl_path", json!({"path": "Out 1-2"})).unwrap();
            for (command, params) in [("setup.main_format", json!({"format": "5.1"})), ("edit.undo", json!({})), ("edit.redo", json!({}))] {
                app.ui.say("a newer line".into());
                app.run(command, params).unwrap();
                assert!(!app.ui.status.contains("Solo Mode"), "{outputs} outputs, {command}: {}", app.ui.status);
            }
        }
    }

    /// A path the device lacked, renamed (and the rename undone and redone) with no device open: no
    /// news over a newer line. The next device is judged against what was last said: the same device
    /// says nothing, one the path fits says so.
    #[test]
    fn renaming_an_unavailable_path_with_no_device_says_nothing() {
        let mut app = on_device(2);
        app.run("options.solo_mode", json!({"mode": "afl"})).unwrap();
        assert_eq!(app.ui.status, "Solo Mode: AFL (Phones unavailable: solos aren't heard)");
        app.player = None;
        app.follow_solo_frame();
        for (command, params) in [
            ("setup.io", json!({"action": "rename_output", "name": "Phones", "new_name": "Cans"})),
            ("edit.undo", json!({})),
            ("edit.redo", json!({})),
        ] {
            app.ui.say("a newer line".into());
            app.run(command, params).unwrap();
            app.follow_solo_frame();
            assert_eq!(app.ui.status, "a newer line", "{command}");
        }
        set_device(&mut app, 2);
        app.follow_solo_frame();
        assert_eq!(app.ui.status, "a newer line", "the same device: still unavailable, as said");
        set_device(&mut app, 4);
        app.follow_solo_frame();
        assert_eq!(app.ui.status, "Solo Mode: AFL (to Cans)", "a device the path fits");
    }

    /// The main path widened to the name a stored PFL holds: PFL comes in and the line says the solos
    /// were cleared.
    #[test]
    fn a_main_format_that_brings_pfl_in_says_the_solos_were_cleared() {
        let mut app = on_device(8);
        app.run("options.solo_mode", json!({"mode": "pfl"})).unwrap();
        // Hand-edited: a stored name no path has yet.
        let flags = &mut app.engine.session_mut().edit.flags;
        flags.retain(|f| !f.starts_with(soundcraft_mix::AFL_PFL_PATH_KEY));
        flags.insert(format!("{}=Out 1-6", soundcraft_mix::AFL_PFL_PATH_KEY));
        let t = app.engine.session().tracks[0].id;
        app.run("mix.solo", json!({"track": t.0, "value": true})).unwrap();
        app.run("setup.main_format", json!({"format": "5.1"})).unwrap();
        assert_eq!(app.ui.status, "Solo Mode: PFL (to Out 1-6), solos cleared");
    }

    /// The solo mode in effect when the app starts is no change: the first command that changes it
    /// says so.
    #[test]
    fn the_first_change_after_start_is_said() {
        let mut engine = soundcraft_engine::Engine::default();
        engine.execute("setup.io", &json!({"action": "create_output", "name": "Phones", "first_channel": 2, "format": "stereo"})).unwrap();
        engine.execute("setup.afl_pfl_path", &json!({"path": "Phones"})).unwrap();
        let mut app = SoundApp::new(engine, None, Services::default());
        assert!(app.ui.status.is_empty());
        app.run("options.solo_mode", json!({"mode": "afl"})).unwrap();
        assert_eq!(app.ui.status, "Solo Mode: AFL (to Phones)");
    }

    #[test]
    fn a_command_click_on_solo_in_afl_opens_the_level_and_with_control_sets_0_db() {
        let mut app = app();
        let track = app.engine.session().tracks[0].id;
        let cmd = Modifiers { command: true, mac_cmd: true, ..Modifiers::NONE };
        // Solo In Place: Solo Safe, as before.
        crate::solo_mute::solo_click(&mut app, track, cmd);
        assert!(app.engine.session().tracks[0].mixer.solo_safe && !app.ui.show_listen_level);
        app.run("mix.solo_safe", json!({"track": track.0, "value": false})).unwrap();
        app.run("setup.afl_pfl_path", json!({"path": "Phones"})).unwrap();
        app.run("options.solo_mode", json!({"mode": "afl"})).unwrap();
        crate::solo_mute::solo_click(&mut app, track, cmd);
        assert!(app.ui.show_listen_level, "the level window opens");
        crate::solo_mute::solo_click(&mut app, track, cmd);
        assert!(!app.ui.show_listen_level, "and the next one closes it");
        crate::solo_mute::solo_click(&mut app, track, cmd);
        assert!(app.ui.show_listen_level, "and the next opens it again");
        assert!(!app.engine.session().tracks[0].mixer.solo_safe && !app.engine.session().tracks[0].mixer.solo);
        app.run("mix.afl_pfl_level", json!({"db": -12})).unwrap();
        crate::solo_mute::solo_click(&mut app, track, Modifiers { ctrl: true, ..cmd });
        assert_eq!(soundcraft_mix::listen_level_db(app.engine.session(), ListenMode::Afl), 0.0, "Command-Control-click: 0 dB");
        app.run("mix.afl_pfl_level", json!({"db": -12})).unwrap();
        let windows = Modifiers { command: true, ctrl: true, shift: true, ..Modifiers::NONE };
        crate::solo_mute::solo_click(&mut app, track, windows);
        assert_eq!(soundcraft_mix::listen_level_db(app.engine.session(), ListenMode::Afl), 0.0, "Control-Shift-click: 0 dB");
    }

    #[test]
    fn the_level_window_sets_0_db_and_closes_on_a_click_outside() {
        use egui_kittest::Harness;
        use egui_kittest::kittest::Queryable;
        let mut app = app();
        app.run("setup.afl_pfl_path", json!({"path": "Phones"})).unwrap();
        app.run("options.solo_mode", json!({"mode": "afl"})).unwrap();
        app.run("mix.afl_pfl_level", json!({"db": -12})).unwrap();
        app.ui.show_listen_level = true;
        // The window shows the held peak, not the last poll's.
        app.listen_meter.hold[0] = 0.5;
        let mut harness = Harness::builder()
            .with_context_setup(crate::framework::install_headless)
            .with_size(vec2(900.0, 600.0))
            .build_ui_state(|ui, app: &mut SoundApp| listen_level(app, &ui.ctx().clone()), app);
        harness.run_steps(3);
        let _ = harness.get_by_role(egui::accesskit::Role::Slider);
        let _ = harness.get_by_label("Peak: -6.0 dB");
        assert!(harness.state().ui.show_listen_level, "open");
        harness.get_by_label("0 dB").click();
        harness.run_steps(2);
        assert_eq!(soundcraft_mix::listen_level_db(harness.state().engine.session(), ListenMode::Afl), 0.0);
        harness.hover_at(egui::pos2(880.0, 580.0));
        harness.event(egui::Event::PointerButton {
            pos: egui::pos2(880.0, 580.0),
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        });
        harness.run_steps(2);
        assert!(!harness.state().ui.show_listen_level, "a press outside closes it");
        // That press was a Command-click on a Solo button: its click doesn't open the window again.
        let cmd = Modifiers { command: true, mac_cmd: true, ..Modifiers::NONE };
        solo_level_click(harness.state_mut(), cmd);
        assert!(!harness.state().ui.show_listen_level, "the click that closed it leaves it closed");
        harness.event(egui::Event::PointerButton {
            pos: egui::pos2(880.0, 580.0),
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        });
        harness.run_steps(3);
        // The next click, however soon, opens it.
        solo_level_click(harness.state_mut(), cmd);
        assert!(harness.state().ui.show_listen_level, "a new click opens it");
    }

    #[test]
    fn the_io_setup_row_and_the_solo_mode_menu_run_their_commands() {
        use egui_kittest::Harness;
        use egui_kittest::kittest::Queryable;
        let mut harness = Harness::builder()
            .with_context_setup(crate::framework::install_headless)
            .with_size(vec2(500.0, 300.0))
            .build_ui_state(|ui, app: &mut SoundApp| afl_pfl_path_row(app, ui, 4), app());
        harness.run_steps(2);
        harness.get_by_role(egui::accesskit::Role::ComboBox).click();
        harness.run_steps(2);
        harness.get_by_label("Phones (Stereo)").click();
        harness.run_steps(2);
        let mut app = harness.into_state();
        assert_eq!(soundcraft_mix::afl_pfl_path(app.engine.session()), Some("Phones"), "the row runs setup.afl_pfl_path");
        solo_mode_menu(&mut app, "options.solo_mode_pfl", json!({}));
        assert!(app.ui.status.contains("PFL") && app.ui.status.contains("Phones"), "{}", app.ui.status);
        solo_mode_menu(&mut app, "options.solo_mode", json!({"mode": "sip"}));
        assert!(app.ui.status.contains("SIP"), "{}", app.ui.status);
    }

    /// A press with Command on a Solo button in AFL opens the level window; dragged up it raises
    /// the level and let go it closes. A press let go without a drag leaves it open, its fader with
    /// the keys. With Control as well (Shift on Windows), 0 dB. A press on the open window closes it.
    /// The solo never changes.
    #[test]
    fn a_command_press_on_solo_opens_follows_the_drag_and_closes_on_release() {
        let mut app = app();
        app.run("setup.afl_pfl_path", json!({"path": "Phones"})).unwrap();
        app.run("options.solo_mode", json!({"mode": "afl"})).unwrap();
        let solo = |app: &SoundApp| app.engine.session().tracks[0].mixer.solo;
        let at = egui::pos2(100.0, 200.0);
        for mods in [Modifiers { command: true, mac_cmd: true, ..Modifiers::NONE }, Modifiers { command: true, ctrl: true, ..Modifiers::NONE }] {
            app.run("mix.afl_pfl_level", json!({"reset": true})).unwrap();
            level_press(&mut app, mods, at, egui::ViewportId::ROOT, true);
            assert!(app.ui.show_listen_level, "opens on the press");
            level_follow(&mut app, true, false, Some(at - vec2(0.0, 60.0)));
            let raised = soundcraft_mix::listen_level_db(app.engine.session(), ListenMode::Afl);
            assert!(raised > 0.5 && raised <= 6.0, "dragged up: {raised}");
            level_follow(&mut app, false, true, Some(at - vec2(0.0, 60.0)));
            assert!(!app.ui.show_listen_level, "closes on release after a drag");
            assert_eq!(soundcraft_mix::listen_level_db(app.engine.session(), ListenMode::Afl), raised, "and keeps the level");
            level_follow(&mut app, false, false, None);
            assert!(app.level_press.is_none() && !solo(&app));
            // A click: open, and stays open with the keys on its fader.
            level_press(&mut app, mods, at, egui::ViewportId::ROOT, true);
            level_follow(&mut app, false, true, Some(at));
            assert!(app.ui.show_listen_level && app.focus_listen_level, "stays open for the keys");
            // The click's own Solo click does nothing more.
            let track = app.engine.session().tracks[0].id;
            crate::solo_mute::solo_click(&mut app, track, mods);
            assert!(app.ui.show_listen_level && !solo(&app));
            level_follow(&mut app, false, false, None);
            // A press on the open window closes it.
            level_press(&mut app, mods, at, egui::ViewportId::ROOT, true);
            assert!(!app.ui.show_listen_level, "closes");
            level_follow(&mut app, false, true, Some(at));
            level_follow(&mut app, false, false, None);
            assert!(!app.ui.show_listen_level && !solo(&app));
        }
        app.run("mix.afl_pfl_level", json!({"db": -12})).unwrap();
        level_press(&mut app, Modifiers { command: true, mac_cmd: true, ctrl: true, ..Modifiers::NONE }, at, egui::ViewportId::ROOT, true);
        assert_eq!(soundcraft_mix::listen_level_db(app.engine.session(), ListenMode::Afl), 0.0, "Command-Control: 0 dB");
        assert!(!app.ui.show_listen_level, "and nothing opens");
        level_follow(&mut app, false, true, Some(at));
        level_follow(&mut app, false, false, None);
        app.run("mix.afl_pfl_level", json!({"db": -12})).unwrap();
        level_press(&mut app, Modifiers { command: true, ctrl: true, shift: true, ..Modifiers::NONE }, at, egui::ViewportId::ROOT, true);
        assert_eq!(soundcraft_mix::listen_level_db(app.engine.session(), ListenMode::Afl), 0.0, "Control-Shift: 0 dB");
        assert!(!solo(&app));
    }

    /// The AFL/PFL prompt's OK opens I/O Setup with the AFL/PFL Path row focused; Cancel leaves SIP.
    #[test]
    fn the_prompts_ok_opens_io_setup_on_the_row_and_cancel_leaves_sip() {
        use egui::accesskit::Role;
        use egui_kittest::Harness;
        use egui_kittest::kittest::Queryable;
        for (button, opens) in [("OK", true), ("Cancel", false)] {
            let mut app = app();
            crate::menus::invoke_menu(&mut app, "options.solo_mode_afl", "Options > Solo Mode > AFL (After Fader Listen)");
            let mut h = Harness::builder().with_context_setup(crate::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
                |ui, app: &mut SoundApp| {
                    app.logic(ui.ctx());
                    app.ui(ui);
                },
                app,
            );
            h.run_steps(4);
            h.get_by_role_and_label(Role::Button, button).click();
            h.run_steps(4);
            assert_eq!(h.state().ui.show_io_setup, opens, "{button}");
            assert!(h.state().dialogs.open.is_none() && h.state().engine.session().edit.solo_mode == "sip", "{button}");
            if opens {
                assert!(h.get_by_role_and_label(Role::ComboBox, "AFL/PFL Path").is_focused(), "the row has the focus");
            }
        }
    }

    /// As above, with a control of the window focused when the prompt opens: OK still leaves the
    /// focus on the AFL/PFL Path row, not back on that control; Cancel gives it back to the control.
    #[test]
    fn the_prompts_ok_keeps_the_focus_on_the_row_over_the_control_focused_before() {
        use egui::accesskit::Role;
        use egui_kittest::Harness;
        use egui_kittest::kittest::Queryable;
        for (button, opens) in [("OK", true), ("Cancel", false)] {
            let mut h = Harness::builder().with_context_setup(crate::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
                |ui, app: &mut SoundApp| {
                    app.logic(ui.ctx());
                    app.ui(ui);
                },
                app(),
            );
            h.run_steps(4);
            let label = "Play";
            h.get_by_role_and_label(Role::Button, label).focus();
            h.run_steps(2);
            assert!(h.get_by_role_and_label(Role::Button, label).is_focused(), "{button}: focused first");
            crate::menus::invoke_menu(h.state_mut(), "options.solo_mode_afl", "Options > Solo Mode > AFL (After Fader Listen)");
            h.run_steps(4);
            h.get_by_role_and_label(Role::Button, button).click();
            h.run_steps(6);
            if opens {
                assert!(h.get_by_role_and_label(Role::ComboBox, "AFL/PFL Path").is_focused(), "the row keeps the focus");
            } else {
                assert!(h.get_by_role_and_label(Role::Button, label).is_focused(), "Cancel: back on {label}");
            }
        }
    }

    /// A session with many busses: the prompt's OK brings the AFL/PFL Path row, below the bus list,
    /// into view in I/O Setup.
    #[test]
    fn the_prompts_ok_brings_the_row_into_view_below_a_long_bus_list() {
        use egui::accesskit::Role;
        use egui_kittest::Harness;
        use egui_kittest::kittest::{NodeT, Queryable};
        let mut app = app();
        for i in 0..80 {
            app.run("mix.new_bus", json!({"name": format!("Bus {i}")})).unwrap();
        }
        crate::menus::invoke_menu(&mut app, "options.solo_mode_afl", "Options > Solo Mode > AFL (After Fader Listen)");
        let mut h = Harness::builder().with_context_setup(crate::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(ui.ctx());
                app.ui(ui);
            },
            app,
        );
        h.run_steps(4);
        h.get_by_role_and_label(Role::Button, "OK").click();
        h.run_steps(8);
        let row = h.get_by_role_and_label(Role::ComboBox, "AFL/PFL Path");
        assert!(row.is_focused());
        let bounds = row.accesskit_node().bounding_box().expect("drawn");
        let window = h.get_by_role_and_label(Role::Window, "I/O Setup").accesskit_node().bounding_box().expect("drawn");
        assert!(bounds.y0 >= window.y0 && bounds.y1 <= window.y1, "in the window: {bounds:?} in {window:?}");
    }

    /// Solo Safe means nothing in AFL and PFL, so its mark isn't shown there; the flag stays.
    #[test]
    fn the_solo_safe_mark_shows_only_in_place() {
        let mut app = app();
        let t = app.engine.session().tracks[0].id;
        app.run("mix.solo_safe", json!({"track": t.0, "value": true})).unwrap();
        let shows = |app: &SoundApp| crate::solo_mute::shows_solo_safe(app.engine.session(), &app.engine.session().tracks[0]);
        assert!(shows(&app));
        app.run("setup.afl_pfl_path", json!({"path": "Phones"})).unwrap();
        app.run("options.solo_mode", json!({"mode": "afl"})).unwrap();
        assert!(!shows(&app) && app.engine.session().tracks[0].mixer.solo_safe);
        app.run("options.solo_mode", json!({"mode": "sip"})).unwrap();
        assert!(shows(&app));
    }

    /// A pass of `viewport` with `events`: the main window's, or the Mix window's on its own.
    fn viewport_pass(ctx: &egui::Context, viewport: egui::ViewportId, events: Vec<egui::Event>, mut run: impl FnMut(&egui::Context)) {
        let windows = [egui::ViewportId::ROOT, viewport].into_iter().map(|id| (id, egui::ViewportInfo::default())).collect();
        let raw = egui::RawInput { viewport_id: viewport, viewports: windows, events, ..Default::default() };
        ctx.run_ui(raw, |ui| run(ui.ctx())).textures_delta.clear();
    }

    /// A Command-press on Solo in the Mix window on its own: the main window's pass follows that
    /// window's pointer, so the drag sets the level and the release closes the level window.
    #[test]
    fn a_press_in_the_mix_window_on_its_own_is_followed_there() {
        let mut app = app();
        app.run("setup.afl_pfl_path", json!({"path": "Phones"})).unwrap();
        app.run("options.solo_mode", json!({"mode": "afl"})).unwrap();
        let ctx = egui::Context::default();
        let mix = egui::ViewportId::from_hash_of("mix");
        let at = egui::pos2(50.0, 200.0);
        let button = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::COMMAND };
        app.ui.mix_separate = true;
        // The Mix window's passes, with the main window's in between (its own context here: a test
        // can't keep two native windows' input apart in one).
        let main = egui::Context::default();
        let up = at - vec2(0.0, 80.0);
        viewport_pass(&ctx, mix, vec![egui::Event::PointerMoved(at), button(at, true)], |ctx| {
            level_press(&mut app, Modifiers { command: true, mac_cmd: true, ..Modifiers::NONE }, at, mix, false);
            follow_press(&mut app, ctx);
        });
        viewport_pass(&main, egui::ViewportId::ROOT, Vec::new(), |ctx| listen_level(&mut app, ctx));
        assert!(app.level_press.is_some() && app.ui.show_listen_level, "the main window's idle pointer doesn't end it");
        assert!(app.listen_level_at.is_none(), "not placed by a press in another window");
        viewport_pass(&ctx, mix, vec![egui::Event::PointerMoved(up)], |ctx| follow_press(&mut app, ctx));
        viewport_pass(&main, egui::ViewportId::ROOT, Vec::new(), |ctx| listen_level(&mut app, ctx));
        assert!(soundcraft_mix::listen_level_db(app.engine.session(), ListenMode::Afl) > 0.5, "the drag set the level");
        viewport_pass(&ctx, mix, vec![button(up, false)], |ctx| follow_press(&mut app, ctx));
        viewport_pass(&main, egui::ViewportId::ROOT, Vec::new(), |ctx| listen_level(&mut app, ctx));
        assert!(!app.ui.show_listen_level, "closed on release after the drag");
    }

    /// Alt with Command on Solo sets every solo, as Alt-click does; it opens no level window. A key
    /// given to AFL with no path offers to open I/O Setup, as the menu does. A press after a click
    /// is a new press, not the old one dragged.
    #[test]
    fn alt_shortcuts_and_a_second_press_behave() {
        use egui_kittest::Harness;
        let mut app = app();
        app.run("setup.afl_pfl_path", json!({"path": "Phones"})).unwrap();
        app.run("options.solo_mode", json!({"mode": "afl"})).unwrap();
        let mods = Modifiers { command: true, mac_cmd: true, alt: true, ..Modifiers::NONE };
        let mut h = Harness::builder().with_size(vec2(200.0, 100.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                let resp = ui.add(egui::Button::new("S"));
                crate::solo_mute::solo_press(app, &resp);
            },
            app,
        );
        h.run_steps(1);
        let centre = egui::pos2(20.0, 15.0);
        h.event(egui::Event::PointerMoved(centre));
        h.event(egui::Event::PointerButton { pos: centre, button: egui::PointerButton::Primary, pressed: true, modifiers: mods });
        h.run_steps(1);
        assert!(!h.state().ui.show_listen_level && h.state().level_press.is_none(), "Alt goes first");
        let mut app = h.into_state();
        app.run("setup.afl_pfl_path", json!({"path": null})).unwrap();
        assert!(crate::menus::invoke_shortcut_dialog(&mut app, "options.solo_mode_afl"));
        assert_eq!(app.dialogs.open_name(), Some("afl_pfl_path_prompt"));
        app.dialogs.open = None;
        app.run("setup.afl_pfl_path", json!({"path": "Phones"})).unwrap();
        app.run("options.solo_mode", json!({"mode": "afl"})).unwrap();
        let at = egui::pos2(100.0, 200.0);
        level_press(&mut app, Modifiers { command: true, mac_cmd: true, ..Modifiers::NONE }, at, egui::ViewportId::ROOT, true);
        level_follow(&mut app, false, true, Some(at));
        // The next frame already has a new press down: the old one is over, not dragged.
        level_follow(&mut app, true, false, Some(at - vec2(0.0, 80.0)));
        assert!(app.level_press.is_none());
        assert_eq!(soundcraft_mix::listen_level_db(app.engine.session(), ListenMode::Afl), 0.0, "the level didn't move");
    }

    /// A press elsewhere in the Mix window on its own closes the level window that one of its Solo
    /// buttons opened; a window opened from the keyboard isn't placed by an old press.
    #[test]
    fn the_mix_window_on_its_own_closes_the_level_and_the_keys_place_none() {
        let mut app = app();
        app.run("setup.afl_pfl_path", json!({"path": "Phones"})).unwrap();
        app.run("options.solo_mode", json!({"mode": "afl"})).unwrap();
        app.ui.mix_separate = true;
        let ctx = egui::Context::default();
        let mix = egui::ViewportId::from_hash_of("mix");
        let at = egui::pos2(50.0, 200.0);
        let button = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        // A click on Solo with Command there opens it and leaves it open.
        viewport_pass(&ctx, mix, vec![egui::Event::PointerMoved(at), button(at, true)], |ctx| {
            level_press(&mut app, Modifiers { command: true, mac_cmd: true, ..Modifiers::NONE }, at, mix, false);
            follow_press(&mut app, ctx);
        });
        viewport_pass(&ctx, mix, vec![button(at, false)], |ctx| follow_press(&mut app, ctx));
        viewport_pass(&ctx, mix, Vec::new(), |ctx| follow_press(&mut app, ctx));
        assert!(app.ui.show_listen_level, "open after the click");
        // Any other press in that window closes it.
        let elsewhere = egui::pos2(300.0, 40.0);
        viewport_pass(&ctx, mix, vec![egui::Event::PointerMoved(elsewhere), button(elsewhere, true)], |ctx| follow_press(&mut app, ctx));
        assert!(!app.ui.show_listen_level, "a press elsewhere there closes it");
        // From the keyboard: not where an earlier press was.
        app.listen_level_at = Some(at);
        app.level_press = None;
        app.listen_level_closed_by_press = false;
        let track = app.engine.session().tracks[0].id;
        crate::solo_mute::solo_click(&mut app, track, Modifiers { command: true, mac_cmd: true, ..Modifiers::NONE });
        assert!(app.ui.show_listen_level && app.listen_level_at.is_none());
    }

    /// A Command-press on Solo with Command let go before the mouse: the click that ends it changes
    /// no solo, whatever keys are held by then.
    #[test]
    fn letting_go_of_command_first_still_changes_no_solo() {
        let mut app = app();
        app.run("setup.afl_pfl_path", json!({"path": "Phones"})).unwrap();
        app.run("options.solo_mode", json!({"mode": "afl"})).unwrap();
        let track = app.engine.session().tracks[0].id;
        let at = egui::pos2(100.0, 200.0);
        for released in [Modifiers::NONE, Modifiers { shift: true, ..Modifiers::NONE }] {
            level_press(&mut app, Modifiers { command: true, mac_cmd: true, ..Modifiers::NONE }, at, egui::ViewportId::ROOT, true);
            crate::solo_mute::solo_click(&mut app, track, released);
            assert!(!app.engine.session().tracks[0].mixer.solo, "{released:?}: the solo stays");
            level_follow(&mut app, false, true, Some(at));
            level_follow(&mut app, false, false, None);
            app.ui.show_listen_level = false;
        }
        // An ordinary click afterwards solos.
        crate::solo_mute::solo_click(&mut app, track, Modifiers::NONE);
        assert!(app.engine.session().tracks[0].mixer.solo);
    }

    /// The level window's fader: a move that comes with the release counts; a press whose mode or
    /// session changed under it sets nothing.
    #[test]
    fn the_last_move_counts_and_a_press_outlives_neither_its_mode_nor_its_session() {
        let mut app = app();
        app.run("setup.afl_pfl_path", json!({"path": "Phones"})).unwrap();
        app.run("options.solo_mode", json!({"mode": "afl"})).unwrap();
        let at = egui::pos2(100.0, 200.0);
        let cmd = Modifiers { command: true, mac_cmd: true, ..Modifiers::NONE };
        level_press(&mut app, cmd, at, egui::ViewportId::ROOT, true);
        // Moved and let go in one frame.
        level_follow(&mut app, false, true, Some(at - vec2(0.0, 60.0)));
        assert!(soundcraft_mix::listen_level_db(app.engine.session(), ListenMode::Afl) > 0.5, "the last move set the level");
        level_follow(&mut app, false, false, None);
        // Another mode under a held press: the press leaves the PFL level alone.
        app.run("mix.afl_pfl_level", json!({"mode": "afl", "db": -20})).unwrap();
        app.run("mix.afl_pfl_level", json!({"mode": "pfl", "db": -3})).unwrap();
        app.ui.show_listen_level = false;
        level_press(&mut app, cmd, at, egui::ViewportId::ROOT, true);
        app.run("options.solo_mode", json!({"mode": "pfl"})).unwrap();
        level_follow(&mut app, true, false, Some(at - vec2(0.0, 60.0)));
        assert_eq!(soundcraft_mix::listen_level_db(app.engine.session(), ListenMode::Pfl), -3.0, "PFL's level kept");
        level_follow(&mut app, false, true, Some(at - vec2(0.0, 60.0)));
        level_follow(&mut app, false, false, None);
        // Another session under a held press: nothing is set in it.
        app.ui.show_listen_level = false;
        level_press(&mut app, cmd, at, egui::ViewportId::ROOT, true);
        app.document_replaced();
        level_follow(&mut app, true, false, Some(at - vec2(0.0, 60.0)));
        assert_eq!(soundcraft_mix::listen_level_db(app.engine.session(), ListenMode::Pfl), -3.0, "nothing set after the session changed");
    }

    /// A screen reader sets the level in dB: SetValue -12 is -12 dB, and the fader reports its range in dB.
    #[test]
    fn a_screen_reader_sets_the_level_in_db() {
        use egui_kittest::Harness;
        use egui_kittest::kittest::{NodeT, Queryable};
        let mut app = app();
        app.run("setup.afl_pfl_path", json!({"path": "Phones"})).unwrap();
        app.run("mix.afl_pfl_level", json!({"mode": "pfl", "db": -3})).unwrap();
        app.run("options.solo_mode", json!({"mode": "afl"})).unwrap();
        app.ui.show_listen_level = true;
        let mut h = Harness::builder()
            .with_context_setup(crate::framework::install_headless)
            .with_size(vec2(900.0, 600.0))
            .build_ui_state(|ui, app: &mut SoundApp| listen_level(app, &ui.ctx().clone()), app);
        h.run_steps(3);
        let node = h.get_by_role(egui::accesskit::Role::Slider);
        let (min, max) = (node.accesskit_node().min_numeric_value(), node.accesskit_node().max_numeric_value());
        assert_eq!((min, max), (Some(-144.0), Some(6.0)), "the range in dB");
        let (target_node, target_tree) = node.accesskit_node().locate();
        let set = egui::accesskit::ActionRequest {
            action: egui::accesskit::Action::SetValue,
            target_node,
            target_tree,
            data: Some(egui::accesskit::ActionData::NumericValue(-12.0)),
        };
        h.input_mut().events.push(egui::Event::AccessKitActionRequest(set.clone()));
        h.run_steps(3);
        let db = soundcraft_mix::listen_level_db(h.state().engine.session(), ListenMode::Afl);
        assert!((db + 12.0).abs() < 0.01, "{db}");
        // Still queued when the mode changes (from autocraft-bot's bbd770ab7), it sets nothing: it
        // was for the AFL fader.
        h.state_mut().run("options.solo_mode", json!({"mode": "pfl"})).unwrap();
        h.input_mut().events.push(egui::Event::AccessKitActionRequest(set));
        h.run_steps(3);
        assert_eq!(soundcraft_mix::listen_level_db(h.state().engine.session(), ListenMode::Pfl), -3.0, "PFL's level kept");
        // One queued for the PFL fader, then another session (the same window, the same fader):
        // it sets nothing, not even as travel.
        let node = h.get_by_role(egui::accesskit::Role::Slider);
        let (target_node, target_tree) = node.accesskit_node().locate();
        let set = egui::accesskit::ActionRequest {
            action: egui::accesskit::Action::SetValue,
            target_node,
            target_tree,
            data: Some(egui::accesskit::ActionData::NumericValue(-12.0)),
        };
        h.state_mut().document_replaced();
        h.input_mut().events.push(egui::Event::AccessKitActionRequest(set));
        h.run_steps(3);
        assert_eq!(soundcraft_mix::listen_level_db(h.state().engine.session(), ListenMode::Pfl), -3.0, "nothing set after the session changed");
    }

    /// From the keyboard in the Mix window on its own: the main window, where the level fader is,
    /// is asked to take the keys.
    #[test]
    fn a_keyboard_level_click_in_the_mix_window_brings_the_main_window_forward() {
        let mut app = app();
        app.run("setup.afl_pfl_path", json!({"path": "Phones"})).unwrap();
        app.run("options.solo_mode", json!({"mode": "afl"})).unwrap();
        app.ui.mix_separate = true;
        let ctx = egui::Context::default();
        let mix = egui::ViewportId::from_hash_of("mix");
        let windows = [egui::ViewportId::ROOT, mix].into_iter().map(|id| (id, egui::ViewportInfo::default())).collect();
        let raw = egui::RawInput { viewport_id: mix, viewports: windows, ..Default::default() };
        let track = app.engine.session().tracks[0].id;
        let out = ctx.run_ui(raw, |ui| {
            crate::solo_mute::solo_click(&mut app, track, Modifiers { command: true, mac_cmd: true, ..Modifiers::NONE });
            follow_press(&mut app, ui.ctx());
        });
        let mut out = out;
        out.textures_delta.clear();
        let asked = out.viewport_output.get(&egui::ViewportId::ROOT).is_some_and(|v| v.commands.contains(&egui::ViewportCommand::Focus));
        assert!(app.ui.show_listen_level && asked, "the main window is asked to take the keys");
    }

    /// Another output deleted before the path moves the path in the list, nothing else: nothing is said.
    #[test]
    fn deleting_another_output_says_nothing() {
        let mut app = app();
        app.run("setup.io", json!({"action": "create_output", "name": "Spare", "first_channel": 4, "format": "stereo"})).unwrap();
        app.run("setup.io", json!({"action": "create_output", "name": "Cue", "first_channel": 6, "format": "stereo"})).unwrap();
        app.run("setup.afl_pfl_path", json!({"path": "Cue"})).unwrap();
        app.run("options.solo_mode", json!({"mode": "afl"})).unwrap();
        app.ui.say("a newer line".into());
        app.run("setup.io", json!({"action": "delete_output", "name": "Spare"})).unwrap();
        assert_eq!(app.ui.status, "a newer line");
        // A rename after it is still no news.
        app.run("setup.io", json!({"action": "rename_output", "name": "Cue", "new_name": "Cans"})).unwrap();
        assert_eq!(app.ui.status, "a newer line");
    }

    /// The AFL/PFL Path row goes through I/O Setup's own edits: a choice that works clears an older
    /// refusal shown in the window.
    #[test]
    fn the_path_row_clears_an_older_io_setup_error() {
        use egui_kittest::Harness;
        use egui_kittest::kittest::Queryable;
        let mut harness = Harness::builder()
            .with_context_setup(crate::framework::install_headless)
            .with_size(vec2(500.0, 300.0))
            .build_ui_state(|ui, app: &mut SoundApp| afl_pfl_path_row(app, ui, 4), app());
        harness.run_steps(1);
        harness.ctx.data_mut(|d| d.insert_temp(super::super::windows::io_error_id(), "an older refusal".to_string()));
        harness.get_by_role(egui::accesskit::Role::ComboBox).click();
        harness.run_steps(2);
        harness.get_by_label("Phones (Stereo)").click();
        harness.run_steps(2);
        assert!(harness.ctx.data(|d| d.get_temp::<String>(super::super::windows::io_error_id())).is_none(), "the older refusal goes");
    }

    /// Outputs 3-4 counted for an added device that can't play them (missing, stopped): the AFL/PFL Path
    /// row says Unavailable, and the status line says solos aren't heard, though the outputs are counted.
    #[test]
    fn a_path_on_an_added_device_that_cannot_play_is_unavailable() {
        use egui_kittest::Harness;
        use egui_kittest::kittest::Queryable;
        let mut app = on_device(2);
        // The added device's outputs 3-4 are counted, but no device plays them.
        app.player.as_mut().unwrap().device_channels = 4;
        app.run("options.solo_mode", json!({"mode": "afl"})).unwrap();
        assert_eq!(app.ui.status, "Solo Mode: AFL (Phones unavailable: solos aren't heard)");
        let mut harness = Harness::builder()
            .with_context_setup(crate::framework::install_headless)
            .with_size(vec2(500.0, 300.0))
            .build_ui_state(|ui, app: &mut SoundApp| afl_pfl_path_row(app, ui, 4), app);
        harness.run_steps(2);
        let _ = harness.get_by_label("Unavailable");
    }

    /// A stereo path on the main device's last output and the next, which no device plays: the
    /// status says its solos aren't heard, and the frame tells the mix those outputs don't play,
    /// so it doesn't hear them there either.
    #[test]
    fn a_path_partly_on_an_output_no_device_plays_is_unavailable_to_the_mix_too() {
        let mut app = on_device(2);
        app.run("setup.io", json!({"action": "set_output", "name": "Phones", "first_channel": 1})).unwrap();
        app.player.as_mut().unwrap().device_channels = 4;
        app.run("options.solo_mode", json!({"mode": "afl"})).unwrap();
        assert_eq!(app.ui.status, "Solo Mode: AFL (Phones unavailable: solos aren't heard)");
        app.follow_solo_frame();
        assert_eq!(app.player.as_ref().unwrap().unplayable_outputs()[0], 0b1100, "outputs 3 and 4 (from 1) play nowhere");
    }
}
