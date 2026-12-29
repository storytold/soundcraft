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
//! - On Windows a network path (`\\server\share`, `\\?\UNC\...`, WebDAV's `\\host@SSL\share`), a
//!   device path (`\\.\...`) or a verbatim path that isn't a disk (a volume by its `\\?\Volume{…}` name is local) is refused by its name before
//!   the file system is asked about it, unless a root is on that same server and share (or that
//!   same verbatim prefix). Looking such a path up would contact a host the agent chose. A link
//!   whose text leads to one is refused before it is followed.
//! - Read and write access are separate: a root given alone grants only its own kind of access.
//!
//! Roots are in force on a thread inside [`confine`], and in the whole process after
//! [`confine_process`] (`soundcraft-cli mcp`), except inside [`unconfined`]. Without roots
//! nothing is checked.
//!
//! A path is checked, then opened: a process that can change the folders in between (swapping in
//! a link) can still win that race. The roots keep an agent to the files it was given; they don't
//! guard against other programs on the computer.

use std::cell::RefCell;
use std::ffi::{OsStr, OsString};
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
    /// [`AutomationRoots::local`]: no folders compared, only paths written as network or device paths refused.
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

/// What to do with the app's settings folder once it has been resolved against the write roots.
#[derive(Debug, PartialEq)]
enum SettingsExclusion {
    /// Nothing may be written inside this folder.
    Folder(PathBuf),
    /// The folder is on a network share, device or verbatim prefix that no write root stands on, so
    /// no write can reach it: nothing to exclude.
    Unreachable,
    /// The folder can't be resolved for any other reason; a write might still overlap it.
    Unresolvable,
}

fn settings_exclusion(resolved: Result<PathBuf, String>) -> SettingsExclusion {
    match resolved {
        Ok(folder) => SettingsExclusion::Folder(folder),
        Err(e) if is_off_disk_refusal(&e) => SettingsExclusion::Unreachable,
        Err(_) => SettingsExclusion::Unresolvable,
    }
}

