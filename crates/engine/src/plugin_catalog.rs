//! The plugin catalog: every plugin the engine can insert (built-in and hosted) in one list,
//! and the user's own marks on it (favorites, hidden), which are kept per user in
//! `plugins.json` in the settings folder, never in the session.
use serde::{Deserialize, Serialize};
use soundcraft_dsp::Category;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// The file the marks are kept in, inside the settings folder.
pub const PREFS_FILE: &str = "plugins.json";
/// A larger file isn't read: no real list of marks comes near it.
pub(crate) const MAX_PREFS_BYTES: u64 = 4 * 1024 * 1024;
/// The operating system's lock on this file is held while one engine reads, changes and writes
/// the marks, so two (the app and the CLI) never save over each other. The file stays; the lock
/// ends with the save, or with its process.
pub(crate) const LOCK_FILE: &str = "plugins.json.lock";
/// How long a save waits for another to finish before keeping its change for this run only.
pub(crate) const LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

/// Where a plugin comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Format {
    Builtin,
    Clap,
    Vst3,
    Au,
}

impl Format {
    pub const ALL: [Self; 4] = [Self::Builtin, Self::Clap, Self::Vst3, Self::Au];

    pub const fn id(self) -> &'static str {
        match self {
            Self::Builtin => "builtin",
            Self::Clap => "clap",
            Self::Vst3 => "vst3",
            Self::Au => "au",
        }
    }

    pub fn parse(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|f| f.id() == id)
    }
}

/// An effect goes in an insert slot, an instrument on an instrument track.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Effect,
    Instrument,
}

impl Kind {
    pub const fn id(self) -> &'static str {
        match self {
            Self::Effect => "effect",
            Self::Instrument => "instrument",
        }
    }

    pub fn parse(id: &str) -> Option<Self> {
        [Self::Effect, Self::Instrument].into_iter().find(|k| k.id() == id)
    }
}

/// The id a category goes by in the catalog and its filters.
pub const fn category_id(c: Category) -> &'static str {
    match c {
        Category::Eq => "eq",
        Category::Dynamics => "dynamics",
        Category::PitchShift => "pitch_shift",
        Category::Reverb => "reverb",
        Category::Delay => "delay",
        Category::Modulation => "modulation",
        Category::Harmonic => "harmonic",
        Category::Dither => "dither",
        Category::Instrument => "instrument",
        Category::Other => "other",
    }
}

/// One plugin in the catalog.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PluginEntry {
    /// The id `mix.insert` and `mix.instrument` take.
    pub id: String,
    pub name: String,
    pub vendor: String,
    pub format: Format,
    pub kind: Kind,
    pub category: &'static str,
    /// Empty when the plugin reports none (built-in plugins go with the app's version).
    pub version: String,
    /// The file a CLAP or VST3 plugin was read from; none for built-in plugins and Audio Units.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

/// Every plugin the engine knows about now: the built-in ones, then hosted ones. Hosted lists
/// come from the hosts' last scan; with `scan` a host that hasn't scanned yet scans (the first scan loads every
/// plugin binary, so it can take a while), and one that has keeps its list.
pub fn entries(scan: bool) -> Vec<PluginEntry> {
    entries_with(scan, |_| true)
}

/// [`entries`], scanning only the formats `on` lets scan (a format switched off is never scanned; what an earlier
/// scan found is still listed, for the caller to leave out).
pub fn entries_with(scan: bool, on: impl Fn(Format) -> bool) -> Vec<PluginEntry> {
    let scan_clap = scan && on(Format::Clap);
    let scan_vst3 = scan && on(Format::Vst3);
    let kind = |instrument: bool| if instrument { Kind::Instrument } else { Kind::Effect };
    let mut out: Vec<PluginEntry> = soundcraft_dsp::plugins()
        .iter()
        .map(|p| PluginEntry {
            id: p.id.to_string(),
            name: p.name.to_string(),
            vendor: "SoundCraft".to_string(),
            format: Format::Builtin,
            kind: kind(p.is_instrument),
            category: category_id(p.category),
            version: String::new(),
            path: None,
        })
        .collect();
    if scan_clap || scan_vst3 {
        guard_hosts();
    }
    let clap = if scan_clap { soundcraft_clap_host::scan() } else { soundcraft_clap_host::cached().unwrap_or_default() };
    out.extend(clap.into_iter().map(|d| PluginEntry {
        id: d.id,
        name: d.name,
        vendor: d.vendor,
        format: Format::Clap,
        kind: kind(d.is_instrument),
        category: category_id(d.category),
        version: d.version,
        path: Some(d.path.display().to_string()),
    }));
    let vst3 = if scan_vst3 { soundcraft_vst3_host::scan() } else { soundcraft_vst3_host::cached().unwrap_or_default() };
    out.extend(vst3.into_iter().map(|d| PluginEntry {
        id: d.id,
        name: d.name,
        vendor: d.vendor,
        format: Format::Vst3,
        kind: kind(d.is_instrument),
        category: category_id(d.category),
        version: d.version,
        path: Some(d.path.display().to_string()),
    }));
    // Listing Audio Units only reads the system's component list; no plugin code is loaded.
    out.extend(soundcraft_au_host::scan().into_iter().map(|d| PluginEntry {
        id: d.id,
        name: d.name,
        vendor: d.vendor,
        format: Format::Au,
        kind: kind(d.is_instrument),
        category: category_id(d.category),
        version: d.version,
        path: None,
    }));
    out
}

