//! The plugin catalog (`plugins.list`), the user's marks on it (`plugins.set_favorite`, `plugins.set_hidden`,
//! `plugins.mark_seen`), the settings that steer scans and lists (`plugins.settings`, `plugins.set_format`,
//! `plugins.add_folder`, `plugins.remove_folder`, `plugins.set_view`) and scans (`plugins.scan`), so the Plugin Manager,
//! the slot panel and an agent see and change the same list.
//!
//! The marks are user settings, not session edits: like `mix.insert_state`, the commands that set
//! them take no undo step and stay out of the command journal, so replaying a recorded macro
//! never changes someone's favorites.
use super::{CommandSpec, always, bad, str_param};

use crate::plugin_catalog::{self, Format, Kind, Known, Mark, PluginEntry, SetOutcome};
use crate::plugin_scan::{PluginScanResult, ScanMode};
use crate::{Engine, Result, cmd};
use serde_json::{Value, json};
use soundcraft_dsp::plugin_activity;

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(
            query "plugins.list",
            "List Plugin Catalog",
            [],
            None,
            "{search?, format?: builtin|clap|vst3|au, kind?: effect|instrument, category?, vendor?, favorites?: bool, hidden?: bool, recent?: bool, all?: bool, scan?: bool} → {plugins: [{id, name, vendor, format, kind, category, version, path?, status: new|scanned|disabled, favorite, hidden, thumbnail?: path}], total, failures: [{format, path, reason}], saved: bool} — favorites first (recent: true lists the plugins mix.insert / mix.instrument put in lately, newest first, at most 20); hidden plugins only with hidden: true, every plugin (hidden and switched-off formats too) with all: true; total counts every plugin known; scan: true has each switched-on host scan for new and changed files (every file on its first scan), and reads the system's list of Audio Units again (refused while a scan runs in the background). Audio Units are macOS only, so format: au lists nothing on other systems. Every plugins.* reply may add warnings: [text] (a settings file that couldn't be read or saved) and warnings_dropped: count",
            always,
            |e, p| warned(e, p, list)
        ),
        cmd!(
            query "plugins.set_favorite",
            "Set Favorite Plugin",
            [],
            None,
            "{plugin, value?: bool} — toggles without value; kept per user, not in the session; never scans or loads a plugin → {plugin, favorite, saved, checked: false when no scan has listed it yet}",
            always,
            |e, p| warned(e, p, |e, p| set_mark(e, p, Mark::Favorite))
        ),
        cmd!(
            query "plugins.set_hidden",
            "Set Hidden Plugin",
            [],
            None,
            "{plugin, value?: bool} — toggles without value; kept per user, not in the session; never scans or loads a plugin → {plugin, hidden, saved, checked: false when no scan has listed it yet}",
            always,
            |e, p| warned(e, p, |e, p| set_mark(e, p, Mark::Hidden))
        ),
        cmd!(
            query "plugins.settings",
            "Plugin Settings",
            [],
            None,
            "{} → {formats: [{format, on, available, standard: [path], folders: [path]}], views: {slot_group, slot_view}, saved} — the formats scanned and the folders searched (available: false where this build has no such plugins, as Audio Units off macOS); never scans",
            always,
            |e, p| warned(e, p, settings)
        ),
        cmd!(
            query "plugins.set_format",
            "Switch Plugin Format",
            [],
            None,
            "{format: clap|vst3|au, on?: bool} — toggles without on; a format switched off is not scanned and its plugins are not offered; refused for a format this build doesn't have (Audio Units off macOS); kept per user → {format, on, saved}",
            always,
            |e, p| warned(e, p, set_format)
        ),
        cmd!(
            query "plugins.add_folder",
            "Add Plugin Folder",
            [],
            None,
            "{format: clap|vst3, path} — a folder to scan on top of the standard ones, read at the next scan (nothing is read now); refused when it isn't a folder or is a standard one, and under automation roots, since its plugin files would be loaded as native code; kept per user → {format, folders: [path], saved}",
            always,
            |e, p| warned(e, p, |e, p| folder(e, p, true))
        ),
        cmd!(
            query "plugins.remove_folder",
            "Remove Plugin Folder",
            [],
            None,
            "{format: clap|vst3, path} — stop scanning an added folder; its plugins and failures leave the list now, with nothing read; refused while a scan runs in the background → {format, folders: [path], saved}",
            always,
            |e, p| warned(e, p, |e, p| folder(e, p, false))
        ),
        cmd!(
            query "plugins.set_view",
            "Set Plugin List View",
            [],
            None,
            "{setting: slot_group|slot_view, value} — how the slot panel lists plugins: slot_group category (default), maker or az; slot_view list (default) or grid; kept per user → {setting, value, saved}",
            always,
            |e, p| warned(e, p, set_view)
        ),
        cmd!(
            query "plugins.scan",
            "Scan Plugins",
            [],
            None,
            "{mode?: new|all, plugin?, file?, background?: bool} — new (default) reads only plugin files that are new or changed, all reads every file again, plugin reads that plugin's file again, file reads again a file a scan couldn't load (a path from plugins.list failures); switched-off formats are skipped; loads plugin binaries, so it can take a while; a scan by mode also reads the system's list of Audio Units again (they have no files: new counts the ones not listed before, all every one); background: true (not under automation roots) replies {started: true} at once and scans in helper processes (plugins.scan_status says how far it got and what it read), or, where there are none, scans before replying (a format switched off after that is still read by the scan that started); refused while a scan runs in the background → {scanned: plugins in the files scanned, and the Audio Units counted, files: files scanned (mode only; a file kept from an earlier scan isn't counted), failures: of those files, the ones that couldn't be loaded (plugins.list failures has every one on record), reason?: why the one file named couldn't be}",
            always,
            |e, p| warned(e, p, scan)
        ),
        cmd!(
            query "plugins.scan_status",
            "Plugin Scan Status",
            [],
            None,
            "{} — the scan plugins.scan {background: true} started → {running, done: files handled, total: files to handle (0 until the folders are listed), finished: background scans finished since the start, last: {mode: new|all|file, scanned, files, failures, reason?: why the one file couldn't be loaded (left out under automation roots), incomplete: a format's scan ended without a result} or null}",
            always,
            |e, _| Ok(scan_status(e))
        ),
        cmd!(
            query "plugins.set_thumbnail",
            "Set Plugin Thumbnail",
            [],
            None,
            "{plugin, file} — the picture the Plugin Browser and slot panel grids show for the plugin: reads the PNG at file (a capture of the plugin's window, or any picture), scales it to fit 320x200 and keeps it in the settings folder, replacing the old one; kept per user and on this machine only → {plugin, thumbnail: path}",
            always,
            |e, p| warned(e, p, |e, p| thumbnail(e, p, true))
        ),
        cmd!(
            query "plugins.clear_thumbnail",
            "Clear Plugin Thumbnail",
            [],
            None,
            "{plugin} — the grids go back to the plugin's coloured tile → {plugin, cleared: bool}",
            always,
            |e, p| warned(e, p, |e, p| thumbnail(e, p, false))
        ),
        cmd!(
            query "plugins.mark_seen",
            "Mark Plugins Seen",
            [],
            None,
            "{plugins?: [id]} — clears the new mark (every listed plugin without plugins); an id must be one plugins.list gives (or a hosted one no scan has listed yet); kept per user → {count: plugins newly marked seen, saved}",
            always,
            |e, p| warned(e, p, mark_seen)
        ),
        cmd!(
            query "plugins.last_crash",
            "Plugins Active At Last Crash",
            [],
            None,
            "{} → {plugins: [{plugin, format, action: load|set_up|restore_state|save_state|open_window|close_window|callback, switched_off}], playing, all_switched_off} — what plugins were being asked to do when an earlier run of the desktop app ended without quitting, found when this one started; empty after a normal exit, in the command-line tools, when the app runs without saved settings, and for a crash in between those actions; playing is the name of the session whose audio ran through installed plugins then, null when none did (which plugin it was isn't known, and closing the app by force leaves it too); all_switched_off says that every installed plugin is kept off because of that; what is switched off isn't loaded in this run (plugins.load_again loads it); refused under automation roots, since an earlier run may have been on a session outside them",
            always,
            last_crash
        ),
        cmd!(
            query "plugins.load_again",
            "Load Plugin Again After Crash",
            [],
            None,
            "{plugin?, format?} (as plugins.last_crash gives them; both or neither) — loads a plugin that is switched off in this run because an earlier one ended inside it or during playback, or without them every plugin that is; the open session gets them back with their settings, and they may end the app again → {plugin, format}, or {all: true}; after a crash during playback the session's last one brings every other installed plugin back too, and the reply has both; an error when it isn't switched off; refused under automation roots, since it may end the app with unsaved work",
            always,
            |e, p| load_again(e, p)
        ),
    ]
}

/// Whether the caller is an agent held to folders, not the person (whose own control channel only refuses network paths).
fn held_to_folders() -> bool {
    crate::file_access::current().is_some_and(|roots| !roots.is_local())
}

/// What plugins were active at an earlier run's crash. That run may have been on a session outside a caller's roots, so
/// only a caller held to no folders (the person at the keyboard, or on their own `--control` channel) is told; the list
/// is the whole profile's, not the open session's.
fn last_crash(e: &mut Engine, _p: &Value) -> Result<Value> {
    if held_to_folders() {
        return Err(bad(
            "plugins.last_crash",
            "not available under automation roots: it tells what an earlier run was doing, which may have been on a session outside them",
        ));
    }
    let one = |n: &plugin_activity::Note| {
        let off = plugin_activity::is_held(&n.format, &n.plugin);
        json!({"plugin": n.plugin, "format": n.format, "action": n.action, "switched_off": off})
    };
    Ok(json!({
        "plugins": e.plugin_crashes.iter().map(one).collect::<Vec<_>>(),
        "playing": e.crashed_playing,
        "all_switched_off": plugin_activity::all_held()
    }))
}

/// Loads a switched-off plugin again. It may end the app once more, with the person's unsaved work, so an agent held to
/// folders can't.
fn load_again(e: &Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "plugins.load_again";
    if held_to_folders() {
        return Err(bad(
            CMD,
            "not available under automation roots: a plugin that may have ended SoundCraft is only loaded again by the person, with Load It Anyway",
        ));
    }
    if ["plugin", "format"].iter().all(|k| p.get(k).is_none_or(Value::is_null)) {
        return if plugin_activity::release_all() { Ok(json!({"all": true})) } else { Err(bad(CMD, "no plugin is switched off")) };
    }
    let plugin = str_param(p, "plugin").ok_or_else(|| bad(CMD, "`plugin` required"))?;
    let format = str_param(p, "format").ok_or_else(|| bad(CMD, "`format` required"))?;
    if !plugin_activity::release(format, plugin) {
        return Err(bad(CMD, format!("`{plugin}` ({format}) isn't switched off")));
    }
    // With the session's last one back, the plugins it doesn't use have no reason to stay off. A session without any,
    // like the empty one while the question after a crash is up, says nothing about the others.
    let all = super::clap::has_all_back(e.session()) && plugin_activity::end_hold_all();
    let mut reply = json!({"plugin": plugin, "format": format});
    if all {
        reply["all"] = json!(true);
    }
    Ok(reply)
}

const FORMATS: [Format; 3] = [Format::Clap, Format::Vst3, Format::Au];

/// Reads the system's list of Audio Units again and counts what the scan took in: every unit with `all` or when no
/// list had been made yet, otherwise the units that weren't listed before. Listing loads no plugin.
fn audio_units_taken_in(all: bool) -> usize {
    let known: std::collections::HashSet<String> = if all || soundcraft_au_host::listings() == 0 {
        std::collections::HashSet::new()
    } else {
        soundcraft_au_host::scan().into_iter().map(|d| d.id).collect()
    };
    soundcraft_au_host::rescan().iter().filter(|d| !known.contains(&d.id)).count()
}

/// Does this build have the format's plugins? Audio Units are macOS only, and the web build hosts no CLAP or VST3.
fn available(format: Format) -> bool {
    match format {
        Format::Builtin => true,
        Format::Au => cfg!(target_os = "macos"),
        Format::Clap | Format::Vst3 => !cfg!(target_arch = "wasm32"),
    }
}

/// Runs a plugin command and returns, in `warnings`, what it reported to the user meanwhile (a settings file that
/// couldn't be read or saved), so an automation client that never sees the message queue learns it too.
fn warned(e: &mut Engine, p: &Value, f: impl FnOnce(&mut Engine, &Value) -> Result<Value>) -> Result<Value> {
    let before = e.messages_total();
    let result = f(e, p);
    let new = usize::try_from(e.messages_total().saturating_sub(before)).unwrap_or(usize::MAX);
    let warnings = e.messages_since(before).to_vec();
    // A refused call still says what it found on the way (a settings file moved aside, and where to).
    let mut v = match result {
        Ok(v) => v,
        Err(crate::EngineError::BadParams(id, why)) if !warnings.is_empty() => {
            return Err(crate::EngineError::BadParams(id, format!("{why} (meanwhile: {})", warnings.join("; "))));
        }
        Err(err) => return Err(err),
    };
    v["warnings"] = json!(warnings);
    if new > warnings.len() {
        v["warnings_dropped"] = json!(new - warnings.len());
    }
    Ok(v)
}

/// The settings marks in force, after taking the file's (and noting why it couldn't be read).
fn marks_now(e: &mut Engine) -> plugin_catalog::SavedMarks {
    marks_for_call(e).0
}

/// [`marks_now`] for this call, and whether it could read the settings folder. A call the automation roots keep out
/// of it sees no saved marks, while the engine keeps (and the hosts keep using) the marks it holds for everyone else.
fn marks_for_call(e: &mut Engine) -> (plugin_catalog::SavedMarks, bool) {
    let (note, readable) = e.plugin_marks.refresh(false);
    if let Some(note) = note {
        e.message(note);
    }
    // The hosts search the folders last read, even when this call can't read the file: a folder list out of its reach
    // isn't an empty one (each folder is still walked only where the caller's roots allow).
    plugin_catalog::sync_hosts(&e.plugin_marks.in_force());
    (e.plugin_marks.current_as(readable), readable)
}

fn format_param(id: &str, p: &Value, allowed: &[Format]) -> Result<Format> {
    let f = str_param(p, "format").ok_or_else(|| bad(id, "`format` required"))?;
    Format::parse(f).filter(|f| allowed.contains(f)).ok_or_else(|| {
        let names: Vec<&str> = allowed.iter().map(|f| f.id()).collect();
        bad(id, format!("unknown format `{f}` ({})", names.join(", ")))
    })
}

/// Puts an inserted plugin first in the Recent list. The insert stands either way; a save that fails is said (with a
/// settings folder: without one, keeping the list for the run is the intent) and kept for the next save. The
/// warning comes back for the insert's reply too, so a client that reads only replies is told.
pub(crate) fn note_recent(e: &mut Engine, id: &str) -> Option<String> {
    match e.plugin_marks.note_recent(id) {
        Err(why) if e.plugin_marks.has_dir() => {
            let warning = format!("plugin recent list not saved: {why}");
            e.message(warning.clone());
            Some(warning)
        }
        _ => None,
    }
}

/// Reports a change that couldn't be saved, when there is a settings folder to save to; says whether it was saved.
fn note_unsaved(e: &mut Engine, saved: &std::result::Result<(), String>) -> bool {
    match saved {
        Ok(()) => true,
        Err(why) => {
            if e.plugin_marks.has_dir() {
                e.message(format!("plugin settings not saved: {why}"));
            }
            false
        }
    }
}

