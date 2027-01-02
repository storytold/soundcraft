use super::modifiers::{ALL_TRACKS, SELECTED_TRACKS};
use super::{Color32, Rect, SoundApp, TrackId, TrackKind, Ui, json, pos2, vec2};
use crate::controls::EditorUi as _;

/// An insert's menu: a search field that takes typing at once, then (until something is typed)
/// Bypass, removal, moving and copying, and the plugins by category and format. On an instrument
/// or MIDI track it also offers the instruments, in a group of their own: picking one loads it as
/// the track's instrument, as the Instrument section does.
pub fn plugin_menu(app: &mut SoundApp, ui: &mut Ui, id: TrackId, slot: usize, occupied: bool) {
    plugin_menu_with_search(app, ui, id, slot, occupied, "plugin-search");
}

/// [`plugin_menu`] with a search of its own, named `search_key`: two menus of one slot that can
/// open straight after each other (its dot's list and its right-click menu) each start empty.
pub(super) fn plugin_menu_with_search(app: &mut SoundApp, ui: &mut Ui, id: TrackId, slot: usize, occupied: bool, search_key: &'static str) {
    // On an instrument or MIDI track the inserts also list instruments, whose picks go to the
    // track's instrument slot (#372, #2337).
    let hosts_instrument = hosts_instrument(app, id);
    let mut search = MenuSearch::show(ui, egui::Id::unique((search_key, id.0, slot)), crate::localization::text("Search plugins…"));
    // The picker says how to reach more tracks, as its slot does: focus starts in this field.
    let mac = ui.ctx().os().is_mac();
    let _ = ui.ctx().accesskit_node_builder(search.field_id(), |node| node.set_description(many_tracks_hint(mac, hosts_instrument)));
    let marks = MenuMarks::for_menu(app, ui, search.id, search.opened);
    if search.typing() {
        if let Some((plugin, instrument)) = plugin_search_kinds(ui, &mut search, hosts_instrument, true, &marks) {
            if instrument {
                pick_insert_instrument(app, ui, id, &plugin);
            } else {
                pick_insert(app, ui, id, slot, &plugin);
            }
        }
        marks.didnt_load(app, ui, &search);
        return;
    }
    // The full browser, aimed at this slot: what is picked there goes here.
    if ui.action(crate::localization::text("Plugin Browser…")).clicked() {
        app.plugin_browser.open_for(crate::plugin_browser::Target::Insert(id, slot));
        app.ui.show_plugin_browser = true;
        ui.close();
    }
    if occupied {
        let plugin = app.engine.session().track(id).and_then(|t| t.mixer.inserts.get(slot)?.as_ref().map(|i| i.plugin.clone()));
        if let Some(plugin) = plugin {
            turn_on_row(app, ui, &plugin);
        }
        if ui.action(crate::localization::text("Bypass")).clicked() {
            run_pick(app, ui, "mix.insert_bypass", json!({"track": id.0, "slot": slot}));
        }
        let insert = app.engine.session().track(id).and_then(|t| t.mixer.inserts.get(slot)).and_then(Option::as_ref);
        let active = insert.is_none_or(|i| i.active);
        if ui.action(crate::localization::text(if active { "Make Inactive" } else { "Make Active" })).clicked() {
            match app.run("mix.insert_active", json!({"track": id.0, "slot": slot})) {
                Ok(_) => super::slots::say_insert_active(app, ui.ctx(), (id, slot)),
                Err(e) => app.ui.status = crate::localization::error_text(&e),
            }
            ui.close();
        }
        if ui.action(crate::localization::text("no insert")).clicked() {
            run_pick(app, ui, "mix.insert_remove", json!({"track": id.0, "slot": slot}));
        }
        capture_item(app, ui, id, json!(slot), slot);
        move_or_copy_menus(app, ui, id, slot);
        ui.rule();
    }
    if let Some(plugin) = favorites(ui, &marks, false) {
        pick_insert(app, ui, id, slot, &plugin);
        return;
    }
    if hosts_instrument {
        ui.menu_button(crate::localization::text("Instruments"), |ui| {
            let mut picked = None;
            for p in soundcraft_dsp::plugins().iter().filter(|p| p.is_instrument && !marks.hidden(p.id)) {
                if ui.action(p.name).clicked() {
                    picked = Some(p.id.to_string());
                }
            }
            if let Some(p) = hosted_menus(ui, true, &marks) {
                picked = Some(p);
            }
            if let Some(plugin) = picked {
                pick_insert_instrument(app, ui, id, &plugin);
            }
        });
    }
    let mut cats: Vec<soundcraft_dsp::Category> = Vec::new();
    for p in soundcraft_dsp::plugins() {
        if !p.is_instrument && !marks.hidden(p.id) && !cats.contains(&p.category) {
            cats.push(p.category);
        }
    }
    for c in cats {
        ui.menu_button(format!("{c:?}"), |ui| {
            for p in soundcraft_dsp::plugins().iter().filter(|p| p.category == c && !p.is_instrument && !marks.hidden(p.id)) {
                if ui.action(p.name).clicked() {
                    pick_insert(app, ui, id, slot, p.id);
                }
            }
        });
    }
    if let Some(plugin) = hosted_menus(ui, false, &marks) {
        pick_insert(app, ui, id, slot, &plugin);
    }
    marks.didnt_load(app, ui, &search);
}

/// The user's favorite and hidden plugins as the menus use them, looked up by id from the engine's marks each frame
/// (so plugins a scan finds later, and marks an agent changes meanwhile, are honoured), and the hosts' plugin lists as
/// they were when the menu opened or a host finished its first scan. Hidden plugins are left out of the menus'
/// lists but still found by their search.
pub(super) struct MenuMarks {
    marks: soundcraft_engine::plugin_catalog::SavedMarks,
    hosts: std::sync::Arc<HostLists>,
}

/// A hosted plugin as the menus list it.
#[derive(Clone)]
struct Hosted {
    id: String,
    name: String,
    vendor: String,
    instrument: bool,
    format: &'static str,
}

impl Hosted {
    /// The name with its vendor and format, so the builds of one plugin, and plugins of one name, are told apart.
    fn full_name(&self) -> String {
        self.full_name_as(&self.name)
    }

    /// [`Self::full_name`], with `name` in place of the plugin's own.
    fn full_name_as(&self, name: &str) -> String {
        let format = self.format;
        if self.vendor.is_empty() { format!("{name} ({format})") } else { format!("{name} — {} ({format})", self.vendor) }
    }
}

/// The hosts' plugin lists for an open menu; `None` for a host that hasn't scanned yet. Each list
/// is read again only when its host's scan generation moves.
#[derive(Default)]
struct HostLists {
    clap: Option<Vec<Hosted>>,
    vst3: Option<Vec<Hosted>>,
    au: Vec<Hosted>,
    /// The files that couldn't be loaded.
    failed: std::sync::Arc<Vec<crate::didnt_load::Failed>>,
    generations: (u64, u64),
}

fn generations() -> (u64, u64) {
    (soundcraft_clap_host::published_version(), soundcraft_vst3_host::published_version())
}

impl HostLists {
    fn clap() -> Option<Vec<Hosted>> {
        soundcraft_clap_host::cached().map(|l| {
            l.into_iter().map(|d| Hosted { id: d.id, name: d.name, vendor: d.vendor, instrument: d.is_instrument, format: "CLAP" }).collect()
        })
    }

