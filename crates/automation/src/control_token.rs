//! The token of a `soundcraft --control` channel (#877).
//!
//! Each run of the desktop app with `--control <port>` makes a fresh token and keeps it in a file
//! only the user can read ([`issue`]): `control-<port>.token` in the settings folder, or
//! `soundcraft-control-<port>.token` in the temp folder for a run without one. A client signs in
//! with it before its first request; [`candidates`] is how `soundcraft-cli app` and `mcp --connect`
//! read it. A program that can't read the user's files (a web page, another user) can't sign in.

use std::path::{Path, PathBuf};

use craft_automation::security;
use soundcraft_engine::file_access;

/// Names a token file other than the default ones ([`candidates`]).
pub const TOKEN_FILE_VAR: &str = "SOUNDCRAFT_CONTROL_TOKEN_FILE";

/// How long the app lets a signed-in `--control` connection sit idle before it closes it, without a
/// reply. Clients that keep a connection between calls don't use it for more than part of this.
pub const IDLE_CLOSE: std::time::Duration = std::time::Duration::from_secs(10 * 60);

/// Where the channel on `port` keeps its token: in the settings folder `settings`, or in the temp
/// folder when there is none.
pub fn token_file(settings: Option<&Path>, port: u16) -> PathBuf {
    match settings {
        Some(dir) => dir.join(format!("control-{port}.token")),
        None => std::env::temp_dir().join(format!("soundcraft-control-{port}.token")),
    }
}

/// Why [`issue`] failed, and whether trying again can help.
#[derive(Debug, PartialEq, Eq)]
pub struct IssueError {
    /// What went wrong, naming the file or folder.
    pub message: String,
    /// `false` when the folder can't be made or the old token can't be replaced: that fails the
    /// same way next time. `true` for the owner-only create, which the helper tool can fail by
    /// missing its time limit on a loaded machine (#3801); craft-libs doesn't tell that from its
    /// other failures, so they are tried again too.
    pub retry: bool,
}

impl std::fmt::Display for IssueError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// A fresh token for the channel on `port`, in a new file only the user can read
/// ([`token_file`]); a file an earlier run left there is replaced. Returns the file and the token.
pub fn issue(settings: Option<&Path>, port: u16) -> Result<(PathBuf, String), IssueError> {
    let path = token_file(settings, port);
    // The app's own file, whatever folders a request is confined to.
    file_access::unconfined(|| {
        let lasting = |message: String| IssueError { message, retry: false };
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| lasting(format!("{}: {e}", dir.display())))?;
        }
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(lasting(format!("{}: cannot replace the old control token: {e}", path.display()))),
        }
        // Creates the file owner-only (0600 on Unix, the user and SYSTEM on Windows).
        let token = security::server_token(None, Some(&path)).map_err(|e| IssueError { message: e.to_string(), retry: true })?;
        Ok((path, token))
    })
}

/// Where the app keeps its token, and how to name it to a client: the end of every message about
/// a missing or refused control token. The CLI doesn't guess the app's folder (a portable app
/// keeps it beside itself), so the person points at the file.
pub const WHERE_THE_TOKEN_IS: &str = "SoundCraft prints the file it keeps its token in as SOUNDCRAFT_CONTROL_TOKEN_FILE=<path> when it starts \
(in its settings folder, in SoundCraftData beside a portable app, or in the temp folder); \
set SOUNDCRAFT_CONTROL_TOKEN_FILE to that file (soundcraft-cli app also takes it as --token-file)";

/// What [`candidates`] found: the tokens to try, best first, and the errors of the token files
/// that were there but couldn't be read, which a failed sign-in reports.
#[derive(Debug, PartialEq, Eq)]
pub struct Candidates {
    pub tokens: Vec<String>,
    pub unread: Vec<String>,
}

/// The tokens a client tries on the channel on `port`, best first. A file named by `named`
/// (`--token-file`), else by `$SOUNDCRAFT_CONTROL_TOKEN_FILE`, is the only one. Otherwise the
/// settings folder's and the temp folder's files that exist, newest first, so a file an earlier
/// run left behind doesn't hide the current run's, and the other is tried if the newest is
/// refused (its time may be off after a clock change). Each file must be the user's own (the same
/// checks the app made creating it).
pub fn candidates(named: Option<&Path>, settings: Option<&Path>, port: u16) -> Result<Candidates, String> {
    let given = named.map(Path::to_path_buf).or_else(|| std::env::var_os(TOKEN_FILE_VAR).filter(|v| !v.is_empty()).map(PathBuf::from));
    candidates_in(given, &[token_file(settings, port), token_file(None, port)], port)
}

