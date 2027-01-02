//! Named sets of shortcuts (#72): the changes a person keeps under a name, to pick from. SoundCraft's own shortcuts are a
//! set too, [`DEFAULT_SET`], which cannot be changed.
//!
//! A set holds what [`UiState::shortcuts`](crate::UiState::shortcuts) holds, in the same form, and the rules for a changed
//! shortcut are the same: no keys for two commands, none for a command that keeps its own, and a change of a command this
//! build does not know stays as it is. Putting a set in force copies it there; what is changed after that is in the set
//! once it is stored.
//!
//! The shared Keyboard Shortcuts dialog keeps its sets as [`Profiles`]: [`Sets::profiles`] makes them of these, and
//! [`Sets::follow`] takes the edited ones back. The names, how many sets there can be and the form of a set in a file are
//! the shared library's.

use super::{Rebinds, chord_here, has_default_somewhere, known, on_mac, on_platform, registry_form, takes_keys};
use crate::SoundApp;
use craft_keymap::{Builtins, Overrides, ProfileError, Profiles};
use serde_json::{Value, json};
use soundcraft_engine::{file_access, io};
use std::collections::BTreeMap;
use std::path::Path;

/// The name of SoundCraft's own shortcuts among the sets.
pub const DEFAULT_SET: &str = "SoundCraft";

/// The sets that are not the person's, as the shared library takes them.
pub(crate) fn builtins() -> Vec<(&'static str, Overrides)> {
    vec![(DEFAULT_SET, Overrides::new())]
}

/// The sets the person keeps, and the one in use.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Sets {
    /// The name of the set in use; empty for SoundCraft's own shortcuts.
    pub active: String,
    /// Name → the changes the set holds.
    pub sets: BTreeMap<String, Rebinds>,
}

/// What Cancel in the Keyboard Shortcuts dialog goes back to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Before {
    pub shortcuts: Rebinds,
    pub sets: Sets,
}

impl Before {
    /// The shortcuts and the sets as they are now.
    pub(crate) fn of(ui: &crate::UiState) -> Before {
        Before { shortcuts: ui.shortcuts.clone(), sets: ui.shortcut_sets.clone() }
    }
}

impl Sets {
    /// The name of the set in use.
    pub fn active_name(&self) -> &str {
        if self.sets.contains_key(&self.active) { &self.active } else { DEFAULT_SET }
    }

    /// The names of the sets, SoundCraft's own first.
    pub fn names(&self) -> Vec<&str> {
        std::iter::once(DEFAULT_SET).chain(self.sets.keys().map(String::as_str)).collect()
    }

    /// The shortcuts of the set `name`.
    pub fn get(&self, name: &str) -> Option<Rebinds> {
        self.sets.get(name).cloned().or_else(|| (name == DEFAULT_SET).then(Rebinds::default))
    }

    /// Whether `now`, the shortcuts in force, are other than those of the set in use.
    pub fn is_modified(&self, now: &Rebinds, mac: bool) -> bool {
        self.get(self.active_name()).is_none_or(|set| set.overrides(mac) != now.overrides(mac))
    }

    /// The sets as the shared dialog edits them. One whose name the shared library does not take, which only a file changed
    /// by hand has, is not offered there.
    pub(crate) fn profiles(&self, mac: bool) -> Profiles {
        let builtins = builtins();
        let mut profiles = Profiles::default();
        for (name, set) in self.sets.iter().filter(|(name, _)| craft_keymap::profiles::set_name(name).as_ref() == Some(*name)) {
            let _ = profiles.save_as(name, set.overrides(mac), &builtins);
        }
        // The one added last is in use until another is picked.
        if profiles.select(self.active_name(), &builtins).is_err() {
            let _ = profiles.select(DEFAULT_SET, &builtins);
        }
        profiles
    }

