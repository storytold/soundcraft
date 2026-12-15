//! The folders automation may read and write.
//!
//! `soundcraft-cli mcp --automation-read-root <dir> --automation-write-root <dir>` confines the
//! files an agent's commands reach; each flag may be given more than once (#874). [`AutomationRoots`]
//! holds the folders of each kind. While they are in force, every path a command reads goes through
//! [`check_read`] and every path it writes through [`check_write`]:
//!
//! - The path is made absolute against the working directory, as the file system reads it. Its
//!   links are followed: for a file that doesn't exist yet, the links of its nearest existing
//!   folder, the rest of the path being plain names (`..` below a missing folder is refused, and so
//!   is a link that leads nowhere).
//! - The result must lie inside one of the roots of its kind, compared by whole components
//!   (`/work2` isn't inside `/work`), by the case the disk stores (links are resolved first, so a
//!   differently cased spelling of a root still lands inside it).
//! - Read and write access are separate: a root given alone grants only its own kind of access.
//! - On Windows, a path on another computer (`\\host\share\…`) or a device path (`\\.\…`) is
//!   refused from its text, before anything looks it up: looking up a network path connects to
//!   that computer. A share reached through a mapped drive letter is a local path here.
//!
//! Roots are in force on a thread inside [`confine`], and in the whole process after
//! [`confine_process`] (`soundcraft-cli mcp`), except inside [`unconfined`]. Without roots
//! nothing is checked.
//!
//! A path is checked, then opened: a process that can change the folders in between (swapping in
//! a link) can still win that race. The roots keep an agent to the files it was given; they don't
//! guard against other programs on the computer.

use std::cell::RefCell;
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, OnceLock};

/// Read access or write access.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    Read,
    Write,
}

/// The folders automation may read and write; a kind with no root grants no access of its kind.
#[derive(Clone, Debug)]
pub struct AutomationRoots {
    read: Vec<Root>,
    write: Vec<Root>,
    /// Folders nothing may be written in, even inside a write root ([`AutomationRoots::denying_writes_in`]).
    no_write: Vec<PathBuf>,
    /// [`AutomationRoots::local`]: no folders compared, only paths on another computer refused.
    local: bool,
}

#[derive(Clone, Debug)]
struct Root {
    /// The folder made absolute, links followed: what paths are compared with.
    resolved: PathBuf,
    /// The same without Windows' `\\?\` prefix, for people.
    shown: PathBuf,
}

/// A root [`AutomationRoots::new`] can't open: missing, unreadable, or not a folder.
#[derive(Debug, thiserror::Error)]
#[error("cannot open the automation {} root `{}`: {source}", kind(.access), .path.display())]
pub struct RootError {
    access: Access,
    path: PathBuf,
    source: std::io::Error,
}

fn kind(access: &Access) -> &'static str {
    match access {
        Access::Read => "read",
        Access::Write => "write",
    }
}

impl Root {
    /// The folder at `path`, which must exist. On Windows a folder on another computer or a device
    /// path is refused from its text, as every path checked against the roots is ([`resolve`]): a
    /// root no path inside could be read by would only look granted.
    fn open(path: &Path, access: Access) -> Result<Self, RootError> {
        let refused = |e: String| RootError { access, path: path.to_owned(), source: std::io::Error::new(std::io::ErrorKind::InvalidInput, e) };
        if cfg!(windows) {
            refuse_remote(path, path).map_err(refused)?;
            if let Ok(absolute) = std::path::absolute(path) {
                refuse_remote(&absolute, path).map_err(refused)?;
            }
        }
        let resolved = std::fs::canonicalize(path)
            .and_then(|p| if p.is_dir() { Ok(p) } else { Err(std::io::ErrorKind::NotADirectory.into()) })
            .map_err(|source| RootError { access, path: path.to_owned(), source })?;
        Ok(Self { shown: plain(resolved.clone()), resolved })
    }
}

impl AutomationRoots {
    /// The roots `read` and `write`, which must be existing folders (one given twice counts once);
    /// `None` when neither kind has any (nothing is confined then).
    pub fn new(read: &[&Path], write: &[&Path]) -> Result<Option<Arc<Self>>, RootError> {
        if read.is_empty() && write.is_empty() {
            return Ok(None);
        }
        let open = |paths: &[&Path], access: Access| -> Result<Vec<Root>, RootError> {
            let mut roots: Vec<Root> = Vec::with_capacity(paths.len());
            for path in paths {
                let root = Root::open(path, access)?;
                if !roots.iter().any(|r| r.resolved == root.resolved) {
                    roots.push(root);
                }
            }
            Ok(roots)
        };
        Ok(Some(Arc::new(Self { read: open(read, Access::Read)?, write: open(write, Access::Write)?, no_write: Vec::new(), local: false })))
    }

    /// Roots that grant nothing: every read and every write is refused. An agent whose folders
    /// couldn't be opened gets these, never no roots at all (which would grant everything).
    pub fn none() -> Arc<Self> {
        Arc::new(Self { read: Vec::new(), write: Vec::new(), no_write: Vec::new(), local: false })
    }

    /// Every path on this computer, read and written alike; on Windows a path on another computer
    /// or a device path is refused from its text, before anything looks it up (looking up a
    /// network path connects to that computer). What a request on the person's own control
    /// channel (`--control`) runs under: unconfined, but never reaching out to another computer.
    pub fn local() -> Arc<Self> {
        Arc::new(Self { read: Vec::new(), write: Vec::new(), no_write: Vec::new(), local: true })
    }

