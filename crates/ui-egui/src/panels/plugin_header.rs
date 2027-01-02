//! The two rows on top of every plugin window: which plugin it shows and where, and what can be done with its settings.
//! They are the same in every look, for built-in and hosted plugins. A narrow window has the plugin, Bypass and the
//! presets in its rows, and the rest in the More menu.

use super::plugins::{load_preset_file, preset_dir, preset_file, preset_file_button, preset_names, recallable, save_row};
use super::{SoundApp, Tokens, Ui, bold, json, regular};
use crate::controls::EditorUi as _;
use crate::localization::text;
use crate::plugin_browser::FACTORY_DEFAULT;
use crate::plugin_windows::{Slot, slot_letter, slot_name, slot_value};
use egui::{Align2, CornerRadius, Rect, Sense, Stroke, StrokeKind, pos2, vec2};
use serde_json::{Map, Value};
use soundcraft_dsp::PluginInfo;
use soundcraft_model::{Insert, TrackId};
use std::collections::HashMap;

pub(super) const ROW: f32 = 30.0;
/// The height of the rows' buttons.
const BUTTON: f32 = 21.0;
/// How far the first and last button stand from the window's edge, and the space between two groups of buttons.
const EDGE: f32 = 8.0;
const GAP: f32 = 6.0;
/// The room for the arrow that says a button opens a menu.
const ARROW: f32 = 14.0;
/// The width of the list of presets beside a plugin.
pub(super) const LIST: f32 = 176.0;

/// The settings a plugin window can go back to or pass on.
#[derive(Clone)]
pub(crate) struct Settings {
    plugin: String,
    preset: String,
    params: Map<String, Value>,
    /// What a hosted plugin saves of itself, in base64: it can hold settings that aren't among its parameters.
    state: Option<String>,
    /// The parameters whose value that state already holds. Sent on top of it, one that the plugin saves another way
    /// than it takes it would sound different.
    held: Vec<String>,
}

/// The other one of an insert's two sets of settings, A and B.
struct Compare {
    /// The open session this insert is in: another one can have a track with the same id.
    epoch: u64,
    /// B is the one that sounds.
    on_b: bool,
    other: Settings,
}

/// A preset's file.
struct Preset {
    params: Map<String, Value>,
    /// The hosted plugin's own state, `Some(None)` from one that saves none. A preset from before SoundCraft kept it
    /// has only the parameters.
    state: Option<Option<String>>,
    held: Vec<String>,
}

/// What a preset's file held when it was last read.
struct Read {
    looked: f64,
    /// When the file was written, and its size: a large one isn't read again while they stay the same.
    stamp: Option<(std::time::SystemTime, u64)>,
    params: Option<Map<String, Value>>,
    /// The preset sets everything there is to set.
    whole: bool,
}

/// What the plugin windows keep between frames, never saved.
#[derive(Default)]
pub(crate) struct HeaderState {
    copied: Option<Settings>,
    compared: HashMap<Slot, Compare>,
    /// The windows that show the list of presets.
    lists: Vec<Slot>,
    names: HashMap<String, (f64, Vec<String>)>,
    read: HashMap<(String, String), Read>,
}

impl HeaderState {
    /// Presets were saved, renamed or deleted here: the files are read again.
    pub(crate) fn presets_changed(&mut self) {
        self.names.clear();
        self.read.clear();
    }

    pub(super) fn shows_list(&self, at: Slot) -> bool {
        self.lists.contains(&at)
    }
}

/// How long a look at the preset files holds: another window can change them.
const FRESH_SECS: f64 = 2.0;

/// Which of the presets the list shows.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Shown {
    #[default]
    All,
    Favorites,
    Mine,
}

fn insert(app: &SoundApp, at: Slot) -> Result<Insert, String> {
    let track = app.engine.session().track(at.0);
    let ins = track.and_then(|t| t.mixer.inserts.get(at.1)?.as_ref());
    ins.map(super::plugins::window_view).ok_or_else(|| "no plugin in that insert".to_owned())
}

/// All of an insert's settings, as they are now: a built-in plugin's also where they never moved from their default, a
/// hosted one's state and the parameters set over it.
fn settings(app: &mut SoundApp, at: Slot) -> Result<Settings, String> {
    let plugin = insert(app, at)?.plugin;
    let info = crate::mix_window::plugin_info(&plugin).ok_or("the plugin is not installed")?;
    let hosted = soundcraft_mix::is_third_party(&plugin);
    if hosted && !app.capture_plugin_states_of(&[at], true).is_empty() {
        return Err("couldn't read the plugin's current settings".into());
    }
    let ins = insert(app, at)?;
    let params = if hosted {
        ins.params.iter().map(|(id, value)| (id.clone(), json!(value))).collect()
    } else {
        info.params.iter().map(|p| (p.id.to_owned(), json!(ins.params.get(p.id).copied().unwrap_or(p.default)))).collect()
    };
    let stored = app.engine.session().track(at.0).and_then(|t| t.mixer.inserts.get(at.1)?.as_ref()?.state_bytes());
    let state = stored.filter(|_| hosted).map(|bytes| soundcraft_model::b64::encode(&bytes));
    let held = if hosted { soundcraft_mix::settled_values(app.engine.session(), at.0, at.1) } else { Vec::new() };
    Ok(Settings { plugin, preset: ins.preset, params, state, held: held.into_iter().map(|(id, _)| id).collect() })
}

