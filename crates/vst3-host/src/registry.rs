//! The process-wide VST3 registry: scan cache, leaked `PluginInfo`s, instantiation.

use crate::ffi::{Bundle, Instance, PARAM_BYPASS, PARAM_HIDDEN, PARAM_READ_ONLY, RawParam};
use crate::plugin::Vst3Plugin;
use crate::scan as paths;
use crate::{AUDIO_MODULE_CLASS, Vst3Descriptor, Vst3Error, parse_id};
use soundcraft_dsp::{ParamInfo, Plugin, PluginInfo, Taper, Unit};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::SystemTime;

/// Most labels read for a stepped parameter (more steps are shown as a plain range).
const MAX_CHOICES: i32 = 128;

#[derive(Default)]
struct Registry {
    scanned: Option<Vec<Vst3Descriptor>>,
    /// Folders added with `add_search_dir`.
    extra_dirs: Vec<PathBuf>,
    /// The folders the user added (`set_search_dirs`), kept apart so setting them never drops the others.
    user_dirs: Vec<PathBuf>,
    /// One leaked `PluginInfo` per plugin type that was actually instantiated (bounded by the
    /// number of distinct installed plugins).
    /// Each is kept with the file it was learned from: it describes that copy only.
    infos: HashMap<String, (Vst3Descriptor, &'static PluginInfo)>,
    /// Ids that failed to instantiate (not retried every UI frame), with the file that failed: another copy is tried.
    failed: HashMap<String, PathBuf>,
    /// Each file the last scan read, with its modified time and the plugins in it, so a scan for new plugins reads
    /// only files that are new or changed.
    files: HashMap<PathBuf, (Stamp, Vec<Vst3Descriptor>)>,
    /// Files the scans couldn't load: modified time and reason.
    failures: HashMap<PathBuf, (Stamp, String)>,
    /// Each file whose code this process loaded, as it was when loaded, and its plugins. Kept when a folder is
    /// removed: the module stays loaded, so a copy changed meanwhile still needs a restart when the folder returns.
    loaded: HashMap<PathBuf, (Stamp, Vec<Vst3Descriptor>)>,
}

/// What tells a file changed: its own modified time and, for a bundle folder, the binary inside it and that binary's
/// modified time (installing or repairing the binary can leave the folder's own time as it was).
type Stamp = (Option<SystemTime>, Option<(PathBuf, Option<SystemTime>)>);

fn stamp(path: &Path) -> Stamp {
    let binary = paths::bundle_binary(path).filter(|b| b != path).map(|b| {
        let t = modified(&b);
        (b, t)
    });
    (modified(path), binary)
}

/// Why a file that changed since its code was loaded isn't read again: the process keeps the loaded module (the
/// plugins made from it still run on it), so reading the file would only return the old plugins.
fn restart_needed(r: &Registry, path: &Path, now: &Stamp, loaded: bool) -> Option<Vst3Error> {
    let (was, _) = r.files.get(path).or_else(|| r.loaded.get(path))?;
    (loaded && was != now).then(|| {
        Vst3Error::Load(path.display().to_string(), "it changed since SoundCraft loaded it; restart SoundCraft to load the new version".into())
    })
}

/// The check the user's folders and the files in them must pass to be scanned (`set_user_path_check`).
static USER_PATH_CHECK: OnceLock<fn(&Path) -> bool> = OnceLock::new();

pub fn set_user_path_check(check: fn(&Path) -> bool) {
    let _ = USER_PATH_CHECK.set(check);
}

fn may_read(path: &Path) -> bool {
    USER_PATH_CHECK.get().is_none_or(|check| check(path))
}

/// A plugin file in the user's folders may be read: the file, and the binary a bundle holds (a link inside a bundle
/// to a binary elsewhere is checked where it leads).
fn may_load(path: &Path) -> bool {
    may_load_with(path, may_read)
}

/// The user's folders sorted for a scan by `check`: the plugin files that may load, and the places out of reach, where
/// what an earlier scan found is kept as it was rather than dropped. Out of reach are a folder `check` refuses, a
/// linked folder in one that the walk didn't follow, and a file whose binary `check` refuses.
fn user_bundles(dirs: &[PathBuf], check: &dyn Fn(&Path) -> bool) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let (open, closed): (Vec<PathBuf>, Vec<PathBuf>) = dirs.iter().cloned().partition(|d| check(d));
    let closed = std::cell::RefCell::new(closed);
    let keep = |d: &Path| {
        check(d) || {
            closed.borrow_mut().push(d.to_path_buf());
            false
        }
    };
    let (loadable, refused): (Vec<PathBuf>, Vec<PathBuf>) =
        paths::find_bundles_within(&open, keep).into_iter().partition(|p| may_load_with(p, check));
    let mut closed = closed.into_inner();
    closed.extend(refused);
    (loadable, closed)
}