/// The user's marks, as saved.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedMarks {
    favorites: BTreeSet<String>,
    hidden: BTreeSet<String>,
    /// Hosted plugins the user has seen listed: the rest are new.
    seen: BTreeSet<String>,
    /// Formats switched off (`clap`, `vst3`, `au`): not scanned, and their plugins not offered.
    formats_off: BTreeSet<String>,
    /// Folders scanned on top of the standard ones, as `<format>:<path>`.
    folders: BTreeSet<String>,
    /// How the plugin windows show their lists, as `<setting>=<value>` (see [`VIEW_SETTINGS`]).
    views: BTreeSet<String>,
    /// The plugins inserted lately, newest first, at most [`RECENT_CAP`].
    recent: Vec<String>,
}

/// How many recently inserted plugins are kept.
pub const RECENT_CAP: usize = 20;

/// The view settings the plugin windows keep, each with its values; the first is the default.
pub const VIEW_SETTINGS: [(&str, &[&str]); 2] = [("slot_group", &["category", "maker", "az"]), ("slot_view", &["list", "grid"])];

impl SavedMarks {
    pub fn is_favorite(&self, id: &str) -> bool {
        self.favorites.contains(id)
    }

    pub fn is_hidden(&self, id: &str) -> bool {
        self.hidden.contains(id)
    }

    pub fn is_seen(&self, id: &str) -> bool {
        self.seen.contains(id)
    }

    /// Is the format switched on? Built-in plugins always are.
    pub fn format_on(&self, format: Format) -> bool {
        format == Format::Builtin || !self.formats_off.contains(format.id())
    }

    /// The folders added for a format, in the order they sort.
    pub fn folders(&self, format: Format) -> Vec<PathBuf> {
        let prefix = format!("{}:", format.id());
        self.folders.iter().filter_map(|f| f.strip_prefix(&prefix)).map(PathBuf::from).collect()
    }

    /// The plugins inserted lately, newest first.
    pub fn recent(&self) -> &[String] {
        &self.recent
    }

    fn note_recent(&mut self, id: &str) {
        self.recent.retain(|r| r != id);
        self.recent.insert(0, id.to_string());
        self.recent.truncate(RECENT_CAP);
    }

    /// A view setting's value: the one chosen, else its default.
    pub fn view(&self, setting: &str) -> Option<&'static str> {
        let (_, values) = VIEW_SETTINGS.iter().find(|(s, _)| *s == setting)?;
        values.iter().copied().find(|v| self.views.contains(&format!("{setting}={v}"))).or_else(|| values.first().copied())
    }

    fn has(&self, mark: Mark, id: &str) -> bool {
        match mark {
            Mark::Favorite => self.is_favorite(id),
            Mark::Hidden => self.is_hidden(id),
            Mark::Seen => self.is_seen(id),
            Mark::FormatOff => self.formats_off.contains(id),
            Mark::Folder => self.folders.contains(id),
            Mark::View => self.views.contains(id),
        }
    }

    fn apply(&mut self, (mark, id, value): &(Mark, String, bool)) {
        let set = match mark {
            Mark::Favorite => &mut self.favorites,
            Mark::Hidden => &mut self.hidden,
            Mark::Seen => &mut self.seen,
            Mark::FormatOff => &mut self.formats_off,
            Mark::Folder => &mut self.folders,
            Mark::View => &mut self.views,
        };
        if *value {
            set.insert(id.clone());
        } else {
            set.remove(id);
        }
    }
}

/// One kind of mark a plugin can carry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    Favorite,
    Hidden,
    /// A hosted plugin the user has seen listed.
    Seen,
    /// A format switched off; the id is the format's.
    FormatOff,
    /// An added folder; the id is `<format>:<path>`.
    Folder,
    /// A view setting's value; the id is `<setting>=<value>`.
    View,
}

