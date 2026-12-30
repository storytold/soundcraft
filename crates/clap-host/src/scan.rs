//! Finding CLAP plugins on disk (safe, pure `std::fs`) and mapping CLAP features to categories.

use soundcraft_dsp::Category;
use std::path::{Path, PathBuf};

/// Directory recursion limit while scanning (CLAP folders may be nested, never deeply).
const MAX_DEPTH: usize = 8;
/// Upper bound on bundles collected by one scan (hostile or huge folders).
const MAX_BUNDLES: usize = 4096;
/// Upper bound on directory entries visited by one scan.
const MAX_ENTRIES: usize = 100_000;

/// The standard CLAP search locations for this OS (existing or not), followed by every entry
/// of the `CLAP_PATH` environment variable.
pub fn default_search_paths() -> Vec<PathBuf> {
    search_paths(|k| std::env::var_os(k), true)
}

/// Only the entries of `CLAP_PATH`: what the registry scans once a test harness has turned the
/// system folders off (`set_system_folders(false)`).
pub fn env_search_paths() -> Vec<PathBuf> {
    search_paths(|k| std::env::var_os(k), false)
}

/// The search list with the environment given; the standard locations only if `system_folders`.
fn search_paths(env: impl Fn(&str) -> Option<std::ffi::OsString>, system_folders: bool) -> Vec<PathBuf> {
    let mut v = if system_folders {
        os_search_paths(env("HOME").map(PathBuf::from), env("COMMONPROGRAMFILES").map(PathBuf::from), env("LOCALAPPDATA").map(PathBuf::from))
    } else {
        Vec::new()
    };
    if let Some(cp) = env("CLAP_PATH") {
        v.extend(std::env::split_paths(&cp).filter(|p| !p.as_os_str().is_empty()));
    }
    v
}

/// The OS-specific standard locations, given the relevant environment values.
pub fn os_search_paths(home: Option<PathBuf>, common_program_files: Option<PathBuf>, local_app_data: Option<PathBuf>) -> Vec<PathBuf> {
    let mut v = Vec::new();
    if cfg!(target_os = "macos") {
        if let Some(h) = home {
            v.push(h.join("Library/Audio/Plug-Ins/CLAP"));
        }
        v.push(PathBuf::from("/Library/Audio/Plug-Ins/CLAP"));
    } else if cfg!(windows) {
        if let Some(c) = common_program_files {
            v.push(c.join("CLAP"));
        }
        if let Some(l) = local_app_data {
            v.push(l.join("Programs").join("Common").join("CLAP"));
        }
    } else {
        if let Some(h) = home {
            v.push(h.join(".clap"));
        }
        v.push(PathBuf::from("/usr/lib/clap"));
        v.push(PathBuf::from("/usr/local/lib/clap"));
    }
    v
}

/// True when the path names a CLAP plugin (`*.clap`, case-insensitive).
pub fn is_clap_path(p: &Path) -> bool {
    p.extension().and_then(std::ffi::OsStr::to_str).is_some_and(|e| e.eq_ignore_ascii_case("clap"))
}

/// Recursively collects `.clap` files and bundles under `dirs` (missing directories are skipped).
/// A `.clap` directory with `Contents/MacOS` is a bundle and is not descended into; any other one is a plain
/// folder that shares its plugin's name, as Linux packages have. The result is sorted and deduplicated.
pub fn find_bundles(dirs: &[PathBuf]) -> Vec<PathBuf> {
    find_bundles_within(dirs, |_| true)
}

/// [`find_bundles`], not following a link to a folder that `keep` refuses (one outside an agent's roots): nothing
/// there is walked, so it neither reaches the caller nor uses up the walk's budget.
pub fn find_bundles_within(dirs: &[PathBuf], keep: impl Fn(&Path) -> bool) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut budget = MAX_ENTRIES;
    for d in dirs {
        if is_clap_path(d) && d.exists() {
            collect(d.clone(), 0, &mut out, &mut budget, &keep);
        } else {
            walk(d, 0, &mut out, &mut budget, &keep);
        }
    }
    out.sort();
    out.dedup();
    out.truncate(MAX_BUNDLES);
    out
}

