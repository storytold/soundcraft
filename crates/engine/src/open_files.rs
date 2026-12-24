//! How many files the system lets this program keep open.

/// What macOS takes at most (`OPEN_MAX`), also where its own limit says "unlimited".
#[cfg(unix)]
const ENOUGH: u64 = 10_240;

/// Asks the system for more open files, for a program to call as it starts. Every long file and long
/// render keeps one open, and an app opened from the macOS Finder gets 256: with more long ones than
/// that, some can't be opened and the session can no longer be saved. Never lowers the limit. Other
/// systems than macOS and Linux need nothing.
pub fn allow_many() {
    #[cfg(unix)]
    {
        use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};
        let now = getrlimit(Resource::Nofile);
        let wanted = now.maximum.map_or(ENOUGH, |most| most.min(ENOUGH));
        // (`None` is no limit)
        if now.current.is_none_or(|current| current >= wanted) {
            return;
        }
        if let Err(e) = setrlimit(Resource::Nofile, Rlimit { current: Some(wanted), maximum: now.maximum }) {
            log::warn!("the limit of open files stays at {:?}: {e}", now.current);
        }
    }
}