    /// Takes over what was changed in `profiles`, which [`Sets::profiles`] made. `now` are the shortcuts in force, which a
    /// new set can hold. A set that was not changed stays as it is, and so does one that was not offered.
    pub(crate) fn follow(&mut self, profiles: &Profiles, now: &Rebinds, mac: bool) {
        let was = self.profiles(mac);
        let old = std::mem::take(&mut self.sets);
        // A copy or a renamed set is the one it was made of, with the keys only another system has. Several can look the same
        // here: a renamed one is the one whose name is gone, and a new one is made of the shortcuts in force.
        let copied = |overrides: &Overrides| {
            let same = |gone: bool| {
                let mut sets = was.sets().iter().filter(|(name, o)| *o == overrides && (!gone || !profiles.sets().contains_key(*name)));
                sets.next().and_then(|(name, _)| old.get(name))
            };
            let from = same(true).or_else(|| (now.overrides(mac) == *overrides).then_some(now));
            from.or_else(|| same(false)).cloned()
        };
        for (name, overrides) in profiles.sets() {
            let set = match old.get(name) {
                Some(set) if was.sets().get(name) == Some(overrides) => set.clone(),
                Some(set) => set.with(overrides, mac),
                None => copied(overrides).unwrap_or_else(|| Rebinds::default().with(overrides, mac)),
            };
            self.sets.insert(name.clone(), set);
        }
        for (name, set) in old {
            if !was.sets().contains_key(&name) {
                self.sets.entry(name).or_insert(set);
            }
        }
        let builtins = builtins();
        let active = profiles.active_name(&builtins);
        self.active = if active == DEFAULT_SET { String::new() } else { active.to_owned() };
    }

