use super::modifiers::{ALL_TRACKS, SELECTED_TRACKS};
use super::{Color32, Rect, SoundApp, TrackId, Ui, json, pos2, vec2};

/// An insert's menu: a search field that takes typing at once, then (until something is typed)
/// Bypass, removal, moving and copying, and the plugins by category and format.
pub fn plugin_menu(app: &mut SoundApp, ui: &mut Ui, id: TrackId, slot: usize, occupied: bool) {
    plugin_menu_with_search(app, ui, id, slot, occupied, "plugin-search");
}

/// [`plugin_menu`] with a search of its own, named `search_key`: two menus of one slot that can
/// open straight after each other (its dot's list and its right-click menu) each start empty.
pub(super) fn plugin_menu_with_search(app: &mut SoundApp, ui: &mut Ui, id: TrackId, slot: usize, occupied: bool, search_key: &'static str) {
    // On an instrument track the inserts also list instruments, whose picks go to the track's
    // instrument slot — the menu is where a Pro Tools user looks for the VI (#372).
    let instrument_track = app.engine.session().track(id).is_some_and(|t| t.kind == soundcraft_model::TrackKind::Instrument);
    let search = MenuSearch::show(ui, egui::Id::unique((search_key, id.0, slot)), crate::localization::text("Search plugins…"));
    // The picker says how to reach more tracks, as its slot does: focus starts in this field.
    let mac = ui.ctx().os().is_mac();
    let _ = ui.ctx().accesskit_node_builder(search.field_id(), |node| node.set_description(many_tracks_hint(mac)));
    if search.typing() {
        if let Some((plugin, instrument)) = plugin_search(ui, &search, instrument_track, true) {
            if instrument {
                run_pick(app, ui, "mix.instrument", json!({"track": id.0, "plugin": plugin}));
            } else {
                pick_insert(app, ui, id, slot, &plugin);
            }
        }
        return;
    }
    // The full browser, aimed at this slot: what is picked there goes here.
    if ui.button(crate::localization::text("Plugin Browser…")).clicked() {
        app.plugin_browser.open_for(crate::plugin_browser::Target::Insert(id, slot));
        app.ui.show_plugin_browser = true;
        ui.close();
    }
    if occupied {
        if ui.button(crate::localization::text("Bypass")).clicked() {
            run_pick(app, ui, "mix.insert_bypass", json!({"track": id.0, "slot": slot}));
        }
        if ui.button(crate::localization::text("no insert")).clicked() {
            run_pick(app, ui, "mix.insert_remove", json!({"track": id.0, "slot": slot}));
        }
        move_or_copy_menus(app, ui, id, slot);
        ui.separator();
    }
    if instrument_track {
        ui.menu_button(crate::localization::text("Instruments"), |ui| {
            let mut picked = None;
            for p in soundcraft_dsp::plugins().iter().filter(|p| p.is_instrument) {
                if ui.button(p.name).clicked() {
                    picked = Some(p.id.to_string());
                }
            }
            if let Some(p) = hosted_menus(ui, true) {
                picked = Some(p);
            }
            if let Some(plugin) = picked {
                run_pick(app, ui, "mix.instrument", json!({"track": id.0, "plugin": plugin}));
            }
        });
    }
    let mut cats: Vec<soundcraft_dsp::Category> = Vec::new();
    for p in soundcraft_dsp::plugins() {
        if !p.is_instrument && !cats.contains(&p.category) {
            cats.push(p.category);
        }
    }
    for c in cats {
        ui.menu_button(format!("{c:?}"), |ui| {
            for p in soundcraft_dsp::plugins().iter().filter(|p| p.category == c && !p.is_instrument) {
                if ui.button(p.name).clicked() {
                    pick_insert(app, ui, id, slot, p.id);
                }
            }
        });
    }
    if let Some(plugin) = hosted_menus(ui, false) {
        pick_insert(app, ui, id, slot, &plugin);
    }
}

