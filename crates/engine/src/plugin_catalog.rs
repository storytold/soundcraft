//! The plugin catalog: every plugin the engine can insert (built-in and hosted) in one list,
//! and the user's own marks on it (favorites, hidden), which are kept per user in
//! `plugins.json` in the settings folder, never in the session.
use serde::{Deserialize, Serialize};
use soundcraft_dsp::Category;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};

/// The file the marks are kept in, inside the settings folder.
pub const PREFS_FILE: &str = "plugins.json";
/// A larger file isn't read: no real list of marks comes near it.
pub(crate) const MAX_PREFS_BYTES: u64 = 4 * 1024 * 1024;
const MAX_MARK_REVISIONS: usize = 8192;
/// The operating system's lock on this file is held while one engine reads, changes and writes
/// the marks, so two (the app and the CLI) never save over each other. The file stays; the lock
/// ends with the save, or with its process.
pub(crate) const LOCK_FILE: &str = "plugins.json.lock";
/// How long a save waits for another to finish before keeping its change for this run only.
pub(crate) const LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(2);
/// The longest a waiting save sleeps before it tries for the lock again.
const LOCK_PAUSE: std::time::Duration = std::time::Duration::from_millis(20);
/// How long an engine that saves again and again leaves the lock free. Several looks of a save that waits fit in, as a
/// busy computer wakes it later than it asked for.
const LOCK_BREAK: std::time::Duration = std::time::Duration::from_millis(60);
/// How long one engine saves without a break before it gives way to another: see [`PluginMarks::take_turn`].
const LOCK_BUSY: std::time::Duration = std::time::Duration::from_millis(500);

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
    /// Speaks ARA: on an audio track's first insert it edits the track's clips.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub ara: bool,
}

/// Every plugin the engine knows about now: the built-in ones, then hosted ones. Hosted lists
/// come from the hosts' last scan; with `scan` each host reads its new and changed files first (the first scan loads
/// every plugin binary, so it can take a while).
pub fn entries(scan: bool) -> Vec<PluginEntry> {
    entries_with(scan, true, |_| true)
}

/// [`entries`], scanning only the formats `on` lets scan (a CLAP or VST3 format switched off is never scanned, and
/// what an earlier scan found is still listed, for the caller to leave out). Audio Units are listed while `on` lets
/// them, or with `every` (a list of switched-off formats too) even when it doesn't: listing them reads the system's
/// list and loads no plugin. With `scan`, and while `on` lets them, the system's list is read again, so an Audio Unit
/// installed since the last list is found.
pub fn entries_with(scan: bool, every: bool, on: impl Fn(Format) -> bool) -> Vec<PluginEntry> {
    let scan_clap = scan && on(Format::Clap);
    let scan_vst3 = scan && on(Format::Vst3);
    let kind = |instrument: bool| if instrument { Kind::Instrument } else { Kind::Effect };
    let mut out: Vec<PluginEntry> = crate::pack::built_ins()
        .map(|p| PluginEntry {
            id: p.id.to_string(),
            name: p.name.to_string(),
            vendor: "Orion-Studio".to_string(),
            format: Format::Builtin,
            kind: kind(p.is_instrument),
            category: category_id(p.category),
            version: String::new(),
            path: None,
            ara: false,
        })
        .collect();
    if scan_clap || scan_vst3 {
        guard_hosts();
    }
    let clap = if scan_clap { soundcraft_clap_host::scan_new() } else { soundcraft_clap_host::cached().unwrap_or_default() };
    out.extend(clap.into_iter().map(|d| PluginEntry {
        id: d.id,
        name: d.name,
        vendor: d.vendor,
        format: Format::Clap,
        kind: kind(d.is_instrument),
        category: category_id(d.category),
        version: d.version,
        path: Some(d.path.display().to_string()),
        ara: false,
    }));
    let vst3 = if scan_vst3 { soundcraft_vst3_host::scan_new() } else { soundcraft_vst3_host::cached().unwrap_or_default() };
    out.extend(vst3.into_iter().map(|d| PluginEntry {
        id: d.id,
        name: d.name,
        vendor: d.vendor,
        format: Format::Vst3,
        kind: kind(d.is_instrument),
        category: category_id(d.category),
        version: d.version,
        path: Some(d.path.display().to_string()),
        ara: d.ara,
    }));
    // Listing Audio Units only reads the system's component list; no plugin code is loaded. Not read while the format
    // is switched off, unless the caller lists switched-off formats too.
    let au = if scan && on(Format::Au) {
        soundcraft_au_host::rescan()
    } else if every || on(Format::Au) {
        soundcraft_au_host::scan()
    } else {
        Vec::new()
    };
    out.extend(au.into_iter().map(|d| PluginEntry {
        id: d.id,
        name: d.name,
        vendor: d.vendor,
        format: Format::Au,
        kind: kind(d.is_instrument),
        category: category_id(d.category),
        version: d.version,
        path: None,
        ara: false,
    }));
    out
}

/// The user's marks, as saved.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedMarks {
    /// Opaque lineage and monotone write order for safely retrying a known per-key intent.
    #[serde(skip_serializing_if = "Option::is_none")]
    lineage: Option<String>,
    #[serde(skip_serializing_if = "is_zero")]
    revision_seq: u64,
    #[serde(skip_serializing_if = "is_zero")]
    revision_floor: u64,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    mark_revisions: BTreeMap<String, u64>,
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

fn is_zero(value: &u64) -> bool {
    *value == 0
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

    /// Do both show the same settings? Retry metadata (lineage and revisions) is not shown, so a save that changes only
    /// that is no change to a window.
    fn same_shown(&self, other: &Self) -> bool {
        self.favorites == other.favorites
            && self.hidden == other.hidden
            && self.seen == other.seen
            && self.formats_off == other.formats_off
            && self.folders == other.folders
            && self.views == other.views
            && self.recent == other.recent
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

fn advance_revisions(marks: &mut SavedMarks, changed_keys: &[String]) {
    if marks.lineage.is_none() {
        marks.lineage = Some(PluginMarks::next_lineage());
    }
    if marks.revision_seq == u64::MAX {
        marks.lineage = Some(PluginMarks::next_lineage());
        marks.revision_floor = 0;
        marks.revision_seq = 0;
        marks.mark_revisions.clear();
    }
    marks.revision_seq += 1;
    let sequence = marks.revision_seq;
    // Updating a tracked key stamps its new revision without using another ledger entry.
    let new_keys = changed_keys.iter().filter(|key| !marks.mark_revisions.contains_key(*key)).count();
    if marks.mark_revisions.len().saturating_add(new_keys) > MAX_MARK_REVISIONS {
        marks.revision_floor = sequence;
        marks.mark_revisions.clear();
    }
    if changed_keys.len() <= MAX_MARK_REVISIONS {
        for key in changed_keys {
            marks.mark_revisions.insert(key.clone(), sequence);
        }
    }
}

fn rotate_lineage(marks: &mut SavedMarks, changed_keys: &[String]) {
    marks.lineage = Some(PluginMarks::next_lineage());
    marks.revision_floor = marks.revision_seq;
    marks.mark_revisions.clear();
    if changed_keys.len() <= MAX_MARK_REVISIONS {
        for key in changed_keys {
            marks.mark_revisions.insert(key.clone(), marks.revision_seq);
        }
    }
}

/// One kind of mark a plugin can carry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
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
    /// This run moved an unusable file aside: until a file is there again, its absence is that move, not a reset, and
    /// the settings last read stay in force.
    moved_aside: bool,
    /// True only after observing that plugins.json is absent, distinct from unreadable/legacy data.
    known_missing: bool,
    save_observed: bool,
    /// Changes when damage or the end of a known absence invalidates a retry baseline,
    /// including pending marks temporarily removed to decide a newer write to the same key.
    retry_generation: u64,
    /// A versioned readable snapshot was available before waiting for the save lock.
    lock_snapshot: bool,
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
    /// When this engine last finished writing the file, and since when it has been saving without a break: see
    /// [`Self::take_turn`].
    last_write: Option<std::time::Instant>,
    busy_since: Option<std::time::Instant>,
}

#[derive(Debug, Clone)]
struct PendingMark {
    mark: Mark,
    id: String,
    value: bool,
    retryable: bool,
    lineage: Option<String>,
    revision_floor: u64,
    key_revision: Option<u64>,
    disk_value: bool,
}

impl PendingMark {
    fn key(&self) -> (Mark, &str) {
        (self.mark, self.id.as_str())
    }

    fn view_setting(&self) -> Option<&'static str> {
        if self.mark != Mark::View {
            return None;
        }
        let (setting, _) = self.id.split_once('=')?;
        VIEW_SETTINGS.iter().find(|(name, _)| *name == setting).map(|(name, _)| *name)
    }
}

