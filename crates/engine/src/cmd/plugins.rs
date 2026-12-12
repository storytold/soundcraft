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
            "{search?, format?: builtin|clap|vst3|au, kind?: effect|instrument, category?, vendor?, favorites?: bool, hidden?: bool, scan?: bool} → {plugins: [{id, name, vendor, format, kind, category, version, favorite, hidden}], saved: bool} — favorites first; hidden plugins only with hidden: true; scan: true scans hosts that haven't yet",
            always,
            list
        ),
        cmd!(
            query "plugins.set_favorite",
            "Set Favorite Plugin",
            [],
            None,
            "{plugin, value?: bool} — toggles without value; kept per user, not in the session; never scans or loads a plugin → {plugin, favorite, saved, checked: false when no scan has listed it yet}",
            always,
            |e, p| set_mark(e, p, Mark::Favorite)
        ),
        cmd!(
            query "plugins.set_hidden",
            "Set Hidden Plugin",
            [],
            None,
            "{plugin, value?: bool} — toggles without value; kept per user, not in the session; never scans or loads a plugin → {plugin, hidden, saved, checked: false when no scan has listed it yet}",
            always,
            |e, p| set_mark(e, p, Mark::Hidden)
        ),
    ]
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
    let lower = |key| str_param(p, key).map(str::to_lowercase).filter(|s| !s.is_empty());
    let (search, category, vendor) = (lower("search"), lower("category"), lower("vendor"));
    let favorites_only = p.get("favorites").and_then(Value::as_bool).unwrap_or(false);
    let hidden_only = p.get("hidden").and_then(Value::as_bool).unwrap_or(false);
    let scan = p.get("scan").and_then(Value::as_bool).unwrap_or(false);
    // A call kept out of the settings folder sees no saved marks, without changing what the
    // engine holds for everyone else.
    let (note, readable) = e.plugin_marks.refresh(false);
    if let Some(note) = note {
        e.message(note);
    }
    let saved = e.plugin_marks.saved_as(readable);
    let marks = &e.plugin_marks.current_as(readable);
    let mut found: Vec<(bool, PluginEntry)> = plugin_catalog::entries(scan)
        .into_iter()
        .filter(|x| marks.is_hidden(&x.id) == hidden_only)
        .filter(|x| !favorites_only || marks.is_favorite(&x.id))
        .filter(|x| format.is_none_or(|f| x.format == f) && kind.is_none_or(|k| x.kind == k))
        .filter(|x| category.as_deref().is_none_or(|c| x.category == c))
        .filter(|x| vendor.as_deref().is_none_or(|v| x.vendor.to_lowercase() == v))
        .filter(|x| search.as_deref().is_none_or(|s| [x.name.as_str(), x.vendor.as_str(), x.category].iter().any(|f| f.to_lowercase().contains(s))))
        .map(|x| (marks.is_favorite(&x.id), x))
        .collect();
    // Favorites first, then by name; the id breaks ties so the order never changes between calls.
    found.sort_by(|(fa, a), (fb, b)| fb.cmp(fa).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())).then_with(|| a.id.cmp(&b.id)));
    let plugins: Vec<Value> = found
        .into_iter()
        .map(|(favorite, x)| {
            let hidden = marks.is_hidden(&x.id);
            let mut v = json!(x);
            v["favorite"] = json!(favorite);
            v["hidden"] = json!(hidden);
            v
        })
        .collect();
    Ok(json!({"plugins": plugins, "saved": saved}))
}

/// Sets or toggles one mark and saves the marks when there is a settings folder. Marking needs a
/// plugin the engine knows; unmarking doesn't, so a plugin that has gone can still be cleared.
fn set_mark(e: &mut Engine, p: &Value, mark: Mark) -> Result<Value> {
    let (id, key) = match mark {
        Mark::Favorite => ("plugins.set_favorite", "favorite"),
        Mark::Hidden => ("plugins.set_hidden", "hidden"),
    };
    let plugin = str_param(p, "plugin").filter(|s| !s.is_empty()).ok_or_else(|| bad(id, "`plugin` required"))?.to_string();
    let value = match p.get("value") {
        None | Some(Value::Null) => None,
        Some(v) => Some(v.as_bool().ok_or_else(|| bad(id, "`value` must be true or false"))?),
    };
    if let Some(note) = e.plugin_marks.refresh(false).0 {
        e.message(note);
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
        for left_out in [json!({}), json!({"format": null, "kind": null})] {
            assert!(e.execute("plugins.list", &left_out).is_ok(), "left out, they don't filter: {left_out}");
        }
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
}
