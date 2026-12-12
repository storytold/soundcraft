//! The process-wide VST3 registry: scan cache, leaked `PluginInfo`s, instantiation.

use crate::ffi::{Bundle, Instance, PARAM_BYPASS, PARAM_HIDDEN, PARAM_READ_ONLY, RawParam};
use crate::plugin::Vst3Plugin;
use crate::scan as paths;
use crate::{AUDIO_MODULE_CLASS, ScanProgress, Vst3Descriptor, Vst3Error, parse_id};
use soundcraft_dsp::{ParamInfo, Plugin, PluginInfo, Taper, Unit};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock, PoisonError};

/// Most labels read for a stepped parameter (more steps are shown as a plain range).
const MAX_CHOICES: i32 = 128;

#[derive(Default)]
struct Registry {
    scanned: Option<Vec<Vst3Descriptor>>,
    /// The list in `scanned` came from [`seed`] (an earlier run) and no scan has checked it yet.
    seeded: bool,
    extra_dirs: Vec<PathBuf>,
    /// One leaked `PluginInfo` per plugin type that was actually instantiated (bounded by the
    /// number of distinct installed plugins).
    infos: HashMap<String, &'static PluginInfo>,
    /// Ids that failed to instantiate (not retried every UI frame).
    failed: HashSet<String>,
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

struct Running {
    started: std::time::Instant,
    done: usize,
    total: usize,
    current: String,
    /// Scans that are running; the progress ends when the last one does.
    scans: usize,
}

/// Signalled when the last running scan ends (see [`wait_for_scans`]).
fn scan_ended() -> &'static std::sync::Condvar {
    static C: std::sync::Condvar = std::sync::Condvar::new();
    &C
}

fn progress_slot() -> &'static Mutex<Option<Running>> {
    static P: OnceLock<Mutex<Option<Running>>> = OnceLock::new();
    P.get_or_init(|| Mutex::new(None))
}

/// The scan in progress, or `None` when no scan is running. Cheap and never waits for a scan, so
/// a UI can poll it every frame.
pub fn scan_progress() -> Option<ScanProgress> {
    let slot = progress_slot().lock().unwrap_or_else(PoisonError::into_inner);
    slot.as_ref().map(|r| ScanProgress { done: r.done, total: r.total, current: r.current.clone(), elapsed: r.started.elapsed() })
}

/// Whether a scan is running now.
fn scan_active() -> bool {
    progress_slot().lock().unwrap_or_else(PoisonError::into_inner).is_some()
}

/// Waits until no scan is running. Callers hold no registry lock: a scan needs it to finish.
fn wait_for_scans() {
    let mut slot = progress_slot().lock().unwrap_or_else(PoisonError::into_inner);
    while slot.is_some() {
        slot = scan_ended().wait_timeout(slot, std::time::Duration::from_millis(100)).unwrap_or_else(PoisonError::into_inner).0;
    }
}

/// Marks a scan as running; when the last one is dropped (also if a scan unwinds) the mark is
/// cleared. Scans that overlap share one progress record.
struct ProgressGuard;

impl ProgressGuard {
    fn start() -> ProgressGuard {
        let mut slot = progress_slot().lock().unwrap_or_else(PoisonError::into_inner);
        match slot.as_mut() {
            Some(r) => r.scans += 1,
            None => *slot = Some(Running { started: std::time::Instant::now(), done: 0, total: 0, current: String::new(), scans: 1 }),
        }
        ProgressGuard
    }

    fn set(&self, done: usize, total: usize, current: &Path) {
        if let Some(r) = progress_slot().lock().unwrap_or_else(PoisonError::into_inner).as_mut() {
            r.done = done;
            r.total = total;
            r.current = current.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        }
    }
}

impl Drop for ProgressGuard {
    fn drop(&mut self) {
        let mut slot = progress_slot().lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(r) = slot.as_mut() {
            r.scans = r.scans.saturating_sub(1);
            if r.scans == 0 {
                *slot = None;
                scan_ended().notify_all();
            }
        }
    }
}

/// Scans `dirs` (uncached). Unloadable files are logged and skipped; the first plugin with a
/// given id wins.
pub fn scan_paths(dirs: &[PathBuf]) -> Vec<Vst3Descriptor> {
    scan_dirs(dirs, None)
}

