//! The process-wide VST3 registry: scan cache, leaked `PluginInfo`s, instantiation.

use crate::ffi::{Bundle, Instance, PARAM_AUTOMATABLE, PARAM_BYPASS, PARAM_HIDDEN, PARAM_READ_ONLY, RawParam, on_main_thread};
use crate::plugin::Vst3Plugin;
use crate::scan as paths;
use crate::{AUDIO_MODULE_CLASS, Vst3Descriptor, Vst3Error, parse_id};
use soundcraft_dsp::plugin_activity::{self, Action, note};
use soundcraft_dsp::{ParamInfo, Plugin, PluginInfo, Taper, Unit};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::sync::{Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant, SystemTime};

/// Most labels read for a stepped parameter (more steps are shown as a plain range).
const MAX_CHOICES: i32 = 128;

/// A file that takes longer than this to load is named in the log (some plugins wait on a licence
/// check or a network drive at load, and a scan of hundreds of files is slow without saying why).
pub(crate) const SLOW_LOAD: Duration = Duration::from_secs(5);

#[derive(Default)]
struct Registry {
    scanned: Option<Vec<Vst3Descriptor>>,
    /// Counts the times the published list was replaced, so a window can tell a scan ran, whatever it found.
    published: u64,
    /// Folders added with `add_search_dir`.
    extra_dirs: Vec<PathBuf>,
    /// The folders the user added (`set_search_dirs`), kept apart so setting them never drops the others.
    user_dirs: Vec<PathBuf>,
    /// Set by a test harness through [`set_system_folders`]: scans read only `VST3_PATH` and the
    /// added folders.
    no_system_folders: bool,
    /// One leaked `PluginInfo` per plugin type that was actually instantiated (bounded by the
    /// number of distinct installed plugins).
    /// Each is kept with the file it was learned from: it describes that copy only.
    infos: HashMap<String, (Vst3Descriptor, &'static PluginInfo)>,
    /// Ids in `infos` whose plugin makes stereo from mono.
    mono_to_stereo: HashSet<String>,
    /// Ids in `infos` built off the main thread with choice parameters: the controller's text is
    /// main-thread only, so their labels are step numbers. The next lookup on the main thread
    /// builds the info again and replaces it.
    provisional: HashSet<String>,
    /// Ids that failed to instantiate (not retried every UI frame), with the file that failed: another copy is tried.
    failed: HashMap<String, PathBuf>,
    /// Why each of them failed.
    reasons: HashMap<String, String>,
    /// Each file the last scan read, with its modified time and the plugins in it, so a scan for new plugins reads
    /// only files that are new or changed.
    files: HashMap<PathBuf, (Stamp, Vec<Vst3Descriptor>)>,
    /// Files the scans couldn't load: modified time and reason.
    failures: HashMap<PathBuf, (Stamp, String)>,
    /// Each file whose code this process loaded, as it was when loaded, and its plugins. Kept when a folder is
    /// removed: the module stays loaded, so a copy changed meanwhile still needs a restart when the folder returns.
    loaded: HashMap<PathBuf, (Stamp, Vec<Vst3Descriptor>)>,
    /// A scan is reading files (with the lock released); see [`read_files`].
    scanning: bool,
    /// How many background scans were started and are not over yet: one can wait for another.
    background: usize,
    /// The next scan ignores the helper processes' cache (a rescan).
    force_next: bool,
}

impl Registry {
    /// Replaces the published list (`None`: a scan that will publish a new one is about to read).
    fn publish(&mut self, list: Option<Vec<Vst3Descriptor>>) {
        self.scanned = list;
        self.published = self.published.wrapping_add(1);
    }

    /// `id`, made from the file `path`, failed to start.
    fn fail(&mut self, id: &str, path: &Path, why: &Vst3Error) {
        self.failed.insert(id.to_string(), path.to_path_buf());
        self.reasons.insert(id.to_string(), why.to_string());
    }

    /// Publishes the list the files' plugins make.
    fn publish_merged(&mut self) {
        let list = merged(&self.files);
        self.publish(Some(list));
    }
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
    // Compared with the file as it was when its code was loaded: the last scan may have read a later copy.
    let (was, _) = r.loaded.get(path).or_else(|| r.files.get(path))?;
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

/// The name of `id` while it is kept switched off after a crash ([`plugin_activity::hold`]).
fn held_now(r: &Registry, id: &str) -> Option<String> {
    if !plugin_activity::any_held(crate::FORMAT) {
        return None;
    }
    copy_for(r, id).map(|d| d.name).filter(|name| plugin_activity::is_held(crate::FORMAT, name))
}

pub fn held_name(id: &str) -> Option<String> {
    parse_id(id)?;
    let mut r = lock();
    // The name comes from the list. When nothing has asked for it yet, it is only worth reading for a switched-off plugin.
    if copy_for(&r, id).is_none() && plugin_activity::any_held(crate::FORMAT) {
        r = ensure_scanned(r);
    }
    held_now(&r, id)
}

/// Why `id` can't be used now, if it was tried and failed.
pub fn failure_reason(id: &str) -> Option<String> {
    let r = lock();
    failed_now(&r, id).then(|| r.reasons.get(id).cloned()).flatten()
}

fn registry() -> &'static Mutex<Registry> {
    static R: OnceLock<Mutex<Registry>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(Registry::default()))
}

fn lock() -> MutexGuard<'static, Registry> {
    registry().lock().unwrap_or_else(PoisonError::into_inner)
}

/// Signalled when a scan stores its result, for callers waiting on one that is running.
fn scan_finished() -> &'static Condvar {
    static C: Condvar = Condvar::new();
    &C
}