fn apply(app: &mut SoundApp, at: Slot, to: &Settings) -> Result<(), String> {
    let mut params = json!({"track": at.0.0, "slot": at.1, "params": to.params, "preset": to.preset});
    if !soundcraft_mix::is_third_party(&to.plugin) {
        return app.run("mix.insert_params", params).map(drop);
    }
    params["plugin"] = json!(to.plugin);
    params["state"] = json!(to.state);
    params["held"] = json!(to.held);
    app.run("mix.set_plugin_settings", params).map(drop)
}

/// The file of a preset with the settings `at` has now.
pub(crate) fn preset_body(app: &mut SoundApp, at: Slot) -> Result<Value, String> {
    let ins = insert(app, at)?;
    let mut body = json!({"format": "soundcraft-plugin-preset", "plugin": ins.plugin, "params": ins.params});
    if soundcraft_mix::is_third_party(&ins.plugin) {
        let now = settings(app, at)?;
        body["params"] = json!(now.params);
        body["state"] = json!(now.state);
        body["held"] = json!(now.held);
    }
    Ok(body)
}

/// Whether B is the set that sounds in `at`.
fn on_b(app: &SoundApp, at: Slot, plugin: &str) -> bool {
    app.plugin_header.compared.get(&at).is_some_and(|c| c.on_b && c.epoch == app.doc_epoch && c.other.plugin == plugin)
}

/// `window.plugin_compare`: switches `at` to its set A or B, or to the other one. B starts out as a copy of A.
pub(crate) fn compare(app: &mut SoundApp, at: Slot, to_b: Option<bool>) -> Result<bool, String> {
    let now = settings(app, at)?;
    let was = on_b(app, at, &now.plugin);
    let to_b = to_b.unwrap_or(!was);
    if to_b != was {
        let epoch = app.doc_epoch;
        let held = app.plugin_header.compared.get(&at).filter(|c| c.epoch == epoch && c.other.plugin == now.plugin).map(|c| c.other.clone());
        if let Some(other) = held {
            apply(app, at, &other)?;
        }
        app.plugin_header.compared.insert(at, Compare { epoch, on_b: to_b, other: now });
    }
    Ok(to_b)
}

/// `window.plugin_copy_settings`.
pub(crate) fn copy(app: &mut SoundApp, at: Slot) -> Result<String, String> {
    let copied = settings(app, at)?;
    let plugin = copied.plugin.clone();
    app.plugin_header.copied = Some(copied);
    Ok(plugin)
}

/// `window.plugin_paste_settings`: settings go only to a plugin of the kind they were copied from.
pub(crate) fn paste(app: &mut SoundApp, at: Slot) -> Result<String, String> {
    let plugin = insert(app, at)?.plugin;
    let copied = app.plugin_header.copied.clone().ok_or("no plugin settings have been copied")?;
    if copied.plugin != plugin {
        return Err(format!("the copied settings are of `{}`, not `{plugin}`", copied.plugin));
    }
    apply(app, at, &copied)?;
    Ok(plugin)
}

/// `window.plugin_presets`: shows or hides the list of presets in `at`'s window.
pub(crate) fn show_list(app: &mut SoundApp, at: Slot, show: Option<bool>) -> bool {
    let lists = &mut app.plugin_header.lists;
    let show = show.unwrap_or(!lists.contains(&at));
    lists.retain(|l| *l != at);
    if show {
        lists.push(at);
    }
    show
}

/// The factory default and then the user's own, in the order the arrows step through them.
fn presets(app: &mut SoundApp, plugin: &str) -> Vec<String> {
    let now = app.last_frame.unwrap_or_default();
    if let Some((_, names)) = app.plugin_header.names.get(plugin).filter(|(at, _)| (now - at).abs() < FRESH_SECS) {
        return names.clone();
    }
    let mut own = preset_dir(app, plugin).map(|dir| preset_names(&dir)).unwrap_or_default();
    own.sort_by_cached_key(|name| (name.to_lowercase(), name.clone()));
    let names: Vec<String> = std::iter::once(FACTORY_DEFAULT.to_owned()).chain(own).collect();
    app.plugin_header.names.insert(plugin.to_owned(), (now, names.clone()));
    names
}

/// `window.plugin_preset`: loads the preset `name` into `at`.
pub(crate) fn load(app: &mut SoundApp, at: Slot, name: &str) -> Result<(), String> {
    let plugin = insert(app, at)?.plugin;
    let info = crate::mix_window::plugin_info(&plugin).ok_or("the plugin is not installed")?;
    let hosted = soundcraft_mix::is_third_party(&plugin);
    let params = if name == FACTORY_DEFAULT {
        if hosted {
            // The defaults a plugin reports aren't always what it starts with.
            return apply(app, at, &Settings { plugin, preset: name.to_owned(), params: Map::new(), state: None, held: Vec::new() });
        }
        info.params.iter().map(|p| (p.id.to_owned(), json!(info.start(p)))).collect()
    } else {
        let saved = read(app, &plugin, name)?;
        let params = recallable(info, &saved.params);
        if let (true, Some(state)) = (hosted, saved.state) {
            return apply(app, at, &Settings { plugin, preset: name.to_owned(), params, state, held: saved.held });
        }
        params
    };
    app.run("mix.insert_params", json!({"track": at.0.0, "slot": at.1, "params": params, "preset": name})).map(drop)
}