fn settings(e: &mut Engine, _p: &Value) -> Result<Value> {
    // As this call may read them: one kept out of the settings folder never hears the file's settings are saved.
    let (marks, readable) = marks_for_call(e);
    let saved = e.plugin_marks.saved_as(readable);
    let formats: Vec<Value> = FORMATS
        .into_iter()
        .map(|f| {
            let standard = match f {
                Format::Clap => soundcraft_clap_host::search_dirs().0,
                Format::Vst3 => soundcraft_vst3_host::search_dirs().0,
                _ => Vec::new(),
            };
            let path = |p: &std::path::PathBuf| p.display().to_string();
            json!({"format": f.id(), "on": marks.format_on(f), "available": available(f), "standard": standard.iter().map(path).collect::<Vec<_>>(), "folders": marks.folders(f).iter().map(path).collect::<Vec<_>>()})
        })
        .collect();
    let views: serde_json::Map<String, Value> =
        plugin_catalog::VIEW_SETTINGS.iter().filter_map(|(s, _)| marks.view(s).map(|v| ((*s).to_string(), json!(v)))).collect();
    Ok(json!({"formats": formats, "views": views, "saved": saved}))
}

fn set_view(e: &mut Engine, p: &Value) -> Result<Value> {
    const ID: &str = "plugins.set_view";
    let setting = str_param(p, "setting").ok_or_else(|| bad(ID, "`setting` required (slot_group or slot_view)"))?;
    let (setting, values) = plugin_catalog::VIEW_SETTINGS
        .iter()
        .find(|(s, _)| *s == setting)
        .ok_or_else(|| bad(ID, format!("unknown setting `{setting}` (slot_group or slot_view)")))?;
    let value = str_param(p, "value").ok_or_else(|| bad(ID, "`value` required"))?;
    if !values.contains(&value) {
        return Err(bad(ID, format!("`{setting}` takes {}", values.join(", "))));
    }
    marks_now(e);
    // One value per setting: the chosen one on and the others off, in one save.
    let changes: Vec<(String, bool)> = values.iter().map(|v| (format!("{setting}={v}"), *v == value)).collect();
    let saved = e.plugin_marks.set_changes(Mark::View, &changes);
    let saved = note_unsaved(e, &saved.or_else(|w| if w.is_empty() { Ok(()) } else { Err(w) }));
    Ok(json!({"setting": setting, "value": e.plugin_marks.current().view(setting), "saved": saved}))
}

fn set_format(e: &mut Engine, p: &Value) -> Result<Value> {
    const ID: &str = "plugins.set_format";
    let format = format_param(ID, p, &FORMATS)?;
    if !available(format) {
        return Err(bad(ID, format!("{} plugins aren't available in this build of SoundCraft", format.id())));
    }
    let on = match p.get("on") {
        None | Some(Value::Null) => None,
        Some(v) => Some(v.as_bool().ok_or_else(|| bad(ID, "`on` must be true or false"))?),
    };
    marks_now(e);
    let (off, saved) = match e.plugin_marks.set(Mark::FormatOff, format.id(), on.map(|on| !on), true) {
        SetOutcome::Done { value, saved } => (value, saved),
        SetOutcome::Refused => return Err(bad(ID, "refused")),
    };
    let saved = note_unsaved(e, &saved);
    Ok(json!({"format": format.id(), "on": !off, "saved": saved}))
}

fn folder(e: &mut Engine, p: &Value, add: bool) -> Result<Value> {
    let id = if add { "plugins.add_folder" } else { "plugins.remove_folder" };
    let format = format_param(id, p, &[Format::Clap, Format::Vst3])?;
    if !add {
        not_while_scanning(e, id, &[format])?;
    }
    // Taken exactly as given (a name may end in a space); only a blank one is refused.
    let given = str_param(p, "path").filter(|s| !s.trim().is_empty()).ok_or_else(|| bad(id, "`path` required"))?;
    // Kept as the absolute folder it names now, so a later run from another working folder finds the same one.
    let absolute = std::path::absolute(given).map_or_else(|_| given.to_string(), |a| a.display().to_string());
    if add {
        // A folder added here is scanned, and each plugin file in it loaded as native code that no root binds, by this
        // caller and by the desktop's own scans after it: only the person at the keyboard chooses such a folder.
        if crate::file_access::current().is_some() {
            return Err(bad(id, "a folder to scan can't be added under automation roots: it would load plugin code from outside them"));
        }
        if !crate::io::folder_found(&absolute) {
            return Err(bad(id, format!("`{given}` is not a folder")));
        }
        // A standard folder is searched already, unchecked, as a fixed location; saved as the user's, it would read
        // as one of theirs that the roots confine, which it isn't.
        let standard = match format {
            Format::Clap => soundcraft_clap_host::search_dirs().0,
            _ => soundcraft_vst3_host::search_dirs().0,
        };
        if names_a_standard_folder(std::path::Path::new(&absolute), &standard) {
            return Err(bad(id, format!("`{given}` is a standard {} folder, searched already", format.id())));
        }
    }
    let (marks, readable) = marks_for_call(e);
    // Removed by the path as kept, whether it was given as kept or as the folder it names (gone or not).
    let path = if !add && marks.folders(format).iter().any(|f| f.as_os_str() == given) { given.to_string() } else { absolute };
    let key = format!("{}:{path}", format.id());
    let saved = match e.plugin_marks.set(Mark::Folder, &key, Some(add), true) {
        SetOutcome::Done { saved, .. } => saved,
        SetOutcome::Refused => return Err(bad(id, "refused")),
    };
    let saved = note_unsaved(e, &saved);
    let policy = e.plugin_marks.in_force();
    plugin_catalog::sync_hosts(&policy);
    // Folder settings alone never read or load a plugin file: an added folder's plugins come in at the next scan, and
    // a removed one's leave the list now, which needs no reads.
    if !add {
        match format {
            Format::Clap => soundcraft_clap_host::forget_unsearched(),
            _ => soundcraft_vst3_host::forget_unsearched(),
        }
        e.plugin_marks.touch();
    }
    // The reply lists the folders as this call may see them, as `plugins.settings` would: never saved ones it can't read.
    let folders: Vec<String> = e.plugin_marks.current_as(readable).folders(format).iter().map(|p| p.display().to_string()).collect();
    Ok(json!({"format": format.id(), "folders": folders, "saved": saved}))
}

/// Whether `folder` is one of the `standard` folders however either is spelled: relative (a relative `CLAP_PATH`
/// entry is reported as given), with `.` or `..` parts, or through a link. Both are compared as the folder they name.
fn names_a_standard_folder(folder: &std::path::Path, standard: &[std::path::PathBuf]) -> bool {
    let named = |p: &std::path::Path| crate::io::file_key(&std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf()));
    let folder = named(folder);
    standard.iter().any(|d| named(d) == folder)
}

fn scan(e: &mut Engine, p: &Value) -> Result<Value> {
    const ID: &str = "plugins.scan";
    // Left out (or null), a selector picks nothing; given, it must be a string: a mistyped one never falls back to
    // a scan of everything.
    let named = |key: &str| match p.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v.as_str().map(Some).ok_or_else(|| bad(ID, format!("`{key}` must be a string"))),
    };
    let (file, plugin, mode) = (named("file")?, named("plugin")?, named("mode")?);
    // Checked whatever else is given: a mistyped mode is never ignored.
    let all = match mode.unwrap_or("new") {
        "new" => false,
        "all" => true,
        m => return Err(bad(ID, format!("unknown mode `{m}` (new or all)"))),
    };
    let background = match p.get("background") {
        None | Some(Value::Null) => false,
        Some(v) => v.as_bool().ok_or_else(|| bad(ID, "`background` must be true or false"))?,
    };
    let marks = marks_now(e);
    // What runs follows the switches last read, even for a call that can't read them (it never sees them).
    let policy = e.plugin_marks.in_force();
    let (clap_on, vst3_on) = (policy.format_on(Format::Clap), policy.format_on(Format::Vst3));
    // A background scan waits for a menu's scan on its own thread, so only another one it would follow stops it.
    let waits_for = if background { Vec::new() } else { scanned_formats(&policy) };
    not_while_scanning(e, ID, &waits_for)?;
    if let Some(file) = file {
        // Only a file a scan already tried: the command loads what it reads, so it takes no other path.
        // Named as plugins.list shows it, which turns a name that isn't valid text into its lossy spelling: two files
        // that share one spelling can't be told apart by it, so the call is refused rather than taking the first.
        let mut named: Vec<(Format, std::path::PathBuf)> =
            [(Format::Clap, soundcraft_clap_host::scan_failures()), (Format::Vst3, soundcraft_vst3_host::scan_failures())]
                .into_iter()
                .filter(|(f, _)| policy.format_on(*f))
                .flat_map(|(f, list)| list.into_iter().filter(|(path, _)| path.display().to_string() == file).map(move |(path, _)| (f, path)))
                .collect();
        if named.len() > 1 {
            return Err(bad(ID, format!("`{file}` names more than one file a scan couldn't load, as their names aren't valid text")));
        }
        let (format, path) = named.pop().ok_or_else(|| bad(ID, format!("`{file}` isn't a file a scan couldn't load (plugins.list failures)")))?;
        return rescan(e, ID, format, &path, background);
    }
    if let Some(plugin) = plugin {
        let entry = plugin_catalog::entries(false)
            .into_iter()
            .find(|x| x.id == plugin)
            .ok_or_else(|| bad(ID, format!("unknown plugin `{plugin}` (plugins.list)")))?;
        if !policy.format_on(entry.format) {
            // Named only to a call that can read the switch: one that can't (it sees the format on) is told no more
            // than that the plugin can't be rescanned now.
            if marks.format_on(entry.format) {
                return Err(bad(ID, format!("`{plugin}` isn't available for rescanning")));
            }
            return Err(bad(ID, format!("`{plugin}` is a {} plugin, and that format is switched off (plugins.set_format)", entry.format.id())));
        }
        // The host's own path, not the listed text (a file name that isn't valid text reads back as another one).
        let path = match entry.format {
            Format::Clap => soundcraft_clap_host::cached().and_then(|l| l.into_iter().find(|d| d.id == plugin)).map(|d| d.path),
            Format::Vst3 => soundcraft_vst3_host::cached().and_then(|l| l.into_iter().find(|d| d.id == plugin)).map(|d| d.path),
            _ => None,
        }
        .ok_or_else(|| bad(ID, format!("`{plugin}` has no file to scan (built-in plugins and Audio Units)")))?;
        return rescan(e, ID, entry.format, &path, background);
    }
    if background && let Some(why) = e.plugin_scan_blocked() {
        return Err(bad(ID, why.reason()));
    }
    let started = background && (clap_on || vst3_on) && e.plugin_scan.start(all, clap_on, vst3_on).map_err(|why| bad(ID, why))?;
    if background && !started {
        // It scans here after all, and would wait.
        not_while_scanning(e, ID, &scanned_formats(&policy))?;
    }
    // Only now: a refused scan changes nothing.
    e.plugin_marks.touch();
    // Reading the system's list of Audio Units loads none of them, so it is done here, also for a background scan.
    let units = if policy.format_on(Format::Au) && available(Format::Au) { audio_units_taken_in(all) } else { 0 };
    if started {
        e.plugin_scan.count_units(units);
        return Ok(json!({"started": true}));
    }
    // What this scan took in, not the whole catalog: a scan for new plugins that finds nothing new takes in nothing.
    let mode = if all { ScanMode::All } else { ScanMode::New };
    let mut took = PluginScanResult { mode, scanned: units, ..Default::default() };
    if clap_on {
        let read = soundcraft_clap_host::scan_reporting(all);
        took.add(read.files, read.plugins, read.failures);
    }
    if vst3_on {
        let read = soundcraft_vst3_host::scan_reporting(all);
        took.add(read.files, read.plugins, read.failures);
    }
    // Of this scan's files, not every failure on record (plugins.list failures): the ones an earlier scan found and
    // this one kept as they were weren't tried.
    let reply = json!({"scanned": took.scanned, "files": took.files, "failures": took.failures});
    if background {
        // Over already: plugins.scan_status gives it as it gives a scan that ran on.
        e.plugin_scan.finish(took);
    }
    Ok(reply)
}

/// Reads one plugin file again, here or with `background` on its host's own thread.
fn rescan(e: &mut Engine, id: &str, format: Format, path: &std::path::Path, background: bool) -> Result<Value> {
    if background && let Some(why) = e.plugin_scan_blocked() {
        return Err(bad(id, why.reason()));
    }
    let started = background && e.plugin_scan.start_file(format, path).map_err(|why| bad(id, why))?;
    if background && !started {
        // It is read here after all, and would wait.
        not_while_scanning(e, id, &[format])?;
    }
    // Only now: a refused scan changes nothing.
    e.plugin_marks.touch();
    if started {
        return Ok(json!({"started": true}));
    }
    let read = rescan_one(format, path);
    let mut reply = match &read {
        Ok(n) => json!({"scanned": n, "failures": 0}),
        Err(_) => json!({"scanned": 0, "failures": 1}),
    };
    if let Err(why) = &read {
        reply["reason"] = json!(why);
    }
    if background {
        let (scanned, failures) = (read.as_ref().copied().unwrap_or_default(), usize::from(read.is_err()));
        e.plugin_scan.finish(PluginScanResult { mode: ScanMode::File, scanned, files: 1, failures, incomplete: false, reason: read.err() });
    }
    Ok(reply)
}

/// Where the background scan is, with why its file couldn't be loaded for a caller that may read any file: the reason
/// names the file, which may lie in a folder the settings replies leave out for others.
fn scan_status(e: &mut Engine) -> Value {
    let status = e.plugin_scan_status();
    let mut v = json!(status);
    if let Some(why) = status.last.and_then(|l| l.reason)
        && crate::file_access::current().is_none()
    {
        v["last"]["reason"] = json!(why);
    }
    v
}

/// The hosted formats a scan reads: those switched on.
fn scanned_formats(marks: &plugin_catalog::SavedMarks) -> Vec<Format> {
    [Format::Clap, Format::Vst3].into_iter().filter(|f| marks.format_on(*f)).collect()
}

/// Refuses what would wait for a running scan (another scan, dropping a folder's plugins): the window would stop until
/// it ends. `formats`: the hosts the command would wait for, whose scans the plugin menus start without the engine.
pub(super) fn not_while_scanning(e: &mut Engine, id: &str, formats: &[Format]) -> Result<()> {
    let scanning = |f: &Format| match f {
        Format::Clap => soundcraft_clap_host::scan_running(),
        Format::Vst3 => soundcraft_vst3_host::scan_running(),
        _ => false,
    };
    if e.plugin_scan_status().running || formats.iter().any(scanning) {
        return Err(bad(id, "a plugin scan is running (plugins.scan_status): try again when it ends"));
    }
    Ok(())
}

fn mark_seen(e: &mut Engine, p: &Value) -> Result<Value> {
    const ID: &str = "plugins.mark_seen";
    let marks = marks_now(e);
    let ids: Vec<String> = match p.get("plugins") {
        None | Some(Value::Null) => plugin_catalog::entries(false)
            .into_iter()
            .filter(|x| matches!(x.format, Format::Clap | Format::Vst3 | Format::Au) && !marks.is_seen(&x.id))
            .map(|x| x.id)
            .collect(),
        Some(Value::Array(a)) => {
            let ids: Vec<String> =
                a.iter().map(|v| v.as_str().map(str::to_string).ok_or_else(|| bad(ID, "`plugins` must list ids"))).collect::<Result<_>>()?;
            // Checked as a favorite is: a plugin the catalog knows, or a hosted one no scan has listed yet. The scans
            // are taken once for the whole list.
            let known = plugin_catalog::KnownIds::now();
            if let Some(unknown) = ids.iter().find(|id| known.of(id) == Known::Unknown) {
                return Err(bad(ID, format!("unknown plugin `{unknown}` (plugins.list)")));
            }
            ids
        }
        Some(_) => return Err(bad(ID, "`plugins` must list ids")),
    };
    // Only the ones not seen yet, each once: with none, nothing is saved or counted as a change.
    let ids: Vec<String> = ids.into_iter().filter(|id| !marks.is_seen(id)).collect::<std::collections::BTreeSet<_>>().into_iter().collect();
    if ids.is_empty() {
        return Ok(json!({"count": 0, "saved": e.plugin_marks.saved()}));
    }
    let saved = e.plugin_marks.set_each(Mark::Seen, &ids, true);
    let saved = note_unsaved(e, &saved);
    Ok(json!({"count": ids.len(), "saved": saved}))
}