impl PluginMarks {
    fn demote_retries(&mut self, pending: Vec<PendingMark>) {
        if pending.is_empty() {
            return;
        }
        // A newer display value already in run_only takes precedence over a demoted retry.
        let mut shown: HashSet<_> = self.run_only.iter().map(|change| (change.mark, change.id.clone())).collect();
        self.run_only.extend(
            pending
                .into_iter()
                .filter_map(|change| shown.insert((change.mark, change.id.clone())).then_some(PendingMark { retryable: false, ..change })),
        );
    }

    fn pending_matches(&self, pending: &PendingMark, marks: &SavedMarks) -> bool {
        if !pending.retryable || pending.revision_floor != marks.revision_floor {
            return false;
        }
        if self.known_missing || pending.lineage.is_none() || pending.lineage != marks.lineage {
            return false;
        }
        let key = Self::revision_key(pending.mark, &pending.id);
        // A settings edit can change the visible choice without advancing our revision history.
        pending.key_revision == marks.mark_revisions.get(&key).copied() && pending.disk_value == marks.has(pending.mark, &pending.id)
    }

    fn stale_view_settings(&self, marks: &SavedMarks) -> HashSet<&'static str> {
        self.unsaved
            .iter()
            .filter_map(|pending| {
                let setting = pending.view_setting()?;
                (!self.pending_matches(pending, marks)).then_some(setting)
            })
            .collect()
    }

    fn next_lineage() -> String {
        static LINEAGES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let serial = LINEAGES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        format!("{}-{nanos}-{serial}", std::process::id())
    }
    fn revision_key(mark: Mark, id: &str) -> String {
        let mark = match mark {
            Mark::Favorite => "favorite",
            Mark::Hidden => "hidden",
            Mark::Seen => "seen",
            Mark::FormatOff => "format_off",
            Mark::Folder => "folder",
            Mark::View => "view",
        };
        format!("{mark}:{id}")
    }

    /// Only a versioned file this engine read can prove what a retry would replace. A missing file proves nothing:
    /// it may be one that other engines wrote and a reset removed since, so a mark that fails to save then stays
    /// in memory for this run only.
    fn has_retry_baseline(&self) -> bool {
        (self.save_observed || self.lock_snapshot) && !self.known_missing && self.disk.lineage.is_some()
    }

    fn pending(&self, mark: Mark, id: &str, value: bool, retryable: bool) -> PendingMark {
        let key = Self::revision_key(mark, id);
        PendingMark {
            mark,
            id: id.to_string(),
            value,
            retryable: retryable && self.has_retry_baseline(),
            lineage: self.disk.lineage.clone(),
            revision_floor: self.disk.revision_floor,
            key_revision: self.disk.mark_revisions.get(&key).copied(),
            disk_value: self.disk.has(mark, id),
        }
    }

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
    /// reason comes back to tell them. While another save holds the lock it is left in place, for a later read. A
    /// file that can't be read keeps the settings last read in force ([`Self::in_force`]), and so does its absence
    /// after this run moved it aside, until a file is there again.
    ///
    /// Also returns whether this call could read the folder. A call the automation roots keep out
    /// of it reads nothing and changes nothing here: the marks last read stay in force for
    /// everyone else (the open window), and only that call is told it could not read them.
    pub fn refresh(&mut self, force: bool) -> (Option<String>, bool) {
        // Counted when what this engine shows changed, whatever the cause: another window's save, a file that went
        // away, or a file the caller can (or no longer can) read.
        let before = self.current();
        let read = self.read(force, false);
        if !self.current().same_shown(&before) {
            self.changes += 1;
        }
        read
    }

    fn end_known_absence(&mut self) {
        if std::mem::take(&mut self.known_missing) {
            self.retry_generation = self.retry_generation.wrapping_add(1);
        }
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
            // Outside the automation roots: not read, nothing shown. Any other path that can't be checked (one that
            // isn't a plain file) is reported.
            Err(_) if crate::file_access::check_read(&path).is_err() => return (None, false),
            Err(e) => {
                self.readable = false;
                self.end_known_absence();
                return (Some(format!("plugin favorites not read: {e}")), false);
            }
        };
        let Some((len, _)) = stamp else {
            // Gone because this run moved it aside: the settings last read stay (the next save writes them back).
            // Otherwise the file was taken away, and with it its settings.
            self.known_missing = !self.moved_aside;
            if !self.moved_aside {
                self.disk = SavedMarks::default();
            }
            (self.content, self.readable) = (None, true);
            if held {
                self.save_observed = true;
            }
            return (None, true);
        };
        self.end_known_absence();
        // The size skips a file already known to be too large; the bounded read catches one that grew.
        let bytes = if len > MAX_PREFS_BYTES { Err(too_large()) } else { read_capped(&path) };
        let content = bytes.as_ref().ok().map(|b| hash(b));
        if !force && content.is_some() && self.content == content {
            self.readable = true;
            return (None, true);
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
                (self.disk, self.content, self.readable, self.moved_aside) = (marks, content, true, false);
                if held {
                    self.save_observed = true;
                }
                (None, true)
            }
            // A read that failed now (a permission or sharing error): the file stays where it is, and the settings last
            // read stay in force.
            Err((e, false)) => {
                (self.content, self.readable) = (None, false);
                (Some(format!("plugin favorites not read: {}: {e}", path.display())), false)
            }
            // The file itself is unusable. The settings last read stay in force (the formats switched off, the folders
            // added): a file that can't be used now is no reason to scan what the user switched off. Nothing of it is
            // shown.
            Err((e, true)) => {
                (self.content, self.readable) = (None, false);
                self.save_observed = false;
                self.lock_snapshot = false;
                self.retry_generation = self.retry_generation.wrapping_add(1);
                // The observed file may contain a newer generation than the cached snapshot. Its
                // cached lineage cannot authorize replay after this damaged generation, even when
                // quarantine itself is temporarily unavailable.
                let pending = std::mem::take(&mut self.unsaved);
                self.demote_retries(pending);
                // Moved aside under the save lock, and only if it is still unusable then: a save
                // that replaced it meanwhile is never moved out of the way.
                // Never waiting for it: while another save holds the lock the file is left, and read again next time.
                let lock = if held { None } else { SaveLock::try_take(&dir).ok() };
                let aside = if held || lock.is_some() { free_aside_name(&dir) } else { None };
                let kept = match aside {
                    Some(aside) if unusable(&path) => match crate::io::rename_path(&path, &aside) {
                        Ok(()) => {
                            self.moved_aside = true;
                            format!("; kept as {}", aside.display())
                        }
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
        self.saved_as(true)
    }

    /// [`Self::saved`], for a call that could (`readable`) or could not read the folder.
    pub fn saved_as(&self, readable: bool) -> bool {
        self.dir.is_some()
            && readable
            && self.readable
            && self.unsaved.is_empty()
            && self.run_only.is_empty()
            && self.unsaved_recent.is_empty()
            && self.denied_recent.is_empty()
    }

    /// Puts a plugin first in the recent list and saves it, holding the lock file but never waiting for it (an
    /// insert doesn't wait on another window's save); when the file can't be written now the insert still holds for
    /// this run, is saved with the next save, and the reason comes back. An insert by a call that may not write the
    /// file is listed for the run but never saved on its behalf.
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
            let (note, readable) = self.read(true, true);
            if let Some(note) = note {
                return Err(note);
            }
            if !readable {
                return Err(format!("{} is outside the folders this session may use", dir.display()));
            }
            let mut next = self.disk.clone();
            // Inserts this run couldn't save come first, as they did when made, then the file's.
            merge_recent(&mut next.recent, &pending);
            next.note_recent(id);
            self.write(&dir, &temp, next, &[]).map_err(|r| match r {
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
    /// now plus this change, beside its final name and moved over it. A toggle of a mark this run
    /// couldn't save flips that mark; any other toggle is decided from the file as read under the
    /// lock, so two toggles at once cancel out. Without `may_mark` the
    /// mark may only be cleared (a plugin the catalog doesn't know). When the file can't be
    /// written the change still holds for this run, and the reason comes back. A change that can't be saved replaces
    /// an older queued retry for the same mark, unless the call may not write: its change never takes over the retry.
    pub fn set(&mut self, mark: Mark, id: &str, value: Option<bool>, may_mark: bool) -> SetOutcome {
        let mut pending: Vec<_> = self.unsaved.iter().filter(|p| p.mark == mark && p.id == id).cloned().collect();
        let mut run_only: Vec<_> = self.run_only.iter().filter(|p| p.mark == mark && p.id == id).cloned().collect();
        // Resolve only an in-run override here. Without one, leave the toggle undecided until
        // `write_through` has reread the file while holding SaveLock.
        let in_run = run_only.last().or_else(|| pending.last()).map(|p| !p.value);
        let value = value.or(in_run);
        self.unsaved.retain(|p| !(p.mark == mark && p.id == id));
        self.run_only.retain(|p| !(p.mark == mark && p.id == id));
        let temp = self.dir.as_ref().map(|dir| Self::temp_path(dir));
        let retryable = temp.as_deref().is_some_and(|tmp| self.may_retry(tmp));
        let retry_generation = self.retry_generation;
        let result = self.write_through(mark, id, value, may_mark, temp.as_deref());
        if retry_generation != self.retry_generation {
            // The locked read invalidated this intent along with the pending marks still in the store.
            // A refused toggle can restore its previous display value, but never its retry authority.
            if run_only.is_empty() {
                run_only.extend(pending.drain(..).map(|change| PendingMark { retryable: false, ..change }));
            }
            pending.clear();
        }
        let (value, saved) = match result {
            Ok(v) => (v, Ok(())),
            Err(Refusal::Refused) => {
                self.unsaved.extend(pending);
                self.run_only.extend(run_only);
                return SetOutcome::Refused;
            }
            Err(Refusal::NotSaved(why)) => {
                // Decided from the marks in force for this call: the file's, if it may read them, and this run's.
                let readable = self.dir.as_ref().is_some_and(|d| crate::file_access::check_read(d.join(PREFS_FILE)).is_ok());
                let now = self.current_as(readable).has(mark, id);
                let value = value.unwrap_or(!now);
                if value && !may_mark {
                    self.unsaved.extend(pending);
                    self.run_only.extend(run_only);
                    return SetOutcome::Refused;
                }
                let pending_mark = self.pending(mark, id, value, retryable);
                if pending_mark.retryable {
                    self.unsaved.push(pending_mark);
                } else {
                    // Only a call that may not write leaves the older retry standing. A call that may write made the
                    // newer choice, which a later save must not overwrite with the older value.
                    if !retryable {
                        self.unsaved.extend(pending);
                    }
                    self.run_only.push(pending_mark);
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
                if !retryable {
                    self.unsaved.extend(pending);
                }
                let pending = self.pending(mark, id, value, false);
                self.run_only.push(pending);
                (value, Err(why))
            }
        };
        // Counted once the mark is set (or kept for the run): a refused one changes nothing.
        self.changes += 1;
        SetOutcome::Done { value, saved }
    }

    /// The save lock, giving way to another program after half a second of saving without a break. A save that waits
    /// for the lock looks for it at most [`LOCK_PAUSE`] apart, so an engine that saves again and again would take it
    /// back each time before the other one looked, until that one gave up. The break is [`LOCK_BREAK`].
    fn take_turn(&mut self, dir: &Path) -> Result<SaveLock, String> {
        if self.busy_since.is_some_and(|since| since.elapsed() >= LOCK_BUSY)
            && let Some(rest) = self.last_write.and_then(|at| LOCK_BREAK.checked_sub(at.elapsed()))
        {
            std::thread::sleep(rest);
        }
        let lock = SaveLock::take(dir)?;
        // Anything longer since the last write was a break, also one spent waiting for the lock.
        if self.last_write.is_none_or(|at| at.elapsed() >= LOCK_BREAK) {
            self.busy_since = Some(std::time::Instant::now());
        }
        Ok(lock)
    }

    fn write_through(&mut self, mark: Mark, id: &str, value: Option<bool>, may_mark: bool, temp: Option<&Path>) -> Result<bool, Refusal> {
        self.save_observed = false;
        self.lock_snapshot = self.readable && self.disk.lineage.is_some();
        let Some(dir) = self.dir.clone() else { return Err(Refusal::NotSaved("no settings folder".into())) };
        let Some(temp) = temp else { return Err(Refusal::NotSaved("no settings folder".into())) };
        let _lock = match self.take_turn(&dir) {
            Ok(lock) => {
                self.lock_snapshot = false;
                lock
            }
            Err(why) => return Err(Refusal::NotSaved(why)),
        };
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
        let written = self.write(&dir, temp, next, &[(mark, id.to_string())]);
        self.last_write = Some(std::time::Instant::now());
        written.map(|()| value)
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
        // Keep the last explicit value for each key, represented once. Repeated input ids
        // must not multiply pending overlays or their retry authority.
        let mut normalized: Vec<(String, bool)> = Vec::new();
        let mut positions: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
        for (id, value) in changes {
            if let Some(position) = positions.get(id.as_str()).copied() {
                normalized[position].1 = *value;
            } else {
                positions.insert(id.as_str(), normalized.len());
                normalized.push((id.clone(), *value));
            }
        }
        let changes = normalized.as_slice();
        let temp = self.dir.as_ref().map(|dir| Self::temp_path(dir));
        let retryable = temp.as_deref().is_some_and(|tmp| self.may_retry(tmp));
        let ids: std::collections::HashSet<&str> = changes.iter().map(|(id, _)| id.as_str()).collect();
        let previous: Vec<_> = self.unsaved.iter().filter(|p| p.mark == mark && ids.contains(p.id.as_str())).cloned().collect();
        self.unsaved.retain(|p| !(p.mark == mark && ids.contains(p.id.as_str())));
        self.run_only.retain(|p| !(p.mark == mark && ids.contains(p.id.as_str())));
        let retry_generation = self.retry_generation;
        let saved = (|| -> Result<(), Refusal> {
            self.save_observed = false;
            self.lock_snapshot = self.readable && self.disk.lineage.is_some();
            let Some(dir) = self.dir.clone() else { return Err(Refusal::NotSaved("no settings folder".into())) };
            let _lock = match self.take_turn(&dir) {
                Ok(lock) => {
                    self.lock_snapshot = false;
                    lock
                }
                Err(why) => return Err(Refusal::NotSaved(why)),
            };
            // A write-only call cannot replace newer settings from an earlier cached read.
            let (note, readable) = self.read(true, true);
            if let Some(note) = note {
                return Err(Refusal::NotSaved(note));
            }
            if !readable {
                return Err(Refusal::NotSaved(format!("{} is outside the folders this session may use", dir.display())));
            }
            let mut next = self.disk.clone();
            for (id, value) in changes {
                next.apply(&(mark, id.clone(), *value));
            }
            let Some(temp) = temp.as_deref() else { return Err(Refusal::NotSaved("no settings folder".into())) };
            let changed: Vec<_> = changes.iter().map(|(id, _)| (mark, id.clone())).collect();
            let written = self.write(&dir, temp, next, &changed);
            self.last_write = Some(std::time::Instant::now());
            written
        })();
        if let Err(ref why) = saved {
            // Every key in this failed batch shares the same retry authority. Keep older
            // authorized values when this batch can change only the display.
            let can_retry = retryable && !matches!(why, Refusal::TooLarge(_)) && self.has_retry_baseline();
            let pending: Vec<_> = changes.iter().map(|(id, value)| self.pending(mark, id, *value, can_retry)).collect();
            if can_retry {
                self.unsaved.extend(pending);
            } else {
                // Older retries stand only when this call may not write; a newer choice by one that may replaces them.
                if retry_generation == self.retry_generation && !retryable {
                    self.unsaved.extend(previous);
                }
                self.run_only.extend(pending);
            }
        }
        saved.map_err(|why| match why {
            Refusal::NotSaved(why) | Refusal::TooLarge(why) => why,
            Refusal::Refused => String::new(),
        })
    }

    /// Writes `next` as the file, beside its final name and moved over it, with the inserts this run couldn't save
    /// yet (any save carries them, not only the next insert's). The caller holds the save lock.
    fn write(&mut self, dir: &Path, tmp: &Path, mut next: SavedMarks, changed: &[(Mark, String)]) -> Result<(), Refusal> {
        merge_recent(&mut next.recent, &self.unsaved_recent);
        let mut with_pending = next.clone();
        let mut included = Vec::new();
        let mut stale = Vec::new();
        // A view selection writes complementary flags for the same setting. Replay all or none.
        let mut stale_views = self.stale_view_settings(&next);
        for change in &self.unsaved {
            if !change.view_setting().is_some_and(|setting| stale_views.contains(setting)) && self.pending_matches(change, &next) {
                with_pending.apply(&(change.mark, change.id.clone(), change.value));
                included.push(change.clone());
            } else {
                stale.push(change.clone());
            }
        }
        let mut changed_keys: Vec<String> = changed.iter().map(|(mark, id)| Self::revision_key(*mark, id)).collect();
        changed_keys.extend(included.iter().map(|p| Self::revision_key(p.mark, &p.id)));
        changed_keys.sort();
        changed_keys.dedup();
        advance_revisions(&mut with_pending, &changed_keys);
        if self.moved_aside {
            rotate_lineage(&mut with_pending, &changed_keys);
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
                let mut current_only = next;
                let mut current_keys: Vec<_> = changed.iter().map(|(mark, id)| Self::revision_key(*mark, id)).collect();
                current_keys.sort();
                current_keys.dedup();
                advance_revisions(&mut current_only, &current_keys);
                // The rotation a move-aside forces is part of what is written, so the retries are judged against it.
                if self.moved_aside {
                    rotate_lineage(&mut current_only, &current_keys);
                }
                if included.iter().any(|pending| !self.pending_matches(pending, &current_only)) {
                    return Err(Refusal::TooLarge(format!(
                        "plugin favorites would be larger than {MAX_PREFS_BYTES} bytes while preserving pending marks"
                    )));
                }
                let text = match serialize(&current_only) {
                    Ok(text) => text,
                    Err(Refusal::TooLarge(_)) => {
                        if !included.is_empty() {
                            return Err(Refusal::TooLarge(format!(
                                "plugin favorites would be larger than {MAX_PREFS_BYTES} bytes while preserving pending marks"
                            )));
                        }
                        // Keep the pre-existing user-data cap authoritative. A bounded ledger
                        // may be compacted with a fresh lineage, which invalidates old proofs.
                        current_only.lineage = Some(Self::next_lineage());
                        current_only.revision_floor = current_only.revision_seq;
                        current_only.mark_revisions.clear();
                        if current_keys.len() <= MAX_MARK_REVISIONS {
                            for key in &current_keys {
                                current_only.mark_revisions.insert(key.clone(), current_only.revision_seq);
                            }
                        }
                        match serialize(&current_only) {
                            Ok(text) => text,
                            Err(Refusal::TooLarge(_)) => {
                                // The user's payload still fits the original cap, but even an
                                // empty proof ledger does not. Preserve that payload and drop
                                // retry proof so every older pending intent fails closed.
                                current_only.lineage = None;
                                current_only.revision_seq = 0;
                                current_only.revision_floor = 0;
                                current_only.mark_revisions.clear();
                                serialize(&current_only)?
                            }
                            Err(other) => return Err(other),
                        }
                    }
                    Err(other) => return Err(other),
                };
                (current_only, text, false)
            }
            Err(other) => return Err(other),
        };
        let path = dir.join(PREFS_FILE);
        // A name of this save's own: two saves never write the same part file.
        crate::io::replace_file(tmp, &path, text.as_bytes()).map_err(|e| Refusal::NotSaved(e.to_string()))?;
        sweep_part_files(dir);
        (self.disk, self.moved_aside) = (next, false);
        self.content = Some(hash(text.as_bytes()));
        self.end_known_absence();
        let mut written = HashSet::new();
        if included_pending {
            written.extend(included.iter().map(PendingMark::key));
        }
        stale_views.extend(self.stale_view_settings(&self.disk));
        let mut retained = Vec::new();
        for pending in std::mem::take(&mut self.unsaved) {
            if written.contains(&pending.key()) {
                continue;
            }
            if !pending.view_setting().is_some_and(|setting| stale_views.contains(setting)) && self.pending_matches(&pending, &self.disk) {
                retained.push(pending);
            } else {
                stale.push(pending);
            }
        }
        self.unsaved = retained;
        self.demote_retries(stale);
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

/// Removes the part files (`plugins.json.<process>.<number>.tmp`) that saves left when their run stopped between writing
/// one and moving it over the file. The caller holds the save lock and has just saved, so no save is writing one now;
/// what can't be removed is left for the next save.
fn sweep_part_files(dir: &Path) {
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    crate::io::remove_files_named(dir, |name| {
        let middle = name.strip_prefix(PREFS_FILE).and_then(|n| n.strip_prefix('.')).and_then(|n| n.strip_suffix(".tmp"));
        middle.and_then(|m| m.split_once('.')).is_some_and(|(process, number)| digits(process) && digits(number))
    });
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
            pause = (pause * 2).min(LOCK_PAUSE);
        }
    }
}

/// Gives the CLAP and VST3 hosts the folders the user added. Nothing is scanned or loaded: the next scan reads them.
pub fn sync_hosts(marks: &SavedMarks) {
    guard_hosts();
    soundcraft_clap_host::set_search_dirs(crate::pack::folders().chain(marks.folders(Format::Clap)).collect());
    soundcraft_vst3_host::set_search_dirs(crate::pack::folders().chain(marks.folders(Format::Vst3)).collect());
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
/// nothing is scanned or loaded to answer. A command checking many ids takes one [`KnownIds`] instead.
pub fn known(id: &str) -> Known {
    KnownIds::now().of(id)
}

/// The hosts' last scans, taken once, for checking many ids in one command.
pub struct KnownIds {
    clap: Option<HashSet<String>>,
    vst3: Option<HashSet<String>>,
}

impl KnownIds {
    /// The CLAP and VST3 ids the hosts' last scans listed (`None`: not scanned yet).
    pub fn now() -> Self {
        Self {
            clap: soundcraft_clap_host::cached().map(|l| l.into_iter().map(|d| d.id).collect()),
            vst3: soundcraft_vst3_host::cached().map(|l| l.into_iter().map(|d| d.id).collect()),
        }
    }

    /// What the catalog knows of `id`: [`known`], from this snapshot.
    pub fn of(&self, id: &str) -> Known {
        classify(id, self.clap.as_ref().map(|s| s.contains(id)), self.vst3.as_ref().map(|s| s.contains(id)))
    }
}

/// [`known`], with the CLAP and VST3 scans given (`None`: not scanned yet).
pub fn known_in(id: &str, clap: Option<&[String]>, vst3: Option<&[String]>) -> Known {
    let listed = |scan: Option<&[String]>| scan.map(|ids| ids.iter().any(|i| i == id));
    classify(id, listed(clap), listed(vst3))
}

/// `in_clap` and `in_vst3`: whether that host's last scan listed `id` (`None`: not scanned yet).
fn classify(id: &str, in_clap: Option<bool>, in_vst3: Option<bool>) -> Known {
    let in_scan = |listed: Option<bool>| match listed {
        None => Known::Unchecked,
        Some(true) => Known::Listed,
        Some(false) => Known::Unknown,
    };
    if soundcraft_dsp::plugin_info(id).is_some() {
        Known::Listed
    } else if id.starts_with("clap:") {
        in_scan(in_clap)
    } else if id.starts_with("vst3:") {
        in_scan(in_vst3)
    } else if id.starts_with("au:") {
        Known::Unchecked
    } else {
        Known::Unknown
    }
}

#[cfg(test)]
mod retry_order_tests {
    use super::*;

    fn settings_dir(name: &str) -> PathBuf {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "soundcraft-plugin-mark-{name}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    fn versioned_settings() -> SavedMarks {
        SavedMarks {
            lineage: Some("test-lineage".into()),
            revision_seq: 1,
            revision_floor: 0,
            mark_revisions: BTreeMap::from([(PluginMarks::revision_key(Mark::Favorite, "compressor"), 1)]),
            ..SavedMarks::default()
        }
    }

    fn save(mark_store: &mut PluginMarks, dir: &Path, changes: &[(Mark, &str, bool)]) {
        let _lock = SaveLock::take(dir).unwrap();
        assert_eq!(mark_store.read(true, true), (None, true));
        let mut next = mark_store.disk.clone();
        let changed: Vec<_> = changes
            .iter()
            .map(|(mark, id, value)| {
                next.apply(&(*mark, (*id).to_string(), *value));
                (*mark, (*id).to_string())
            })
            .collect();
        let temp = PluginMarks::temp_path(dir);
        assert!(mark_store.write(dir, &temp, next, &changed).is_ok(), "fixture write should succeed");
    }

    #[test]
    fn a_waiting_save_gets_its_turn_between_the_saves_of_a_busy_engine() {
        let dir = settings_dir("turns");
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (started, busy) = std::sync::mpsc::channel();
        // An engine that saves again and again on a slow disk, for longer than a save waits.
        let saver = std::thread::spawn({
            let (dir, stop) = (dir.clone(), stop.clone());
            move || {
                let mut marks = PluginMarks::new(&dir);
                for _ in 0..15 {
                    let lock = marks.take_turn(&dir);
                    let _ = started.send(());
                    std::thread::sleep(std::time::Duration::from_millis(200));
                    marks.last_write = Some(std::time::Instant::now());
                    drop(lock);
                    if stop.load(std::sync::atomic::Ordering::Relaxed) {
                        break;
                    }
                }
            }
        });
        busy.recv().unwrap();
        let waited = SaveLock::take(&dir).map(drop);
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        saver.join().unwrap();
        assert_eq!(waited, Ok(()), "the other save got in between");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The break comes after real saves too, of one mark and of several, and only once they went on for long enough.
    #[test]
    fn a_busy_engine_gives_way_after_its_own_saves() {
        let dir = settings_dir("own-saves");
        let mut marks = PluginMarks::new(&dir);
        let one = |marks: &mut PluginMarks| {
            assert!(matches!(marks.set(Mark::Favorite, "compressor", None, true), SetOutcome::Done { saved: Ok(()), .. }));
        };
        let several = |marks: &mut PluginMarks| marks.set_each(Mark::Hidden, &["compressor".into()], true).unwrap();
        for save in [&one as &dyn Fn(&mut PluginMarks), &several] {
            save(&mut marks);
            let before = marks.last_write.expect("a save notes when it wrote");
            // As if it had been saving for a second.
            marks.busy_since = std::time::Instant::now().checked_sub(std::time::Duration::from_secs(1));
            save(&mut marks);
            let after = marks.last_write.expect("a save notes when it wrote");
            assert!(after - before >= LOCK_BREAK, "it gave way: {:?}", after - before);
            assert!(marks.busy_since.is_some_and(|since| since > before), "and counts anew");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn defer_mark(mark_store: &mut PluginMarks, dir: &Path, mark: Mark, id: &str, value: bool, blocked_temp_name: &str) {
        let _lock = SaveLock::take(dir).unwrap();
        assert_eq!(mark_store.read(true, true), (None, true));
        assert!(!mark_store.known_missing && mark_store.disk.lineage.is_some(), "fixture must have a positively observed versioned baseline");
        let mut next = mark_store.disk.clone();
        next.apply(&(mark, id.to_string(), value));
        let blocked_temp = dir.join(blocked_temp_name);
        std::fs::create_dir(&blocked_temp).unwrap();
        assert!(mark_store.write(dir, &blocked_temp, next, &[(mark, id.to_string())]).is_err());
        std::fs::remove_dir(&blocked_temp).unwrap();
        let pending = mark_store.pending(mark, id, value, true);
        assert!(pending.retryable);
        mark_store.unsaved.push(pending);
    }

    fn defer_favorite(mark_store: &mut PluginMarks, dir: &Path) {
        defer_mark(mark_store, dir, Mark::Favorite, "compressor", true, "plugins.json.test-blocked-temp");
    }

    fn defer_favorite_on_missing_file(mark_store: &mut PluginMarks, dir: &Path) {
        let _lock = SaveLock::take(dir).unwrap();
        assert_eq!(mark_store.read(true, true), (None, true));
        assert!(mark_store.known_missing && mark_store.disk.lineage.is_none());
        let mut next = mark_store.disk.clone();
        next.apply(&(Mark::Favorite, "compressor".into(), true));
        let blocked_temp = dir.join("plugins.json.test-blocked-first-write");
        std::fs::create_dir(&blocked_temp).unwrap();
        assert!(mark_store.write(dir, &blocked_temp, next, &[(Mark::Favorite, "compressor".into())]).is_err());
        std::fs::remove_dir(&blocked_temp).unwrap();
        let pending = mark_store.pending(Mark::Favorite, "compressor", true, true);
        assert!(!pending.retryable, "a missing file is no baseline for a retry");
        mark_store.run_only.push(pending);
    }

    #[test]
    fn stale_retry_does_not_override_a_newer_same_value_write() {
        let dir = settings_dir("stale-same-key");
        std::fs::write(dir.join(PREFS_FILE), serde_json::to_vec(&versioned_settings()).unwrap()).unwrap();
        let (mut retrying, mut other) = (PluginMarks::new(&dir), PluginMarks::new(&dir));
        assert_eq!(retrying.read(true, false), (None, true));
        assert_eq!(other.read(true, false), (None, true));
        defer_favorite(&mut retrying, &dir);

        // The second engine explicitly writes false, the value already on disk. Comparing
        // values alone cannot reveal that this newer same-key operation happened.
        save(&mut other, &dir, &[(Mark::Favorite, "compressor", false)]);
        save(&mut retrying, &dir, &[(Mark::Hidden, "room_reverb", true)]);
        let mut fresh = PluginMarks::new(&dir);
        assert_eq!(fresh.read(true, false), (None, true));
        assert!(!fresh.current().is_favorite("compressor"));
        assert!(fresh.current().is_hidden("room_reverb"));
        assert!(retrying.current().is_favorite("compressor"), "the stale value remains a run-only view for its origin");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn delayed_mark_does_not_replace_a_newer_on_disk_value_with_the_same_revision() {
        let dir = settings_dir("external-mark-edit");
        let path = dir.join(PREFS_FILE);
        let mut settings = versioned_settings();
        std::fs::write(&path, serde_json::to_vec(&settings).unwrap()).unwrap();
        let mut retrying = PluginMarks::new(&dir);
        defer_mark(&mut retrying, &dir, Mark::Favorite, "compressor", false, "plugins.json.test-blocked-clear");
        defer_mark(&mut retrying, &dir, Mark::Hidden, "room_reverb", true, "plugins.json.test-blocked-hide");

        // Change only the visible setting, keeping the lineage and per-key revision from the file.
        {
            let _lock = SaveLock::take(&dir).unwrap();
            settings.apply(&(Mark::Favorite, "compressor".into(), true));
            std::fs::write(&path, serde_json::to_vec(&settings).unwrap()).unwrap();
        }
        save(&mut retrying, &dir, &[(Mark::Seen, "vendor:plugin", true)]);
        let mut fresh = PluginMarks::new(&dir);
        assert_eq!(fresh.read(true, false), (None, true));
        assert!(fresh.current().is_favorite("compressor"), "the newer saved choice survives");
        assert!(fresh.current().is_hidden("room_reverb"), "the unrelated eligible retry still saves");
        assert!(fresh.current().is_seen("vendor:plugin"), "the current save still completes");
        assert!(!retrying.current().is_favorite("compressor"), "the stale clear remains a run-only choice");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn retry_keeps_each_plugin_view_selection_together() {
        let dir = settings_dir("view-retry-unit");
        let path = dir.join(PREFS_FILE);
        let mut settings = versioned_settings();
        std::fs::write(&path, serde_json::to_vec(&settings).unwrap()).unwrap();
        let mut retrying = PluginMarks::new(&dir);
        for (id, value) in [
            ("slot_view=list", true),
            ("slot_view=grid", false),
            ("slot_group=category", false),
            ("slot_group=maker", false),
            ("slot_group=az", true),
        ] {
            defer_mark(&mut retrying, &dir, Mark::View, id, value, "plugins.json.test-blocked-view");
        }
        assert_eq!(retrying.unsaved.len(), 5);

        {
            let _lock = SaveLock::take(&dir).unwrap();
            settings.apply(&(Mark::View, "slot_view=grid".into(), true));
            std::fs::write(&path, serde_json::to_vec(&settings).unwrap()).unwrap();
        }
        save(&mut retrying, &dir, &[(Mark::Favorite, "compressor", true)]);
        let mut fresh = PluginMarks::new(&dir);
        assert_eq!(fresh.read(true, false), (None, true));
        assert_eq!(fresh.current().view("slot_view"), Some("grid"));
        assert!(!fresh.current().has(Mark::View, "slot_view=list"), "the stale selection cannot leave a second saved option");
        assert_eq!(fresh.current().view("slot_group"), Some("az"), "the other view setting still retries");
        assert!(fresh.current().is_favorite("compressor"));
        assert_eq!(retrying.current().view("slot_view"), Some("list"));
        assert!(retrying.unsaved.is_empty());
        assert_eq!(retrying.run_only.iter().filter(|pending| pending.mark == Mark::View).count(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn simultaneous_toggles_decide_from_the_locked_disk_value() {
        let dir = settings_dir("serialized-toggles");
        std::fs::write(dir.join(PREFS_FILE), serde_json::to_vec(&versioned_settings()).unwrap()).unwrap();
        let (mut first, mut second) = (PluginMarks::new(&dir), PluginMarks::new(&dir));
        assert_eq!(first.read(true, false), (None, true));
        assert_eq!(second.read(true, false), (None, true));
        assert!(matches!(first.set(Mark::Favorite, "compressor", None, true), SetOutcome::Done { value: true, saved: Ok(()) }));
        assert!(matches!(second.set(Mark::Favorite, "compressor", None, true), SetOutcome::Done { value: false, saved: Ok(()) }));
        let mut fresh = PluginMarks::new(&dir);
        assert_eq!(fresh.read(true, false), (None, true));
        assert!(!fresh.current().is_favorite("compressor"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unrelated_engine_write_does_not_block_a_valid_pending_retry() {
        let dir = settings_dir("unrelated-write");
        std::fs::write(dir.join(PREFS_FILE), serde_json::to_vec(&versioned_settings()).unwrap()).unwrap();
        let (mut retrying, mut other) = (PluginMarks::new(&dir), PluginMarks::new(&dir));
        assert_eq!(retrying.read(true, false), (None, true));
        assert_eq!(other.read(true, false), (None, true));
        defer_favorite(&mut retrying, &dir);

        save(&mut other, &dir, &[(Mark::Hidden, "room_reverb", true)]);
        save(&mut retrying, &dir, &[(Mark::Seen, "vendor:plugin", true)]);
        let mut fresh = PluginMarks::new(&dir);
        assert_eq!(fresh.read(true, false), (None, true));
        assert!(fresh.current().is_favorite("compressor"));
        assert!(fresh.current().is_hidden("room_reverb"));
        assert!(fresh.current().is_seen("vendor:plugin"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lock_timeout_can_retry_from_a_previously_observed_versioned_snapshot() {
        let dir = settings_dir("lock-timeout-retry");
        std::fs::write(dir.join(PREFS_FILE), serde_json::to_vec(&versioned_settings()).unwrap()).unwrap();
        let mut retrying = PluginMarks::new(&dir);
        assert_eq!(retrying.read(true, false), (None, true));
        let (locked_tx, locked_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let lock_dir = dir.clone();
        let holder = std::thread::spawn(move || {
            let held = SaveLock::take(&lock_dir).unwrap();
            locked_tx.send(()).unwrap();
            release_rx.recv().unwrap();
            drop(held);
        });
        locked_rx.recv().unwrap();
        let outcome = retrying.set(Mark::Favorite, "compressor", Some(true), true);
        assert!(matches!(outcome, SetOutcome::Done { saved: Err(_), .. }));
        assert_eq!(retrying.unsaved.len(), 1);
        assert!(retrying.unsaved[0].retryable, "only the positively observed versioned snapshot supports retry");
        release_tx.send(()).unwrap();
        holder.join().unwrap();

        let mut other = PluginMarks::new(&dir);
        assert_eq!(other.read(true, false), (None, true));
        save(&mut other, &dir, &[(Mark::Hidden, "room_reverb", true)]);
        assert!(matches!(retrying.set(Mark::Seen, "vendor:plugin", Some(true), true), SetOutcome::Done { saved: Ok(()), .. }));
        let mut fresh = PluginMarks::new(&dir);
        assert_eq!(fresh.read(true, false), (None, true));
        assert!(fresh.current().is_favorite("compressor"));
        assert!(fresh.current().is_hidden("room_reverb"));
        assert!(fresh.current().is_seen("vendor:plugin"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_legacy_rewrite_invalidates_retry_metadata() {
        let dir = settings_dir("legacy-reset");
        std::fs::write(dir.join(PREFS_FILE), serde_json::to_vec(&versioned_settings()).unwrap()).unwrap();
        let mut retrying = PluginMarks::new(&dir);
        assert_eq!(retrying.read(true, false), (None, true));
        defer_favorite(&mut retrying, &dir);

        // An older writer drops fields it does not know, even when the visible mark stays false.
        {
            let _lock = SaveLock::take(&dir).unwrap();
            std::fs::write(dir.join(PREFS_FILE), r#"{"favorites":[],"hidden":[],"seen":[],"formats_off":[],"folders":[],"views":[],"recent":[]}"#)
                .unwrap();
        }
        let mut legacy_reader = PluginMarks::new(&dir);
        {
            let _lock = SaveLock::take(&dir).unwrap();
            assert_eq!(legacy_reader.read(true, true), (None, true));
            assert!(!legacy_reader.pending(Mark::Favorite, "compressor", true, true).retryable, "legacy baseline is unknown");
        }
        save(&mut retrying, &dir, &[(Mark::Hidden, "room_reverb", true)]);
        let mut fresh = PluginMarks::new(&dir);
        assert_eq!(fresh.read(true, false), (None, true));
        assert!(!fresh.current().is_favorite("compressor"));
        assert!(fresh.current().is_hidden("room_reverb"));
        assert!(retrying.unsaved.is_empty(), "metadata loss invalidates stale retry authority");
        assert_ne!(retrying.disk.lineage.as_deref(), Some("test-lineage"), "the new writer creates a new lineage after legacy reset");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn quarantined_generation_keeps_cached_settings_but_invalidates_retries() {
        let dir = settings_dir("quarantine-invalidates-retry");
        std::fs::write(dir.join(PREFS_FILE), serde_json::to_vec(&versioned_settings()).unwrap()).unwrap();
        let mut writer = PluginMarks::new(&dir);
        assert_eq!(writer.read(true, false), (None, true));
        assert!(matches!(writer.set(Mark::Hidden, "room_reverb", Some(true), true), SetOutcome::Done { saved: Ok(()), .. }));

        let (mut retrying, mut remote) = (PluginMarks::new(&dir), PluginMarks::new(&dir));
        assert_eq!(retrying.read(true, false), (None, true));
        assert_eq!(remote.read(true, false), (None, true));
        defer_favorite(&mut retrying, &dir);
        defer_mark(&mut remote, &dir, Mark::Seen, "vendor:plugin", true, "plugins.json.test-blocked-remote-temp");
        let old_lineage = retrying.disk.lineage.clone().unwrap();
        std::fs::write(dir.join(PREFS_FILE), b"{damaged generation").unwrap();
        let warning = retrying.refresh(true).0.expect("the damaged file is reported");
        assert!(warning.contains("kept as"), "{warning}");
        assert!(!dir.join(PREFS_FILE).exists(), "the unusable generation was quarantined");
        assert!(retrying.in_force().is_hidden("room_reverb"), "cached settings remain in force");
        assert!(retrying.unsaved.is_empty(), "cached lineage no longer authorizes stale retry");
        assert!(retrying.run_only.iter().any(|p| p.mark == Mark::Favorite && p.id == "compressor" && p.value));

        assert_eq!(retrying.refresh(true), (None, true), "absence after quarantine is not a missing-file reset");
        assert!(retrying.current().is_hidden("room_reverb"), "quarantined settings return to the current view");
        assert!(retrying.current().is_favorite("compressor"), "the old intent remains visible for this run");
        assert!(matches!(retrying.set(Mark::Seen, "local:plugin", Some(true), true), SetOutcome::Done { saved: Ok(()), .. }));
        assert!(!retrying.saved(), "the quarantined retry remains explicitly unsaved");
        assert_ne!(retrying.disk.lineage.as_deref(), Some(old_lineage.as_str()), "recovery writes a new lineage");

        assert!(matches!(remote.set(Mark::Favorite, "chorus", Some(true), true), SetOutcome::Done { saved: Ok(()), .. }));
        assert!(remote.unsaved.is_empty(), "the remote engine rejects its stale old-lineage retry");
        assert!(remote.run_only.iter().any(|p| p.mark == Mark::Seen && p.id == "vendor:plugin" && p.value));

        let mut fresh = PluginMarks::new(&dir);
        assert_eq!(fresh.read(true, false), (None, true));
        assert!(fresh.current().is_hidden("room_reverb"), "cached user settings survive the quarantine write");
        assert!(fresh.current().is_seen("local:plugin"), "the recovery writer's new authorized write survives");
        assert!(fresh.current().is_favorite("chorus"), "the other engine's fresh authorized write survives");
        assert!(!fresh.current().is_favorite("compressor"), "stale pending intent never reaches disk");
        assert!(!fresh.current().is_seen("vendor:plugin"), "the remote stale retry never reaches disk");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_same_key_save_during_quarantine_cannot_restore_an_older_retry() {
        for (name, batch) in [("quarantine-same-key-single", false), ("quarantine-same-key-batch", true)] {
            let dir = settings_dir(name);
            let path = dir.join(PREFS_FILE);
            let mut baseline = versioned_settings();
            baseline.apply(&(Mark::Hidden, "room_reverb".into(), true));
            std::fs::write(&path, serde_json::to_vec(&baseline).unwrap()).unwrap();
            let mut retrying = PluginMarks::new(&dir);
            defer_favorite(&mut retrying, &dir);
            std::fs::write(&path, b"{interrupted settings write").unwrap();

            if batch {
                assert!(retrying.set_changes(Mark::Favorite, &[("compressor".into(), false)]).is_err());
            } else {
                assert!(matches!(retrying.set(Mark::Favorite, "compressor", Some(false), true), SetOutcome::Done { value: false, saved: Err(_) }));
            }
            assert!(!path.exists(), "the failed same-key write observed and quarantined the damaged file");
            assert!(!retrying.current().is_favorite("compressor"), "the latest choice remains in effect during this run");

            assert!(matches!(retrying.set(Mark::Seen, "local:plugin", Some(true), true), SetOutcome::Done { saved: Ok(()), .. }));
            let mut fresh = PluginMarks::new(&dir);
            assert_eq!(fresh.read(true, false), (None, true));
            assert!(fresh.current().is_hidden("room_reverb"), "recovery keeps cached settings");
            assert!(fresh.current().is_seen("local:plugin"), "the later save persists its own change");
            assert!(!fresh.current().is_favorite("compressor"), "recovery must not persist the earlier failed favorite");
            assert!(retrying.unsaved.is_empty());
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn a_known_missing_file_can_retry_its_first_mark_after_transient_write_failure() {
        // The maintainers chose the opposite of what this name says: a first mark that fails while the file is missing
        // is kept for this run only and reported unsaved, because a later save cannot tell a transient failure from a
        // settings reset in between.
        let dir = settings_dir("missing-first-write");
        let prefs = dir.join(PREFS_FILE);
        let (mut waiting, mut other) = (PluginMarks::new(&dir), PluginMarks::new(&dir));
        defer_favorite_on_missing_file(&mut waiting, &dir);
        assert!(waiting.unsaved.is_empty(), "the mark holds no retry");
        assert!(!waiting.saved(), "the mark is reported unsaved");

        // Another engine writes the file and a reset removes it before the waiting engine reads it again.
        save(&mut other, &dir, &[(Mark::Favorite, "compressor", false)]);
        std::fs::remove_file(&prefs).unwrap();
        save(&mut waiting, &dir, &[(Mark::Hidden, "room_reverb", true)]);

        let mut fresh = PluginMarks::new(&dir);
        assert_eq!(fresh.read(true, false), (None, true));
        assert!(fresh.current().is_hidden("room_reverb"), "the later save keeps its own change");
        assert!(!fresh.current().is_favorite("compressor"), "the earlier mark cannot return after a reset");
        assert!(waiting.current().is_favorite("compressor"), "the mark stays visible for this run");
        assert!(!waiting.saved(), "the mark is still reported unsaved");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_save_that_changes_only_retry_metadata_is_no_change_to_a_window() {
        let dir = settings_dir("metadata-only-save");
        std::fs::write(dir.join(PREFS_FILE), serde_json::to_vec(&versioned_settings()).unwrap()).unwrap();
        let (mut shown, mut other) = (PluginMarks::new(&dir), PluginMarks::new(&dir));
        assert_eq!(shown.refresh(true), (None, true));
        assert_eq!(other.read(true, false), (None, true));
        let changes = shown.changes();
        // The other engine explicitly clears a mark that is already clear: the revision advances, nothing shown does.
        save(&mut other, &dir, &[(Mark::Favorite, "limiter", false)]);
        assert_eq!(shown.refresh(false), (None, true));
        assert_eq!(shown.changes(), changes);
        save(&mut other, &dir, &[(Mark::Favorite, "limiter", true)]);
        assert_eq!(shown.refresh(false), (None, true));
        assert!(shown.changes() > changes);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_retry_queued_after_a_quarantine_survives_a_size_fallback() {
        let size = |marks: &SavedMarks| serde_json::to_vec(marks).unwrap().len();
        let mut baseline = versioned_settings();
        baseline.recent = (0..RECENT_CAP - 1).map(|i| format!("recent-{i}")).collect();
        baseline.recent.push(String::new());
        let mut favorite = baseline.clone();
        favorite.apply(&(Mark::Favorite, "compressor".into(), true));
        advance_revisions(&mut favorite, &[PluginMarks::revision_key(Mark::Favorite, "compressor")]);
        let mut unversioned = baseline.clone();
        unversioned.apply(&(Mark::Hidden, "room_reverb".into(), true));
        unversioned.lineage = None;
        // Room for the rotated lineage a quarantine forces on the next write.
        let padding = MAX_PREFS_BYTES as usize - size(&baseline).max(size(&favorite)).max(size(&unversioned)) - 64;
        baseline.recent.last_mut().unwrap().push_str(&"x".repeat(padding));
        let dir = settings_dir("cap-after-quarantine");
        let path = dir.join(PREFS_FILE);
        std::fs::write(&path, serde_json::to_vec(&baseline).unwrap()).unwrap();
        let mut marks = PluginMarks::new(&dir);
        assert_eq!(marks.read(true, false), (None, true));
        std::fs::write(&path, b"{damaged generation").unwrap();
        assert!(marks.refresh(true).0.expect("the damaged file is reported").contains("kept as"));
        assert!(marks.moved_aside);
        defer_favorite(&mut marks, &dir);
        assert_eq!(marks.unsaved.len(), 1);

        assert!(matches!(marks.set(Mark::Hidden, "room_reverb", Some(true), true), SetOutcome::Done { saved: Err(_), .. }));
        assert!(!path.exists(), "the refused save wrote nothing");
        assert_eq!(marks.unsaved.len(), 1, "the retry stays queued instead of turning run-only after the rotation");
        assert!(marks.unsaved[0].retryable);

        assert!(marks.note_recent("delay").is_ok());
        let mut fresh = PluginMarks::new(&dir);
        assert_eq!(fresh.read(true, false), (None, true));
        assert!(fresh.current().is_favorite("compressor"), "the retry saved with the later, smaller save");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn observed_replacement_retires_a_pending_mark_from_an_earlier_missing_file() {
        let dir = settings_dir("observed-replacement-after-missing");
        let prefs = dir.join(PREFS_FILE);
        let (mut waiting, mut other) = (PluginMarks::new(&dir), PluginMarks::new(&dir));
        defer_favorite_on_missing_file(&mut waiting, &dir);
        assert!(!prefs.exists());
        assert!(waiting.current().is_favorite("compressor"));

        save(&mut other, &dir, &[(Mark::Hidden, "room_reverb", true)]);
        assert_eq!(waiting.refresh(true), (None, true));
        assert!(waiting.current().is_hidden("room_reverb"), "the waiting engine observed the replacement file");
        std::fs::remove_file(&prefs).unwrap();
        assert_eq!(waiting.refresh(true), (None, true));
        assert!(!waiting.current().is_hidden("room_reverb"), "removal starts a fresh baseline");
        save(&mut waiting, &dir, &[(Mark::Hidden, "effect", true)]);

        let mut fresh = PluginMarks::new(&dir);
        assert_eq!(fresh.read(true, false), (None, true));
        assert!(fresh.current().is_hidden("effect"));
        assert!(!fresh.current().is_favorite("compressor"), "the old retry must not cross an observed replacement");
        assert!(waiting.current().is_favorite("compressor"), "the deferred choice remains visible for this run");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn revision_floor_compacts_history_without_dropping_user_marks() {
        let dir = settings_dir("revision-floor");
        let revisions = (0..MAX_MARK_REVISIONS).map(|n| (format!("old-key-{n:05}-{}", "x".repeat(180)), 1)).collect();
        let marks = SavedMarks {
            lineage: Some("bounded-history".into()),
            revision_seq: 1,
            mark_revisions: revisions,
            favorites: BTreeSet::from(["compressor".into()]),
            ..SavedMarks::default()
        };
        let bytes = serde_json::to_vec(&marks).unwrap();
        assert!((bytes.len() as u64) < MAX_PREFS_BYTES);
        std::fs::write(dir.join(PREFS_FILE), bytes).unwrap();
        let mut store = PluginMarks::new(&dir);
        save(&mut store, &dir, &[(Mark::Hidden, "room_reverb", true)]);
        let mut fresh = PluginMarks::new(&dir);
        assert_eq!(fresh.read(true, false), (None, true));
        assert!(fresh.current().is_favorite("compressor"));
        assert!(fresh.current().is_hidden("room_reverb"));
        assert_eq!(fresh.disk.revision_floor, 2);
        assert_eq!(fresh.disk.mark_revisions.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn updating_a_tracked_key_at_the_revision_cap_preserves_unrelated_retries() {
        let dir = settings_dir("revision-cap-existing");
        let folder = "clap:unconfigured";
        let folder_key = PluginMarks::revision_key(Mark::Folder, folder);
        let unrelated_key = PluginMarks::revision_key(Mark::Hidden, "room_reverb");
        let mut baseline = versioned_settings();
        baseline.mark_revisions.insert(folder_key.clone(), 1);
        baseline.mark_revisions.insert(unrelated_key, 1);
        let remaining = MAX_MARK_REVISIONS - baseline.mark_revisions.len();
        baseline.mark_revisions.extend((0..remaining).map(|n| (format!("seen:plugin-{n}"), 1)));
        let bytes = serde_json::to_vec(&baseline).unwrap();
        assert_eq!(baseline.mark_revisions.len(), MAX_MARK_REVISIONS);
        assert!((bytes.len() as u64) < MAX_PREFS_BYTES);
        std::fs::write(dir.join(PREFS_FILE), bytes).unwrap();

        let (mut retrying, mut other) = (PluginMarks::new(&dir), PluginMarks::new(&dir));
        defer_favorite(&mut retrying, &dir);
        assert!(matches!(other.set(Mark::Folder, folder, Some(false), true), SetOutcome::Done { value: false, saved: Ok(()) }));
        save(&mut retrying, &dir, &[(Mark::Hidden, "room_reverb", true)]);
        let mut fresh = PluginMarks::new(&dir);
        assert_eq!(fresh.read(true, false), (None, true));
        assert!(fresh.current().is_favorite("compressor"), "the existing folder key must not invalidate the unrelated pending favorite");
        assert!(fresh.current().is_hidden("room_reverb"));
        assert!(fresh.current().folders(Format::Clap).is_empty());
        assert_eq!(fresh.disk.mark_revisions[&folder_key], 2, "the explicit clear still advances the folder revision");
        assert_eq!(fresh.disk.revision_floor, baseline.revision_floor);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cap_fallback_preserves_an_eligible_retry_for_a_later_smaller_save() {
        let size = |marks: &SavedMarks| serde_json::to_vec(marks).unwrap().len();
        let mut baseline = versioned_settings();
        baseline.recent = (0..RECENT_CAP - 1).map(|i| format!("recent-{i}")).collect();
        baseline.recent.push(String::new());
        let mut favorite = baseline.clone();
        favorite.apply(&(Mark::Favorite, "compressor".into(), true));
        advance_revisions(&mut favorite, &[PluginMarks::revision_key(Mark::Favorite, "compressor")]);
        let mut current_only = baseline.clone();
        current_only.apply(&(Mark::Hidden, "room_reverb".into(), true));
        advance_revisions(&mut current_only, &[PluginMarks::revision_key(Mark::Hidden, "room_reverb")]);
        let mut unversioned = current_only.clone();
        unversioned.lineage = None;
        unversioned.revision_seq = 0;
        unversioned.revision_floor = 0;
        unversioned.mark_revisions.clear();
        // ASCII adds one serialized byte per character to the oldest recent entry.
        let padding = MAX_PREFS_BYTES as usize - size(&baseline).max(size(&favorite)).max(size(&unversioned));
        assert!(size(&current_only) + padding > MAX_PREFS_BYTES as usize, "even current-only metadata exceeds the cap");
        baseline.recent.last_mut().unwrap().push_str(&"x".repeat(padding));
        assert!(size(&baseline) <= MAX_PREFS_BYTES as usize);
        assert!(size(&favorite) + padding <= MAX_PREFS_BYTES as usize, "the initial retry fits before the failed write");
        assert!(size(&unversioned) + padding <= MAX_PREFS_BYTES as usize, "the unversioned payload alone fits");
        let dir = settings_dir("cap-pending-retention");
        let original = serde_json::to_vec(&baseline).unwrap();
        std::fs::write(dir.join(PREFS_FILE), &original).unwrap();
        let mut marks = PluginMarks::new(&dir);
        assert_eq!(marks.read(true, false), (None, true));
        defer_favorite(&mut marks, &dir);
        assert!(matches!(marks.set(Mark::Hidden, "room_reverb", Some(true), true), SetOutcome::Done { saved: Err(_), .. }));
        assert_eq!(std::fs::read(dir.join(PREFS_FILE)).unwrap(), original, "failed fallback leaves the file unchanged");
        assert_eq!(marks.unsaved.len(), 1, "eligible retry remains queued");
        assert!(marks.unsaved[0].retryable);
        assert!(marks.current().is_hidden("room_reverb"), "the refused save remains visible in this run");

        assert!(marks.note_recent("delay").is_ok(), "the new recent evicts the huge oldest entry and allows retry");
        assert!(marks.unsaved.is_empty());
        let mut fresh = PluginMarks::new(&dir);
        assert_eq!(fresh.read(true, false), (None, true));
        assert!(fresh.current().is_favorite("compressor"));
        assert!(!fresh.current().is_hidden("room_reverb"), "the refused current-only value was not saved");
        assert_eq!(fresh.current().recent().first().map(String::as_str), Some("delay"));
        assert_eq!(fresh.current().recent().len(), RECENT_CAP);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn denied_same_key_override_keeps_retry_authority_separate() {
        let dir = settings_dir("run-only-override");
        std::fs::write(dir.join(PREFS_FILE), serde_json::to_vec(&versioned_settings()).unwrap()).unwrap();
        let roots = crate::file_access::AutomationRoots::new(&[dir.as_path()], &[dir.as_path()]).unwrap().unwrap();
        let read_only = crate::file_access::AutomationRoots::denying_writes_in(&roots, &dir);
        let mut marks = PluginMarks::new(&dir);
        assert_eq!(marks.read(true, false), (None, true));
        defer_favorite(&mut marks, &dir);
        crate::file_access::confine(Some(&read_only), || {
            assert!(matches!(marks.set(Mark::Favorite, "compressor", Some(false), true), SetOutcome::Done { saved: Err(_), .. }));
            assert!(!marks.current().is_favorite("compressor"));
        });
        save(&mut marks, &dir, &[(Mark::Hidden, "room_reverb", true)]);
        assert!(!marks.current().is_favorite("compressor"));
        let mut fresh = PluginMarks::new(&dir);
        assert_eq!(fresh.read(true, false), (None, true));
        assert!(fresh.current().is_favorite("compressor"), "the original authorized retry was retained");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_newer_choice_that_cannot_be_saved_replaces_the_older_retry() {
        for (name, batch) in [("newer-choice-single", false), ("newer-choice-batch", true)] {
            let dir = settings_dir(name);
            let path = dir.join(PREFS_FILE);
            let original = serde_json::to_vec(&versioned_settings()).unwrap();
            std::fs::write(&path, &original).unwrap();
            let mut marks = PluginMarks::new(&dir);
            defer_favorite(&mut marks, &dir);
            assert_eq!(marks.unsaved.len(), 1);

            // The locked read fails for a moment: the file is not a plain file now.
            std::fs::remove_file(&path).unwrap();
            std::fs::create_dir(&path).unwrap();
            if batch {
                assert!(marks.set_changes(Mark::Favorite, &[("compressor".into(), false)]).is_err());
            } else {
                assert!(matches!(marks.set(Mark::Favorite, "compressor", Some(false), true), SetOutcome::Done { value: false, saved: Err(_) }));
            }
            assert!(!marks.current().is_favorite("compressor"), "the newer choice shows for this run");
            assert!(marks.unsaved.is_empty(), "the older retry does not outlive the newer choice");

            std::fs::remove_dir(&path).unwrap();
            std::fs::write(&path, &original).unwrap();
            save(&mut marks, &dir, &[(Mark::Hidden, "room_reverb", true)]);
            let mut fresh = PluginMarks::new(&dir);
            assert_eq!(fresh.read(true, false), (None, true));
            assert!(fresh.current().is_hidden("room_reverb"));
            assert!(!fresh.current().is_favorite("compressor"), "a later save must not write the older value over the newer choice");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn failed_batch_preserves_retry_and_display_precedence_across_mark_kinds() {
        let dir = settings_dir("batch-retry-mark-kinds");
        std::fs::write(dir.join(PREFS_FILE), serde_json::to_vec(&versioned_settings()).unwrap()).unwrap();
        let mut marks = PluginMarks::new(&dir);
        defer_favorite(&mut marks, &dir);
        defer_mark(&mut marks, &dir, Mark::Hidden, "compressor", true, "plugins.json.test-blocked-hide");

        let roots = crate::file_access::AutomationRoots::new(&[dir.as_path()], &[dir.as_path()]).unwrap().unwrap();
        let read_only = crate::file_access::AutomationRoots::denying_writes_in(&roots, &dir);
        crate::file_access::confine(Some(&read_only), || {
            assert!(marks.set_changes(Mark::Hidden, &[("compressor".into(), false), ("room_reverb".into(), true)]).is_err());
            assert_eq!(marks.unsaved.len(), 2, "the denied batch retains both earlier retry proofs");
            assert!(!marks.current().is_hidden("compressor"), "the newer display value wins");
        });
        let mut other = PluginMarks::new(&dir);
        save(&mut other, &dir, &[(Mark::Hidden, "compressor", false)]);
        save(&mut marks, &dir, &[(Mark::Seen, "local:plugin", true)]);

        let mut fresh = PluginMarks::new(&dir);
        assert_eq!(fresh.read(true, false), (None, true));
        assert!(fresh.current().is_favorite("compressor"), "the other mark kind's valid retry is saved");
        assert!(!fresh.current().is_hidden("compressor"), "a stale hidden retry cannot reach disk");
        assert!(!fresh.current().is_hidden("room_reverb"), "the denied batch cannot reach disk");
        assert!(marks.current().is_hidden("room_reverb"));
        assert!(!marks.current().is_hidden("compressor"), "demotion cannot replace the newer display value");
        assert!(marks.unsaved.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn repeated_batch_ids_keep_last_value_and_one_authorized_retry() {
        let dir = settings_dir("duplicate-batch-ids");
        std::fs::write(dir.join(PREFS_FILE), serde_json::to_vec(&versioned_settings()).unwrap()).unwrap();
        let roots = crate::file_access::AutomationRoots::new(&[dir.as_path()], &[dir.as_path()]).unwrap().unwrap();
        let read_only = crate::file_access::AutomationRoots::denying_writes_in(&roots, &dir);
        let mut marks = PluginMarks::new(&dir);
        assert_eq!(marks.read(true, false), (None, true));
        defer_favorite(&mut marks, &dir);
        crate::file_access::confine(Some(&read_only), || {
            assert!(marks.set_changes(Mark::Favorite, &[("compressor".into(), false), ("compressor".into(), true)]).is_err());
            assert!(marks.current().is_favorite("compressor"), "last repeated value is shown");
            assert_eq!(marks.unsaved.len(), 1, "one prior authorized retry is retained");
            assert_eq!(marks.run_only.len(), 1, "the repeated batch contributes one display override");
            assert!(marks.unsaved[0].retryable);
            assert!(marks.run_only[0].value);
        });
        let _ = std::fs::remove_dir_all(&dir);
    }
}
