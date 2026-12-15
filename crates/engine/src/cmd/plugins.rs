//! The plugin catalog (`plugins.list`) and the user's marks on it (`plugins.set_favorite`,
//! `plugins.set_hidden`), so the Plugins window and an agent see and change the same list.
//!
//! The marks are user settings, not session edits: like `mix.insert_state`, the commands that set
//! them take no undo step and stay out of the command journal, so replaying a recorded macro
//! never changes someone's favorites.
use super::{CommandSpec, always, bad, str_param};

use crate::plugin_catalog::{self, Format, Kind, Known, Mark, PluginEntry, SetOutcome};
use crate::{Engine, Result, cmd};
use serde_json::{Value, json};

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(
            query "plugins.list",
            "List Plugin Catalog",
            [],
            None,
            "{search?, format?: builtin|clap|vst3|au, kind?: effect|instrument, category?, vendor?, favorites?: bool, hidden?: bool, recent?: bool, all?: bool, scan?: bool} → {plugins: [{id, name, vendor, format, kind, category, version, path?, status: new|scanned|disabled, favorite, hidden, thumbnail?: path}], total, failures: [{format, path, reason}], saved: bool} — favorites first (recent: true lists the plugins mix.insert / mix.instrument put in lately, newest first, at most 20); hidden plugins only with hidden: true, every plugin (hidden and switched-off formats too) with all: true; total counts every plugin known; scan: true scans switched-on hosts that haven't yet",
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
            "{} → {formats: [{format, on, standard: [path], folders: [path]}], saved} — the formats scanned and the folders searched; never scans",
            always,
            |e, p| warned(e, p, settings)
        ),
        cmd!(
            query "plugins.set_format",
            "Switch Plugin Format",
            [],
            None,
            "{format: clap|vst3|au, on?: bool} — toggles without on; a format switched off is not scanned and its plugins are not offered; kept per user → {format, on, saved}",
            always,
            |e, p| warned(e, p, set_format)
        ),
        cmd!(
            query "plugins.add_folder",
            "Add Plugin Folder",
            [],
            None,
            "{format: clap|vst3, path} — a folder to scan on top of the standard ones; scanned now if the format has scanned before; kept per user → {format, folders: [path], saved}",
            always,
            |e, p| warned(e, p, |e, p| folder(e, p, true))
        ),
        cmd!(
            query "plugins.remove_folder",
            "Remove Plugin Folder",
            [],
            None,
            "{format: clap|vst3, path} — stop scanning an added folder; its plugins leave the list → {format, folders: [path], saved}",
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
            "{mode?: new|all, plugin?, file?} — new (default) reads only plugin files that are new or changed, all reads every file again, plugin reads that plugin's file again, file reads again a file a scan couldn't load (a path from plugins.list failures); switched-off formats are skipped; loads plugin binaries, so it can take a while → {scanned: count, failures: count}",
            always,
            |e, p| warned(e, p, scan)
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
            "{plugins?: [id]} — clears the new mark (every listed plugin without plugins); kept per user → {count, saved}",
            always,
            |e, p| warned(e, p, mark_seen)
        ),
    ]
}

const FORMATS: [Format; 3] = [Format::Clap, Format::Vst3, Format::Au];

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
    if !warnings.is_empty() {
        v["warnings"] = json!(warnings);
        if new > warnings.len() {
            v["warnings_dropped"] = json!(new - warnings.len());
        }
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

/// Reports a change that couldn't be saved, when there is a settings folder to save to.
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
            json!({"format": f.id(), "on": marks.format_on(f), "standard": standard.iter().map(path).collect::<Vec<_>>(), "folders": marks.folders(f).iter().map(path).collect::<Vec<_>>()})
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
    // Taken exactly as given (a name may end in a space); only a blank one is refused.
    let given = str_param(p, "path").filter(|s| !s.trim().is_empty()).ok_or_else(|| bad(id, "`path` required"))?;
    // Kept as the absolute folder it names now, so a later run from another working folder finds the same one.
    let absolute = std::path::absolute(given).map_or_else(|_| given.to_string(), |a| a.display().to_string());
    if add {
        // Scanning reads every file in the folder: the automation roots in force must allow it.
        crate::file_access::check_read(std::path::Path::new(&absolute)).map_err(|e| bad(id, e.to_string()))?;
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
    // The folder's plugins come in (or a removed one's leave) at once, when its format is on and its host has
    // scanned already; otherwise at the next scan. Folder settings alone never load anything.
    if policy.format_on(format) {
        let scanned = match format {
            Format::Clap => soundcraft_clap_host::cached().is_some().then(soundcraft_clap_host::scan_new).is_some(),
            _ => soundcraft_vst3_host::cached().is_some().then(soundcraft_vst3_host::scan_new).is_some(),
        };
        if scanned {
            e.plugin_marks.touch();
        }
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
    let marks = marks_now(e);
    // What runs follows the switches last read, even for a call that can't read them (it never sees them).
    let policy = e.plugin_marks.in_force();
    let (clap_on, vst3_on) = (policy.format_on(Format::Clap), policy.format_on(Format::Vst3));
    if let Some(file) = file {
        // Only a file a scan already tried: the command loads what it reads, so it takes no other path.
        let (format, path) = [(Format::Clap, soundcraft_clap_host::scan_failures()), (Format::Vst3, soundcraft_vst3_host::scan_failures())]
            .into_iter()
            .filter(|(f, _)| policy.format_on(*f))
            .find_map(|(f, list)| list.into_iter().find(|(path, _)| path.display().to_string() == file).map(|(path, _)| (f, path)))
            .ok_or_else(|| bad(ID, format!("`{file}` isn't a file a scan couldn't load (plugins.list failures)")))?;
        // Counted once the scan is going to run: a refused one changes nothing.
        e.plugin_marks.touch();
        return Ok(rescan_one(format, &path));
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
        e.plugin_marks.touch();
        return Ok(rescan_one(entry.format, &path));
    }
    let all = match mode.unwrap_or("new") {
        "new" => false,
        "all" => true,
        m => return Err(bad(ID, format!("unknown mode `{m}` (new or all)"))),
    };
    e.plugin_marks.touch();
    let mut scanned = 0;
    if clap_on {
        scanned += if all { soundcraft_clap_host::rescan() } else { soundcraft_clap_host::scan_new() }.len();
    }
    if vst3_on {
        scanned += if all { soundcraft_vst3_host::rescan() } else { soundcraft_vst3_host::scan_new() }.len();
    }
    let failures = failures(&marks).len();
    Ok(json!({"scanned": scanned, "failures": failures}))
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
            a.iter().map(|v| v.as_str().map(str::to_string).ok_or_else(|| bad(ID, "`plugins` must list ids"))).collect::<Result<_>>()?
        }
        Some(_) => return Err(bad(ID, "`plugins` must list ids")),
    };
    let saved = e.plugin_marks.set_each(Mark::Seen, &ids, true);
    let saved = note_unsaved(e, &saved);
    Ok(json!({"count": ids.len(), "saved": saved}))
}