/// The user's marks on the catalog: `plugins.json` in the settings folder, plus any change this
/// run couldn't save there.
///
/// Nothing is read when the folder is set. The file is read by the command that needs it, so
/// automation roots in force for that call apply to it, and it is read again for every change,
/// so a change made meanwhile by another engine (the CLI while the app is open) is kept: each
/// save writes the file as it is now plus this one change.
#[derive(Debug, Clone, Default)]
pub struct PluginMarks {
    /// The settings folder; `None` keeps the marks for this run only.
    dir: Option<PathBuf>,
    /// The file's marks as last read, and a hash of the bytes they were read from.
    disk: SavedMarks,
    content: Option<u64>,
    /// Could the last call read the settings folder? Its marks show only when it could.
    readable: bool,
    /// Changes this run couldn't save (no folder, a folder the roots leave out, a failed write),
    /// laid over the file's marks for the rest of the run.
    unsaved: Vec<PendingMark>,
    /// Newer in-run values from calls that could not write; these never inherit retry authority.
    run_only: Vec<PendingMark>,
    /// The inserts this run couldn't save to the recent list, newest first: laid over the file's list, and merged
    /// into it at the next save (only these, never a stale copy of the whole list).
    unsaved_recent: Vec<String>,
    /// The inserts a call's roots kept out of the file (it may not write there), newest first: listed for the rest of
    /// the run, but never written by a later save, which may run with more access than that call had. One leaves only
    /// when an insert of the same plugin is saved.
    denied_recent: Vec<String>,
    /// Every plugin this run inserted, newest first, each once: where each of [`Self::denied_recent`] is listed
    /// among the inserts made after it.
    run_recent: Vec<String>,
    /// Counts the changes made through this engine (marks, settings, recent inserts, scans), so a window can tell
    /// that a command from elsewhere changed what it shows.
    changes: u64,
}

#[derive(Debug, Clone)]
struct PendingMark {
    mark: Mark,
    id: String,
    value: bool,
    retryable: bool,
}

impl PluginMarks {
    fn temp_path(dir: &Path) -> PathBuf {
        static SAVES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = SAVES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        dir.join(format!("{PREFS_FILE}.{}.{n}.tmp", std::process::id()))
    }
    /// Marks kept in `dir`'s `plugins.json`, read when first needed.
    pub fn new(dir: &Path) -> Self {
        Self { dir: Some(dir.to_path_buf()), ..Self::default() }
    }

    /// Reads the file (at most [`MAX_PREFS_BYTES`]) and takes its marks when its contents changed
    /// since they were last read (always, with `force`). A missing file has no marks. A file that
    /// can't be used (too large, not JSON) is moved aside as `plugins.json.unreadable` (or the next
    /// free name), unread when too large, so the next save doesn't lose what the user had; the
    /// reason comes back to tell them.
    pub fn refresh(&mut self, force: bool) -> Option<String> {
        // Counted when what this engine shows changed, whatever the cause: another window's save, a file that went
        // away, or a file the caller can (or no longer can) read.
        let before = self.current();
        let note = self.read(force, false);
        if self.current() != before {
            self.changes += 1;
        }
        note
    }

    /// `held` says the caller holds the save lock.
    fn read(&mut self, force: bool, held: bool) -> Option<String> {
        self.readable = false;
        let dir = self.dir.clone()?;
        let path = dir.join(PREFS_FILE);
        let stamp = match crate::io::file_stamp(&path) {
            Ok(s) => s,
            // Outside the automation roots (or not a plain file): not read, nothing shown.
            Err(_) if crate::file_access::check_read(&path).is_err() => return None,
            Err(e) => return Some(format!("plugin favorites not read: {e}")),
        };
        let Some((len, _)) = stamp else {
            (self.disk, self.content, self.readable) = (SavedMarks::default(), None, true);
            return None;
        };
        // The size skips a file already known to be too large; the bounded read catches one that grew.
        let bytes = if len > MAX_PREFS_BYTES { Err(too_large()) } else { read_capped(&path) };
        let content = bytes.as_ref().ok().map(|b| hash(b));
        if !force && content.is_some() && self.content == content {
            self.readable = true;
            return None;
        }
        // Whether the file itself is the problem (too large, not the marks' JSON), as against a read that failed now
        // (a permission or sharing error): that one keeps the marks last read, as a file that can't be opened does.
        let parsed = match bytes {
            Ok(b) => serde_json::from_slice::<SavedMarks>(&b).map_err(|e| (e.to_string(), true)),
            Err(e) => {
                let broken = e == too_large();
                Err((e, broken))
            }
        };
        match parsed {
            Ok(marks) => {
                (self.disk, self.content, self.readable) = (marks, content, true);
                None
            }
            Err((e, false)) => {
                self.content = None;
                Some(format!("plugin favorites not read: {}: {e}", path.display()))
            }
            Err((e, true)) => {
                (self.disk, self.content) = (SavedMarks::default(), None);
                // Moved aside under the save lock, and only if it is still unusable then: a save
                // that replaced it meanwhile is never moved out of the way.
                // Never waiting for it: while another save holds the lock the file is left, and read again next time.
                let lock = if held { None } else { SaveLock::try_take(&dir).ok() };
                let aside = if held || lock.is_some() { free_aside_name(&dir) } else { None };
                let kept = match aside {
                    Some(aside) if unusable(&path) => match crate::io::rename_path(&path, &aside) {
                        Ok(()) => format!("; kept as {}", aside.display()),
                        Err(_) => String::new(),
                    },
                    _ => String::new(),
                };
                drop(lock);
                Some(format!("plugin favorites not read: {}: {e}{kept}", path.display()))
            }
        }
    }