/// Steps `at` to the next preset, or the one before.
pub(crate) fn step(app: &mut SoundApp, at: Slot, forward: bool) -> Result<String, String> {
    let ins = insert(app, at)?;
    let names = presets(app, &ins.plugin);
    let n = names.len();
    let next = match names.iter().position(|name| *name == ins.preset) {
        Some(i) if forward => (i + 1) % n,
        Some(i) => (i + n - 1) % n,
        None if forward => 0,
        None => n - 1,
    };
    let name = names.get(next).cloned().ok_or("no presets")?;
    load(app, at, &name)?;
    Ok(name)
}

fn file(app: &SoundApp, plugin: &str, name: &str) -> Option<std::path::PathBuf> {
    preset_file(&preset_dir(app, plugin)?, name, false).ok()
}

fn read(app: &SoundApp, plugin: &str, name: &str) -> Result<Preset, String> {
    let saved = file(app, plugin, name).and_then(|file| serde_json::from_str::<Value>(&std::fs::read_to_string(file).ok()?).ok());
    let params = saved.as_ref().and_then(|s| s.get("params")?.as_object().cloned());
    let (Some(saved), Some(params)) = (saved, params) else { return Err(format!("no preset `{name}` that can be read")) };
    let state = match saved.get("state") {
        None => None,
        Some(Value::Null) => Some(None),
        // Another plugin's state is bytes this one was never meant to read.
        Some(Value::String(_)) if saved["plugin"] != plugin => return Err(format!("the preset `{name}` is of another plugin")),
        Some(Value::String(state)) => Some(Some(state.clone())),
        Some(_) => return Err(format!("the preset `{name}` is damaged")),
    };
    let held = saved["held"].as_array().into_iter().flatten().filter_map(|id| Some(id.as_str()?.to_owned())).collect();
    Ok(Preset { params, state, held })
}

/// Whether the insert no longer sounds as the preset it goes by. A preset that can't be read can't tell.
fn edited(app: &mut SoundApp, info: &PluginInfo, ins: &Insert) -> bool {
    let differs = |id: &str, wanted: f32| {
        info.params.iter().find(|p| p.id == id).is_some_and(|p| {
            let has = ins.params.get(p.id).copied().unwrap_or(p.default);
            (has - p.clamp(wanted)).abs() > (p.max - p.min).abs() * 1e-5
        })
    };
    if ins.preset == FACTORY_DEFAULT {
        // An older session's insert can lack a parameter that now starts elsewhere: it was not edited for that.
        return info.params.iter().any(|p| differs(p.id, if ins.params.contains_key(p.id) { info.start(p) } else { p.default }));
    }
    let now = app.last_frame.unwrap_or_default();
    let key = (ins.plugin.clone(), ins.preset.clone());
    if app.plugin_header.read.get(&key).is_none_or(|r| (now - r.looked).abs() >= FRESH_SECS) {
        let found = file(app, &ins.plugin, &ins.preset).and_then(|file| std::fs::metadata(file).ok());
        let stamp = found.and_then(|m| Some((m.modified().ok()?, m.len())));
        match app.plugin_header.read.get_mut(&key).filter(|r| r.stamp.is_some() && r.stamp == stamp) {
            Some(r) => r.looked = now,
            None => {
                let saved = read(app, &ins.plugin, &ins.preset).ok();
                let whole = saved.as_ref().is_some_and(|s| s.state.is_some());
                app.plugin_header.read.insert(key.clone(), Read { looked: now, stamp, params: saved.map(|s| s.params), whole });
            }
        }
    }
    let Some(Read { params: Some(saved), whole, .. }) = app.plugin_header.read.get(&key) else { return false };
    // A hosted plugin's other settings can't be told apart: it may write the same ones differently each time.
    let more = *whole && ins.params.keys().any(|id| !saved.contains_key(id));
    more || recallable(info, saved).iter().any(|(id, value)| value.as_f64().is_some_and(|v| differs(id, v as f32)))
}

fn shown_name(preset: &str) -> &str {
    if preset == FACTORY_DEFAULT { text("Factory Default") } else { preset }
}

/// Runs what a button of the header does, and says a refusal.
fn told<T>(app: &mut SoundApp, done: Result<T, String>) {
    if let Err(e) = done {
        app.ui.say(crate::localization::error_text(&e));
    }
}

/// The window the header is drawn for.
pub(super) struct Header<'a> {
    pub at: Slot,
    pub info: &'static PluginInfo,
    pub ins: &'a Insert,
    /// Whether the plugin has looks to pick.
    pub skins: bool,
}

/// How a button of the header looks.
#[derive(Clone, Copy, Default)]
struct Face {
    /// Lit in this colour, with these words on it.
    lit: Option<[egui::Color32; 2]>,
    /// Stands on the row without a face of its own.
    bare: bool,
    strong: bool,
    /// Opens a menu.
    menu: bool,
    /// Joined to the button on its left, on its right.
    joined: [bool; 2],
    off: bool,
}

const JOIN_LEFT: [bool; 2] = [true, false];
const JOIN_RIGHT: [bool; 2] = [false, true];

fn wide(ui: &Ui, words: &str, face: Face) -> f32 {
    let font = if face.strong { bold(12.0) } else { regular(12.0) };
    let words = ui.painter().layout_no_wrap(words.to_owned(), font, egui::Color32::PLACEHOLDER).size().x;
    (words + 18.0 + if face.menu { ARROW } else { 0.0 }).ceil()
}