fn may_load_with(path: &Path, check: impl Fn(&Path) -> bool) -> bool {
    // The bundle's binary folders first, so finding the binary never lists a linked folder out of reach.
    let folders_ok = paths::arch_dirs(paths::Os::current()).iter().map(|d| path.join("Contents").join(d)).all(|f| !f.exists() || check(&f));
    check(path) && folders_ok && paths::bundle_binary(path).is_none_or(|b| check(&b))
}

/// The copy of plugin `id` this process makes it from: the one its first instance came from, for the rest of the run
/// (instances already made keep running on that code, even when another copy takes the id or the folder is removed,
/// and the inserts that reuse them take its parameters), else the one the catalog holds now.
fn copy_for(r: &Registry, id: &str) -> Option<Vst3Descriptor> {
    r.infos.get(id).map(|(d, _)| d).or_else(|| r.scanned.iter().flatten().find(|d| d.id == id)).cloned()
}

/// The parameters learned for `id`: learned from the copy its instances run on.
fn info_for(r: &Registry, id: &str) -> Option<&'static PluginInfo> {
    r.infos.get(id).map(|(_, i)| *i)
}

/// `id` failed to start, and the copy that failed is the one it would be made from now.
fn failed_now(r: &Registry, id: &str) -> bool {
    r.failed.get(id).is_some_and(|p| copy_for(r, id).is_some_and(|d| d.path == *p))
}

fn registry() -> &'static Mutex<Registry> {
    static R: OnceLock<Mutex<Registry>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(Registry::default()))
}

/// Descriptors of every audio module class in one `.vst3`.
pub fn load_bundle(path: &Path) -> Result<Vec<Vst3Descriptor>, Vst3Error> {
    let b = Bundle::load(path)?;
    Ok(b.classes()
        .into_iter()
        .filter(|c| c.category == AUDIO_MODULE_CLASS)
        .map(|c| {
            let subs = paths::split_sub_categories(&c.sub_categories);
            let class_id = crate::ffi::hex(&c.cid);
            Vst3Descriptor {
                id: format!("{}{class_id}", crate::ID_PREFIX),
                category: paths::category_from_sub_categories(&subs),
                is_instrument: paths::is_instrument(&subs),
                class_id,
                name: if c.name.is_empty() { "VST3 plugin".to_string() } else { c.name },
                vendor: c.vendor,
                version: c.version,
                sdk_version: c.sdk_version,
                sub_categories: subs,
                path: path.to_path_buf(),
            }
        })
        .collect())
}

/// Scans `dirs` (uncached). Unloadable files are logged and skipped; the first plugin with a
/// given id wins.
pub fn scan_paths(dirs: &[PathBuf]) -> Vec<Vst3Descriptor> {
    let mut out: Vec<Vst3Descriptor> = Vec::new();
    for path in paths::find_bundles(dirs) {
        match load_bundle(&path) {
            Ok(ds) => {
                for d in ds {
                    if !out.iter().any(|o| o.id == d.id) {
                        out.push(d);
                    }
                }
            }
            Err(e) => log::warn!("{e}"),
        }
    }
    out.sort_by_key(|d| d.name.to_lowercase());
    out
}