/// Waits until no scan is reading files, so a caller never works on the registry under one.
fn wait_idle(mut r: MutexGuard<'static, Registry>) -> MutexGuard<'static, Registry> {
    while r.scanning {
        r = scan_finished().wait(r).unwrap_or_else(PoisonError::into_inner);
    }
    r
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
    for d in read_files_now(&paths::find_bundles(dirs), crate::isolated::CacheUse::None).into_iter().flatten().flatten() {
        if !out.iter().any(|o| o.id == d.id) {
            out.push(d);
        }
    }
    out.sort_by_key(|d| d.name.to_lowercase());
    out
}

/// Reads `bundles`, in helper processes when the app enabled them ([`crate::isolated`]), else here: what each
/// holds, or why it wasn't read.
fn read_files_now(bundles: &[PathBuf], cache_use: crate::isolated::CacheUse) -> Vec<Result<Vec<Vst3Descriptor>, Vst3Error>> {
    if !crate::isolated::enabled() {
        return read_in_process(bundles);
    }
    crate::isolated::scan_each(bundles, cache_use).into_iter().zip(bundles).map(|(r, path)| r.map_err(|why| helper_error(path, why))).collect()
}

/// A helper's answer for `path` as a load error, without naming the file twice.
fn helper_error(path: &Path, why: String) -> Vst3Error {
    let shown = path.display().to_string();
    let reason = why
        .strip_prefix(&format!("cannot load VST3 plugin {shown}: "))
        .or_else(|| why.strip_prefix(&format!("VST3 plugin {shown} ")))
        .map_or_else(|| why.clone(), str::to_string);
    Vst3Error::Load(shown, reason)
}

/// Loads every file into this process.
///
/// Each file is logged *before* it is loaded. Loading runs the plugin's own code in this process,
/// and a plugin that crashes there (an access violation, or a C++ exception unwinding into Rust,
/// which aborts) takes the app down before any error can be logged. The log file is written
/// unbuffered, so the last `scanning` line then names the plugin that did it.
fn read_in_process(bundles: &[PathBuf]) -> Vec<Result<Vec<Vst3Descriptor>, Vst3Error>> {
    // A test may have just stored a progress value in these same counters.
    #[cfg(test)]
    let _hold = crate::isolated::hold_progress();
    let started = Instant::now();
    crate::isolated::start_progress(bundles.len());
    let mut failed = 0usize;
    let out: Vec<Result<Vec<Vst3Descriptor>, Vst3Error>> = bundles
        .iter()
        .map(|path| {
            log::info!("scanning VST3 plugin {}", path.display());
            let one = Instant::now();
            let read = load_bundle(path);
            if let Err(e) = &read {
                failed = failed.saturating_add(1);
                log::warn!("{e}");
            }
            let took = one.elapsed();
            if took >= SLOW_LOAD {
                log::warn!("VST3 plugin {} took {:.1} s to scan", path.display(), took.as_secs_f64());
            }
            crate::isolated::step_progress();
            read
        })
        .collect();
    let found: usize = out.iter().flatten().map(Vec::len).sum();
    log::info!("VST3 scan: {found} plugins from {} files ({failed} failed) in {:.1} s", bundles.len(), started.elapsed().as_secs_f64());
    out
}

/// Reads `bundles` with the registry unlocked (the UI can keep asking how far a scan got, and a helper may take
/// minutes on a plugin's licence dialog). While it reads, every other scan, rescan, file reread, `add_search_dir` and
/// `forget_unsearched` waits ([`wait_idle`]), so what the caller decided under the lock still holds when it takes the
/// results (`set_search_dirs` only records the folders, for the next scan). Also says which of the files have their
/// code loaded in this process after the reads, asked with the registry unlocked too: the loaded-module lock is held
/// for as long as a plugin's own start-up code runs, and nothing waits for it with the registry held.
fn read_files(
    r: MutexGuard<'static, Registry>,
    bundles: &[PathBuf],
    cache_use: crate::isolated::CacheUse,
    forced: bool,
) -> (MutexGuard<'static, Registry>, Vec<Result<Vec<Vst3Descriptor>, Vst3Error>>, HashSet<PathBuf>) {
    let (r, (results, loaded)) = unlocked(r, forced, || {
        let results = read_files_now(bundles, cache_use);
        (results, bundles.iter().filter(|p| Bundle::is_loaded(p)).cloned().collect())
    });
    (r, results, loaded)
}

/// Runs `work` with the registry unlocked and marked as scanning, so every other scan, rescan or folder change waits
/// for it ([`wait_idle`]) while the registry's other callers go on. `forced`: the scan was a forced one.
fn unlocked<T>(mut r: MutexGuard<'static, Registry>, forced: bool, work: impl FnOnce() -> T) -> (MutexGuard<'static, Registry>, T) {
    r.scanning = true;
    // Clears the scan state and wakes waiters if the work unwinds, so the next call scans again instead of waiting
    // for a scan that is gone.
    let mut owner = ScanOwner { finished: false, forced };
    drop(r);
    let out = work();
    let mut r = lock();
    r.scanning = false;
    owner.finished = true;
    scan_finished().notify_all();
    (r, out)
}

/// Releases a scan's ownership if it unwinds (a panicking logger, say) before it stored its result.
struct ScanOwner {
    finished: bool,
    /// The scan was a forced one, whose retry must stay forced.
    forced: bool,
}

impl Drop for ScanOwner {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        let mut r = lock();
        r.scanning = false;
        r.force_next |= self.forced;
        scan_finished().notify_all();
    }
}