impl Root {
    /// The folder at `path`, which must exist.
    fn open(path: &Path, access: Access) -> Result<Self, RootError> {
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

    /// Every path on this computer, read and written alike; on Windows a network, device or
    /// non-disk verbatim path, or a link whose text leads to one, is refused before anything looks
    /// it up (looking it up would contact that host). What a request on the person's own control
    /// channel (`--control`) runs under: unconfined. It judges how a path is written, not where the
    /// file lives: redirection Windows does without a link showing it, such as a drive letter
    /// mapped to a network folder, still reaches that folder (though not, through a link, another
    /// share). A link the walk can't judge from its text (an unreadable target, too many links, a
    /// name Windows trims, a folder it can't look into) is refused rather than followed; a link
    /// whose target doesn't exist passes, and the read then fails as file not found.
    pub fn local() -> Arc<Self> {
        Arc::new(Self { read: Vec::new(), write: Vec::new(), no_write: Vec::new(), local: true })
    }

    /// Whether these are [`AutomationRoots::local`]: no agent folders, only the person's own
    /// channel's refusal of network and device paths by their text.
    pub fn is_local(&self) -> bool {
        self.local
    }

    /// These roots, with nothing writable inside `dir` (the app's settings folder: the agent
    /// settings that choose these roots, the agent token), even when a write root holds it. The
    /// app's own writes there run [`unconfined`].
    pub fn denying_writes_in(roots: &Arc<Self>, dir: &Path) -> Arc<Self> {
        let mut next = Self::clone(roots);
        // A folder that doesn't exist yet is compared as it would be once made. Resolved against
        // the write roots, as a write is in `check`: a folder on a share no write root is on is
        // never reached by a write anyway.
        let folders: Vec<&Path> = next.write.iter().map(|r| r.resolved.as_path()).collect();
        match settings_exclusion(resolve(dir, &folders)) {
            SettingsExclusion::Folder(denied) => next.no_write.push(denied),
            // Off this computer's disks and on no write root's share: a write there is refused by
            // `check` for the same reason, so there is nothing to exclude and the roots stay.
            SettingsExclusion::Unreachable => {}
            // Can't be resolved for another reason, so no exclusion could be compared with a
            // write: fail closed and grant no writes at all, rather than store it unresolved.
            SettingsExclusion::Unresolvable => next.write.clear(),
        }
        Arc::new(next)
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
        let path = path.as_ref();
        if self.local {
            refuse_network_and_device(path)?;
            // As in `resolve`: a device name names no file, and a name Windows trims could hide a
            // link from the walk below.
            if cfg!(windows) && path.components().any(|c| matches!(c, Component::Normal(n) if is_device_name(&n.to_string_lossy()))) {
                return Err(format!("automation path rejected: reserved device names are not allowed: {}", path.display()));
            }
            if cfg!(windows) && has_trimmed_name(path) {
                return Err(format!("automation path rejected: a name Windows trims: {}", path.display()));
            }
            // A link whose text leads off this computer's disks is refused before it is followed,
            // as `resolve` does for roots. Only Windows has such prefixes.
            if cfg!(windows)
                && let Ok(absolute) = std::path::absolute(path)
                && let Some(why) = link_leads_to_refused_prefix(&absolute, &[])
            {
                return Err(format!("automation path rejected: {why}: {}", path.display()));
            }
            return Ok(());
        }
        let shown_path = path.display();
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
        let folders: Vec<&Path> = roots.iter().map(|r| r.resolved.as_path()).collect();
        let resolved = resolve(path, &folders)?;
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

impl AutomationRoots {
    /// [`AutomationRoots::check`] for a path `std::fs::canonicalize` returned for a path that
    /// passed it. On Windows a file on a mapped drive comes back as `\\?\UNC\host\share\…`: the
    /// local scope lets that through (the person's mapped drive led there), roots compare it as
    /// [`AutomationRoots::check`] does (a root on that drive stands on its share).
    pub fn check_canonical(&self, path: impl AsRef<Path>, access: Access) -> Result<(), String> {
        let path = path.as_ref();
        if self.local && cfg!(windows) && path.to_string_lossy().starts_with(r"\\?\UNC\") {
            // Its own share is allowed; a link below it that leads to another one isn't.
            return match link_leads_to_refused_prefix(path, &[path]) {
                Some(why) => Err(format!("automation path rejected: {why}: {}", path.display())),
                None => Ok(()),
            };
        }
        self.check(path, access)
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

/// `Err` when `path`, read as text, starts with a Windows network, device or non-disk verbatim
/// prefix (elsewhere such paths name local files), whether or not roots are in force. For paths
/// taken from a file's contents, such as an AAF locator: refused before anything looks them up.
pub fn refuse_network_and_device(path: &Path) -> Result<(), String> {
    let refused = |p: &Path| refused_prefix(p, &[]).map_or(Ok(()), |why| Err(format!("automation path rejected: {why}: {}", path.display())));
    refused(path)?;
    // `absolute` reads `\\server` written with mixed separators as the share it names.
    if let Ok(absolute) = std::path::absolute(path) {
        refused(&absolute)?;
    }
    Ok(())
}

/// [`check_read`] for a path `std::fs::canonicalize` returned for a path that passed it
/// ([`AutomationRoots::check_canonical`]). Always, without roots in force.
pub fn check_read_canonical(path: impl AsRef<Path>) -> Result<(), String> {
    current().map_or(Ok(()), |r| r.check_canonical(path.as_ref(), Access::Read))
}

/// Whether no link along `path` that can be read leads to a Windows network, device or non-disk
/// verbatim prefix, judged from each link's own text, so following them can't contact another
/// computer (other than the share or verbatim prefix one of `roots`, folders the person chose,
/// stands on). Always elsewhere, where there are no such prefixes. For deciding whether to look up a
/// path taken from a file's contents when no roots are in force to judge it. A link whose target
/// can't be told apart from such a path (a name Windows trims, a target that can't be read, too many
/// links) says no as well. A folder whose attributes can't be read, where no link is seen, can't be
/// judged, and the lookup goes ahead as it would without this check.
pub fn links_stay_on_disk(path: &Path, roots: &[&Path]) -> bool {
    !cfg!(windows) || !std::path::absolute(path).is_ok_and(|absolute| leads_off_disk(link_leads_to_refused_prefix(&absolute, roots)))
}

/// Whether a refusal from [`link_leads_to_refused_prefix`] is for a link that leads, or may lead, off
/// this computer's disks (another computer, a device or a non-disk verbatim path): every refusal for
/// a link, also one whose target couldn't be judged, rather than one for a folder that couldn't be looked at.
fn leads_off_disk(why: Option<&str>) -> bool {
    why.is_some_and(|why| {
        [REFUSED_UNC, REFUSED_DEVICE, REFUSED_VERBATIM, LINK_TO_DEVICE_NAME, LINK_TO_TRIMMED_NAME, LEADS_NOWHERE, TOO_MANY_LINKS].contains(&why)
    })
}

/// The refusal for a link to a reserved device name (`NUL`, `COM1`).
const LINK_TO_DEVICE_NAME: &str = "a link to a reserved device name";

/// The refusal for a link to a name ending in a period or space, which Win32 lookups trim but the
/// kernel follows as written.
const LINK_TO_TRIMMED_NAME: &str = "a link to a name Windows trims";

/// The refusal for a chain of links too long to follow to its end.
const TOO_MANY_LINKS: &str = "too many links";

/// Whether a single file `name` can name no file on this system: on Windows a device name
/// (`CON.wav`), a name ending in a period or space, which Win32 trims, or a name holding a
/// character Windows file names can't (`< > : " / \ | ? *` or a control character), such as a
/// Mac's `Take 1?.wav`. Never elsewhere, where those are ordinary names.
pub fn names_no_file(name: &std::ffi::OsStr) -> bool {
    let text = name.to_string_lossy();
    let unheld = |c: char| u32::from(c) < 0x20 || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*');
    cfg!(windows) && (is_device_name(&text) || has_trimmed_name(Path::new(name)) || text.chars().any(unheld))
}

/// Whether `error`, from [`check_read`] or [`check_write`], says the path couldn't be looked up
/// (a name the system refuses, a missing drive) or is a link that leads nowhere, rather than that
/// it lies outside the roots: for a file named in a document, it names no file there.
pub fn is_unresolvable(error: &str) -> bool {
    [format!("automation path rejected: {CANNOT_RESOLVE} "), format!("automation path rejected: {LEADS_NOWHERE}: ")]
        .iter()
        .any(|p| error.starts_with(p))
}

/// The opening words of a refusal for a path the system couldn't look up, and of one for a link
/// that leads nowhere: one wording for the messages and for [`is_unresolvable`].
const CANNOT_RESOLVE: &str = "cannot resolve";
const LEADS_NOWHERE: &str = "a link that leads nowhere";

/// May `path` be written here? Always, without roots in force.
pub fn check_write(path: impl AsRef<Path>) -> Result<(), String> {
    current().map_or(Ok(()), |r| r.check(path.as_ref(), Access::Write))
}

/// [`check_write`] for a path `std::fs::canonicalize` returned for a path that passed it
/// ([`AutomationRoots::check_canonical`]). Always, without roots in force.
pub fn check_write_canonical(path: impl AsRef<Path>) -> Result<(), String> {
    current().map_or(Ok(()), |r| r.check_canonical(path.as_ref(), Access::Write))
}

/// `path` made absolute with its links followed; for a path that doesn't exist (yet), its nearest
/// existing folder's links followed and the rest appended.
///
/// A Windows network, device or non-disk verbatim prefix is refused before any of that, unless one
/// of `roots` (resolved folders) already stands on the same server and share or the same verbatim prefix.
fn resolve(path: &Path, roots: &[&Path]) -> Result<PathBuf, String> {
    if path.as_os_str().is_empty() {
        return Err("automation path rejected: path is empty".into());
    }
    // Checked as given: making `…\NUL` absolute gives the device path `\\.\NUL` on Windows.
    if cfg!(windows) && path.components().any(|c| matches!(c, Component::Normal(n) if is_device_name(&n.to_string_lossy()))) {
        return Err(format!("automation path rejected: reserved device names are not allowed: {}", path.display()));
    }
    // Win32 trims a trailing period or space from a name where it looks one up, but not always from a name in the middle: refused as given.
    if cfg!(windows) && has_trimmed_name(path) {
        return Err(format!("automation path rejected: a name Windows trims: {}", path.display()));
    }
    // Before `absolute` too: on Windows that call asks the system about the path.
    if let Some(why) = refused_prefix(path, roots) {
        return Err(format!("automation path rejected: {why}: {}", path.display()));
    }
    let absolute = std::path::absolute(path).map_err(|e| format!("automation path rejected: {CANNOT_RESOLVE} {}: {e}", path.display()))?;
    if let Some(why) = refused_prefix(&absolute, roots) {
        return Err(format!("automation path rejected: {why}: {}", path.display()));
    }
    // A link is judged by its own text: canonicalizing one that leads to a network path would
    // contact that host. Only Windows has such prefixes. One walk of the whole path covers every
    // shorter one the loop below tries.
    if cfg!(windows)
        && let Some(why) = link_leads_to_refused_prefix(&absolute, roots)
    {
        return Err(format!("automation path rejected: {why}: {}", path.display()));
    }
    // The names below the nearest existing folder, last first.
    let mut missing: Vec<OsString> = vec![];
    let mut at = absolute.as_path();
    loop {
        match std::fs::canonicalize(at) {
            Ok(mut found) => {
                found.extend(missing.iter().rev());
                return Ok(found);
            }
            Err(e) => match std::fs::symlink_metadata(at) {
                Ok(m) if m.file_type().is_symlink() => {
                    return Err(format!("automation path rejected: {LEADS_NOWHERE}: {}", path.display()));
                }
                // There, yet its real path can't be had (no permission): nothing to compare.
                Ok(_) => return Err(format!("automation path rejected: {CANNOT_RESOLVE} {}: {e}", path.display())),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(format!("automation path rejected: {CANNOT_RESOLVE} {}: {e}", path.display())),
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
                return Err(format!("automation path rejected: {CANNOT_RESOLVE} {}: {e}", path.display()));
            }
        }
    }
}

/// Is `path` (resolved) `root` or inside it, component by component? Both come from
/// `canonicalize`, which gives the name's case as the disk stores it, so equal means the same
/// folder; folding case would equate two folders on a case-sensitive Windows directory.
fn inside(path: &Path, root: &Path) -> bool {
    let mut path = path.components();
    root.components().all(|r| path.next().is_some_and(|p| p == r))
}

/// A Windows device name (`CON`, `NUL`, `COM1`, `COM¹`… also with an extension or a colon), which names no file.
fn is_device_name(component: &str) -> bool {
    let stem = component.split(['.', ':']).next().unwrap_or(component).trim_end_matches(' ').to_ascii_uppercase();
    let numbered =
        |prefix: &str| stem.strip_prefix(prefix).is_some_and(|n| matches!(n, "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"));
    matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CLOCK$" | "CONIN$" | "CONOUT$") || numbered("COM") || numbered("LPT")
}

/// The refusals for a path on a network share, a device or a non-disk verbatim prefix.
const REFUSED_UNC: &str = "UNC paths are refused unless a root is on the same server and share";
const REFUSED_DEVICE: &str = "device paths are refused";
const REFUSED_VERBATIM: &str = "verbatim paths are refused unless a root uses the same prefix";

/// Whether the error of [`resolve`] is one of those refusals: the path (or a link on the way to it)
/// leads off this computer's disks to somewhere no root stands on. The refusal comes first in the
/// message, so a path that merely contains this text doesn't count.
fn is_off_disk_refusal(error: &str) -> bool {
    [REFUSED_UNC, REFUSED_DEVICE, REFUSED_VERBATIM].iter().any(|why| error.starts_with(&format!("automation path rejected: {why}: ")))
}

/// A Windows path prefix that isn't a local disk: opening or even resolving a path that starts
/// with one can reach another computer.
#[derive(Debug)]
enum OffDisk {
    /// `\\server\share` or `\\?\UNC\server\share`; WebDAV's `\\host@SSL\share` is a server name too.
    Unc(OsString, OsString),
    /// `\\.\device`, which no root stands on: a configured one is canonicalized to a disk path.
    Device,
    /// `\\?\` followed by anything but a drive or `UNC`.
    Verbatim(OsString),
}

impl OffDisk {
    /// The prefix of `path` when it isn't a local disk. A drive letter, a path without a prefix
    /// and every path off Windows give `None`.
    fn of(path: &Path) -> Option<Self> {
        use std::path::Prefix;
        let Some(Component::Prefix(prefix)) = path.components().next() else { return Self::unparsed(path) };
        match prefix.kind() {
            Prefix::Disk(_) | Prefix::VerbatimDisk(_) => None,
            Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share) => Some(Self::Unc(server.to_os_string(), share.to_os_string())),
            Prefix::DeviceNS(_) => Some(Self::Device),
            // A volume named by its GUID (a folder a volume is mounted in) is on this computer.
            Prefix::Verbatim(rest) if is_volume_name(rest) => None,
            Prefix::Verbatim(rest) => Some(Self::Verbatim(rest.to_os_string())),
        }
    }

    /// A Windows path `std` finds no prefix in, though Windows reads one: two separators that aren't a whole
    /// `\\server\share` (`\\server`, `\\\x`) name a computer, so that is a UNC path with no share; `\??\` is
    /// the NT form of `\\?\` (`\??\UNC\server\share`), so that is a device path.
    fn unparsed(path: &Path) -> Option<Self> {
        let bytes = path.as_os_str().as_encoded_bytes();
        let separator = |b: Option<&u8>| matches!(b, Some(b'\\' | b'/'));
        if !cfg!(windows) {
            None
        } else if separator(bytes.first()) && separator(bytes.get(1)) {
            Some(Self::Unc(OsString::new(), OsString::new()))
        } else if bytes.get(..4).is_some_and(|b| b.eq_ignore_ascii_case(br"\??\")) {
            Some(Self::Device)
        } else {
            None
        }
    }

    /// The refusal for a path with this prefix, which names the prefix.
    fn refusal(&self) -> &'static str {
        match self {
            Self::Unc(..) => REFUSED_UNC,
            Self::Device => REFUSED_DEVICE,
            Self::Verbatim(_) => REFUSED_VERBATIM,
        }
    }

    /// Whether `other` is the same server and share, or the same verbatim prefix, the ASCII case aside. This
    /// decides only whether that host may be contacted; [`inside`] still decides the folder.
    fn same_as(&self, other: &Self) -> bool {
        let same = |a: &OsString, b: &OsString| a.eq_ignore_ascii_case(b);
        match (self, other) {
            (Self::Unc(server, share), Self::Unc(other_server, other_share)) => same(server, other_server) && same(share, other_share),
            (Self::Verbatim(rest), Self::Verbatim(other)) => same(rest, other),
            _ => false,
        }
    }
}

/// Why `path` must not be looked up: it starts with a Windows network, device or non-disk
/// verbatim prefix and none of `roots` stands on that same server and share or verbatim prefix. A local path gives `None`.
fn refused_prefix(path: &Path, roots: &[&Path]) -> Option<&'static str> {
    let prefix = OffDisk::of(path)?;
    if roots.iter().filter_map(|root| OffDisk::of(root)).any(|root| root.same_as(&prefix)) { None } else { Some(prefix.refusal()) }
}

/// How many links in a row [`link_leads_to_refused_prefix`] follows before it gives up and refuses.
const MAX_LINK_HOPS: usize = 40;

/// How many spellings of a path one walk scans in all, so a hostile set of links can't make it
/// scan without end.
const MAX_SPELLINGS: usize = 1024;

/// The refusal for a link in `path`, taken from the link's own text.
///
/// Folders are inspected from the top down with [`std::fs::symlink_metadata`], which doesn't follow
/// a link, and a link's target is read with [`std::fs::read_link`]. A link to a network path is
/// therefore refused before [`std::fs::canonicalize`] could open that host, also when the link is
/// only an ancestor of the name. A link whose target can't be read, the one after
/// [`MAX_LINK_HOPS`] in a row, or a walk past [`MAX_SPELLINGS`] spellings, is refused rather than
/// opened.
fn link_leads_to_refused_prefix(path: &Path, roots: &[&Path]) -> Option<&'static str> {
    follow_links(path, roots, &mut std::collections::HashSet::new(), MAX_LINK_HOPS)
}

/// [`link_leads_to_refused_prefix`] for one spelling of the path. `judged` holds every spelling the
/// walk has scanned (so none is scanned twice, nor in a cycle forever) and `hops_left` the links
/// still allowed in this chain, which the other spelling of a target does not use up.
fn follow_links(path: &Path, roots: &[&Path], judged: &mut std::collections::HashSet<PathBuf>, hops_left: usize) -> Option<&'static str> {
    // Without a trailing separator, the rest as written: Windows reads `remote\` as a folder to go into, so the probe itself would follow a link
    // named `remote` to wherever it leads instead of seeing a link.
    let normalized = without_trailing_separator(path);
    let path = normalized.as_path();
    if !judged.insert(path.to_path_buf()) {
        return None;
    }
    if judged.len() > MAX_SPELLINGS {
        return Some(TOO_MANY_LINKS);
    }
    let mut ancestors: Vec<&Path> = path.ancestors().collect();
    ancestors.reverse();
    for prefix in ancestors {
        if prefix.as_os_str().is_empty() {
            continue;
        }
        if let Some(why) = refused_prefix(prefix, roots) {
            return Some(why);
        }
        let meta = match std::fs::symlink_metadata(prefix) {
            Ok(meta) => meta,
            // Nothing is there, so no link is below it.
            Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => return None,
            // Anything else (no permission to look): a link below it can't be seen, so don't go on.
            Err(_) => return Some("a folder that can't be looked at"),
        };
        if !meta.file_type().is_symlink() {
            continue;
        }
        if hops_left == 0 {
            return Some(TOO_MANY_LINKS);
        }
        let Ok(target) = std::fs::read_link(prefix) else { return Some(LEADS_NOWHERE) };
        if let Some(why) = link_target_refusal(&target, roots) {
            return Some(why);
        }
        let joined = match prefix.parent() {
            Some(parent) if !target.is_absolute() && !parent.as_os_str().is_empty() => join_as_written(parent, &target),
            _ => target,
        };
        let next = match path.strip_prefix(prefix) {
            Ok(rest) if !rest.as_os_str().is_empty() => join_as_written(&joined, rest),
            _ => joined,
        };
        if let Some(why) = refused_prefix(&next, roots) {
            return Some(why);
        }
        // Windows takes the `..` of a relative target by name, so `missing\..\remote` is `remote`
        // though `missing` isn't there: judge that spelling as well as the one written.
        let by_name = lexical(&next);
        if by_name != next
            && let Some(why) = follow_links(&by_name, roots, judged, hops_left - 1)
        {
            return Some(why);
        }
        return follow_links(&next, roots, judged, hops_left - 1);
    }
    None
}

/// Why a link to `target`, judged from its own text, must not be followed. Where it leads (another computer, a device, a
/// non-disk verbatim path) is judged first, so a target that also has a name Windows trims is still refused as leading off disk.
fn link_target_refusal(target: &Path, roots: &[&Path]) -> Option<&'static str> {
    if cfg!(windows) && is_native_name(target) {
        return Some(REFUSED_DEVICE);
    }
    // Judged as written: joined onto the link's folder, a bare `\\server` would keep that folder's drive.
    if let Some(why) = refused_prefix(target, roots) {
        return Some(why);
    }
    // A reserved device name in a target (`NUL`, `COM1`) names the device in a Win32 lookup, so the joined path would not be the link's.
    if cfg!(windows) && target.components().any(|c| matches!(c, Component::Normal(n) if is_device_name(&n.to_string_lossy()))) {
        return Some(LINK_TO_DEVICE_NAME);
    }
    // Win32 lookups trim a trailing period or space, the kernel follows a link target as written: the two could name different things.
    if cfg!(windows) && has_trimmed_name(target) {
        return Some(LINK_TO_TRIMMED_NAME);
    }
    None
}