    /// The marks in force: the file's when it could be read, then this run's unsaved changes.
    pub fn current(&self) -> SavedMarks {
        let mut marks = if self.readable { self.disk.clone() } else { SavedMarks::default() };
        for change in &self.unsaved {
            marks.apply(&(change.mark, change.id.clone(), change.value));
        }
        for change in &self.run_only {
            marks.apply(&(change.mark, change.id.clone(), change.value));
        }
        merge_recent(&mut marks.recent, &self.unsaved_recent);
        place_denied(&mut marks.recent, &self.denied_recent, &self.run_recent);
        marks
    }

    /// The settings that steer scans: the file's as last read, kept while this call can't read it (a confined call
    /// never takes a file out of its reach for an empty one), then this run's unsaved changes. Never shown to a caller
    /// that can't read the file: [`Self::current`] is what it sees.
    pub fn in_force(&self) -> SavedMarks {
        let mut marks = self.disk.clone();
        for change in &self.unsaved {
            marks.apply(&(change.mark, change.id.clone(), change.value));
        }
        for change in &self.run_only {
            marks.apply(&(change.mark, change.id.clone(), change.value));
        }
        marks
    }

    /// How many changes went through this engine: compare two reads to see whether anything changed between them.
    pub fn changes(&self) -> u64 {
        self.changes
    }

    /// Gives the plugin hosts the folders saved in the settings file, so a scan in a new run searches them before any
    /// `plugins.*` command has run. Only reads: a file that is missing, can't be read or isn't the marks' JSON gives
    /// the hosts nothing, and nothing is moved aside or remembered (the commands do that, under their own roots).
    pub fn sync_saved_folders(&self) {
        let Some(dir) = &self.dir else { return };
        let path = dir.join(PREFS_FILE);
        if crate::file_access::check_read(&path).is_err() {
            return;
        }
        let Ok(bytes) = read_capped(&path) else { return };
        let Ok(saved) = serde_json::from_slice::<SavedMarks>(&bytes) else { return };
        if !saved.folders(Format::Clap).is_empty() || !saved.folders(Format::Vst3).is_empty() {
            sync_hosts(&saved);
        }
    }

    /// Counts a change made outside the marks (a scan).
    pub fn touch(&mut self) {
        self.changes += 1;
    }

    /// Is there a settings folder to keep the marks in?
    pub fn has_dir(&self) -> bool {
        self.dir.is_some()
    }

    /// Whether a later save in this call's authority could legitimately retry marks left in memory.
    /// Keep the check conservative and tied to the exact settings, lock, and preferences paths.
    fn may_retry(&self, tmp: &Path) -> bool {
        let Some(dir) = &self.dir else { return false };
        crate::file_access::check_read(dir.join(PREFS_FILE)).is_ok()
            && crate::file_access::check_write(dir).is_ok()
            && crate::file_access::check_write(dir.join(LOCK_FILE)).is_ok()
            && crate::file_access::check_write(dir.join(PREFS_FILE)).is_ok()
            && crate::file_access::check_write(tmp).is_ok()
    }

    /// Are the marks in force all in the file?
    pub fn saved(&self) -> bool {
        self.dir.is_some()
            && self.readable
            && self.unsaved.is_empty()
            && self.run_only.is_empty()
            && self.unsaved_recent.is_empty()
            && self.denied_recent.is_empty()
    }