/// Bumped each time the cached list changes: a scan, a rescan or an added folder.
static GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn changed() {
    GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

pub fn generation() -> u64 {
    GENERATION.load(std::sync::atomic::Ordering::Relaxed)
}

fn ensure_scanned(r: &mut Registry) -> &Vec<Vst3Descriptor> {
    if r.scanned.is_none() {
        scan_into(r, false);
    }
    r.scanned.get_or_insert_with(Vec::new)
}

fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// Scans the standard folders and the added ones into the registry. With `keep_known` a file read before whose
/// modified time hasn't changed is not read again (nor is one that failed before and hasn't changed).
fn scan_into(r: &mut Registry, keep_known: bool) {
    let mut fixed = paths::default_search_paths();
    fixed.extend(r.extra_dirs.iter().cloned());
    let mut found = paths::find_bundles(&fixed);
    // The user's folders, and each file in them, only where this thread may read (an agent's roots, links followed):
    // one it may not is neither walked nor loaded, and what an earlier scan found there is kept as it was.
    let dirs: Vec<PathBuf> = r.user_dirs.iter().filter(|d| !fixed.contains(d)).cloned().collect();
    let (loadable, closed) = user_bundles(&dirs, &may_read);
    for path in loadable {
        if !found.contains(&path) {
            found.push(path);
        }
    }
    scan_found(r, found, &closed, keep_known, load_bundle, Bundle::is_loaded);
}

/// Reads the files a scan found into the registry. What an earlier scan found in a place now out of reach (`closed`)
/// is kept as it was, unless the same file was found again here.
fn scan_found(
    r: &mut Registry,
    found: Vec<PathBuf>,
    closed: &[PathBuf],
    keep_known: bool,
    load: impl Fn(&Path) -> Result<Vec<Vst3Descriptor>, Vst3Error>,
    is_loaded: impl Fn(&Path) -> bool,
) {
    let (mut files, mut failures, mut reread) = (HashMap::new(), HashMap::new(), HashSet::new());
    let out_of_reach = |p: &Path| closed.iter().any(|d| p.starts_with(d));
    for (path, kept) in r.files.iter().filter(|(p, _)| out_of_reach(p)) {
        files.insert(path.clone(), kept.clone());
    }
    for (path, kept) in r.failures.iter().filter(|(p, _)| out_of_reach(p)) {
        failures.insert(path.clone(), kept.clone());
    }
    for path in found {
        // Found here by another way in (an allowed folder inside a refused one, a fixed folder): what was kept for it
        // as out of reach gives way to this read.
        files.remove(&path);
        failures.remove(&path);
        let stamp = stamp(&path);
        if keep_known
            && stamp.0.is_some()
            && let Some((s, ds)) = r.files.get(&path).filter(|(s, _)| *s == stamp)
        {
            files.insert(path, (s.clone(), ds.clone()));
            continue;
        }
        // Changed while its old code is loaded: its plugins stay listed as they were, and it says a restart is needed.
        if let Some(e) = restart_needed(r, &path, &stamp, is_loaded(&path)) {
            log::warn!("{e}");
            let kept = r.files.get(&path).or_else(|| r.loaded.get(&path)).cloned().unwrap_or_default();
            files.insert(path.clone(), kept);
            failures.insert(path, (stamp, e.to_string()));
            continue;
        }
        if keep_known
            && stamp.0.is_some()
            && let Some(f) = r.failures.get(&path).filter(|(s, _)| *s == stamp)
        {
            failures.insert(path, f.clone());
            continue;
        }
        reread.insert(path.clone());
        match load(&path) {
            Ok(ds) => {
                r.loaded.insert(path.clone(), (stamp.clone(), ds.clone()));
                files.insert(path, (stamp, ds));
            }
            Err(e) => {
                log::warn!("{e}");
                failures.insert(path, (stamp, e.to_string()));
            }
        }
    }
    adopt(r, files, failures, &reread);
}

/// Takes a scan's files. A plugin whose file was read again, or that now comes from another file than before, may
/// start again: an earlier failure to start is forgotten (an unchanged copy that failed stays refused).
fn adopt(
    r: &mut Registry,
    files: HashMap<PathBuf, (Stamp, Vec<Vst3Descriptor>)>,
    failures: HashMap<PathBuf, (Stamp, String)>,
    reread: &HashSet<PathBuf>,
) {
    let before: HashMap<String, PathBuf> = r.scanned.iter().flatten().map(|d| (d.id.clone(), d.path.clone())).collect();
    (r.files, r.failures) = (files, failures);
    let list = merged(&r.files);
    for d in &list {
        if reread.contains(&d.path) || before.get(&d.id) != Some(&d.path) {
            r.failed.remove(&d.id);
        }
    }
    r.scanned = Some(list);
    changed();
}

/// One list from the files' plugins: the first file (by path) with a given id wins, sorted by name.
fn merged(files: &HashMap<PathBuf, (Stamp, Vec<Vst3Descriptor>)>) -> Vec<Vst3Descriptor> {
    let mut paths: Vec<&PathBuf> = files.keys().collect();
    paths.sort();
    let mut out: Vec<Vst3Descriptor> = Vec::new();
    for d in paths.into_iter().flat_map(|p| files[p].1.iter()) {
        if !out.iter().any(|o| o.id == d.id) {
            out.push(d.clone());
        }
    }
    out.sort_by_key(|d| d.name.to_lowercase());
    out
}

/// Scans for new and changed files only, reading nothing already known and unchanged (everything on the first scan).
pub fn scan_new() -> Vec<Vst3Descriptor> {
    let mut r = registry().lock().unwrap_or_else(PoisonError::into_inner);
    let known = r.scanned.is_some();
    scan_into(&mut r, known);
    r.scanned.clone().unwrap_or_default()
}

/// Reads one file again, whatever its modified time. Returns how many plugins it holds, or why it failed.
pub fn rescan_file(path: &Path) -> Result<usize, Vst3Error> {
    let mut r = registry().lock().unwrap_or_else(PoisonError::into_inner);
    ensure_scanned(&mut r);
    let fixed = in_fixed_folder(path, paths::default_search_paths().into_iter().chain(r.extra_dirs.iter().cloned()));
    if !fixed && !may_load(path) {
        return Err(Vst3Error::Load(path.display().to_string(), "it is outside the folders this caller may read".into()));
    }
    read_one(&mut r, path, stamp(path), Bundle::is_loaded(path), load_bundle).map(|ds| ds.len())
}

/// `path` is in one of the `fixed` folders by name, without a `..` that could lead out of it (such a path is checked
/// like any of the user's).
fn in_fixed_folder(path: &Path, fixed: impl IntoIterator<Item = PathBuf>) -> bool {
    !path.components().any(|c| c == std::path::Component::ParentDir) && fixed.into_iter().any(|d| path.starts_with(d))
}

/// Reads one file into the registry, keeping every other file's plugins. A file that changed while its old code is
/// loaded isn't read (that would return the old plugins as if new): its plugins stay as they were and the result
/// says a restart is needed.
fn read_one(
    r: &mut Registry,
    path: &Path,
    stamp: Stamp,
    loaded: bool,
    load: impl FnOnce(&Path) -> Result<Vec<Vst3Descriptor>, Vst3Error>,
) -> Result<Vec<Vst3Descriptor>, Vst3Error> {
    let result = read_into(r, path, stamp, loaded, load);
    r.scanned = Some(merged(&r.files));
    changed();
    result
}

/// [`read_one`], leaving the catalog to be rebuilt once the caller has read all its files.
fn read_into(
    r: &mut Registry,
    path: &Path,
    stamp: Stamp,
    loaded: bool,
    load: impl FnOnce(&Path) -> Result<Vec<Vst3Descriptor>, Vst3Error>,
) -> Result<Vec<Vst3Descriptor>, Vst3Error> {
    if let Some(e) = restart_needed(r, path, &stamp, loaded) {
        // Listed as loaded, as a scan lists it, when its folder came back after a scan left it out.
        if !r.files.contains_key(path)
            && let Some(kept) = r.loaded.get(path).cloned()
        {
            r.files.insert(path.to_path_buf(), kept);
        }
        r.failures.insert(path.to_path_buf(), (stamp, e.to_string()));
        return Err(e);
    }
    let result = load(path);
    record_rescan(r, path, stamp, &result);
    result
}

/// Keeps what reading one file again found. Its plugins may start again: an earlier failure to start is forgotten.
fn record_rescan(r: &mut Registry, path: &Path, stamp: Stamp, result: &Result<Vec<Vst3Descriptor>, Vst3Error>) {
    let before: Vec<String> = r.files.get(path).map(|(_, ds)| ds.iter().map(|d| d.id.clone()).collect()).unwrap_or_default();
    for id in before.iter().chain(result.iter().flatten().map(|d| &d.id)) {
        r.failed.remove(id);
    }
    match result {
        Ok(ds) => {
            r.failures.remove(path);
            r.loaded.insert(path.to_path_buf(), (stamp.clone(), ds.clone()));
            r.files.insert(path.to_path_buf(), (stamp, ds.clone()));
        }
        Err(e) => {
            r.files.remove(path);
            r.failures.insert(path.to_path_buf(), (stamp, e.to_string()));
        }
    }
}

/// Sets the folders searched on top of the standard ones. Nothing is scanned or loaded here: the next scan reads them.
pub fn set_search_dirs(dirs: Vec<PathBuf>) {
    registry().lock().unwrap_or_else(PoisonError::into_inner).user_dirs = dirs;
}

/// The standard folders, then the added ones.
pub fn search_dirs() -> (Vec<PathBuf>, Vec<PathBuf>) {
    let r = registry().lock().unwrap_or_else(PoisonError::into_inner);
    (paths::default_search_paths(), added(&r))
}

/// The added folders: `add_search_dir`'s, then the user's, each once.
fn added(r: &Registry) -> Vec<PathBuf> {
    let mut dirs = r.extra_dirs.clone();
    for d in &r.user_dirs {
        if !dirs.contains(d) {
            dirs.push(d.clone());
        }
    }
    dirs
}

/// The files the scans couldn't load, with the reason, by path.
pub fn scan_failures() -> Vec<(PathBuf, String)> {
    let r = registry().lock().unwrap_or_else(PoisonError::into_inner);
    let mut out: Vec<(PathBuf, String)> = r.failures.iter().map(|(p, (_, why))| (p.clone(), why.clone())).collect();
    out.sort();
    out
}

pub fn scan() -> Vec<Vst3Descriptor> {
    let mut r = registry().lock().unwrap_or_else(PoisonError::into_inner);
    ensure_scanned(&mut r).clone()
}

pub fn cached() -> Option<Vec<Vst3Descriptor>> {
    registry().lock().unwrap_or_else(PoisonError::into_inner).scanned.clone()
}

pub fn rescan() -> Vec<Vst3Descriptor> {
    let mut r = registry().lock().unwrap_or_else(PoisonError::into_inner);
    r.scanned = None;
    r.failed.clear();
    ensure_scanned(&mut r).clone()
}

pub fn add_search_dir(dir: &Path) -> usize {
    let mut r = registry().lock().unwrap_or_else(PoisonError::into_inner);
    if !r.extra_dirs.iter().any(|d| d == dir) {
        r.extra_dirs.push(dir.to_path_buf());
    }
    // Each file goes in the per-file cache like a scan's, so reading one of them again keeps the others.
    let mut ids = HashSet::new();
    for path in paths::find_bundles(&[dir.to_path_buf()]) {
        match read_into(&mut r, &path, stamp(&path), Bundle::is_loaded(&path), load_bundle) {
            Ok(ds) => ids.extend(ds.into_iter().map(|d| d.id)),
            Err(e) => log::warn!("{e}"),
        }
    }
    // One rebuild for the folder, not one per file.
    r.scanned = Some(merged(&r.files));
    changed();
    ids.len()
}

fn leak(s: String) -> &'static str {
    Box::leak(s.into_boxed_str())
}

