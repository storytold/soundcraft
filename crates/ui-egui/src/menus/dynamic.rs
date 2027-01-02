//! The menu bar's submenus whose entries change while the app runs, File › Open Recent,
//! Track › Instrument and Track › Recall Track Preset, as data for a host that draws its own menu bar: the macOS system menu
//! (`apps/soundcraft/src/native_menu.rs`). The egui menu bar draws the same submenus itself
//! (`menus::menu_bar`); both act through the same commands.
use crate::SoundApp;
use crate::localization::text;
use soundcraft_model::TrackId;

/// The submenus, each shown right after the menu leaf at `after`, in the order [`submenus`]
/// returns them.
pub const SUBMENUS: [Submenu; 3] = [
    Submenu { after: "File > Open", label: "Open Recent" },
    Submenu { after: "Track > New...", label: "Instrument" },
    Submenu { after: "Track > Save Track Preset...", label: "Recall Track Preset" },
];

/// Where one of [`SUBMENUS`] goes and its English label (a translation key).
#[derive(Clone, Copy, Debug)]
pub struct Submenu {
    pub after: &'static str,
    pub label: &'static str,
}

/// One entry of a submenu.
#[derive(Clone, Debug, PartialEq)]
pub enum Entry {
    /// A leaf; `action` is `None` for a heading that only shows text.
    Item {
        label: String,
        enabled: bool,
        checked: bool,
        action: Option<Action>,
    },
    Submenu {
        label: String,
        entries: Vec<Entry>,
    },
    Separator,
}

impl Entry {
    pub(crate) fn item(label: &str, action: Action) -> Self {
        Self::Item { label: label.to_string(), enabled: true, checked: false, action: Some(action) }
    }

    pub(crate) fn disabled(label: &str) -> Self {
        Self::Item { label: label.to_string(), enabled: false, checked: false, action: None }
    }

    fn submenu(label: &str, entries: Vec<Entry>) -> Self {
        Self::Submenu { label: label.to_string(), entries }
    }
}

/// What picking an entry does; [`run`] carries it out.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    OpenRecent(String),
    ClearRecent,
    /// `document` is the session the track belongs to (`SoundApp::doc_epoch`): a session opened
    /// since can reuse the track's id.
    SetInstrument {
        document: u64,
        track: TrackId,
        plugin: String,
    },
    /// Opens a built-in instrument's parameter window.
    EditInstrument {
        document: u64,
        track: TrackId,
    },
    /// Recalls the preset file at `path` onto `tracks`, the selection the submenu was built for, in
    /// the session `document` (`SoundApp::doc_epoch`).
    RecallTrackPreset {
        document: u64,
        tracks: Vec<TrackId>,
        path: String,
    },
    /// Opens the path prompt for a preset file (Recall Track Preset from File...).
    RecallTrackPresetFromFile,
    ScanClap,
    ScanVst3,
}

/// What one of [`SUBMENUS`] shows: its title in the interface language, whether it is enabled,
/// and its entries.
#[derive(Clone, Debug, PartialEq)]
pub struct Contents {
    pub title: String,
    pub enabled: bool,
    pub entries: Vec<Entry>,
}

/// Each of [`SUBMENUS`], in the interface language. A host calls this outside
/// [`SoundApp::logic`], whose language scope has ended by then, so it enters its own.
pub fn submenus(app: &mut SoundApp) -> [Contents; 3] {
    let _language = crate::localization::enter(app.ui.language);
    // The egui menu bar disables every entry while Preferences is open; so does this one.
    let open = !app.ui.show_preferences;
    let recent = crate::recent::entries(app);
    let (has_track, instrument) = instrument(app);
    let (has_selection, presets) = recall_presets(app);
    let [r, i, p] = SUBMENUS.map(|d| text(d.label).to_string());
    [
        Contents { title: r, enabled: open, entries: recent },
        Contents { title: i, enabled: open && has_track, entries: instrument },
        Contents { title: p, enabled: open && has_selection, entries: presets },
    ]
}