    /// Puts a plugin first in the recent list and saves it, holding the lock file but never waiting for it (an
    /// insert doesn't wait on another window's save); when the file can't be written now the insert still holds for
    /// this run, is saved with the next one, and the reason comes back.
    pub fn note_recent(&mut self, id: &str) -> Result<(), String> {
        self.changes += 1;
        // A call that may not write the file: its insert is never saved later on its behalf.
        let denied = self.dir.as_ref().is_some_and(|d| crate::file_access::check_write(d.join(PREFS_FILE)).is_err());
        // Taken out while this save runs, so the shared write below doesn't put them ahead of this insert.
        let pending = std::mem::take(&mut self.unsaved_recent);
        self.run_recent.retain(|r| r != id);
        self.run_recent.insert(0, id.to_string());
        self.run_recent.truncate(2 * RECENT_CAP);
        let saved = (|| {
            let Some(dir) = self.dir.clone() else { return Err("no settings folder".to_string()) };
            let temp = Self::temp_path(&dir);
            let _lock = SaveLock::try_take(&dir)?;
            if let Some(note) = self.read(true, true) {
                return Err(note);
            }
            if !self.readable {
                return Err(format!("{} is outside the folders this session may use", dir.display()));
            }
            let mut next = self.disk.clone();
            // Inserts this run couldn't save come first, as they did when made, then the file's.
            merge_recent(&mut next.recent, &pending);
            next.note_recent(id);
            self.write(&dir, &temp, next).map_err(|r| match r {
                Refusal::NotSaved(why) => why,
                Refusal::TooLarge(why) => why,
                Refusal::Refused => String::new(),
            })
        })();
        if saved.is_ok() {
            // Saved now, with the inserts this run couldn't save before: the file lists them where this run does.
            self.denied_recent.retain(|r| r != id && !pending.contains(r));
        } else {
            self.unsaved_recent = pending;
            let list = if denied { &mut self.denied_recent } else { &mut self.unsaved_recent };
            list.retain(|r| r != id);
            list.insert(0, id.to_string());
            list.truncate(RECENT_CAP);
        }
        saved
    }

    /// Sets one mark (`None` toggles it), then, holding the lock file, writes the file as it is
    /// now plus this change, beside its final name and moved over it. A toggle is decided from
    /// the file as read under the lock, so two toggles at once cancel out. Without `may_mark` the
    /// mark may only be cleared (a plugin the catalog doesn't know). When the file can't be
    /// written the change still holds for this run, and the reason comes back.
    pub fn set(&mut self, mark: Mark, id: &str, value: Option<bool>, may_mark: bool) -> SetOutcome {
        // A toggle uses the latest in-run value, including a run-only override.
        let value = value.or_else(|| Some(!self.current().has(mark, id)));
        let pending: Vec<_> = self.unsaved.iter().filter(|p| p.mark == mark && p.id == id).cloned().collect();
        let run_only: Vec<_> = self.run_only.iter().filter(|p| p.mark == mark && p.id == id).cloned().collect();
        self.unsaved.retain(|p| !(p.mark == mark && p.id == id));
        self.run_only.retain(|p| !(p.mark == mark && p.id == id));
        let temp = self.dir.as_ref().map(|dir| Self::temp_path(dir));
        let retryable = temp.as_deref().is_some_and(|tmp| self.may_retry(tmp));
        let (value, saved) = match self.write_through(mark, id, value, may_mark, temp.as_deref()) {
            Ok(v) => (v, Ok(())),
            Err(Refusal::Refused) => {
                self.unsaved.extend(pending);
                self.run_only.extend(run_only);
                return SetOutcome::Refused;
            }
            Err(Refusal::NotSaved(why)) => {
                // Decided from the marks in force this run: the file's, if read, and this run's.
                let now = self.current().has(mark, id);
                let value = value.unwrap_or(!now);
                if value && !may_mark {
                    self.unsaved.extend(pending);
                    self.run_only.extend(run_only);
                    return SetOutcome::Refused;
                }
                if retryable {
                    self.unsaved.push(PendingMark { mark, id: id.to_string(), value, retryable: true });
                } else {
                    self.unsaved.extend(pending);
                    self.run_only.extend(run_only);
                    self.run_only.push(PendingMark { mark, id: id.to_string(), value, retryable: false });
                }
                (value, Err(why))
            }
            Err(Refusal::TooLarge(why)) => {
                let now = self.current().has(mark, id);
                let value = value.unwrap_or(!now);
                if value && !may_mark {
                    self.unsaved.extend(pending);
                    self.run_only.extend(run_only);
                    return SetOutcome::Refused;
                }
                self.unsaved.extend(pending);
                self.run_only.extend(run_only);
                self.run_only.push(PendingMark { mark, id: id.to_string(), value, retryable: false });
                (value, Err(why))
            }
        };
        // Counted once the mark is set (or kept for the run): a refused one changes nothing.
        self.changes += 1;
        SetOutcome::Done { value, saved }
    }