    fn vst3() -> Option<Vec<Hosted>> {
        soundcraft_vst3_host::cached().map(|l| {
            l.into_iter().map(|d| Hosted { id: d.id, name: d.name, vendor: d.vendor, instrument: d.is_instrument, format: "VST3" }).collect()
        })
    }

    /// The hosts' lists; Audio Units only while `au_on` (listing them reads the system's component list).
    fn read(au_on: bool, failed: std::sync::Arc<Vec<crate::didnt_load::Failed>>) -> Self {
        let au = if cfg!(target_os = "macos") && au_on {
            soundcraft_au_host::scan()
                .into_iter()
                .map(|d| Hosted { id: d.id, name: d.name, vendor: d.vendor, instrument: d.is_instrument, format: "AU" })
                .collect()
        } else {
            Vec::new()
        };
        // Read before the lists, so a scan that lands in between is read again next frame.
        let generations = generations();
        Self { clap: Self::clap(), vst3: Self::vst3(), au, failed, generations }
    }

    /// Every hosted plugin listed so far.
    fn all(&self) -> impl Iterator<Item = &Hosted> {
        self.clap.iter().flatten().chain(self.vst3.iter().flatten()).chain(&self.au)
    }
}

impl MenuMarks {
    /// The marks for the menu whose search is `id`. When it has just opened the marks file is read again (through
    /// `plugins.list`, so the automation roots apply) and the hosts' lists are taken. While it stays open a host's
    /// list is taken again only when that host has scanned since (two atomic loads a frame otherwise).
    fn for_menu(app: &mut SoundApp, ui: &Ui, id: egui::Id, opened: bool) -> Self {
        let failed =
            |app: &mut SoundApp| app.engine.execute("plugins.list", &json!({})).map(|list| crate::didnt_load::read(&list)).unwrap_or_default();
        let key = id.with("hosts");
        let kept = if opened { None } else { ui.data(|d| d.get_temp::<std::sync::Arc<HostLists>>(key)) };
        let now = generations();
        let hosts = match kept {
            Some(h) if h.generations == now => h,
            Some(h) => {
                let clap = if h.generations.0 == now.0 { h.clap.clone() } else { HostLists::clap() };
                let vst3 = if h.generations.1 == now.1 { h.vst3.clone() } else { HostLists::vst3() };
                let h = std::sync::Arc::new(HostLists { clap, vst3, au: h.au.clone(), failed: failed(app), generations: now });
                ui.data_mut(|d| d.insert_temp(key, h.clone()));
                h
            }
            None => {
                let failed = failed(app);
                let au_on = app.engine.plugin_marks().format_on(soundcraft_engine::plugin_catalog::Format::Au);
                let h = std::sync::Arc::new(HostLists::read(au_on, failed));
                ui.data_mut(|d| d.insert_temp(key, h.clone()));
                h
            }
        };
        Self { marks: app.engine.plugin_marks(), hosts }
    }

    fn favorite(&self, id: &str) -> bool {
        self.marks.is_favorite(id)
    }

    /// Whether a host's format (as the menus name it) is switched on; a plugin of one switched off isn't offered.
    fn on(&self, format: &str) -> bool {
        use soundcraft_engine::plugin_catalog::Format;
        let format = match format {
            "CLAP" => Format::Clap,
            "VST3" => Format::Vst3,
            "AU" => Format::Au,
            _ => return true,
        };
        self.marks.format_on(format)
    }

    /// The hosted plugins listed so far whose format is switched on.
    fn hosted(&self) -> impl Iterator<Item = &Hosted> {
        self.hosts.all().filter(|d| self.on(d.format))
    }

    /// The line that says what didn't load, in a menu whose search is `search`: while something is typed, what matches it.
    fn didnt_load(&self, app: &mut SoundApp, ui: &mut Ui, search: &MenuSearch) {
        if search.typing() {
            let found: Vec<_> = self.hosts.failed.iter().filter(|f| search.matches(&f.name)).cloned().collect();
            crate::didnt_load::menu(app, ui, &found);
        } else {
            crate::didnt_load::menu(app, ui, &self.hosts.failed);
        }
    }

    fn hidden(&self, id: &str) -> bool {
        self.marks.is_hidden(id)
    }

    /// Leaves hidden plugins out, unless `searching`, and puts favorites first, keeping the order otherwise.
    fn arrange<T>(&self, items: &mut Vec<T>, id: impl Fn(&T) -> &str, searching: bool) {
        if !searching {
            items.retain(|x| !self.hidden(id(x)));
        }
        items.sort_by_key(|x| !self.favorite(id(x)));
    }

    /// The name a search lists `name` under: with its marks said in words, so they are read out too.
    fn label(&self, id: &str, name: &str) -> String {
        let mut label = name.to_string();
        if self.favorite(id) {
            label = crate::localized_format!("{name}, favorite", name = label);
        }
        if self.hidden(id) {
            label = crate::localized_format!("{name}, hidden", name = label);
        }
        label
    }
}

/// The favorite effects (or instruments) at the top of a menu, built-in and from the hosts' last scans, under a
/// heading; returns the one picked.
fn favorites(ui: &mut Ui, marks: &MenuMarks, instruments: bool) -> Option<String> {
    let wanted = |id: &str, instrument: bool| instrument == instruments && marks.favorite(id) && !marks.hidden(id);
    let mut list: Vec<(String, String)> =
        soundcraft_dsp::plugins().iter().filter(|p| wanted(p.id, p.is_instrument)).map(|p| (p.id.to_string(), p.name.to_string())).collect();
    list.extend(marks.hosted().filter(|d| wanted(&d.id, d.instrument)).map(|d| (d.id.clone(), d.full_name())));
    if list.is_empty() {
        return None;
    }
    list.sort_by_cached_key(|(_, name)| name.to_lowercase());
    ui.caption(egui::RichText::new(crate::localization::text("Favorites")).weak());
    let mut picked = None;
    // At most a third of the screen: a long list scrolls in place, and the menus below it stay in reach.
    let max_h = (ui.ctx().content_rect().height() / 3.0).max(120.0);
    egui::ScrollArea::vertical().id_salt("favorites").max_height(max_h).show(ui, |ui| {
        for (id, name) in &list {
            if ui.action(name).clicked() {
                picked = Some(id.clone());
            }
        }
    });
    ui.rule();
    picked
}