/// Maps a VST3 unit label to a SoundCraft display unit.
pub(crate) fn unit_from_label(units: &str) -> Unit {
    match units.trim().to_ascii_lowercase().as_str() {
        "db" => Unit::Db,
        "hz" => Unit::Hz,
        "ms" => Unit::Ms,
        "%" => Unit::Percent,
        "s" | "sec" | "secs" | "seconds" => Unit::Seconds,
        "st" | "semi" | "semitones" => Unit::Semitones,
        "ct" | "cent" | "cents" => Unit::Cents,
        _ => Unit::None,
    }
}

fn param_info(inst: &Instance, p: &RawParam) -> ParamInfo {
    let name = if p.title.is_empty() { format!("Param {}", p.id) } else { p.title.clone() };
    let base = ParamInfo {
        id: leak(p.id.to_string()),
        name: leak(name),
        min: 0.0,
        max: 1.0,
        default: 0.0,
        unit: Unit::None,
        taper: Taper::Linear,
        choices: &[],
    };
    if p.step_count == 1 {
        return ParamInfo { unit: Unit::Toggle, default: p.default_normalized.round() as f32, ..base };
    }
    if (2..=MAX_CHOICES).contains(&p.step_count) {
        let steps = f64::from(p.step_count);
        let labels: Vec<&'static str> =
            (0..=p.step_count).map(|i| leak(inst.value_text(p.id, f64::from(i) / steps).unwrap_or_else(|| i.to_string()))).collect();
        return ParamInfo {
            max: p.step_count as f32,
            default: (p.default_normalized * steps).round() as f32,
            unit: Unit::Choice,
            choices: Box::leak(labels.into_boxed_slice()),
            ..base
        };
    }
    // Continuous (or too many steps for a menu): plain range from the controller.
    let unit = unit_from_label(&p.units);
    match (inst.to_plain(p.id, 0.0), inst.to_plain(p.id, 1.0)) {
        (Some(lo), Some(hi)) if hi > lo && (lo as f32).is_finite() && (hi as f32).is_finite() && (hi as f32) > (lo as f32) => {
            let default = inst.to_plain(p.id, p.default_normalized).map_or(lo, |d| d.clamp(lo, hi));
            // A logarithmic plugin mapping (frequency knobs) shows its geometric mean at mid travel.
            let taper = match inst.to_plain(p.id, 0.5) {
                Some(mid)
                    if lo > 0.0
                        && ((mid - (lo * hi).sqrt()).abs() <= 0.01 * (lo * hi).sqrt())
                        && (mid - (lo + hi) / 2.0).abs() > 0.01 * (hi - lo) =>
                {
                    Taper::Log
                }
                _ => Taper::Linear,
            };
            ParamInfo { min: lo as f32, max: hi as f32, default: default as f32, unit, taper, ..base }
        }
        _ => ParamInfo { default: p.default_normalized as f32, unit, ..base },
    }
}