/// A button of the header at `rect`. `name` is what a screen reader calls it.
fn button(ui: &mut Ui, rect: Rect, words: &str, name: &str, face: Face) -> egui::Response {
    let t = Tokens::current();
    let id = ui.scope_id().with(("header", name));
    let resp = ui.interact(rect, id, if face.off { Sense::hover() } else { Sense::click() });
    let ink = match face.lit {
        _ if face.off => t.text_dim.gamma_multiply(0.7),
        Some([_, ink]) => ink,
        None => t.text,
    };
    let [left, right] = face.joined.map(|joined| if joined { 0 } else { 4 });
    let corners = CornerRadius { nw: left, sw: left, ne: right, se: right };
    let fill = match face.lit {
        Some([fill, _]) => fill,
        None if face.bare => egui::Color32::TRANSPARENT,
        None if crate::theme::is_light() => t.slot_face[0],
        None => t.button,
    };
    let lift = if resp.is_pointer_button_down_on() {
        -0.1
    } else if resp.hovered() && !face.off {
        0.08
    } else {
        0.0
    };
    let hovered = face.bare && face.lit.is_none() && resp.hovered() && !face.off;
    let fill = if hovered { t.button } else { crate::widgets::shade(fill, lift) };
    let edge = if face.bare && face.lit.is_none() { Stroke::NONE } else { Stroke::new(1.0, t.border) };
    let p = ui.painter();
    p.rect(rect, corners, fill, edge, StrokeKind::Inside);
    let room = rect.shrink2(vec2(6.0, 0.0)).with_max_x(rect.right() - if face.menu { ARROW + 2.0 } else { 6.0 });
    let font = if face.strong { bold(12.0) } else { regular(12.0) };
    let mut job = egui::text::LayoutJob::simple_singleline(words.to_owned(), font, ink);
    job.wrap = egui::text::TextWrapping::truncate_at_width(room.width().max(0.0));
    let galley = p.layout_job(job);
    let at = Align2::CENTER_CENTER.align_size_within_rect(galley.size(), room).min;
    p.galley(at, galley, ink);
    if face.menu {
        arrow(p, pos2(rect.right() - ARROW + 2.0, rect.center().y), ink);
    }
    if resp.has_focus() {
        crate::widgets::show_focus(p, rect, &resp);
    }
    resp.widget_info(|| match face.lit {
        Some(_) => egui::WidgetInfo::selected(egui::Role::Button, !face.off, true, name),
        None => egui::WidgetInfo::labeled(egui::Role::Button, !face.off, name),
    });
    resp
}

/// The mark of a button that opens a menu.
fn arrow(p: &egui::Painter, c: egui::Pos2, ink: egui::Color32) {
    p.line(vec![c + vec2(-3.0, -1.5), c + vec2(0.0, 1.5), c + vec2(3.0, -1.5)], Stroke::new(1.2, ink));
}

/// Two buttons' worth of `on`, for one that is either.
fn toggled(resp: egui::Response, on: bool, name: &str) -> egui::Response {
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, name));
    resp
}

type Popups = Vec<(egui::LayerId, Slot)>;

/// The menu of the button `resp`. It gives its button the focus back once an entry has closed it.
fn menu(at: Slot, popups: &mut Popups, resp: &egui::Response, typed: bool, items: impl FnOnce(&mut Ui)) {
    let mut popup = egui::Popup::menu(resp);
    if typed {
        // The edit menu of a field in it is a popup of its own, and can reach past this one's edge.
        let edits = crate::framework::craft_popup_open(&resp.ctx);
        popup = popup.close_behavior(if edits { egui::PopupCloseBehavior::IgnoreClicks } else { egui::PopupCloseBehavior::CloseOnClickOutside });
    }
    let shown = popup.show(|ui| {
        popups.push((ui.layer_id(), at));
        items(ui);
        ui.will_parent_close()
    });
    let open = egui::Popup::is_id_open(&resp.ctx, egui::Popup::default_response_id(resp));
    resp.ctx.accesskit_node_builder(resp.id, |node| {
        node.set_has_popup(egui::accesskit::HasPopup::Menu);
        node.set_expanded(open);
    });
    if let Some(shown) = shown {
        let escaped = shown.response.should_close() && resp.ctx.input(|i| i.key_pressed(egui::Key::Escape));
        if shown.inner || escaped {
            resp.request_focus();
        }
    }
}

/// The plugins of a track, by slot.
fn used(app: &SoundApp, track: TrackId) -> Vec<(usize, &'static str)> {
    let Some(t) = app.engine.session().track(track) else { return Vec::new() };
    let instrument = t.instrument.iter().map(|i| (soundcraft_mix::INSTRUMENT_SLOT, i));
    let inserts = t.mixer.inserts.iter().enumerate().filter_map(|(slot, i)| Some((slot, i.as_ref()?)));
    instrument.chain(inserts).filter_map(|(slot, i)| Some((slot, crate::mix_window::plugin_info(&i.plugin)?.name))).collect()
}

/// Shows another insert in the window of `at`.
fn go(app: &mut SoundApp, at: Slot, to: Slot) {
    let from = json!({"track": at.0.0, "slot": slot_value(at.1)});
    let done = app.run("window.plugin", json!({"track": to.0.0, "slot": slot_value(to.1), "instead_of": from}));
    told(app, done);
}

fn track_entries(app: &mut SoundApp, ui: &mut Ui, at: Slot) {
    let tracks: Vec<(TrackId, String)> = {
        let s = app.engine.session();
        s.tracks.iter().filter(|t| !t.inactive).map(|t| (t.id, t.name.clone())).collect()
    };
    crate::mix_window::scrolled_menu(ui, |ui| {
        for (track, name) in tracks {
            let used = used(app, track);
            // The same slot where the track has a plugin there, or else its first.
            let Some(slot) = used.iter().map(|(slot, _)| *slot).find(|slot| *slot == at.1).or_else(|| used.first().map(|(slot, _)| *slot)) else {
                continue;
            };
            let entry = ui.choice(track == at.0, name);
            crate::mix_window::keep_in_view(&entry);
            if entry.clicked() {
                if track != at.0 {
                    go(app, at, (track, slot));
                }
                ui.close();
            }
        }
    });
}