/// `Move to` and `Copy to`: each lists the tracks the Mix window shows, and each track its insert
/// slots, so the moves a drag makes (see `insert_drag`) are there without a pointer.
fn move_or_copy_menus(app: &mut SoundApp, ui: &mut Ui, id: TrackId, slot: usize) {
    let from = crate::InsertDrag { track: id, slot };
    for (label, copy) in [(crate::localization::text("Move to"), false), (crate::localization::text("Copy to"), true)] {
        ui.menu_button(label, |ui| {
            // Built only while the submenu is open.
            let s = app.engine.session();
            let shown = super::find::shown(s, &app.mix_find);
            let tracks: Vec<(TrackId, String, Vec<Option<String>>)> = s
                .tracks
                .iter()
                .filter(|t| super::in_mix(s, t) || shown.contains(&t.id))
                .map(|t| {
                    let names = t
                        .mixer
                        .inserts
                        .iter()
                        .map(|i| i.as_ref().map(|i| plugin_info(&i.plugin).map_or(i.plugin.clone(), |p| p.short_name.to_string())));
                    (t.id, t.name.clone(), names.collect())
                })
                .collect();
            super::scrolled_menu(ui, |ui| {
                for (t, name, slots) in &tracks {
                    let entry = ui.menu_button(name.as_str(), |ui| {
                        for (k, used) in slots.iter().enumerate().filter(|(k, _)| (*t, *k) != (id, slot)) {
                            let letter = char::from(b'A'.saturating_add(k as u8));
                            let text = match used {
                                Some(p) => crate::localized_format!("Insert {letter}: {plugin}", letter = letter, plugin = p),
                                None => crate::localized_format!("Insert {letter}", letter = letter),
                            };
                            if ui.action(text).clicked() {
                                let to = crate::InsertDrag { track: *t, slot: k };
                                // The refusal shows under the slot whose menu this is: the one moved to
                                // may be in a section the Mix window hides.
                                if let Err(e) = super::insert_drag::drop_insert(app, from, to, copy) {
                                    super::drop_notice::refuse(ui, super::insert_drag::notice_at(from), super::drop_notice::reason(&e));
                                }
                                ui.close();
                            }
                        }
                    });
                    super::keep_in_view(&entry.response);
                }
            });
        });
    }
}

/// The instrument picker of an instrument or MIDI track: a search field that takes typing at once, then
/// (until something is typed) its instrument's editor and the built-in, CLAP, VST3 and Audio Units
/// instruments.
pub fn instrument_menu(app: &mut SoundApp, ui: &mut Ui, id: TrackId) {
    let Some(track) = app.engine.session().track(id) else { return };
    if track.inactive {
        return;
    }
    let current = track.instrument.clone();
    let slot = soundcraft_mix::INSTRUMENT_SLOT;
    let mut search = MenuSearch::show(ui, egui::Id::unique(("instrument-search", id.0)), crate::localization::text("Search instruments…"));
    let marks = MenuMarks::for_menu(app, ui, search.id, search.opened);
    if search.typing() {
        if let Some(plugin) = plugin_search(ui, &mut search, true, &marks) {
            pick_instrument(app, id, &plugin);
            ui.close();
        }
        marks.didnt_load(app, ui, &search);
        return;
    }
    if let Some(i) = &current {
        turn_on_row(app, ui, &i.plugin);
    }
    if let Some(info) = current.as_ref().and_then(|i| plugin_info(&i.plugin)) {
        ui.caption(egui::RichText::new(info.name).strong());
        if current.as_ref().is_some_and(|i| !soundcraft_mix::is_third_party(&i.plugin))
            && ui.action(crate::localization::text("Edit Parameters…")).clicked()
        {
            app.show_plugin_window((id, slot), false);
            ui.close();
        }
        if let Some(p) = app.player()
            && p.has_editor(id, slot)
        {
            if p.editor_open(id, slot) {
                if ui.action(crate::localization::text("Close Plugin Editor")).clicked() {
                    p.close_editor(id, slot);
                    ui.close();
                }
                capture_item(app, ui, id, json!("instrument"), slot);
            } else if ui.action(crate::localization::text("Open Plugin Editor")).clicked() {
                if let Err(e) = app.open_own_editor((id, slot)) {
                    app.ui.say(format!("{}: {}", info.name, crate::localization::error_text(&e.to_string())));
                }
                ui.close();
            }
        }
        ui.rule();
    }
    // A set instrument can move even when its plugin's details aren't known on this system.
    if current.is_some() {
        super::instrument_drag::move_or_copy_menus(app, ui, id);
        ui.rule();
    }
    let mut picked = favorites(ui, &marks, true);
    ui.menu_button(crate::localization::text("Built-in"), |ui| {
        for p in soundcraft_dsp::plugins().iter().filter(|p| p.is_instrument && !marks.hidden(p.id)) {
            if ui.action(p.name).clicked() {
                picked = Some(p.id.to_string());
            }
        }
    });
    if let Some(p) = hosted_menus(ui, true, &marks) {
        picked = Some(p);
    }
    marks.didnt_load(app, ui, &search);
    if let Some(plugin) = picked {
        pick_instrument(app, id, &plugin);
        ui.close();
    }
}

/// "Capture Thumbnail" while the plugin's own editor window is open: its picture becomes the plugin's tile in the
/// grids (`ui.plugin_thumbnail`). Left out where windows can't be captured.
fn capture_item(app: &mut SoundApp, ui: &mut Ui, id: TrackId, slot_param: serde_json::Value, slot: usize) {
    if !crate::plugin_thumbnails::CAN_CAPTURE || !app.player.as_ref().is_some_and(|p| p.editor_open(id, slot)) {
        return;
    }
    if ui.action(crate::localization::text("Capture Thumbnail")).clicked() {
        if let Err(e) = app.run("ui.plugin_thumbnail", json!({"track": id.0, "slot": slot_param})) {
            app.ui.say(crate::localization::error_text(&e));
        }
        ui.close();
    }
}

/// Loads the instrument picked in an insert's menu as the track's instrument, as the Instrument
/// section does, and shows that section, where it now lives: in the Edit window, its Instruments column.
fn pick_insert_instrument(app: &mut SoundApp, ui: &Ui, id: TrackId, plugin: &str) {
    ui.close();
    let picked = plugin.to_string();
    app.pick_tried(plugin, Some((id, soundcraft_mix::INSTRUMENT_SLOT)), move |app| {
        pick_insert_instrument_now(app, id, &picked);
    });
}

fn pick_insert_instrument_now(app: &mut SoundApp, id: TrackId, plugin: &str) {
    pick_instrument_now(app, id, plugin);
    let loaded = app.engine.session().track(id).and_then(|t| t.instrument.as_ref()).is_some_and(|i| i.plugin == plugin);
    if loaded && !app.ui.mix_views.iter().any(|v| v == "instruments") {
        app.ui.mix_views.push("instruments".into());
    }
    let in_mix = if app.ui.mix_separate { app.drawing_separate_mix } else { app.ui.window == crate::MainWindow::Mix };
    if loaded
        && !in_mix
        && !crate::edit_window::edit_columns(app.engine.session()).iter().any(|c| c.0 == "instruments")
        && let Err(e) = app.run("view.edit_instruments", json!({}))
    {
        app.ui.status = crate::localization::error_text(&e);
    }
}

/// Inserts the plugin picked in an insert's menu and, as DAWs do, opens it once the audio engine has
/// it (`SoundApp::open_inserted`). With [`SELECTED_TRACKS`] or [`ALL_TRACKS`] held it goes in the
/// same slot on the selected tracks (the clicked one too) or on every track instead, opens no
/// window, and the status line says how many tracks took it and why the others didn't. The plugin the
/// slot already holds is only opened: inserting it again would reset its settings (#2563).
fn pick_insert(app: &mut SoundApp, ui: &Ui, id: TrackId, slot: usize, plugin: &str) {
    // The tracks chosen now, whatever is selected once the plugin has been tried.
    let tracks = match track_reach(ui.input(|i| i.modifiers)) {
        Reach::One => None,
        Reach::All => Some(app.engine.session().tracks.iter().map(|t| t.id).collect()),
        Reach::Selected => {
            let mut selected = app.engine.target_tracks();
            if !selected.contains(&id) {
                selected.insert(0, id);
            }
            Some(selected)
        }
    };
    ui.close();
    let picked = plugin.to_string();
    match tracks {
        None => app.pick_tried(plugin, Some((id, slot)), move |app| insert_picked(app, id, slot, &picked, None)),
        Some(tracks) => app.pick_tried_on(plugin, (id, slot), tracks, move |app, tracks| insert_picked(app, id, slot, &picked, Some(tracks))),
    }
}