/// Builds and leaks the `PluginInfo` for one plugin type. Called at most once per id (cached).
fn build_info(d: &Vst3Descriptor, inst: &Instance) -> &'static PluginInfo {
    let params: Vec<ParamInfo> =
        inst.params().iter().filter(|p| p.flags & (PARAM_HIDDEN | PARAM_READ_ONLY | PARAM_BYPASS) == 0).map(|p| param_info(inst, p)).collect();
    let short: String = d.name.chars().take(8).collect();
    Box::leak(Box::new(PluginInfo {
        id: leak(d.id.clone()),
        name: leak(d.name.clone()),
        short_name: leak(short),
        category: d.category,
        params: Box::leak(params.into_boxed_slice()),
        is_instrument: d.is_instrument,
        audiosuite: false,
    }))
}

/// Finds the descriptor, loads its binary and creates an instance plus its (cached) info.
fn instantiate_raw(id: &str) -> Result<(Instance, &'static PluginInfo), Vst3Error> {
    let cid = parse_id(id).ok_or_else(|| Vst3Error::NotFound(id.to_string()))?;
    let desc = {
        let mut r = registry().lock().unwrap_or_else(PoisonError::into_inner);
        ensure_scanned(&mut r);
        let desc = copy_for(&r, id).ok_or_else(|| Vst3Error::NotFound(id.to_string()))?;
        if r.failed.get(id) == Some(&desc.path) {
            return Err(Vst3Error::Instantiate(id.to_string(), "failed before".into()));
        }
        desc
    };
    let made = Bundle::load(&desc.path).and_then(|b| b.instantiate(&cid));
    let mut r = registry().lock().unwrap_or_else(PoisonError::into_inner);
    match made {
        Ok(inst) => {
            let info = match r.infos.get(id).filter(|(d, _)| d.path == desc.path) {
                Some((_, i)) => *i,
                None => {
                    let i = build_info(&desc, &inst);
                    r.infos.insert(id.to_string(), (desc.clone(), i));
                    i
                }
            };
            Ok((inst, info))
        }
        Err(e) => {
            r.failed.insert(id.to_string(), desc.path.clone());
            Err(e)
        }
    }
}