/// `Move to` and `Copy to`: each lists the tracks the Mix window shows, and each track its insert
/// slots, so the moves a drag makes (see `insert_drag`) are there without a pointer.
fn move_or_copy_menus(app: &mut SoundApp, ui: &mut Ui, id: TrackId, slot: usize) {
    let from = crate::InsertDrag { track: id, slot };
    for (label, copy) in [(crate::localization::text("Move to"), false), (crate::localization::text("Copy to"), true)] {
        ui.menu_button(label, |ui| {
            // Built only while the submenu is open.
            let s = app.engine.session();
            let tracks: Vec<(TrackId, String, Vec<Option<String>>)> = s
                .tracks
                .iter()
                .filter(|t| super::in_mix(s, t))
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
                            if ui.button(text).clicked() {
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

/// The instrument picker of an instrument track: a search field that takes typing at once, then
/// (until something is typed) its instrument's editor and the built-in, CLAP, VST3 and Audio Units
/// instruments.
pub fn instrument_menu(app: &mut SoundApp, ui: &mut Ui, id: TrackId) {
    let slot = soundcraft_mix::INSTRUMENT_SLOT;
    let search = MenuSearch::show(ui, egui::Id::unique(("instrument-search", id.0)), crate::localization::text("Search instruments…"));
    if search.typing() {
        if let Some((plugin, _)) = plugin_search(ui, &search, true, false) {
            run_pick(app, ui, "mix.instrument", json!({"track": id.0, "plugin": plugin}));
        }
        return;
    }
    let current = app.engine.session().track(id).and_then(|t| t.instrument.clone());
    if let Some(info) = current.as_ref().and_then(|i| plugin_info(&i.plugin)) {
        ui.label(egui::RichText::new(info.name).strong());
        if current.as_ref().is_some_and(|i| !soundcraft_mix::is_third_party(&i.plugin))
            && ui.button(crate::localization::text("Edit Parameters…")).clicked()
        {
            app.show_plugin_window((id, slot), false);
            ui.close();
        }
        if let Some(p) = &app.player
            && p.has_editor(id, slot)
        {
            if p.editor_open(id, slot) {
                if ui.button(crate::localization::text("Close Plugin Editor")).clicked() {
                    p.close_editor(id, slot);
                    ui.close();
                }
            } else if ui.button(crate::localization::text("Open Plugin Editor")).clicked() {
                if let Err(e) = p.open_editor(id, slot) {
                    app.ui.status = format!("{}: {}", info.name, crate::localization::error_text(&e.to_string()));
                }
                ui.close();
            }
        }
        ui.separator();
    }
    let mut picked = None;
    ui.menu_button(crate::localization::text("Built-in"), |ui| {
        for p in soundcraft_dsp::plugins().iter().filter(|p| p.is_instrument) {
            if ui.button(p.name).clicked() {
                picked = Some(p.id.to_string());
            }
        }
    });
    if let Some(p) = hosted_menus(ui, true) {
        picked = Some(p);
    }
    if let Some(plugin) = picked {
        run_pick(app, ui, "mix.instrument", json!({"track": id.0, "plugin": plugin}));
    }
}

/// Inserts the plugin picked in an insert's menu and, as DAWs do, opens it once the audio engine has
/// it (`SoundApp::open_inserted`). With [`SELECTED_TRACKS`] or [`ALL_TRACKS`] held it goes in the
/// same slot on the selected tracks (the clicked one too) or on every track instead, opens no
/// window, and the status line says how many tracks took it and why the others didn't.
fn pick_insert(app: &mut SoundApp, ui: &Ui, id: TrackId, slot: usize, plugin: &str) {
    let tracks = match insert_reach(ui.input(|i| i.modifiers)) {
        Reach::One => None,
        Reach::All => Some(json!("all")),
        Reach::Selected => {
            let selected = app.engine.target_tracks();
            Some(if selected.contains(&id) { json!("selected") } else { json!(std::iter::once(id).chain(selected).map(|t| t.0).collect::<Vec<_>>()) })
        }
    };
    match tracks {
        None => match app.run("mix.insert", json!({"track": id.0, "slot": slot, "plugin": plugin})) {
            Ok(_) => app.defer_open((id, slot), true, false),
            Err(e) => app.ui.status = e,
        },
        Some(tracks) => match app.run("mix.insert", json!({"tracks": tracks, "slot": slot, "plugin": plugin})) {
            Ok(r) => {
                app.ui.status = insert_summary(&r);
                app.ui.announcement = app.ui.status.clone();
                app.ui.announcements += 1;
            }
            Err(e) => app.ui.status = e,
        },
    }
    ui.close();
}

/// How to insert on more tracks than the slot's own, as the slot and its picker describe it.
pub(super) fn many_tracks_hint(mac: bool) -> String {
    crate::localized_format!(
        "Hold {selected} while choosing a plugin to insert it on the selected tracks, {all} on all tracks",
        selected = SELECTED_TRACKS.label(mac),
        all = ALL_TRACKS.label(mac)
    )
}

/// The same hint for a slot, which a click doesn't honour: only the quick menu it opens with a right-click does.
pub(super) fn quick_menu_many_tracks_hint(mac: bool) -> String {
    crate::localized_format!(
        "In the quick menu, hold {selected} while choosing a plugin to insert it on the selected tracks, {all} on all tracks",
        selected = SELECTED_TRACKS.label(mac),
        all = ALL_TRACKS.label(mac)
    )
}

/// The tracks a plugin picked from an insert's menu goes on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Reach {
    One,
    Selected,
    All,
}

fn insert_reach(m: egui::Modifiers) -> Reach {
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
        app.ui.status = e;
    }
    ui.close();
}

/// The plugins whose name or vendor holds the search text, as one list: the instruments first (when
/// the picker takes them), then the effects. One list shares one highlight and one Enter pick, so
/// navigation cannot be reset by an empty kind and one Enter picks exactly one row; the row's kind
/// then decides which command the pick dispatches (#372). Returns the id picked and its kind.
fn plugin_search(ui: &mut Ui, search: &MenuSearch, instruments: bool, effects: bool) -> Option<(String, bool)> {
    let mut rows = Vec::new();
    let mut unscanned = (false, false);
    if instruments {
        search_rows(search, true, &mut rows, &mut unscanned);
    }
    if effects {
        search_rows(search, false, &mut rows, &mut unscanned);
    }
    let n = rows.len();
    let picked = search.rows(ui, n, 320.0, |ui, i, highlighted| menu_row(ui, highlighted, &rows[i].label));
    if n == 0 {
        ui.weak(crate::localization::text("No matches"));
    }
    if unscanned.0 || unscanned.1 {
        ui.separator();
        ui.horizontal(|ui| {
            if unscanned.0 && ui.small_button(crate::localization::text("Scan CLAP")).clicked() {
                soundcraft_clap_host::scan();
            }
            if unscanned.1 && ui.small_button(crate::localization::text("Scan VST3")).clicked() {
                soundcraft_vst3_host::scan();
            }
        });
    }
    picked.map(|i| (rows[i].id.clone(), rows[i].instrument))
}

/// One kind of the search's matches appended to `rows`: the built-in ones, then Audio Units
/// (listing them creates no instances) and whichever of CLAP and VST3 have been scanned; `unscanned`
/// records which of the two still lack a scan, for the buttons that run it.
fn search_rows(search: &MenuSearch, instruments: bool, rows: &mut Vec<SearchRow>, unscanned: &mut (bool, bool)) {
    let mut built_in: Vec<&soundcraft_dsp::PluginInfo> =
        soundcraft_dsp::plugins().iter().copied().filter(|p| p.is_instrument == instruments && search.matches(p.name)).collect();
    built_in.sort_by_cached_key(|p| p.name.to_lowercase());
    rows.extend(built_in.iter().map(|p| SearchRow { id: p.id.to_string(), label: p.name.to_string(), instrument: instruments }));
    let (clap, vst3) = (soundcraft_clap_host::cached(), soundcraft_vst3_host::cached());
    unscanned.0 |= clap.is_none();
    unscanned.1 |= vst3.is_none();
    let mut hosted: Vec<(MenuPlugin, &str)> = Vec::new();
    for d in clap.iter().flatten().filter(|d| d.is_instrument == instruments) {
        hosted.push((MenuPlugin { id: d.id.clone(), name: d.name.clone(), vendor: d.vendor.clone() }, "CLAP"));
    }
    for d in vst3.iter().flatten().filter(|d| d.is_instrument == instruments) {
        hosted.push((MenuPlugin { id: d.id.clone(), name: d.name.clone(), vendor: d.vendor.clone() }, "VST3"));
    }
    for d in soundcraft_au_host::scan().into_iter().filter(|d| d.is_instrument == instruments) {
        hosted.push((MenuPlugin { id: d.id, name: d.name, vendor: d.vendor }, "AU"));
    }
    hosted.retain(|(p, _)| search.matches(&p.name) || search.matches(&p.vendor));
    hosted.sort_by_cached_key(|(p, format)| (p.name.to_lowercase(), *format));
    rows.extend(hosted.iter().map(|(p, format)| {
        let label = if p.vendor.is_empty() { format!("{} ({format})", p.name) } else { format!("{} — {} ({format})", p.name, p.vendor) };
        SearchRow { id: p.id.clone(), label, instrument: instruments }
    }));
}

/// A search result row: its drawn label, the plugin id it dispatches and whether the pick is an
/// instrument (the track's instrument slot) or an effect (the menu's insert slot).
struct SearchRow {
    id: String,
    label: String,
    instrument: bool,
}

/// A picker menu's search field. It has the keyboard as soon as the menu opens and starts empty
/// each time; Up/Down move the highlight through the matches and Enter picks it.
pub(super) struct MenuSearch {
    id: egui::Id,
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
        if field.changed() {
            highlight = 0;
        }
        // egui's focus, as typing uses: `has_focus` also wants the window focused, which scripted input lacks.
        let focused = ui.memory(|m| m.has_focus(field.id));
        let keys = [egui::Key::ArrowUp, egui::Key::ArrowDown, egui::Key::Enter].map(|k| focused && ui.input(|i| i.key_pressed(k)));
        ui.data_mut(|d| d.insert_temp(id, (text.clone(), highlight, pass)));
        Self { id, query: text.trim().to_lowercase(), highlight, keys }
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
    let text = if selected { egui::RichText::new(text).color(Color32::WHITE) } else { egui::RichText::new(text) };
    ui.add(egui::Button::selectable(selected, text).min_size(vec2(0.0, ui.spacing().interact_size.y))).clicked()
}

/// A hosted plugin as the plugin menus list it.
struct MenuPlugin {
    id: String,
    name: String,
    vendor: String,
}

/// The CLAP, VST3 and (on macOS) Audio Units submenus, of effects or of instruments; returns the
/// id picked. Each format is scanned the first time its submenu opens, then cached by its host.
fn hosted_menus(ui: &mut Ui, instruments: bool) -> Option<String> {
    let mut picked = None;
    ui.menu_button(crate::localization::text("CLAP"), |ui| match soundcraft_clap_host::scan_in_background() {
        soundcraft_clap_host::ScanState::Ready(list) => {
            let list = list.into_iter().filter(|d| d.is_instrument == instruments);
            if let Some(p) =
                vendor_menus(ui, list.map(|d| MenuPlugin { id: d.id, name: d.name, vendor: d.vendor }).collect(), "No CLAP plugins found")
            {
                picked = Some(p);
            }
        }
        // The scan runs in helper processes; the menu keeps drawing and fills in when it ends.
        soundcraft_clap_host::ScanState::Scanning { done, total } => scanning_label(ui, done, total),
    });
    ui.menu_button(crate::localization::text("VST3"), |ui| match soundcraft_vst3_host::scan_in_background() {
        soundcraft_vst3_host::ScanState::Ready(list) => {
            let list = list.into_iter().filter(|d| d.is_instrument == instruments);
            if let Some(p) =
                vendor_menus(ui, list.map(|d| MenuPlugin { id: d.id, name: d.name, vendor: d.vendor }).collect(), "No VST3 plugins found")
            {
                picked = Some(p);
            }
        }
        soundcraft_vst3_host::ScanState::Scanning { done, total } => scanning_label(ui, done, total),
    });
    if cfg!(target_os = "macos") {
        ui.menu_button(crate::localization::text("Audio Units"), |ui| {
            let list = soundcraft_au_host::scan().into_iter().filter(|d| d.is_instrument == instruments);
            if let Some(p) = vendor_menus(ui, list.map(|d| MenuPlugin { id: d.id, name: d.name, vendor: d.vendor }).collect(), "No Audio Units found")
            {
                picked = Some(p);
            }
        });
    }
    picked
}

/// A submenu's placeholder while that format's scan runs in the background; repaints until it ends.
fn scanning_label(ui: &mut Ui, done: usize, total: usize) {
    let text = crate::localization::text("Scanning plugins…");
    ui.label(if total == 0 { text.to_string() } else { format!("{text} {done} / {total}") });
    ui.ctx().request_repaint_after(std::time::Duration::from_millis(250));
}

/// One submenu per vendor (as Pro Tools lists plug-ins by manufacturer), each list scrolling
/// within the screen so that every plugin stays reachable however many are installed.
fn vendor_menus(ui: &mut Ui, mut list: Vec<MenuPlugin>, none: &str) -> Option<String> {
    if list.is_empty() {
        ui.label(crate::localization::text(none));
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
                        if ui.button(&p.name).clicked() {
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
    soundcraft_dsp::plugin_info(id)
        .or_else(|| soundcraft_clap_host::plugin_info(id))
        .or_else(|| soundcraft_vst3_host::plugin_info(id))
        .or_else(|| soundcraft_au_host::plugin_info(id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_track_keys_reach_selected_and_all_and_nothing_else_widens() {
        use egui::Modifiers;
        assert_eq!(insert_reach(Modifiers::ALT | Modifiers::SHIFT), Reach::Selected);
        assert_eq!(insert_reach(Modifiers::ALT), Reach::All);
        for m in [Modifiers::NONE, Modifiers::SHIFT, Modifiers::COMMAND, Modifiers::COMMAND | Modifiers::ALT] {
            assert_eq!(insert_reach(m), Reach::One, "{m:?}");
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
}