/// Read one plugin file again: how many plugins it holds, or why it couldn't be loaded.
fn rescan_one(format: Format, path: &std::path::Path) -> std::result::Result<usize, String> {
    match format {
        Format::Clap => soundcraft_clap_host::rescan_file(path).map_err(|e| e.to_string()),
        _ => soundcraft_vst3_host::rescan_file(path).map_err(|e| e.to_string()),
    }
}

/// The folders the user added that this call may not be told about: those in force for scans that the settings
/// replies leave out for it (a call kept out of the settings folder lists only the folders it added itself).
fn hidden_folders(e: &Engine, readable: bool) -> Vec<(Format, std::path::PathBuf)> {
    let (policy, visible) = (e.plugin_marks.in_force(), e.plugin_marks.current_as(readable));
    [Format::Clap, Format::Vst3]
        .into_iter()
        .flat_map(|f| {
            let shown = visible.folders(f);
            policy.folders(f).into_iter().filter(move |d| !shown.contains(d)).map(move |d| (f, d))
        })
        .collect()
}

/// Whether `path` of a `format` plugin file lies in one of the `hidden` folders.
fn in_hidden_folder(hidden: &[(Format, std::path::PathBuf)], format: Format, path: &std::path::Path) -> bool {
    hidden.iter().any(|(f, d)| *f == format && path.starts_with(d))
}

/// The files the switched-on hosts couldn't load, leaving out those in the `hidden` folders.
fn failures(marks: &plugin_catalog::SavedMarks, hidden: &[(Format, std::path::PathBuf)]) -> Vec<Value> {
    let mut out = Vec::new();
    for (format, list) in [(Format::Clap, soundcraft_clap_host::scan_failures()), (Format::Vst3, soundcraft_vst3_host::scan_failures())] {
        if marks.format_on(format) {
            out.extend(
                list.into_iter()
                    .filter(|(path, _)| !in_hidden_folder(hidden, format, path))
                    .map(|(path, reason)| json!({"format": format.id(), "path": path.display().to_string(), "reason": reason})),
            );
        }
    }
    out
}

fn list(e: &mut Engine, p: &Value) -> Result<Value> {
    const ID: &str = "plugins.list";
    // Left out (or null), a filter doesn't filter; given, it must be a string naming one.
    let named = |key: &str| match p.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v.as_str().map(Some).ok_or_else(|| bad(ID, format!("`{key}` must be a string"))),
    };
    let format = match named("format")? {
        Some(f) => Some(Format::parse(f).ok_or_else(|| bad(ID, format!("unknown format `{f}` (builtin, clap, vst3 or au)")))?),
        None => None,
    };
    let kind = match named("kind")? {
        Some(k) => Some(Kind::parse(k).ok_or_else(|| bad(ID, format!("unknown kind `{k}` (effect or instrument)")))?),
        None => None,
    };
    let lower = |key| named(key).map(|s| s.map(str::to_lowercase).filter(|s| !s.is_empty()));
    let (search, category, vendor) = (lower("search")?, lower("category")?, lower("vendor")?);
    // Left out (or null), a switch is off; given, it must be true or false.
    let flag = |key: &str| match p.get(key) {
        None | Some(Value::Null) => Ok(false),
        Some(v) => v.as_bool().ok_or_else(|| bad(ID, format!("`{key}` must be true or false"))),
    };
    let (favorites_only, hidden_only, every, scan) = (flag("favorites")?, flag("hidden")?, flag("all")?, flag("scan")?);
    let recent_only = flag("recent")?;
    let (marks, readable) = &marks_for_call(e);
    let saved = e.plugin_marks.saved_as(*readable);
    let policy = e.plugin_marks.in_force();
    if scan {
        not_while_scanning(e, ID, &scanned_formats(&policy))?;
    }
    let hidden_folders = hidden_folders(e, *readable);
    let entries = plugin_catalog::entries_with(scan, every, |f| policy.format_on(f));
    if scan {
        // What a scan found shows in open windows too.
        e.plugin_marks.touch();
    }
    let total = entries.len();
    let mut found: Vec<(bool, PluginEntry)> = entries
        .into_iter()
        .filter(|x| every || (marks.format_on(x.format) && marks.is_hidden(&x.id) == hidden_only))
        .filter(|x| !favorites_only || marks.is_favorite(&x.id))
        .filter(|x| format.is_none_or(|f| x.format == f) && kind.is_none_or(|k| x.kind == k))
        .filter(|x| category.as_deref().is_none_or(|c| x.category == c))
        .filter(|x| vendor.as_deref().is_none_or(|v| x.vendor.to_lowercase() == v))
        .filter(|x| search.as_deref().is_none_or(|s| [x.name.as_str(), x.vendor.as_str(), x.category].iter().any(|f| f.to_lowercase().contains(s))))
        .map(|x| (marks.is_favorite(&x.id), x))
        .collect();
    if recent_only {
        // The recently inserted ones only, newest first.
        let at = |id: &str| marks.recent().iter().position(|r| r == id);
        found.retain(|(_, x)| at(&x.id).is_some());
        found.sort_by_key(|(_, x)| at(&x.id));
    } else {
        // Favorites first, then by name; the id breaks ties so the order never changes between calls.
        found.sort_by(|(fa, a), (fb, b)| fb.cmp(fa).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())).then_with(|| a.id.cmp(&b.id)));
    }
    // Thumbnails are looked up only when the settings folder may be read here.
    let thumbs = e
        .plugin_marks
        .dir()
        .filter(|d| crate::file_access::check_read(crate::plugin_thumbnails::folder(d)).is_ok())
        .map(std::path::Path::to_path_buf);
    let plugins: Vec<Value> = found
        .into_iter()
        .map(|(favorite, x)| {
            let hidden = marks.is_hidden(&x.id);
            let status = if !marks.format_on(x.format) {
                "disabled"
            } else if x.format != Format::Builtin && !marks.is_seen(&x.id) {
                "new"
            } else {
                "scanned"
            };
            // A file in a folder the user added that this call isn't told about keeps its plugin listed, not its path.
            let x = PluginEntry { path: x.path.filter(|p| !in_hidden_folder(&hidden_folders, x.format, std::path::Path::new(p))), ..x };
            let mut v = json!(x);
            v["status"] = json!(status);
            v["favorite"] = json!(favorite);
            v["hidden"] = json!(hidden);
            if let Some(t) = thumbs.as_deref().and_then(|dir| crate::plugin_thumbnails::existing(dir, &x.id)) {
                v["thumbnail"] = json!(t.display().to_string());
            }
            v
        })
        .collect();
    Ok(json!({"plugins": plugins, "total": total, "failures": failures(marks, &hidden_folders), "saved": saved}))
}

/// Sets (`set`, from a picture file) or clears a plugin's thumbnail in the settings folder.
fn thumbnail(e: &mut Engine, p: &Value, set: bool) -> Result<Value> {
    let id = if set { "plugins.set_thumbnail" } else { "plugins.clear_thumbnail" };
    let plugin = str_param(p, "plugin").filter(|s| !s.is_empty()).ok_or_else(|| bad(id, "`plugin` required"))?.to_string();
    let dir = e
        .plugin_marks
        .dir()
        .map(std::path::Path::to_path_buf)
        .ok_or_else(|| bad(id, "there is no settings folder to keep thumbnails in (this run keeps no settings)"))?;
    if !set {
        let cleared = crate::plugin_thumbnails::clear(&dir, &plugin).map_err(|why| bad(id, why))?;
        if cleared {
            e.plugin_marks.touch();
        }
        return Ok(json!({"plugin": plugin, "cleared": cleared}));
    }
    let file = str_param(p, "file").filter(|s| !s.is_empty()).ok_or_else(|| bad(id, "`file` required"))?;
    known_plugin(id, &plugin)?;
    let picture = crate::plugin_thumbnails::import(std::path::Path::new(file)).map_err(|why| bad(id, why))?;
    let stored = keep_thumbnail(e, &dir, &plugin, &picture).map_err(|why| bad(id, why))?;
    Ok(json!({"plugin": plugin, "thumbnail": stored.display().to_string()}))
}

/// Only a plugin the catalog knows gets a picture; never scans or loads one.
fn known_plugin(id: &str, plugin: &str) -> Result<()> {
    if plugin_catalog::known(plugin) == Known::Unknown {
        return Err(bad(id, format!("unknown plugin `{plugin}` (plugins.list)")));
    }
    Ok(())
}

fn keep_thumbnail(
    e: &mut Engine,
    dir: &std::path::Path,
    plugin: &str,
    picture: &image::RgbaImage,
) -> std::result::Result<std::path::PathBuf, String> {
    let stored = crate::plugin_thumbnails::store(dir, plugin, picture)?;
    e.plugin_marks.touch();
    Ok(stored)
}

impl Engine {
    /// Keeps a picture already in memory (a capture of the plugin's window) as `plugin`'s thumbnail, as
    /// `plugins.set_thumbnail` does with a file: scaled to fit, written once, under the same write checks. The window's
    /// `ui.plugin_thumbnail` uses it, so a capture is never written anywhere but here.
    pub fn set_plugin_thumbnail(&mut self, plugin: &str, picture: &image::RgbaImage) -> std::result::Result<std::path::PathBuf, String> {
        const ID: &str = "plugins.set_thumbnail";
        known_plugin(ID, plugin).map_err(|e| e.to_string())?;
        let dir = self.plugin_marks.dir().map(std::path::Path::to_path_buf).ok_or("there is no settings folder to keep thumbnails in")?;
        keep_thumbnail(self, &dir, plugin, picture)
    }
}

/// Sets or toggles one mark and saves the marks when there is a settings folder. Marking needs a
/// plugin the engine knows; unmarking doesn't, so a plugin that has gone can still be cleared.
fn set_mark(e: &mut Engine, p: &Value, mark: Mark) -> Result<Value> {
    let (id, key) = if mark == Mark::Favorite { ("plugins.set_favorite", "favorite") } else { ("plugins.set_hidden", "hidden") };
    let plugin = str_param(p, "plugin").filter(|s| !s.is_empty()).ok_or_else(|| bad(id, "`plugin` required"))?.to_string();
    let value = match p.get("value") {
        None | Some(Value::Null) => None,
        Some(v) => Some(v.as_bool().ok_or_else(|| bad(id, "`value` must be true or false"))?),
    };
    let (_, readable) = marks_for_call(e);
    // A toggle is decided from the saved mark, which a call kept out of the settings folder may not see: it says
    // which way instead, so its answer reveals nothing and it never overrides a mark it can't read.
    if value.is_none() && !readable && e.plugin_marks.has_dir() {
        return Err(bad(id, "`value` (true or false) required: this call can't read the saved marks to toggle them"));
    }
    // Checked against the built-in plugins and the hosts' last scans only: marking never scans
    // or loads a plugin. A hosted plugin no scan has seen yet is taken by its id, and says so.
    let known = plugin_catalog::known(&plugin);
    let unknown = || bad(id, format!("unknown plugin `{plugin}` (plugins.list)"));
    if value == Some(true) && known == Known::Unknown {
        return Err(unknown());
    }
    let (value, saved) = match e.plugin_marks.set(mark, &plugin, value, known != Known::Unknown) {
        SetOutcome::Refused => return Err(unknown()),
        // Said for a favorite and a hidden plugin alike (without a settings folder, the result alone says it).
        SetOutcome::Done { value, saved } => (value, note_unsaved(e, &saved)),
    };
    Ok(json!({"plugin": plugin, key: value, "saved": saved, "checked": known == Known::Listed}))
}

#[cfg(test)]
mod tests {
    use crate::Engine;
    use serde_json::{Value, json};
    use std::path::PathBuf;

    fn ids(v: &Value) -> Vec<String> {
        v["plugins"].as_array().expect("plugins array").iter().map(|p| p["id"].as_str().unwrap_or_default().to_string()).collect()
    }

    fn list(e: &mut Engine, p: Value) -> Vec<String> {
        ids(&e.execute("plugins.list", &p).expect("plugins.list"))
    }

    /// A fresh folder for one test's settings.
    fn settings_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("sc-plugin-prefs-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    #[test]
    fn a_standard_folder_is_known_however_it_is_spelled() {
        let dir = std::fs::canonicalize(settings_dir("standard-spelling")).expect("canonical");
        let other = settings_dir("standard-spelling-other");
        // The same folder with `..` in it, wherever the temporary folder is.
        let dotted = dir.join("..").join(dir.file_name().expect("name"));
        assert!(super::names_a_standard_folder(&dir, std::slice::from_ref(&dotted)), "{dotted:?}");
        assert!(!super::names_a_standard_folder(&other, &[dotted]), "another folder stays addable");
        // A folder as a path relative to the working folder (how a relative `CLAP_PATH` entry is reported): made
        // inside the working folder, so it is on the same drive as the path is read against.
        let cwd = std::env::current_dir().expect("cwd");
        let near = cwd.join(format!("sc-standard-spelling-{}", std::process::id()));
        std::fs::create_dir_all(&near).expect("folder");
        let near = std::fs::canonicalize(&near).expect("canonical");
        let up = cwd.components().filter(|c| matches!(c, std::path::Component::Normal(_))).count();
        let mut relative = PathBuf::new();
        (0..up).for_each(|_| relative.push(".."));
        near.components().filter(|c| matches!(c, std::path::Component::Normal(_))).for_each(|c| relative.push(c));
        let named = super::names_a_standard_folder(&near, std::slice::from_ref(&relative));
        let elsewhere = super::names_a_standard_folder(&other, &[relative.clone()]);
        let _ = std::fs::remove_dir_all(&near);
        assert!(named, "{relative:?}");
        assert!(!elsewhere, "another folder stays addable");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&other);
    }

    #[test]
    fn lists_built_in_plugins_with_their_details() {
        let mut e = Engine::default();
        let v = e.execute("plugins.list", &json!({})).unwrap();
        let comp = v["plugins"].as_array().unwrap().iter().find(|p| p["id"] == "compressor").expect("compressor listed").clone();
        assert_eq!(comp["format"], "builtin");
        assert_eq!(comp["kind"], "effect");
        assert_eq!(comp["category"], "dynamics");
        assert!(!comp["name"].as_str().unwrap_or_default().is_empty());
        assert!(list(&mut e, json!({})).contains(&"sampler".to_string()), "instruments are listed too");
    }

    #[test]
    fn filters_narrow_and_combine() {
        let mut e = Engine::default();
        let all = list(&mut e, json!({}));
        let instruments = list(&mut e, json!({"kind": "instrument"}));
        let effects = list(&mut e, json!({"kind": "effect"}));
        assert!(!instruments.is_empty() && !effects.is_empty());
        assert!(instruments.iter().all(|i| !effects.contains(i)), "a plugin is an effect or an instrument");
        assert_eq!(instruments.len() + effects.len(), all.len());
        let reverbs = list(&mut e, json!({"category": "reverb"}));
        assert!(reverbs.contains(&"room_reverb".to_string()) && !reverbs.contains(&"compressor".to_string()));
        // Search is case-insensitive, and a second filter only narrows it.
        let searched = list(&mut e, json!({"search": "REVERB"}));
        assert!(searched.contains(&"room_reverb".to_string()));
        let narrowed = list(&mut e, json!({"search": "reverb", "format": "clap"}));
        assert!(narrowed.iter().all(|i| searched.contains(i)) && !narrowed.contains(&"room_reverb".to_string()));
    }