pub fn instantiate(id: &str) -> Result<Box<dyn Plugin>, Vst3Error> {
    Ok(Box::new(instantiate_plugin(id)?))
}

pub fn instantiate_plugin(id: &str) -> Result<Vst3Plugin, Vst3Error> {
    let (inst, info) = instantiate_raw(id)?;
    let mut p = Vst3Plugin::new(inst, info);
    p.prepare(48_000.0, 1024, 2);
    Ok(p)
}

pub fn plugin_info(id: &str) -> Option<&'static PluginInfo> {
    parse_id(id)?;
    {
        let r = registry().lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(i) = info_for(&r, id) {
            return Some(i);
        }
        if failed_now(&r, id) {
            return None;
        }
    }
    // Instantiate once to learn the parameters (VST3 exposes them only on a live controller).
    instantiate_raw(id).ok().map(|(_, info)| info)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unit_labels_map() {
        assert_eq!(unit_from_label("dB"), Unit::Db);
        assert_eq!(unit_from_label(" Hz "), Unit::Hz);
        assert_eq!(unit_from_label("%"), Unit::Percent);
        assert_eq!(unit_from_label("ms"), Unit::Ms);
        assert_eq!(unit_from_label("sec"), Unit::Seconds);
        assert_eq!(unit_from_label("cents"), Unit::Cents);
        assert_eq!(unit_from_label("st"), Unit::Semitones);
        assert_eq!(unit_from_label("furlongs"), Unit::None);
    }

    #[test]
    fn reading_a_file_again_lets_its_plugins_start_again() {
        let path = PathBuf::from("Fixed.vst3");
        let d = Vst3Descriptor {
            id: "vst3:fixed".into(),
            class_id: "X".into(),
            sdk_version: String::new(),
            sub_categories: Vec::new(),
            name: "Fixed".into(),
            vendor: String::new(),
            version: String::new(),
            category: soundcraft_dsp::Category::Other,
            is_instrument: false,
            path: path.clone(),
        };
        let mut r = Registry::default();
        r.files.insert(path.clone(), ((None, None), vec![d.clone()]));
        r.failed.insert(d.id.clone(), path.clone());
        record_rescan(&mut r, &path, (None, None), &Ok(vec![d.clone()]));
        assert!(!r.failed.contains_key(&d.id), "a working copy read again is tried again, not refused as failed before");
    }

    fn desc(id: &str, path: &Path) -> Vst3Descriptor {
        Vst3Descriptor {
            id: id.into(),
            class_id: id.into(),
            sdk_version: String::new(),
            sub_categories: Vec::new(),
            name: id.into(),
            vendor: String::new(),
            version: String::new(),
            category: soundcraft_dsp::Category::Other,
            is_instrument: false,
            path: path.to_path_buf(),
        }
    }

    fn at(secs: u64) -> Stamp {
        (Some(std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs)), None)
    }

    /// A bundle is loaded only if the binary it resolves to may be read too, not the bundle folder alone.
    #[test]
    fn a_bundles_binary_is_checked_where_it_is_not_only_the_bundle() {
        let dir = std::env::temp_dir().join(format!("sc-vst3-bundle-binary-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let bundle = dir.join("Gain.vst3");
        let bin =
            paths::arch_dirs(paths::Os::current()).first().map(|a| bundle.join("Contents").join(a)).unwrap().join(if cfg!(target_os = "macos") {
                "Gain".into()
            } else if cfg!(windows) {
                "Gain.vst3".to_string()
            } else {
                "Gain.so".to_string()
            });
        std::fs::create_dir_all(bin.parent().unwrap()).unwrap();
        std::fs::write(&bin, b"binary").unwrap();
        assert_eq!(paths::bundle_binary(&bundle).as_deref(), Some(bin.as_path()), "the test bundle resolves to its binary");
        assert!(may_load_with(&bundle, |_| true));
        // As a link inside the bundle to a binary outside the roots resolves: the bundle passes, its binary doesn't.
        assert!(!may_load_with(&bundle, |p| p != bin), "a bundle whose binary may not be read isn't loaded");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Read earlier, a plugin under a linked folder the roots now leave out is kept (out of reach), not dropped: the
    /// walk doesn't follow the link, so the scan must still count what is under it as out of reach.
    #[test]
    fn a_plugin_under_a_link_the_walk_skips_is_out_of_reach_not_gone() {
        let base = std::env::temp_dir().join(format!("sc-vst3-skipped-link-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (inside, far) = (base.join("inside"), base.join("far"));
        std::fs::create_dir_all(&inside).unwrap();
        std::fs::create_dir_all(&far).unwrap();
        std::fs::write(far.join("Linked.vst3"), b"x").unwrap();
        let link = inside.join("link");
        #[cfg(windows)]
        let made = std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(&link).arg(&far).output().is_ok_and(|o| o.status.success());
        #[cfg(unix)]
        let made = std::os::unix::fs::symlink(&far, &link).is_ok();
        if made {
            let far_c = std::fs::canonicalize(&far).unwrap();
            let check = |p: &Path| std::fs::canonicalize(p).map_or(true, |c| !c.starts_with(&far_c));
            let (loadable, closed) = user_bundles(std::slice::from_ref(&inside), &check);
            assert!(loadable.is_empty(), "{loadable:?}");
            let cached = link.join("Linked.vst3");
            assert!(closed.iter().any(|d| cached.starts_with(d)), "the skipped link is out of reach: {closed:?}");
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    /// A folder removed and added again in the same process: its module stayed loaded, so a copy changed meanwhile
    /// still asks for a restart instead of recording the old plugins under the new time.
    #[test]
    fn a_file_whose_folder_came_back_still_asks_for_a_restart_after_a_change() {
        let path = PathBuf::from("Back.vst3");
        let mut r = Registry::default();
        assert!(read_one(&mut r, &path, at(1), false, |p| Ok(vec![desc("vst3:back", p)])).is_ok());
        // The folder removed: the next scan forgets the file.
        adopt(&mut r, HashMap::new(), HashMap::new(), &HashSet::new());
        let e = read_one(&mut r, &path, at(2), true, |_| panic!("the cached module would answer")).expect_err("not reread");
        assert!(e.to_string().contains("restart"), "{e}");
        assert!(r.scanned.iter().flatten().any(|d| d.id == "vst3:back"), "listed again as it was loaded");
    }

    /// A file replaced on disk while its old code is loaded isn't presented as read again: its plugins stay listed and
    /// the result asks for a restart.
    #[test]
    fn a_file_changed_while_loaded_asks_for_a_restart_instead_of_rereading() {
        let path = PathBuf::from("Old.vst3");
        let mut r = Registry::default();
        r.files.insert(path.clone(), (at(1), vec![desc("vst3:old", &path)]));
        r.scanned = Some(merged(&r.files));
        let e = read_one(&mut r, &path, at(2), true, |_| panic!("the cached module would answer")).expect_err("not reread");
        assert!(e.to_string().contains("restart"), "{e}");
        assert!(r.scanned.iter().flatten().any(|d| d.id == "vst3:old"), "its plugins stay listed");
        assert!(r.failures.contains_key(&path), "and the file is reported");
        // Not loaded yet (or unchanged), it is read as usual.
        assert!(read_one(&mut r, &path, at(2), false, |p| Ok(vec![desc("vst3:new", p)])).is_ok());
    }

    /// Reading one file again keeps the plugins of every other file, whichever way they were found.
    #[test]
    fn reading_one_file_keeps_the_other_files_plugins() {
        let (a, b) = (PathBuf::from("A.vst3"), PathBuf::from("B.vst3"));
        let mut r = Registry::default();
        let _ = read_one(&mut r, &a, at(1), false, |p| Ok(vec![desc("vst3:a", p)]));
        let _ = read_one(&mut r, &b, at(1), false, |p| Ok(vec![desc("vst3:b", p)]));
        let _ = read_one(&mut r, &a, at(2), false, |p| Err(Vst3Error::Load(p.display().to_string(), "broken".into())));
        let ids: Vec<&str> = r.scanned.iter().flatten().map(|d| d.id.as_str()).collect();
        assert_eq!(ids, ["vst3:b"], "B is kept after A fails");
    }

    /// A plugin that failed to start is tried again once its file is read again or another copy takes its place; an
    /// unchanged copy stays refused.
    #[test]
    fn a_scan_forgets_a_start_failure_only_when_the_plugins_copy_changes() {
        let (one, two) = (PathBuf::from("1/P.vst3"), PathBuf::from("2/P.vst3"));
        let mut r = Registry::default();
        r.files.insert(one.clone(), (at(1), vec![desc("vst3:p", &one)]));
        r.scanned = Some(merged(&r.files));
        r.failed.insert("vst3:p".into(), one.clone());
        let files = r.files.clone();
        adopt(&mut r, files, HashMap::new(), &HashSet::new());
        assert!(r.failed.contains_key("vst3:p"), "unchanged: still refused");
        adopt(&mut r, HashMap::from([(two.clone(), (at(1), vec![desc("vst3:p", &two)]))]), HashMap::new(), &HashSet::new());
        assert!(!r.failed.contains_key("vst3:p"), "another copy is tried");
        r.failed.insert("vst3:p".into(), two.clone());
        let files = r.files.clone();
        adopt(&mut r, files, HashMap::new(), &HashSet::from([two.clone()]));
        assert!(!r.failed.contains_key("vst3:p"), "a copy read again is tried");
    }

    /// Installing or repairing the binary inside a bundle folder counts as a change, though the folder's own time
    /// may stay the same.
    #[test]
    fn the_binary_inside_a_bundle_folder_counts_toward_its_change_time() {
        let d = std::env::temp_dir().join(format!("sc-vst3-stamp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let bundle = d.join("B.vst3");
        let inner = bundle.join("Contents").join(paths::arch_dirs(paths::Os::current())[0]);
        std::fs::create_dir_all(&inner).unwrap();
        let before = stamp(&bundle);
        let name = match paths::Os::current() {
            paths::Os::MacOs => "B",
            paths::Os::Windows => "B.vst3",
            paths::Os::Unix => "B.so",
        };
        std::fs::write(inner.join(name), b"x").unwrap();
        assert_ne!(stamp(&bundle), before, "the installed binary changes the bundle's stamp");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A plugin keeps the copy its first instance came from for the rest of the run: its parameters and new instances
    /// stay on that copy when another copy takes the id, or its folder is removed (the instances made still run on
    /// it). A plugin never made follows the catalog, and a failed start of a copy not in use isn't held against it.
    #[test]
    fn a_plugin_keeps_the_copy_it_runs_on_when_another_copy_takes_its_id() {
        let (old, new) = (PathBuf::from("z/Old.vst3"), PathBuf::from("a/New.vst3"));
        let info: &'static PluginInfo = Box::leak(Box::new(PluginInfo {
            id: "vst3:p",
            name: "P",
            short_name: "P",
            category: soundcraft_dsp::Category::Other,
            params: &[],
            is_instrument: false,
            audiosuite: false,
        }));
        let both = |p: &Path| Ok(vec![desc("vst3:p", p), desc("vst3:q", p)]);
        let mut r = Registry::default();
        let _ = read_one(&mut r, &old, at(1), false, both);
        r.infos.insert("vst3:p".into(), (desc("vst3:p", &old), info));
        let _ = read_one(&mut r, &new, at(1), false, both);
        let winner = |r: &Registry, id: &str| r.scanned.iter().flatten().find(|d| d.id == id).map(|d| d.path.clone());
        assert_eq!(winner(&r, "vst3:p"), Some(new.clone()), "the earlier path wins the id in the catalog");
        assert_eq!(copy_for(&r, "vst3:p").map(|d| d.path), Some(old.clone()), "new instances come from the copy in use");
        assert!(info_for(&r, "vst3:p").is_some_and(|i| std::ptr::eq(i, info)), "and its parameters are that copy's");
        assert_eq!(copy_for(&r, "vst3:q").map(|d| d.path), Some(new.clone()), "a plugin never made follows the catalog");
        r.failed.insert("vst3:p".into(), new.clone());
        assert!(!failed_now(&r, "vst3:p"), "a failed start of the copy not in use isn't held against it");
        r.scanned = Some(Vec::new());
        r.files.clear();
        assert!(info_for(&r, "vst3:p").is_some() && copy_for(&r, "vst3:p").is_some(), "kept with its folder gone");
    }

    /// A file is taken as one in a fixed folder only when its path stays inside it: `..` out of one is checked.
    #[test]
    fn a_path_that_leaves_a_fixed_folder_by_dotdot_isnt_in_it() {
        let fixed = || [PathBuf::from("std")];
        assert!(in_fixed_folder(Path::new("std/P.vst3"), fixed()));
        assert!(!in_fixed_folder(Path::new("std/../outside/P.vst3"), fixed()), "`..` leads out of the fixed folder");
    }

    /// A file under a refused folder that is also found by another way in (a fixed or allowed folder inside it) is
    /// settled by this read: a load clears the failure kept for it, and a failed load drops the plugins kept for it.
    #[test]
    fn a_file_kept_out_of_reach_is_settled_when_found_another_way() {
        let path = PathBuf::from("user/fixed/P.vst3");
        let closed = [PathBuf::from("user")];
        let mut r = Registry::default();
        r.failures.insert(path.clone(), (at(1), "broken before".into()));
        scan_found(&mut r, vec![path.clone()], &closed, true, |p| Ok(vec![desc("vst3:p", p)]), |_| false);
        assert!(!r.failures.contains_key(&path), "loaded now, the old failure goes: {:?}", r.failures);
        assert!(r.scanned.iter().flatten().any(|d| d.id == "vst3:p"));
        scan_found(&mut r, vec![path.clone()], &closed, true, |p| Err(Vst3Error::Load(p.display().to_string(), "broken".into())), |_| false);
        assert!(r.failures.contains_key(&path), "the new failure is reported");
        assert!(!r.files.contains_key(&path), "failed now, the plugins kept from before go");
        assert!(!r.scanned.iter().flatten().any(|d| d.id == "vst3:p"));
    }
}