fn insert_entries(app: &mut SoundApp, ui: &mut Ui, at: Slot) {
    for (slot, plugin) in used(app, at.0) {
        if ui.choice(slot == at.1, format!("{}: {plugin}", slot_name(slot))).clicked() {
            if slot != at.1 {
                go(app, at, (at.0, slot));
            }
            ui.close();
        }
    }
}

fn plugin_entries(app: &mut SoundApp, ui: &mut Ui, at: Slot) {
    if at.1 == soundcraft_mix::INSTRUMENT_SLOT {
        crate::mix_window::instrument_menu(app, ui, at.0);
    } else {
        crate::mix_window::plugin_menu(app, ui, at.0, at.1, false);
    }
}

fn automation_entries(app: &mut SoundApp, ui: &mut Ui, at: Slot, mode: soundcraft_model::AutomationMode) {
    for m in soundcraft_model::AutomationMode::ALL {
        if ui.choice(m == mode, text(m.label())).clicked() {
            let _ = app.run("mix.automation_mode", json!({"track": at.0.0, "mode": m.label()}));
            ui.close();
        }
    }
}

/// The first row: the window's pin and close buttons, and which plugin it shows. Whether it was closed.
pub(super) fn title_row(app: &mut SoundApp, ui: &mut Ui, head: &Header<'_>, popups: &mut Popups, pin: impl FnOnce(&mut SoundApp, &mut Ui)) -> bool {
    let at = head.at;
    let row = row(ui, false);
    let (left, right) = (row.left() + EDGE, row.right() - EDGE);
    let part = |from: f32, to: f32| Rect::from_x_y_ranges(from..=to, row.center().y - BUTTON / 2.0..=row.center().y + BUTTON / 2.0);
    let mut pin_ui = ui.new_child(egui::UiBuilder::new().max_rect(part(left, left + 18.0)).layout(egui::Layout::left_to_right(egui::Align::Center)));
    pin(app, &mut pin_ui);
    let from = left + 18.0 + GAP;
    let mut to = right - BUTTON - GAP;

    let (track, mode) = app.engine.session().track(at.0).map(|t| (t.name.clone(), t.mixer.automation_mode)).unwrap_or_default();
    let menu_face = Face { menu: true, ..Face::default() };
    let slot = if at.1 == soundcraft_mix::INSTRUMENT_SLOT { slot_name(at.1) } else { slot_letter(at.1).to_string() };
    let plugin = text(head.info.name);
    let strong = Face { strong: true, ..menu_face };
    let track_wide = wide(ui, &track, menu_face).min(120.0);
    let slot_wide = wide(ui, &slot, menu_face);
    let plugin_wide = wide(ui, plugin, strong);
    let mut said = text(mode.label()).chars();
    let said: String = said.next().into_iter().flat_map(char::to_uppercase).chain(said.clone()).collect();
    let auto = format!("{}: {said}", text("Auto"));
    let auto_wide = wide(ui, &auto, menu_face);

    let mut x = from;
    let narrow = narrow(row.width());
    if !narrow {
        to -= auto_wide + GAP;
        let r = part(x, x + track_wide);
        let resp = button(ui, r, &track, &format!("{track}, {}", text("Track")), Face { joined: JOIN_RIGHT, ..menu_face });
        menu(at, popups, &resp, false, |ui| track_entries(app, ui, at));
        // The edges of joined buttons lie on each other.
        x = r.right() - 1.0;
        let r = part(x, x + slot_wide);
        let resp = button(ui, r, &slot, &format!("{slot}, {}", text("Insert")), Face { joined: [true, true], ..menu_face });
        menu(at, popups, &resp, false, |ui| insert_entries(app, ui, at));
        x = r.right() - 1.0;
    }
    let joined = if narrow { [false, false] } else { JOIN_LEFT };
    let r = part(x, (x + plugin_wide).min(to));
    let place = app.slot_place(at);
    let resp = button(ui, r, plugin, &format!("{plugin}, {}", text("Plugin")), Face { joined, ..strong });
    let resp = resp.on_hover_text(place);
    menu(at, popups, &resp, true, |ui| plugin_entries(app, ui, at));
    if !narrow {
        let r = part(to + GAP, to + GAP + auto_wide);
        let resp = button(ui, r, &auto, &format!("{auto}, {}", text("Automation mode")), menu_face);
        let resp = resp.on_hover_text(text("How this track plays and records automation"));
        menu(at, popups, &resp, false, |ui| automation_entries(app, ui, at, mode));
    }
    let r = part(right - BUTTON, right);
    let close = button(ui, r, "", text("Close window"), Face { bare: true, ..Face::default() });
    crate::icons::draw(ui.painter(), r.shrink(1.0), "close", Tokens::current().text);
    close.clicked()
}

/// Whether a window this wide keeps the tools it has no room for in its More menu.
fn narrow(width: f32) -> bool {
    width < 520.0
}