/// Carries out a picked entry; a failure goes to the status line, as from the egui menus.
///
/// A host's menu can be up to one refresh behind the app, so the pick is checked against the
/// app as it is now. While Preferences is open nothing runs, as for every other menu entry then
/// disabled. An instrument entry names the session and track that were selected when the submenu
/// was built, and a preset entry the session and tracks; if either has changed, the pick is refused
/// rather than applied to a track the user no longer has selected, or (for an instrument) to a MIDI
/// track that has since been left with its instrument only in an insert, and the status line says so.
pub fn run(app: &mut SoundApp, action: &Action) {
    // As in [`super::invoke_menu`].
    let _no_wait = soundcraft_mix::TryWaiting::set(false);
    if app.ui.show_preferences {
        return;
    }
    let _language = crate::localization::enter(app.ui.language);
    if let Action::SetInstrument { document, track, .. } | Action::EditInstrument { document, track } = action
        && (*document != app.doc_epoch
            || super::instrument_track(app.engine.session()) != Some(*track)
            // The menu offered no pick for a MIDI track whose instrument sits in an insert; one that gained that state
            // since (its own instrument moved away) is refused too.
            || app.engine.session().track(*track).and_then(crate::mix_window::midi_instrument_insert).is_some())
    {
        app.ui.say(text("The selected track changed: choose the instrument again").to_string());
        return;
    }
    if let Action::RecallTrackPreset { document, tracks, .. } = action
        && (*document != app.doc_epoch || app.engine.session().edit.selected_tracks != *tracks)
    {
        app.ui.say(text("The selected tracks changed: choose the preset again").to_string());
        return;
    }
    match action {
        Action::OpenRecent(path) => crate::recent::open_session(app, path),
        Action::ClearRecent => crate::recent::clear(app),
        Action::SetInstrument { track, plugin, .. } => crate::mix_window::pick_instrument(app, *track, plugin),
        Action::RecallTrackPreset { tracks, path, .. } => {
            // A refusal is on the status line already (`SoundApp::run`).
            let tracks: Vec<u64> = tracks.iter().map(|t| t.0).collect();
            let _ = app.run("track.load_preset", serde_json::json!({"path": path, "tracks": tracks}));
        }
        Action::RecallTrackPresetFromFile => crate::track_presets::open_recall(app),
        Action::EditInstrument { track, .. } => {
            let instrument = app.engine.session().track(*track).and_then(|t| t.instrument.as_ref());
            if instrument.is_some_and(|i| can_edit_instrument(&i.plugin)) {
                app.show_plugin_window((*track, soundcraft_mix::INSTRUMENT_SLOT), false);
            }
        }
        // The scan runs in helper processes while the window keeps drawing; the submenu shows how
        // far it got and lists the plugins once it is done, like the in-window menus (#2632).
        Action::ScanClap => {
            app.menu_scans.clap = true;
            soundcraft_clap_host::scan_in_background();
        }
        Action::ScanVst3 => {
            app.menu_scans.vst3 = true;
            soundcraft_vst3_host::scan_in_background();
        }
    }
}

/// Which plugin scans the native menu bar started and that have not finished yet.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct MenuScans {
    pub(crate) clap: bool,
    pub(crate) vst3: bool,
}

/// Once per frame: forgets a scan once it stops running (its list cached, or none if it failed,
/// so the scan entry comes back instead of a retry every refresh), and keeps frames coming while
/// one runs, so the host's menu sync sees the progress and then the list. Asks the hosts only
/// while a scan is followed, and copies no plugin list. When one stops, asks for one more frame:
/// the menu bar syncs on its own interval and may have skipped this one, and an idle window would
/// otherwise keep the progress row.
pub(crate) fn follow_scans(app: &mut SoundApp, ctx: &egui::Context) {
    let scans = &mut app.menu_scans;
    let mut stopped = false;
    if scans.clap && !soundcraft_clap_host::scan_running() {
        scans.clap = false;
        stopped = true;
    }
    if scans.vst3 && !soundcraft_vst3_host::scan_running() {
        scans.vst3 = false;
        stopped = true;
    }
    if scans.clap || scans.vst3 || stopped {
        ctx.request_repaint_after(crate::mix_window::SCAN_REFRESH);
    }
}

/// The entries a format's submenu shows before its first scan: the scan's progress while one runs
/// (`progress` only reports; it must not start a scan, so one that ended without a list is not
/// started again here), otherwise the entry that starts it. When the scan would run in this
/// process (`in_process`), a note above that entry says the window freezes until it ends, as in
/// the in-window menus.
fn before_scan(running: bool, progress: impl FnOnce() -> Option<(usize, usize)>, in_process: bool, label: &str, action: Action) -> Vec<Entry> {
    match running.then(progress).flatten() {
        Some((done, total)) => vec![Entry::disabled(&crate::mix_window::scanning_text(done, total))],
        None if in_process => vec![Entry::disabled(crate::mix_window::in_process_scan_note()), Entry::item(label, action)],
        None => vec![Entry::item(label, action)],
    }
}

/// Track › Recall Track Preset for the selected tracks: a row for each preset in the Track Presets
/// folder (or the line saying why there are none), then Recall Track Preset from File.... Enabled with
/// a track selected, as the in-window menu is. The folder is listed through a short cache
/// (`track_presets::native_listing`), since the host refreshes this several times a second.
fn recall_presets(app: &mut SoundApp) -> (bool, Vec<Entry>) {
    let tracks = app.engine.session().edit.selected_tracks.clone();
    let document = app.doc_epoch;
    let mut out = match crate::track_presets::native_listing(app) {
        Ok((dir, names)) => names
            .iter()
            .map(|n| {
                let path = dir.join(format!("{n}.json")).to_string_lossy().into_owned();
                Entry::item(n, Action::RecallTrackPreset { document, tracks: tracks.clone(), path })
            })
            .collect(),
        Err(why) => vec![Entry::disabled(&why)],
    };
    out.push(Entry::Separator);
    out.push(Entry::item(text("Recall Track Preset from File..."), Action::RecallTrackPresetFromFile));
    (!tracks.is_empty(), out)
}

