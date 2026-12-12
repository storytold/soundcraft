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

    fn has(&self, mark: Mark, id: &str) -> bool {
        match mark {
            Mark::Favorite => self.is_favorite(id),
            Mark::Hidden => self.is_hidden(id),
        }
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
    /// The file's marks as last read, and a hash of the bytes they were read from.
    disk: SavedMarks,
    content: Option<u64>,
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

    /// Reads the file (at most [`MAX_PREFS_BYTES`]) and takes its marks when its contents changed
    /// since they were last read (always, with `force`). A missing file has no marks. A file that
    /// can't be used (too large, not JSON) is moved aside as `plugins.json.unreadable` (or the next
    /// free name), unread when too large, so the next save doesn't lose what the user had; the
    /// reason comes back to tell them.
    ///
    /// Also returns whether this call could read the folder. A call the automation roots keep out
    /// of it reads nothing and changes nothing here: the marks last read stay in force for
    /// everyone else (the open window), and only that call is told it could not read them.
    pub fn refresh(&mut self, force: bool) -> (Option<String>, bool) {
        self.read(force, false)
    }

    /// `held` says the caller holds the save lock.
    fn read(&mut self, force: bool, held: bool) -> (Option<String>, bool) {
        let (note, readable) = self.read_inner(force, held);
        (note, readable && self.readable)
    }

    fn read_inner(&mut self, force: bool, held: bool) -> (Option<String>, bool) {
        let Some(dir) = self.dir.clone() else {
            self.readable = false;
            return (None, false);
        };
        let path = dir.join(PREFS_FILE);
        let stamp = match crate::io::file_stamp(&path) {
            Ok(s) => s,
            // Outside the automation roots (or not a plain file): not read, nothing changed here.
            Err(_) if crate::file_access::check_read(&path).is_err() => return (None, false),
            Err(e) => {
                self.readable = false;
                return (Some(format!("plugin favorites not read: {e}")), false);
            }
        };
        let Some((len, _)) = stamp else {
            (self.disk, self.content, self.readable) = (SavedMarks::default(), None, true);
            return (None, true);
        };
        // The size skips a file already known to be too large; the bounded read catches one that grew.
        let bytes = if len > MAX_PREFS_BYTES { Err(too_large()) } else { read_capped(&path) };
        let content = bytes.as_ref().ok().map(|b| hash(b));
        if !force && content.is_some() && self.content == content {
            self.readable = true;
            return (None, true);
        }
        match bytes.and_then(|b| serde_json::from_slice::<SavedMarks>(&b).map_err(|e| e.to_string())) {
            Ok(marks) => {
                (self.disk, self.content, self.readable) = (marks, content, true);
                (None, true)
            }
            Err(e) => {
                (self.disk, self.content, self.readable) = (SavedMarks::default(), None, false);
                // Moved aside under the save lock, and only if it is still unusable then: a save
                // that replaced it meanwhile is never moved out of the way.
                let lock = if held { None } else { SaveLock::take(&dir).ok() };
                let aside = if held || lock.is_some() { free_aside_name(&dir) } else { None };
                let kept = match aside {
                    Some(aside) if unusable(&path) => match crate::io::rename_path(&path, &aside) {
                        Ok(()) => format!("; kept as {}", aside.display()),
                        Err(_) => String::new(),
                    },
                    _ => String::new(),
                };
                drop(lock);
                (Some(format!("plugin favorites not read: {}: {e}{kept}", path.display())), false)
            }
        }
    }

    /// The marks in force: the file's when it could be read, then this run's unsaved changes.
    pub fn current(&self) -> SavedMarks {
        self.current_as(true)
    }

    /// The marks in force for a call that could (`readable`) or could not read the folder.
    pub fn current_as(&self, readable: bool) -> SavedMarks {
        let mut marks = if readable && self.readable { self.disk.clone() } else { SavedMarks::default() };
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
        self.saved_as(true)
    }

    /// [`Self::saved`], for a call that could (`readable`) or could not read the folder.
    pub fn saved_as(&self, readable: bool) -> bool {
        self.dir.is_some() && readable && self.readable && self.unsaved.is_empty()
    }

    /// Sets one mark (`None` toggles it), then, holding the lock file, writes the file as it is
    /// now plus this change, beside its final name and moved over it. A toggle is decided from
    /// the file as read under the lock, so two toggles at once cancel out. Without `may_mark` the
    /// mark may only be cleared (a plugin the catalog doesn't know). When the file can't be
    /// written the change still holds for this run, and the reason comes back.
    pub fn set(&mut self, mark: Mark, id: &str, value: Option<bool>, may_mark: bool) -> SetOutcome {
        let pending = self.unsaved.iter().position(|(m, i, _)| *m == mark && i == id).map(|at| self.unsaved.remove(at));
        let (value, saved) = match self.write_through(mark, id, value, may_mark) {
            Ok(v) => (v, Ok(())),
            Err(Refusal::Refused) => {
                self.unsaved.extend(pending);
                return SetOutcome::Refused;
            }
            Err(Refusal::NotSaved(why)) => {
                // Decided from the marks in force this run: the file's, if read, and this run's.
                self.unsaved.extend(pending);
                let now = self.current().has(mark, id);
                let value = value.unwrap_or(!now);
                if value && !may_mark {
                    return SetOutcome::Refused;
                }
                self.unsaved.retain(|(m, i, _)| !(*m == mark && i == id));
                self.unsaved.push((mark, id.to_string(), value));
                (value, Err(why))
            }
        };
        SetOutcome::Done { value, saved }
    }

    fn write_through(&mut self, mark: Mark, id: &str, value: Option<bool>, may_mark: bool) -> Result<bool, Refusal> {
        let Some(dir) = self.dir.clone() else { return Err(Refusal::NotSaved("no settings folder".into())) };
        let _lock = SaveLock::take(&dir).map_err(Refusal::NotSaved)?;
        let (note, readable) = self.read(true, true);
        if let Some(note) = note {
            return Err(Refusal::NotSaved(note));
        }
        if !readable {
            return Err(Refusal::NotSaved(format!("{} is outside the folders this session may use", dir.display())));
        }
        let value = value.unwrap_or(!self.disk.has(mark, id));
        if value && !may_mark {
            return Err(Refusal::Refused);
        }
        let mut next = self.disk.clone();
        next.apply(&(mark, id.to_string(), value));
        // Compact, and never larger than a reader accepts.
        let text = serde_json::to_string(&next).map_err(|e| Refusal::NotSaved(e.to_string()))?;
        if text.len() as u64 > MAX_PREFS_BYTES {
            return Err(Refusal::NotSaved(format!("plugin favorites would be larger than {MAX_PREFS_BYTES} bytes")));
        }
        let path = dir.join(PREFS_FILE);
        // A name of this save's own: two saves never write the same part file.
        static SAVES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = SAVES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let tmp = dir.join(format!("{PREFS_FILE}.{}.{n}.tmp", std::process::id()));
        crate::io::replace_file(&tmp, &path, text.as_bytes()).map_err(|e| Refusal::NotSaved(e.to_string()))?;
        self.disk = next;
        self.content = Some(hash(text.as_bytes()));
        Ok(value)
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
        Ok(Some(_)) => read_capped(path).map_or(true, |b| serde_json::from_slice::<SavedMarks>(&b).is_err()),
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

impl SaveLock {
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