    /// These roots, with nothing writable inside `dir` (the app's settings folder: the agent
    /// settings that choose these roots, the agent token), even when a write root holds it. The
    /// app's own writes there run [`unconfined`]. Where that folder's real path can't be found,
    /// nothing is writable.
    pub fn denying_writes_in(roots: &Arc<Self>, dir: &Path) -> Arc<Self> {
        let mut next = Self::clone(roots);
        // A folder that doesn't exist yet is compared as it would be once made. The app's own
        // folder, not a path an agent gave, so it is looked up even on another computer (a
        // roaming profile on a share, which the app reads its settings from anyway): its real
        // path then matches the same folder reached through a mapped drive inside a write root.
        // Where its real path can't be found, no write could be told apart from one in there
        // under another spelling: nothing is writable then.
        match std::path::absolute(dir).ok().and_then(|absolute| nearest_canonical(dir, &absolute).ok()) {
            Some(resolved) => next.no_write.push(resolved),
            None => next.write.clear(),
        }
        Arc::new(next)
    }

    /// Whether these are [`AutomationRoots::local`]: no agent folders, only the person's own
    /// channel's refusal of other computers.
    pub fn is_local(&self) -> bool {
        self.local
    }

    /// The folders files may be read from, as people read them (absolute, links followed).
    pub fn read_folders(&self) -> impl Iterator<Item = &Path> {
        self.read.iter().map(|r| r.shown.as_path())
    }

    /// The folders files may be written to, as people read them (absolute, links followed).
    pub fn write_folders(&self) -> impl Iterator<Item = &Path> {
        self.write.iter().map(|r| r.shown.as_path())
    }

    /// The roots for people: `read A, B; write C` (`none` for a kind without any).
    pub fn describe(&self) -> String {
        if self.local {
            return "anywhere on this computer".to_string();
        }
        let list = |roots: &[Root]| {
            if roots.is_empty() {
                return "none".to_string();
            }
            roots.iter().map(|r| r.shown.display().to_string()).collect::<Vec<_>>().join(", ")
        };
        format!("read {}; write {}", list(&self.read), list(&self.write))
    }

    /// May the file or folder at `path` be read (or written)? It must lie inside one of the roots
    /// of that kind. `Err` says why not.
    pub fn check(&self, path: impl AsRef<Path>, access: Access) -> Result<(), String> {
        self.check_as(path.as_ref(), access, Given::Text)
    }

    /// [`AutomationRoots::check`] for a path `std::fs::canonicalize` returned for a path that
    /// passed it: on Windows a file on a mapped drive comes back as `\\?\UNC\host\share\…`, which
    /// isn't refused from its text here (the person's mapped drive led there). It must still lie
    /// inside a root, as the mapped drive's root does.
    pub fn check_canonical(&self, path: impl AsRef<Path>, access: Access) -> Result<(), String> {
        self.check_as(path.as_ref(), access, Given::Canonical)
    }

    fn check_as(&self, path: &Path, access: Access, given: Given) -> Result<(), String> {
        let shown_path = path.display();
        if self.local {
            if cfg!(windows) && !mapped(path, given) {
                refuse_remote(path, path)?;
                // Lexical on Windows, like the check in `resolve_as`.
                if let Ok(absolute) = std::path::absolute(path) {
                    refuse_remote(&absolute, path)?;
                }
            }
            return Ok(());
        }
        let roots = match access {
            Access::Read => &self.read,
            Access::Write => &self.write,
        };
        if roots.is_empty() {
            return match access {
                Access::Read => Err(format!("automation filesystem access is not granted: read authority is absent: {shown_path}")),
                Access::Write => Err(format!("automation filesystem access is not granted: write authority is absent: {shown_path}")),
            };
        }
        let resolved = resolve_as(path, given)?;
        if access == Access::Write && self.no_write.iter().any(|dir| inside(&resolved, dir)) {
            return Err(format!("automation path rejected: inside the app's settings folder, which holds the agent settings: {shown_path}"));
        }
        if roots.iter().any(|r| inside(&resolved, &r.resolved)) {
            return Ok(());
        }
        let shown: Vec<String> = roots.iter().map(|r| r.shown.display().to_string()).collect();
        match (shown.as_slice(), access) {
            ([root], Access::Read) => Err(format!("automation path rejected: outside the read root {root}: {shown_path}")),
            ([root], Access::Write) => Err(format!("automation path rejected: outside the write root {root}: {shown_path}")),
            (_, Access::Read) => Err(format!("automation path rejected: outside the read roots {}: {shown_path}", shown.join(", "))),
            (_, Access::Write) => Err(format!("automation path rejected: outside the write roots {}: {shown_path}", shown.join(", "))),
        }
    }
}

/// Where the roots are in force on a thread ([`confine`], [`unconfined`]).
#[derive(Clone, Debug)]
enum Scope {
    Confined(Arc<AutomationRoots>),
    Unconfined,
}

thread_local! {
    /// This thread's scope; `None`: the process's roots ([`confine_process`]).
    static SCOPE: RefCell<Option<Scope>> = const { RefCell::new(None) };
}

/// The roots in force in every thread outside [`confine`] and [`unconfined`].
static PROCESS: OnceLock<Arc<AutomationRoots>> = OnceLock::new();

/// Put `roots` in force in the whole process, for good. `false` when roots were in force already
/// (they stay as they were).
pub fn confine_process(roots: Arc<AutomationRoots>) -> bool {
    PROCESS.set(roots).is_ok()
}

/// Puts the scope it replaced back when dropped (also when `f` panics).
struct Restore(Option<Scope>);

impl Drop for Restore {
    fn drop(&mut self) {
        let previous = self.0.take();
        SCOPE.with(|s| *s.borrow_mut() = previous);
    }
}

fn with_scope<T>(scope: Option<Scope>, f: impl FnOnce() -> T) -> T {
    let _restore = Restore(SCOPE.with(|s| s.replace(scope)));
    f()
}

/// Run `f` with `roots` in force on this thread (`None`: as things stand).
pub fn confine<T>(roots: Option<&Arc<AutomationRoots>>, f: impl FnOnce() -> T) -> T {
    match roots {
        Some(r) => with_scope(Some(Scope::Confined(r.clone())), f),
        None => f(),
    }
}