/// The scanned list, scanning first if needed. A list that is published is returned at once, whatever a scan that is
/// reading meanwhile (it publishes its own when it ends); with none, a caller that finds a scan already running waits
/// for it rather than starting a second one.
fn ensure_scanned(r: MutexGuard<'static, Registry>) -> MutexGuard<'static, Registry> {
    let mut r = r;
    // Until there is a list, not until no scan reads: Rescan all goes on with its second scan at once.
    while r.scanning && r.scanned.is_none() {
        r = scan_finished().wait(r).unwrap_or_else(PoisonError::into_inner);
    }
    if r.scanned.is_some() {
        return r;
    }
    let force = std::mem::take(&mut r.force_next);
    scan_into(r, false, force).0
}

/// [`ensure_scanned`], then waits until no scan is reading, for a caller that reads files itself.
fn ensure_scanned_idle(r: MutexGuard<'static, Registry>) -> MutexGuard<'static, Registry> {
    let mut r = ensure_scanned(r);
    while r.scanning {
        r = ensure_scanned(wait_idle(r));
    }
    r
}

fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// Scans the standard folders and the added ones into the registry. With `keep_known` a file read before whose
/// modified time hasn't changed is not read again (nor is one that failed before and hasn't changed). With `force`
/// the helpers' cache on disk isn't used for the files read (a rescan).
/// Also says what it read.
fn scan_into(r: MutexGuard<'static, Registry>, keep_known: bool, force: bool) -> (MutexGuard<'static, Registry>, crate::ScanRead) {
    scan_into_with(r, keep_known, force, walk)
}

/// [`scan_into`], walking the folders with `walk_with` ([`walk`], or a test's).
fn scan_into_with(
    r: MutexGuard<'static, Registry>,
    keep_known: bool,
    force: bool,
    walk_with: impl FnOnce(&[PathBuf], &[PathBuf]) -> Walk,
) -> (MutexGuard<'static, Registry>, crate::ScanRead) {
    let (r, plan, whole) = plan_walked(r, keep_known, force, walk_with);
    let cache_use = match (whole, force) {
        (true, false) => crate::isolated::CacheUse::ReadWrite,
        (true, true) => crate::isolated::CacheUse::WriteOnly,
        (false, false) => crate::isolated::CacheUse::Update,
        (false, true) => crate::isolated::CacheUse::Refresh,
    };
    let todo: Vec<PathBuf> = plan.todo.iter().map(|(p, _)| p.clone()).collect();
    let (mut r, results, loaded) = read_files(r, &todo, cache_use, force);
    // The files the scan took in, read now or answered by the helpers' cache: not those kept as they were.
    let read = crate::ScanRead {
        files: todo.len(),
        plugins: results.iter().filter_map(|r| r.as_ref().ok()).map(Vec::len).sum(),
        failures: results.iter().filter(|r| r.is_err()).count(),
    };
    apply_scan(&mut r, plan, results, !crate::isolated::enabled(), |p| loaded.contains(p));
    (r, read)
}

/// What a walk of the plugin folders found: each file with its stamp, the places out of reach (see
/// [`user_bundles`]), and the files whose code is loaded.
#[derive(Default)]
struct Walk {
    found: Vec<(PathBuf, Stamp)>,
    closed: Vec<PathBuf>,
    loaded: HashSet<PathBuf>,
}

/// Walks the standard and added folders (`fixed`) and the user's (`dirs`), and stats every file found. The user's
/// folders, and each file in them, only where this thread may read (an agent's roots, links followed): one it may not
/// is neither walked nor loaded, and what an earlier scan found there is kept as it was.
fn walk(fixed: &[PathBuf], dirs: &[PathBuf]) -> Walk {
    let mut found = paths::find_bundles(fixed);
    let mut seen: HashSet<PathBuf> = found.iter().cloned().collect();
    let (loadable, closed) = user_bundles(dirs, &may_read);
    found.extend(loadable.into_iter().filter(|p| seen.insert(p.clone())));
    // Each file's loaded state is read after its stamp, as the plan used to: code loaded before
    // the stamp was taken then still counts against a file changed since.
    let mut loaded = HashSet::new();
    let found = found
        .into_iter()
        .map(|p| {
            let s = stamp(&p);
            if Bundle::is_loaded(&p) {
                loaded.insert(p.clone());
            }
            (p, s)
        })
        .collect();
    Walk { found, closed, loaded }
}

/// Plans a scan from a walk of the folders (`walk_with`: [`walk`], or a test's) done with the registry unlocked, as
/// the reads are, so a large or slow folder never holds up the registry's other callers (the plugin menu asks every
/// frame). Also says whether the plan reads every file, which alone may replace the helpers' cache on disk.
fn plan_walked(
    r: MutexGuard<'static, Registry>,
    keep_known: bool,
    force: bool,
    walk_with: impl FnOnce(&[PathBuf], &[PathBuf]) -> Walk,
) -> (MutexGuard<'static, Registry>, ScanPlan, bool) {
    let r = wait_idle(r);
    let fixed = scan_roots(&r);
    let dirs: Vec<PathBuf> = r.user_dirs.iter().filter(|d| !fixed.contains(d)).cloned().collect();
    let (r, w) = unlocked(r, force, || walk_with(&fixed, &dirs));
    let all = w.found.len();
    let plan = plan_scan(&r, w.found, &w.closed, keep_known, |p| w.loaded.contains(p));
    // The helpers' cache on disk is replaced only by a scan that reads every file; one that reads some of them keeps
    // the other files' entries.
    let whole = w.closed.is_empty() && plan.todo.len() == all;
    (r, plan, whole)
}

/// What a scan does with each file, decided before any is read: what it keeps as it was, and what it reads.
struct ScanPlan {
    files: HashMap<PathBuf, (Stamp, Vec<Vst3Descriptor>)>,
    failures: HashMap<PathBuf, (Stamp, String)>,
    todo: Vec<(PathBuf, Stamp)>,
}

/// Plans a scan of the files `found`. What an earlier scan found in a place now out of reach (`closed`) is kept as
/// it was, unless the same file was found again here.
fn plan_scan(r: &Registry, found: Vec<(PathBuf, Stamp)>, closed: &[PathBuf], keep_known: bool, is_loaded: impl Fn(&Path) -> bool) -> ScanPlan {
    let (mut files, mut failures, mut todo) = (HashMap::new(), HashMap::new(), Vec::new());
    let out_of_reach = |p: &Path| closed.iter().any(|d| p.starts_with(d));
    for (path, kept) in r.files.iter().filter(|(p, _)| out_of_reach(p)) {
        files.insert(path.clone(), kept.clone());
    }
    for (path, kept) in r.failures.iter().filter(|(p, _)| out_of_reach(p)) {
        failures.insert(path.clone(), kept.clone());
    }
    for (path, stamp) in found {
        // Found here by another way in (an allowed folder inside a refused one, a fixed folder): what was kept for it
        // as out of reach gives way to this read.
        files.remove(&path);
        failures.remove(&path);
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
            && let Some(f) = r.failures.get(&path).filter(|(s, why)| *s == stamp && !crate::isolated::failed_to_start(why))
        {
            failures.insert(path, f.clone());
            continue;
        }
        todo.push((path, stamp));
    }
    ScanPlan { files, failures, todo }
}

/// Takes what a scan read (`results`, in the order of the plan's files to read). `in_process`: the files were loaded
/// into this process, whose code then stays loaded (helper processes load nothing here).
fn apply_scan(
    r: &mut Registry,
    plan: ScanPlan,
    results: Vec<Result<Vec<Vst3Descriptor>, Vst3Error>>,
    in_process: bool,
    is_loaded: impl Fn(&Path) -> bool,
) {
    let ScanPlan { mut files, mut failures, todo } = plan;
    let mut reread = HashSet::new();
    let mut results = results.into_iter();
    for (path, stamp) in todo {
        let read = results.next().unwrap_or_else(|| Err(Vst3Error::Load(path.display().to_string(), "it was not read".into())));
        reread.insert(path.clone());
        match read {
            Ok(ds) => {
                // What an insertion loaded while the files were read has its own record (the file as it was when
                // its code was loaded): the stamp taken for this scan may be an earlier copy.
                if in_process || (is_loaded(&path) && !r.loaded.contains_key(&path)) {
                    r.loaded.insert(path.clone(), (stamp.clone(), ds.clone()));
                }
                files.insert(path, (stamp, ds));
            }
            Err(e) => {
                failures.insert(path, (stamp, e.to_string()));
            }
        }
    }
    adopt(r, files, failures, &reread);
}

/// Plans, reads with `load` and takes the results: a scan of `found`, for tests.
#[cfg(test)]
fn scan_found(
    r: &mut Registry,
    found: Vec<PathBuf>,
    closed: &[PathBuf],
    keep_known: bool,
    load: impl Fn(&Path) -> Result<Vec<Vst3Descriptor>, Vst3Error>,
    is_loaded: impl Fn(&Path) -> bool,
) {
    let found = found
        .into_iter()
        .map(|p| {
            let s = stamp(&p);
            (p, s)
        })
        .collect();
    let plan = plan_scan(r, found, closed, keep_known, &is_loaded);
    let results = plan.todo.iter().map(|(p, _)| load(p)).collect();
    apply_scan(r, plan, results, true, &is_loaded);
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
    r.publish(Some(list));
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
    let mut r = wait_idle(lock());
    let known = r.scanned.is_some();
    let force = !known && std::mem::take(&mut r.force_next);
    scan_into(r, known, force).0.scanned.clone().unwrap_or_default()
}

/// [`scan_new`], or with `all` [`rescan`], saying what it read rather than listing the whole catalog.
pub fn scan_reporting(all: bool) -> crate::ScanRead {
    let mut r = wait_idle(lock());
    if all {
        r.publish(None);
        r.failed.clear();
        crate::isolated::forget_tries(None);
        r.force_next = true;
    }
    let known = r.scanned.is_some();
    let force = !known && std::mem::take(&mut r.force_next);
    scan_into(r, known, force).1
}

/// Reads one file again, whatever its modified time, unless it changed while its code is loaded (then it isn't read,
/// and the error says a restart is needed). Returns how many plugins it holds, or why it failed.
pub fn rescan_file(path: &Path) -> Result<usize, Vst3Error> {
    let r = ensure_scanned_idle(lock());
    let fixed = in_fixed_folder(path, scan_roots(&r));
    if !fixed && !may_load(path) {
        return Err(Vst3Error::Load(path.display().to_string(), "it is outside the folders this caller may read".into()));
    }
    // The file's state is taken with the registry unlocked: asking whether its code is loaded can wait for a plugin's
    // start-up code.
    let (mut r, (stamp, loaded)) = unlocked(r, false, || (stamp(path), Bundle::is_loaded(path)));
    if let Some(e) = held_for_restart(&mut r, path, &stamp, loaded) {
        r.publish_merged();
        return Err(e);
    }
    let (mut r, results, loaded) = read_files(r, &[path.to_path_buf()], crate::isolated::CacheUse::Refresh, false);
    let result = results.into_iter().next().unwrap_or_else(|| Err(Vst3Error::Load(path.display().to_string(), "it was not read".into())));
    let in_process = !crate::isolated::enabled() || loaded.contains(path);
    record_rescan(&mut r, path, stamp, &result, in_process);
    crate::isolated::forget_tries(Some(path));
    r.publish_merged();
    result.map(|ds| ds.len())
}

/// `path` is in one of the `fixed` folders by name, without a `..` that could lead out of it (such a path is checked
/// like any of the user's).
fn in_fixed_folder(path: &Path, fixed: impl IntoIterator<Item = PathBuf>) -> bool {
    !path.components().any(|c| c == std::path::Component::ParentDir) && fixed.into_iter().any(|d| path.starts_with(d))
}

/// A file that changed while its old code is loaded isn't read (that would return the old plugins as if new): its
/// plugins stay as they were and the error says a restart is needed.
fn held_for_restart(r: &mut Registry, path: &Path, stamp: &Stamp, loaded: bool) -> Option<Vst3Error> {
    let e = restart_needed(r, path, stamp, loaded)?;
    // Listed as loaded, as a scan lists it, when its folder came back after a scan left it out.
    if !r.files.contains_key(path)
        && let Some(kept) = r.loaded.get(path).cloned()
    {
        r.files.insert(path.to_path_buf(), kept);
    }
    r.failures.insert(path.to_path_buf(), (stamp.clone(), e.to_string()));
    Some(e)
}

/// Reads one file into the registry with `load`, keeping every other file's plugins, for tests.
#[cfg(test)]
fn read_one(
    r: &mut Registry,
    path: &Path,
    stamp: Stamp,
    loaded: bool,
    load: impl FnOnce(&Path) -> Result<Vec<Vst3Descriptor>, Vst3Error>,
) -> Result<Vec<Vst3Descriptor>, Vst3Error> {
    let result = match held_for_restart(r, path, &stamp, loaded) {
        Some(e) => Err(e),
        None => {
            let result = load(path);
            record_rescan(r, path, stamp, &result, true);
            result
        }
    };
    r.publish_merged();
    result
}

/// Keeps what reading one file again found. Its plugins may start again: an earlier failure to start is forgotten.
/// `in_process`: the file was loaded into this process (not only into a helper).
fn record_rescan(r: &mut Registry, path: &Path, stamp: Stamp, result: &Result<Vec<Vst3Descriptor>, Vst3Error>, in_process: bool) {
    let before: Vec<String> = r.files.get(path).map(|(_, ds)| ds.iter().map(|d| d.id.clone()).collect()).unwrap_or_default();
    for id in before.iter().chain(result.iter().flatten().map(|d| &d.id)) {
        r.failed.remove(id);
    }
    match result {
        Ok(ds) => {
            r.failures.remove(path);
            if in_process {
                r.loaded.insert(path.to_path_buf(), (stamp.clone(), ds.clone()));
            }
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
    lock().user_dirs = dirs;
}

/// Drops what the scans found in folders no longer searched (a folder the user removed), reading and loading nothing.
/// Waits for a scan that is reading, which would otherwise publish the removed folder's plugins again.
pub fn forget_unsearched() {
    let mut r = wait_idle(lock());
    let mut searched = standard_dirs(&r);
    searched.extend(added(&r));
    forget_outside(&mut r, &searched);
}

/// Keeps only the files (and failures) in one of the `searched` folders, and lists what is left.
fn forget_outside(r: &mut Registry, searched: &[PathBuf]) {
    let kept = |p: &Path| searched.iter().any(|d| p.starts_with(d));
    let before = (r.files.len(), r.failures.len());
    r.files.retain(|p, _| kept(p));
    r.failures.retain(|p, _| kept(p));
    if r.scanned.is_some() && (r.files.len(), r.failures.len()) != before {
        r.publish_merged();
    }
}

/// The standard folders, then the added ones.
pub fn search_dirs() -> (Vec<PathBuf>, Vec<PathBuf>) {
    let r = lock();
    (standard_dirs(&r), added(&r))
}

/// The standard folders (unless a test harness turned them off), then `VST3_PATH`.
fn standard_dirs(r: &Registry) -> Vec<PathBuf> {
    if r.no_system_folders { paths::env_search_paths() } else { paths::default_search_paths() }
}

/// The folders a scan reads as its own: the standard ones (unless turned off), `VST3_PATH`, then the added ones.
fn scan_roots(r: &Registry) -> Vec<PathBuf> {
    let mut dirs = standard_dirs(r);
    dirs.extend(r.extra_dirs.iter().cloned());
    dirs
}

/// Waits while a scan runs, or while a background scan is queued and has not stored its list, so a
/// change to the folders or the cache isn't overwritten by the list that scan publishes afterwards.
fn wait_for_scan(mut r: MutexGuard<'static, Registry>) -> MutexGuard<'static, Registry> {
    while r.scanning || (r.background > 0 && r.scanned.is_none()) {
        r = scan_finished().wait(r).unwrap_or_else(PoisonError::into_inner);
    }
    r
}

/// Whether scans read the machine's standard plugin folders (on until turned off). Test harnesses
/// turn them off so a test never loads the installed plugins; the app never does. Changing it
/// forgets the cached scan.
pub fn set_system_folders(on: bool) {
    // A scan running or queued would publish a list from the old folders after this dropped it.
    let mut r = wait_for_scan(lock());
    if r.no_system_folders == on {
        r.no_system_folders = !on;
        r.publish(None);
    }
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
    let r = lock();
    let mut out: Vec<(PathBuf, String)> = r.failures.iter().map(|(p, (_, why))| (p.clone(), why.clone())).collect();
    out.sort();
    out
}

pub fn scan() -> Vec<Vst3Descriptor> {
    ensure_scanned(lock()).scanned.clone().unwrap_or_default()
}

pub fn cached() -> Option<Vec<Vst3Descriptor>> {
    lock().scanned.clone()
}

pub fn published_version() -> u64 {
    lock().published
}

pub fn rescan() -> Vec<Vst3Descriptor> {
    let mut r = wait_idle(lock());
    r.publish(None);
    r.failed.clear();
    crate::isolated::forget_tries(None);
    r.force_next = true;
    ensure_scanned(r).scanned.clone().unwrap_or_default()
}

/// The list if the scan is done; otherwise starts it on a background thread (once) and says how
/// far it got. Only with helper processes: an in-process scan stays where it was asked from,
/// because a module must be entered on the thread that will run its exit.
pub fn scan_in_background() -> crate::ScanState {
    let mut r = lock();
    if let Some(list) = &r.scanned {
        return crate::ScanState::Ready(list.clone());
    }
    if !crate::isolated::enabled() {
        return crate::ScanState::Ready(ensure_scanned(r).scanned.clone().unwrap_or_default());
    }
    if !r.scanning && r.background == 0 {
        r.background = 1;
        crate::isolated::start_progress(0);
        let spawned = std::thread::Builder::new().name("vst3-scan".into()).spawn(|| {
            let _done = BackgroundDone;
            drop(ensure_scanned(lock()));
        });
        if spawned.is_err() {
            r.background = 0;
            return crate::ScanState::Ready(ensure_scanned(r).scanned.clone().unwrap_or_default());
        }
    }
    let (done, total) = crate::isolated::progress();
    crate::ScanState::Scanning { done, total }
}

/// A scan on the background thread, for a caller that already has a list: [`scan_new`], or with `all` a scan that reads
/// every file again. The list there was stays published until the new one takes its place, so nothing that asks for a
/// plugin meanwhile waits. The receiver gets what the scan read once its list is published, or hangs up if the scan
/// ended without one. A scan that is running already goes first. `None`, with nothing started, without helper processes (see
/// [`scan_in_background`]) or when no thread could be started.
pub fn scan_reporting_in_background(all: bool) -> Option<Receiver<crate::ScanRead>> {
    in_background(move || if all { reread_all(crate::isolated::has_cache(), walk) } else { scan_reporting(false) })
}

/// [`rescan_file`] on the background thread, answered and refused as [`scan_reporting_in_background`] is.
pub fn rescan_file_in_background(path: PathBuf) -> Option<Receiver<Result<usize, Vst3Error>>> {
    in_background(move || rescan_file(&path))
}

/// Reads every file again with the list there is still published: [`rescan`] takes it away first, and whoever then asks
/// for a plugin waits for the whole scan. When nothing asked for a plugin in this run yet and the last run's results are
/// `on_disk`, those are taken in first, so there is a list to keep.
fn reread_all(on_disk: bool, walk_with: impl FnOnce(&[PathBuf], &[PathBuf]) -> Walk) -> crate::ScanRead {
    crate::isolated::forget_tries(None);
    let mut r = wait_idle(lock());
    if on_disk && r.scanned.is_none() {
        r = ensure_scanned_idle(r);
    }
    // A plugin that failed to start stays refused while its copy is the one listed: the scan forgets it when it
    // reads the file again ([`adopt`]), not before, so an insertion meanwhile isn't let into trying the old copy.
    scan_into_with(r, false, true, walk_with).1
}

/// Runs `read`, which scans, on the background thread, counted as a running scan from now on.
fn in_background<T: Send + 'static>(read: impl FnOnce() -> T + Send + 'static) -> Option<Receiver<T>> {
    if !crate::isolated::enabled() {
        return None;
    }
    {
        let mut r = lock();
        // A scan still running keeps its own count until this one takes over.
        if !r.scanning && r.background == 0 {
            crate::isolated::start_progress(0);
        }
        r.background += 1;
    }
    // Dropped with the closure when no thread starts, so the scan stops counting then too.
    let done = BackgroundDone;
    let (tell, told) = std::sync::mpsc::channel();
    let spawned = std::thread::Builder::new().name("vst3-scan".into()).spawn(move || {
        let read = {
            let _done = done;
            read()
        };
        // Sent once the scan no longer counts as running. A caller that is gone needs no answer.
        let _ = tell.send(read);
    });
    if let Err(e) = spawned {
        log::warn!("no thread for the plugin scan: {e}");
        return None;
    }
    Some(told)
}

/// A scan is running or queued on the background thread. Cheap: copies no list.
pub fn scan_running() -> bool {
    let r = lock();
    r.scanning || r.background > 0
}

/// How far a scan that is already running got. `None` when none is running, including after one
/// ended without a list. Never starts a scan: a menu refresh can read this and stay idle.
pub fn scan_progress() -> Option<(usize, usize)> {
    let r = lock();
    (r.scanning || r.background > 0).then(crate::isolated::progress)
}

/// Whether a scan has stored its list. Copies nothing and never starts a scan.
pub fn is_scanned() -> bool {
    lock().scanned.is_some()
}

/// Counts a background scan as over when it ends, also if it unwinds.
struct BackgroundDone;

impl Drop for BackgroundDone {
    fn drop(&mut self) {
        let mut r = lock();
        r.background = r.background.saturating_sub(1);
        // `add_search_dir` waits for this too.
        scan_finished().notify_all();
    }
}

pub fn add_search_dir(dir: &Path) -> usize {
    // Not while a scan reads: it would publish its own list afterwards and drop what this added.
    // Also while a background scan is queued but has not started: publishing this directory's
    // plugins as the scanned list would make that scan skip the default folders.
    let mut r = wait_for_scan(lock());
    if !r.extra_dirs.iter().any(|d| d == dir) {
        r.extra_dirs.push(dir.to_path_buf());
    }
    // Each file goes in the per-file cache like a scan's, so reading one of them again keeps the others. The folder is
    // walked, and each file's state taken (its stamp, then whether its code is loaded), with the registry unlocked.
    let (mut r, walked) = unlocked(r, false, || {
        paths::find_bundles(&[dir.to_path_buf()])
            .into_iter()
            .map(|path| {
                let stamp = stamp(&path);
                let loaded = Bundle::is_loaded(&path);
                (path, stamp, loaded)
            })
            .collect::<Vec<_>>()
    });
    let mut ids = HashSet::new();
    let mut todo = Vec::new();
    for (path, stamp, loaded) in walked {
        match held_for_restart(&mut r, &path, &stamp, loaded) {
            Some(e) => log::warn!("{e}"),
            None => todo.push((path, stamp)),
        }
    }
    let paths_to_read: Vec<PathBuf> = todo.iter().map(|(p, _)| p.clone()).collect();
    let (mut r, results, loaded) = read_files(r, &paths_to_read, crate::isolated::CacheUse::None, false);
    for ((path, stamp), result) in todo.into_iter().zip(results) {
        let in_process = !crate::isolated::enabled() || loaded.contains(&path);
        record_rescan(&mut r, &path, stamp, &result, in_process);
        if let Ok(ds) = result {
            ids.extend(ds.into_iter().map(|d| d.id));
        }
    }
    publish_added(&mut r);
    // With no cached scan, the scan the next lookup would run reads every root now, the folder's files kept as just
    // read: a caller that only reads the cache finds the folder's plugins at once, and no other root's is hidden.
    if r.scanned.is_none() {
        let force = std::mem::take(&mut r.force_next);
        drop(scan_into(r, true, force));
    }
    ids.len()
}

/// Publishes what a folder added to the cache, once for the folder rather than once per file. With no cached scan
/// (none yet, or one dropped by `set_system_folders`) no list is published, only the change: publishing only this
/// folder's plugins would hide the other roots' until a rescan, so `add_search_dir` then scans every root.
fn publish_added(r: &mut Registry) {
    if r.scanned.is_some() {
        r.publish_merged();
    } else {
        r.publish(None);
    }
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

/// Points kept of a plugin's own curve: close enough together that straight lines between them
/// follow a frequency knob to a small part of a slider's point.
const CURVE_POINTS: usize = 129;
/// Evenly spaced points, less one, that tell a linear or logarithmic mapping from another curve.
const CHECKS: u32 = 17;

/// How the plugin's normalized value maps to its plain one over `lo..hi` (`plain` is the
/// controller's `normalizedParamToPlain`): linear, logarithmic (frequency knobs), or the plugin's
/// own curve. A stepped parameter (`smooth` false) whose steps lie on neither of the first two, or one
/// whose value falls or stands still on the way, gets no curve: the travel could not be read back from the
/// value. It is logarithmic when its middle is (a frequency in whole hertz strays from the exact curve
/// where one step is a large part of the value), and linear otherwise.
fn taper_of(plain: impl Fn(f64) -> Option<f64>, (lo, hi): (f64, f64), smooth: bool) -> Taper {
    let close = |to: &dyn Fn(f64) -> f64, tolerance: &dyn Fn(f64) -> f64| {
        (1..CHECKS).map(|i| f64::from(i) / f64::from(CHECKS)).all(|n| plain(n).is_some_and(|v| (v - to(n)).abs() <= tolerance(to(n))))
    };
    if close(&|n| lo + n * (hi - lo), &|_| 0.01 * (hi - lo)) {
        return Taper::Linear;
    }
    if lo > 0.0 && close(&|n| lo * (hi / lo).powf(n), &|v| 0.01 * v) {
        return Taper::Log;
    }
    let mean = (lo * hi).sqrt();
    let no_curve = match plain(0.5) {
        Some(mid) if lo > 0.0 && (mid - mean).abs() <= 0.01 * mean && (mid - (lo + hi) / 2.0).abs() > 0.01 * (hi - lo) => Taper::Log,
        _ => Taper::Linear,
    };
    if !smooth {
        return no_curve;
    }
    let points: Option<Vec<f32>> =
        (0..CURVE_POINTS).map(|i| plain(i as f64 / (CURVE_POINTS - 1) as f64).map(|v| v as f32).filter(|v| v.is_finite())).collect();
    match points {
        Some(points) if points.is_sorted_by(|a, b| a < b) => Taper::Curve(Box::leak(points.into_boxed_slice())),
        _ => no_curve,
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
        steps: (p.step_count > 0).then_some(p.step_count as u32),
        choices: &[],
        automatable: p.flags & PARAM_AUTOMATABLE != 0,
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
            let taper = taper_of(|n| inst.to_plain(p.id, n), (lo, hi), p.step_count == 0);
            ParamInfo { min: lo as f32, max: hi as f32, default: default as f32, unit, taper, ..base }
        }
        _ => ParamInfo { default: p.default_normalized as f32, unit, ..base },
    }
}

/// A param is user-facing unless hidden, read-only or bypass. A MIDI controller's target stays: it
/// is automated and edited like any other, and `Vst3Plugin` only holds back its untouched default.
fn user_param(p: &RawParam) -> bool {
    p.flags & (PARAM_HIDDEN | PARAM_READ_ONLY | PARAM_BYPASS) == 0
}

/// Builds and leaks the `PluginInfo` for one plugin type. Called once per id (cached), or twice
/// when the first build was off the main thread and had choice labels to read (`provisional`).
fn build_info(d: &Vst3Descriptor, inst: &Instance) -> &'static PluginInfo {
    let params: Vec<ParamInfo> = inst.params().iter().filter(|p| user_param(p)).map(|p| param_info(inst, p)).collect();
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
    // One of them may be the only copy its plugin allows.
    crate::ffi::release_dropped(crate::ffi::Release::Ready);
    let cid = parse_id(id).ok_or_else(|| Vst3Error::NotFound(id.to_string()))?;
    let (mut desc, known) = {
        let r = ensure_scanned(lock());
        let desc = copy_for(&r, id).ok_or_else(|| Vst3Error::NotFound(id.to_string()))?;
        if r.failed.get(id) == Some(&desc.path) {
            return Err(Vst3Error::Instantiate(id.to_string(), "failed before".into()));
        }
        if held_now(&r, id).is_some() {
            return Err(Vst3Error::Instantiate(id.to_string(), plugin_activity::held_reason().into()));
        }
        (desc, r.infos.contains_key(id))
    };
    // The first successful instance pins the verified copy and its info for this id.
    if !known && let Err(refused) = crate::isolated::first_use(&mut desc) {
        let crate::isolated::Refused::Because(why) = refused else { return Err(Vst3Error::Trying(id.to_string())) };
        let e = helper_error(&desc.path, why);
        log::warn!("{e}");
        lock().fail(id, &desc.path, &e);
        return Err(e);
    }
    // On a thread that must not stand still, one plugin's code runs per turn.
    if !known && !crate::isolated::waits() && soundcraft_dsp::load_turn::used_up() {
        soundcraft_dsp::load_turn::put_off(id);
        return Err(Vst3Error::Trying(id.to_string()));
    }
    soundcraft_dsp::load_turn::take(id);
    // The file as it is just before its code is loaded: that is the copy this process then keeps.
    let at_load = stamp(&desc.path);
    let activity = note(crate::FORMAT, &desc.name, Action::Load);
    let bundle = Bundle::load(&desc.path);
    let made = bundle.clone().and_then(|b| {
        b.instantiate(&cid).or_else(|e| {
            // Perhaps for a copy that still waits for its messages.
            if !crate::ffi::release_waiting(&b) {
                return Err(e);
            }
            b.instantiate(&cid)
        })
    });
    drop(activity);
    let mut r = registry().lock().unwrap_or_else(PoisonError::into_inner);
    match made {
        Ok(inst) => {
            // Its code is in this process now (a helper's scan loaded none of it here): a later change to the file
            // asks for a restart instead of reading it again.
            if !r.loaded.contains_key(&desc.path)
                && let Some((_, plugins)) = r.files.get(&desc.path).cloned()
            {
                r.loaded.insert(desc.path.clone(), (at_load, plugins));
            }
            let info = match r.infos.get(id).filter(|(d, _)| d.path == desc.path) {
                Some((_, i)) if !(r.provisional.contains(id) && on_main_thread()) => *i,
                _ => {
                    let reading = note(crate::FORMAT, &desc.name, Action::Load);
                    let i = build_info(&desc, &inst);
                    if !on_main_thread() && i.params.iter().any(|p| p.unit == Unit::Choice) {
                        r.provisional.insert(id.to_string());
                    } else {
                        r.provisional.remove(id);
                    }
                    r.infos.insert(id.to_string(), (desc.clone(), i));
                    if inst.mono_to_stereo() {
                        r.mono_to_stereo.insert(id.to_string());
                    } else {
                        r.mono_to_stereo.remove(id);
                    }
                    // Only now: the plugin answered that question too.
                    drop(reading);
                    i
                }
            };
            Ok((inst, info))
        }
        Err(e) => {
            // Perhaps refused for a copy that still waits, which only the UI thread can end: not for good then.
            if !bundle.is_ok_and(|b| crate::ffi::any_waiting(&b)) {
                r.fail(id, &desc.path, &e);
            }
            Err(e)
        }
    }
}

/// In a helper process: makes plugin `id` in `path`, reads its parameters, prepares it and drops it, as its first use in
/// the app does.
pub(crate) fn try_out(path: &Path, id: &str) -> Result<Vst3Descriptor, Vst3Error> {
    let cid = parse_id(id).ok_or_else(|| Vst3Error::NotFound(id.to_string()))?;
    let desc = load_bundle(path)?.into_iter().find(|d| d.id == id).ok_or_else(|| Vst3Error::NotFound(id.to_string()))?;
    let inst = Bundle::load(path)?.instantiate(&cid)?;
    let info = build_info(&desc, &inst);
    Vst3Plugin::new(inst, info).prepare(48_000.0, 1024, 2);
    Ok(desc)
}

pub fn instantiate(id: &str) -> Result<Box<dyn Plugin>, Vst3Error> {
    Ok(Box::new(instantiate_plugin(id)?))
}

pub fn instantiate_plugin(id: &str) -> Result<Vst3Plugin, Vst3Error> {
    let (inst, info) = instantiate_raw(id)?;
    let _activity = note(crate::FORMAT, info.name, Action::SetUp);
    let mut p = Vst3Plugin::new(inst, info);
    p.prepare(48_000.0, 1024, 2);
    Ok(p)
}

pub fn plugin_info(id: &str) -> Option<&'static PluginInfo> {
    parse_id(id)?;
    let cached = {
        let r = registry().lock().unwrap_or_else(PoisonError::into_inner);
        // Before what is remembered of it: a plugin that is kept switched off doesn't play, known or not.
        if held_now(&r, id).is_some() {
            return None;
        }
        let cached = info_for(&r, id);
        if let Some(i) = cached
            && !(r.provisional.contains(id) && on_main_thread())
        {
            return Some(i);
        }
        if failed_now(&r, id) {
            return None;
        }
        cached
    };
    // Instantiate once to learn the parameters (VST3 exposes them only on a live controller).
    let built = instantiate_raw(id).map(|(inst, info)| {
        // It may have posted messages as it started: it waits like any other copy.
        drop(crate::ffi::Hosted::new(inst));
        info
    });
    keep_provisional_on_failure(&mut registry().lock().unwrap_or_else(PoisonError::into_inner), id, cached, built)
}

/// The info a lookup returns after it tried to build one. When the main-thread rebuild of a
/// provisional info fails (a plugin limited to one instance that is already loaded, say), the
/// provisional info is kept, step-number labels and all, instead of losing the plugin's
/// parameters. It is then final: the plugin did instantiate before, so it is not marked failed,
/// and the rebuild is not tried again on every frame.
fn keep_provisional_on_failure(
    r: &mut Registry,
    id: &str,
    cached: Option<&'static PluginInfo>,
    built: Result<&'static PluginInfo, Vst3Error>,
) -> Option<&'static PluginInfo> {
    match (built, cached) {
        (Ok(info), _) => Some(info),
        (Err(e), Some(info)) => {
            log::warn!("{e}; keeping the parameter info read off the main thread");
            r.failed.remove(id);
            r.provisional.remove(id);
            Some(info)
        }
        (Err(_), None) => None,
    }
}

pub fn mono_to_stereo(id: &str) -> bool {
    plugin_info(id).is_some() && lock().mono_to_stereo.contains(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn midi_mapped_params_are_not_session_params() {
        // A MIDI controller's target is listed like any parameter (`Vst3Plugin` holds back its
        // untouched default, see the plugin tests: sending it silences instruments, #1445).
        // Ordinary parameters keep any legal id, also at or above `0x4000_0000`.
        let param = |id, flags| RawParam { id, title: String::new(), units: String::new(), step_count: 0, default_normalized: 0.0, flags };
        assert!(user_param(&param(0x4000_0007, 0)), "a mapped CC id");
        assert!(user_param(&param(0x4000_0000, 0)), "an unmapped high id stays");
        assert!(user_param(&param(7, 0)));
        assert!(!user_param(&param(7, PARAM_HIDDEN)));
        assert!(!user_param(&param(7, PARAM_READ_ONLY)));
        assert!(!user_param(&param(7, PARAM_BYPASS)));
    }

    /// Clears a `background` count this test set, including when an assertion fails.
    struct BackgroundGuard;
    impl Drop for BackgroundGuard {
        fn drop(&mut self) {
            lock().background = 0;
        }
    }

    /// A scan queued behind another one stays running when the first one ends.
    #[test]
    fn a_queued_scan_still_counts_when_the_one_before_it_ends() {
        let _registry = crate::registry_test_guard();
        let _guard = BackgroundGuard;
        lock().background = 2;
        drop(BackgroundDone);
        assert!(scan_running(), "the queued one is still to come");
        drop(BackgroundDone);
        assert!(!scan_running());
    }

    /// *Rescan all* publishes the list on disk and reads every file again without letting go in between: a plugin asked
    /// for during the first scan comes with that list.
    #[test]
    fn a_list_is_handed_out_while_the_next_scan_reads() {
        let _registry = crate::registry_test_guard();
        let had = lock().scanned.take();
        let (listed, list_done) = std::sync::mpsc::channel::<()>();
        let (answered, answer) = std::sync::mpsc::channel();
        let scans = std::thread::spawn(move || {
            let (mut r, _) = unlocked(lock(), false, || list_done.recv().is_ok());
            r.scanned = Some(Vec::new());
            unlocked(r, false, || answer.recv_timeout(std::time::Duration::from_secs(10)).is_ok()).1
        });
        while !lock().scanning {
            std::thread::yield_now();
        }
        let asks = std::thread::spawn(move || {
            drop(ensure_scanned(lock()));
            let _ = answered.send(());
        });
        // Long enough for the question to be waiting.
        std::thread::sleep(std::time::Duration::from_millis(100));
        listed.send(()).unwrap();
        let in_time = scans.join().unwrap();
        asks.join().unwrap();
        lock().scanned = had;
        assert!(in_time, "the question waited for the second scan");
    }

    #[test]
    fn reading_progress_does_not_start_a_scan_and_reports_one_already_queued() {
        // Every other test that scans or marks the registry as scanning holds this too, so the registry stays idle
        // between the checks below.
        let _registry = crate::registry_test_guard();
        let had_list = {
            let r = lock();
            assert!(!r.scanning && r.background == 0, "no scan runs while the registry is held by this test");
            r.scanned.is_some()
        };
        assert!(scan_progress().is_none(), "an idle registry has no progress");
        assert_eq!(is_scanned(), had_list, "asking whether a list is stored does not scan");
        {
            let mut r = lock();
            assert!(!r.scanning && r.background == 0);
            assert_eq!(r.scanned.is_some(), had_list, "reading progress does not scan");
            r.background = 1;
        }
        let _guard = BackgroundGuard;
        // Scans in this process reset the same counters.
        let _hold = crate::isolated::hold_progress();
        crate::isolated::start_progress(3);
        crate::isolated::step_progress();
        assert_eq!(scan_progress(), Some((1, 3)));
    }

    /// The folders are walked and their files stat-ed with the registry unlocked, so its other callers (the plugin
    /// menu asks every frame) don't wait for a slow folder, while another scan does.
    #[test]
    fn a_scan_walks_the_folders_with_the_registry_unlocked() {
        let _guard = crate::registry_test_guard();
        let (r, _, _) = plan_walked(lock(), false, false, |_, _| {
            // Another test may hold the registry for a moment. A scan that kept it would hold it for the whole walk.
            let give_up = std::time::Instant::now() + std::time::Duration::from_secs(10);
            let during = loop {
                match registry().try_lock() {
                    Ok(r) => break Some(r.scanning),
                    Err(std::sync::TryLockError::Poisoned(r)) => break Some(r.into_inner().scanning),
                    Err(std::sync::TryLockError::WouldBlock) if std::time::Instant::now() < give_up => {
                        std::thread::sleep(std::time::Duration::from_millis(1));
                    }
                    Err(std::sync::TryLockError::WouldBlock) => break None,
                }
            };
            assert_eq!(during, Some(true), "the registry is free during the walk, marked as scanning");
            Walk::default()
        });
        assert!(!r.scanning, "and no longer scanning after it");
    }

    /// Mid travel lands where the plugin puts it (#1801), whatever its curve.
    #[test]
    fn control_travel_follows_the_plugins_own_curve() {
        let info = |plain: fn(f64) -> f64, smooth: bool| {
            let (lo, hi) = (plain(0.0), plain(1.0));
            let taper = taper_of(|n| Some(plain(n)), (lo, hi), smooth);
            ParamInfo {
                id: "1",
                name: "P",
                min: lo as f32,
                max: hi as f32,
                default: lo as f32,
                unit: Unit::None,
                taper,
                steps: None,
                choices: &[],
                automatable: true,
            }
        };
        assert_eq!(info(|n| 3.0 * n - 1.0, true).taper, Taper::Linear);
        assert_eq!(info(|n| 20.0 * 1000f64.powf(n), true).taper, Taper::Log);
        // Rounded to whole numbers, it strays from the exact curve near its low end, whether it reports steps or not.
        for smooth in [true, false] {
            assert_eq!(info(|n| 2000f64.powf(n).round(), smooth).taper, Taper::Log, "smooth: {smooth}");
        }
        // A time knob from zero, and a frequency knob that is logarithmic only at mid travel.
        let curves: [fn(f64) -> f64; 2] = [|n| 5000.0 * n.powi(3), |n| 100.0 * 100f64.powf(n + 0.2 * (n * std::f64::consts::TAU).sin() / 2.0)];
        for plain in curves {
            let p = info(plain, true);
            assert!(matches!(p.taper, Taper::Curve(_)), "{:?}", p.taper);
            for n in [0.0, 0.1, 0.33, 0.5, 0.77, 1.0] {
                let v = plain(n) as f32;
                assert!((f64::from(p.to_normalized(v)) - n).abs() < 0.005, "{v} sits at {} not {n}", p.to_normalized(v));
                assert!((p.to_normalized(p.from_normalized(n as f32)) - n as f32).abs() < 1e-3, "the round trip stays at {n}");
            }
        }
        assert_eq!(info(|n| (n * 30.0).round().powi(2), false).taper, Taper::Linear, "steps have no curve");
        assert!(matches!(info(|n| n + 0.03 * (n * 8.0 * std::f64::consts::PI).sin(), true).taper, Taper::Curve(_)), "linear only at the quarters");
        assert_eq!(info(|n| (n - 0.5).max(0.0), true).taper, Taper::Linear, "a value that stands still can't be stepped through");
        assert_eq!(info(|n| n + (n * 9.0).sin(), true).taper, Taper::Linear, "a value that falls on the way has none");
    }

    #[test]
    fn a_failed_main_thread_rebuild_keeps_the_provisional_info() {
        let info: &'static PluginInfo = Box::leak(Box::new(PluginInfo {
            id: "vst3:test",
            name: "Test",
            short_name: "Test",
            category: soundcraft_dsp::Category::Eq,
            params: &[],
            is_instrument: false,
            audiosuite: false,
        }));
        let mut r = Registry::default();
        r.provisional.insert("x".into());
        r.failed.insert("x".into(), PathBuf::from("x.vst3"));
        let err = || Err(Vst3Error::Instantiate("x".into(), "one instance only".into()));
        assert_eq!(keep_provisional_on_failure(&mut r, "x", Some(info), err()).map(|i| i.name), Some("Test"));
        assert!(!r.failed.contains_key("x"), "it instantiated before, so a later insert may still try");
        assert!(!r.provisional.contains("x"), "not rebuilt again on every frame");
        assert!(keep_provisional_on_failure(&mut r, "y", None, err()).is_none(), "nothing cached, nothing to keep");
    }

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
        record_rescan(&mut r, &path, (None, None), &Ok(vec![d.clone()]), true);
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
    /// A scan for new plugins that finds every file unchanged reports nothing read, however many plugins are listed.
    #[test]
    fn a_scan_that_reads_nothing_says_so() {
        let _guard = crate::registry_test_guard();
        let dir = std::env::temp_dir().join(format!("sc-vst3-read-nothing-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("Kept.vst3");
        std::fs::write(&file, b"kept").unwrap();
        let s = stamp(&file);
        let mut r = lock();
        let before = (r.files.clone(), r.scanned.clone());
        r.files.insert(file.clone(), (s.clone(), vec![desc("vst3:kept", &file)]));
        r.scanned = Some(merged(&r.files));
        let found = vec![(file.clone(), s)];
        let (mut r, read) = scan_into_with(r, true, false, move |_, _| Walk { found, ..Walk::default() });
        let listed = r.scanned.iter().flatten().any(|d| d.id == "vst3:kept");
        (r.files, r.scanned) = before;
        drop(r);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(listed, "the unchanged file's plugin stays listed");
        assert_eq!(read, crate::ScanRead::default(), "and nothing counts as read");
    }

    /// A file that changed after the last scan and before its first instance loaded as it is then: the stamp kept for the
    /// loaded code is that copy's, so the next scan doesn't ask for a restart for code that is the new one.
    #[test]
    fn code_loaded_after_a_change_is_not_asked_to_restart() {
        let path = PathBuf::from("Late.vst3");
        let mut r = Registry::default();
        r.files.insert(path.clone(), (at(1), vec![desc("vst3:late", &path)]));
        r.loaded.insert(path.clone(), (at(2), vec![desc("vst3:late", &path)]));
        assert!(restart_needed(&r, &path, &at(2), true).is_none(), "the copy now on disk is the one loaded");
        assert!(restart_needed(&r, &path, &at(3), true).is_some(), "a later change still asks for a restart");
    }

    /// A copy an insertion loaded while a scan's helpers read the files keeps its own record: the scan took an earlier
    /// stamp of the file, which must not stand for the code that is loaded.
    #[test]
    fn a_scan_keeps_the_record_of_a_copy_loaded_while_it_read() {
        let path = PathBuf::from("Meanwhile.vst3");
        let mut r = Registry::default();
        r.loaded.insert(path.clone(), (at(2), vec![desc("vst3:meanwhile", &path)]));
        let plan = ScanPlan { files: HashMap::new(), failures: HashMap::new(), todo: vec![(path.clone(), at(1))] };
        apply_scan(&mut r, plan, vec![Ok(vec![desc("vst3:meanwhile", &path)])], false, |_| true);
        assert!(restart_needed(&r, &path, &at(2), true).is_none(), "the copy loaded is still the one on record");
    }

    /// While every file is read again in the background, the plugins listed before can still be found; the new list
    /// takes over at the end.
    #[test]
    fn reading_every_file_again_keeps_the_old_list_until_it_ends() {
        let _guard = crate::registry_test_guard();
        let gone = PathBuf::from("Gone.vst3");
        let mut r = lock();
        let before = (r.files.clone(), r.failures.clone(), r.scanned.clone());
        r.files.insert(gone.clone(), (at(1), vec![desc("vst3:gone", &gone)]));
        r.scanned = Some(merged(&r.files));
        drop(r);
        let listed = || lock().scanned.as_ref().map(|l| l.iter().any(|d| d.id == "vst3:gone"));
        let mut during = None;
        reread_all(false, |_, _| {
            during = listed();
            Walk::default()
        });
        let after = listed();
        let mut r = lock();
        (r.files, r.failures, r.scanned) = before;
        drop(r);
        assert_eq!(during, Some(true), "listed while the scan runs");
        assert_eq!(after, Some(false), "and replaced once it is over");
    }

    /// Right after a start nothing is listed yet: what the last run left on disk is, before every file is read again.
    /// Whoever asks for a plugin meanwhile would wait for the whole scan otherwise.
    #[test]
    fn reading_every_file_again_first_lists_what_the_last_run_left() {
        let _guard = crate::registry_test_guard();
        let mut r = lock();
        let before = (r.files.clone(), r.failures.clone(), r.scanned.take(), std::mem::replace(&mut r.no_system_folders, true));
        drop(r);
        let mut during = [false; 2];
        for on_disk in [false, true] {
            lock().scanned = None;
            reread_all(on_disk, |_, _| {
                during[usize::from(on_disk)] = lock().scanned.is_some();
                Walk::default()
            });
        }
        let mut r = lock();
        (r.files, r.failures, r.scanned, r.no_system_folders) = before;
        drop(r);
        assert_eq!(during, [false, true], "there is a list while the files are read when the disk has one");
    }

    /// A scan counts the files it took in, whether it read them or the helpers' cache answered for them.
    #[test]
    fn a_scan_counts_the_files_it_took_in() {
        let _guard = crate::registry_test_guard();
        let dir = std::env::temp_dir().join(format!("sc-vst3-took-in-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("New.vst3");
        std::fs::write(&file, b"new").unwrap();
        let s = stamp(&file);
        let r = lock();
        let before = (r.files.clone(), r.failures.clone(), r.scanned.clone());
        let found = vec![(file.clone(), s)];
        let (mut r, read) = scan_into_with(r, true, false, move |_, _| Walk { found, ..Walk::default() });
        (r.files, r.failures, r.scanned) = before;
        drop(r);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(read.files, 1, "a file not known before is taken in");
        assert_eq!(read.failures, 1, "and counts as failed when it can't be loaded");
    }

    /// A folder no longer searched loses its plugins and failures with nothing read; the searched folders keep theirs.
    #[test]
    fn a_folder_no_longer_searched_loses_its_plugins_without_a_read() {
        let (kept, gone, broken) = (PathBuf::from("kept/A.vst3"), PathBuf::from("gone/B.vst3"), PathBuf::from("gone/C.vst3"));
        let mut r = Registry::default();
        let _ = read_one(&mut r, &kept, at(1), false, |p| Ok(vec![desc("vst3:a", p)]));
        let _ = read_one(&mut r, &gone, at(1), false, |p| Ok(vec![desc("vst3:b", p)]));
        let _ = read_one(&mut r, &broken, at(1), false, |p| Err(Vst3Error::Load(p.display().to_string(), "broken".into())));
        forget_outside(&mut r, &[PathBuf::from("kept")]);
        let ids: Vec<&str> = r.scanned.iter().flatten().map(|d| d.id.as_str()).collect();
        assert_eq!(ids, ["vst3:a"], "only the searched folder's plugin is listed");
        assert!(!r.failures.contains_key(&broken), "nor is the removed folder's failure");
    }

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

    /// A file whose helper could not be started is read again by a scan that keeps what is known; one that failed
    /// on its own account stays failed until it changes.
    #[test]
    fn a_scan_for_new_retries_a_file_whose_helper_did_not_start() {
        let path = PathBuf::from("P.vst3");
        let mut r = Registry::default();
        let failed = |why: &str| (at(1), format!("cannot load plugin P.vst3: {why}"));
        r.failures.insert(path.clone(), failed("was not scanned: cannot start the plugin scanner: no memory"));
        let plan = plan_scan(&r, vec![(path.clone(), at(1))], &[], true, |_| false);
        assert_eq!(plan.todo.len(), 1, "read again, it was not the plugin's doing");
        r.failures.insert(path.clone(), failed("it is not a plugin"));
        let plan = plan_scan(&r, vec![(path.clone(), at(1))], &[], true, |_| false);
        assert!(plan.todo.is_empty() && plan.failures.contains_key(&path), "a failure of its own stays until the file changes");
    }

    /// A scanner that could not start says nothing about the file: a scan for new files reads it again, while a file
    /// that really failed is skipped until it changes.
    #[test]
    fn a_scanner_that_failed_to_start_is_retried_but_a_failed_file_is_not() {
        let dir = std::env::temp_dir().join(format!("sc-vst3-not-started-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("P.vst3");
        std::fs::write(&path, b"x").unwrap();
        let mut r = Registry::default();
        let shown = path.display().to_string();
        let not_started = || Err(Vst3Error::Load(shown.clone(), "was not scanned: cannot start the plugin scanner: no process".into()));
        scan_found(&mut r, vec![path.clone()], &[], true, |_| not_started(), |_| false);
        assert!(r.failures.contains_key(&path), "the file is still reported");
        let reads = std::cell::Cell::new(0);
        let read = |_: &Path| {
            reads.set(reads.get() + 1);
            Ok(Vec::new())
        };
        scan_found(&mut r, vec![path.clone()], &[], true, read, |_| false);
        assert_eq!(reads.get(), 1, "the next scan for new files reads it again");
        scan_found(&mut r, vec![path.clone()], &[], false, |_| Err(Vst3Error::Load(shown.clone(), "broken".into())), |_| false);
        scan_found(&mut r, vec![path.clone()], &[], true, read, |_| false);
        assert_eq!(reads.get(), 1, "a file that failed itself is skipped while it is unchanged");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A scan's roots: the standard folders until a test harness turns them off, then only the
    /// `VST3_PATH` entries; added folders either way.
    #[test]
    fn turning_the_system_folders_off_keeps_only_the_env_and_added_folders() {
        let mut r = Registry::default();
        r.extra_dirs.push(PathBuf::from("added"));
        let on = scan_roots(&r);
        assert!(paths::default_search_paths().iter().all(|d| on.contains(d)), "{on:?}");
        assert!(on.contains(&PathBuf::from("added")));
        r.no_system_folders = true;
        assert_eq!(scan_roots(&r), [paths::env_search_paths(), vec![PathBuf::from("added")]].concat());
    }

    /// A folder added while there is no cached scan (none yet, or one just dropped) does not
    /// become the whole cache: the next lookup still scans every root.
    #[test]
    fn adding_a_folder_without_a_cached_scan_leaves_none_cached() {
        let mut r = Registry::default();
        let path = PathBuf::from("no-such-folder").join("P.vst3");
        r.files.insert(path.clone(), (at(1), vec![desc("p", &path)]));
        let version = r.published;
        publish_added(&mut r);
        assert!(r.scanned.is_none(), "the next lookup scans every root");
        assert_ne!(r.published, version, "the change is still announced");
        r.scanned = Some(Vec::new());
        publish_added(&mut r);
        assert!(r.scanned.as_ref().is_some_and(|l| l.iter().any(|d| d.id == "p")), "a cached scan takes the folder's plugins");
    }
}