/// Carries out [`pick_insert`]: `tracks` when it goes on more than the slot's own.
fn insert_picked(app: &mut SoundApp, id: TrackId, slot: usize, plugin: &str, tracks: Option<Vec<TrackId>>) {
    match tracks {
        None if pick_held(app, id, slot, plugin) => {}
        None => match app.run("mix.insert", json!({"track": id.0, "slot": slot, "plugin": plugin})) {
            Ok(_) => app.defer_open((id, slot), true, false),
            Err(e) => app.ui.status = crate::localization::error_text(&e),
        },
        Some(tracks) => {
            let tracks: Vec<u64> = tracks.iter().map(|t| t.0).collect();
            match app.run("mix.insert", json!({"tracks": tracks, "slot": slot, "plugin": plugin})) {
                Ok(r) => {
                    app.ui.status = insert_summary(&r);
                    app.ui.announcement = app.ui.status.clone();
                    app.ui.announcements += 1;
                }
                Err(e) => app.ui.status = crate::localization::error_text(&e),
            }
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Kept {
    Running,
    Reloading,
    Failed(String),
}

/// Keeps the insert (or, with `INSTRUMENT_SLOT`, the instrument) when the slot already holds `plugin`; a hosted one
/// with no live instance is made again.
pub(crate) fn keep_held(app: &mut SoundApp, id: TrackId, slot: usize, plugin: &str) -> Option<Kept> {
    let track = app.engine.session().track(id)?;
    let instrument = slot == soundcraft_mix::INSTRUMENT_SLOT;
    let held = if instrument { track.instrument.as_ref() } else { track.mixer.inserts.get(slot)?.as_ref() };
    let held = held.filter(|i| i.plugin == plugin)?;
    let dead = soundcraft_mix::is_third_party(plugin) && app.player.as_ref().is_some_and(|p| p.state_generation(id, slot).is_none());
    if !dead {
        return Some(Kept::Running);
    }
    let state = held.state.clone();
    let slot = if instrument { json!("instrument") } else { json!(slot) };
    Some(match app.run("mix.insert_state", json!({"track": id.0, "slot": slot, "state": state})) {
        Ok(_) => Kept::Reloading,
        Err(e) => Kept::Failed(e),
    })
}

pub(crate) fn pick_held(app: &mut SoundApp, id: TrackId, slot: usize, plugin: &str) -> bool {
    match keep_held(app, id, slot, plugin) {
        None => return false,
        Some(Kept::Running | Kept::Reloading) => app.defer_open((id, slot), true, false),
        Some(Kept::Failed(e)) => app.ui.status = crate::localization::error_text(&e),
    }
    true
}

pub(crate) fn pick_instrument(app: &mut SoundApp, id: TrackId, plugin: &str) {
    let picked = plugin.to_string();
    app.pick_tried(plugin, Some((id, soundcraft_mix::INSTRUMENT_SLOT)), move |app| pick_instrument_now(app, id, &picked));
}

fn pick_instrument_now(app: &mut SoundApp, id: TrackId, plugin: &str) {
    let slot = soundcraft_mix::INSTRUMENT_SLOT;
    if let Some(kept) = keep_held(app, id, slot, plugin) {
        let name = plugin_info(plugin).map_or(plugin, |p| p.name);
        let track = app.engine.session().track(id).map(|t| t.name.clone()).unwrap_or_default();
        app.ui.say(crate::plugin_browser::kept_note(&kept, name, &track, slot));
    } else if let Err(e) = app.run("mix.instrument", json!({"track": id.0, "plugin": plugin})) {
        app.ui.status = crate::localization::error_text(&e);
    }
}

/// Whether track `id` plays an instrument (an instrument or MIDI track), so its insert menu lists instruments too.
pub(super) fn hosts_instrument(app: &SoundApp, id: TrackId) -> bool {
    app.engine.session().track(id).is_some_and(|t| matches!(t.kind, TrackKind::Instrument | TrackKind::Midi))
}

/// How to insert on more tracks than the slot's own, as the slot and its picker describe it. A
/// menu that also lists instruments (`instruments`) says those go on its own track only: an
/// instrument is the track's one instrument, and the modifiers don't widen it.
pub(super) fn many_tracks_hint(mac: bool, instruments: bool) -> String {
    let (selected, all) = (SELECTED_TRACKS.label(mac), ALL_TRACKS.label(mac));
    if instruments {
        crate::localized_format!(
            "Hold {selected} while choosing an effect to insert it on the selected tracks, {all} on all tracks. An instrument goes on this track only, as its instrument",
            selected = selected,
            all = all
        )
    } else {
        crate::localized_format!(
            "Hold {selected} while choosing a plugin to insert it on the selected tracks, {all} on all tracks",
            selected = selected,
            all = all
        )
    }
}

/// The same hint for a slot, which a click doesn't honour: only the quick menu it opens with a right-click does.
pub(super) fn quick_menu_many_tracks_hint(mac: bool, instruments: bool) -> String {
    let (selected, all) = (SELECTED_TRACKS.label(mac), ALL_TRACKS.label(mac));
    if instruments {
        crate::localized_format!(
            "In the quick menu, hold {selected} while choosing an effect to insert it on the selected tracks, {all} on all tracks. An instrument goes on this track only, as its instrument",
            selected = selected,
            all = all
        )
    } else {
        crate::localized_format!(
            "In the quick menu, hold {selected} while choosing a plugin to insert it on the selected tracks, {all} on all tracks",
            selected = selected,
            all = all
        )
    }
}

/// The tracks a pick in a menu reaches, by the keys held.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Reach {
    One,
    Selected,
    All,
}

pub(super) fn track_reach(m: egui::Modifiers) -> Reach {
    if SELECTED_TRACKS.held(m) {
        Reach::Selected
    } else if ALL_TRACKS.held(m) {
        Reach::All
    } else {
        Reach::One
    }
}

/// The status line after inserting on many tracks: "Inserted EQ on 5 tracks; 2 skipped: slot in use".
fn insert_summary(r: &serde_json::Value) -> String {
    let list = |k: &str| r[k].as_array().cloned().unwrap_or_default();
    let (inserted, skipped) = (list("inserted").len(), list("skipped"));
    let id = r["plugin"].as_str().unwrap_or_default();
    let plugin = plugin_info(id).map_or(id, |p| p.name);
    let head = if inserted == 1 {
        crate::localized_format!("Inserted {plugin} on 1 track", plugin = plugin)
    } else {
        crate::localized_format!("Inserted {plugin} on {n} tracks", plugin = plugin, n = inserted)
    };
    if skipped.is_empty() {
        return head;
    }
    let mut reasons: Vec<(&str, usize)> = Vec::new();
    for reason in skipped.iter().filter_map(|t| t["reason"].as_str()) {
        match reasons.iter_mut().find(|(r, _)| *r == reason) {
            Some((_, n)) => *n += 1,
            None => reasons.push((reason, 1)),
        }
    }
    let why = if reasons.len() == 1 {
        reasons.iter().map(|(r, _)| crate::localization::text(r).to_string()).collect::<String>()
    } else {
        reasons.iter().map(|(r, n)| format!("{} ({n})", crate::localization::text(r))).collect::<Vec<_>>().join(", ")
    };
    crate::localized_format!("{head}; {n} skipped: {why}", head = head, n = skipped.len(), why = why)
}

/// Runs a menu's pick, shows its error in the status line and closes the menu.
fn run_pick(app: &mut SoundApp, ui: &Ui, cmd: &str, params: serde_json::Value) {
    if let Err(e) = app.run(cmd, params) {
        app.ui.status = crate::localization::error_text(&e);
    }
    ui.close();
}

/// The instruments the in-window bar's Track › Instrument lists (`menubar`), as `(plugin id, label)`: those matching
/// `query` (any case, in the name or the vendor), favorites first, then built-in, then hosted, each by name. Hidden
/// plugins are left out unless `query` is set, when they show marked, as in the Mix window's picker. `id` keys the
/// menu's host lists; `opened` reads the marks and the hosts' lists again, as when that picker opens.
/// Also returns the host formats switched on that have not been scanned yet ("CLAP", "VST3"), whose plugins are
/// missing from the list until they are.
pub(crate) fn instrument_choices(app: &mut SoundApp, ui: &Ui, id: egui::Id, query: &str, opened: bool) -> (Vec<(String, String)>, Vec<&'static str>) {
    let marks = MenuMarks::for_menu(app, ui, id, opened);
    let unscanned = [("CLAP", marks.hosts.clap.is_none()), ("VST3", marks.hosts.vst3.is_none())]
        .into_iter()
        .filter(|(format, missing)| *missing && marks.on(format))
        .map(|(format, _)| format)
        .collect();
    let query = query.trim().to_lowercase();
    let searching = !query.is_empty();
    let hit = |text: &str| text.to_lowercase().contains(&query);
    let mut built_in: Vec<&soundcraft_dsp::PluginInfo> =
        soundcraft_dsp::plugins().iter().copied().filter(|p| p.is_instrument && hit(p.name)).collect();
    built_in.sort_by_cached_key(|p| p.name.to_lowercase());
    marks.arrange(&mut built_in, |p| p.id, searching);
    let mut hosted: Vec<&Hosted> = marks.hosted().filter(|d| d.instrument && (hit(&d.name) || hit(&d.vendor))).collect();
    hosted.sort_by_cached_key(|p| (p.name.to_lowercase(), p.format));
    marks.arrange(&mut hosted, |p| p.id.as_str(), searching);
    let built_in = built_in.into_iter().map(|p| (p.id.to_string(), marks.label(p.id, p.name)));
    let hosted = hosted.into_iter().map(|p| (p.id.clone(), marks.label(&p.id, &p.full_name())));
    let (favorite, rest): (Vec<_>, Vec<_>) = built_in.chain(hosted).partition(|(id, _)| marks.favorite(id));
    (favorite.into_iter().chain(rest).collect(), unscanned)
}

/// One kind of plugin matching the search, arranged as the picker arranges it: hidden plugins
/// stay findable and marked, favorites lead, and each kind's built-ins and hosted plugins keep the
/// order the single-kind picker uses.
#[derive(Default)]
struct SearchSide<'a> {
    built_in: Vec<&'static soundcraft_dsp::PluginInfo>,
    hosted: Vec<&'a Hosted>,
    order: Vec<(bool, usize)>,
    favorites: usize,
}

impl<'a> SearchSide<'a> {
    fn matches(search: &MenuSearch, instruments: bool, marks: &'a MenuMarks) -> Self {
        let mut built_in: Vec<&soundcraft_dsp::PluginInfo> =
            soundcraft_dsp::plugins().iter().copied().filter(|p| p.is_instrument == instruments && search.matches(p.name)).collect();
        built_in.sort_by_cached_key(|p| p.name.to_lowercase());
        marks.arrange(&mut built_in, |p| p.id, true);
        // Matched on the menu's own lists, borrowed: nothing is copied but the matches' references.
        let mut hosted: Vec<&Hosted> =
            marks.hosted().filter(|d| d.instrument == instruments && (search.matches(&d.name) || search.matches(&d.vendor))).collect();
        hosted.sort_by_cached_key(|p| (p.name.to_lowercase(), p.format));
        marks.arrange(&mut hosted, |p| p.id.as_str(), true);
        // A favorite of either source leads this kind's list.
        let (fav_built_in, fav_hosted) =
            (built_in.iter().take_while(|p| marks.favorite(p.id)).count(), hosted.iter().take_while(|p| marks.favorite(&p.id)).count());
        let order: Vec<(bool, usize)> = (0..fav_built_in)
            .map(|i| (true, i))
            .chain((0..fav_hosted).map(|i| (false, i)))
            .chain((fav_built_in..built_in.len()).map(|i| (true, i)))
            .chain((fav_hosted..hosted.len()).map(|i| (false, i)))
            .collect();
        Self { built_in, hosted, order, favorites: fav_built_in + fav_hosted }
    }

    fn id(&self, own: bool, index: usize) -> &str {
        if own { self.built_in[index].id } else { self.hosted[index].id.as_str() }
    }
}

/// A row in a combined search: which kind's list it came from, whether it is a built-in plugin,
/// and its index in that source.
#[derive(Clone, Copy)]
struct SearchRowRef {
    instruments: bool,
    own: bool,
    index: usize,
}

/// The plugins whose name or vendor holds the search text: the built-in ones, then Audio Units
/// (listing them creates no instances) and whichever of CLAP and VST3 have been scanned, with a
/// button to scan each of the others. Returns the id picked.
fn plugin_search(ui: &mut Ui, search: &mut MenuSearch, instruments: bool, marks: &MenuMarks) -> Option<String> {
    let (instruments, effects) = if instruments { (true, false) } else { (false, true) };
    plugin_search_kinds(ui, search, instruments, effects, marks).map(|(plugin, _)| plugin)
}

/// The matching instruments and effects as one list. Favorites lead the whole list; otherwise the
/// instruments come before the effects, as the insert picker's combined list did. One list shares
/// one highlight and one Enter pick, so navigation cannot be reset by an empty kind and one Enter
/// picks exactly one row; the row's kind decides which command the pick dispatches (#372). Returns
/// the id picked and whether it is an instrument.
fn plugin_search_kinds(
    ui: &mut Ui,
    search: &mut MenuSearch,
    include_instruments: bool,
    include_effects: bool,
    marks: &MenuMarks,
) -> Option<(String, bool)> {
    let instrument_side = if include_instruments { SearchSide::matches(search, true, marks) } else { SearchSide::default() };
    let effect_side = if include_effects { SearchSide::matches(search, false, marks) } else { SearchSide::default() };
    let sides = [(true, &instrument_side), (false, &effect_side)];
    // Every favorite first, then the remaining instruments and effects. For one kind this is the
    // single-kind order unchanged; with no favorites the instruments lead the effects.
    let mut order: Vec<SearchRowRef> = Vec::new();
    for favorites in [true, false] {
        for (instruments, side) in sides {
            let range = if favorites { &side.order[..side.favorites] } else { &side.order[side.favorites..] };
            order.extend(range.iter().map(|&(own, index)| SearchRowRef { instruments, own, index }));
        }
    }
    let side = |instruments| if instruments { &instrument_side } else { &effect_side };
    let id_at = |row: SearchRowRef| side(row.instruments).id(row.own, row.index);
    let n = order.len();
    let ids: Vec<&str> = order.iter().map(|&row| id_at(row)).collect();
    // The highlight stays on its plugin when a mark or a scan reorders the matches.
    search.follow(ui, &ids);
    // A list that offers both kinds says which rows are instruments: those replace the track's one
    // instrument instead of filling the slot.
    let mark = |name: &str, instrument: bool| {
        if instrument && include_effects { format!("{name} — {}", crate::localization::text("Instrument")) } else { name.to_string() }
    };
    let picked = search.rows(ui, n, 320.0, |ui, i, highlighted| {
        let row = order[i];
        let side = side(row.instruments);
        if row.own {
            let p = side.built_in[row.index];
            menu_row(ui, highlighted, &marks.label(p.id, &mark(p.name, row.instruments)))
        } else {
            let p = side.hosted[row.index];
            menu_row(ui, highlighted, &marks.label(&p.id, &p.full_name_as(&mark(&p.name, row.instruments))))
        }
    });
    if n == 0 {
        ui.caption(egui::RichText::new(crate::localization::text("No matches")).weak());
    }
    // A scan started here shows its plugins from the next frame: the menu's host lists notice it.
    // Only for a format switched on: one switched off isn't scanned.
    let clap = marks.hosts.clap.is_none() && marks.on("CLAP");
    let vst3 = marks.hosts.vst3.is_none() && marks.on("VST3");
    if clap || vst3 {
        ui.rule();
        // The note is on screen before the click. The click still closes this menu; reopening it
        // shows the progress or the list. The scan itself runs in the background, or, without
        // helper processes, on this thread after the note has been shown.
        if (clap && soundcraft_clap_host::scans_in_process()) || (vst3 && soundcraft_vst3_host::scans_in_process()) {
            ui.caption(in_process_scan_note());
        }
        ui.horizontal(|ui| {
            scan_button(
                ui,
                clap,
                crate::localization::text("Scan CLAP"),
                soundcraft_clap_host::scan_running(),
                soundcraft_clap_host::scan_progress(),
                || {
                    soundcraft_clap_host::scan_in_background();
                },
            );
            scan_button(
                ui,
                vst3,
                crate::localization::text("Scan VST3"),
                soundcraft_vst3_host::scan_running(),
                soundcraft_vst3_host::scan_progress(),
                || {
                    soundcraft_vst3_host::scan_in_background();
                },
            );
        });
    }
    search.remember(ui, &ids);
    picked.map(|i| {
        let row = order[i];
        (id_at(row).to_string(), row.instruments)
    })
}

/// A picker menu's search field. It has the keyboard as soon as the menu opens and starts empty
/// each time; Up/Down move the highlight through the matches and Enter picks it.
pub(super) struct MenuSearch {
    id: egui::Id,
    /// The menu opened this frame.
    pub(super) opened: bool,
    query: String,
    highlight: usize,
    keys: [bool; 3],
}

impl MenuSearch {
    pub(super) fn show(ui: &mut Ui, id: egui::Id, hint: &str) -> Self {
        let pass = ui.ctx().cumulative_pass_nr();
        // Kept only while the menu stays open: one not shown last pass has just opened.
        let kept = ui.data(|d| d.get_temp::<(String, usize, u64)>(id)).filter(|s| s.2 + 1 >= pass);
        let opened = kept.is_none();
        let (mut text, mut highlight, _) = kept.unwrap_or_default();
        let field = ui.add(egui::TextEdit::singleline(&mut text).id(id.with("field")).hint_text(hint).return_key(None));
        if opened {
            field.request_focus();
        }
        if field.changed() || opened {
            highlight = 0;
            ui.data_mut(|d| d.remove::<String>(id.with("key")));
        }
        // egui's focus, as typing uses: `has_focus` also wants the window focused, which scripted input lacks.
        let focused = ui.memory(|m| m.has_focus(field.id));
        let keys = [egui::Key::ArrowUp, egui::Key::ArrowDown, egui::Key::Enter].map(|k| focused && ui.input(|i| i.key_pressed(k)));
        ui.data_mut(|d| d.insert_temp(id, (text.clone(), highlight, pass)));
        Self { id, opened, query: text.trim().to_lowercase(), highlight, keys }
    }

    /// Moves the highlight to the item it was on last frame (`keys`: the matches' ids in list
    /// order), so it stays on that item when the list reorders, or to the first match when that
    /// item has gone. Call [`Self::remember`] after the rows are drawn.
    pub(super) fn follow(&mut self, ui: &Ui, keys: &[&str]) {
        if let Some(kept) = ui.data(|d| d.get_temp::<String>(self.id.with("key"))) {
            self.highlight = keys.iter().position(|k| *k == kept).unwrap_or(0);
        }
    }

    /// Notes which item the highlight is on, for [`Self::follow`] next frame.
    pub(super) fn remember(&self, ui: &Ui, keys: &[&str]) {
        let at = ui.data(|d| d.get_temp::<(String, usize, u64)>(self.id)).map_or(0, |s| s.1);
        if let Some(key) = keys.get(at) {
            ui.data_mut(|d| d.insert_temp(self.id.with("key"), key.to_string()));
        }
    }

    /// The search field's widget id, for its accessibility node.
    pub(super) fn field_id(&self) -> egui::Id {
        self.id.with("field")
    }

    pub(super) fn typing(&self) -> bool {
        !self.query.is_empty()
    }

    pub(super) fn matches(&self, text: &str) -> bool {
        text.to_lowercase().contains(&self.query)
    }

    /// `n` matches in a scrolling list, each drawn by `row` (told whether it is highlighted);
    /// returns the one clicked, or the highlighted one on Enter.
    pub(super) fn rows(&self, ui: &mut Ui, n: usize, max_height: f32, row: impl FnMut(&mut Ui, usize, bool) -> bool) -> Option<usize> {
        let row_h = ui.spacing().interact_size.y;
        egui::ScrollArea::vertical()
            .id_salt(self.id.with("rows"))
            .max_height(max_height)
            .show_rows(ui, row_h, n, |ui, range| self.list_rows(ui, range, n, row))
            .inner
    }

    /// The rows of `range` out of `n` matches, drawn into a list that scrolls and virtualises
    /// itself (a shared dropdown menu's list); `rows` is the same list in a scroll area of its own.
    pub(super) fn list_rows(
        &self,
        ui: &mut Ui,
        range: std::ops::Range<usize>,
        n: usize,
        mut row: impl FnMut(&mut Ui, usize, bool) -> bool,
    ) -> Option<usize> {
        let [up, down, enter] = self.keys;
        let typing = self.typing();
        let highlight = match (up, down) {
            (_, true) => self.highlight + 1,
            (true, _) => self.highlight.saturating_sub(1),
            _ => self.highlight,
        }
        .min(n.saturating_sub(1));
        ui.data_mut(|d| d.get_temp_mut_or_default::<(String, usize, u64)>(self.id).1 = highlight);
        let mut picked = (typing && enter && n > 0).then_some(highlight);
        let row_h = ui.spacing().interact_size.y;
        let step = row_h + ui.spacing().item_spacing.y;
        if typing && (up || down) {
            let top = ui.max_rect().top() + (highlight as f32 - range.start as f32) * step;
            ui.scroll_to_rect(Rect::from_min_size(pos2(ui.max_rect().left(), top), vec2(1.0, row_h)), None);
        }
        for i in range {
            if row(ui, i, typing && i == highlight) {
                picked = Some(i);
            }
        }
        picked
    }
}

pub(super) fn menu_row(ui: &mut Ui, selected: bool, text: &str) -> bool {
    styled_menu_row(ui, selected, egui::RichText::new(text)).clicked()
}

/// [`menu_row`] for a text with a style of its own.
pub(super) fn styled_menu_row(ui: &mut Ui, selected: bool, text: egui::RichText) -> egui::Response {
    let text = if selected { text.color(Color32::WHITE) } else { text };
    ui.add(crate::controls::Action::choice(selected, text).min_size(vec2(0.0, ui.spacing().interact_size.y)))
}

/// The CLAP, VST3 and (on macOS) Audio Units submenus, of effects or of instruments, from the menu's own lists;
/// returns the id picked. A format not scanned yet is scanned the first time its submenu opens, and the menu takes
/// the result from its host on the next frame.
fn hosted_menus(ui: &mut Ui, instruments: bool, marks: &MenuMarks) -> Option<String> {
    let mut picked = None;
    // Close when the click is outside, not when it is the Scan row: the default closes on any
    // click inside, so the list that follows never gets a frame. A plugin pick still closes the
    // menu that opened this one (`ui.close` after `hosted_menus` returns). Vendor submenus
    // inherit the same close behavior.
    let stay = egui::menu::MenuConfig::new().close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
    // `blocks`: a scan of this format would run in this process. `offer` names the row that starts it.
    let mut submenu = |ui: &mut Ui, title: &str, list: Option<&Vec<Hosted>>, blocks: bool, offer: &str, scan: fn() -> (usize, usize), none: &str| {
        egui::menu::SubMenuButton::new(title).config(stay.clone()).ui(ui, |ui| {
            // Not scanned yet: the scan starts in the background (in helper processes) and the submenu says how far
            // it got; the menu takes the list from its host once it is done. Without helper processes the scan
            // would freeze the window, so it waits for a click on the row that offers it.
            let Some(list) = list else {
                if !scan_now(ui, blocks, offer) {
                    return;
                }
                let (done, total) = scan();
                scanning_label(ui, done, total);
                return;
            };
            let shown: Vec<&Hosted> = list.iter().filter(|d| d.instrument == instruments && !marks.hidden(&d.id)).collect();
            if let Some(p) = vendor_menus(ui, shown, none) {
                picked = Some(p);
            }
        });
    };
    // A format switched off has no submenu (and isn't scanned); switched on again, its plugins and marks are back.
    if marks.on("CLAP") {
        submenu(
            ui,
            crate::localization::text("CLAP"),
            marks.hosts.clap.as_ref(),
            soundcraft_clap_host::scans_in_process() && !soundcraft_clap_host::is_scanned(),
            "Scan CLAP",
            || match soundcraft_clap_host::scan_in_background() {
                soundcraft_clap_host::ScanState::Ready(_) => (0, 0),
                soundcraft_clap_host::ScanState::Scanning { done, total } => (done, total),
            },
            "No CLAP plugins found",
        );
    }
    if marks.on("VST3") {
        submenu(
            ui,
            crate::localization::text("VST3"),
            marks.hosts.vst3.as_ref(),
            soundcraft_vst3_host::scans_in_process() && !soundcraft_vst3_host::is_scanned(),
            "Scan VST3",
            || match soundcraft_vst3_host::scan_in_background() {
                soundcraft_vst3_host::ScanState::Ready(_) => (0, 0),
                soundcraft_vst3_host::ScanState::Scanning { done, total } => (done, total),
            },
            "No VST3 plugins found",
        );
    }
    if cfg!(target_os = "macos") && marks.on("AU") {
        submenu(ui, crate::localization::text("Audio Units"), Some(&marks.hosts.au), false, "", || (0, 0), "No Audio Units found");
    }
    picked
}

/// A submenu's placeholder while that format's scan runs in the background; repaints until it ends.
fn scanning_label(ui: &mut Ui, done: usize, total: usize) {
    ui.caption(scanning_text(done, total));
    ui.ctx().request_repaint_after(SCAN_REFRESH);
}

/// Said where a scan would load plugins in this process (no helper processes), before it starts.
/// The words are a literal passed to `localization::text`, so the string scanner sees them.
pub(crate) fn in_process_scan_note() -> &'static str {
    crate::localization::text("Without helper processes, a scan freezes the window until every plugin has loaded")
}