/// A row of the header: its place, painted.
fn row(ui: &mut Ui, second: bool) -> Rect {
    let t = Tokens::current();
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::hover());
    let r = ui.visuals().window_corner_radius;
    let corners = if second { CornerRadius::ZERO } else { CornerRadius { sw: 0, se: 0, ..r } };
    // The window's edge line stays.
    let p = ui.painter();
    p.rect_filled(rect, corners, if second { t.panel_bg } else { t.toolbar_bg });
    p.hline(rect.x_range(), rect.bottom() - 0.5, Stroke::new(1.0, t.border));
    rect
}

/// The second row: Bypass, the presets and what else can be done with an insert's settings.
pub(super) fn tool_row(app: &mut SoundApp, ui: &mut Ui, head: &Header<'_>, popups: &mut Popups) {
    let (at, ins, info) = (head.at, head.ins, head.info);
    let t = Tokens::current();
    let row = row(ui, true);
    let part = |from: f32, to: f32| Rect::from_x_y_ranges(from..=to, row.center().y - BUTTON / 2.0..=row.center().y + BUTTON / 2.0);
    let plain = Face::default();
    let narrow = narrow(row.width());
    let mut x = row.left() + EDGE;

    let label = text("Bypass");
    let lit = ins.bypass.then_some([t.mute, t.text_dark]);
    let r = part(x, x + wide(ui, label, plain));
    // The transport owns Space even with Bypass focused. Only an unclaimed chord (such as Alt+Space) presses it.
    let resp = toggled(button(ui, r, label, label, Face { lit, ..plain }), ins.bypass, label);
    if resp.clicked() {
        let _ = app.run("mix.insert_bypass", json!({"track": at.0.0, "slot": at.1}));
    }
    x = r.right() + GAP;

    let blue = [t.accent, egui::Color32::WHITE];
    let listed = app.plugin_header.shows_list(at);
    if !narrow {
        let r = part(x, x + 24.0);
        let name = text("Preset list");
        let resp = toggled(button(ui, r, "", name, Face { lit: listed.then_some(blue), bare: true, ..plain }), listed, name);
        let ink = if listed { blue[1] } else { t.text };
        let icon = Rect::from_center_size(r.center(), vec2(13.0, 11.0));
        ui.painter().rect_stroke(icon, 1.5, Stroke::new(1.2, ink), StrokeKind::Inside);
        ui.painter().vline(icon.left() + 4.5, icon.y_range(), Stroke::new(1.2, ink));
        if resp.on_hover_text(text("Show the presets beside the plugin")).clicked() {
            show_list(app, at, None);
        }
        x = r.right() + GAP;
    }

    // From the right: what stands there takes its room first, and the preset's name has the rest.
    let more = part(row.right() - EDGE - 24.0, row.right() - EDGE);
    let [save, copy_word, paste_word] = [text("Save"), text("Copy"), text("Paste")];
    let [save_wide, copy_wide, paste_wide] = [save, copy_word, paste_word].map(|word| wide(ui, word, plain));
    let tools = if narrow { 0.0 } else { save_wide + 48.0 + copy_wide + paste_wide + 3.0 * GAP };
    let mut to = more.left() - GAP - tools;

    // The preset, between the arrows that step through them.
    let field = part(x, to.max(x + 40.0));
    ui.painter().rect_filled(field, 4.0, t.counter_bg);
    let bare = Face { bare: true, ..plain };
    for (r, name, turn, forward) in
        [(field.with_max_x(field.left() + 20.0), "Previous preset", 1.0, false), (field.with_min_x(field.right() - 20.0), "Next preset", -1.0, true)]
    {
        let resp = button(ui, r, "", text(name), bare);
        let c = r.center();
        // The field is dark in both themes.
        ui.painter().line(vec![c + vec2(2.0 * turn, -4.0), c - vec2(2.0 * turn, 0.0), c + vec2(2.0 * turn, 4.0)], Stroke::new(1.4, t.text));
        if resp.on_hover_text(text(name)).clicked() {
            let done = step(app, at, forward);
            told(app, done);
        }
    }
    let changed = edited(app, info, ins);
    let preset = shown_name(&ins.preset).to_owned();
    let r = field.shrink2(vec2(21.0, 0.0));
    let said =
        if changed { crate::localized_format!("{preset}, edited, Presets", preset = preset) } else { format!("{preset}, {}", text("Presets")) };
    let resp = preset_button(ui, r, &preset, changed, &said);
    menu(at, popups, &resp, true, |ui| {
        // A folder that can't be read in full is named, not shown as having no presets.
        if let Some(dir) = preset_dir(app, &ins.plugin)
            && let Err(e) = crate::listed_presets(ui, &dir)
        {
            ui.label(&*e);
        }
        // The menu can't leave its window, and a native one can be small: a long list scrolls, so what is under it stays
        // in reach.
        let room = (ui.ctx().content_rect().height() - 110.0).max(40.0);
        egui::ScrollArea::vertical().max_height(room).min_scrolled_height(40.0).show(ui, |ui| {
            for name in presets(app, &ins.plugin) {
                let entry = ui.choice(name == ins.preset, shown_name(&name));
                // An entry that gets the focus by key may be out of sight in the scrolled list.
                crate::mix_window::keep_in_view(&entry);
                if entry.clicked() {
                    let done = load(app, at, &name);
                    told(app, done);
                    ui.close();
                }
            }
        });
        if narrow {
            ui.rule();
            save_row(app, ui, at, info);
        }
    });

    if !narrow {
        to += GAP;
        let r = part(to, to + save_wide);
        let resp = button(ui, r, save, save, plain).on_hover_text(text("Save these settings as a preset"));
        menu(at, popups, &resp, true, |ui| save_row(app, ui, at, info));
        to = r.right() + GAP;
        let b = on_b(app, at, &ins.plugin);
        for (n, (word, is)) in [("A", !b), ("B", b)].into_iter().enumerate() {
            let r = part(to, to + 24.0);
            let face = Face { lit: is.then_some(blue), joined: if n == 0 { JOIN_RIGHT } else { JOIN_LEFT }, ..plain };
            let name = crate::localized_format!("{set}, Compare settings", set = word);
            let resp = toggled(button(ui, r, word, &name, face), is, &name);
            if resp.on_hover_text(text("Two sets of settings to switch between")).clicked() && !is {
                let done = app.run("window.plugin_compare", json!({"track": at.0.0, "slot": at.1, "side": word.to_lowercase()}));
                told(app, done);
            }
            to = r.right();
        }
        to += GAP;
        let r = part(to, to + copy_wide);
        let hint = text("Copy this plugin's settings");
        if button(ui, r, copy_word, copy_word, Face { joined: JOIN_RIGHT, ..plain }).on_hover_text(hint).clicked() {
            run_on(app, "window.plugin_copy_settings", at);
        }
        let r = part(r.right() - 1.0, r.right() - 1.0 + paste_wide);
        let fits = pastes(app, &ins.plugin);
        let hint = text(if fits { "Paste the copied settings" } else { "Copy the settings of a plugin of this kind first" });
        if button(ui, r, paste_word, paste_word, Face { joined: JOIN_LEFT, off: !fits, ..plain }).on_hover_text(hint).clicked() {
            run_on(app, "window.plugin_paste_settings", at);
        }
    }

    let resp = button(ui, more, "", text("More"), bare);
    for n in [-1.0, 0.0, 1.0] {
        ui.painter().circle_filled(more.center() + vec2(5.0 * n, 0.0), 1.4, t.text);
    }
    let mut load = false;
    menu(at, popups, &resp, false, |ui| load = more_entries(app, ui, head, narrow));
    load_preset_file(app, ui.ctx(), at.0, at.1, info.id, load);
}