    /// Changes the sets with `change`, by the shared library's rules for them.
    fn edit<T>(
        &mut self,
        now: &Rebinds,
        mac: bool,
        change: impl FnOnce(&mut Profiles, &Builtins<'_>) -> Result<T, ProfileError>,
    ) -> Result<T, String> {
        let mut profiles = self.profiles(mac);
        let answer = change(&mut profiles, &builtins()).map_err(|e| e.to_string())?;
        self.follow(&profiles, now, mac);
        Ok(answer)
    }

    /// Puts the shortcuts of the set `name` in force, in the place of `now`.
    pub(crate) fn pick(&mut self, name: &str, now: &mut Rebinds, mac: bool) -> Result<(), String> {
        let mut set = self.get(name).ok_or_else(|| no_set(name))?;
        set.check(mac).map_err(|e| format!("the set `{name}` cannot be used: {e}"))?;
        self.edit(now, mac, |profiles, builtins| profiles.select(name, builtins))?;
        *now = set;
        Ok(())
    }

    /// Keeps `now`, the shortcuts in force, as the set `name`, which is then in use.
    fn store(&mut self, name: &str, now: &Rebinds, mac: bool) -> Result<(), String> {
        let name = self.edit(now, mac, |profiles, builtins| profiles.save_as(name, now.overrides(mac), builtins))?;
        self.sets.insert(name, now.clone());
        Ok(())
    }

    /// Adds the set of `file`, which [`checked_file`] read as `set`, and puts it in force in the place of `now`. It is no copy
    /// of a set that looks the same here, so it holds what its file has. Returns its name.
    fn import(&mut self, file: &str, set: &Rebinds, now: &mut Rebinds, mac: bool) -> Result<String, String> {
        let name = self.edit(now, mac, |profiles, builtins| profiles.import(file, builtins))?;
        self.sets.insert(name.clone(), set.clone());
        now.clone_from(set);
        Ok(name)
    }

    /// Writes the sets as the commands keep them on this system, for [`Rebinds::check`]. Refused are shortcuts that it
    /// refuses, a name the shared library refuses, and a set in use that is not there.
    pub fn check(&mut self, mac: bool) -> Result<(), String> {
        let (builtins, mut names) = (builtins(), Profiles::default());
        for (name, set) in &mut self.sets {
            let refused = |why: &str| format!("the set `{name}`: {why}");
            set.check(mac).map_err(|e| refused(&e))?;
            let kept = names.save_as(name, Overrides::new(), &builtins).map_err(|e| refused(&e.to_string()))?;
            if kept != *name {
                return Err(refused("a name has no spaces around it"));
            }
        }
        if self.active == DEFAULT_SET {
            self.active.clear();
        }
        if self.active.is_empty() || self.sets.contains_key(&self.active) { Ok(()) } else { Err(no_set(&self.active)) }
    }
}

fn no_set(name: &str) -> String {
    format!("no set `{name}`")
}

/// The text of a set's file as this build and this system can take it, the set it has then, and the shortcuts left out of
/// it: those that cannot be pressed here. Refused is a file that gives the same keys to two commands. One that is no set at
/// all comes back as it is: what it is given to then says why it refuses it.
pub(crate) fn checked_file(file: &str, mac: bool) -> Result<(String, Rebinds, Vec<String>), String> {
    let mut read = Profiles::default();
    let Ok(name) = read.import(file, &[]) else { return Ok((file.to_owned(), Rebinds::default(), Vec::new())) };
    let (set, left_out) = on_platform(mac, || from_file(read.active_overrides(&[]), mac))?;
    let mut checked = Profiles::default();
    let file = checked.save_as(&name, set.overrides(mac), &[]).and_then(|name| checked.export(&name, &[]));
    Ok((file.map_err(|e| e.to_string())?, set, left_out))
}

/// The shortcuts a file has for a set, and those left out.
fn from_file(overrides: &Overrides, mac: bool) -> Result<(Rebinds, Vec<String>), String> {
    let (mut set, mut left_out) = (Rebinds::default(), Vec::new());
    for (id, texts) in overrides.iter() {
        let Some(id) = known(id) else {
            let chords = texts.iter().map(|t| registry_form(t, mac).unwrap_or_else(|| t.clone())).collect();
            set.0.insert(id.to_owned(), chords);
            continue;
        };
        // One that keeps its keys is in the file with those that no other command was given, which follow from the rest.
        if !takes_keys(id) {
            continue;
        }
        let mut chords = Vec::new();
        for text in texts {
            match registry_form(text, mac).and_then(|chord| chord_here(id, &chord, mac).ok()) {
                Some(chord) => chords.push(chord),
                None => left_out.push(text.clone()),
            }
        }
        // With no keys in the file it has none. With none of them left it has its default, as before the change.
        if !chords.is_empty() || texts.is_empty() && has_default_somewhere(id) {
            set.0.insert(id.to_owned(), chords);
        }
    }
    set.check(mac)?;
    Ok((set, left_out))
}

/// What a call of [`command`] asks for beside the names of the sets.
enum Ask<'a> {
    Read,
    Use,
    Store,
    Rename(&'a str),
    Delete,
    Export(&'a str),
    Import(&'a str),
}

fn ask(p: &Value) -> Result<Ask<'_>, String> {
    let mut asked = Vec::new();
    if flag(p, "store")? {
        asked.push(Ask::Store);
    }
    if flag(p, "delete")? {
        asked.push(Ask::Delete);
    }
    if let Some(name) = string(p, "rename")? {
        asked.push(Ask::Rename(name));
    }
    if let Some(path) = string(p, "export")? {
        asked.push(Ask::Export(path));
    }
    if let Some(path) = string(p, "import")? {
        asked.push(Ask::Import(path));
    }
    if asked.len() > 1 {
        return Err("give one of `store`, `rename`, `delete`, `export` and `import`".into());
    }
    Ok(asked.pop().unwrap_or(if p.get("set").is_some() { Ask::Use } else { Ask::Read }))
}

fn flag(p: &Value, key: &str) -> Result<bool, String> {
    p.get(key).map_or(Ok(false), |v| v.as_bool().ok_or_else(|| format!("`{key}` must be true or false")))
}

fn string<'a>(p: &'a Value, key: &str) -> Result<Option<&'a str>, String> {
    p.get(key).map(|v| v.as_str().ok_or_else(|| format!("`{key}` must be text"))).transpose()
}

