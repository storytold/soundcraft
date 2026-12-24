//! The rename forms: Rename Track, Rename Clip, Name Key and Auto Rename's Rename Selected Clips, as craft-ui's shared parameter
//! dialog on the app's dialog host, opened and answered by [`setup_forms`](super::setup_forms). This module holds their
//! rows, values and commands.

use super::{Dialog, StripNames};
use craft_ui::patterns::form_dialogs::{DialogFields, FieldValue, Param, ParamKind};
use serde_json::{Value, json};

/// Whether `d` is one of the rename forms.
pub(super) fn handles(d: &Dialog) -> bool {
    matches!(d, Dialog::RenameTrack { .. } | Dialog::RenameClip { .. } | Dialog::NameKey { .. } | Dialog::AutoRename { .. })
}

/// The command the rename form `d` runs: the key of its shared dialog.
pub(super) fn command(d: &Dialog) -> &'static str {
    match d {
        Dialog::RenameTrack { .. } => "track.rename",
        Dialog::RenameClip { .. } => "clip.rename",
        Dialog::NameKey { .. } => "midi.key_names",
        _ => "clip.auto_rename",
    }
}

/// Which track, clips or key the rename form `d` is for, so a rename of another one set in its place opens anew.
pub(super) fn instance(d: &Dialog) -> u64 {
    use std::hash::{Hash, Hasher};
    match d {
        Dialog::RenameTrack { id, .. } => id.0,
        Dialog::RenameClip { id, .. } => id.0,
        Dialog::NameKey { track, key, .. } => track.0.wrapping_mul(128).wrapping_add(u64::from(*key)),
        Dialog::AutoRename { clips, .. } => {
            let mut h = std::hash::DefaultHasher::new();
            clips.hash(&mut h);
            h.finish()
        }
        _ => 0,
    }
}

/// The form's rows; Auto Rename's line naming the first clip follows them ([`example`]). The Name field takes the focus with its text selected, so typing replaces the old name.
pub(super) fn params(d: &Dialog) -> Vec<Param> {
    let text = |s: &str| crate::localization::text(s).to_owned();
    match d {
        Dialog::RenameTrack { name, .. } | Dialog::RenameClip { name, .. } => {
            vec![Param::new("name", text("Name"), ParamKind::text(name.clone())).select_on_focus()]
        }
        Dialog::NameKey { key, name, .. } => {
            let label = crate::localized_format!("Name for {key}", key = soundcraft_midi::note_name(*key));
            vec![Param::new("name", label, ParamKind::text(name.clone())).select_on_focus()]
        }
        Dialog::AutoRename { names, .. } => {
            let [number, zeros] = super::AUTO_NAME_LABELS;
            vec![
                Param::content_line("intro", text("Text for naming the clips that editing makes from the selected clips:")),
                Param::new("name", text("Name"), ParamKind::text(names.name.clone())),
                Param::new("number", text(number), ParamKind::int(Some(0), Some(max_i64(StripNames::MAX_NUMBER)), max_i64(names.number))),
                Param::new("zeros", text(zeros), ParamKind::int(Some(0), Some(max_i64(StripNames::MAX_ZEROS)), max_i64(names.zeros))),
                Param::new("suffix", text("Suffix"), ParamKind::text(names.suffix.clone())),
            ]
        }
        _ => Vec::new(),
    }
}

/// `n` as a form's whole number; the limits it comes under fit.
fn max_i64(n: impl TryInto<i64>) -> i64 {
    n.try_into().unwrap_or(i64::MAX)
}

/// The line under Auto Rename's rows: the name the first clip gets with `fields`, or that a blank name renames nothing.
pub(super) fn example(fields: &DialogFields) -> Param {
    let mut names = StripNames::default();
    store_names(&mut names, fields);
    let line = if names.name.trim().is_empty() {
        crate::localization::text("Without a name, the clips keep their names.").to_owned()
    } else {
        crate::localized_format!("First clip: {}", names.clip_name(0))
    };
    Param::read_only_text("example", "", line).full_width()
}

/// The dialog's values as the form's fields.
pub(super) fn fields(d: &Dialog) -> DialogFields {
    match d {
        Dialog::RenameTrack { name, .. } | Dialog::RenameClip { name, .. } | Dialog::NameKey { name, .. } => {
            DialogFields::from_pairs([("name", FieldValue::Text(name.clone()))])
        }
        Dialog::AutoRename { names, .. } => DialogFields::from_pairs([
            ("name", FieldValue::Text(names.name.clone())),
            ("number", FieldValue::Int(max_i64(names.number))),
            ("zeros", FieldValue::Int(max_i64(names.zeros))),
            ("suffix", FieldValue::Text(names.suffix.clone())),
        ]),
        _ => DialogFields::new(),
    }
}

/// Copies Auto Rename's `fields` into `names`; a number out of its range leaves the old one.
fn store_names(names: &mut StripNames, fields: &DialogFields) {
    if let Some(s) = fields.text("name") {
        s.clone_into(&mut names.name);
    }
    if let Some(n) = fields.int("number").and_then(|n| u64::try_from(n).ok()).filter(|n| *n <= StripNames::MAX_NUMBER) {
        names.number = n;
    }
    if let Some(n) = fields.int("zeros").and_then(|n| usize::try_from(n).ok()).filter(|n| *n <= StripNames::MAX_ZEROS) {
        names.zeros = n;
    }
    if let Some(s) = fields.text("suffix") {
        s.clone_into(&mut names.suffix);
    }
}

/// Writes the form's edited `fields` back into `d`.
pub(super) fn store(d: &mut Dialog, fields: &DialogFields) {
    match d {
        Dialog::RenameTrack { name, .. } | Dialog::RenameClip { name, .. } | Dialog::NameKey { name, .. } => {
            if let Some(s) = fields.text("name") {
                s.clone_into(name);
            }
        }
        Dialog::AutoRename { names, .. } => store_names(names, fields),
        _ => {}
    }
}

/// The command OK runs with the values `d` holds, as the dialog ran it before it was a shared form.
pub(super) fn action(d: &Dialog) -> Option<(String, Value)> {
    match d {
        Dialog::RenameTrack { id, name } => Some(("track.rename".into(), json!({"track": id.0, "name": name}))),
        Dialog::RenameClip { id, name } => Some(("clip.rename".into(), json!({"clip": id.0, "name": name}))),
        Dialog::NameKey { track, key, name } => Some(("midi.key_names".into(), json!({"track": track.0, "names": {key.to_string(): name}}))),
        Dialog::AutoRename { clips, names } => Some(super::auto_rename_action(clips, names)),
        _ => None,
    }
}