/// The native menu exposes parameter editing for built-in instruments only.
fn can_edit_instrument(id: &str) -> bool {
    !soundcraft_mix::is_third_party(id) && crate::mix_window::plugin_info(id).is_some()
}

/// Track › Instrument for the selected instrument track, or MIDI track: its instrument's name (and, for a
/// built-in one, its parameters), then the built-in and hosted instruments, the current one
/// checked. Disabled and empty with neither selected. For a MIDI track with no instrument of its own whose
/// instrument sits in an insert, only that instrument's name: it is changed in the insert, as its instrument row
/// does, and nothing here would add a second instrument beside it.
fn instrument(app: &SoundApp) -> (bool, Vec<Entry>) {
    let Some(track) = super::instrument_track(app.engine.session()) else {
        return (false, Vec::new());
    };
    if let Some(name) = app.engine.session().track(track).and_then(crate::mix_window::midi_instrument_insert_name) {
        return (true, vec![Entry::disabled(&name)]);
    }
    let document = app.doc_epoch;
    let current = app.engine.session().track(track).and_then(|t| t.instrument.as_ref()).map(|i| i.plugin.clone());
    let mut out = Vec::new();
    if let Some(cur) = current.as_deref()
        && let Some(info) = crate::mix_window::plugin_info(cur)
    {
        out.push(Entry::disabled(info.name));
        if can_edit_instrument(cur) {
            out.push(Entry::item(text("Edit Parameters…"), Action::EditInstrument { document, track }));
        }
        out.push(Entry::Separator);
    }
    let pick = |id: &str, name: &str| Entry::Item {
        label: name.to_string(),
        enabled: true,
        checked: current.as_deref() == Some(id),
        action: Some(Action::SetInstrument { document, track, plugin: id.to_string() }),
    };
    let built_in = soundcraft_dsp::plugins().iter().filter(|p| p.is_instrument).map(|p| pick(p.id, p.name)).collect();
    out.push(Entry::submenu(text("Built-in"), built_in));
    // CLAP and VST3 scans load every plugin binary, so they run only when asked; Audio Units are
    // listed without creating instances, as the egui menu does.
    let clap = soundcraft_clap_host::cached()
        .map(|l| l.into_iter().filter(|d| d.is_instrument).map(|d| Hosted { id: d.id, name: d.name, vendor: d.vendor }).collect());
    let clap_scan = before_scan(
        app.menu_scans.clap && soundcraft_clap_host::scan_running(),
        soundcraft_clap_host::scan_progress,
        soundcraft_clap_host::scans_in_process(),
        text("Scan CLAP"),
        Action::ScanClap,
    );
    out.push(hosted(text("CLAP"), clap, clap_scan, text("No CLAP plugins found"), &pick));
    let vst3 = soundcraft_vst3_host::cached()
        .map(|l| l.into_iter().filter(|d| d.is_instrument).map(|d| Hosted { id: d.id, name: d.name, vendor: d.vendor }).collect());
    let vst3_scan = before_scan(
        app.menu_scans.vst3 && soundcraft_vst3_host::scan_running(),
        soundcraft_vst3_host::scan_progress,
        soundcraft_vst3_host::scans_in_process(),
        text("Scan VST3"),
        Action::ScanVst3,
    );
    out.push(hosted(text("VST3"), vst3, vst3_scan, text("No VST3 plugins found"), &pick));
    if cfg!(target_os = "macos") {
        let au =
            soundcraft_au_host::scan().into_iter().filter(|d| d.is_instrument).map(|d| Hosted { id: d.id, name: d.name, vendor: d.vendor }).collect();
        out.push(hosted(text("Audio Units"), Some(au), Vec::new(), text("No Audio Units found"), &pick));
    }
    (true, out)
}

/// A hosted instrument as the submenu lists it.
struct Hosted {
    id: String,
    name: String,
    vendor: String,
}