/// Whether a format's submenu goes on to scan and list. A scan in this process freezes the window
/// until it ends, so the submenu does not start one by being opened: it says so and offers the
/// scan, and goes on only when that is clicked (the scan then runs, and the list follows).
fn scan_now(ui: &mut Ui, blocks: bool, scan: &str) -> bool {
    if !blocks {
        return true;
    }
    ui.caption(in_process_scan_note());
    menu_row(ui, false, crate::localization::text(scan))
}

/// The search list's control for one format that has not been scanned: its progress while a scan
/// runs, otherwise the button that starts one in the background rather than the blocking scan.
fn scan_button(ui: &mut Ui, missing: bool, label: &str, running: bool, progress: Option<(usize, usize)>, start: impl FnOnce()) {
    if !missing {
        return;
    }
    if running {
        let (done, total) = progress.unwrap_or((0, 0));
        ui.caption(scanning_text(done, total));
        ui.ctx().request_repaint_after(SCAN_REFRESH);
        return;
    }
    if ui.compact_action(label).clicked() {
        start();
    }
}

/// How often a scan's progress is redrawn while it runs.
pub(crate) const SCAN_REFRESH: std::time::Duration = std::time::Duration::from_millis(250);

/// A running scan's progress, as the plugin menus show it.
pub(crate) fn scanning_text(done: usize, total: usize) -> String {
    let text = crate::localization::text("Scanning plugins…");
    if total == 0 { text.to_string() } else { format!("{text} {done} / {total}") }
}