fn pastes(app: &SoundApp, plugin: &str) -> bool {
    app.plugin_header.copied.as_ref().is_some_and(|c| c.plugin == plugin)
}

fn run_on(app: &mut SoundApp, id: &str, at: Slot) {
    let done = app.run(id, json!({"track": at.0.0, "slot": slot_value(at.1)}));
    told(app, done);
}

/// The preset's name in its dark field, with a dot before it once the settings are no longer the preset's.
fn preset_button(ui: &mut Ui, rect: Rect, preset: &str, changed: bool, said: &str) -> egui::Response {
    let t = Tokens::current();
    let resp = ui.interact(rect, ui.scope_id().with("header preset"), Sense::click());
    let p = ui.painter();
    let (dot, tip) = (if changed { 11.0 } else { 0.0 }, 14.0);
    let mut job = egui::text::LayoutJob::simple_singleline(preset.to_owned(), bold(12.0), t.text);
    job.wrap = egui::text::TextWrapping::truncate_at_width((rect.width() - dot - tip).max(0.0));
    let galley = p.layout_job(job);
    let mut x = rect.center().x - (galley.size().x + dot + tip) / 2.0;
    if changed {
        p.circle_filled(pos2(x + 3.0, rect.center().y), 3.0, t.meter_yellow);
        x += dot;
    }
    let wide = galley.size().x;
    p.galley(pos2(x, rect.center().y - galley.size().y / 2.0), galley, t.text);
    arrow(p, pos2(x + wide + 9.0, rect.center().y), t.text);
    if resp.has_focus() {
        crate::widgets::show_focus(p, rect, &resp);
    }
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, said));
    resp
}

/// The entries of the More menu. Whether the one that loads a preset file was picked.
fn more_entries(app: &mut SoundApp, ui: &mut Ui, head: &Header<'_>, narrow: bool) -> bool {
    let (at, ins) = (head.at, head.ins);
    if narrow {
        ui.menu_button(text("Track"), |ui| track_entries(app, ui, at));
        ui.menu_button(text("Insert"), |ui| insert_entries(app, ui, at));
        let mode = app.engine.session().track(at.0).map(|t| t.mixer.automation_mode).unwrap_or_default();
        ui.menu_button(text("Automation mode"), |ui| automation_entries(app, ui, at, mode));
        ui.rule();
        let listed = app.plugin_header.shows_list(at);
        if ui.choice(listed, text("Preset list")).clicked() {
            show_list(app, at, None);
            ui.close();
        }
        let to = if on_b(app, at, &ins.plugin) { "A" } else { "B" };
        if ui.action(crate::localized_format!("Switch to settings {set}", set = to)).clicked() {
            run_on(app, "window.plugin_compare", at);
            ui.close();
        }
        if ui.action(text("Copy Settings")).clicked() {
            run_on(app, "window.plugin_copy_settings", at);
            ui.close();
        }
        let fits = pastes(app, &ins.plugin);
        if ui.add_enabled(fits, crate::controls::Action::new(text("Paste Settings"))).clicked() {
            run_on(app, "window.plugin_paste_settings", at);
            ui.close();
        }
        ui.rule();
    }
    let load = preset_file_button(app, ui, head.info.id);
    if load {
        ui.close();
    }
    if head.skins {
        ui.menu_button(text("Skin"), |ui| crate::skin::entries(app, ui, &ins.plugin));
        ui.rule();
    }
    if soundcraft_mix::is_third_party(&ins.plugin) && super::plugin_dock::shows(app, at) {
        if ui.action(text("Show as List of Controls")).clicked() {
            if let Some(p) = app.player() {
                p.close_editor(at.0, at.1);
            }
            ui.close();
        }
        if crate::plugin_thumbnails::CAN_CAPTURE && ui.action(text("Capture Thumbnail")).clicked() {
            run_on(app, "ui.plugin_thumbnail", at);
            ui.close();
        }
        ui.rule();
    }
    let active = if ins.active { "Make Inactive" } else { "Make Active" };
    if ui.action(text(active)).clicked() {
        run_on(app, "mix.insert_active", at);
        ui.close();
    }
    if ui.action(crate::localized_format!("Remove from {insert}", insert = slot_name(at.1))).clicked() {
        run_on(app, "mix.insert_remove", at);
        ui.close();
    }
    load
}