    fn write_through(&mut self, mark: Mark, id: &str, value: Option<bool>, may_mark: bool, temp: Option<&Path>) -> Result<bool, Refusal> {
        let Some(dir) = self.dir.clone() else { return Err(Refusal::NotSaved("no settings folder".into())) };
        let Some(temp) = temp else { return Err(Refusal::NotSaved("no settings folder".into())) };
        let _lock = SaveLock::take(&dir).map_err(Refusal::NotSaved)?;
        if let Some(note) = self.read(true, true) {
            return Err(Refusal::NotSaved(note));
        }
        if !self.readable {
            return Err(Refusal::NotSaved(format!("{} is outside the folders this session may use", dir.display())));
        }
        let value = value.unwrap_or(!self.disk.has(mark, id));
        if value && !may_mark {
            return Err(Refusal::Refused);
        }
        let mut next = self.disk.clone();
        next.apply(&(mark, id.to_string(), value));
        self.write(&dir, temp, next)?;
        Ok(value)
    }

    /// Sets one mark on many ids at once, in one save (marking every listed plugin seen). When the file can't be
    /// written the change still holds for this run, and the reason comes back.
    pub fn set_each(&mut self, mark: Mark, ids: &[String], value: bool) -> Result<(), String> {
        let changes: Vec<(String, bool)> = ids.iter().map(|id| (id.clone(), value)).collect();
        self.set_changes(mark, &changes)
    }

    /// Sets each listed mark to its own value, all in one save (a view setting: the chosen value on, the others
    /// off). When the file can't be written the changes still hold for this run, and the reason comes back.
    pub fn set_changes(&mut self, mark: Mark, changes: &[(String, bool)]) -> Result<(), String> {
        self.changes += 1;
        let temp = self.dir.as_ref().map(|dir| Self::temp_path(dir));
        let retryable = temp.as_deref().is_some_and(|tmp| self.may_retry(tmp));
        let ids: std::collections::HashSet<&str> = changes.iter().map(|(id, _)| id.as_str()).collect();
        let previous: Vec<_> = self.unsaved.iter().filter(|p| p.mark == mark && ids.contains(p.id.as_str())).cloned().collect();
        let previous_run_only: Vec<_> = self.run_only.iter().filter(|p| p.mark == mark && ids.contains(p.id.as_str())).cloned().collect();
        self.unsaved.retain(|p| !(p.mark == mark && ids.contains(p.id.as_str())));
        self.run_only.retain(|p| !(p.mark == mark && ids.contains(p.id.as_str())));
        let saved = (|| -> Result<(), Refusal> {
            let Some(dir) = self.dir.clone() else { return Err(Refusal::NotSaved("no settings folder".into())) };
            let _lock = SaveLock::take(&dir).map_err(Refusal::NotSaved)?;
            if let Some(note) = self.read(true, true) {
                return Err(Refusal::NotSaved(note));
            }
            if !self.readable {
                return Err(Refusal::NotSaved(format!("{} is outside the folders this session may use", dir.display())));
            }
            let mut next = self.disk.clone();
            for (id, value) in changes {
                next.apply(&(mark, id.clone(), *value));
            }
            let Some(temp) = temp.as_deref() else { return Err(Refusal::NotSaved("no settings folder".into())) };
            self.write(&dir, temp, next)
        })();
        if let Err(ref why) = saved {
            let can_retry = retryable && !matches!(why, Refusal::TooLarge(_));
            // Failed calls still affect this run. Keep retry authority separate from this newer
            // display value when this call could not write.
            for (id, value) in changes {
                if can_retry {
                    self.unsaved.push(PendingMark { mark, id: id.clone(), value: *value, retryable: true });
                } else {
                    self.unsaved.extend(previous.iter().filter(|p| p.id == *id).cloned());
                    self.run_only.extend(previous_run_only.iter().filter(|p| p.id == *id).cloned());
                    self.run_only.push(PendingMark { mark, id: id.clone(), value: *value, retryable: false });
                }
            }
        }
        saved.map_err(|why| match why {
            Refusal::NotSaved(why) | Refusal::TooLarge(why) => why,
            Refusal::Refused => String::new(),
        })
    }