/// Run `f` with no roots in force on this thread: what the person at the keyboard does, and the
/// app's own folders.
pub fn unconfined<T>(f: impl FnOnce() -> T) -> T {
    with_scope(Some(Scope::Unconfined), f)
}

/// The roots in force on this thread, if any.
pub fn current() -> Option<Arc<AutomationRoots>> {
    match SCOPE.with(|s| s.borrow().clone()) {
        Some(Scope::Confined(r)) => Some(r),
        Some(Scope::Unconfined) => None,
        None => PROCESS.get().cloned(),
    }
}

/// `path` without Windows' `\\?\` prefix (which `canonicalize` adds), for people to read.
fn plain(path: PathBuf) -> PathBuf {
    if !cfg!(windows) {
        return path;
    }
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    match text.strip_prefix(r"\\?\") {
        Some(rest) => PathBuf::from(rest),
        None => path,
    }
}

/// May `path` be read here? Always, without roots in force.
pub fn check_read(path: impl AsRef<Path>) -> Result<(), String> {
    current().map_or(Ok(()), |r| r.check(path.as_ref(), Access::Read))
}

/// May `path`, which `std::fs::canonicalize` returned for a path that passed [`check_read`], be
/// read here? Its mapped drive's share prefix isn't refused from its text
/// ([`AutomationRoots::check_canonical`]). Always, without roots in force.
pub fn check_read_canonical(path: impl AsRef<Path>) -> Result<(), String> {
    current().map_or(Ok(()), |r| r.check_canonical(path.as_ref(), Access::Read))
}

/// `Err` when `path`, read as text, names a file on another computer or a device (on Windows;
/// elsewhere such paths name local files), whether or not roots are in force. For paths taken from
/// a file's contents, such as an AAF locator: refused before anything looks them up.
pub fn refuse_network_and_device(path: &Path) -> Result<(), String> {
    if cfg!(windows) {
        refuse_remote(path, path)?;
        if let Ok(absolute) = std::path::absolute(path) {
            refuse_remote(&absolute, path)?;
        }
    }
    Ok(())
}

/// May `path` be written here? Always, without roots in force.
pub fn check_write(path: impl AsRef<Path>) -> Result<(), String> {
    current().map_or(Ok(()), |r| r.check(path.as_ref(), Access::Write))
}

/// Where a path to check came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Given {
    /// Text from a request: a path on another computer is refused from it.
    Text,
    /// What `std::fs::canonicalize` returned for a checked path: `\\?\UNC\…` is a mapped drive.
    Canonical,
}