/// The files the switched-on hosts couldn't load.
/// Read one plugin file again: how many plugins it holds, or why it couldn't be loaded.
fn rescan_one(format: Format, path: &std::path::Path) -> Value {
    let read = match format {
        Format::Clap => soundcraft_clap_host::rescan_file(path).map_err(|e| e.to_string()),
        _ => soundcraft_vst3_host::rescan_file(path).map_err(|e| e.to_string()),
    };
    match read {
        Ok(n) => json!({"scanned": n, "failures": 0}),
        Err(why) => json!({"scanned": 0, "failures": 1, "reason": why}),
    }
}

fn failures(marks: &plugin_catalog::SavedMarks) -> Vec<Value> {
    let mut out = Vec::new();
    for (format, list) in [(Format::Clap, soundcraft_clap_host::scan_failures()), (Format::Vst3, soundcraft_vst3_host::scan_failures())] {
        if marks.format_on(format) {
            out.extend(list.into_iter().map(|(path, reason)| json!({"format": format.id(), "path": path.display().to_string(), "reason": reason})));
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
    Ok(json!({"plugins": plugins, "total": total, "failures": failures(marks), "saved": saved}))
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
        SetOutcome::Done { value, saved: Ok(()) } => (value, true),
        SetOutcome::Done { value, saved: Err(why) } => {
            // Without a settings folder there is nothing to report: the result says it.
            if e.plugin_marks.has_dir() {
                e.message(format!("plugin favorites not saved: {why}"));
            }
            (value, false)
        }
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
        let started = std::time::Instant::now();
        let r = e.execute("plugins.set_favorite", &json!({"plugin": plugin, "value": true})).unwrap();
        let took = started.elapsed();
        assert_eq!(r["saved"], false, "{r}");
        assert_eq!(r["favorite"], true, "the mark still holds for this run");
        assert!(took < crate::plugin_catalog::LOCK_WAIT * 10, "gave up after {took:?}, not long past the wait");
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
        a.set_settings_dir(&dir);
        let r = a.execute("plugins.mark_seen", &json!({"plugins": ["clap:com.example.gone"]})).unwrap();
        assert_eq!((r["count"].clone(), r["saved"].clone()), (json!(1), json!(true)), "{r}");
        assert!(a.execute("plugins.mark_seen", &json!({"plugins": "clap:com.example.gone"})).is_err(), "a list of ids, not one");
        let text = std::fs::read_to_string(dir.join(crate::plugin_catalog::PREFS_FILE)).unwrap();
        assert!(text.contains("clap:com.example.gone"), "{text}");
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
        let extra = agent.join("extra");
        std::fs::create_dir_all(&extra).unwrap();
        let r = confine(Some(&roots), || e.execute("plugins.add_folder", &json!({"format": "clap", "path": extra.display().to_string()})).unwrap());
        let listed: Vec<String> = r["folders"].as_array().unwrap().iter().filter_map(|f| f.as_str().map(str::to_string)).collect();
        assert!(!listed.iter().any(|f| f.contains("saved-folder")), "the reply leaves out saved folders it can't read: {r}");
        assert!(listed.iter().any(|f| f.contains("extra")), "and lists its own: {r}");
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
        assert!(clean.get("warnings").is_none(), "no warning once the file was moved aside: {clean}");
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
}