/// One submenu per vendor (as Pro Tools lists plug-ins by manufacturer), each list scrolling
/// within the screen so that every plugin stays reachable however many are installed.
fn vendor_menus(ui: &mut Ui, mut list: Vec<&Hosted>, none: &str) -> Option<String> {
    if list.is_empty() {
        ui.caption(crate::localization::text(none));
        return None;
    }
    list.sort_by_cached_key(|p| (p.vendor.to_lowercase(), p.name.to_lowercase()));
    let mut vendors: Vec<&str> = list.iter().map(|p| p.vendor.as_str()).collect();
    vendors.dedup();
    let max_h = (ui.ctx().content_rect().height() - 80.0).max(160.0);
    let mut picked = None;
    egui::ScrollArea::vertical().id_salt("vendors").max_height(max_h).show(ui, |ui| {
        for v in vendors {
            ui.menu_button(if v.is_empty() { crate::localization::text("Unknown vendor") } else { v }, |ui| {
                egui::ScrollArea::vertical().id_salt("plugins").max_height(max_h).show(ui, |ui| {
                    for p in list.iter().filter(|p| p.vendor == v) {
                        if ui.action(&p.name).clicked() {
                            picked = Some(p.id.clone());
                        }
                    }
                });
            });
        }
    });
    picked
}

