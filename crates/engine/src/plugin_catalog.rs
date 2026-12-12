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
const MAX_PREFS_BYTES: u64 = 4 * 1024 * 1024;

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
struct SavedMarks {
    favorites: BTreeSet<String>,
    hidden: BTreeSet<String>,
}

/// The user's marks on the catalog, and the folder they are saved in.
#[derive(Debug, Clone, Default)]
pub struct PluginMarks {
    marks: SavedMarks,
    /// The settings folder; `None` keeps the marks for this run only.
    dir: Option<PathBuf>,
}

impl PluginMarks {
    /// Marks read from `dir`'s `plugins.json`. A missing file starts empty; an unreadable one
    /// starts empty too, is copied aside as `plugins.json.unreadable` so the next save doesn't
    /// lose what the user had, and the reason comes back as a message. Automation roots that
    /// leave the folder out keep the marks for this run only.
    pub fn load(dir: &Path) -> (Self, Option<String>) {
        let path = dir.join(PREFS_FILE);
        if let Err(why) = crate::file_access::check_read(&path) {
            return (Self::default(), Some(format!("plugin favorites kept for this run only: {why}")));
        }
        let prefs = |marks| Self { marks, dir: Some(dir.to_path_buf()) };
        if !crate::io::file_found(&path) {
            return (prefs(SavedMarks::default()), None);
        }
        let bytes = match crate::io::read_file(&path) {
            Ok(b) => b,
            Err(e) => return (prefs(SavedMarks::default()), Some(format!("plugin favorites not read: {e}"))),
        };
        let parsed = if bytes.len() as u64 > MAX_PREFS_BYTES {
            Err(format!("larger than {MAX_PREFS_BYTES} bytes"))
        } else {
            serde_json::from_slice::<SavedMarks>(&bytes).map_err(|e| e.to_string())
        };
        match parsed {
            Ok(marks) => (prefs(marks), None),
            Err(e) => {
                let aside = dir.join(format!("{PREFS_FILE}.unreadable"));
                let tmp = dir.join(format!("{PREFS_FILE}.unreadable.tmp"));
                let kept = match crate::io::replace_file(&tmp, &aside, &bytes) {
                    Ok(()) => format!("; kept as {}", aside.display()),
                    Err(_) => String::new(),
                };
                (prefs(SavedMarks::default()), Some(format!("plugin favorites not read: {}: {e}{kept}", path.display())))
            }
        }
    }

    /// The folder the marks are saved in, if any.
    pub fn dir(&self) -> Option<&Path> {
        self.dir.as_deref()
    }

    pub fn is_favorite(&self, id: &str) -> bool {
        self.marks.favorites.contains(id)
    }

    pub fn is_hidden(&self, id: &str) -> bool {
        self.marks.hidden.contains(id)
    }

    /// Marks or unmarks `id` as a favorite; true when that changed anything.
    pub fn set_favorite(&mut self, id: &str, value: bool) -> bool {
        set(&mut self.marks.favorites, id, value)
    }

    /// Hides or shows `id`; true when that changed anything.
    pub fn set_hidden(&mut self, id: &str, value: bool) -> bool {
        set(&mut self.marks.hidden, id, value)
    }

    /// Writes the marks to the settings folder. `Ok(false)` without a folder: nothing is saved.
    /// The file is written beside its final name and then moved over it, so a failed write never
    /// leaves half a file.
    pub fn save(&self) -> Result<bool, String> {
        let Some(dir) = &self.dir else { return Ok(false) };
        let text = serde_json::to_string_pretty(&self.marks).map_err(|e| e.to_string())?;
        crate::io::make_dir(dir).map_err(|e| e.to_string())?;
        let tmp = dir.join(format!("{PREFS_FILE}.tmp"));
        crate::io::replace_file(&tmp, &dir.join(PREFS_FILE), text.as_bytes()).map_err(|e| e.to_string())?;
        Ok(true)
    }
}

fn set(marks: &mut BTreeSet<String>, id: &str, value: bool) -> bool {
    if value { marks.insert(id.to_string()) } else { marks.remove(id) }
}