/// Adds the `.clap` at `p`: the ones inside when it is only a folder of that name, else `p` itself. A folder
/// with nothing to load is added too, so that a scan can say what is wrong with it.
fn collect(p: PathBuf, depth: usize, out: &mut Vec<PathBuf>, budget: &mut usize, keep: &dyn Fn(&Path) -> bool) {
    let before = out.len();
    if p.is_dir() && !p.join("Contents").join("MacOS").exists() && keep(&p) {
        // Every entry listed here is charged to the scan's budget, however many resources a folder holds.
        let listed: Vec<PathBuf> = std::fs::read_dir(&p).into_iter().flatten().flatten().take(*budget).map(|e| e.path()).collect();
        *budget -= listed.len();
        let inside: Vec<&PathBuf> = listed.iter().filter(|q| is_clap_path(q) && q.exists() && !links_back(q)).collect();
        // Only a plugin file or a macOS bundle right there makes the folders next to it its own: samples, maybe a
        // great many. An empty or refused `.clap` folder doesn't, so a plugin deeper down is still found.
        if inside.iter().any(|q| q.is_file() || q.join("Contents").join("MacOS").exists()) {
            for q in inside {
                if out.len() >= MAX_BUNDLES {
                    break;
                }
                // The depth limit stops the search, not the plugin right in its folder.
                if depth <= MAX_DEPTH {
                    collect(q.clone(), depth + 1, out, budget, keep);
                } else {
                    out.push(q.clone());
                }
            }
        } else if depth <= MAX_DEPTH {
            for q in listed {
                if out.len() >= MAX_BUNDLES {
                    break;
                }
                visit(q, depth, out, budget, keep);
            }
        }
    }
    if out.len() == before {
        out.push(p);
    }
}

/// `p` is a link to a folder it's in: everything there is found without it.
fn links_back(p: &Path) -> bool {
    p.is_symlink() && p.canonicalize().is_ok_and(|to| p.parent().is_some_and(|d| d.canonicalize().is_ok_and(|d| d.starts_with(to))))
}

