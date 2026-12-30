//! Names for the keys of a MIDI track, "Kick" on C1 say: the MIDI Editor shows them on its piano keys and the Step Sequencer on
//! its rows. They live in `edit.flags`, one per named key.
use super::event_more::midi_target;
use super::more_util::{set_text, track_key};
use super::{CommandSpec, bad, flag_param, has_tracks};
use crate::{Engine, Result, cmd};
use serde_json::{Value, json};
use soundcraft_model::{EditState, Session, TrackId};
use std::collections::{BTreeMap, BTreeSet};

const CMD: &str = "midi.key_names";
const LONGEST: usize = 40;

pub fn specs() -> Vec<CommandSpec> {
    vec![cmd!(
        "midi.key_names",
        "Key Names",
        [],
        None,
        "{track? (default: the first selected MIDI track), clear?: bool, general_midi?: bool, names?: {\"0\"-\"127\": name}} — names for the keys of a MIDI track. clear removes them all, general_midi names the unnamed General MIDI percussion keys, names sets single ones, cut at 40 characters (null or empty removes one), in that order; without them nothing changes → {track, names}",
        has_tracks,
        key_names
    )]
}

fn of_track(track: TrackId) -> String {
    track_key("midi.key_name", track, "")
}

/// `name` as a key keeps it, also when a session file has another: one line, not too long to draw. `None` if nothing is left.
fn tidy(name: &str) -> Option<String> {
    let text = name.trim_matches(|c: char| c.is_whitespace() || c.is_control()).chars();
    let name: String = text.map(|c| if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') { ' ' } else { c }).take(LONGEST).collect();
    Some(name.trim_end().to_owned()).filter(|name| !name.is_empty())
}

/// The named keys of `track`, by note.
pub fn midi_key_names(edit: &EditState, track: TrackId) -> BTreeMap<u8, String> {
    let prefix = of_track(track);
    let named = edit.flags.range(prefix.clone()..).map_while(|flag| flag.strip_prefix(&prefix));
    named.filter_map(|key| key.split_once('=')).filter_map(|(note, name)| Some((note_number(note)?, tidy(name)?))).collect()
}

/// The flags that name the keys of `copy` as `edit` names those of `track`.
pub(super) fn key_names_of_copy(edit: &EditState, track: TrackId, copy: TrackId) -> Vec<String> {
    midi_key_names(edit, track).into_iter().map(|(note, name)| format!("{}{note}={name}", of_track(copy))).collect()
}

/// Drops the names of tracks that are not in the session.
pub(super) fn drop_key_names_without_a_track(s: &mut Session) {
    let tracks: BTreeSet<u64> = s.tracks.iter().map(|t| t.id.0).collect();
    let track_of = |flag: &str| flag.strip_prefix("midi.key_name.")?.split('.').next()?.parse::<u64>().ok();
    s.edit.flags.retain(|flag| track_of(flag).is_none_or(|track| tracks.contains(&track)));
}

fn note_number(note: &str) -> Option<u8> {
    note.parse().ok().filter(|n| *n < 128)
}

fn key_names(e: &mut Engine, p: &Value) -> Result<Value> {
    let track = midi_target(e, p, CMD)?;
    let before = midi_key_names(&e.session().edit, track);
    let mut names = if flag_param(p, CMD, "clear")? { BTreeMap::new() } else { before.clone() };
    if flag_param(p, CMD, "general_midi")? {
        for note in 0..128 {
            if let Some(name) = soundcraft_midi::gm_drum_name(note) {
                names.entry(note).or_insert_with(|| name.to_owned());
            }
        }
    }
    match p.get("names") {
        None | Some(Value::Null) => {}
        Some(Value::Object(given)) => {
            for (note, name) in given {
                let note = note_number(note).ok_or_else(|| bad(CMD, format!("`{note}` is not a note from 0 to 127")))?;
                let name = match name {
                    Value::Null => "",
                    name => name.as_str().ok_or_else(|| bad(CMD, "a name must be text, or null to remove it"))?,
                };
                match tidy(name) {
                    Some(name) => names.insert(note, name),
                    None => names.remove(&note),
                };
            }
        }
        Some(_) => return Err(bad(CMD, "`names` must be an object of notes and their names")),
    }
    if names != before {
        let (edit, prefix) = (&mut e.session_mut().edit, of_track(track));
        edit.flags.retain(|flag| !flag.starts_with(&prefix));
        for (note, name) in &names {
            set_text(edit, &format!("{prefix}{note}"), Some(name));
        }
    }
    Ok(json!({"track": track, "names": names}))
}