/// `ui.shortcut_set`: `{}` names the sets, `{set}` puts one in force. With `store` the shortcuts in force are kept as the
/// set; `rename`, `delete` and `export` (a path) are about it too, the one in use when `set` is not given. `import` (a path)
/// adds the set of a file and puts it in force. Returns `{set, modified, sets}`: the set in use, whether the shortcuts in
/// force are other than its own, and every set.
pub fn command(app: &mut SoundApp, p: &Value) -> Result<Value, String> {
    let mac = on_mac(app);
    let asked = ask(p)?;
    // What was changed in an open dialog comes first, so that it is what a set is stored of.
    crate::panels::keyboard_shortcuts::finish(app);
    let name = string(p, "set")?.unwrap_or(app.ui.shortcut_sets.active_name()).to_owned();
    let mut left_out = Vec::new();
    match asked {
        Ask::Read => {}
        Ask::Use => use_set(app, &name, mac)?,
        Ask::Store => {
            let now = app.ui.shortcuts.clone();
            change(app, |_, sets| sets.store(&name, &now, mac))?;
        }
        Ask::Rename(to) => change(app, |now, sets| sets.edit(now, mac, |profiles, builtins| profiles.rename(&name, to, builtins)).map(drop))?,
        Ask::Delete => delete(app, &name, mac)?,
        Ask::Export(path) => export(app, &name, path, flag(p, "replace")?, mac)?,
        Ask::Import(_) if p.get("set").is_some() => return Err("a set that is imported has the name its file gives it: leave out `set`".into()),
        Ask::Import(path) => left_out = import(app, path, mac)?,
    }
    let sets = &app.ui.shortcut_sets;
    let mut answer = json!({"set": sets.active_name(), "modified": sets.is_modified(&app.ui.shortcuts, mac), "sets": sets.names()});
    if !left_out.is_empty() {
        answer["left_out"] = json!(left_out);
    }
    Ok(answer)
}

/// Makes a change that a command asked for, which Cancel in an open dialog does not undo.
fn change<T>(app: &mut SoundApp, change: impl Fn(&mut Rebinds, &mut Sets) -> Result<T, String>) -> Result<T, String> {
    crate::panels::keyboard_shortcuts::change(app, change)
}

fn use_set(app: &mut SoundApp, name: &str, mac: bool) -> Result<(), String> {
    change(app, |now, sets| sets.pick(name, now, mac))
}

/// Deletes a set. When it was the one in use, SoundCraft's own shortcuts are in force after that, as in the dialog.
fn delete(app: &mut SoundApp, name: &str, mac: bool) -> Result<(), String> {
    change(app, |now, sets| {
        let in_use = sets.active_name() == name;
        sets.edit(now, mac, |profiles, builtins| profiles.delete(name, builtins))?;
        if in_use {
            *now = Rebinds::default();
        }
        Ok(())
    })
}

fn export(app: &SoundApp, name: &str, path: &str, replace: bool, mac: bool) -> Result<(), String> {
    let file = app.ui.shortcut_sets.profiles(mac).export(name, &builtins()).map_err(|e| e.to_string())?;
    // First, so that a path that may not be written is not said to be there.
    file_access::check_write(path)?;
    if !replace && io::replaces(&app.engine, "ui.shortcut_set", Path::new(path)) {
        return Err(format!("{path} already exists: pass `replace: true` to replace it"));
    }
    io::write_file(path, file.as_bytes()).map_err(|e| e.to_string())
}