fn walk(dir: &Path, depth: usize, out: &mut Vec<PathBuf>, budget: &mut usize, keep: &dyn Fn(&Path) -> bool) {
    if depth > MAX_DEPTH || out.len() >= MAX_BUNDLES {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for entry in rd.flatten() {
        if *budget == 0 || out.len() >= MAX_BUNDLES {
            return;
        }
        *budget -= 1;
        visit(entry.path(), depth, out, budget, keep);
    }
}

/// One entry `p` of a folder at `depth` (already charged to the budget): a `.clap` is collected, a folder walked.
fn visit(p: PathBuf, depth: usize, out: &mut Vec<PathBuf>, budget: &mut usize, keep: &dyn Fn(&Path) -> bool) {
    // `metadata` follows symlinks (plugins are often symlinked in); errors are skipped.
    let Ok(md) = std::fs::metadata(&p) else { return };
    if is_clap_path(&p) {
        if !links_back(&p) {
            collect(p, depth + 1, out, budget, keep);
        }
    } else if md.is_dir() && !(p.is_symlink() && !keep(&p)) {
        walk(&p, depth + 1, out, budget, keep);
    }
}

/// The loadable binary of a plugin: the file itself, or for a macOS bundle directory
/// `Contents/MacOS/<name>` (the executable named like the bundle, else the only/first file there).
pub fn bundle_executable(path: &Path) -> Option<PathBuf> {
    if path.is_file() {
        return Some(path.to_path_buf());
    }
    if !path.is_dir() {
        return None;
    }
    let macos = path.join("Contents").join("MacOS");
    if let Some(stem) = path.file_stem() {
        let p = macos.join(stem);
        if p.is_file() {
            return Some(p);
        }
    }
    let mut files: Vec<PathBuf> = std::fs::read_dir(&macos).ok()?.flatten().map(|e| e.path()).filter(|p| p.is_file()).take(64).collect();
    files.sort();
    files.into_iter().next()
}

/// Maps CLAP feature strings to a SoundCraft insert-menu category.
pub fn category_from_features<S: AsRef<str>>(features: &[S]) -> Category {
    let has = |names: &[&str]| features.iter().any(|f| names.iter().any(|n| f.as_ref().eq_ignore_ascii_case(n)));
    if has(&["instrument", "synthesizer", "sampler", "drum", "drum-machine"]) {
        Category::Instrument
    } else if has(&["equalizer", "filter"]) {
        Category::Eq
    } else if has(&["compressor", "limiter", "expander", "gate", "de-esser", "transient-shaper"]) {
        Category::Dynamics
    } else if has(&["reverb"]) {
        Category::Reverb
    } else if has(&["delay"]) {
        Category::Delay
    } else if has(&["chorus", "flanger", "phaser", "tremolo"]) {
        Category::Modulation
    } else if has(&["distortion"]) {
        Category::Harmonic
    } else if has(&["pitch-shifter", "pitch-correction"]) {
        Category::PitchShift
    } else {
        Category::Other
    }
}

/// True when the features mark an instrument (CLAP `instrument`).
pub fn is_instrument<S: AsRef<str>>(features: &[S]) -> bool {
    features.iter().any(|f| f.as_ref().eq_ignore_ascii_case("instrument"))
}

#[cfg(test)]
mod tests {
    /// A link in a folder to a folder `keep` refuses (outside an agent's roots) isn't walked; a link it accepts is.
    #[test]
    fn a_linked_folder_refused_by_the_check_is_not_walked() {
        let dir = std::env::temp_dir().join(format!("sc-clap-walk-link-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (inside, outside) = (dir.join("inside"), dir.join("outside"));
        std::fs::create_dir_all(&inside).unwrap();
        std::fs::create_dir_all(outside.join("deep")).unwrap();
        std::fs::write(outside.join("deep").join("Far.clap"), b"x").unwrap();
        let link = inside.join("linked");
        #[cfg(unix)]
        let made = std::os::unix::fs::symlink(&outside, &link).is_ok();
        // A junction needs no privilege on Windows, and std reads it as a link too.
        #[cfg(windows)]
        let made = std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(&link).arg(&outside).output().is_ok_and(|o| o.status.success());
        if made {
            let far = std::fs::canonicalize(&outside).unwrap();
            let found = find_bundles_within(std::slice::from_ref(&inside), |p| std::fs::canonicalize(p).map_or(true, |c| !c.starts_with(&far)));
            assert!(found.is_empty(), "the link out isn't followed: {found:?}");
            assert_eq!(find_bundles(std::slice::from_ref(&inside)).len(), 1, "without a check it is (plugins are often linked in)");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("soundcraft-clap-scan-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        // Created exclusively: a folder still there after the cleanup (someone else's) would
        // let a link inside it redirect the test's writes.
        std::fs::create_dir(&d).unwrap();
        d
    }

    #[test]
    fn finds_files_and_bundles_recursively_but_not_inside_bundles() {
        let d = tmp("find");
        std::fs::write(d.join("a.clap"), b"x").unwrap();
        std::fs::write(d.join("readme.txt"), b"x").unwrap();
        std::fs::create_dir_all(d.join("vendor/sub")).unwrap();
        std::fs::write(d.join("vendor/sub/B.CLAP"), b"x").unwrap();
        std::fs::create_dir_all(d.join("c.clap/Contents/MacOS")).unwrap();
        std::fs::write(d.join("c.clap/Contents/MacOS/c"), b"x").unwrap();
        std::fs::write(d.join("c.clap/Contents/inner.clap"), b"x").unwrap();
        let found = find_bundles(&[d.clone(), d.join("missing")]);
        let names: Vec<String> = found.iter().map(|p| p.strip_prefix(&d).unwrap().to_string_lossy().replace('\\', "/")).collect();
        assert_eq!(names, vec!["a.clap", "c.clap", "vendor/sub/B.CLAP"]);
        assert_eq!(bundle_executable(&d.join("c.clap")), Some(d.join("c.clap/Contents/MacOS/c")));
        assert_eq!(bundle_executable(&d.join("a.clap")), Some(d.join("a.clap")));
        assert_eq!(bundle_executable(&d.join("nope.clap")), None);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Linux packages put some plugins in a folder of the same name, with their resources next to them.
    #[test]
    fn a_plugin_in_a_folder_of_its_own_name_is_found() {
        let d = tmp("own-folder");
        std::fs::create_dir_all(d.join("Synth.clap/resources")).unwrap();
        std::fs::write(d.join("Synth.clap/Synth.clap"), b"x").unwrap();
        std::fs::create_dir_all(d.join("Broken.clap/Contents")).unwrap();
        let inner = d.join("Synth.clap/Synth.clap");
        assert_eq!(
            find_bundles(std::slice::from_ref(&d)),
            vec![d.join("Broken.clap"), inner.clone()],
            "a folder with nothing to load is still reported"
        );
        assert_eq!(find_bundles(&[d.join("Synth.clap")]), vec![inner], "also when the folder itself is named");
        assert_eq!(
            find_bundles_within(std::slice::from_ref(&d), |p| !p.ends_with("Synth.clap")),
            vec![d.join("Broken.clap"), d.join("Synth.clap")],
            "a refused folder is listed, not opened"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A link to its own folder, or one above it, would otherwise lead to the same plugin under ever longer names.
    #[cfg(unix)]
    #[test]
    fn a_link_back_to_its_own_folder_is_not_followed() {
        let d = tmp("own-folder-loop");
        std::fs::create_dir_all(d.join("Synth.clap/more")).unwrap();
        std::fs::write(d.join("Synth.clap/Synth.clap"), b"x").unwrap();
        std::os::unix::fs::symlink(".", d.join("Synth.clap/again.clap")).unwrap();
        std::os::unix::fs::symlink("../..", d.join("Synth.clap/more/up.clap")).unwrap();
        assert_eq!(find_bundles(std::slice::from_ref(&d)), vec![d.join("Synth.clap/Synth.clap")]);
        // Chosen as the folder to search, such a link is the only way there.
        std::fs::remove_dir_all(d.join("Synth.clap/more")).unwrap();
        let link = d.join("Synth.clap/again.clap");
        assert_eq!(find_bundles(std::slice::from_ref(&link)), vec![link.join("Synth.clap")]);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// The deepest folders searched are treated like the others, and a plugin file at that depth is found too.
    #[test]
    fn a_plugin_in_a_folder_of_its_name_is_found_as_deep_as_the_scan_goes() {
        for levels in [MAX_DEPTH - 1, MAX_DEPTH] {
            let d = tmp(&format!("deepest-{levels}"));
            let deep = (1..=levels).fold(d.clone(), |p, i| p.join(i.to_string())).join("Synth.clap");
            std::fs::create_dir_all(&deep).unwrap();
            std::fs::write(deep.join("Synth.clap"), b"x").unwrap();
            assert_eq!(find_bundles(std::slice::from_ref(&d)), vec![deep.join("Synth.clap")], "{levels} folders down");
            let _ = std::fs::remove_dir_all(&d);
        }
    }

    /// A broken `.clap` folder in a folder of that name doesn't hide a plugin further down in it.
    #[test]
    fn an_empty_clap_folder_inside_one_does_not_hide_a_deeper_plugin() {
        let d = tmp("empty-child");
        std::fs::create_dir_all(d.join("Pack.clap/Broken.clap")).unwrap();
        std::fs::create_dir_all(d.join("Pack.clap/vendor")).unwrap();
        std::fs::write(d.join("Pack.clap/vendor/Real.clap"), b"x").unwrap();
        assert_eq!(find_bundles(std::slice::from_ref(&d)), vec![d.join("Pack.clap/Broken.clap"), d.join("Pack.clap/vendor/Real.clap")]);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// The entries listed to look for the plugin in its folder count toward the scan's limit.
    #[test]
    fn listing_a_plugins_folder_uses_up_the_budget() {
        let d = tmp("listing-budget");
        std::fs::create_dir_all(d.join("Synth.clap/samples")).unwrap();
        std::fs::write(d.join("Synth.clap/Synth.clap"), b"x").unwrap();
        for i in 0..20 {
            std::fs::write(d.join("Synth.clap").join(format!("{i}.wav")), b"x").unwrap();
        }
        let (mut out, mut budget) = (Vec::new(), 1000);
        collect(d.join("Synth.clap"), 0, &mut out, &mut budget, &|_| true);
        assert_eq!(out, [d.join("Synth.clap/Synth.clap")]);
        assert!(budget <= 1000 - 22, "the folder's 22 entries are charged: {budget} left");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// The entries one scan may visit are shared by all search folders.
    #[test]
    fn a_plugins_own_samples_leave_the_scan_room_for_other_plugins() {
        let d = tmp("own-samples");
        let samples = d.join("a/Sampler.clap/samples");
        std::fs::create_dir_all(&samples).unwrap();
        for i in 0..20 {
            std::fs::write(samples.join(format!("{i}.wav")), b"x").unwrap();
        }
        std::fs::create_dir_all(d.join("b")).unwrap();
        for file in ["a/Sampler.clap/Sampler.clap", "b/Synth.clap"] {
            std::fs::write(d.join(file), b"x").unwrap();
        }
        let (mut out, mut budget) = (Vec::new(), 10);
        for dir in ["a", "b"] {
            walk(&d.join(dir), 0, &mut out, &mut budget, &|_| true);
        }
        assert_eq!(out, [d.join("a/Sampler.clap/Sampler.clap"), d.join("b/Synth.clap")]);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn bundle_executable_falls_back_to_first_file() {
        let d = tmp("exe");
        std::fs::create_dir_all(d.join("X.clap/Contents/MacOS")).unwrap();
        std::fs::write(d.join("X.clap/Contents/MacOS/other"), b"x").unwrap();
        assert_eq!(bundle_executable(&d.join("X.clap")), Some(d.join("X.clap/Contents/MacOS/other")));
        std::fs::create_dir_all(d.join("Empty.clap")).unwrap();
        assert_eq!(bundle_executable(&d.join("Empty.clap")), None);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn os_paths_cover_the_standard_locations() {
        let v = os_search_paths(Some("/home/u".into()), Some("C:/CPF".into()), Some("C:/LAD".into()));
        if cfg!(target_os = "macos") {
            assert_eq!(v, vec![PathBuf::from("/home/u/Library/Audio/Plug-Ins/CLAP"), PathBuf::from("/Library/Audio/Plug-Ins/CLAP")]);
        } else if cfg!(windows) {
            assert_eq!(v.len(), 2);
            assert!(v[0].ends_with("CLAP") && v[1].ends_with("CLAP"));
        } else {
            assert_eq!(v, vec![PathBuf::from("/home/u/.clap"), PathBuf::from("/usr/lib/clap"), PathBuf::from("/usr/local/lib/clap")]);
        }
        let env = |k: &str| match k {
            "HOME" => Some("/home/u".into()),
            "COMMONPROGRAMFILES" => Some("C:/CPF".into()),
            "LOCALAPPDATA" => Some("C:/LAD".into()),
            _ => None,
        };
        assert_eq!(search_paths(env, true), v);
    }

    /// The roots a scan reads: the system folders unless a test harness turned them off, and
    /// `CLAP_PATH` either way. No environment variable turns them off, so a debug app started from
    /// a shell that exported the old test switch still finds its plugins.
    #[test]
    fn only_the_harness_switch_leaves_out_the_system_folders() {
        let extra = std::env::join_paths(["/opt/clap-a", "/opt/clap-b"]).unwrap();
        let env = |k: &str| match k {
            "SOUNDCRAFT_NO_SYSTEM_PLUGINS" => Some("1".into()),
            "HOME" => Some("/home/u".into()),
            "COMMONPROGRAMFILES" => Some("C:/CPF".into()),
            "LOCALAPPDATA" => Some("C:/LAD".into()),
            "CLAP_PATH" => Some(extra.clone()),
            _ => None,
        };
        let only_path = vec![PathBuf::from("/opt/clap-a"), PathBuf::from("/opt/clap-b")];
        let system = os_search_paths(Some("/home/u".into()), Some("C:/CPF".into()), Some("C:/LAD".into()));
        assert!(!system.is_empty());
        assert_eq!(search_paths(env, true), [system, only_path.clone()].concat());
        assert_eq!(search_paths(env, false), only_path);
    }

    #[test]
    fn features_map_to_categories() {
        assert_eq!(category_from_features(&["audio-effect", "reverb", "stereo"]), Category::Reverb);
        assert_eq!(category_from_features(&["instrument", "synthesizer"]), Category::Instrument);
        assert_eq!(category_from_features(&["audio-effect", "Compressor"]), Category::Dynamics);
        assert_eq!(category_from_features(&["audio-effect", "equalizer"]), Category::Eq);
        assert_eq!(category_from_features(&["chorus"]), Category::Modulation);
        assert_eq!(category_from_features(&["distortion"]), Category::Harmonic);
        assert_eq!(category_from_features(&["pitch-shifter"]), Category::PitchShift);
        assert_eq!(category_from_features(&["delay"]), Category::Delay);
        assert_eq!(category_from_features::<&str>(&[]), Category::Other);
        assert!(is_instrument(&["instrument"]));
        assert!(!is_instrument(&["audio-effect"]));
    }
}