    /// Writes `next` as the file, beside its final name and moved over it, with the inserts this run couldn't save
    /// yet (any save carries them, not only the next insert's). The caller holds the save lock.
    fn write(&mut self, dir: &Path, tmp: &Path, mut next: SavedMarks) -> Result<(), Refusal> {
        merge_recent(&mut next.recent, &self.unsaved_recent);
        // Compact, and never larger than a reader accepts.
        let mut with_pending = next.clone();
        for change in &self.unsaved {
            if change.retryable {
                with_pending.apply(&(change.mark, change.id.clone(), change.value));
            }
        }
        let serialize = |candidate: &SavedMarks| -> Result<String, Refusal> {
            let text = serde_json::to_string(candidate).map_err(|e| Refusal::NotSaved(e.to_string()))?;
            if text.len() as u64 > MAX_PREFS_BYTES {
                Err(Refusal::TooLarge(format!("plugin favorites would be larger than {MAX_PREFS_BYTES} bytes")))
            } else {
                Ok(text)
            }
        };
        let (next, text, included_pending) = match serialize(&with_pending) {
            Ok(text) => (with_pending, text, true),
            Err(Refusal::TooLarge(_)) => {
                let text = serialize(&next)?;
                (next, text, false)
            }
            Err(other) => return Err(other),
        };
        let path = dir.join(PREFS_FILE);
        crate::io::replace_file(tmp, &path, text.as_bytes()).map_err(|e| Refusal::NotSaved(e.to_string()))?;
        self.disk = next;
        self.content = Some(hash(text.as_bytes()));
        if included_pending {
            self.unsaved.retain(|pending| !pending.retryable);
        }
        // A permitted insert now saved settles one of the same plugin that a call's roots kept out of the file.
        let written = std::mem::take(&mut self.unsaved_recent);
        self.denied_recent.retain(|r| !written.contains(r));
        Ok(())
    }
}

/// What [`PluginMarks::set`] did.
#[derive(Debug, PartialEq)]
pub enum SetOutcome {
    /// The mark was to be set on a plugin the catalog doesn't know: nothing changed.
    Refused,
    /// The mark is now `value`; `saved` says whether it is in the file, or why not.
    Done { value: bool, saved: Result<(), String> },
}

enum Refusal {
    Refused,
    NotSaved(String),
    TooLarge(String),
}

fn too_large() -> String {
    format!("larger than {MAX_PREFS_BYTES} bytes")
}

/// The file's bytes, read no further than one byte past [`MAX_PREFS_BYTES`].
fn read_capped(path: &Path) -> Result<Vec<u8>, String> {
    let bytes = crate::io::read_file_capped(path, MAX_PREFS_BYTES).map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_PREFS_BYTES { Err(too_large()) } else { Ok(bytes) }
}

/// Tells one file's contents from another's within this run.
fn hash(bytes: &[u8]) -> u64 {
    use std::hash::{Hash as _, Hasher as _};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut h);
    h.finish()
}

/// Is the file at `path` still one a reader can't use (too large, or not the marks' JSON)?
fn unusable(path: &Path) -> bool {
    match crate::io::file_stamp(path) {
        Ok(Some((len, _))) if len > MAX_PREFS_BYTES => true,
        // Only a file that grew too large or isn't the marks' JSON: one that can't be read now is left where it is.
        Ok(Some(_)) => match read_capped(path) {
            Ok(b) => serde_json::from_slice::<SavedMarks>(&b).is_err(),
            Err(e) => e == too_large(),
        },
        _ => false,
    }
}

/// Where a broken file is moved: `plugins.json.unreadable`, or when an earlier one is kept there,
/// the first free `plugins.json.unreadable.N`, so no earlier copy is ever replaced.
fn free_aside_name(dir: &Path) -> Option<PathBuf> {
    (1..=100u32)
        .map(|n| if n == 1 { dir.join(format!("{PREFS_FILE}.unreadable")) } else { dir.join(format!("{PREFS_FILE}.unreadable.{n}")) })
        .find(|p| matches!(crate::io::file_stamp(p), Ok(None)))
}

/// The operating system's lock on [`LOCK_FILE`], held from the read to the write of one change.
/// Released when dropped, or when its process ends; the file is never deleted, so nothing can
/// remove a lock someone else holds.
struct SaveLock {
    _held: crate::io::FileLock,
}

/// Puts this run's unsaved inserts (newest first) ahead of `recent`, each once, within the cap.
fn merge_recent(recent: &mut Vec<String>, unsaved: &[String]) {
    if unsaved.is_empty() {
        return;
    }
    let mut merged = unsaved.to_vec();
    merged.extend(recent.iter().filter(|r| !unsaved.contains(r)).cloned());
    merged.truncate(RECENT_CAP);
    *recent = merged;
}