/// One plugin format's submenu: `before_scan` (the scan entry or its progress) until it has been
/// scanned, then one submenu per vendor, as the egui menu lists them.
fn hosted(label: &str, list: Option<Vec<Hosted>>, before_scan: Vec<Entry>, none: &str, pick: &dyn Fn(&str, &str) -> Entry) -> Entry {
    let entries = match (list, before_scan) {
        (None, before) if before.is_empty() => vec![Entry::disabled(none)],
        (None, before) => before,
        (Some(list), _) if list.is_empty() => vec![Entry::disabled(none)],
        (Some(mut list), _) => {
            list.sort_by_cached_key(|p| (p.vendor.to_lowercase(), p.name.to_lowercase()));
            let mut vendors: Vec<Entry> = Vec::new();
            let mut last: Option<&str> = None;
            for p in &list {
                let row = pick(&p.id, &p.name);
                match vendors.last_mut() {
                    Some(Entry::Submenu { entries, .. }) if last == Some(p.vendor.as_str()) => entries.push(row),
                    _ => {
                        let v = if p.vendor.is_empty() { text("Unknown vendor") } else { p.vendor.as_str() };
                        vendors.push(Entry::submenu(v, vec![row]));
                        last = Some(p.vendor.as_str());
                    }
                }
            }
            vendors
        }
    };
    Entry::submenu(label, entries)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Services;
    use serde_json::json;

    fn app() -> SoundApp {
        SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default())
    }

    /// The entries that set an instrument, anywhere in `entries`.
    fn picks(entries: &[Entry]) -> Vec<(&str, bool, &Action)> {
        let mut out = Vec::new();
        for e in entries {
            match e {
                Entry::Item { label, checked, action: Some(a @ Action::SetInstrument { .. }), .. } => out.push((label.as_str(), *checked, a)),
                Entry::Submenu { entries, .. } => out.extend(picks(entries)),
                _ => {}
            }
        }
        out
    }

    #[test]
    fn each_submenu_follows_an_entry_of_the_menu_tree() {
        fn has(nodes: &[crate::menus::MenuNode], path: &str) -> bool {
            nodes.iter().any(|n| n.path == path || has(&n.children, path))
        }
        let tree = crate::menus::tree();
        for d in SUBMENUS {
            assert!(has(&tree, d.after), "`{}` has no `{}` to follow", d.label, d.after);
        }
    }

    #[test]
    fn instrument_submenu_needs_a_selected_instrument_track() {
        let mut app = app();
        let audio = app.run("track.new", json!({"kind": "audio"})).unwrap()["tracks"][0].as_u64().unwrap();
        app.run("edit.select", json!({"tracks": [audio]})).unwrap();
        let [_, Contents { enabled, entries, .. }, _] = submenus(&mut app);
        assert!(!enabled && entries.is_empty());
        app.ui.show_preferences = true;
        let inst = app.run("track.new", json!({"kind": "instrument"})).unwrap()["tracks"][0].as_u64().unwrap();
        app.run("edit.select", json!({"tracks": [inst]})).unwrap();
        assert!(!submenus(&mut app)[1].enabled, "disabled while Preferences is open, as the egui menu bar is");
    }

    #[test]
    fn picking_the_sampler_makes_it_the_tracks_instrument() {
        // A MIDI track has one to pick too, but starts without one.
        for (kind, checked) in [("instrument", 1), ("midi", 0)] {
            picks_the_sampler(kind, checked);
        }
    }

    fn picks_the_sampler(kind: &str, checked: usize) {
        let mut app = app();
        let inst = app.run("track.new", json!({"kind": kind})).unwrap()["tracks"][0].as_u64().unwrap();
        app.run("edit.select", json!({"tracks": [inst]})).unwrap();
        let [_, Contents { enabled, entries, .. }, _] = submenus(&mut app);
        assert!(enabled);
        let before: Vec<_> = picks(&entries).into_iter().filter(|p| p.1).map(|p| p.0.to_string()).collect();
        assert_eq!(before.len(), checked, "exactly the current instrument is checked");
        let sampler = picks(&entries).into_iter().find(|p| p.0 == "Sampler").map(|p| p.2.clone()).expect("Built-in lists the Sampler");
        assert!(!before.contains(&"Sampler".to_string()));
        run(&mut app, &sampler);
        let track = app.engine.session().tracks.iter().find(|t| t.id.0 == inst).unwrap();
        assert_eq!(track.instrument.as_ref().map(|i| i.plugin.as_str()), Some("sampler"));
        let [_, Contents { entries, .. }, _] = submenus(&mut app);
        let now: Vec<_> = picks(&entries).into_iter().filter(|p| p.1).map(|p| p.0).collect();
        assert_eq!(now, ["Sampler"], "the check follows the pick");
        let revision = app.engine.revision;
        run(&mut app, &sampler);
        assert_eq!(app.engine.revision, revision, "the checked one, picked again, stays as it is");
    }

    /// A MIDI track whose instrument sits in an insert (an older session) shows that instrument, as its instrument
    /// row does, and offers no pick that would add a second one beside it. With an instrument of its own, it picks.
    #[test]
    fn a_midi_tracks_instrument_in_an_insert_is_shown_not_picked() {
        let mut app = app();
        let midi = app.run("track.new", json!({"kind": "midi"})).unwrap()["tracks"][0].as_u64().unwrap();
        app.run("edit.select", json!({"tracks": [midi]})).unwrap();
        let instrument = soundcraft_dsp::plugins().iter().find(|p| p.is_instrument).unwrap();
        // `mix.insert` refuses an instrument now; a session saved before it did can still hold one.
        app.engine.session_mut().track_mut(TrackId(midi)).unwrap().mixer.inserts[0] = Some(soundcraft_model::Insert::new(instrument.id));
        let [_, Contents { enabled, entries, .. }, _] = submenus(&mut app);
        assert!(enabled);
        assert!(picks(&entries).is_empty());
        assert!(matches!(entries.as_slice(), [Entry::Item { label, enabled: false, action: None, .. }] if label == instrument.name), "{entries:?}");
        app.run("mix.instrument", json!({"track": midi, "plugin": "sampler"})).unwrap();
        let [_, Contents { entries, .. }, _] = submenus(&mut app);
        assert!(!picks(&entries).is_empty(), "with an instrument of its own, the menu picks again");
    }

    /// A pick from a submenu built while the MIDI track had an instrument of its own is refused once that instrument
    /// has moved away and only an insert holds one: it would add a second instrument beside the insert's.
    #[test]
    fn a_pick_for_a_midi_track_whose_instrument_moved_to_an_insert_only_state_is_refused() {
        let mut app = app();
        let midi = app.run("track.new", json!({"kind": "midi"})).unwrap()["tracks"][0].as_u64().unwrap();
        let other = app.run("track.new", json!({"kind": "midi"})).unwrap()["tracks"][0].as_u64().unwrap();
        app.run("edit.select", json!({"tracks": [midi]})).unwrap();
        app.run("mix.instrument", json!({"track": midi, "plugin": "sampler"})).unwrap();
        let instrument = soundcraft_dsp::plugins().iter().find(|p| p.is_instrument).unwrap();
        app.engine.session_mut().track_mut(TrackId(midi)).unwrap().mixer.inserts[0] = Some(soundcraft_model::Insert::new(instrument.id));
        let [_, Contents { entries, .. }, _] = submenus(&mut app);
        let pick = picks(&entries).into_iter().find(|p| p.0 == "Sampler").map(|p| p.2.clone()).expect("the own instrument's menu picks");
        app.run("mix.instrument_transfer", json!({"track": midi, "to_track": other})).unwrap();
        run(&mut app, &pick);
        let track = app.engine.session().track(TrackId(midi)).unwrap();
        assert!(track.instrument.is_none(), "the stale pick changed nothing");
        assert!(app.ui.status.contains("choose the instrument again"), "{}", app.ui.status);
    }

    #[test]
    fn open_recent_lists_sessions_and_clears() {
        let mut app = app();
        let [Contents { enabled, entries, .. }, _, _] = submenus(&mut app);
        assert!(enabled);
        assert!(matches!(entries.as_slice(), [Entry::Item { enabled: false, action: None, .. }]), "only a disabled note");
        app.ui.recent_sessions = vec!["/nowhere/Song.scraft".into()];
        app.finish_recent_check();
        let [Contents { entries, .. }, _, _] = submenus(&mut app);
        assert!(
            entries
                .iter()
                .any(|e| matches!(e, Entry::Item { action: Some(Action::OpenRecent(p)), enabled: false, .. } if p == "/nowhere/Song.scraft"))
        );
        run(&mut app, &Action::ClearRecent);
        assert!(app.ui.recent_sessions.is_empty());
    }

    #[test]
    fn a_session_that_reappears_is_enabled_once_the_check_expires() {
        let mut app = app();
        let dir = std::env::temp_dir().join(format!("sc-recent-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("Back.scraft");
        let _ = std::fs::remove_file(&path);
        app.ui.recent_sessions = vec![path.to_string_lossy().into_owned()];
        let enabled = |app: &mut SoundApp| {
            app.finish_recent_check();
            let [Contents { entries, .. }, _, _] = submenus(app);
            entries.iter().any(|e| matches!(e, Entry::Item { action: Some(Action::OpenRecent(_)), enabled: true, .. }))
        };
        app.advance_test_clock(std::time::Duration::ZERO);
        assert!(!enabled(&mut app), "missing, so disabled");
        std::fs::write(&path, b"").unwrap();
        // The app's clock moves on its own: egui's input time stands still while the window is hidden.
        app.advance_test_clock(std::time::Duration::from_secs(60));
        assert!(enabled(&mut app), "re-checked once the app clock has moved past the check's lifetime");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A recent session can't be opened during a pass: its entry is greyed out, and a pick from a menu one refresh
    /// behind says why and leaves the take running. After Stop the same pick asks about the unsaved changes.
    #[test]
    fn a_recent_session_waits_for_the_take_being_recorded() {
        let mut app = app();
        let dir = std::env::temp_dir().join(format!("sc-recent-pass-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("Other.scraft");
        std::fs::write(&path, b"").unwrap();
        app.run("track.new", json!({"kind": "audio"})).unwrap();
        app.ui.recent_sessions = vec![path.to_string_lossy().into_owned()];
        let entry = |app: &mut SoundApp| {
            let [Contents { entries, .. }, _, _] = submenus(app);
            entries
                .into_iter()
                .find_map(|e| match e {
                    Entry::Item { action: Some(action @ Action::OpenRecent(_)), enabled, .. } => Some((action, enabled)),
                    _ => None,
                })
                .expect("the session is listed")
        };
        let (action, enabled) = entry(&mut app);
        assert!(enabled);
        app.engine.transport.recording = true;
        assert!(!entry(&mut app).1, "greyed out during the pass");
        run(&mut app, &action);
        assert!(app.engine.transport.recording, "the take goes on");
        assert!(app.dialogs.open.is_none(), "no save question");
        assert_eq!(app.ui.status, "Stop recording first");
        app.engine.transport.recording = false;
        assert!(entry(&mut app).1);
        run(&mut app, &action);
        assert!(app.dialogs.open.is_some(), "the save question");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn edit_parameters_refuses_a_track_that_now_has_a_hosted_instrument() {
        let mut app = app();
        let track = app.run("track.new", json!({"kind": "instrument"})).unwrap()["tracks"][0].as_u64().unwrap();
        app.run("edit.select", json!({"tracks": [track]})).unwrap();
        app.run("mix.instrument", json!({"track": track, "plugin": "sampler"})).unwrap();
        let [_, Contents { entries, .. }, _] = submenus(&mut app);
        let action = entries
            .iter()
            .find_map(|entry| match entry {
                Entry::Item { action: Some(action @ Action::EditInstrument { .. }), .. } => Some(action.clone()),
                _ => None,
            })
            .expect("built-in instrument has Edit Parameters");
        let id = soundcraft_model::TrackId(track);
        app.engine.session_mut().track_mut(id).unwrap().instrument.as_mut().unwrap().plugin = "clap:not.installed".into();
        let windows = app.ui.plugin_windows.clone();
        let reusable = app.ui.reusable_plugin_window;
        let focus = app.ui.plugin_window_focus.into;
        run(&mut app, &action);
        assert_eq!(app.ui.plugin_windows, windows);
        assert_eq!(app.ui.reusable_plugin_window, reusable);
        assert_eq!(app.ui.plugin_window_focus.into, focus);
    }

    #[test]
    fn an_instrument_pick_for_a_track_no_longer_selected_is_refused() {
        let mut app = app();
        let new = |app: &mut SoundApp| app.run("track.new", json!({"kind": "instrument"})).unwrap()["tracks"][0].as_u64().unwrap();
        let (a, b) = (new(&mut app), new(&mut app));
        app.run("edit.select", json!({"tracks": [a]})).unwrap();
        let [_, Contents { entries, .. }, _] = submenus(&mut app);
        let sampler = picks(&entries).into_iter().find(|p| p.0 == "Sampler").map(|p| p.2.clone()).unwrap();
        let instrument =
            |app: &SoundApp, t: u64| app.engine.session().tracks.iter().find(|x| x.id.0 == t).and_then(|x| x.instrument.clone()).map(|i| i.plugin);
        let before = (instrument(&app, a), instrument(&app, b));
        app.run("edit.select", json!({"tracks": [b]})).unwrap();
        app.ui.status.clear();
        run(&mut app, &sampler);
        assert_eq!((instrument(&app, a), instrument(&app, b)), before, "neither track changed");
        assert!(!app.ui.status.is_empty(), "the refusal is reported");
        app.run("edit.select", json!({"tracks": [a]})).unwrap();
        run(&mut app, &sampler);
        assert_eq!(instrument(&app, a).as_deref(), Some("sampler"), "applied while the selection still matches");
    }

    #[test]
    fn an_instrument_pick_from_a_replaced_session_is_refused() {
        let mut app = app();
        let first = app.run("track.new", json!({"kind": "instrument"})).unwrap()["tracks"][0].as_u64().unwrap();
        app.run("edit.select", json!({"tracks": [first]})).unwrap();
        let [_, Contents { entries, .. }, _] = submenus(&mut app);
        let sampler = picks(&entries).into_iter().find(|p| p.0 == "Sampler").map(|p| p.2.clone()).unwrap();
        app.run("session.new", json!({"replace": true})).unwrap();
        let second = app.run("track.new", json!({"kind": "instrument"})).unwrap()["tracks"][0].as_u64().unwrap();
        assert_eq!(second, first, "the new session reuses the id, so only the session tells them apart");
        app.run("edit.select", json!({"tracks": [second]})).unwrap();
        let plugin =
            |app: &SoundApp| app.engine.session().tracks.iter().find(|x| x.id.0 == second).and_then(|x| x.instrument.clone()).map(|i| i.plugin);
        let before = plugin(&app);
        app.ui.status.clear();
        run(&mut app, &sampler);
        assert_eq!(plugin(&app), before, "the new session's track is untouched");
        assert!(!app.ui.status.is_empty(), "the refusal is reported");
    }

    #[test]
    fn nothing_runs_while_preferences_is_open() {
        let mut app = app();
        app.ui.recent_sessions = vec!["/nowhere/Song.scraft".into()];
        app.ui.show_preferences = true;
        run(&mut app, &Action::ClearRecent);
        assert_eq!(app.ui.recent_sessions.len(), 1, "a pick from a menu one refresh behind is ignored");
        app.ui.show_preferences = false;
        run(&mut app, &Action::ClearRecent);
        assert!(app.ui.recent_sessions.is_empty());
    }

    /// The folder with a Track Presets folder in it, for the Recall Track Preset submenu.
    fn with_presets(test: &str) -> (SoundApp, std::path::PathBuf) {
        let root = std::env::temp_dir().join(format!("sc-dynamic-presets-{test}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("Track Presets")).unwrap();
        let mut app = app();
        app.preset_dir = Some(root.clone());
        (app, root)
    }

    fn recall_entries(app: &mut SoundApp) -> Contents {
        let [_, _, recall] = submenus(app);
        recall
    }

    /// The actions that recall a preset, with their labels.
    fn recalls(entries: &[Entry]) -> Vec<(&str, &Action)> {
        entries
            .iter()
            .filter_map(|e| match e {
                Entry::Item { label, action: Some(a @ Action::RecallTrackPreset { .. }), .. } => Some((label.as_str(), a)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn recall_track_preset_needs_a_selected_track_and_lists_the_folder() {
        let (mut app, root) = with_presets("list");
        let new = |app: &mut SoundApp, name: &str| app.run("track.new", json!({"name": name})).unwrap()["tracks"][0].as_u64().unwrap();
        let (vox, kick) = (new(&mut app, "Vox"), new(&mut app, "Kick"));
        app.run("edit.select", json!({"tracks": []})).unwrap();
        assert!(!recall_entries(&mut app).enabled, "no track is selected");
        app.run("edit.select", json!({"tracks": [kick]})).unwrap();
        // The listing is kept for a short while: the host asks for it several times a second.
        app.advance_test_clock(std::time::Duration::ZERO);
        let none = recall_entries(&mut app);
        assert!(none.enabled);
        assert!(matches!(none.entries.first(), Some(Entry::Item { enabled: false, action: None, label, .. }) if label == "No Track Presets"));
        assert!(matches!(none.entries.last(), Some(Entry::Item { action: Some(Action::RecallTrackPresetFromFile), .. })));
        app.run("mix.insert", json!({"track": vox, "slot": 0, "plugin": "gain"})).unwrap();
        let path = root.join("Track Presets").join("Gain Pad.json");
        app.run("track.save_preset", json!({"path": path.to_string_lossy(), "track": vox})).unwrap();
        assert!(recalls(&recall_entries(&mut app).entries).is_empty(), "the folder is not read again within the cache's time");
        app.advance_test_clock(std::time::Duration::from_secs(60));
        let listed = recall_entries(&mut app);
        let [(label, action)] = recalls(&listed.entries)[..] else { panic!("{:?}", listed.entries) };
        assert_eq!(label, "Gain Pad");
        let inserted = |app: &SoundApp, t: u64| app.engine.session().track(TrackId(t)).unwrap().mixer.inserts[0].is_some();
        assert!(!inserted(&app, kick));
        run(&mut app, action);
        assert!(inserted(&app, kick), "recalled onto the selected track");
        app.ui.show_preferences = true;
        assert!(!recall_entries(&mut app).enabled, "disabled while Preferences is open, as the egui menu bar is");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A pick from a submenu one refresh behind is refused when the selection or the session has changed since.
    #[test]
    fn a_recall_from_a_menu_built_for_other_tracks_or_another_session_is_refused() {
        let (mut app, root) = with_presets("stale");
        let new = |app: &mut SoundApp, name: &str| app.run("track.new", json!({"name": name})).unwrap()["tracks"][0].as_u64().unwrap();
        let (vox, kick, snare) = (new(&mut app, "Vox"), new(&mut app, "Kick"), new(&mut app, "Snare"));
        app.run("mix.insert", json!({"track": vox, "slot": 0, "plugin": "gain"})).unwrap();
        let path = root.join("Track Presets").join("Gain Pad.json");
        app.run("track.save_preset", json!({"path": path.to_string_lossy(), "track": vox})).unwrap();
        app.run("edit.select", json!({"tracks": [kick]})).unwrap();
        let pick = recalls(&recall_entries(&mut app).entries)[0].1.clone();
        let inserted = |app: &SoundApp, t: u64| app.engine.session().track(TrackId(t)).unwrap().mixer.inserts[0].is_some();
        app.run("edit.select", json!({"tracks": [snare]})).unwrap();
        app.ui.status.clear();
        run(&mut app, &pick);
        assert!(!inserted(&app, kick) && !inserted(&app, snare), "neither track changed");
        assert!(!app.ui.status.is_empty(), "the refusal is reported");
        app.run("edit.select", json!({"tracks": [kick]})).unwrap();
        app.doc_epoch += 1;
        run(&mut app, &pick);
        assert!(!inserted(&app, kick), "another session's track is untouched");
        app.doc_epoch -= 1;
        run(&mut app, &pick);
        assert!(inserted(&app, kick), "applied while the selection and the session still match");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn recall_track_preset_from_file_opens_the_path_prompt() {
        let (mut app, root) = with_presets("file");
        run(&mut app, &Action::RecallTrackPresetFromFile);
        assert!(matches!(app.dialogs.open, Some(crate::dialogs::Dialog::PathPrompt { .. })));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn submenus_follow_the_interface_language() {
        let mut app = app();
        let english = submenus(&mut app);
        app.ui.language = crate::localization::Language::PortugueseBrazil;
        let other = submenus(&mut app);
        for (e, o) in english.iter().zip(&other) {
            assert_ne!(e.title, o.title, "the title is translated");
        }
        assert_ne!(english[0].entries, other[0].entries, "so are the entries (here: No Recent Sessions)");
    }

    /// #2632: while a scan the menu started runs, the format's submenu shows how far it got and
    /// offers no second scan; before one runs, or once it is done, it offers the scan entry.
    #[test]
    fn a_running_menu_scan_shows_its_progress_instead_of_the_scan_entry() {
        let offers_scan = |e: &[Entry]| e.iter().any(|e| matches!(e, Entry::Item { enabled: true, action: Some(Action::ScanClap), .. }));
        assert!(offers_scan(&before_scan(false, || Some((3, 10)), false, "Scan CLAP", Action::ScanClap)), "not started: the scan entry");
        let running = before_scan(true, || Some((3, 10)), false, "Scan CLAP", Action::ScanClap);
        assert!(!offers_scan(&running), "a running scan is not offered again");
        assert!(matches!(&running[..], [Entry::Item { label, enabled: false, action: None, .. }] if label.contains('3') && label.contains("10")));
        assert!(offers_scan(&before_scan(true, || None, false, "Scan CLAP", Action::ScanClap)), "finished: the list replaces this entry");
    }

    /// #2679: when the scan would run in this process, the submenu still offers it, and says above
    /// it that the window freezes until it ends; with helper processes it does not.
    #[test]
    fn an_in_process_scan_is_announced_before_it_starts() {
        let note = crate::mix_window::in_process_scan_note();
        let is_note = |e: &Entry| matches!(e, Entry::Item { label, enabled: false, action: None, .. } if label == note);
        let is_scan = |e: &Entry| matches!(e, Entry::Item { enabled: true, action: Some(Action::ScanClap), .. });
        let helpers = before_scan(false, || None, false, "Scan CLAP", Action::ScanClap);
        let in_process = before_scan(false, || None, true, "Scan CLAP", Action::ScanClap);
        let note_at = in_process.iter().position(is_note);
        let scan_at = in_process.iter().position(is_scan);
        assert!(note_at.is_some_and(|n| scan_at.is_some_and(|s| n < s)), "the note is the disabled row above the scan: {in_process:?}");
        assert!(!helpers.iter().any(is_note), "helper processes do not freeze the window");
    }

    /// A followed scan that is no longer running is forgotten even without a list (a scan that
    /// unwound stores none), so the menu offers the scan again instead of restarting it on every
    /// refresh. Forgetting it also asks for one more frame: the menu bar syncs on its own
    /// interval and would otherwise keep the progress row.
    #[test]
    fn a_menu_scan_that_ended_without_a_list_is_no_longer_followed() {
        let mut app = app();
        app.menu_scans = MenuScans { clap: true, vst3: true };
        let ctx = egui::Context::default();
        // A fresh context already owes a repaint, so `has_requested_repaint` cannot tell ours
        // apart. The observer sees the request `follow_scans` makes, and only that one.
        let asked = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = std::sync::Arc::clone(&asked);
        ctx.set_repaint_observer(move |_| {
            flag.store(true, std::sync::atomic::Ordering::Relaxed);
        });
        follow_scans(&mut app, &ctx);
        assert!(!app.menu_scans.clap && !app.menu_scans.vst3, "no scan runs here, so neither is followed");
        assert!(asked.load(std::sync::atomic::Ordering::Relaxed), "the menu bar gets another frame to drop the progress row");
    }
}