/// Whether `rest` (the part after `\\?\`) names a volume by its GUID, `Volume{xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx}`: a local volume, such as the one
/// a folder is a mount point of.
fn is_volume_name(rest: &OsStr) -> bool {
    let bytes = rest.as_encoded_bytes();
    bytes.len() == 44
        && bytes.get(..7).is_some_and(|b| b.eq_ignore_ascii_case(b"Volume{"))
        && bytes.ends_with(b"}")
        && bytes[7..43].iter().enumerate().all(|(i, b)| if matches!(i, 8 | 13 | 18 | 23) { *b == b'-' } else { b.is_ascii_hexdigit() })
}

/// Whether `path` is a name that starts with one separator and no drive (`\Device\Mup\server\share`, `\RPC Control\x`,
/// `\??\UNC\x`, `\work`), as a link may hold one: `std` sees no prefix in it, yet the system reads it in its own object
/// namespace or on the link's drive, and may follow it to wherever it names. Joined onto the link's folder it would look local.
fn is_native_name(path: &Path) -> bool {
    matches!(path.as_os_str().as_encoded_bytes(), [b'\\', rest @ ..] if rest.first() != Some(&b'\\'))
}

/// `base` and `rest` as one path, each as it was written: `Path::join` onto a verbatim path (`\\?\C:\work`) drops a `..` of `rest`
/// together with the name before it, which would hide that name (a link) from the walk.
fn join_as_written(base: &Path, rest: &Path) -> PathBuf {
    let mut joined = base.as_os_str().to_owned();
    if !matches!(joined.as_encoded_bytes().last(), Some(b'\\' | b'/')) {
        joined.push(std::path::MAIN_SEPARATOR_STR);
    }
    joined.push(rest.as_os_str());
    PathBuf::from(joined)
}