/// Lists each insert a call's roots kept out of the file (newest first) just after the latest-listed plugin this run
/// inserted after it, or first when there is none, so it keeps its place among this run's inserts.
fn place_denied(recent: &mut Vec<String>, denied: &[String], run: &[String]) {
    if denied.is_empty() {
        return;
    }
    recent.retain(|r| !denied.contains(r));
    for id in denied {
        let later = run.iter().take_while(|r| *r != id);
        let at = later.filter_map(|r| recent.iter().position(|x| x == r)).max().map_or(0, |p| p + 1);
        recent.insert(at, id.clone());
    }
    recent.truncate(RECENT_CAP);
}

impl SaveLock {
    /// The lock if it is free now, without waiting.
    fn try_take(dir: &Path) -> Result<Self, String> {
        crate::io::make_dir(dir).map_err(|e| e.to_string())?;
        let path = dir.join(LOCK_FILE);
        match crate::io::try_lock_file(&path).map_err(|e| e.to_string())? {
            Some(held) => Ok(Self { _held: held }),
            None => Err(format!("another save holds {}", path.display())),
        }
    }

    /// Tries for the lock until [`LOCK_WAIT`] runs out, waiting a little longer between tries.
    fn take(dir: &Path) -> Result<Self, String> {
        crate::io::make_dir(dir).map_err(|e| e.to_string())?;
        let path = dir.join(LOCK_FILE);
        let deadline = std::time::Instant::now() + LOCK_WAIT;
        let mut pause = std::time::Duration::from_millis(2);
        loop {
            if let Some(held) = crate::io::try_lock_file(&path).map_err(|e| e.to_string())? {
                return Ok(Self { _held: held });
            }
            if std::time::Instant::now() >= deadline {
                return Err(format!("another save holds {}", path.display()));
            }
            std::thread::sleep(pause);
            pause = (pause * 2).min(std::time::Duration::from_millis(50));
        }
    }
}

/// Gives the CLAP and VST3 hosts the folders the user added. Nothing is scanned or loaded: the next scan reads them.
pub fn sync_hosts(marks: &SavedMarks) {
    guard_hosts();
    soundcraft_clap_host::set_search_dirs(marks.folders(Format::Clap));
    soundcraft_vst3_host::set_search_dirs(marks.folders(Format::Vst3));
}

/// Has the hosts' scans of the user's folders (and of each plugin file in them, links followed) take the automation
/// roots in force on the scanning thread: an agent's scan never walks or loads one outside them. The standard plugin
/// folders are fixed locations, not agent paths, and stay unchecked.
pub fn guard_hosts() {
    soundcraft_clap_host::set_user_path_check(|p| crate::file_access::check_read(p).is_ok());
    soundcraft_vst3_host::set_user_path_check(|p| crate::file_access::check_read(p).is_ok());
}

/// How sure the catalog is of a plugin id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Known {
    /// A built-in plugin, or one the hosts' last scan listed (even if it failed to start since).
    Listed,
    /// A hosted plugin with no scan to check it against yet (or an Audio Unit, which has no
    /// cached list): taken by its id.
    Unchecked,
    /// Not built in, and not in a scan that would list it.
    Unknown,
}

/// What the catalog knows of `id`, from the built-in plugins and the hosts' last scans only:
/// nothing is scanned or loaded to answer.
pub fn known(id: &str) -> Known {
    let clap = soundcraft_clap_host::cached().map(|l| l.into_iter().map(|d| d.id).collect::<Vec<_>>());
    let vst3 = soundcraft_vst3_host::cached().map(|l| l.into_iter().map(|d| d.id).collect::<Vec<_>>());
    known_in(id, clap.as_deref(), vst3.as_deref())
}

/// [`known`], with the CLAP and VST3 scans given (`None`: not scanned yet).
pub fn known_in(id: &str, clap: Option<&[String]>, vst3: Option<&[String]>) -> Known {
    let in_scan = |scan: Option<&[String]>| match scan {
        None => Known::Unchecked,
        Some(ids) if ids.iter().any(|i| i == id) => Known::Listed,
        Some(_) => Known::Unknown,
    };
    if soundcraft_dsp::plugin_info(id).is_some() {
        Known::Listed
    } else if id.starts_with("clap:") {
        in_scan(clap)
    } else if id.starts_with("vst3:") {
        in_scan(vst3)
    } else if id.starts_with("au:") {
        Known::Unchecked
    } else {
        Known::Unknown
    }
}