/// A built-in plugin's description, else a hosted CLAP (`clap:<id>`), VST3 (`vst3:<class id>`) or
/// Audio Unit (`au:<type>:<subtype>:<manufacturer>`) plugin's.
pub fn plugin_info(id: &str) -> Option<&'static soundcraft_dsp::PluginInfo> {
    let _no_wait = soundcraft_mix::TryWaiting::set(false);
    soundcraft_dsp::plugin_info(id)
        .or_else(|| soundcraft_clap_host::plugin_info(id))
        .or_else(|| soundcraft_vst3_host::plugin_info(id))
        .or_else(|| soundcraft_au_host::plugin_info(id))
}

/// The name of a hosted plugin that is kept switched off because an earlier run ended inside it;
/// [`plugin_info`] doesn't know it then.
pub(crate) fn held_name(id: &str) -> Option<String> {
    soundcraft_clap_host::held_name(id).or_else(|| soundcraft_vst3_host::held_name(id)).or_else(|| soundcraft_au_host::held_name(id))
}

/// Why the plugin `name` ([`held_name`]) doesn't play, and what brings it back.
pub(crate) fn held_text(name: &str) -> String {
    if soundcraft_dsp::plugin_activity::all_held() {
        crate::localized_format!(
            "{name} is switched off because SoundCraft closed unexpectedly during playback. To turn on only this one, right-click it and choose Turn On This Plugin.",
            name = name
        )
    } else {
        crate::localized_format!(
            "{name} is switched off because SoundCraft closed unexpectedly while using it. Restart SoundCraft to load it again, or right-click it and choose Turn On This Plugin.",
            name = name
        )
    }
}

