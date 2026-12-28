//! Session settings that name an output path for listening rather than for a track's output
//! (`key=path name` in `EditState::flags`): the Audition Path. Like a track output on the path,
//! such a setting follows the path's renames, keeps the path in use, and becomes what it is set to
//! when the path is deleted.

use soundcraft_model::{EditState, Session};

/// The settings, each a key of [`soundcraft_mix::path_setting`] with what it becomes when its path is
/// deleted (`None`: its default). The Audition Path becomes No Output: previews of a path no
/// longer there are not heard elsewhere.
const PATH_SETTINGS: [(&str, Option<&str>); 1] = [(soundcraft_mix::AUDITION_PATH_KEY, Some(soundcraft_mix::AUDITION_NONE))];

/// Stores `path` as setting `key`, or takes the setting off (its default) with `None`. The name is
/// stored whole, as the path has it.
pub(super) fn store(edit: &mut EditState, key: &str, path: Option<&str>) {
    edit.flags.retain(|flag| flag.strip_prefix(key).is_none_or(|rest| !rest.starts_with('=')));
    if let Some(path) = path {
        edit.flags.insert(format!("{key}={path}"));
    }
}

/// Points every setting on the output path `old` (any case) at `new`, or, as `old` is deleted, at
/// what the setting becomes then.
pub(super) fn rename(s: &mut Session, old: &str, new: Option<&str>) {
    for (key, deleted) in PATH_SETTINGS {
        if names_path(s, key, deleted).is_some_and(|path| path.eq_ignore_ascii_case(old)) {
            store(&mut s.edit, key, new.or(deleted));
        }
    }
}

/// Whether a setting names the output path `name` (any case).
pub(super) fn name(s: &Session, name: &str) -> bool {
    PATH_SETTINGS.iter().any(|(key, deleted)| names_path(s, key, *deleted).is_some_and(|path| path.eq_ignore_ascii_case(name)))
}

/// The path setting `key` names: not No Output, for a setting that becomes No Output when its path
/// is deleted (the only kind there is: one with another word would need that word here), also where
/// a session file has a path called by the No Output words.
fn names_path<'a>(s: &'a Session, key: &str, deleted: Option<&str>) -> Option<&'a str> {
    // An empty value names no path either, also one a session file holds without a name.
    soundcraft_mix::path_setting(s, key).filter(|path| !path.trim().is_empty() && (deleted.is_none() || !soundcraft_mix::names_no_output(path)))
}
