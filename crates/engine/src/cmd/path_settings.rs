//! Session settings that name an output path for listening rather than for a track's output
//! (`key=path name` in `EditState::flags`): the Audition Path. Like a track output on the path,
//! such a setting follows the path's renames, goes back to its default when the path is deleted,
//! and keeps the path in use.

use soundcraft_model::{EditState, Session};

/// The settings, each a key of [`soundcraft_mix::path_setting`].
const PATH_SETTINGS: [&str; 1] = [soundcraft_mix::AUDITION_PATH_KEY];

/// Stores `path` as setting `key`, or takes the setting off (its default) with `None`. The name is
/// stored whole, as the path has it.
pub(super) fn store(edit: &mut EditState, key: &str, path: Option<&str>) {
    edit.flags.retain(|flag| flag.strip_prefix(key).is_none_or(|rest| !rest.starts_with('=')));
    if let Some(path) = path {
        edit.flags.insert(format!("{key}={path}"));
    }
}

/// Points every setting on the output path `old` (any case) at `new`, or back at its default.
pub(super) fn rename(s: &mut Session, old: &str, new: Option<&str>) {
    for key in PATH_SETTINGS {
        if soundcraft_mix::path_setting(s, key).is_some_and(|path| path.eq_ignore_ascii_case(old)) {
            store(&mut s.edit, key, new);
        }
    }
}

/// Whether a setting names the output path `name` (any case).
pub(super) fn name(s: &Session, name: &str) -> bool {
    PATH_SETTINGS.iter().any(|key| soundcraft_mix::path_setting(s, key).is_some_and(|path| path.eq_ignore_ascii_case(name)))
}