/// The menu row that loads the switched-off plugin `id` again, alone. Nothing when it isn't switched off.
fn turn_on_row(app: &mut SoundApp, ui: &mut Ui, id: &str) {
    let hosts = [
        (soundcraft_clap_host::FORMAT, soundcraft_clap_host::held_name(id)),
        (soundcraft_vst3_host::FORMAT, soundcraft_vst3_host::held_name(id)),
        (soundcraft_au_host::FORMAT, soundcraft_au_host::held_name(id)),
    ];
    let Some((format, name)) = hosts.into_iter().find_map(|(format, name)| Some((format, name?))) else { return };
    if ui.action(crate::localization::text("Turn On This Plugin")).clicked() {
        run_pick(app, ui, "plugins.load_again", json!({"plugin": name, "format": format}));
    }
}

/// Why [`plugin_info`] has nothing for an installed plugin that was tried and failed.
pub fn plugin_failure(id: &str) -> Option<String> {
    soundcraft_clap_host::failure_reason(id).or_else(|| soundcraft_vst3_host::failure_reason(id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_track_keys_reach_selected_and_all_and_nothing_else_widens() {
        use egui::Modifiers;
        assert_eq!(track_reach(Modifiers::ALT | Modifiers::SHIFT), Reach::Selected);
        assert_eq!(track_reach(Modifiers::ALT), Reach::All);
        for m in [Modifiers::NONE, Modifiers::SHIFT, Modifiers::COMMAND, Modifiers::COMMAND | Modifiers::ALT] {
            assert_eq!(track_reach(m), Reach::One, "{m:?}");
        }
    }

    #[test]
    fn insert_summary_counts_tracks_and_groups_skip_reasons() {
        let r = json!({"plugin": "no.such", "inserted": [{}, {}, {}], "skipped": [{"reason": "slot in use"}, {"reason": "slot in use"}]});
        let s = insert_summary(&r);
        assert!(s.contains('3') && s.contains("2 skipped") && s.contains("slot in use"), "{s}");
        assert!(!s.contains("(2)"), "one reason needs no count: {s}");
        let r = json!({"plugin": "no.such", "inserted": [], "skipped": [{"reason": "slot in use"}, {"reason": "no inserts on this kind of track"}]});
        let s = insert_summary(&r);
        assert!(s.contains("slot in use (1)") && s.contains("no inserts on this kind of track (1)"), "{s}");
        assert!(!insert_summary(&json!({"plugin": "no.such", "inserted": [{}], "skipped": []})).contains("skipped"));
    }

    #[test]
    fn a_held_plugin_picked_again_is_reloaded_only_when_it_has_no_instance() {
        let mut engine = soundcraft_engine::Engine::default();
        engine.execute("track.new", &json!({"name": "Voice"})).unwrap();
        let track = engine.session().tracks[0].id;
        for slot in [0, 1, 2] {
            engine.execute("mix.insert", &json!({"track": track.0, "slot": slot, "plugin": "gain", "params": {"gain": -14.0}})).unwrap();
        }
        let missing = "au:no.such.plugin";
        for (slot, state) in [(1, "c3RhdGU="), (2, "not base64!")] {
            let ins = engine.session_mut().tracks[0].mixer.inserts[slot].as_mut().unwrap();
            (ins.plugin, ins.state) = (missing.into(), Some(state.into()));
        }
        let player = soundcraft_playback::Player::with_generations(engine.session_arc(), engine.state_generations(), &Default::default());
        let mut app = crate::SoundApp::new(engine, Some(player), crate::Services::default());
        let before = app.engine.session().tracks[0].mixer.inserts.clone();
        let generation = |app: &crate::SoundApp, slot| app.engine.state_generation(track, slot);

        let was = [0, 1].map(|slot| generation(&app, slot));
        assert!(pick_held(&mut app, track, 0, "gain"));
        assert_eq!(generation(&app, 0), was[0], "a running plugin is left alone");
        assert!(app.pending_open.take().is_some(), "and opens, editor included");
        assert!(pick_held(&mut app, track, 1, missing));
        assert_ne!(generation(&app, 1), was[1], "one with no instance is made again");
        assert!(app.pending_open.is_some(), "and opens once the player has it");
        assert!(matches!(keep_held(&mut app, track, 2, missing), Some(Kept::Failed(_))), "a state that can't be read is said");
        assert!(!pick_held(&mut app, track, 0, "compressor"), "another plugin replaces it");
        assert_eq!(app.engine.session().tracks[0].mixer.inserts, before, "every insert keeps its settings and state");
    }

    #[test]
    fn a_held_instrument_picked_again_is_reloaded_when_it_has_no_instance() {
        let mut engine = soundcraft_engine::Engine::default();
        engine.execute("track.new", &json!({"name": "Keys", "kind": "instrument"})).unwrap();
        let track = engine.session().tracks[0].id;
        engine.execute("mix.instrument", &json!({"track": track.0, "plugin": "sampler"})).unwrap();
        let missing = "au:no.such.plugin";
        let ins = engine.session_mut().tracks[0].instrument.as_mut().unwrap();
        (ins.plugin, ins.state) = (missing.into(), Some("c3RhdGU=".into()));
        let player = soundcraft_playback::Player::with_generations(engine.session_arc(), engine.state_generations(), &Default::default());
        let mut app = crate::SoundApp::new(engine, Some(player), crate::Services::default());
        let slot = soundcraft_mix::INSTRUMENT_SLOT;
        let (before, was) = (app.engine.session().tracks[0].instrument.clone(), app.engine.state_generation(track, slot));
        pick_instrument(&mut app, track, missing);
        assert_ne!(app.engine.state_generation(track, slot), was, "made again: {}", app.ui.status);
        assert_eq!(app.engine.session().tracks[0].instrument, before, "with its settings and state");
        assert!(app.ui.status.contains("loading it again"), "{}", app.ui.status);
    }
}