/// [`scan_paths`], reporting through `progress` (see [`scan_progress`]) when it is given.
fn scan_dirs(dirs: &[PathBuf], progress: Option<&ProgressGuard>) -> Vec<Vst3Descriptor> {
    let mut out: Vec<Vst3Descriptor> = Vec::new();
    let bundles = paths::find_bundles(dirs);
    let total = bundles.len();
    for (i, path) in bundles.into_iter().enumerate() {
        if let Some(p) = progress {
            p.set(i, total, &path);
        }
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

fn ensure_scanned(r: &mut Registry) -> &Vec<Vst3Descriptor> {
    if r.scanned.is_none() {
        let mut dirs = paths::default_search_paths();
        dirs.extend(r.extra_dirs.iter().cloned());
        let guard = ProgressGuard::start();
        r.scanned = Some(scan_dirs(&dirs, Some(&guard)));
        r.seeded = false;
    }
    r.scanned.get_or_insert_with(Vec::new)
}

/// The plugins found so far. Without a list, and with a scan already running (the start-up scan),
/// this answers with an empty list at once instead of scanning a second time or waiting; the list
/// appears when that scan ends.
pub fn scan() -> Vec<Vst3Descriptor> {
    let mut r = registry().lock().unwrap_or_else(PoisonError::into_inner);
    if r.scanned.is_none() && scan_active() {
        return Vec::new();
    }
    ensure_scanned(&mut r).clone()
}

pub fn cached() -> Option<Vec<Vst3Descriptor>> {
    registry().lock().unwrap_or_else(PoisonError::into_inner).scanned.clone()
}

pub fn rescan() -> Vec<Vst3Descriptor> {
    rescan_with(ProgressGuard::start())
}

/// Scans in a new thread and calls `done` with the list when it ends. The scan counts as running
/// from this call on, so a lookup that comes before the thread has started waits for it instead of
/// scanning itself.
pub fn rescan_in_background(done: impl FnOnce(Vec<Vst3Descriptor>) + Send + 'static) -> std::io::Result<()> {
    let guard = ProgressGuard::start();
    // Not named "main": the host then loads the plugin binaries on its own module thread.
    std::thread::Builder::new().name("vst3-scan".into()).spawn(move || done(rescan_with(guard))).map(|_| ())
}

fn rescan_with(guard: ProgressGuard) -> Vec<Vst3Descriptor> {
    let dirs = {
        let mut r = registry().lock().unwrap_or_else(PoisonError::into_inner);
        r.failed.clear();
        let mut dirs = paths::default_search_paths();
        dirs.extend(r.extra_dirs.iter().cloned());
        dirs
    };
    // Loading every plugin is slow: scan without the lock, so lookups meanwhile see the previous list.
    let mut found = scan_dirs(&dirs, Some(&guard));
    let mut r = registry().lock().unwrap_or_else(PoisonError::into_inner);
    // Folders added while the scan ran were scanned by `add_search_dir`: keep what they gave.
    let added: Vec<PathBuf> = r.extra_dirs.iter().filter(|d| !dirs.contains(d)).cloned().collect();
    if let Some(previous) = &r.scanned {
        for d in previous.iter().filter(|d| added.iter().any(|a| d.path.starts_with(a))) {
            if !found.iter().any(|o| o.id == d.id) {
                found.push(d.clone());
            }
        }
    }
    r.scanned = Some(found.clone());
    r.seeded = false;
    drop(r);
    // Ended only now, so a lookup waiting for the scan finds the new list.
    drop(guard);
    found
}

/// Fills the cache from an earlier run's list. Does nothing once a scan has happened.
pub fn seed(list: Vec<Vst3Descriptor>) {
    let mut r = registry().lock().unwrap_or_else(PoisonError::into_inner);
    if r.scanned.is_none() {
        r.scanned = Some(list);
        r.seeded = true;
    }
}

pub fn add_search_dir(dir: &Path) -> usize {
    let mut r = registry().lock().unwrap_or_else(PoisonError::into_inner);
    if !r.extra_dirs.iter().any(|d| d == dir) {
        r.extra_dirs.push(dir.to_path_buf());
    }
    let found = scan_paths(&[dir.to_path_buf()]);
    let n = found.len();
    let list = r.scanned.get_or_insert_with(Vec::new);
    for d in found {
        if !list.iter().any(|o| o.id == d.id) {
            list.push(d);
        }
    }
    n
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

/// The descriptor of `id`. A plugin missing from the list is not yet a failure: the list may be a
/// saved one from an earlier run, or a scan may still be running. So a miss waits for the running
/// scan, or scans for real when the list was only seeded, and only then reports "not found".
fn find_descriptor(id: &str) -> Result<Vst3Descriptor, Vst3Error> {
    for attempt in 0..3 {
        let seeded = {
            let mut r = registry().lock().unwrap_or_else(PoisonError::into_inner);
            if r.failed.contains(id) {
                return Err(Vst3Error::Instantiate(id.to_string(), "failed before".into()));
            }
            if r.scanned.is_none() && !scan_active() {
                ensure_scanned(&mut r);
            }
            if let Some(d) = r.scanned.as_ref().and_then(|l| l.iter().find(|d| d.id == id)) {
                return Ok(d.clone());
            }
            r.seeded
        };
        if scan_active() {
            wait_for_scans();
        } else if seeded && attempt == 0 {
            rescan();
        } else {
            break;
        }
    }
    Err(Vst3Error::NotFound(id.to_string()))
}

/// Finds the descriptor, loads its binary and creates an instance plus its (cached) info.
fn instantiate_raw(id: &str) -> Result<(Instance, &'static PluginInfo), Vst3Error> {
    let cid = parse_id(id).ok_or_else(|| Vst3Error::NotFound(id.to_string()))?;
    let desc = find_descriptor(id)?;
    let made = Bundle::load(&desc.path).and_then(|b| b.instantiate(&cid));
    let mut r = registry().lock().unwrap_or_else(PoisonError::into_inner);
    match made {
        Ok(inst) => {
            let info = match r.infos.get(id) {
                Some(i) => *i,
                None => {
                    let i = build_info(&desc, &inst);
                    r.infos.insert(id.to_string(), i);
                    i
                }
            };
            Ok((inst, info))
        }
        Err(e) => {
            r.failed.insert(id.to_string());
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
        if let Some(i) = r.infos.get(id) {
            return Some(*i);
        }
        if r.failed.contains(id) {
            return None;
        }
    }
    // Instantiate once to learn the parameters (VST3 exposes them only on a live controller).
    instantiate_raw(id).ok().map(|(_, info)| info)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The progress record is process-wide: tests that start scans take turns.
    fn one_at_a_time() -> std::sync::MutexGuard<'static, ()> {
        static TURN: Mutex<()> = Mutex::new(());
        TURN.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A scan reports the bundles it has been through and the plugin it is on, and reports nothing
    /// once it is over, even though the broken bundles were skipped.
    #[test]
    fn a_scan_reports_progress_only_while_it_runs() {
        let _turn = one_at_a_time();
        let dir = std::env::temp_dir().join(format!("soundcraft-vst3-progress-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["Alpha", "Beta", "Gamma"] {
            std::fs::write(dir.join(format!("{name}.vst3")), b"not a plugin").unwrap();
        }
        assert!(scan_progress().is_none(), "nothing is scanning yet");
        let guard = ProgressGuard::start();
        assert!(scan_progress().is_some(), "a started scan is reported");
        scan_dirs(std::slice::from_ref(&dir), Some(&guard));
        let p = scan_progress().unwrap();
        assert_eq!(p.total, 3);
        assert!(p.done < p.total, "the last bundle is still the current one");
        assert!(!p.current.is_empty());
        drop(guard);
        assert!(scan_progress().is_none(), "a finished scan is not reported");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Two scans that overlap are one running scan until the second of them ends, and a list that
    /// does not exist yet is not scanned a second time meanwhile.
    #[test]
    fn overlapping_scans_report_progress_until_the_last_one_ends() {
        let _turn = one_at_a_time();
        let first = ProgressGuard::start();
        let second = ProgressGuard::start();
        drop(first);
        assert!(scan_progress().is_some(), "one scan is still running");
        assert!(scan_active());
        drop(second);
        assert!(scan_progress().is_none(), "the last scan ended");
        assert!(!scan_active());
    }

    #[test]
    fn waiting_for_scans_returns_when_the_last_one_ends() {
        let _turn = one_at_a_time();
        let guard = ProgressGuard::start();
        let waiter = std::thread::spawn(wait_for_scans);
        std::thread::sleep(std::time::Duration::from_millis(150));
        assert!(!waiter.is_finished(), "the waiter holds on while a scan runs");
        drop(guard);
        waiter.join().unwrap();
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
}