/// `path` without the separator it ends in, when it has a name to end in: `C:\work\remote\` is `C:\work\remote`, but the
/// root `C:\` and a path ending in `..` are kept. Every other component is kept as it was written, `..` included.
fn without_trailing_separator(path: &Path) -> PathBuf {
    let ends_in_separator = matches!(path.as_os_str().as_encoded_bytes().last(), Some(b'\\' | b'/'));
    match (ends_in_separator, path.parent(), path.file_name()) {
        (true, Some(parent), Some(name)) => parent.join(name),
        _ => path.to_path_buf(),
    }
}

/// Whether any plain name in `path` ends in a period or a space, which Win32 path handling trims before it looks the name up.
fn has_trimmed_name(path: &Path) -> bool {
    path.components().any(|c| matches!(c, Component::Normal(n) if n.as_encoded_bytes().last().is_some_and(|b| matches!(b, b'.' | b' '))))
}

/// `path` with its `.` and `..` taken by name, never above its root.
fn lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A settings folder that can't be resolved (here the empty path) grants no writes at all,
    /// instead of being kept unresolved where no write would match it. Reads are unchanged.
    #[test]
    fn an_unresolvable_settings_folder_denies_every_write() {
        let (base, roots) = folders("settings-unresolvable");
        let guarded = AutomationRoots::denying_writes_in(&roots, Path::new(""));
        let e = guarded.check(s(base.join("out/new.scraft")), Access::Write).unwrap_err();
        assert!(e.contains("write authority is absent"), "{e}");
        assert_eq!(guarded.check(s(base.join("in/a.scraft")), Access::Read), Ok(()));
        // A settings folder that resolves still only denies writes inside it.
        let settings = base.join("out/settings");
        std::fs::create_dir_all(&settings).unwrap();
        let guarded = AutomationRoots::denying_writes_in(&roots, &settings);
        assert_eq!(guarded.check(s(base.join("out/new.scraft")), Access::Write), Ok(()));
        assert!(guarded.check(s(settings.join("agents.json")), Access::Write).is_err());
        let _ = std::fs::remove_dir_all(base);
    }

    /// The local scope grants every path on this computer and, on Windows, refuses paths on
    /// another computer from their text; a mapped drive's real path passes only as one.
    #[test]
    fn the_local_scope_grants_local_paths_and_refuses_remote_ones() {
        let local = AutomationRoots::local();
        let here = std::env::temp_dir().join("anywhere.png");
        for access in [Access::Read, Access::Write] {
            assert_eq!(local.check(&here, access), Ok(()));
            assert_eq!(local.check("relative.png", access), Ok(()));
            let remote = local.check(r"\\127.0.0.1\share\shot.png", access);
            assert_eq!(remote.is_err(), cfg!(windows), "{remote:?}");
            // The real path of a file on a mapped drive, which `check` alone refuses. This
            // computer's own administrative share stands in for one where it is there.
            let temp = std::env::temp_dir().to_string_lossy().into_owned();
            if cfg!(windows)
                && let Ok(real) = std::fs::canonicalize(format!(r"\\localhost\{}$\{}", &temp[..1], &temp[3..]))
            {
                let real = real.join("shot.png");
                assert!(local.check(&real, access).is_err(), "{}", real.display());
                assert_eq!(local.check_canonical(&real, access), Ok(()));
            }
            assert_eq!(local.check_canonical(r"\\127.0.0.1\share\shot.png", access).is_err(), cfg!(windows));
        }
    }

    /// The local scope refuses a link whose text leads to another computer before following it.
    /// `127.0.0.1` is this computer: the test reaches no other host even where the check is missing.
    #[cfg(windows)]
    #[test]
    fn the_local_scope_refuses_a_link_to_another_computer() {
        let (base, _) = folders("local-link");
        let alias = base.join("in/alias");
        if std::os::windows::fs::symlink_dir(r"\\127.0.0.1\no-such-share", &alias).is_err() {
            eprintln!("skipped: symbolic links can't be made here");
            let _ = std::fs::remove_dir_all(base);
            return;
        }
        let local = AutomationRoots::local();
        for access in [Access::Read, Access::Write] {
            let e = local.check(s(alias.join("x.scraft")), access).unwrap_err();
            assert!(e.contains("UNC paths are refused"), "{e}");
            assert_eq!(local.check(s(base.join("in/a.scraft")), access), Ok(()));
        }
        // A name Windows trims is refused as written: it could hide such a link from the walk.
        let e = local.check(s(base.join("in").join("remote ").join("x.scraft")), Access::Read).unwrap_err();
        assert!(e.contains("a name Windows trims"), "{e}");
        let _ = std::fs::remove_dir(&alias);
        let _ = std::fs::remove_dir_all(base);
    }

    /// A settings folder that is off this computer's disks and on no write root's share leaves the write roots as
    /// they are (a write there is refused anyway); one that can't be resolved for another reason grants no writes.
    #[test]
    fn the_settings_exclusion_follows_why_the_folder_did_not_resolve() {
        let folder = PathBuf::from("/work/settings");
        assert_eq!(settings_exclusion(Ok(folder.clone())), SettingsExclusion::Folder(folder));
        for why in [REFUSED_UNC, REFUSED_DEVICE, REFUSED_VERBATIM] {
            let e = format!(r"automation path rejected: {why}: \\server\share\settings");
            assert_eq!(settings_exclusion(Err(e)), SettingsExclusion::Unreachable, "{why}");
        }
        for e in [
            "automation path rejected: path is empty",
            r"automation path rejected: a name Windows trims: C:\work\settings.",
            r"automation path rejected: too many links: C:\work\settings",
            r"automation path rejected: cannot resolve C:\work\settings: permission denied",
            // The refusal's wording inside a path doesn't make an ambiguous failure harmless.
            r"automation path rejected: a name Windows trims: C:\work\device paths are refused: x.",
        ] {
            assert_eq!(settings_exclusion(Err(e.into())), SettingsExclusion::Unresolvable, "{e}");
        }
    }

    /// Only a link keeps a path from being looked up: one that leads off this computer's disks, or
    /// one whose target can't be judged (a name Windows trims, a target that can't be read, too many
    /// links). A folder whose attributes can't be read, where no link is seen, lets it go ahead.
    #[test]
    fn only_a_link_keeps_a_path_from_being_looked_up() {
        for why in [REFUSED_UNC, REFUSED_DEVICE, REFUSED_VERBATIM, LINK_TO_DEVICE_NAME, LINK_TO_TRIMMED_NAME, LEADS_NOWHERE, TOO_MANY_LINKS] {
            assert!(leads_off_disk(Some(why)), "{why}");
        }
        for why in [None, Some("a folder that can't be looked at")] {
            assert!(!leads_off_disk(why), "{why:?}");
        }
    }

    /// On Windows a link target is judged for where it leads before its names: a target on
    /// another computer that also ends in a period is refused as leading to that computer.
    #[cfg(windows)]
    #[test]
    fn a_link_target_is_judged_for_where_it_leads_first() {
        for target in [r"\\?\UNC\203.0.113.5\s\recording.", r"\\203.0.113.5\s\recording.", r"\\.\COM1\recording."] {
            let why = link_target_refusal(Path::new(target), &[]);
            assert!(why.is_some_and(|why| why != LINK_TO_TRIMMED_NAME) && leads_off_disk(why), "{target}: {why:?}");
        }
        assert_eq!(link_target_refusal(Path::new(r"C:\work\recording."), &[]), Some(LINK_TO_TRIMMED_NAME));
        assert_eq!(link_target_refusal(Path::new(r"C:\work\recording.wav"), &[]), None);
    }

    /// On Windows, a settings folder on a share no write root is on keeps the write roots.
    #[cfg(windows)]
    #[test]
    fn a_settings_folder_on_another_share_leaves_the_write_roots() {
        let (base, roots) = folders("settings-share");
        let guarded = AutomationRoots::denying_writes_in(&roots, Path::new(r"\\203.0.113.5\s\settings"));
        assert_eq!(guarded.check(s(base.join("out/new.scraft")), Access::Write), Ok(()));
        let _ = std::fs::remove_dir_all(base);
    }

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

    /// A path with no Windows prefix, a drive letter, and every path off Windows have no off-disk prefix to refuse.
    #[test]
    fn a_local_path_has_no_off_disk_prefix() {
        for p in ["/home/me/a.scraft", "a.scraft", r"C:\Projects\a.scraft", r"\\?\C:\Projects\a.scraft"] {
            assert!(OffDisk::of(Path::new(p)).is_none(), "{p}");
            assert_eq!(refused_prefix(Path::new(p), &[]), None, "{p}");
        }
    }

    /// A network, device or non-disk verbatim path is refused by its name before the file system is
    /// asked, so no host the agent names is contacted. The error names the prefix; it is not the
    /// error that opening the path would give. Nothing here touches the network.
    #[cfg(windows)]
    #[test]
    fn a_network_path_is_refused_before_it_is_opened() {
        let (base, roots) = folders("unc");
        let paths = [
            (r"\\203.0.113.5\s\x.scraft", "UNC"),
            (r"\\?\UNC\203.0.113.5\s\x.scraft", "UNC"),
            ("//203.0.113.5/s/x.scraft", "UNC"),
            (r"\\host@SSL\share\x.scraft", "UNC"),
            (r"\\host@SSL@443\share\x.scraft", "UNC"),
            (r"\\203.0.113.5", "UNC"),
            (r"\\\203.0.113.5\s\x.scraft", "UNC"),
            ("//203.0.113.5", "UNC"),
            (r"\\.\PhysicalDrive0", "device path"),
            (r"\\?\GLOBALROOT\Device\Mup\203.0.113.5\s\x.scraft", "verbatim path"),
            (r"\??\UNC\203.0.113.5\s\x.scraft", "device path"),
        ];
        for (p, kind) in paths {
            for access in [Access::Read, Access::Write] {
                let e = roots.check(p, access).unwrap_err();
                assert!(e.starts_with("automation path rejected:"), "{p}: {e}");
                assert!(e.contains(kind), "{p}: {e}");
                assert!(!e.contains("cannot resolve") && !e.to_ascii_lowercase().contains("os error"), "{p}: {e}");
            }
        }
        let e = roots.check(s(base.join("outside/secret.scraft")), Access::Read).unwrap_err();
        assert!(e.contains("outside the read root"), "a local path is still judged by its folder: {e}");
        let verbatim = format!(r"\\?\{}", s(base.join("in").join("a.scraft")));
        assert_eq!(roots.check(&verbatim, Access::Read), Ok(()), "a verbatim disk path is a local path: {verbatim}");
        let _ = std::fs::remove_dir_all(base);
    }

    /// A root on a share lets that server and share through (either spelling, any ASCII case) and nothing else.
    #[cfg(windows)]
    #[test]
    fn a_root_on_a_share_lets_only_that_share_through() {
        assert!(OffDisk::of(Path::new(r"\\?\Volume{00000000-0000-0000-0000-000000000000}\x")).is_none(), "a volume by GUID is local");
        assert!(OffDisk::of(Path::new(r"\\?\Volume{remote}\x")).is_some(), "a name that is not a GUID is not a volume");
        let share = [Path::new(r"\\?\UNC\FileServer\Projects\work")];
        assert_eq!(refused_prefix(Path::new(r"\\fileserver\projects\a.scraft"), &share), None);
        assert_eq!(refused_prefix(Path::new(r"\\?\UNC\FILESERVER\PROJECTS\a.scraft"), &share), None);
        assert!(refused_prefix(Path::new(r"\\fileserver\secret\a.scraft"), &share).is_some(), "another share");
        assert!(refused_prefix(Path::new(r"\\203.0.113.5\Projects\a.scraft"), &share).is_some(), "another server");
        let work = [Path::new(r"\\?\UNC\work\Projects\w")];
        assert!(refused_prefix(Path::new("\\\\wor\u{212a}\\Projects\\a.scraft"), &work).is_some(), "U+212A is not k");
        assert!(refused_prefix(Path::new(r"\\.\PhysicalDrive0"), &share).is_some(), "a share is not a device");
        let device = [Path::new(r"\\.\PhysicalDrive0")];
        assert!(refused_prefix(Path::new(r"\\.\PhysicalDrive0"), &device).is_some(), "a device is refused even when a root names it");
    }

    /// A link whose text is a bare `\\server` (no share) is refused as written: joined onto the link's folder
    /// it would read as a local path and pass.
    #[cfg(windows)]
    #[test]
    fn a_link_to_a_bare_server_name_is_refused() {
        let (base, roots) = folders("unc-link-bare");
        let link = base.join("in").join("bare");
        if std::os::windows::fs::symlink_dir(r"\\203.0.113.5", &link).is_err() {
            eprintln!("skipped: symbolic links can't be made here");
            let _ = std::fs::remove_dir_all(base);
            return;
        }
        let e = roots.check(s(link.join("x.scraft")), Access::Read).unwrap_err();
        assert!(e.contains("UNC"), "{e}");
        assert!(!e.contains("cannot resolve") && !e.to_ascii_lowercase().contains("os error"), "{e}");
        let _ = std::fs::remove_dir_all(base);
    }

    /// Nine links that each go through `sub\..\` to the next are nine links, not a reason to give up: both
    /// spellings of each target are judged once.
    #[cfg(windows)]
    #[test]
    fn a_chain_of_links_with_parent_names_is_followed_in_few_steps() {
        let (base, roots) = folders("link-chain");
        let folder = base.join("in");
        std::fs::create_dir_all(folder.join("sub")).unwrap();
        for n in 1..=9 {
            let target = if n == 9 { "sub".to_string() } else { format!(r"sub\..\l{}", n + 1) };
            if std::os::windows::fs::symlink_dir(&target, folder.join(format!("l{n}"))).is_err() {
                eprintln!("skipped: symbolic links can't be made here");
                let _ = std::fs::remove_dir_all(base);
                return;
            }
        }
        assert_eq!(roots.check(s(folder.join("l1").join("x.scraft")), Access::Read), Ok(()));
        let _ = std::fs::remove_dir_all(base);
    }

    /// A name that starts with one separator and no drive is a native or rooted name, whichever object directory it
    /// names (`\Device`, `\RPC Control`, `\BaseNamedObjects`, `\??`): a link to it is refused, and it is the same
    /// with the rest of the path after it.
    #[test]
    fn rooted_names_without_a_drive_are_native_names() {
        for p in
            [r"\Device", r"\Device\Mup\203.0.113.5\s", r"\RPC Control\remote", r"\BaseNamedObjects\x", r"\??\UNC\x\y", r"\GLOBAL??", r"\work", r"\"]
        {
            assert!(is_native_name(Path::new(p)), "{p}");
        }
        for p in [r"Device", r"work\x", r"C:\x", r"C:\Device", r"\\server\share", r"\\?\C:\x", ""] {
            assert!(!is_native_name(Path::new(p)), "{p}");
        }
    }

    /// A link whose text is a native NT name (`\Device\Mup\server\share`) isn't a local path just because
    /// `std` sees no prefix in it: it is refused as written, before it is joined onto the link's folder.
    #[cfg(windows)]
    #[test]
    fn a_link_to_a_native_device_name_is_refused() {
        let (base, roots) = folders("native-link");
        let link = base.join("in").join("native");
        if std::os::windows::fs::symlink_dir(r"\Device\Mup\203.0.113.5\s", &link).is_err()
            || std::fs::read_link(&link).ok().as_deref() != Some(std::path::Path::new(r"\Device\Mup\203.0.113.5\s"))
        {
            eprintln!("skipped: this system can't make that link, or stores its text differently");
            let _ = std::fs::remove_dir_all(base);
            return;
        }
        let e = roots.check(s(link.join("x.scraft")), Access::Read).unwrap_err();
        assert!(e.contains("device path"), "{e}");
        assert!(!e.contains("cannot resolve") && !e.to_ascii_lowercase().contains("os error"), "{e}");
        let _ = std::fs::remove_dir_all(base);
    }

    /// A link whose target ends in a period or a space (`remote.`) is refused as written: Win32 lookups trim
    /// that ending but the kernel follows the text as it is, so the two could name different things.
    #[cfg(windows)]
    #[test]
    fn a_link_to_a_name_windows_trims_is_refused() {
        let (base, roots) = folders("trimmed-link");
        let link = base.join("in").join("trimmed");
        if std::os::windows::fs::symlink_dir(r"remote.", &link).is_err() {
            eprintln!("skipped: symbolic links can't be made here");
            let _ = std::fs::remove_dir_all(base);
            return;
        }
        let e = roots.check(s(link.join("x.scraft")), Access::Read).unwrap_err();
        assert!(e.contains("name Windows trims"), "{e}");
        assert!(!e.contains("cannot resolve") && !e.to_ascii_lowercase().contains("os error"), "{e}");
        let _ = std::fs::remove_dir_all(base);
    }

    /// A link whose target is a reserved device name (`nul`) is refused as written: in a Win32 lookup that names the device,
    /// so the target joined onto the link's folder would not be the file the kernel follows the link to.
    #[cfg(windows)]
    #[test]
    fn a_link_to_a_reserved_device_name_is_refused() {
        let (base, roots) = folders("device-link");
        let link = base.join("in").join("device");
        if std::os::windows::fs::symlink_dir(r"nul", &link).is_err() {
            eprintln!("skipped: symbolic links can't be made here");
            let _ = std::fs::remove_dir_all(base);
            return;
        }
        let e = roots.check(s(link.join("x.scraft")), Access::Read).unwrap_err();
        assert!(e.contains("reserved device name"), "{e}");
        assert!(!e.contains("cannot resolve") && !e.to_ascii_lowercase().contains("os error"), "{e}");
        let _ = std::fs::remove_dir_all(base);
    }

    /// Two paths are joined with every component as written, `..` included, even onto a verbatim path.
    #[test]
    fn paths_are_joined_as_written() {
        assert_eq!(join_as_written(Path::new("/a/b"), Path::new("c/../d")), Path::new("/a/b/c/../d"));
        assert_eq!(join_as_written(Path::new("/a/b/"), Path::new("c")), Path::new("/a/b/c"));
        #[cfg(windows)]
        assert_eq!(join_as_written(Path::new(r"\\?\C:\work"), Path::new(r"remote\..\a.docx")).as_os_str(), r"\\?\C:\work\remote\..\a.docx");
    }

    /// A trailing separator is dropped from the last name only: the root, a `..` and the other names stay as written.
    #[test]
    fn a_trailing_separator_is_dropped_from_the_last_name_only() {
        assert_eq!(without_trailing_separator(Path::new("a/b/")), Path::new("a/b"));
        assert_eq!(without_trailing_separator(Path::new("a/b//")), Path::new("a/b"));
        assert_eq!(without_trailing_separator(Path::new("a/b")), Path::new("a/b"));
        assert_eq!(without_trailing_separator(Path::new("a/b/../c/")), Path::new("a/b/../c"));
        assert_eq!(without_trailing_separator(Path::new("a/b/../")), Path::new("a/b/../"));
        #[cfg(windows)]
        {
            assert_eq!(without_trailing_separator(Path::new(r"C:\")), Path::new(r"C:\"));
            assert_eq!(without_trailing_separator(Path::new(r"\\?\C:\work\remote\..\a")), Path::new(r"\\?\C:\work\remote\..\a"));
            assert_eq!(without_trailing_separator(Path::new(r"\\?\C:\work\remote\")), Path::new(r"\\?\C:\work\remote"));
        }
    }

    /// A path that names a link with a trailing separator (`remote\`) is judged as the link: Windows reads that as a
    /// folder to go into, and would follow the link to a network path to find out what it is.
    #[cfg(windows)]
    #[test]
    fn a_link_with_a_trailing_separator_is_judged_as_the_link() {
        let (base, roots) = folders("slashed-link");
        let link = base.join("in").join("slashed");
        if std::os::windows::fs::symlink_dir(r"\\203.0.113.5\s", &link).is_err() {
            eprintln!("skipped: symbolic links can't be made here");
            let _ = std::fs::remove_dir_all(base);
            return;
        }
        let e = roots.check(format!(r"{}\", link.display()), Access::Read).unwrap_err();
        assert!(e.contains("UNC"), "{e}");
        assert!(!e.contains("cannot resolve") && !e.to_ascii_lowercase().contains("os error"), "{e}");
        let _ = std::fs::remove_dir_all(base);
    }

    /// A path with a name that ends in a space (`remote \x`) is refused as given: Windows keeps that space in the
    /// middle of a path but trims it when it looks the folder up by itself, so the two could name different things.
    #[cfg(windows)]
    #[test]
    fn a_path_with_a_name_windows_trims_is_refused() {
        let (base, roots) = folders("trimmed-path");
        let e = roots.check(s(base.join("in").join("remote ").join("x.scraft")), Access::Read).unwrap_err();
        assert!(e.contains("name Windows trims"), "{e}");
        assert!(!e.contains("cannot resolve") && !e.to_ascii_lowercase().contains("os error"), "{e}");
        let _ = std::fs::remove_dir_all(base);
    }

    /// A link whose relative target goes through a missing folder and back (`missing\..\remote`) is
    /// judged with the `..` taken by name too, as Windows takes it: `remote` is a link to a network path.
    #[cfg(windows)]
    #[test]
    fn a_relative_link_through_a_missing_folder_still_reaches_the_network_check() {
        let (base, roots) = folders("unc-link-dotdot");
        let (remote, alias) = (base.join("in").join("remote"), base.join("in").join("alias"));
        if std::os::windows::fs::symlink_dir(r"\\203.0.113.5\s", &remote).is_err() {
            eprintln!("skipped: symbolic links can't be made here");
            let _ = std::fs::remove_dir_all(base);
            return;
        }
        assert!(std::os::windows::fs::symlink_dir(r"missing\..\remote", &alias).is_ok());
        let e = roots.check(s(alias.join("x.scraft")), Access::Read).unwrap_err();
        assert!(e.contains("UNC"), "{e}");
        assert!(!e.contains("cannot resolve") && !e.to_ascii_lowercase().contains("os error"), "{e}");
        let _ = std::fs::remove_dir_all(base);
    }

    /// A link whose text names a network path, or that has one as a folder on the way, is refused
    /// from that text before the link is followed: following it would contact the host.
    #[cfg(windows)]
    #[test]
    fn a_link_to_a_network_path_is_refused_before_it_is_followed() {
        let (base, roots) = folders("unc-link");
        let file_link = base.join("in/leak.scraft");
        if std::os::windows::fs::symlink_file(r"\\203.0.113.5\s\x.scraft", &file_link).is_err() {
            eprintln!("skipped: symbolic links can't be made here");
            let _ = std::fs::remove_dir_all(base);
            return;
        }
        let folder_link = base.join("in/folder-leak");
        assert!(std::os::windows::fs::symlink_dir(r"\\203.0.113.5\s", &folder_link).is_ok());
        for path in [file_link, folder_link.join("x.scraft")] {
            let e = roots.check(s(path.clone()), Access::Read).unwrap_err();
            assert!(e.contains("UNC"), "{}: {e}", path.display());
            assert!(!e.contains("cannot resolve") && !e.to_ascii_lowercase().contains("os error"), "{}: {e}", path.display());
        }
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

    /// Reserved device names are told with an extension, a colon and the superscript digits, and ordinary names are not.
    #[test]
    fn device_names() {
        for d in ["CON", "nul", "Com1", "LPT9.txt", "aux.scraft", "NUL ", "COM¹", "Lpt²", "lpt³.txt", "COM1:", "nul:x"] {
            assert!(is_device_name(d), "{d}");
        }
        for f in ["console", "com10", "COM0", "lpt", "a.scraft", "nul-x", "COM⁴", "com¹0", "console:x"] {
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
                // `prefs` and its `Prefs` are of this crate.
                let line = line.trim_start().replace("prefs::", "").replace("Prefs::", "");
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