/// The list of presets beside the plugin, in `rect`: found by name, the favorites, or the user's own.
pub(super) fn preset_list(app: &mut SoundApp, ui: &mut Ui, head: &Header<'_>, rect: Rect) {
    let (at, ins) = (head.at, head.ins);
    let t = Tokens::current();
    let r = ui.visuals().window_corner_radius;
    ui.painter().rect_filled(rect, CornerRadius { sw: r.sw, ..CornerRadius::ZERO }, t.panel_bg);
    ui.painter().vline(rect.right() - 0.5, rect.y_range(), Stroke::new(1.0, t.border));
    let inner = rect.shrink(EDGE);
    let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(inner).id_salt(("presets", at.0.0, at.1)));
    let ui = &mut ui;
    ui.set_clip_rect(ui.clip_rect().intersect(rect));
    let id = ui.scope_id();
    let (mut query, mut shown) = ui.data(|d| d.get_temp::<(String, Shown)>(id)).unwrap_or_default();
    let name = text("Search presets");
    let field = ui.add(crate::controls::Input::new(&mut query).hint_text(name).desired_width(inner.width()));
    crate::widgets::named_text_field(field, name);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        for (kind, word) in [(Shown::All, "All"), (Shown::Favorites, "Favorites"), (Shown::Mine, "Mine")] {
            if ui.selectable_label(shown == kind, egui::RichText::new(text(word)).font(regular(12.0))).clicked() {
                shown = kind;
            }
        }
    });
    ui.data_mut(|d| d.insert_temp(id, (query.clone(), shown)));
    let find = query.trim().to_lowercase();
    let mut favorites = app.ui.preset_favorites.get(&ins.plugin).cloned().unwrap_or_default();
    let names = presets(app, &ins.plugin);
    let matching = |name: &String| {
        let kind = match shown {
            Shown::All => true,
            Shown::Favorites => favorites.contains(name),
            Shown::Mine => name != FACTORY_DEFAULT,
        };
        kind && (find.is_empty() || shown_name(name).to_lowercase().contains(&find))
    };
    let (built_in, own): (Vec<String>, Vec<String>) = names.into_iter().filter(matching).partition(|name| name == FACTORY_DEFAULT);
    let mut starred = None;
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 1.0;
        if own.is_empty() && built_in.is_empty() {
            ui.caption(text("No presets here"));
        }
        for (title, names) in [("My presets", own), ("Built in", built_in)] {
            if names.is_empty() {
                continue;
            }
            ui.add_space(4.0);
            ui.caption(text(title));
            for name in names {
                let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), 22.0), Sense::hover());
                let star = row.with_min_x(row.right() - 22.0);
                let on = name == ins.preset;
                let says = shown_name(&name);
                let resp = ui.interact(row.with_max_x(star.left()), ui.scope_id().with(("preset", &name)), Sense::click());
                resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, says));
                let ink = if on { egui::Color32::WHITE } else { t.text };
                let p = ui.painter();
                if on {
                    p.rect_filled(row, 4.0, t.accent);
                } else if resp.hovered() {
                    p.rect_filled(row, 4.0, t.button);
                }
                let mut job = egui::text::LayoutJob::simple_singleline(says.to_owned(), if on { bold(12.0) } else { regular(12.0) }, ink);
                job.wrap = egui::text::TextWrapping::truncate_at_width(row.width() - 30.0);
                let galley = p.layout_job(job);
                p.galley(pos2(row.left() + 6.0, row.center().y - galley.size().y / 2.0), galley, ink);
                if resp.gained_focus() {
                    resp.scroll_to_me(None);
                }
                if resp.has_focus() {
                    crate::widgets::show_focus(p, row, &resp);
                }
                if resp.clicked() {
                    let done = load(app, at, &name);
                    told(app, done);
                }
                let liked = favorites.contains(&name);
                let resp = ui.interact(star, ui.scope_id().with(("star", &name)), Sense::click());
                let label = crate::localized_format!("Favorite, {preset}", preset = says);
                resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, liked, &label));
                let colour = if on || !liked { ink } else { t.meter_yellow };
                ui.painter().text(star.center(), Align2::CENTER_CENTER, if liked { "★" } else { "☆" }, regular(13.0), colour);
                if resp.has_focus() {
                    crate::widgets::show_focus(ui.painter(), star, &resp);
                }
                if resp.clicked() {
                    starred = Some((name, !liked));
                }
            }
        }
    });
    if let Some((name, like)) = starred {
        if like {
            favorites.insert(name)
        } else {
            favorites.remove(&name)
        };
        app.ui.preset_favorites.insert(ins.plugin.clone(), favorites);
    }
}