/// Adds the set of a file and puts it in force. Returns the shortcuts left out of it. Refused while the sets of an open dialog
/// and those Cancel goes back to would number its name differently: Cancel would rename it.
fn import(app: &mut SoundApp, path: &str, mac: bool) -> Result<Vec<String>, String> {
    let file = io::read_text(path).map_err(|e| e.to_string())?;
    let (file, set, left_out) = checked_file(&file, mac)?;
    let first = std::cell::OnceCell::new();
    change(app, |now, sets| {
        let name = sets.import(&file, &set, now, mac)?;
        let in_dialog = first.get_or_init(|| name.clone());
        if *in_dialog == name { Ok(()) } else { Err(format!("the set would be `{in_dialog}` after OK and `{name}` after Cancel")) }
    })?;
    Ok(left_out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(changes: Value) -> Rebinds {
        serde_json::from_value(changes).unwrap()
    }

    /// The saved UI state is read as it is, so it can hold a set with a name that the dialog does not take, and shortcuts
    /// only another system has. Renaming one set in the dialog loses none of that.
    #[test]
    fn an_edit_in_the_dialog_loses_nothing_it_does_not_show() {
        for mac in [true, false] {
            let film = set(json!({"session.save": ["F9"], "session.save_as": ["Ctrl+F8"], "a.later_command": ["K"]}));
            let odd = set(json!({"session.save": ["F7"]}));
            let mut sets = Sets { active: "Film".into(), sets: [("Film".into(), film.clone()), (" odd ".into(), odd.clone())].into() };
            let mut profiles = sets.profiles(mac);
            assert_eq!(profiles.sets().keys().collect::<Vec<_>>(), ["Film"]);
            profiles.rename("Film", "Sound", &builtins()).unwrap();
            sets.follow(&profiles, &Rebinds::default(), mac);
            assert_eq!(sets, Sets { active: "Sound".into(), sets: [("Sound".into(), film), (" odd ".into(), odd)].into() });
        }
    }

    /// Sets that differ only in keys another system has look the same here. The renamed one keeps its own.
    #[test]
    fn a_renamed_set_is_not_taken_for_another_that_looks_the_same() {
        let own = |key: &str| set(json!({"session.save_as": [key]}));
        let mut sets = Sets { active: "Beta".into(), sets: [("Alpha".into(), own("Ctrl+F8")), ("Beta".into(), own("Ctrl+F7"))].into() };
        assert_eq!(sets.sets["Alpha"].overrides(false), sets.sets["Beta"].overrides(false));
        sets.edit(&own("Ctrl+F8"), false, |profiles, builtins| profiles.rename("Beta", "Gamma", builtins)).unwrap();
        assert_eq!(sets, Sets { active: "Gamma".into(), sets: [("Alpha".into(), own("Ctrl+F8")), ("Gamma".into(), own("Ctrl+F7"))].into() });
    }

    /// Cmd+, is Preferences on a Mac and another command elsewhere. A set that gives it away takes it from the command that
    /// has it on the system the set is for, whichever system this is, and still does after a way through a file.
    #[test]
    fn a_set_takes_keys_from_the_command_that_has_them_on_its_system() {
        for (mac, holder) in [(true, "setup.preferences"), (false, "clip.identify_sync_point")] {
            let film = set(json!({"session.save": ["Cmd+,"]}));
            let mut sets = Sets { active: "Film".into(), sets: [("Film".into(), film.clone())].into() };
            assert!(!sets.is_modified(&film, mac));
            let file = sets.profiles(mac).export("Film", &builtins()).unwrap();
            let (file, set, left_out) = checked_file(&file, mac).unwrap();
            assert!(left_out.is_empty(), "{left_out:?}");
            sets.import(&file, &set, &mut film.clone(), mac).unwrap();
            let read = sets.get("Film 2").unwrap();
            for set in [&film, &read] {
                assert_eq!((set.shortcut_on("session.save", mac).as_deref(), set.shortcut_on(holder, mac)), (Some("Cmd+,"), None));
            }
            assert_eq!(read.overrides(mac), film.overrides(mac));
            let kept = read.overrides(mac).iter().map(|(id, _)| id.to_owned()).collect::<Vec<_>>();
            assert!(kept.iter().any(|id| id == holder), "{mac}: {kept:?}");
        }
    }

    /// Preferences has keys by default on a Mac only, another command elsewhere only. A set that leaves such a command
    /// without any still does after a way through a file of the other system.
    #[test]
    fn a_command_left_without_keys_stays_so_on_the_way_through_another_system() {
        for (mac, holder) in [(true, "setup.preferences"), (false, "clip.identify_sync_point")] {
            let film = set(json!({holder: []}));
            let through = |set: &Rebinds, mac: bool| {
                let sets = Sets { active: "Film".into(), sets: [("Film".into(), set.clone())].into() };
                let file = sets.profiles(mac).export("Film", &builtins()).unwrap();
                let (file, set, _) = checked_file(&file, !mac).unwrap();
                let mut read = Sets::default();
                read.import(&file, &set, &mut Rebinds::default(), !mac).unwrap();
                read.get("Film").unwrap()
            };
            let back = through(&through(&film, mac), !mac);
            assert_eq!(back, film);
            assert_eq!(back.shortcut_on(holder, mac), None);
        }
    }
}