    #[test]
    fn unknown_filter_values_are_errors_not_empty_lists() {
        let mut e = Engine::default();
        assert!(e.execute("plugins.list", &json!({"format": "vst9"})).is_err());
        assert!(e.execute("plugins.list", &json!({"kind": "both"})).is_err());
    }

    #[test]
    fn favorites_come_first_and_can_be_listed_alone() {
        let mut e = Engine::default();
        let before = list(&mut e, json!({}));
        let last = before.last().expect("plugins").clone();
        let r = e.execute("plugins.set_favorite", &json!({"plugin": last, "value": true})).unwrap();
        assert_eq!(r["favorite"], true);
        let after = list(&mut e, json!({}));
        assert_eq!(after.first(), Some(&last), "a favorite leads the list");
        assert_eq!(list(&mut e, json!({"favorites": true})), vec![last.clone()]);
        // Without value it toggles back.
        let r = e.execute("plugins.set_favorite", &json!({"plugin": last})).unwrap();
        assert_eq!(r["favorite"], false);
        assert!(list(&mut e, json!({"favorites": true})).is_empty());
    }

    #[test]
    fn hidden_plugins_leave_the_list_but_can_be_listed_and_shown_again() {
        let mut e = Engine::default();
        e.execute("plugins.set_hidden", &json!({"plugin": "compressor", "value": true})).unwrap();
        assert!(!list(&mut e, json!({})).contains(&"compressor".to_string()));
        assert_eq!(list(&mut e, json!({"hidden": true})), vec!["compressor".to_string()]);
        e.execute("plugins.set_hidden", &json!({"plugin": "compressor", "value": false})).unwrap();
        assert!(list(&mut e, json!({})).contains(&"compressor".to_string()));
    }

    #[test]
    fn marking_an_unknown_plugin_is_an_error() {
        let mut e = Engine::default();
        assert!(e.execute("plugins.set_favorite", &json!({"plugin": "no_such_plugin", "value": true})).is_err());
        assert!(e.execute("plugins.set_hidden", &json!({"plugin": "no_such_plugin", "value": true})).is_err());
        assert!(e.execute("plugins.set_favorite", &json!({})).is_err());
    }

    #[test]
    fn marks_leave_the_session_and_undo_alone() {
        let mut e = Engine::default();
        let rev = e.revision;
        e.execute("plugins.set_favorite", &json!({"plugin": "compressor", "value": true})).unwrap();
        e.execute("plugins.set_hidden", &json!({"plugin": "room_reverb", "value": true})).unwrap();
        assert!(!e.is_dirty());
        assert!(!e.can_undo());
        assert_eq!(e.revision, rev);
        assert!(e.journal.is_empty(), "a recorded macro never replays someone's favorites");
    }

    #[test]
    fn without_a_settings_folder_nothing_claims_to_be_saved() {
        let mut e = Engine::default();
        let r = e.execute("plugins.set_favorite", &json!({"plugin": "compressor", "value": true})).unwrap();
        assert_eq!(r["saved"], false);
        assert_eq!(e.execute("plugins.list", &json!({})).unwrap()["saved"], false);
    }

