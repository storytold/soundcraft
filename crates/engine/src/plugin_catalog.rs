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
}

/// Every plugin the engine knows about now: the built-in ones, then hosted ones. Hosted lists
/// come from the hosts' last scan; with `scan` a host that hasn't scanned yet scans now (which
/// loads every plugin binary, so it can take a while).
pub fn entries(scan: bool) -> Vec<PluginEntry> {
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
        })
        .collect();
    let clap = if scan { soundcraft_clap_host::scan() } else { soundcraft_clap_host::cached().unwrap_or_default() };
    out.extend(clap.into_iter().map(|d| PluginEntry {
        id: d.id,
        name: d.name,
        vendor: d.vendor,
        format: Format::Clap,
        kind: kind(d.is_instrument),
        category: category_id(d.category),
        version: d.version,
    }));
    let vst3 = if scan { soundcraft_vst3_host::scan() } else { soundcraft_vst3_host::cached().unwrap_or_default() };
    out.extend(vst3.into_iter().map(|d| PluginEntry {
        id: d.id,
        name: d.name,
        vendor: d.vendor,
        format: Format::Vst3,
        kind: kind(d.is_instrument),
        category: category_id(d.category),
        version: d.version,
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
    }));
    out
}

/// The user's marks, as saved.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedMarks {
    favorites: BTreeSet<String>,
    hidden: BTreeSet<String>,
}

impl SavedMarks {
    pub fn is_favorite(&self, id: &str) -> bool {
        self.favorites.contains(id)
    }

    pub fn is_hidden(&self, id: &str) -> bool {
        self.hidden.contains(id)
    }

    fn apply(&mut self, (mark, id, value): &(Mark, String, bool)) {
        let set = match mark {
            Mark::Favorite => &mut self.favorites,
            Mark::Hidden => &mut self.hidden,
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
    /// The file's marks as last read, and the size and time of change they were read at.
    disk: SavedMarks,
    stamp: Option<(u64, std::time::SystemTime)>,
    /// Could the last call read the settings folder? Its marks show only when it could.
    readable: bool,
    /// Changes this run couldn't save (no folder, a folder the roots leave out, a failed write),
    /// laid over the file's marks for the rest of the run.
    unsaved: Vec<(Mark, String, bool)>,
}

impl PluginMarks {
    /// Marks kept in `dir`'s `plugins.json`, read when first needed.
    pub fn new(dir: &Path) -> Self {
        Self { dir: Some(dir.to_path_buf()), ..Self::default() }
    }

    /// Reads the file again if it changed since it was last read (always, with `force`). A
    /// missing file has no marks. A file that can't be used (too large, not JSON) is moved aside
    /// as `plugins.json.unreadable`, unread when too large, so the next save doesn't lose what the
    /// user had; the reason comes back to tell them.
    pub fn refresh(&mut self, force: bool) -> Option<String> {
        self.readable = false;
        let dir = self.dir.clone()?;
        let path = dir.join(PREFS_FILE);
        let stamp = match crate::io::file_stamp(&path) {
            Ok(s) => s,
            // Outside the automation roots (or not a plain file): not read, nothing shown.
            Err(_) if crate::file_access::check_read(&path).is_err() => return None,
            Err(e) => return Some(format!("plugin favorites not read: {e}")),
        };
        self.readable = true;
        let Some((len, _)) = stamp else {
            (self.disk, self.stamp) = (SavedMarks::default(), None);
            return None;
        };
        if !force && self.stamp == stamp {
            return None;
        }
        let parsed = if len > MAX_PREFS_BYTES {
            Err(format!("larger than {MAX_PREFS_BYTES} bytes"))
        } else {
            crate::io::read_file(&path).map_err(|e| e.to_string()).and_then(|b| serde_json::from_slice::<SavedMarks>(&b).map_err(|e| e.to_string()))
        };
        match parsed {
            Ok(marks) => {
                (self.disk, self.stamp) = (marks, stamp);
                None
            }
            Err(e) => {
                (self.disk, self.stamp) = (SavedMarks::default(), None);
                let aside = dir.join(format!("{PREFS_FILE}.unreadable"));
                let kept = match crate::io::rename_path(&path, &aside) {
                    Ok(()) => format!("; kept as {}", aside.display()),
                    Err(_) => String::new(),
                };
                Some(format!("plugin favorites not read: {}: {e}{kept}", path.display()))
            }
        }
    }

    /// The marks in force: the file's when it could be read, then this run's unsaved changes.
    pub fn current(&self) -> SavedMarks {
        let mut marks = if self.readable { self.disk.clone() } else { SavedMarks::default() };
        for change in &self.unsaved {
            marks.apply(change);
        }
        marks
    }

    /// Is there a settings folder to keep the marks in?
    pub fn has_dir(&self) -> bool {
        self.dir.is_some()
    }

    /// Are the marks in force all in the file?
    pub fn saved(&self) -> bool {
        self.dir.is_some() && self.readable && self.unsaved.is_empty()
    }

    /// Sets one mark, then writes the file as it is now plus this change, beside its final name
    /// and moved over it. When it can't be written the change still holds for this run, and the
    /// reason comes back (`Ok(())` means saved).
    pub fn set(&mut self, mark: Mark, id: &str, value: bool) -> Result<(), String> {
        let change = (mark, id.to_string(), value);
        self.unsaved.retain(|(m, i, _)| !(*m == mark && i == id));
        let saved = self.write_through(&change);
        if saved.is_err() {
            self.unsaved.push(change);
        }
        saved
    }

    fn write_through(&mut self, change: &(Mark, String, bool)) -> Result<(), String> {
        let Some(dir) = self.dir.clone() else { return Err("no settings folder".into()) };
        if let Some(note) = self.refresh(true) {
            return Err(note);
        }
        if !self.readable {
            return Err(format!("{} is outside the folders this session may use", dir.display()));
        }
        let mut next = self.disk.clone();
        next.apply(change);
        let text = serde_json::to_string_pretty(&next).map_err(|e| e.to_string())?;
        crate::io::make_dir(&dir).map_err(|e| e.to_string())?;
        let path = dir.join(PREFS_FILE);
        crate::io::replace_file(&dir.join(format!("{PREFS_FILE}.tmp")), &path, text.as_bytes()).map_err(|e| e.to_string())?;
        self.disk = next;
        self.stamp = crate::io::file_stamp(&path).ok().flatten();
        Ok(())
    }
}