/// Is `path` the real path of a file on a mapped drive (`\\?\UNC\…` from `canonicalize`)?
fn mapped(path: &Path, given: Given) -> bool {
    given == Given::Canonical && path.to_string_lossy().starts_with(r"\\?\UNC\")
}

/// `path` made absolute with its links followed; for a path that doesn't exist (yet), its nearest
/// existing folder's links followed and the rest appended.
fn resolve_as(path: &Path, given: Given) -> Result<PathBuf, String> {
    if path.as_os_str().is_empty() {
        return Err("automation path rejected: path is empty".into());
    }
    // Checked as given: making `…\NUL` absolute gives the device path `\\.\NUL` on Windows.
    if cfg!(windows) && path.components().any(|c| matches!(c, Component::Normal(n) if is_device_name(&n.to_string_lossy()))) {
        return Err(format!("automation path rejected: reserved device names are not allowed: {}", path.display()));
    }
    let mapped = mapped(path, given);
    // Before anything below touches the file system: on Windows, looking up a path on another
    // computer opens a connection to it, which sends the user's sign-in response there.
    if cfg!(windows) && !mapped {
        refuse_remote(path, path)?;
    }
    // Lexical on Windows (no file system call), so the result is checked the same way: a relative
    // path made absolute against a working directory on a share lands on that share.
    let absolute = std::path::absolute(path).map_err(|e| format!("automation path rejected: cannot resolve {}: {e}", path.display()))?;
    if cfg!(windows) && !mapped {
        refuse_remote(&absolute, path)?;
    }
    nearest_canonical(path, &absolute)
}

/// `absolute` with its links followed; for a path that doesn't exist (yet), its nearest existing
/// folder's links followed and the rest appended. `path` is the path as given, for messages.
fn nearest_canonical(path: &Path, absolute: &Path) -> Result<PathBuf, String> {
    // The names below the nearest existing folder, last first.
    let mut missing: Vec<OsString> = vec![];
    let mut at = absolute;
    loop {
        match std::fs::canonicalize(at) {
            Ok(mut found) => {
                found.extend(missing.iter().rev());
                return Ok(found);
            }
            Err(e) => match std::fs::symlink_metadata(at) {
                Ok(m) if m.file_type().is_symlink() => {
                    return Err(format!("automation path rejected: a link that leads nowhere: {}", path.display()));
                }
                // There, yet its real path can't be had (no permission): nothing to compare.
                Ok(_) => return Err(format!("automation path rejected: cannot resolve {}: {e}", path.display())),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(format!("automation path rejected: cannot resolve {}: {e}", path.display())),
            },
        }
        let parent = at.parent();
        match (at.components().next_back(), parent) {
            (Some(Component::Normal(name)), Some(parent)) => {
                missing.push(name.to_os_string());
                at = parent;
            }
            (Some(Component::ParentDir), _) => {
                return Err(format!("automation path rejected: parent traversal below a folder that doesn't exist: {}", path.display()));
            }
            // Down to the root (or drive) and it doesn't exist either.
            _ => {
                let e = std::io::Error::from(std::io::ErrorKind::NotFound);
                return Err(format!("automation path rejected: cannot resolve {}: {e}", path.display()));
            }
        }
    }
}

/// `Err` when `path` names another computer (`\\host\share`, `//host/share`, `\\?\UNC\…`) or a
/// device or object-manager path (`\\.\…`, `\\?\GLOBALROOT\…`, `\??\…`), read from its text
/// alone, by Windows' rules; `shown` is the path as given, for the message. A local verbatim path
/// (`\\?\C:\…`) passes. A network folder reached through a mapped drive letter passes too: the
/// person mapped it, and its links resolve to the same share as a root on that drive. Any other
/// path that starts with two separators is refused whatever the classifier makes of it, so a share
/// path it calls invalid (a stream name, `\\host\share\a.wav:s`) is never looked up either.
fn refuse_remote(path: &Path, shown: &Path) -> Result<(), String> {
    let text = path.to_string_lossy();
    let network = || Err(format!("automation path rejected: paths on another computer are not allowed: {}", shown.display()));
    match craft_docpath::classify(&text) {
        craft_docpath::PathKind::Network => network(),
        craft_docpath::PathKind::Device => Err(format!("automation path rejected: device paths are not allowed: {}", shown.display())),
        _ if starts_like_a_share(&text) && !is_local_verbatim(&text) => network(),
        _ => Ok(()),
    }
}

/// Two separators first (`\\…`, `//…`, mixed): Windows reads that as a share or a device.
fn starts_like_a_share(text: &str) -> bool {
    let mut chars = text.chars();
    chars.next().is_some_and(|c| c == '\\' || c == '/') && chars.next().is_some_and(|c| c == '\\' || c == '/')
}

/// `\\?\C:\…`: a verbatim path on a drive letter of this computer.
fn is_local_verbatim(text: &str) -> bool {
    let b = text.as_bytes();
    b.len() >= 6 && &b[..4] == br"\\?\" && b[4].is_ascii_alphabetic() && b[5] == b':'
}

/// Is `path` (resolved) `root` or inside it, component by component? Both come from
/// `canonicalize`, which gives the name's case as the disk stores it, so equal means the same
/// folder; folding case would equate two folders on a case-sensitive Windows directory.
fn inside(path: &Path, root: &Path) -> bool {
    let mut path = path.components();
    root.components().all(|r| path.next().is_some_and(|p| p == r))
}

/// A Windows device name (`CON`, `NUL`, `COM1`… also with an extension), which names no file.
fn is_device_name(component: &str) -> bool {
    let stem = component.split('.').next().unwrap_or(component).trim_end_matches(' ').to_ascii_uppercase();
    let numbered = |prefix: &str| stem.strip_prefix(prefix).is_some_and(|n| matches!(n, "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9"));
    matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CLOCK$" | "CONIN$" | "CONOUT$") || numbered("COM") || numbered("LPT")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh folder holding `in` (read root), `out` (write root) and `outside`.
    fn folders(name: &str) -> (PathBuf, Arc<AutomationRoots>) {
        let base = std::env::temp_dir().join(format!("sc-file-access-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        for d in ["in/sub", "out", "outside", "in2"] {
            std::fs::create_dir_all(base.join(d)).unwrap();
        }
        std::fs::write(base.join("in/a.scraft"), "x").unwrap();
        std::fs::write(base.join("outside/secret.scraft"), "x").unwrap();
        let roots = AutomationRoots::new(&[&base.join("in")], &[&base.join("out")]).unwrap().unwrap();
        (base, roots)
    }

    fn s(p: PathBuf) -> String {
        p.to_string_lossy().into_owned()
    }

    #[test]
    fn paths_inside_the_roots_pass_and_others_dont() {
        let (base, roots) = folders("inside");
        assert_eq!(roots.check(s(base.join("in/a.scraft")), Access::Read), Ok(()));
        assert_eq!(roots.check(s(base.join("in")), Access::Read), Ok(()), "the root itself");
        assert_eq!(roots.check(s(base.join("in/sub/new.scraft")), Access::Read), Ok(()), "missing files are checked by their folder");
        assert_eq!(roots.check(s(base.join("out/new/deeper/x.wav")), Access::Write), Ok(()), "and by their nearest folder");
        let e = roots.check(s(base.join("outside/secret.scraft")), Access::Read).unwrap_err();
        assert!(e.starts_with("automation path rejected: outside the read root"), "{e}");
        // Read and write access are separate.
        let e = roots.check(s(base.join("in/a.scraft")), Access::Write).unwrap_err();
        assert!(e.contains("outside the write root"), "{e}");
        assert!(roots.check(s(base.join("out/x.wav")), Access::Read).unwrap_err().contains("outside the read root"));
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn a_sibling_with_the_same_prefix_is_outside() {
        let (base, roots) = folders("prefix");
        std::fs::write(base.join("in2/b.scraft"), "x").unwrap();
        assert!(roots.check(s(base.join("in2/b.scraft")), Access::Read).is_err(), "in2 is not inside in");
        assert!(roots.check(format!("{}2/c.scraft", s(base.join("in"))), Access::Read).is_err());
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn parent_traversal_is_resolved_or_refused() {
        let (base, roots) = folders("dotdot");
        let sep = std::path::MAIN_SEPARATOR;
        let up = format!("{}{sep}..{sep}outside{sep}secret.scraft", s(base.join("in")));
        assert!(roots.check(up, Access::Read).unwrap_err().contains("outside the read root"), "`..` out of the root");
        let back = format!("{}{sep}..{sep}a.scraft", s(base.join("in/sub")));
        assert_eq!(roots.check(back, Access::Read), Ok(()), "`..` that stays inside");
        let missing = format!("{}{sep}nope{sep}..{sep}..{sep}outside{sep}x.scraft", s(base.join("out")));
        let e = roots.check(missing, Access::Write).unwrap_err();
        // Windows resolves `..` by name first (so does opening the file there): then it's outside.
        assert!(e.contains("parent traversal below a folder that doesn't exist") || e.contains("outside the write root"), "{e}");
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn relative_paths_resolve_against_the_working_directory() {
        let (base, roots) = folders("relative");
        // The tests' working directory is the crate's folder: not inside the roots.
        assert!(roots.check("a.scraft", Access::Read).unwrap_err().contains("outside the read root"));
        assert!(roots.check("", Access::Read).unwrap_err().contains("path is empty"));
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn a_missing_root_is_an_error_and_none_is_no_confinement() {
        let (base, _) = folders("missing");
        let e = AutomationRoots::new(&[&base.join("nope")], &[]).unwrap_err().to_string();
        assert!(e.starts_with("cannot open the automation read root"), "{e}");
        let e = AutomationRoots::new(&[], &[&base.join("in/a.scraft")]).unwrap_err().to_string();
        assert!(
            e.starts_with("cannot open the automation write root")
                && e.ends_with(&std::io::Error::from(std::io::ErrorKind::NotADirectory).to_string()),
            "{e}"
        );
        assert!(AutomationRoots::new(&[Path::new("")], &[]).unwrap_err().to_string().starts_with("cannot open the automation read root ``"));
        assert!(AutomationRoots::new(&[], &[]).unwrap().is_none());
        // One root alone grants only its own access.
        let read_only = AutomationRoots::new(&[&base.join("in")], &[]).unwrap().unwrap();
        let e = read_only.check(s(base.join("in/x.scraft")), Access::Write).unwrap_err();
        assert!(e.contains("write authority is absent"), "{e}");
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn links_are_followed_before_comparing() {
        let (base, roots) = folders("links");
        #[cfg(unix)]
        let made = |target: &Path, link: &Path| std::os::unix::fs::symlink(target, link).is_ok();
        #[cfg(windows)]
        let made = |target: &Path, link: &Path| {
            let made =
                if target.is_dir() { std::os::windows::fs::symlink_dir(target, link) } else { std::os::windows::fs::symlink_file(target, link) };
            made.is_ok()
        };
        #[cfg(not(any(unix, windows)))]
        let made = |_: &Path, _: &Path| false;
        // Windows needs Developer Mode or elevation to make links: nothing to test without them.
        if !made(&base.join("outside/secret.scraft"), &base.join("in/leak.scraft")) {
            eprintln!("skipped: symbolic links can't be made here");
            let _ = std::fs::remove_dir_all(base);
            return;
        }
        assert!(roots.check(s(base.join("in/leak.scraft")), Access::Read).unwrap_err().contains("outside the read root"), "a file link out");
        assert!(made(&base.join("outside"), &base.join("out/away")));
        let e = roots.check(s(base.join("out/away/new.wav")), Access::Write).unwrap_err();
        assert!(e.contains("outside the write root"), "a folder link out: {e}");
        assert!(made(&base.join("outside/gone.scraft"), &base.join("out/dangling.wav")));
        let e = roots.check(s(base.join("out/dangling.wav")), Access::Write).unwrap_err();
        assert!(e.contains("a link that leads nowhere"), "writing would create the file outside: {e}");
        // A link to a folder inside the root stays inside.
        assert!(made(&base.join("in/sub"), &base.join("in/alias")));
        assert_eq!(roots.check(s(base.join("in/alias/x.scraft")), Access::Read), Ok(()));
        // A root given through a link is the folder it leads to.
        assert!(made(&base.join("in"), &base.join("in-link")));
        let linked = AutomationRoots::new(&[&base.join("in-link")], &[]).unwrap().unwrap();
        assert_eq!(linked.check(s(base.join("in/a.scraft")), Access::Read), Ok(()));
        let _ = std::fs::remove_dir_all(base);
    }

    /// #874: several roots of a kind: a path inside any of them passes, one inside none is refused
    /// naming them all, and read and write stay separate.
    #[test]
    fn several_roots_of_a_kind_each_grant_their_access() {
        let (base, _) = folders("several");
        std::fs::create_dir_all(base.join("out2")).unwrap();
        std::fs::write(base.join("in2/b.scraft"), "x").unwrap();
        std::fs::write(base.join("parent.scraft"), "x").unwrap();
        let roots = AutomationRoots::new(&[&base.join("in"), &base.join("in2")], &[&base.join("out"), &base.join("out2")]).unwrap().unwrap();
        assert_eq!(roots.check(s(base.join("in/a.scraft")), Access::Read), Ok(()));
        assert_eq!(roots.check(s(base.join("in2/b.scraft")), Access::Read), Ok(()));
        let e = roots.check(s(base.join("outside/secret.scraft")), Access::Read).unwrap_err();
        assert!(e.starts_with("automation path rejected: outside the read roots ") && e.contains(", "), "{e}");
        // Two sibling roots don't make their parent a root.
        assert!(roots.check(s(base.join("parent.scraft")), Access::Read).unwrap_err().contains("outside the read roots"));
        assert!(roots.check(s(base.clone()), Access::Read).is_err());
        assert_eq!(roots.check(s(base.join("out/x.wav")), Access::Write), Ok(()));
        assert_eq!(roots.check(s(base.join("out2/new/x.wav")), Access::Write), Ok(()));
        assert!(roots.check(s(base.join("outside/x.wav")), Access::Write).unwrap_err().contains("outside the write roots"));
        assert!(roots.check(s(base.join("x.wav")), Access::Write).is_err());
        assert!(roots.check(s(base.join("in2/b.scraft")), Access::Write).is_err());
        assert!(roots.check(s(base.join("out2/x.wav")), Access::Read).is_err());
        // `..` out of one root is outside, also when it lands next to another root.
        let sep = std::path::MAIN_SEPARATOR;
        let up = format!("{}{sep}..{sep}outside{sep}secret.scraft", s(base.join("in2")));
        assert!(roots.check(up, Access::Read).is_err());
        // `..` from one root into another stays inside.
        let across = format!("{}{sep}..{sep}in{sep}a.scraft", s(base.join("in2")));
        assert_eq!(roots.check(across, Access::Read), Ok(()));
        // A folder given twice (here once through `..`) counts once.
        let twice = AutomationRoots::new(&[&base.join("in"), &base.join("in/sub/..")], &[]).unwrap().unwrap();
        assert!(!twice.describe().contains(", ") && twice.describe().ends_with("; write none"), "{}", twice.describe());
        // A missing folder among several is an error.
        let e = AutomationRoots::new(&[&base.join("in"), &base.join("nope")], &[]).unwrap_err().to_string();
        assert!(e.starts_with("cannot open the automation read root"), "{e}");
        let _ = std::fs::remove_dir_all(base);
    }

    /// A link inside one root that leads into another root of the same kind stays inside; one that
    /// leads out of all of them is outside.
    #[cfg(unix)]
    #[test]
    fn links_between_several_roots() {
        let (base, _) = folders("several-links");
        std::fs::write(base.join("in2/b.scraft"), "x").unwrap();
        std::os::unix::fs::symlink(base.join("in2/b.scraft"), base.join("in/to-in2.scraft")).unwrap();
        std::os::unix::fs::symlink(base.join("outside/secret.scraft"), base.join("in2/leak.scraft")).unwrap();
        std::os::unix::fs::symlink(&base, base.join("in2/up")).unwrap();
        let roots = AutomationRoots::new(&[&base.join("in"), &base.join("in2")], &[]).unwrap().unwrap();
        assert_eq!(roots.check(s(base.join("in/to-in2.scraft")), Access::Read), Ok(()));
        assert!(roots.check(s(base.join("in2/leak.scraft")), Access::Read).unwrap_err().contains("outside the read roots"));
        assert!(roots.check(s(base.join("in2/up/outside/secret.scraft")), Access::Read).unwrap_err().contains("outside the read roots"));
        let _ = std::fs::remove_dir_all(base);
    }

    #[cfg(windows)]
    #[test]
    fn windows_resolves_case_and_refuses_devices() {
        let (base, roots) = folders("case");
        let upper = s(base.join("IN/a.scraft"));
        assert_eq!(roots.check(&upper, Access::Read), Ok(()), "{upper}");
        assert_eq!(roots.check(s(base.join("In/Sub/New.scraft")), Access::Read), Ok(()));
        let e = roots.check(s(base.join("out/NUL")), Access::Write).unwrap_err();
        assert!(e.contains("reserved device names"), "{e}");
        assert!(roots.check(s(base.join("out/com1.txt")), Access::Write).is_err());
        assert_eq!(roots.check(s(base.join("out/console.txt")), Access::Write), Ok(()));
        let _ = std::fs::remove_dir_all(base);
    }

    /// On a case-sensitive Windows directory `Work` and `work` are two folders: a root on one
    /// doesn't grant the other, while a differently cased spelling of a name that is the same
    /// folder (the ordinary, case-insensitive directories) is still accepted. Skipped, with a
    /// note, where `fsutil` can't switch a directory to case-sensitive (it needs rights and the
    /// NTFS volume's support).
    #[cfg(windows)]
    #[test]
    fn windows_case_sensitive_directory_keeps_case_equal_folders_apart() {
        let (base, _) = folders("case-sensitive");
        let cs = base.join("cs");
        std::fs::create_dir_all(&cs).unwrap();
        let switched = std::process::Command::new("fsutil")
            .args(["file", "setCaseSensitiveInfo"])
            .arg(&cs)
            .arg("enable")
            .output()
            .is_ok_and(|o| o.status.success());
        if !switched {
            eprintln!("skipped: cannot make {} case-sensitive", cs.display());
            let _ = std::fs::remove_dir_all(base);
            return;
        }
        for d in ["Work/sub", "work"] {
            std::fs::create_dir_all(cs.join(d)).unwrap();
        }
        std::fs::write(cs.join("Work/a.scraft"), "x").unwrap();
        std::fs::write(cs.join("work/secret.scraft"), "x").unwrap();
        let roots = AutomationRoots::new(&[&cs.join("Work")], &[&cs.join("Work")]).unwrap().unwrap();
        for access in [Access::Read, Access::Write] {
            assert_eq!(roots.check(s(cs.join("Work/a.scraft")), access), Ok(()));
            assert_eq!(roots.check(s(cs.join("Work/sub/New.scraft")), access), Ok(()));
            // The other folder exists, and so does a name no folder has: both are outside.
            for outside in ["work/secret.scraft", "work/new.scraft", "WORK/new.scraft"] {
                let e = roots.check(s(cs.join(outside)), access).unwrap_err();
                assert!(e.contains("outside the"), "{outside}: {e}");
            }
        }
        // A root on the lower-case folder grants that one only.
        let lower = AutomationRoots::new(&[&cs.join("work")], &[]).unwrap().unwrap();
        assert_eq!(lower.check(s(cs.join("work/secret.scraft")), Access::Read), Ok(()));
        assert!(lower.check(s(cs.join("Work/a.scraft")), Access::Read).is_err());
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn scopes_nest_and_stay_on_their_thread() {
        let (base, roots) = folders("scopes");
        let outside = s(base.join("outside/secret.scraft"));
        assert_eq!(check_read(&outside), Ok(()), "nothing is confined by default");
        confine(Some(&roots), || {
            assert!(check_read(&outside).is_err());
            assert_eq!(unconfined(|| check_read(&outside)), Ok(()));
            assert!(check_read(&outside).is_err(), "restored after unconfined");
            let o = outside.clone();
            let there = std::thread::spawn(move || check_read(&o).is_ok()).join().unwrap();
            assert!(there, "another thread is not confined by this thread's scope");
        });
        assert_eq!(check_read(&outside), Ok(()), "restored after confine");
        let r = std::panic::catch_unwind(|| confine(Some(&roots), || panic!("boom")));
        assert!(r.is_err());
        assert_eq!(check_read(&outside), Ok(()), "restored after a panic");
        assert_eq!(confine(None, || check_read(&outside)), Ok(()));
        let _ = std::fs::remove_dir_all(base);
    }

    /// Read from the text alone, on every platform (the check runs on Windows only).
    #[test]
    fn remote_and_device_paths_are_refused_lexically() {
        for remote in [r"\\host\share\a.wav", "//host/share/a.wav", r"\\?\UNC\host\share\a.wav", r"\\host\share"] {
            let e = refuse_remote(Path::new(remote), Path::new(remote)).unwrap_err();
            assert!(e.contains("another computer"), "{remote}: {e}");
        }
        for device in [r"\\.\C:\a.wav", r"\\?\GLOBALROOT\Device\Mup\host\share\a.wav", r"\??\UNC\host\share\a.wav", r"\\.\pipe\x"] {
            let e = refuse_remote(Path::new(device), Path::new(device)).unwrap_err();
            assert!(e.contains("device paths"), "{device}: {e}");
        }
        // Paths the classifier calls invalid (a stream name) are still refused when they start
        // like a share.
        for remote in [r"\\host\share\a.wav:stream", "//host/share/a.wav:stream", r"\/host\share\a.wav:s", r"\\?\UNC\host\share\a.wav:s"] {
            let e = refuse_remote(Path::new(remote), Path::new(remote)).unwrap_err();
            assert!(e.contains("another computer"), "{remote}: {e}");
        }
        for local in [r"C:\work\a.wav", r"\\?\C:\work\a.wav", r"\\?\C:\work\a.wav:stream", r"work\a.wav", "/home/me/a.wav", "a.wav", r"\work\a.wav"] {
            assert_eq!(refuse_remote(Path::new(local), Path::new(local)), Ok(()), "{local}");
        }
    }

    /// A path on another computer is refused before it is looked up, with the reason, never with
    /// the error a lookup gives ("cannot resolve"). `127.0.0.1` is this computer: the test reaches
    /// no other host even where the check is missing.
    #[cfg(windows)]
    #[test]
    fn windows_refuses_network_paths_before_looking_them_up() {
        let (base, roots) = folders("network");
        for access in [Access::Read, Access::Write] {
            for path in [
                r"\\127.0.0.1\no-such-share\a.wav",
                "//127.0.0.1/no-such-share/a.wav",
                r"\\?\UNC\127.0.0.1\no-such-share\a.wav",
                r"\\127.0.0.1\no-such-share\a.wav:stream",
            ] {
                let e = roots.check(path, access).unwrap_err();
                assert!(e.contains("another computer"), "{path}: {e}");
            }
            let e = roots.check(r"\\?\GLOBALROOT\Device\Mup\127.0.0.1\no-such-share\a.wav", access).unwrap_err();
            assert!(e.contains("device paths"), "{e}");
        }
        let _ = std::fs::remove_dir_all(base);
    }

    /// A path that names another computer as text stays refused when it is checked as a real path:
    /// only the `\\?\UNC\` form `canonicalize` gives a mapped drive skips the text check.
    #[cfg(windows)]
    #[test]
    fn windows_checks_a_real_path_on_another_computer_against_the_roots() {
        let (base, roots) = folders("canonical-text");
        for path in [r"\\127.0.0.1\no-such-share\a.wav", "//127.0.0.1/no-such-share/a.wav", r"\\127.0.0.1\no-such-share\a.wav:s"] {
            let e = roots.check_canonical(path, Access::Read).unwrap_err();
            assert!(e.contains("another computer"), "{path}: {e}");
        }
        let e = roots.check_canonical(r"\\?\GLOBALROOT\Device\Mup\127.0.0.1\no-such-share\a.wav", Access::Read).unwrap_err();
        assert!(e.contains("device paths"), "{e}");
        let _ = std::fs::remove_dir_all(base);
    }

    /// A settings folder whose real path can't be found can't be compared with the paths asked
    /// for, so nothing may be written at all; reading is unchanged.
    #[test]
    fn a_settings_folder_that_cannot_be_resolved_refuses_every_write() {
        let (base, roots) = folders("unresolved-settings");
        #[cfg(unix)]
        let made = std::os::unix::fs::symlink(base.join("gone"), base.join("profile")).is_ok();
        #[cfg(windows)]
        let made = std::os::windows::fs::symlink_dir(base.join("gone"), base.join("profile")).is_ok();
        #[cfg(not(any(unix, windows)))]
        let made = false;
        if !made {
            eprintln!("skipped: symbolic links can't be made here");
            let _ = std::fs::remove_dir_all(base);
            return;
        }
        let roots = AutomationRoots::denying_writes_in(&roots, &base.join("profile/settings"));
        let e = roots.check(s(base.join("out/new.wav")), Access::Write).unwrap_err();
        assert!(e.contains("write authority is absent"), "{e}");
        assert_eq!(roots.check(s(base.join("in/a.scraft")), Access::Read), Ok(()));
        let _ = std::fs::remove_dir_all(base);
    }

    /// Roots on a mapped drive resolve to `\\?\UNC\host\share\…`, so do the files inside them and
    /// a settings folder on that share (a roaming profile). Played here with this computer's own
    /// administrative share, the same folder a mapped drive would name; skipped where that share
    /// isn't there.
    #[cfg(windows)]
    #[test]
    fn windows_roots_on_a_mapped_drive_allow_their_real_paths_and_keep_the_settings_folder() {
        let (base, _) = folders("mapped");
        std::fs::create_dir_all(base.join("out/settings")).unwrap();
        let text = base.to_string_lossy().into_owned();
        let (drive, rest) = (&text[..1], &text[3..]);
        let share = PathBuf::from(format!(r"\\localhost\{drive}$\{rest}"));
        let Ok(real_base) = std::fs::canonicalize(&share) else {
            eprintln!("skipped: no administrative share at {}", share.display());
            let _ = std::fs::remove_dir_all(base);
            return;
        };
        let root = |dir: &str| {
            let resolved = real_base.join(dir);
            Root { shown: plain(resolved.clone()), resolved }
        };
        let roots = Arc::new(AutomationRoots { read: vec![root("in")], write: vec![root("out")], no_write: Vec::new(), local: false });
        let roots = AutomationRoots::denying_writes_in(&roots, &share.join("out/settings"));

        let file = std::fs::canonicalize(base.join("in/a.scraft")).unwrap();
        let real = real_base.join("in").join("a.scraft");
        assert!(real.to_string_lossy().starts_with(r"\\?\UNC\"), "{}", real.display());
        assert_ne!(real, file);
        assert!(roots.check(&real, Access::Read).unwrap_err().contains("another computer"));
        assert_eq!(roots.check_canonical(&real, Access::Read), Ok(()));
        let e = roots.check_canonical(real_base.join("outside").join("secret.scraft"), Access::Read).unwrap_err();
        assert!(e.contains("outside the read root"), "{e}");

        assert_eq!(roots.check_canonical(real_base.join("out").join("new.wav"), Access::Write), Ok(()));
        let e = roots.check_canonical(real_base.join("out").join("settings").join("agents.toml"), Access::Write).unwrap_err();
        assert!(e.contains("settings folder"), "{e}");
        let _ = std::fs::remove_dir_all(base);
    }

    /// A root on another computer is refused when the roots are set, rather than accepted and
    /// then refusing every path inside it. A share mapped to a drive letter is the way to grant one.
    #[cfg(windows)]
    #[test]
    fn windows_refuses_network_and_device_roots() {
        for root in [r"\\127.0.0.1\c$", r"\\?\UNC\127.0.0.1\c$", r"\\.\C:\"] {
            for (read, write) in [(&[Path::new(root)][..], &[][..]), (&[][..], &[Path::new(root)][..])] {
                let e = AutomationRoots::new(read, write).unwrap_err().to_string();
                assert!(e.contains("another computer") || e.contains("device paths"), "{root}: {e}");
            }
        }
    }

    /// The local scope grants every path on this computer and, on Windows, refuses paths on
    /// another computer from their text.
    #[test]
    fn the_local_scope_grants_local_paths_and_refuses_remote_ones() {
        let local = AutomationRoots::local();
        let here = std::env::temp_dir().join("anywhere.png");
        for access in [Access::Read, Access::Write] {
            assert_eq!(local.check(&here, access), Ok(()));
            assert_eq!(local.check("relative.png", access), Ok(()));
            let remote = local.check(r"\\127.0.0.1\share\shot.png", access);
            assert_eq!(remote.is_err(), cfg!(windows), "{remote:?}");
            // The real path of a file on a mapped drive, which `check` alone refuses.
            let real = r"\\?\UNC\127.0.0.1\share\shot.png";
            assert_eq!(local.check(real, access).is_err(), cfg!(windows));
            assert_eq!(local.check_canonical(real, access), Ok(()));
            assert_eq!(local.check_canonical(r"\\127.0.0.1\share\shot.png", access).is_err(), cfg!(windows));
        }
    }

    #[test]
    fn device_names() {
        for d in ["CON", "nul", "Com1", "LPT9.txt", "aux.scraft", "NUL "] {
            assert!(is_device_name(d), "{d}");
        }
        for f in ["console", "com10", "COM0", "lpt", "a.scraft", "nul-x"] {
            assert!(!is_device_name(f), "{f}");
        }
    }

    /// Every file a command reads or writes by path goes through `io` (`read_file`, `write_file`
    /// and the other checked helpers there), which check the roots. Engine code that reaches for
    /// the file system itself would bypass them, so none may: every file under `src/` except
    /// `io.rs`, this module and the test files. Audio is decoded into the session when it enters
    /// it (import, open, sampler load), so playback and bounce read nothing from disk and need no
    /// check of their own. Plug-in scans live in the host crates. The one engine module that reads
    /// and writes a fixed folder is `autosave.rs`: crash-recovery copies in the app's own data
    /// folder, which no command names, so it is skipped too.
    #[test]
    fn commands_do_not_touch_the_file_system_themselves() {
        fn walk(dir: &Path, files: &mut Vec<PathBuf>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    walk(&path, files);
                } else if path.extension().is_some_and(|e| e == "rs") {
                    files.push(path);
                }
            }
        }
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = vec![];
        walk(&src, &mut files);
        assert!(files.iter().any(|f| f.ends_with("lib.rs")) && files.iter().any(|f| f.ends_with("cmd/file.rs")), "{files:?}");
        let mut offenders = vec![];
        for path in files {
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            // `io` and this module are the checked gateway; `autosave` writes the app's own
            // recovery folder; `tests*.rs` are test-only modules.
            if path.parent() == Some(src.as_path()) && matches!(name, "io.rs" | "file_access.rs" | "autosave.rs") || name.starts_with("tests") {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            // Inline test modules (which build their own fixtures) come last in each file. Cut only
            // there: `#[cfg(test)]` also marks `use` lines and `mod tests;` declarations above code.
            let lines: Vec<&str> = text.lines().collect();
            let test_module =
                (0..lines.len()).find(|&i| {
                    lines[i].trim() == "#[cfg(test)]"
                        && lines[i + 1..].iter().map(|l| l.trim()).find(|l| !l.starts_with("#[")).is_some_and(|l| {
                            (l.starts_with("mod ") || l.starts_with("pub mod ") || l.starts_with("pub(crate) mod ")) && l.ends_with('{')
                        })
                });
            let code = lines[..test_module.unwrap_or(lines.len())].join("\n");
            for (n, line) in code.lines().enumerate() {
                let line = line.trim_start();
                let touches =
                    ["std::fs", "fs::", "File::open", "File::create", "OpenOptions", ".is_file()", ".exists()", ".is_dir()", "canonicalize"]
                        .iter()
                        .any(|w| line.contains(w));
                if !line.starts_with("//") && touches {
                    offenders.push(format!("{}:{}: {line}", path.display(), n + 1));
                }
            }
        }
        assert!(offenders.is_empty(), "use the checked helpers in crate::io (read_file, write_file, ...): {offenders:#?}");
    }
}