    #[test]
    fn marks_are_kept_per_user_across_engines() {
        let dir = settings_dir("keep");
        let mut a = Engine::default();
        a.set_settings_dir(&dir);
        let r = a.execute("plugins.set_favorite", &json!({"plugin": "compressor", "value": true})).unwrap();
        assert_eq!(r["saved"], true);
        a.execute("plugins.set_hidden", &json!({"plugin": "room_reverb", "value": true})).unwrap();
        // A new session in a new engine (another run of the app) finds the same marks.
        let mut b = Engine::default();
        b.set_settings_dir(&dir);
        assert_eq!(list(&mut b, json!({"favorites": true})), vec!["compressor".to_string()]);
        assert_eq!(list(&mut b, json!({"hidden": true})), vec!["room_reverb".to_string()]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_list_view_is_kept_per_user_and_holds_one_value() {
        let dir = settings_dir("views");
        let mut a = Engine::default();
        a.set_settings_dir(&dir);
        a.execute("plugins.set_view", &json!({"setting": "slot_group", "value": "maker"})).unwrap();
        a.execute("plugins.set_view", &json!({"setting": "slot_group", "value": "az"})).unwrap();
        a.execute("plugins.set_view", &json!({"setting": "slot_view", "value": "grid"})).unwrap();
        let mut b = Engine::default();
        b.set_settings_dir(&dir);
        let views = b.execute("plugins.settings", &json!({})).unwrap()["views"].clone();
        assert_eq!(views, json!({"slot_group": "az", "slot_view": "grid"}), "the last choice wins and survives a new run");
        assert!(b.execute("plugins.set_view", &json!({"setting": "slot_view", "value": "tiles"})).is_err());
        assert!(b.execute("plugins.set_view", &json!({"setting": "colour", "value": "grid"})).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn marks_of_a_plugin_missing_this_run_are_kept() {
        let dir = settings_dir("missing");
        std::fs::write(dir.join(crate::plugin_catalog::PREFS_FILE), r#"{"favorites": ["clap:gone.for.now"], "hidden": []}"#).unwrap();
        let mut e = Engine::default();
        e.set_settings_dir(&dir);
        e.execute("plugins.set_favorite", &json!({"plugin": "compressor", "value": true})).unwrap();
        let text = std::fs::read_to_string(dir.join(crate::plugin_catalog::PREFS_FILE)).unwrap();
        assert!(text.contains("clap:gone.for.now") && text.contains("compressor"));
        // And it can still be unmarked, though it isn't installed.
        assert!(e.execute("plugins.set_favorite", &json!({"plugin": "clap:gone.for.now", "value": false})).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_unreadable_file_starts_empty_and_is_kept_aside() {
        let dir = settings_dir("corrupt");
        let file = dir.join(crate::plugin_catalog::PREFS_FILE);
        std::fs::write(&file, "{not json").unwrap();
        let mut e = Engine::default();
        e.set_settings_dir(&dir);
        assert!(list(&mut e, json!({"favorites": true})).is_empty());
        assert!(e.messages.iter().any(|m| m.contains("plugin favorites")), "the user is told");
        e.execute("plugins.set_favorite", &json!({"plugin": "compressor", "value": true})).unwrap();
        let aside = std::fs::read_to_string(dir.join(format!("{}.unreadable", crate::plugin_catalog::PREFS_FILE))).unwrap();
        assert_eq!(aside, "{not json", "the old file isn't overwritten");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn marks_set_by_two_engines_at_once_both_survive() {
        // The app and the CLI (or an agent) each hold an engine on the same settings folder.
        let dir = settings_dir("two");
        let (mut app, mut cli) = (Engine::default(), Engine::default());
        app.set_settings_dir(&dir);
        cli.set_settings_dir(&dir);
        assert!(list(&mut app, json!({})).contains(&"compressor".to_string()), "the app has listed before the CLI writes");
        assert_eq!(cli.execute("plugins.set_favorite", &json!({"plugin": "compressor", "value": true})).unwrap()["saved"], true);
        assert_eq!(app.execute("plugins.set_hidden", &json!({"plugin": "room_reverb", "value": true})).unwrap()["saved"], true);
        // The app sees the CLI's favorite without restarting, and a fresh run sees both marks.
        assert_eq!(list(&mut app, json!({"favorites": true})), vec!["compressor".to_string()]);
        let mut later = Engine::default();
        later.set_settings_dir(&dir);
        assert_eq!(list(&mut later, json!({"favorites": true})), vec!["compressor".to_string()]);
        assert_eq!(list(&mut later, json!({"hidden": true})), vec!["room_reverb".to_string()]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn marks_outside_the_automation_roots_are_neither_read_nor_written() {
        use crate::file_access::{AutomationRoots, confine};
        let dir = settings_dir("outside");
        let agent = settings_dir("agent-folder");
        let file = dir.join(crate::plugin_catalog::PREFS_FILE);
        std::fs::write(&file, r#"{"favorites": ["compressor"]}"#).unwrap();
        let roots = AutomationRoots::new(&[agent.as_path()], &[agent.as_path()]).unwrap().unwrap();
        let mut e = Engine::default();
        e.set_settings_dir(&dir);
        confine(Some(&roots), || {
            let v = e.execute("plugins.list", &json!({"favorites": true})).unwrap();
            assert!(ids(&v).is_empty(), "the settings folder isn't read from inside the roots");
            assert_eq!(v["saved"], false);
            let r = e.execute("plugins.set_favorite", &json!({"plugin": "room_reverb", "value": true})).unwrap();
            assert_eq!(r["saved"], false, "kept for this run only");
            assert_eq!(list(&mut e, json!({"favorites": true})), vec!["room_reverb".to_string()]);
        });
        assert_eq!(std::fs::read_to_string(&file).unwrap(), r#"{"favorites": ["compressor"]}"#, "nothing written there");
        // A broken file isn't touched from inside the roots either.
        std::fs::write(&file, "{broken").unwrap();
        let mut fresh = Engine::default();
        fresh.set_settings_dir(&dir);
        confine(Some(&roots), || fresh.execute("plugins.list", &json!({})).unwrap());
        assert!(file.exists() && !dir.join(format!("{}.unreadable", crate::plugin_catalog::PREFS_FILE)).exists());
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&agent);
    }

    #[test]
    fn a_list_kept_out_of_the_settings_folder_leaves_the_engines_marks_as_they_were() {
        use crate::file_access::{AutomationRoots, confine};
        let dir = settings_dir("shared");
        let agent = settings_dir("shared-agent");
        let file = dir.join(crate::plugin_catalog::PREFS_FILE);
        std::fs::write(&file, r#"{"favorites": ["compressor"], "hidden": ["room_reverb"]}"#).unwrap();
        let mut e = Engine::default();
        e.set_settings_dir(&dir);
        // The open window reads them.
        assert_eq!(list(&mut e, json!({"favorites": true})), vec!["compressor".to_string()]);
        let roots = AutomationRoots::new(&[agent.as_path()], &[agent.as_path()]).unwrap().unwrap();
        confine(Some(&roots), || {
            let v = e.execute("plugins.list", &json!({"favorites": true})).unwrap();
            assert!(ids(&v).is_empty(), "the agent's call can't see them");
            assert_eq!(v["saved"], false, "and says so");
        });
        let marks = e.plugin_marks();
        assert!(marks.is_favorite("compressor") && marks.is_hidden("room_reverb"), "the engine still holds them for the window");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&agent);
    }

    /// A file that can't be used right now (another save holds the lock, so it isn't moved aside) leaves the settings
    /// last read in force for scans: a format the user switched off isn't scanned meanwhile.
    #[test]
    fn an_unusable_file_left_in_place_keeps_the_scan_settings() {
        use crate::plugin_catalog::{Format, PREFS_FILE};
        let dir = settings_dir("keep-scan-settings");
        let file = dir.join(PREFS_FILE);
        std::fs::write(&file, r#"{"formats_off": ["clap"]}"#).unwrap();
        let mut marks = crate::plugin_catalog::PluginMarks::new(&dir);
        let (note, readable) = marks.refresh(false);
        assert!(note.is_none() && readable);
        assert!(!marks.in_force().format_on(Format::Clap));
        std::fs::write(&file, "{broken").unwrap();
        let held = crate::io::try_lock_file(dir.join(crate::plugin_catalog::LOCK_FILE)).unwrap();
        assert!(held.is_some());
        let (note, readable) = marks.refresh(true);
        drop(held);
        assert!(note.is_some() && !readable, "the file is reported");
        assert!(file.exists(), "and left in place");
        assert!(!marks.in_force().format_on(Format::Clap), "the settings last read still steer scans");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_folder_that_refuses_writes_reports_unsaved_marks() {
        use crate::file_access::{AutomationRoots, confine};
        let dir = settings_dir("read-only");
        let roots = AutomationRoots::new(&[dir.as_path()], &[dir.as_path()]).unwrap().unwrap();
        let read_only = AutomationRoots::denying_writes_in(&roots, &dir);
        let mut e = Engine::default();
        e.set_settings_dir(&dir);
        confine(Some(&read_only), || {
            assert_eq!(e.execute("plugins.list", &json!({})).unwrap()["saved"], true, "nothing unsaved yet");
            let r = e.execute("plugins.set_favorite", &json!({"plugin": "compressor", "value": true})).unwrap();
            assert_eq!(r["saved"], false);
            let v = e.execute("plugins.list", &json!({"favorites": true})).unwrap();
            assert_eq!(ids(&v), vec!["compressor".to_string()], "the mark still works this run");
            assert_eq!(v["saved"], false, "the list doesn't claim it is on disk");
        });
        assert!(!dir.join(crate::plugin_catalog::PREFS_FILE).exists());
        let saved = e.execute("plugins.set_hidden", &json!({"plugin": "room_reverb", "value": true})).unwrap();
        assert_eq!(saved["saved"], true, "a later authorized settings change is saved");
        assert!(list(&mut e, json!({"favorites": true})).contains(&"compressor".to_string()), "the run-only mark remains visible in this engine");
        let mut later = Engine::default();
        later.set_settings_dir(&dir);
        assert!(list(&mut later, json!({"hidden": true})).contains(&"room_reverb".to_string()));
        assert!(list(&mut later, json!({"favorites": true})).is_empty(), "the denied run-only mark is never persisted by a later save");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_unreadable_settings_baseline_stays_run_only_after_later_saves() {
        use crate::file_access::{AutomationRoots, confine};
        let dir = settings_dir("transient-write");
        let prefs = dir.join(crate::plugin_catalog::PREFS_FILE);
        // A directory at the file path makes the first read/write fail without changing
        // automation roots or simulating access outside the user's settings folder.
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::create_dir(&prefs).unwrap();
        let mut e = Engine::default();
        e.set_settings_dir(&dir);
        let first = e.execute("plugins.set_favorite", &json!({"plugin": "compressor", "value": true})).unwrap();
        assert_eq!(first["saved"], false);
        assert!(list(&mut e, json!({"favorites": true})).contains(&"compressor".to_string()));

        std::fs::remove_dir(&prefs).unwrap();
        let roots = AutomationRoots::new(&[dir.as_path()], &[dir.as_path()]).unwrap().unwrap();
        let read_only = AutomationRoots::denying_writes_in(&roots, &dir);
        confine(Some(&read_only), || {
            let override_result = e.execute("plugins.set_favorite", &json!({"plugin": "compressor", "value": false})).unwrap();
            assert_eq!(override_result["saved"], false);
            assert!(
                !list(&mut e, json!({"favorites": true})).contains(&"compressor".to_string()),
                "the denied newer value controls this engine's view"
            );
        });
        let second = e.execute("plugins.set_hidden", &json!({"plugin": "room_reverb", "value": true})).unwrap();
        assert_eq!(second["saved"], true);
        assert!(!list(&mut e, json!({"favorites": true})).contains(&"compressor".to_string()), "the run-only override remains visible");
        let mut later = Engine::default();
        later.set_settings_dir(&dir);
        assert!(list(&mut later, json!({"favorites": true})).is_empty(), "unreadable settings never establish retry authority");
        assert!(list(&mut later, json!({"hidden": true})).contains(&"room_reverb".to_string()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_oversized_file_is_moved_aside_unread() {
        let dir = settings_dir("huge");
        let file = dir.join(crate::plugin_catalog::PREFS_FILE);
        // Sparse where the file system allows: its size, not its contents, is what's checked.
        let size = crate::plugin_catalog::MAX_PREFS_BYTES + 1;
        std::fs::File::create(&file).unwrap().set_len(size).unwrap();
        let mut e = Engine::default();
        e.set_settings_dir(&dir);
        assert!(list(&mut e, json!({"favorites": true})).is_empty());
        assert!(e.messages.iter().any(|m| m.contains("plugin favorites")), "the user is told");
        let aside = dir.join(format!("{}.unreadable", crate::plugin_catalog::PREFS_FILE));
        assert_eq!(std::fs::metadata(&aside).unwrap().len(), size, "kept aside whole");
        assert!(!file.exists(), "moved, not read and copied");
        let r = e.execute("plugins.set_favorite", &json!({"plugin": "compressor", "value": true})).unwrap();
        assert_eq!(r["saved"], true);
        assert!(std::fs::metadata(&file).unwrap().len() < size);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn two_threads_saving_at_once_keep_every_mark() {
        let dir = settings_dir("threads");
        let ids = list(&mut Engine::default(), json!({"kind": "effect"}));
        let (favorites, hidden): (Vec<String>, Vec<String>) = (ids[..6].to_vec(), ids[6..12].to_vec());
        let start = std::sync::Arc::new(std::sync::Barrier::new(2));
        let spawn = |command: &'static str, plugins: Vec<String>| {
            let (dir, start) = (dir.clone(), start.clone());
            std::thread::spawn(move || {
                let mut e = Engine::default();
                e.set_settings_dir(&dir);
                start.wait();
                for p in plugins {
                    let r = e.execute(command, &json!({"plugin": p, "value": true})).unwrap();
                    assert_eq!(r["saved"], true, "{r}");
                }
            })
        };
        let a = spawn("plugins.set_favorite", favorites.clone());
        let b = spawn("plugins.set_hidden", hidden.clone());
        a.join().unwrap();
        b.join().unwrap();
        let mut later = Engine::default();
        later.set_settings_dir(&dir);
        let mut got = list(&mut later, json!({"favorites": true}));
        got.sort();
        let mut want = favorites;
        want.sort();
        assert_eq!(got, want, "no favorite lost to the other thread's saves");
        let mut got = list(&mut later, json!({"hidden": true}));
        got.sort();
        let mut want = hidden;
        want.sort();
        assert_eq!(got, want, "no hidden plugin lost to the other thread's saves");
        // The lock file stays (its lock ended with each save); nothing half-written does.
        let mut left: Vec<_> = std::fs::read_dir(&dir).unwrap().filter_map(|e| e.ok()).map(|e| e.file_name()).collect();
        left.sort();
        let want = [crate::plugin_catalog::PREFS_FILE, crate::plugin_catalog::LOCK_FILE].map(std::ffi::OsString::from);
        assert_eq!(left, want, "no part files left behind");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn marks_inside_the_automation_roots_are_read_and_saved() {
        use crate::file_access::{AutomationRoots, confine};
        let dir = settings_dir("inside");
        let file = dir.join(crate::plugin_catalog::PREFS_FILE);
        std::fs::write(&file, r#"{"favorites": ["compressor"]}"#).unwrap();
        let roots = AutomationRoots::new(&[dir.as_path()], &[dir.as_path()]).unwrap().unwrap();
        let mut e = Engine::default();
        e.set_settings_dir(&dir);
        confine(Some(&roots), || {
            assert_eq!(list(&mut e, json!({"favorites": true})), vec!["compressor".to_string()]);
            let r = e.execute("plugins.set_hidden", &json!({"plugin": "room_reverb", "value": true})).unwrap();
            assert_eq!(r["saved"], true);
        });
        assert!(std::fs::read_to_string(&file).unwrap().contains("room_reverb"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn saved_is_false_after_a_failed_read() {
        use crate::file_access::{AutomationRoots, confine};
        let dir = settings_dir("bad-read");
        std::fs::write(dir.join(crate::plugin_catalog::PREFS_FILE), "{broken").unwrap();
        let roots = AutomationRoots::new(&[dir.as_path()], &[dir.as_path()]).unwrap().unwrap();
        // Readable but not writable, so the broken file can't even be moved aside.
        let read_only = AutomationRoots::denying_writes_in(&roots, &dir);
        let mut e = Engine::default();
        e.set_settings_dir(&dir);
        let v = confine(Some(&read_only), || e.execute("plugins.list", &json!({})).unwrap());
        assert_eq!(v["saved"], false);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_settings_file_that_fails_to_read_keeps_the_scan_settings_as_last_read() {
        use crate::plugin_catalog::{Format, PluginMarks};
        let dir = settings_dir("keep-in-force");
        let file = dir.join(crate::plugin_catalog::PREFS_FILE);
        std::fs::write(&file, r#"{"formats_off": ["clap"]}"#).unwrap();
        let mut marks = PluginMarks::new(&dir);
        assert!(marks.refresh(false).0.is_none());
        assert!(!marks.in_force().format_on(Format::Clap));
        std::fs::write(&file, "{broken").unwrap();
        assert!(marks.refresh(true).0.is_some());
        assert!(!marks.in_force().format_on(Format::Clap), "a turned-off format stays off while the file can't be read");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_audio_unit_is_marked_without_loading_it_and_says_unchecked() {
        // Audio Units have no cached list to check against, and marking never loads a plugin.
        let mut e = Engine::default();
        let r = e.execute("plugins.set_favorite", &json!({"plugin": "au:aufx:zzzz:zzzz", "value": true})).unwrap();
        assert_eq!(r["checked"], false);
        let r = e.execute("plugins.set_favorite", &json!({"plugin": "compressor", "value": true})).unwrap();
        assert_eq!(r["checked"], true);
    }

    #[test]
    fn hosted_ids_are_checked_against_the_last_scan_only() {
        use crate::plugin_catalog::{Known, known_in};
        let listed = ["clap:com.example.listed".to_string()];
        assert_eq!(known_in("compressor", None, None), Known::Listed);
        assert_eq!(known_in("no_such_built_in", None, None), Known::Unknown);
        // No scan yet: accepted unchecked, by id.
        assert_eq!(known_in("clap:com.example.any", None, None), Known::Unchecked);
        assert_eq!(known_in("vst3:00112233445566778899AABBCCDDEEFF", None, None), Known::Unchecked);
        // A scan lists it (even one that failed to start since): checked.
        assert_eq!(known_in("clap:com.example.listed", Some(&listed), None), Known::Listed);
        // A scan that doesn't list it: unknown.
        assert_eq!(known_in("clap:com.example.gone", Some(&listed), None), Known::Unknown);
    }

    /// Holds the save lock as another run would, until the returned file is dropped.
    fn held_lock(dir: &std::path::Path) -> std::fs::File {
        let file =
            std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).open(dir.join(crate::plugin_catalog::LOCK_FILE)).unwrap();
        file.try_lock().unwrap();
        file
    }

    #[test]
    fn a_save_waits_for_a_held_lock_then_keeps_its_mark_for_this_run() {
        let dir = settings_dir("held-lock");
        let held = held_lock(&dir);
        let mut e = Engine::default();
        e.set_settings_dir(&dir);
        let plugin = list(&mut Engine::default(), json!({}))[0].clone();
        let r = e.execute("plugins.set_favorite", &json!({"plugin": plugin, "value": true})).unwrap();
        assert_eq!(r["saved"], false, "{r}");
        assert_eq!(r["favorite"], true, "the mark still holds for this run");
        assert!(!dir.join(crate::plugin_catalog::PREFS_FILE).exists(), "nothing written past the lock");
        // Once the other run lets go, the next change saves.
        drop(held);
        let r = e.execute("plugins.set_hidden", &json!({"plugin": plugin, "value": true})).unwrap();
        assert_eq!(r["saved"], true, "{r}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_lock_file_left_by_a_stopped_run_does_not_block_saves() {
        // A run that stopped mid-save leaves the file, but the system's lock ended with it.
        let dir = settings_dir("left-lock");
        std::fs::write(dir.join(crate::plugin_catalog::LOCK_FILE), b"").unwrap();
        let mut e = Engine::default();
        e.set_settings_dir(&dir);
        let r = e.execute("plugins.set_favorite", &json!({"plugin": "compressor", "value": true})).unwrap();
        assert_eq!(r["saved"], true, "{r}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_save_removes_the_part_files_a_stopped_run_left() {
        let dir = settings_dir("left-part");
        // A run that stopped between writing a part file and moving it over the settings left it behind.
        let part = dir.join(format!("{}.4242.7.tmp", crate::plugin_catalog::PREFS_FILE));
        let other = dir.join(format!("{}.notes.tmp", crate::plugin_catalog::PREFS_FILE));
        std::fs::write(&part, b"{").unwrap();
        std::fs::write(&other, b"mine").unwrap();
        let mut e = Engine::default();
        e.set_settings_dir(&dir);
        let r = e.execute("plugins.set_favorite", &json!({"plugin": "compressor", "value": true})).unwrap();
        assert_eq!(r["saved"], true, "{r}");
        assert!(!part.exists(), "the part file of a stopped save is removed");
        assert!(other.exists(), "a file that is not a part file is left alone");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_new_file_of_the_same_size_and_time_is_read() {
        let dir = settings_dir("same-stamp");
        let path = dir.join(crate::plugin_catalog::PREFS_FILE);
        std::fs::write(&path, r#"{"favorites":["compressor"]}"#).unwrap();
        let at = std::fs::metadata(&path).unwrap().modified().unwrap();
        let mut e = Engine::default();
        e.set_settings_dir(&dir);
        assert_eq!(list(&mut e, json!({"favorites": true})), vec!["compressor".to_string()]);
        // Restored from a backup: other marks, the same length, the same time of change.
        let other = r#"{"favorites":["chorus"]    }"#;
        assert_eq!(other.len(), r#"{"favorites":["compressor"]}"#.len());
        std::fs::write(&path, other).unwrap();
        std::fs::File::options().write(true).open(&path).unwrap().set_modified(at).unwrap();
        assert_eq!(list(&mut e, json!({"favorites": true})), vec!["chorus".to_string()], "the new contents are read");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_second_broken_file_never_replaces_the_first_one_kept_aside() {
        let dir = settings_dir("two-broken");
        let path = dir.join(crate::plugin_catalog::PREFS_FILE);
        let first = dir.join(format!("{}.unreadable", crate::plugin_catalog::PREFS_FILE));
        std::fs::write(&first, b"the first copy kept").unwrap();
        std::fs::write(&path, b"{ broken again").unwrap();
        let mut e = Engine::default();
        e.set_settings_dir(&dir);
        list(&mut e, json!({}));
        assert_eq!(std::fs::read(&first).unwrap(), b"the first copy kept");
        let kept: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|d| d.ok())
            .filter(|d| {
                d.path() != first && d.file_name().to_string_lossy().starts_with(&format!("{}.unreadable", crate::plugin_catalog::PREFS_FILE))
            })
            .map(|d| std::fs::read(d.path()).unwrap())
            .collect();
        assert_eq!(kept, vec![b"{ broken again".to_vec()], "the second one is kept under another name");
        assert!(e.messages.iter().any(|m| m.contains("kept as")), "{:?}", e.messages);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn filters_of_the_wrong_type_are_refused_not_ignored() {
        let mut e = Engine::default();
        for p in [json!({"format": 42}), json!({"kind": true}), json!({"format": ["clap"]})] {
            assert!(e.execute("plugins.list", &p).is_err(), "{p}");
        }
        assert!(e.execute("plugins.list", &json!({"format": "builtin", "kind": "effect"})).is_ok());
        for p in [json!({"favorites": "true"}), json!({"search": 42}), json!({"vendor": false}), json!({"recent": 1}), json!({"all": "yes"})] {
            assert!(e.execute("plugins.list", &p).is_err(), "{p}");
        }
        for left_out in [json!({}), json!({"format": null, "kind": null, "search": null, "favorites": null})] {
            assert!(e.execute("plugins.list", &left_out).is_ok(), "left out, they don't filter: {left_out}");
        }
    }

    #[test]
    fn format_switches_and_added_folders_are_kept_per_user() {
        let dir = settings_dir("formats-folders");
        let extra = settings_dir("formats-extra");
        let mut a = Engine::default();
        a.set_settings_dir(&dir);
        assert_eq!(a.execute("plugins.set_format", &json!({"format": "vst3", "on": false})).unwrap()["on"], false);
        let path = extra.display().to_string();
        let r = a.execute("plugins.add_folder", &json!({"format": "clap", "path": path})).unwrap();
        assert_eq!(r["folders"], json!([path]), "{r}");
        let mut b = Engine::default();
        b.set_settings_dir(&dir);
        let formats = b.execute("plugins.settings", &json!({})).unwrap()["formats"].clone();
        let of = |f: &str| formats.as_array().unwrap().iter().find(|x| x["format"] == f).cloned().unwrap();
        assert_eq!(of("vst3")["on"], false, "switched off in another run: {formats}");
        assert_eq!(of("clap")["on"], true);
        assert_eq!(of("clap")["folders"], json!([path]));
        b.execute("plugins.remove_folder", &json!({"format": "clap", "path": path})).unwrap();
        assert_eq!(b.execute("plugins.settings", &json!({})).unwrap()["formats"][0]["folders"], json!([]));
        // A folder must exist, and built-in plugins can't be switched off.
        assert!(b.execute("plugins.add_folder", &json!({"format": "clap", "path": extra.join("missing").display().to_string()})).is_err());
        assert!(b.execute("plugins.set_format", &json!({"format": "builtin", "on": false})).is_err());
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&extra);
    }

    #[test]
    fn scanning_a_file_takes_only_one_a_scan_could_not_load() {
        let elsewhere = settings_dir("not-a-failure");
        let file = elsewhere.join("Some.clap");
        std::fs::write(&file, b"not a plugin").unwrap();
        let mut e = Engine::default();
        let r = e.execute("plugins.scan", &json!({"file": file.display().to_string()}));
        assert!(r.is_err_and(|err| err.to_string().contains("plugins.list failures")), "only a listed failure is read again");
        let _ = std::fs::remove_dir_all(&elsewhere);
    }

    #[test]
    fn marking_plugins_seen_is_kept_per_user() {
        let dir = settings_dir("seen");
        let mut a = Engine::default();
        // An Audio Unit id: there is no cached list to check it against, so it is taken as given whatever scans ran.
        a.set_settings_dir(&dir);
        let r = a.execute("plugins.mark_seen", &json!({"plugins": ["au:aufx:zzzz:zzzz"]})).unwrap();
        assert_eq!((r["count"].clone(), r["saved"].clone()), (json!(1), json!(true)), "{r}");
        assert!(a.execute("plugins.mark_seen", &json!({"plugins": "au:aufx:zzzz:zzzz"})).is_err(), "a list of ids, not one");
        let text = std::fs::read_to_string(dir.join(crate::plugin_catalog::PREFS_FILE)).unwrap();
        assert!(text.contains("au:aufx:zzzz:zzzz"), "{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Unix only: on Windows a file that can't be opened is held by another process, which also blocks the rename.
    #[cfg(unix)]
    #[test]
    fn a_file_that_cannot_be_opened_is_left_in_place() {
        use std::os::unix::fs::PermissionsExt;
        let dir = settings_dir("unopenable");
        let file = dir.join(crate::plugin_catalog::PREFS_FILE);
        let good = r#"{"favorites": ["compressor"]}"#;
        std::fs::write(&file, good).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::read(&file).is_ok() {
            // Root reads it anyway: nothing to check here.
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }
        let mut e = Engine::default();
        e.set_settings_dir(&dir);
        let v = e.execute("plugins.list", &json!({})).unwrap();
        assert_eq!(v["saved"], false, "{v}");
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), good, "the marks are still there, not moved aside");
        assert!(!dir.join(format!("{}.unreadable", crate::plugin_catalog::PREFS_FILE)).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_toggle_flips_the_mark_this_run_could_not_save() {
        let dir = settings_dir("pending-toggle");
        let mut e = Engine::default();
        e.set_settings_dir(&dir);
        let held = held_lock(&dir);
        let r = e.execute("plugins.set_favorite", &json!({"plugin": "compressor", "value": true})).unwrap();
        assert_eq!((r["favorite"].clone(), r["saved"].clone()), (json!(true), json!(false)), "{r}");
        drop(held);
        // The file never got the mark: a toggle clears the run's favorite rather than setting the file's.
        let r = e.execute("plugins.set_favorite", &json!({"plugin": "compressor"})).unwrap();
        assert_eq!(r["favorite"], false, "{r}");
        assert!(list(&mut e, json!({"favorites": true})).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_toggle_outside_the_roots_does_not_reveal_the_saved_mark() {
        use crate::file_access::{AutomationRoots, confine};
        let dir = settings_dir("restricted-toggle");
        let agent = settings_dir("restricted-agent");
        std::fs::write(dir.join(crate::plugin_catalog::PREFS_FILE), r#"{"favorites": ["compressor"]}"#).unwrap();
        let roots = AutomationRoots::new(&[agent.as_path()], &[agent.as_path()]).unwrap().unwrap();
        let mut e = Engine::default();
        e.set_settings_dir(&dir);
        // Read once unconfined, so the engine holds the file's marks.
        assert_eq!(list(&mut e, json!({"favorites": true})), vec!["compressor".to_string()]);
        let refused = confine(Some(&roots), || e.execute("plugins.set_favorite", &json!({"plugin": "compressor"})));
        let why = refused.expect_err("a toggle needs the saved mark this call can't read").to_string();
        assert!(why.contains("`value`"), "it asks for a value, revealing nothing: {why}");
        assert_eq!(list(&mut e, json!({"favorites": true})), vec!["compressor".to_string()], "and the window's favorite stands");
        let r = confine(Some(&roots), || e.execute("plugins.set_favorite", &json!({"plugin": "compressor", "value": false})).unwrap());
        assert_eq!(r["favorite"], false, "a stated value still works: {r}");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&agent);
    }

    #[test]
    fn a_call_that_may_write_but_not_read_the_settings_never_saves_over_a_newer_file() {
        use crate::file_access::{AutomationRoots, confine};
        let dir = settings_dir("write-not-read");
        let agent = settings_dir("write-not-read-agent");
        let file = dir.join(crate::plugin_catalog::PREFS_FILE);
        std::fs::write(&file, r#"{"favorites": ["compressor"]}"#).unwrap();
        let roots = AutomationRoots::new(&[agent.as_path()], &[dir.as_path()]).unwrap().unwrap();
        let mut e = Engine::default();
        e.set_settings_dir(&dir);
        // Read once unconfined, so the engine holds the file's marks; then another window saves a newer file.
        assert_eq!(list(&mut e, json!({"favorites": true})), vec!["compressor".to_string()]);
        std::fs::write(&file, r#"{"favorites": ["compressor", "gate"]}"#).unwrap();
        let view = confine(Some(&roots), || e.execute("plugins.set_view", &json!({"setting": "slot_view", "value": "grid"})).unwrap());
        assert_eq!(view["saved"], false, "{view}");
        let recent = confine(Some(&roots), || e.plugin_marks.note_recent("compressor"));
        assert!(recent.is_err(), "the insert's Recent entry waits too");
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains("gate"), "the newer file was not replaced by the marks held before it: {text}");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&agent);
    }

    #[test]
    fn a_settings_file_removed_elsewhere_counts_as_a_change() {
        let dir = settings_dir("removed-elsewhere");
        let mut e = Engine::default();
        e.set_settings_dir(&dir);
        e.execute("plugins.set_favorite", &json!({"plugin": "compressor", "value": true})).unwrap();
        let before = e.plugin_changes();
        std::fs::remove_file(dir.join(crate::plugin_catalog::PREFS_FILE)).unwrap();
        let listed = e.execute("plugins.list", &json!({"favorites": true})).unwrap();
        assert!(e.plugin_changes() > before, "the favorite another window removed is a change open windows read again: {listed}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn settings_and_folder_replies_follow_what_the_call_may_read() {
        use crate::file_access::{AutomationRoots, confine};
        let dir = settings_dir("settings-per-call");
        let agent = settings_dir("settings-per-call-agent");
        let saved = agent.join("saved-folder");
        std::fs::create_dir_all(&saved).unwrap();
        let file = dir.join(crate::plugin_catalog::PREFS_FILE);
        std::fs::write(&file, serde_json::to_string(&json!({"folders": [format!("clap:{}", saved.display())]})).unwrap()).unwrap();
        let roots = AutomationRoots::new(&[agent.as_path()], &[agent.as_path()]).unwrap().unwrap();
        let mut e = Engine::default();
        e.set_settings_dir(&dir);
        // Read once unconfined, so the engine holds the file's settings.
        let open = e.execute("plugins.settings", &json!({})).unwrap();
        assert_eq!(open["saved"], true, "{open}");
        let s = confine(Some(&roots), || e.execute("plugins.settings", &json!({})).unwrap());
        assert_eq!(s["saved"], false, "a call that can't read the file isn't told its settings are saved: {s}");
        assert!(!s.to_string().contains("saved-folder"), "the reply leaves out saved folders it can't read: {s}");
        // Adding a folder is for the person at the keyboard: a confined call is refused, whatever it may read.
        let extra = agent.join("extra");
        std::fs::create_dir_all(&extra).unwrap();
        let r = confine(Some(&roots), || e.execute("plugins.add_folder", &json!({"format": "clap", "path": extra.display().to_string()})));
        assert!(r.is_err(), "{r:?}");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&agent);
    }

    #[test]
    fn paths_in_folders_a_call_is_not_told_about_are_left_out_of_its_list() {
        let dir = settings_dir("list-paths");
        let agent = settings_dir("list-paths-agent");
        let saved = agent.join("saved-folder");
        let file = dir.join(crate::plugin_catalog::PREFS_FILE);
        std::fs::write(&file, serde_json::to_string(&json!({"folders": [format!("clap:{}", saved.display())]})).unwrap()).unwrap();
        let mut e = Engine::default();
        e.set_settings_dir(&dir);
        e.execute("plugins.settings", &json!({})).unwrap();
        let inside = saved.join("P.clap");
        assert!(super::hidden_folders(&e, true).is_empty(), "a call that reads the settings is told every folder");
        let hidden = super::hidden_folders(&e, false);
        assert!(super::in_hidden_folder(&hidden, super::Format::Clap, &inside), "{hidden:?}");
        assert!(!super::in_hidden_folder(&hidden, super::Format::Vst3, &inside), "another format's folders are not these");
        assert!(!super::in_hidden_folder(&hidden, super::Format::Clap, &agent.join("other").join("P.clap")));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&agent);
    }

    #[test]
    fn a_settings_file_problem_comes_back_in_the_result() {
        let dir = settings_dir("warned");
        std::fs::write(dir.join(crate::plugin_catalog::PREFS_FILE), "{broken").unwrap();
        let mut e = Engine::default();
        e.set_settings_dir(&dir);
        let v = e.execute("plugins.list", &json!({})).unwrap();
        let warnings = v["warnings"].as_array().cloned().unwrap_or_default();
        assert!(warnings.iter().any(|w| w.as_str().is_some_and(|w| w.contains("plugin favorites"))), "{v}");
        let clean = e.execute("plugins.list", &json!({})).unwrap();
        assert_eq!(clean["warnings"], json!([]), "no warning once the file was moved aside: {clean}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn inserted_plugins_are_listed_as_recent_newest_first_and_kept_per_user() {
        use soundcraft_model::{ChannelFormat, Session, TrackKind};
        let dir = settings_dir("recent");
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Tone"));
        s.edit.selected_tracks = vec![t];
        let mut e = Engine::new(s);
        e.set_settings_dir(&dir);
        assert!(list(&mut e, json!({"recent": true})).is_empty());
        for plugin in ["compressor", "chorus", "compressor"] {
            e.execute("mix.insert", &json!({"plugin": plugin})).unwrap();
        }
        assert_eq!(list(&mut e, json!({"recent": true})), vec!["compressor".to_string(), "chorus".to_string()], "newest first, once each");
        let mut later = Engine::default();
        later.set_settings_dir(&dir);
        assert_eq!(list(&mut later, json!({"recent": true})), vec!["compressor".to_string(), "chorus".to_string()]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_recent_insert_that_could_not_be_saved_stays_listed_after_a_later_save() {
        use soundcraft_model::{ChannelFormat, Session, TrackKind};
        let dir = settings_dir("recent-unsaved");
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Tone"));
        s.edit.selected_tracks = vec![t];
        let mut e = Engine::new(s);
        e.set_settings_dir(&dir);
        let held = held_lock(&dir);
        let v = e.execute("mix.insert", &json!({"plugin": "compressor"})).unwrap();
        assert!(v["warnings"][0].as_str().is_some_and(|w| w.contains("recent list not saved")), "the reply says so: {v}");
        drop(held);
        e.execute("mix.insert", &json!({"plugin": "chorus"})).unwrap();
        assert_eq!(list(&mut e, json!({"recent": true})), vec!["chorus".to_string(), "compressor".to_string()], "the unsaved one isn't dropped");
        let mut later = Engine::default();
        later.set_settings_dir(&dir);
        assert_eq!(list(&mut later, json!({"recent": true})), vec!["chorus".to_string(), "compressor".to_string()], "and both are now saved");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_view_change_is_one_save_never_a_file_without_the_setting() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        let dir = settings_dir("view-one-save");
        let file = dir.join(crate::plugin_catalog::PREFS_FILE);
        let mut e = Engine::default();
        e.set_settings_dir(&dir);
        let first = e.execute("plugins.set_view", &json!({"setting": "slot_group", "value": "maker"})).unwrap();
        assert_eq!(first["saved"], true, "the file the watcher reads is written: {first}");
        let done = std::sync::Arc::new(AtomicBool::new(false));
        let reads = std::sync::Arc::new(AtomicUsize::new(0));
        let watcher = {
            let (file, done, reads) = (file.clone(), done.clone(), reads.clone());
            std::thread::spawn(move || {
                let mut without = 0;
                while !done.load(Ordering::Relaxed) {
                    let Ok(text) = std::fs::read_to_string(&file) else { continue };
                    let Ok(v) = serde_json::from_str::<Value>(&text) else { continue };
                    let set =
                        v["views"].as_array().map_or(0, |a| a.iter().filter(|x| x.as_str().is_some_and(|s| s.starts_with("slot_group="))).count());
                    reads.fetch_add(1, Ordering::Relaxed);
                    if set != 1 {
                        without += 1;
                    }
                }
                without
            })
        };
        // The changes start once the watcher is reading, so it can't miss them all; it gets ten seconds to start.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while reads.load(Ordering::Relaxed) == 0 && std::time::Instant::now() < deadline {
            std::thread::yield_now();
        }
        let started = reads.load(Ordering::Relaxed) > 0;
        let before = reads.load(Ordering::Relaxed);
        // Every change saved (or the first that wasn't), with the watcher stopped before any assertion.
        // Halfway, the changes wait (ten seconds at most) for the watcher to read again, so it reads while they run
        // however the threads are scheduled.
        let mut unsaved = None;
        if started {
            for (i, value) in ["az", "maker"].iter().cycle().take(60).enumerate() {
                if i == 30 {
                    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
                    while reads.load(Ordering::Relaxed) == before && std::time::Instant::now() < deadline {
                        std::thread::yield_now();
                    }
                }
                match e.execute("plugins.set_view", &json!({"setting": "slot_group", "value": value})) {
                    Ok(v) if v["saved"] == true => {}
                    other => {
                        unsaved = Some(other.map_err(|err| err.to_string()));
                        break;
                    }
                }
            }
        }
        done.store(true, Ordering::Relaxed);
        let without = watcher.join().unwrap();
        assert!(started, "the watcher never read the file");
        assert!(unsaved.is_none(), "every change reaches the file: {unsaved:?}");
        assert!(reads.load(Ordering::Relaxed) > before, "the watcher read the file while the changes ran");
        assert_eq!(without, 0, "a reader never sees the setting cleared or doubled between saves");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn changes_count_what_alters_the_catalog_and_not_reads() {
        let mut e = Engine::default();
        let plugin = list(&mut e, json!({}))[0].clone();
        let before = e.plugin_changes();
        list(&mut e, json!({}));
        e.execute("plugins.settings", &json!({})).unwrap();
        assert_eq!(e.plugin_changes(), before, "reading changes nothing");
        e.execute("plugins.set_hidden", &json!({"plugin": plugin, "value": true})).unwrap();
        let hidden = e.plugin_changes();
        assert!(hidden > before, "a mark is a change");
        // With both hosted formats off, the scan loads nothing from this machine.
        for format in ["clap", "vst3"] {
            e.execute("plugins.set_format", &json!({"format": format, "on": false})).unwrap();
        }
        let off = e.plugin_changes();
        assert!(e.execute("plugins.scan", &json!({"mode": "bogus"})).is_err());
        assert_eq!(e.plugin_changes(), off, "a refused scan changes nothing");
        e.execute("plugins.scan", &json!({"mode": "new"})).unwrap();
        assert!(e.plugin_changes() > off, "so is a scan");
    }

    #[test]
    fn toggles_from_two_engines_at_once_all_count() {
        let dir = settings_dir("toggles");
        let plugin = list(&mut Engine::default(), json!({}))[0].clone();
        let start = std::sync::Arc::new(std::sync::Barrier::new(2));
        let spawn = || {
            let (dir, start, plugin) = (dir.clone(), start.clone(), plugin.clone());
            std::thread::spawn(move || {
                let mut e = Engine::default();
                e.set_settings_dir(&dir);
                start.wait();
                for _ in 0..15 {
                    let r = e.execute("plugins.set_favorite", &json!({"plugin": plugin})).unwrap();
                    assert_eq!(r["saved"], true, "{r}");
                }
            })
        };
        let (a, b) = (spawn(), spawn());
        a.join().unwrap();
        b.join().unwrap();
        let mut later = Engine::default();
        later.set_settings_dir(&dir);
        // Thirty toggles in all, each decided from the file as the other left it: back to unmarked.
        assert!(list(&mut later, json!({"favorites": true})).is_empty(), "an even number of toggles leaves no mark");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_broken_file_is_not_moved_aside_while_another_save_holds_the_lock() {
        let dir = settings_dir("broken-locked");
        let path = dir.join(crate::plugin_catalog::PREFS_FILE);
        std::fs::write(&path, b"{ not json").unwrap();
        // A save in another run, holding the lock right now.
        let held = held_lock(&dir);
        let mut e = Engine::default();
        e.set_settings_dir(&dir);
        list(&mut e, json!({}));
        drop(held);
        assert!(path.exists(), "the file stays where the other save may be replacing it");
        assert!(e.messages.iter().any(|m| m.contains("plugin favorites not read")), "{:?}", e.messages);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_save_never_writes_a_file_too_large_to_read_back() {
        let dir = settings_dir("near-limit");
        let max = usize::try_from(crate::plugin_catalog::MAX_PREFS_BYTES).unwrap();
        let plugin = list(&mut Engine::default(), json!({}))[0].clone();
        // Marks of plugins not here this run, filling the file to just under the limit.
        let mut favorites: Vec<String> = Vec::new();
        let text = |f: &Vec<String>| serde_json::to_string(&json!({"favorites": f, "hidden": []})).unwrap();
        // Each id adds its length plus two quotes and a comma.
        let id = |n: usize| format!("clap:gone.{n:0>180}");
        let fill = (max - text(&favorites).len() - 400) / (id(0).len() + 3);
        favorites.extend((0..fill).map(id));
        let room = max - text(&favorites).len();
        favorites.push(format!("clap:{}", "g".repeat(room - 3 - "clap:".len())));
        let full = text(&favorites);
        assert_eq!(full.len(), max, "the file is exactly at the limit");
        let path = dir.join(crate::plugin_catalog::PREFS_FILE);
        std::fs::write(&path, &full).unwrap();
        let mut e = Engine::default();
        e.set_settings_dir(&dir);
        let r = e.execute("plugins.set_favorite", &json!({"plugin": plugin, "value": true})).unwrap();
        assert_eq!(r["saved"], false, "{r}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), full, "the file is left as it was");
        // Clearing a mark makes the file smaller, so that is still saved.
        let r = e.execute("plugins.set_favorite", &json!({"plugin": favorites[0], "value": false})).unwrap();
        assert_eq!(r["saved"], true, "{r}");
        assert!(std::fs::metadata(&path).unwrap().len() <= crate::plugin_catalog::MAX_PREFS_BYTES);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A picture set for a plugin is listed with it, scaled to fit; clearing it takes it away; a file that is no
    /// picture is refused and leaves the one there.
    #[test]
    fn a_thumbnail_is_kept_listed_and_cleared_and_a_bad_file_changes_nothing() {
        let dir = settings_dir("thumbs");
        let mut e = Engine::default();
        e.set_settings_dir(&dir);
        let plugin = soundcraft_dsp::plugins()[0].id;
        let picture = dir.join("grab.png");
        image::RgbaImage::from_pixel(1200, 600, image::Rgba([200, 40, 40, 255])).save(&picture).unwrap();
        let before = e.plugin_changes();
        let r = e.execute("plugins.set_thumbnail", &json!({"plugin": plugin, "file": picture})).unwrap();
        assert!(e.plugin_changes() > before, "a window showing the grid reads it again");
        let kept = PathBuf::from(r["thumbnail"].as_str().unwrap());
        let (w, h) = image::image_dimensions(&kept).unwrap();
        assert!(w <= crate::plugin_thumbnails::MAX_WIDTH && h <= crate::plugin_thumbnails::MAX_HEIGHT && w > h, "{w}x{h}");
        let listed = |e: &mut Engine| {
            let v = e.execute("plugins.list", &json!({"search": soundcraft_dsp::plugins()[0].name})).unwrap();
            v["plugins"].as_array().unwrap().iter().find(|p| p["id"] == plugin).unwrap()["thumbnail"].clone()
        };
        assert_eq!(listed(&mut e), json!(kept.display().to_string()));
        let junk = dir.join("junk.png");
        std::fs::write(&junk, b"not a picture at all").unwrap();
        assert!(e.execute("plugins.set_thumbnail", &json!({"plugin": plugin, "file": junk})).is_err());
        assert_eq!(image::image_dimensions(&kept).unwrap(), (w, h), "the picture there stays");
        assert!(e.execute("plugins.set_thumbnail", &json!({"plugin": "no.such.plugin", "file": picture})).is_err());
        let r = e.execute("plugins.clear_thumbnail", &json!({"plugin": plugin})).unwrap();
        assert_eq!(r["cleared"], true);
        assert!(!kept.exists());
        assert_eq!(listed(&mut e), Value::Null);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Without a settings folder there is nowhere to keep a picture: refused, not pretended.
    #[test]
    fn without_a_settings_folder_a_thumbnail_is_refused() {
        let mut e = Engine::default();
        let plugin = soundcraft_dsp::plugins()[0].id;
        let err = e.execute("plugins.set_thumbnail", &json!({"plugin": plugin, "file": "x.png"})).unwrap_err();
        assert!(err.to_string().contains("settings folder"), "{err}");
    }

    /// An insert that couldn't put its plugin in the saved Recent list still stands, and says why (here the broken
    /// settings file it found, and where it was kept).
    #[test]
    fn an_insert_says_when_its_recent_entry_couldnt_be_saved() {
        let dir = settings_dir("recent-note");
        std::fs::write(dir.join(crate::plugin_catalog::PREFS_FILE), "{not json").unwrap();
        let mut s = soundcraft_model::Session::default();
        let t = s.add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Mono, Some("Tone"));
        s.edit.selected_tracks = vec![t];
        let mut e = Engine::new(s);
        e.set_settings_dir(&dir);
        e.execute("mix.insert", &json!({"plugin": "compressor"})).expect("the insert stands");
        assert!(e.messages.iter().any(|m| m.contains("kept as")), "told where the old file went: {:?}", e.messages);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A refused call still reports what it found on the way, so a client that only reads replies learns it.
    #[test]
    fn a_refused_call_still_reports_what_it_found() {
        let dir = settings_dir("refused-warns");
        std::fs::write(dir.join(crate::plugin_catalog::PREFS_FILE), "{not json").unwrap();
        let mut e = Engine::default();
        e.set_settings_dir(&dir);
        let err = e.execute("plugins.set_favorite", &json!({"plugin": "no-such-plugin", "value": true})).unwrap_err();
        assert!(err.to_string().contains("kept as"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A scan selector of the wrong type is refused, never taken as missing (which would scan everything).
    #[test]
    fn mistyped_scan_selectors_are_refused() {
        let mut e = Engine::default();
        for p in [json!({"plugin": 42}), json!({"file": 7}), json!({"mode": false})] {
            let err = e.execute("plugins.scan", &p).unwrap_err();
            assert!(err.to_string().contains("must be a string"), "{p}: {err}");
        }
    }

    /// An insert this run couldn't save is merged into the list another engine saved meanwhile at the next save,
    /// without dropping that engine's newer insert.
    #[test]
    fn an_unsaved_insert_merges_into_a_newer_saved_list() {
        let dir = settings_dir("recent-merge");
        let old: Vec<String> = (0..crate::plugin_catalog::RECENT_CAP).map(|i| format!("old{i}")).collect();
        std::fs::write(dir.join(crate::plugin_catalog::PREFS_FILE), json!({"recent": old}).to_string()).unwrap();
        let (mut a, mut b) = (Engine::default(), Engine::default());
        a.set_settings_dir(&dir);
        b.set_settings_dir(&dir);
        a.execute("plugins.list", &json!({})).unwrap();
        let held = crate::io::try_lock_file(dir.join(crate::plugin_catalog::LOCK_FILE)).unwrap().expect("lock");
        assert!(a.plugin_marks.note_recent("x").is_err(), "busy: kept for later");
        drop(held);
        b.plugin_marks.note_recent("newer").unwrap();
        a.plugin_marks.note_recent("c").unwrap();
        let saved: Value = serde_json::from_str(&std::fs::read_to_string(dir.join(crate::plugin_catalog::PREFS_FILE)).unwrap()).unwrap();
        let recent: Vec<&str> = saved["recent"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
        assert_eq!(&recent[..2], ["c", "x"], "{recent:?}");
        assert!(recent.contains(&"newer"), "the other engine's insert is kept: {recent:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Built-in plugins can't be switched off, whatever a settings file says.
    #[test]
    fn built_in_plugins_stay_on_whatever_the_file_says() {
        let dir = settings_dir("builtin-on");
        std::fs::write(dir.join(crate::plugin_catalog::PREFS_FILE), json!({"formats_off": ["builtin"]}).to_string()).unwrap();
        let mut e = Engine::default();
        e.set_settings_dir(&dir);
        assert!(list(&mut e, json!({})).iter().any(|id| id == "compressor"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Marks another engine changed count as a change here once read, as one made here does, so an open window
    /// reads its list again; a list call that scans counts too.
    #[test]
    fn changes_read_from_another_engine_or_a_scan_count_as_changes() {
        let dir = settings_dir("changes-read");
        std::fs::write(dir.join(crate::plugin_catalog::PREFS_FILE), json!({"formats_off": ["clap", "vst3", "au"]}).to_string()).unwrap();
        let (mut e, mut other) = (Engine::default(), Engine::default());
        e.set_settings_dir(&dir);
        other.set_settings_dir(&dir);
        e.execute("plugins.list", &json!({})).unwrap();
        other.execute("plugins.set_favorite", &json!({"plugin": "compressor", "value": true})).unwrap();
        let before = e.plugin_marks.changes();
        e.execute("plugins.list", &json!({})).unwrap();
        assert!(e.plugin_marks.changes() > before, "the other engine's favorite counts");
        let before = e.plugin_marks.changes();
        e.execute("plugins.list", &json!({"scan": true})).unwrap();
        assert!(e.plugin_marks.changes() > before, "a scanning list counts");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The crash notes come from an earlier run, maybe on a session outside an agent's folders: only a caller with no
    /// roots in force is told them.
    #[test]
    fn the_plugins_active_at_the_last_crash_are_refused_under_automation_roots() {
        use crate::file_access::{AutomationRoots, confine};
        use soundcraft_dsp::plugin_activity::{Action, Note};
        let agent = settings_dir("last-crash-agent");
        let roots = AutomationRoots::new(&[agent.as_path()], &[agent.as_path()]).unwrap().unwrap();
        let mut e =
            Engine { plugin_crashes: vec![Note { plugin: "Bad Reverb".into(), format: "VST3".into(), action: Action::Load }], ..Default::default() };
        let told = e.execute("plugins.last_crash", &json!({})).unwrap();
        assert_eq!(told["plugins"], json!([{"plugin": "Bad Reverb", "format": "VST3", "action": "load", "switched_off": false}]));
        let own_channel = confine(Some(&AutomationRoots::local()), || e.execute("plugins.last_crash", &json!({})));
        assert_eq!(own_channel.unwrap(), told, "the person's own control channel is told too");
        // Also an agent nobody has given a folder yet.
        for held in [roots, AutomationRoots::none()] {
            let refused = confine(Some(&held), || e.execute("plugins.last_crash", &json!({})));
            let why = refused.expect_err("an agent held to roots isn't told").to_string();
            assert!(why.contains("automation roots") && !why.contains("Bad Reverb"), "{why}");
            for which in [json!({}), json!({"plugin": "Bad Reverb", "format": "VST3"})] {
                let refused = confine(Some(&held), || e.execute("plugins.load_again", &which));
                let why = refused.expect_err("an agent held to roots can't load it again").to_string();
                assert!(why.contains("automation roots"), "{why}");
            }
        }
        let _ = std::fs::remove_dir_all(&agent);
    }

    /// A call under automation roots can't add a folder to scan: nothing is kept, so the desktop's scans never follow it.
    #[test]
    fn a_confined_call_cannot_add_a_folder_to_scan() {
        use crate::file_access::{AutomationRoots, confine};
        let dir = settings_dir("folder-confined");
        let agent = settings_dir("folder-confined-agent");
        let roots = AutomationRoots::new(&[agent.as_path()], &[agent.as_path()]).unwrap().unwrap();
        let mut e = Engine::default();
        e.set_settings_dir(&dir);
        let path = agent.display().to_string();
        let r = confine(Some(&roots), || e.execute("plugins.add_folder", &json!({"format": "clap", "path": path})));
        assert!(r.is_err_and(|err| err.to_string().contains("automation roots")));
        assert!(e.plugin_marks.in_force().folders(crate::plugin_catalog::Format::Clap).is_empty(), "nothing is kept for the desktop's scans");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&agent);
    }

    /// A folder is kept as the absolute folder it named when added, so a later run elsewhere finds the same one;
    /// it can be taken out again by that name or by the one first given.
    #[test]
    fn a_folder_is_kept_by_its_absolute_path() {
        let dir = settings_dir("folder-absolute");
        std::fs::write(dir.join(crate::plugin_catalog::PREFS_FILE), json!({"formats_off": ["clap"]}).to_string()).unwrap();
        let mut e = Engine::default();
        e.set_settings_dir(&dir);
        let v = e.execute("plugins.add_folder", &json!({"format": "clap", "path": "src"})).unwrap();
        let kept = v["folders"][0].as_str().unwrap().to_string();
        assert!(std::path::Path::new(&kept).is_absolute() && kept.ends_with("src"), "{kept}");
        let v = e.execute("plugins.remove_folder", &json!({"format": "clap", "path": "src"})).unwrap();
        assert!(v["folders"].as_array().unwrap().is_empty(), "taken out by the name first given");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An insert a confined call couldn't save keeps only itself for the run: the Recent list already read from the
    /// settings file stays out of what that call (or a later confined one) is shown.
    #[test]
    fn a_confined_insert_never_shows_the_saved_recent_list() {
        use crate::file_access::{AutomationRoots, confine};
        let dir = settings_dir("recent-confined");
        let agent = settings_dir("recent-confined-agent");
        std::fs::write(dir.join(crate::plugin_catalog::PREFS_FILE), r#"{"recent": ["room_reverb"]}"#).unwrap();
        let roots = AutomationRoots::new(&[agent.as_path()], &[agent.as_path()]).unwrap().unwrap();
        let mut s = soundcraft_model::Session::default();
        let t = s.add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Mono, Some("Tone"));
        s.edit.selected_tracks = vec![t];
        let mut e = Engine::new(s);
        e.set_settings_dir(&dir);
        assert_eq!(list(&mut e, json!({"recent": true})), vec!["room_reverb".to_string()], "read unconfined");
        confine(Some(&roots), || {
            e.execute("mix.insert", &json!({"plugin": "compressor"})).unwrap();
            assert_eq!(list(&mut e, json!({"recent": true})), vec!["compressor".to_string()], "only this run's insert");
        });
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&agent);
    }

    /// A settings file that goes away clears what it marked, and that counts as a change, so an open window reads
    /// its list again.
    #[test]
    fn a_settings_file_that_goes_away_counts_as_a_change() {
        let dir = settings_dir("prefs-gone");
        std::fs::write(dir.join(crate::plugin_catalog::PREFS_FILE), json!({"favorites": ["compressor"]}).to_string()).unwrap();
        let mut e = Engine::default();
        e.set_settings_dir(&dir);
        e.execute("plugins.list", &json!({})).unwrap();
        std::fs::remove_file(dir.join(crate::plugin_catalog::PREFS_FILE)).unwrap();
        let before = e.plugin_marks.changes();
        e.execute("plugins.list", &json!({})).unwrap();
        assert!(e.plugin_marks.changes() > before, "the cleared favorite counts");
        let before = e.plugin_marks.changes();
        e.execute("plugins.list", &json!({})).unwrap();
        assert_eq!(e.plugin_marks.changes(), before, "a file still missing changes nothing");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An insert the Recent list couldn't save is saved by the next settings save of any kind, not only by the next
    /// insert.
    #[test]
    fn an_unsaved_insert_is_saved_by_the_next_settings_save() {
        let dir = settings_dir("recent-next-save");
        let mut e = Engine::default();
        e.set_settings_dir(&dir);
        e.execute("plugins.list", &json!({})).unwrap();
        let held = crate::io::try_lock_file(dir.join(crate::plugin_catalog::LOCK_FILE)).unwrap().expect("lock");
        assert!(e.plugin_marks.note_recent("compressor").is_err(), "busy: kept for later");
        drop(held);
        e.execute("plugins.set_favorite", &json!({"plugin": "room_reverb", "value": true})).unwrap();
        let saved: Value = serde_json::from_str(&std::fs::read_to_string(dir.join(crate::plugin_catalog::PREFS_FILE)).unwrap()).unwrap();
        assert_eq!(saved["recent"], json!(["compressor"]), "{saved}");
        assert!(e.plugin_marks.saved(), "nothing left unsaved");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An insert made by a call that may not write the settings is listed for the run, but a later save (made with
    /// the desktop's own access) doesn't write it for that call.
    #[test]
    fn an_insert_a_calls_roots_kept_out_of_the_file_isnt_saved_later() {
        use crate::file_access::{AutomationRoots, confine};
        let dir = settings_dir("recent-denied");
        let agent = settings_dir("recent-denied-agent");
        let roots = AutomationRoots::new(&[agent.as_path()], &[agent.as_path()]).unwrap().unwrap();
        let mut e = Engine::default();
        e.set_settings_dir(&dir);
        e.execute("plugins.list", &json!({})).unwrap();
        confine(Some(&roots), || assert!(e.plugin_marks.note_recent("compressor").is_err(), "the call may not write there"));
        assert_eq!(e.plugin_marks.current().recent(), ["compressor".to_string()], "still listed this run");
        e.execute("plugins.set_favorite", &json!({"plugin": "room_reverb", "value": true})).unwrap();
        let saved: Value = serde_json::from_str(&std::fs::read_to_string(dir.join(crate::plugin_catalog::PREFS_FILE)).unwrap()).unwrap();
        assert!(saved["recent"].as_array().is_none_or(|r| r.is_empty()), "not written by the desktop's save: {saved}");
        assert!(!e.plugin_marks.saved(), "and still reported unsaved");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&agent);
    }

    /// An insert kept out of the file is no longer unsaved once a permitted insert of the same plugin is saved, even
    /// when that insert was itself held back by a busy lock and saved later by another save.
    #[test]
    fn a_kept_out_insert_is_settled_when_a_permitted_one_is_saved_later() {
        use crate::file_access::{AutomationRoots, confine};
        let agent = settings_dir("recent-denied-settled-agent");
        let roots = AutomationRoots::new(&[agent.as_path()], &[agent.as_path()]).unwrap().unwrap();
        // Saved by an unrelated save, then by a later insert of another plugin.
        for (case, later) in [("mark", None), ("insert", Some("delay"))] {
            let dir = settings_dir(&format!("recent-denied-settled-{case}"));
            let mut e = Engine::default();
            e.set_settings_dir(&dir);
            e.execute("plugins.list", &json!({})).unwrap();
            confine(Some(&roots), || assert!(e.plugin_marks.note_recent("compressor").is_err()));
            let held = crate::io::try_lock_file(dir.join(crate::plugin_catalog::LOCK_FILE)).unwrap().expect("lock");
            assert!(e.plugin_marks.note_recent("compressor").is_err(), "busy: kept for later");
            drop(held);
            match later {
                None => {
                    e.execute("plugins.set_favorite", &json!({"plugin": "room_reverb", "value": true})).unwrap();
                }
                Some(id) => e.plugin_marks.note_recent(id).unwrap(),
            }
            let saved: Value = serde_json::from_str(&std::fs::read_to_string(dir.join(crate::plugin_catalog::PREFS_FILE)).unwrap()).unwrap();
            assert!(saved["recent"].to_string().contains("compressor"), "{case}: written: {saved}");
            assert!(e.plugin_marks.saved(), "{case}: nothing left unsaved");
            let _ = std::fs::remove_dir_all(&dir);
        }
        let _ = std::fs::remove_dir_all(&agent);
    }

    /// An insert the call's roots kept out of the file keeps its place among this run's inserts: a later saved insert
    /// lists ahead of it, and a save of something else never moves it back behind the file's older entry.
    #[test]
    fn an_insert_kept_out_of_the_file_keeps_its_place_in_the_recent_list() {
        use crate::file_access::{AutomationRoots, confine};
        let dir = settings_dir("recent-denied-order");
        let agent = settings_dir("recent-denied-order-agent");
        let roots = AutomationRoots::new(&[agent.as_path()], &[agent.as_path()]).unwrap().unwrap();
        let mut e = Engine::default();
        e.set_settings_dir(&dir);
        e.execute("plugins.list", &json!({})).unwrap();
        // Saved: [chorus, compressor].
        e.plugin_marks.note_recent("compressor").unwrap();
        e.plugin_marks.note_recent("chorus").unwrap();
        let recent = |e: &Engine| e.plugin_marks.current().recent().to_vec();
        confine(Some(&roots), || assert!(e.plugin_marks.note_recent("compressor").is_err()));
        assert_eq!(recent(&e)[..2], ["compressor".to_string(), "chorus".to_string()], "the newer insert leads");
        e.execute("plugins.set_favorite", &json!({"plugin": "room_reverb", "value": true})).unwrap();
        assert_eq!(recent(&e)[..2], ["compressor".to_string(), "chorus".to_string()], "an unrelated save doesn't undo it");
        confine(Some(&roots), || assert!(e.plugin_marks.note_recent("gate").is_err()));
        e.plugin_marks.note_recent("delay").unwrap();
        assert_eq!(
            recent(&e)[..4],
            ["delay".to_string(), "gate".to_string(), "compressor".to_string(), "chorus".to_string()],
            "a later saved insert lists ahead of the ones kept out"
        );
        let saved: Value = serde_json::from_str(&std::fs::read_to_string(dir.join(crate::plugin_catalog::PREFS_FILE)).unwrap()).unwrap();
        assert!(!saved["recent"].to_string().contains("gate"), "still never written: {saved}");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&agent);
    }

    /// A call that can't read the settings file isn't shown its marks, but what steers scans stays as last read: its
    /// folders aren't taken as removed, nor its switched-off formats as switched on.
    #[test]
    fn settings_out_of_a_calls_reach_still_steer_its_scans() {
        use crate::file_access::{AutomationRoots, confine};
        use crate::plugin_catalog::Format;
        let dir = settings_dir("policy-confined");
        let agent = settings_dir("policy-confined-agent");
        let folder = format!("clap:{}", agent.display());
        std::fs::write(dir.join(crate::plugin_catalog::PREFS_FILE), json!({"folders": [folder], "formats_off": ["vst3"]}).to_string()).unwrap();
        let roots = AutomationRoots::new(&[agent.as_path()], &[agent.as_path()]).unwrap().unwrap();
        let mut e = Engine::default();
        e.set_settings_dir(&dir);
        e.execute("plugins.list", &json!({})).unwrap();
        confine(Some(&roots), || {
            let (note, readable) = e.plugin_marks.refresh(false);
            assert!(note.is_none() && !readable, "{note:?}");
            assert!(e.plugin_marks.current_as(readable).folders(Format::Clap).is_empty(), "not shown to the confined call");
            let policy = e.plugin_marks.in_force();
            assert_eq!(policy.folders(Format::Clap), vec![agent.clone()], "still searched");
            assert!(!policy.format_on(Format::Vst3), "still switched off");
        });
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&agent);
    }

    /// A settings file that can't be read keeps the formats and folders last read in force, so a scan never takes it for
    /// one with every format on and no folders.
    #[test]
    fn an_unreadable_settings_file_keeps_the_last_read_scan_settings() {
        use crate::plugin_catalog::Format;
        let dir = settings_dir("unreadable-policy");
        let extra = settings_dir("unreadable-policy-folder");
        let file = dir.join(crate::plugin_catalog::PREFS_FILE);
        std::fs::write(&file, json!({"folders": [format!("clap:{}", extra.display())], "formats_off": ["vst3"]}).to_string()).unwrap();
        let mut e = Engine::default();
        e.set_settings_dir(&dir);
        e.execute("plugins.list", &json!({})).unwrap();
        // Broken while another run's save holds the lock, so it stays where it is, unread.
        std::fs::write(&file, "{ broken").unwrap();
        let held = held_lock(&dir);
        e.execute("plugins.list", &json!({})).unwrap();
        let policy = e.plugin_marks.in_force();
        drop(held);
        assert!(!policy.format_on(Format::Vst3), "still switched off");
        assert_eq!(policy.folders(Format::Clap), vec![extra.clone()], "still searched");
        // With the lock free the broken file is moved aside; the scan after that finds no file, which is that move,
        // not settings taken away.
        e.execute("plugins.list", &json!({})).unwrap();
        assert!(!file.exists(), "moved aside");
        let _ = e.execute("plugins.scan", &json!({"plugin": "compressor"}));
        let policy = e.plugin_marks.in_force();
        assert!(!policy.format_on(Format::Vst3), "still switched off after the move");
        assert_eq!(policy.folders(Format::Clap), vec![extra.clone()], "still searched after the move");
        // The next save writes them back.
        e.execute("plugins.set_format", &json!({"format": "clap", "on": true})).unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains("vst3") && text.contains(&extra.file_name().unwrap().to_string_lossy().to_string()), "{text}");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&extra);
    }

    /// Marking plugins seen that already are saves nothing and counts no change, and an id the catalog can't know is
    /// refused rather than stored.
    #[test]
    fn marking_seen_plugins_seen_again_changes_nothing() {
        let dir = settings_dir("seen-again");
        let mut e = Engine::default();
        e.set_settings_dir(&dir);
        let r = e.execute("plugins.mark_seen", &json!({"plugins": ["compressor", "compressor"]})).unwrap();
        assert_eq!(r["count"], 1, "each once: {r}");
        let before = e.plugin_changes();
        let r = e.execute("plugins.mark_seen", &json!({"plugins": ["compressor"]})).unwrap();
        assert_eq!((r["count"].clone(), r["saved"].clone()), (json!(0), json!(true)), "{r}");
        assert_eq!(e.plugin_changes(), before, "nothing changed, so nothing counts");
        assert!(e.execute("plugins.mark_seen", &json!({"plugins": ["no such plugin"]})).is_err());
        let text = std::fs::read_to_string(dir.join(crate::plugin_catalog::PREFS_FILE)).unwrap();
        assert!(!text.contains("no such plugin"), "{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A mistyped scan mode is refused even beside a plugin or a file, which pick what to read.
    #[test]
    fn a_bad_scan_mode_is_refused_beside_a_plugin() {
        let mut e = Engine::default();
        for p in [json!({"mode": "bogus", "plugin": "compressor"}), json!({"mode": "bogus", "file": "x.clap"})] {
            let err = e.execute("plugins.scan", &p).unwrap_err();
            assert!(err.to_string().contains("unknown mode"), "{p}: {err}");
        }
    }

    /// A format this build has no plugins of can't be switched, and the settings say it isn't available.
    #[test]
    fn a_format_this_build_lacks_is_not_reported_as_switched() {
        let mut e = Engine::default();
        let formats = e.execute("plugins.settings", &json!({})).unwrap()["formats"].clone();
        let au = formats.as_array().unwrap().iter().find(|f| f["format"] == "au").cloned().unwrap();
        assert_eq!(au["available"], cfg!(target_os = "macos"), "{au}");
        let switched = e.execute("plugins.set_format", &json!({"format": "au", "on": false}));
        assert_eq!(switched.is_ok(), cfg!(target_os = "macos"), "{switched:?}");
    }

    /// A mark the catalog refuses (a toggle on a plugin nothing lists) changes nothing, so it isn't counted.
    #[test]
    fn a_refused_mark_does_not_count_as_a_change() {
        let dir = settings_dir("refused-count");
        let mut e = Engine::default();
        e.set_settings_dir(&dir);
        e.execute("plugins.list", &json!({})).unwrap();
        let before = e.plugin_changes();
        assert!(e.execute("plugins.set_favorite", &json!({"plugin": "no-such-plugin"})).is_err());
        assert_eq!(e.plugin_changes(), before, "refused, nothing changed");
        e.execute("plugins.set_favorite", &json!({"plugin": "compressor"})).unwrap();
        assert!(e.plugin_changes() > before, "a mark that is set counts");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A broken settings file met while another save holds the lock is left where it is at once, not waited for.
    #[test]
    fn a_broken_file_is_not_waited_on_while_the_save_lock_is_held() {
        let dir = settings_dir("broken-busy");
        let file = dir.join(crate::plugin_catalog::PREFS_FILE);
        std::fs::write(&file, "{broken").unwrap();
        let held = crate::io::try_lock_file(dir.join(crate::plugin_catalog::LOCK_FILE)).unwrap();
        assert!(held.is_some(), "the test takes the lock");
        let mut e = Engine::default();
        e.set_settings_dir(&dir);
        let started = std::time::Instant::now();
        e.execute("plugins.list", &json!({})).unwrap();
        assert!(started.elapsed() < crate::plugin_catalog::LOCK_WAIT, "the list didn't wait out the lock");
        assert!(file.exists(), "the file stays for a later read");
        drop(held);
        let _ = std::fs::remove_dir_all(&dir);
    }
    /// Apple's own Audio Units ship with every Mac. A scan reads the system's list again (so a unit installed while
    /// SoundCraft runs is found) and a plain list answers from the list already made. Other tests in this binary scan
    /// too, so the count is only ever compared with what it was before.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_scan_lists_the_systems_audio_units_again_and_a_plain_list_does_not() {
        let mut e = Engine::default();
        e.set_settings_dir(&settings_dir("au-rescan"));
        let units = |e: &mut Engine, p: Value| e.execute("plugins.list", &p).unwrap()["plugins"].as_array().map_or(0, Vec::len);
        let first = units(&mut e, json!({"format": "au"}));
        assert!(first > 0, "Apple's own units are always there");
        // A plain list that read the system's list again would count each time. Another test can count in between, but
        // not every time: one plain list without a count is enough.
        let kept = (0..100).any(|_| {
            let listed = soundcraft_au_host::listings();
            units(&mut e, json!({"format": "au"}));
            soundcraft_au_host::listings() == listed
        });
        assert!(kept, "a plain list answers from the list already made");

        // Only the Audio Units are scanned here: the other hosts would load every plugin installed on this Mac.
        for format in ["clap", "vst3"] {
            e.execute("plugins.set_format", &json!({"format": format, "on": false})).unwrap();
        }
        let listed = soundcraft_au_host::listings();
        let all = e.execute("plugins.scan", &json!({"mode": "all"})).unwrap();
        assert!(soundcraft_au_host::listings() > listed, "plugins.scan reads the system's list again");
        assert_eq!(all["scanned"], json!(first), "mode all counts every unit: {all}");
        assert_eq!(e.execute("plugins.scan", &json!({})).unwrap()["scanned"], json!(0), "and a scan for new ones none: all were listed");

        let listed = soundcraft_au_host::listings();
        let before = e.plugin_marks.changes();
        assert_eq!(units(&mut e, json!({"format": "au", "scan": true})), first, "nothing was installed in between");
        assert!(soundcraft_au_host::listings() > listed, "a scanning list reads it again too");
        assert!(e.plugin_marks.changes() > before, "and open windows are told");

        // With the format switched off nothing of it is read.
        e.execute("plugins.set_format", &json!({"format": "au", "on": false})).unwrap();
        assert_eq!(e.execute("plugins.scan", &json!({"mode": "all"})).unwrap()["scanned"], json!(0));
    }

    /// The id a list gives for an Audio Unit is the one `mix.insert` takes.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_listed_audio_unit_inserts_by_its_id() {
        let mut e = Engine::default();
        e.set_settings_dir(&settings_dir("au-insert"));
        let list = e.execute("plugins.list", &json!({"format": "au", "search": "AUBandpass"})).unwrap();
        let bandpass = list["plugins"].as_array().and_then(|a| a.iter().find(|d| d["id"] == "au:aufx:bpas:appl")).cloned().unwrap_or_default();
        assert_eq!(bandpass["kind"], json!("effect"), "Apple AUBandpass is listed as an effect: {list}");
        e.execute("track.new", &json!({})).unwrap();
        let t = e.session().tracks[0].id.0;
        let r = e.execute("mix.insert", &json!({"track": t, "plugin": bandpass["id"]}));
        assert_eq!(r.map(|v| v["plugin"].clone()), Ok(json!("au:aufx:bpas:appl")));
    }
}