/// [`candidates`], with the file named (`given`) and the default places (`defaults`).
fn candidates_in(given: Option<PathBuf>, defaults: &[PathBuf], port: u16) -> Result<Candidates, String> {
    let read =
        |path: &Path| file_access::unconfined(|| security::given_server_token(None, Some(path))).map_err(|e| format!("{}: {e}", path.display()));
    if let Some(path) = given {
        return read(&path).map(|token| Candidates { tokens: vec![token], unread: vec![] }).map_err(|e| format!("{e}. {WHERE_THE_TOKEN_IS}"));
    }
    let mut tokens = vec![];
    let mut errors = vec![];
    for path in newest_first(defaults) {
        match read(&path) {
            Ok(token) if !tokens.contains(&token) => tokens.push(token),
            Ok(_) => {}
            Err(e) => errors.push(e),
        }
    }
    if tokens.is_empty() {
        let why = if errors.is_empty() { format!("no control token for port {port}") } else { errors.join("; ") };
        return Err(format!("{why}: start SoundCraft with --control {port}. {WHERE_THE_TOKEN_IS}"));
    }
    Ok(Candidates { tokens, unread: errors })
}

/// The files in `paths` that exist, most recently written first.
fn newest_first(paths: &[PathBuf]) -> Vec<PathBuf> {
    let mut found: Vec<_> =
        paths.iter().filter_map(|p| std::fs::metadata(p).ok().filter(std::fs::Metadata::is_file).map(|m| (m.modified().ok(), p.clone()))).collect();
    found.sort_by_key(|(modified, _)| std::cmp::Reverse(*modified));
    found.into_iter().map(|(_, p)| p).collect()
}

/// Removes the token file a run made ([`issue`]), when it quits: a later client finds no token
/// rather than an old one.
pub fn remove(path: &Path) {
    let _ = file_access::unconfined(|| std::fs::remove_file(path));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh folder for one test.
    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("sc-control-token-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn candidates_of(tokens: &[&String]) -> Candidates {
        Candidates { tokens: tokens.iter().map(|t| (*t).clone()).collect(), unread: vec![] }
    }

    /// Every run gets a new token, and a client finds the current one.
    #[test]
    fn each_run_issues_a_new_token_that_clients_find() {
        let dir = folder("runs");
        let (file, first) = issue(Some(&dir), 7979).unwrap();
        assert!(file.starts_with(&dir));
        assert_eq!(candidates_in(None, std::slice::from_ref(&file), 7979), Ok(candidates_of(&[&first])));
        let (_, second) = issue(Some(&dir), 7979).unwrap();
        assert_ne!(first, second, "a new run reuses the old token");
        assert_eq!(candidates_in(None, std::slice::from_ref(&file), 7979), Ok(candidates_of(&[&second])));
        remove(&file);
        let e = candidates_in(None, &[file], 7979).unwrap_err();
        assert!(e.contains("--token-file"), "the message doesn't say how to name the file: {e}");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A token an earlier run left in one place doesn't hide the current run's in the other: the
    /// newest comes first and the other after it. A file named by the variable is the only one.
    #[test]
    fn the_newest_token_file_comes_first_and_a_named_one_alone() {
        let (old_dir, new_dir, named_dir) = (folder("old"), folder("new"), folder("named"));
        let (old, old_token) = issue(Some(&old_dir), 7979).unwrap();
        let (current, token) = issue(Some(&new_dir), 7979).unwrap();
        let earlier = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
        std::fs::OpenOptions::new().write(true).open(&old).unwrap().set_modified(earlier).unwrap();
        for order in [[old.clone(), current.clone()], [current.clone(), old.clone()]] {
            assert_eq!(candidates_in(None, &order, 7979), Ok(candidates_of(&[&token, &old_token])));
        }
        let (named, named_token) = issue(Some(&named_dir), 7979).unwrap();
        assert_eq!(candidates_in(Some(named), &[old, current], 7979), Ok(candidates_of(&[&named_token])));
        let e = candidates_in(Some(named_dir.join("missing.token")), &[], 7979).unwrap_err();
        assert!(e.contains("missing.token") && e.contains("--token-file"), "{e}");
        for dir in [old_dir, new_dir, named_dir] {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    /// A file that can't be read isn't forgotten when another one yields a token: a failed sign-in
    /// can then say so.
    #[test]
    fn a_token_file_that_cannot_be_read_is_reported_beside_the_others() {
        let (good_dir, bad_dir) = (folder("readable"), folder("unreadable"));
        let (good, token) = issue(Some(&good_dir), 7979).unwrap();
        // A file with no token in it is no token file.
        let (bad, _) = issue(Some(&bad_dir), 7979).unwrap();
        std::fs::write(&bad, b"").unwrap();
        let found = candidates_in(None, &[good, bad.clone()], 7979).unwrap();
        assert_eq!(found.tokens, vec![token]);
        assert!(found.unread.len() == 1 && found.unread[0].contains(&bad.display().to_string()), "{:?}", found.unread);
        for dir in [good_dir, bad_dir] {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}
