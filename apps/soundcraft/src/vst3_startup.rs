//! VST3 discovery at start-up: the plugin list of the last run is available at once, and a
//! background scan refreshes it and saves it for the next launch.
//!
//! The list lives in `<settings dir>/vst3-cache.json`. A marker file, `vst3-scan.running`, exists
//! only while a scan runs: scanning loads every plugin binary in-process, so a plugin that
//! crashes the scan would otherwise crash every launch. When the marker is left over, the
//! automatic scan stays off until it is deleted; the cached list and the manual scan still work.
//! Runs without preferences (`SOUNDCRAFT_NO_PREFS`) neither read, write nor scan.

use crate::env::Env;
use soundcraft_vst3_host::Vst3Descriptor;
use std::path::{Path, PathBuf};

const CACHE_FILE: &str = "vst3-cache.json";
const SCAN_MARKER: &str = "vst3-scan.running";
/// Bumped when the cache layout changes; a cache of another version is ignored.
const CACHE_VERSION: u32 = 1;

#[derive(serde::Serialize, serde::Deserialize)]
struct CacheFile {
    version: u32,
    plugins: Vec<Vst3Descriptor>,
}

/// Seeds the registry from the saved list and starts the background scan. Returns a notice for
/// the status line when the automatic scan was skipped.
pub(crate) fn start(env: &Env) -> Option<String> {
    if !env.prefs_enabled() {
        return None;
    }
    let dir = env.config_dir.as_deref();
    let cache = dir.map(|d| d.join(CACHE_FILE));
    if let Some(path) = &cache {
        let saved = load_cache(path);
        // Seeding an empty list would hide the plugins until the scan ends; leave it to the scan.
        if !saved.is_empty() {
            log::info!("VST3: {} plugins from the saved list", saved.len());
            soundcraft_vst3_host::seed(saved);
        }
    }
    if !auto_scan_allowed(dir) {
        let marker = dir.map(|d| d.join(SCAN_MARKER)).unwrap_or_default();
        log::warn!("VST3: the previous scan did not finish; automatic scanning is off until {} is deleted", marker.display());
        return Some(format!(
            "The previous VST3 scan did not finish, so VST3 plugins are not scanned at start-up. Delete {} to turn it back on.",
            marker.display()
        ));
    }
    // The marker goes down before the scan starts and comes up when it ends, however it ends: a
    // scan that crashes the process never gets there, which is what the marker is there to catch.
    let marker = dir.map(|d| d.join(SCAN_MARKER));
    if let Some(m) = &marker {
        let _ = std::fs::write(m, b"");
        let _ = SCAN_MARKER_PATH.set(m.clone());
    }
    let release = MarkerRelease(marker);
    let spawned = soundcraft_vst3_host::rescan_in_background(move |found| {
        if let Some(path) = &cache
            && let Err(e) = save_cache(path, &found)
        {
            log::warn!("VST3: cannot save the plugin list to {}: {e}", path.display());
        }
        log::info!("VST3: scan finished, {} plugins", found.len());
        drop(release);
    });
    if let Err(e) = spawned {
        log::warn!("VST3: cannot start the scan: {e}");
    }
    None
}

/// Where the marker of the scan running now is, for [`release_marker`].
static SCAN_MARKER_PATH: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// Removes the scan marker. The app calls it as it exits: a scan that is still going then is cut
/// short by a normal exit, not by a crashing plugin, so the next launch may scan again.
pub(crate) fn release_marker() {
    if let Some(m) = SCAN_MARKER_PATH.get() {
        let _ = std::fs::remove_file(m);
    }
}

/// Removes the marker when dropped: the scan ended, also by unwinding.
struct MarkerRelease(Option<PathBuf>);

impl Drop for MarkerRelease {
    fn drop(&mut self) {
        if let Some(m) = &self.0 {
            let _ = std::fs::remove_file(m);
        }
    }
}

/// False while the marker of an unfinished scan is present.
fn auto_scan_allowed(dir: Option<&Path>) -> bool {
    dir.is_none_or(|d| !d.join(SCAN_MARKER).exists())
}

/// The saved list without the plugins whose files are gone; empty when the file is missing,
/// damaged or of another version.
fn load_cache(path: &Path) -> Vec<Vst3Descriptor> {
    let Ok(bytes) = std::fs::read(path) else { return Vec::new() };
    match serde_json::from_slice::<CacheFile>(&bytes) {
        Ok(c) if c.version == CACHE_VERSION => c.plugins.into_iter().filter(|d| d.path.exists()).collect(),
        Ok(c) => {
            log::info!("VST3: ignoring {} (version {})", path.display(), c.version);
            Vec::new()
        }
        Err(e) => {
            log::warn!("VST3: ignoring {}: {e}", path.display());
            Vec::new()
        }
    }
}

/// Writes the list through a temporary file, so a crash never leaves half a cache.
fn save_cache(path: &Path, plugins: &[Vst3Descriptor]) -> std::io::Result<()> {
    let body = serde_json::to_vec(&CacheFile { version: CACHE_VERSION, plugins: plugins.to_vec() }).map_err(std::io::Error::other)?;
    let tmp: PathBuf = path.with_extension("json.tmp");
    std::fs::write(&tmp, body)?;
    std::fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn descriptor(name: &str, path: &Path) -> Vst3Descriptor {
        serde_json::from_value(json!({
            "id": format!("vst3:{name}"), "class_id": name, "name": name, "vendor": "V", "version": "1", "sdk_version": "3",
            "sub_categories": ["Fx"], "category": "Eq", "is_instrument": false, "path": path,
        }))
        .unwrap()
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("soundcraft-vst3-startup-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn the_saved_list_comes_back_without_plugins_that_were_removed() {
        let dir = scratch("roundtrip");
        let kept = dir.join("Kept.vst3");
        std::fs::write(&kept, b"").unwrap();
        let cache = dir.join(CACHE_FILE);
        save_cache(&cache, &[descriptor("Kept", &kept), descriptor("Gone", &dir.join("Gone.vst3"))]).unwrap();
        let back = load_cache(&cache);
        assert!(back.iter().any(|d| d.name == "Kept"), "an installed plugin is kept");
        assert!(back.iter().all(|d| d.name != "Gone"), "a removed plugin is dropped");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_missing_damaged_or_foreign_cache_gives_an_empty_list() {
        let dir = scratch("bad");
        let cache = dir.join(CACHE_FILE);
        assert!(load_cache(&cache).is_empty(), "missing");
        std::fs::write(&cache, b"{not json").unwrap();
        assert!(load_cache(&cache).is_empty(), "damaged");
        std::fs::write(&cache, br#"{"version":999,"plugins":[]}"#).unwrap();
        assert!(load_cache(&cache).is_empty(), "another version");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_unfinished_scan_turns_the_automatic_scan_off_until_its_marker_is_deleted() {
        let dir = scratch("marker");
        assert!(auto_scan_allowed(Some(&dir)));
        assert!(auto_scan_allowed(None), "no settings folder, nothing to guard");
        std::fs::write(dir.join(SCAN_MARKER), b"").unwrap();
        assert!(!auto_scan_allowed(Some(&dir)));
        std::fs::remove_file(dir.join(SCAN_MARKER)).unwrap();
        assert!(auto_scan_allowed(Some(&dir)));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
