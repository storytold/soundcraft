//! The command registry. One module per menu area; each exposes `specs()`.

use crate::{Engine, EngineError, Result};
pub(crate) use midi::NoteSteps;
use orion_model::{ClipId, TrackId};
use orion_time::{Range, Samples};
use serde_json::Value;
use std::sync::OnceLock;

pub use track_paths::{PathRef, PathView, feeds_output, path_view, tracks_using_path};

mod aaf;
pub mod audio_edit;
mod audio_midi;
mod audiosuite;
mod auto_rename;
pub mod beats;
pub(crate) mod clap;
mod clip;
mod clip_list;
mod clip_more;
mod downmix;
mod edit;
mod edit_more;
mod event;
pub use event::{BAR_NUMBERS, marker_target};
pub use track_more::trim_param;
pub mod clip_sound;
pub mod daft_mug;
pub(crate) mod event_more;
mod file;
pub mod folder_block;
mod group_track;
pub mod guitar;
mod health;
pub(crate) mod impulse;
mod impulse_library;
mod insert_sections;
mod instrument;
mod merge_strip;
mod midi;
pub(crate) mod midi_clipboard;
mod midi_ctrl;
mod midi_drums;
mod midi_feel;
mod midi_overlaps;
mod midi_range;
mod midi_set;
mod mix;
pub use mix::headphones;
pub(crate) mod more_util;
mod options;
mod pan_guide;
mod param_key;
mod plugin_params;
mod plugin_presets;
mod plugin_state;
mod plugins;
pub mod preamp;
mod query;
pub mod relay;
mod room_tone;
pub(crate) mod sampler;
pub mod score;
mod setup_more;
pub mod spectral;
mod steps;
mod strip_silence;
mod surround;
mod tab;
pub mod tempo_find;
pub(crate) mod track;
pub(crate) mod track_more;
mod track_paths;
mod track_rename;
pub mod transcript;
mod transport;
mod video;
pub(crate) mod view;
mod view_more;
mod vst3;
pub mod warp;
mod width_pan;
mod zoom_toggle;

/// See [`Engine::plugin_slots_moved`].
pub(crate) fn plugin_slots_moved(e: &Engine, id: &str, p: &Value) -> Vec<(TrackId, usize)> {
    mix::plugin_slots_moved(e, id, p)
}

/// See [`Engine::plugin_slots_taken`].
pub(crate) fn plugin_slots_taken(e: &Engine, id: &str, p: &Value) -> Vec<(TrackId, usize)> {
    mix::plugin_slots_taken(e, id, p)
}

pub use mix::{send_level_target, send_slot_target};

#[cfg(test)]
mod panic_probe {
    use super::*;
    use crate::cmd;

    pub fn specs() -> Vec<CommandSpec> {
        vec![cmd!(noundo "test.panic_probe", "Panic Probe", [], None, "{}", always, probe)]
    }

    fn probe(e: &mut Engine, p: &Value) -> Result<Value> {
        if p.get("panic").is_none() {
            return Ok(Value::Null);
        }
        e.clipboard.length = 123;
        e.message("probe");
        e.transport_requests.push(crate::TransportRequest::Play);
        e.last_selection = Some((orion_time::Range::new(0, 10), Vec::new()));
        panic!("probe")
    }
}

#[cfg(test)]
pub(crate) use clap::leave_out_system_plugin_folders;
pub use clip::elastic_ratio;
pub use clip_more::is_looped;
pub use event_more::{BEAT_ANALYSIS_MAX_MINUTES, MIDI_OFFSET_SECONDS, identify_start_tick};
pub use file::{adm_job, bounce_job};
pub use group_track::{can_have_group_track, group_track};
pub(crate) use impulse_library::Run as ImpulseRun;
pub use insert_sections::{INSERT_SECTIONS, InsertSection, SECTION_SLOTS};
pub(crate) use midi::reference_kept_by_undo as midi_reference_kept_by_undo;
pub(crate) use midi::sort_edited_notes;
pub(crate) use midi::{FREE_KEY as MIDI_EDITOR_FREE, KEPT_BY_UNDO as MIDI_EDITOR_KEPT_BY_UNDO};
pub use midi::{
    MAX_FRET, MidiEditorTool, MidiEditorView, STANDARD_TUNING, fret_pitch, midi_editor_magnet, midi_editor_note_names, midi_reference_tracks,
    scientific_note_name,
};
pub use midi_drums::{Drum, midi_drum_rows};
pub use midi_feel::{midi_editor_held_key, midi_editor_key, midi_editor_root, midi_has_own_groove};
pub use mix::{DEFAULT_GROUP_ATTRIBUTES, GROUP_ATTRIBUTES, GroupAttribute, group_members};
pub use options::NO_QUICK_PUNCH;

pub(crate) use edit::remember_selection;
pub(crate) use mix::{LinkedMoves, current_value};
pub use mix::{route_to_track_destinations, route_to_track_refusal};
pub use strip_silence::strip_silence_scan;
pub use tab::tab_stop_ahead;
pub use track::{can_merge_to_stereo, duplicate_group_name, group_show_only_available, group_show_only_changes, groups_suspended};

pub type Run = fn(&mut Engine, &Value) -> Result<Value>;
/// `Err(reason)` = disabled.
pub type Enabled = fn(&Engine) -> std::result::Result<(), String>;

/// A registered command.
pub struct CommandSpec {
    pub id: &'static str,
    pub label: &'static str,
    /// Menu path, e.g. `["Edit", "Trim"]`; empty = not in menus.
    pub menu: &'static [&'static str],
    pub shortcut: Option<&'static str>,
    /// Human/agent parameter documentation.
    pub params: &'static str,
    pub enabled: Enabled,
    pub run: Run,
    pub journal: bool,
    pub undoable: bool,
    /// Only touches `edit.zoom`, through `Engine::zoom_mut`.
    pub view: bool,
}

/// Serializable description of a command.
#[derive(Debug, Clone, serde::Serialize)]
pub struct CommandInfo {
    pub id: String,
    pub label: String,
    pub menu: Vec<String>,
    pub shortcut: Option<String>,
    pub params: String,
    pub enabled: bool,
    pub disabled_reason: Option<String>,
}

impl CommandSpec {
    pub fn info(&self, e: &Engine) -> CommandInfo {
        // `Engine::execute` refuses what waits for a take before it asks `enabled`.
        let en = if e.blocked_while_recording(self.id) { Err("stop recording first".to_string()) } else { (self.enabled)(e) };
        CommandInfo {
            id: self.id.into(),
            label: self.label.into(),
            menu: self.menu.iter().map(ToString::to_string).collect(),
            shortcut: self.shortcut.map(str::to_string),
            params: self.params.into(),
            enabled: en.is_ok(),
            disabled_reason: en.err(),
        }
    }
}

/// `cmd!(id, label, [menu…], shortcut, params, enabled, run)`; `query`/`noundo`/`view`/`live`
/// variants. A `live` command changes runtime state beside the document (an audition), so it is
/// neither journaled nor undone.
#[macro_export]
macro_rules! cmd {
    (query $($t:tt)*) => { $crate::cmd!(@spec false, false, false; $($t)*) };
    (noundo $($t:tt)*) => { $crate::cmd!(@spec true, false, false; $($t)*) };
    (view $($t:tt)*) => { $crate::cmd!(@spec false, false, true; $($t)*) };
    (live $($t:tt)*) => { $crate::cmd!(@spec false, false, false; $($t)*) };
    (@spec $journal:literal, $undoable:literal, $view:literal; $id:literal, $label:literal, [$($m:literal),*], $sc:expr, $params:literal, $en:expr, $run:expr) => {
        $crate::cmd::CommandSpec { id: $id, label: $label, menu: &[$($m),*], shortcut: $sc, params: $params, enabled: $en, run: $run, journal: $journal, undoable: $undoable, view: $view }
    };
    ($id:literal, $($t:tt)*) => { $crate::cmd!(@spec true, true, false; $id, $($t)*) };
}

pub fn command_specs() -> &'static [CommandSpec] {
    static SPECS: OnceLock<Vec<CommandSpec>> = OnceLock::new();
    SPECS.get_or_init(|| {
        let mut v = Vec::new();
        v.extend(file::specs());
        v.extend(aaf::specs());
        v.extend(edit::specs());
        v.extend(edit_more::specs());
        v.extend(folder_block::specs());
        v.extend(view::specs());
        v.extend(track::specs());
        v.extend(track_rename::specs());
        v.extend(clip::specs());
        v.extend(event::specs());
        v.extend(mix::specs());
        v.extend(options::specs());
        v.extend(pan_guide::specs());
        v.extend(downmix::specs());
        v.extend(transport::specs());
        v.extend(tab::specs());
        v.extend(query::specs());
        v.extend(health::specs());
        v.extend(audiosuite::specs());
        v.extend(audio_midi::specs());
        v.extend(midi::specs());
        v.extend(midi_range::specs());
        v.extend(midi_clipboard::specs());
        v.extend(midi_overlaps::specs());
        v.extend(midi_set::specs());
        v.extend(midi_ctrl::specs());
        v.extend(midi_feel::specs());
        v.extend(midi_drums::specs());
        v.extend(steps::specs());
        v.extend(view_more::specs());
        v.extend(track_more::specs());
        v.extend(track_paths::specs());
        v.extend(clip_more::specs());
        v.extend(clip_list::specs());
        v.extend(auto_rename::specs());
        v.extend(event_more::specs());
        v.extend(setup_more::specs());
        v.extend(clap::specs());
        v.extend(vst3::specs());
        v.extend(surround::specs());
        v.extend(plugin_params::specs());
        v.extend(plugin_presets::specs());
        v.extend(plugin_state::specs());
        v.extend(plugins::specs());
        v.extend(instrument::specs());
        v.extend(sampler::specs());
        v.extend(daft_mug::specs());
        v.extend(impulse::specs());
        v.extend(impulse_library::specs());
        v.extend(relay::specs());
        v.extend(video::specs());
        v.extend(zoom_toggle::specs());
        v.extend(strip_silence::specs());
        v.extend(room_tone::specs());
        v.extend(transcript::specs());
        v.extend(beats::specs());
        v.extend(warp::specs());
        v.extend(preamp::specs());
        v.extend(guitar::specs());
        v.extend(score::specs());
        v.extend(tempo_find::specs());
        v.extend(audio_edit::specs());
        v.extend(spectral::specs());
        #[cfg(test)]
        v.extend(panic_probe::specs());
        v
    })
}

pub fn find_command(id: &str) -> Option<&'static CommandSpec> {
    command_specs().iter().find(|c| c.id == id)
}

/// Commands only the open desktop window runs, as it is their subject: this registry doesn't
/// have them. The UI crate checks that it registers each one.
pub const WINDOW_ONLY: &[&str] = &["window.plugin", "window.plugin_close", "window.plugin_keep"];

/// Commands that start playback or recording. This registry has them, but all they do is ask the open
/// window's audio engine to start.
const STARTS_TRANSPORT: &[&str] =
    &["transport.play", "transport.toggle", "transport.record", "transport.half_speed", "transport.play_selection", "edit.play_timeline"];

/// Whether `id` does nothing without the open window: one of [`WINDOW_ONLY`], or a command that starts
/// playback or recording. A caller without the window (the CLI, headless MCP) says so instead of calling
/// it an unknown command or answering as if it had played; any other unknown id stays unknown.
pub fn needs_window(id: &str) -> bool {
    WINDOW_ONLY.contains(&id) || STARTS_TRANSPORT.contains(&id)
}

// ---- enablement --------------------------------------------------------------------------

pub fn always(_: &Engine) -> std::result::Result<(), String> {
    Ok(())
}

pub fn has_tracks(e: &Engine) -> std::result::Result<(), String> {
    if e.session().tracks.is_empty() { Err("the session has no tracks".into()) } else { Ok(()) }
}

pub fn has_selection(e: &Engine) -> std::result::Result<(), String> {
    let s = e.session();
    if s.edit.selected_tracks.is_empty() && s.edit.selected_clips.is_empty() { Err("nothing is selected".into()) } else { Ok(()) }
}

pub fn has_range(e: &Engine) -> std::result::Result<(), String> {
    let s = e.session();
    if (s.edit.selected_tracks.is_empty() || s.edit.selection.is_empty()) && s.edit.selected_clips.is_empty() {
        Err("make an edit selection first".into())
    } else {
        Ok(())
    }
}

pub fn can_undo(e: &Engine) -> std::result::Result<(), String> {
    if e.can_undo() { Ok(()) } else { Err("nothing to undo".into()) }
}

pub fn can_redo(e: &Engine) -> std::result::Result<(), String> {
    if e.can_redo() { Ok(()) } else { Err("nothing to redo".into()) }
}

pub fn has_clipboard(e: &Engine) -> std::result::Result<(), String> {
    if e.clipboard.tracks.is_empty() { Err("the clipboard is empty".into()) } else { Ok(()) }
}

// ---- params ------------------------------------------------------------------------------

pub fn bad(cmd: &str, msg: impl Into<String>) -> EngineError {
    EngineError::BadParams(cmd.to_string(), msg.into())
}

pub(crate) fn validate_automation_target(e: &Engine, cmd: &str, tracks: &[TrackId], param: &orion_model::AutoParam) -> Result<()> {
    for t in tracks {
        if let Some((plugin, id)) = e.session().track(*t).and_then(|tr| not_automatable(tr, param)) {
            return Err(bad(cmd, format!("{plugin} parameter `{id}` is not automatable")));
        }
    }
    Ok(())
}

/// The name of the plug-in in `param`'s slot on `track` and the parameter's id, when that plug-in
/// marks the parameter as not automatable.
pub(crate) fn not_automatable<'a>(track: &orion_model::Track, param: &'a orion_model::AutoParam) -> Option<(&'static str, &'a str)> {
    let orion_model::AutoParam::Plugin { slot, param } = param else { return None };
    let ins = orion_model::TrackPlugins::plugin_at(track, *slot)?;
    let info = clap::plugin_info(&ins.plugin)?;
    (!info.param(param)?.automatable).then_some((info.name, param.as_str()))
}

pub fn f64_or(p: &Value, key: &str, d: f64) -> f64 {
    p.get(key).and_then(Value::as_f64).filter(|v| v.is_finite()).unwrap_or(d)
}

pub fn f32_or(p: &Value, key: &str, d: f32) -> f32 {
    f64_or(p, key, f64::from(d)) as f32
}

pub fn i64_or(p: &Value, key: &str, d: i64) -> i64 {
    p.get(key).and_then(|v| v.as_i64().or_else(|| v.as_f64().filter(|f| f.is_finite()).map(|f| f.round() as i64))).unwrap_or(d)
}

pub fn bool_or(p: &Value, key: &str, d: bool) -> bool {
    p.get(key).and_then(Value::as_bool).unwrap_or(d)
}

/// A yes-or-no parameter read strictly: absent or `false` is false, `true` is true, and anything
/// else (a string such as `"true"`, a number, null) is refused, so a command can check it before
/// changing anything rather than reading a malformed value as false.
pub fn flag_param(p: &Value, cmd: &str, key: &str) -> Result<bool> {
    match p.get(key) {
        None | Some(Value::Bool(false)) => Ok(false),
        Some(Value::Bool(true)) => Ok(true),
        Some(_) => Err(bad(cmd, format!("`{key}` must be true or false"))),
    }
}

pub fn str_param<'a>(p: &'a Value, key: &str) -> Option<&'a str> {
    p.get(key).and_then(Value::as_str)
}

/// A plugin parameter id: a string, or a whole number in `u32` range (hosted plugins' ids are
/// decimal `u32`s, such as an Audio Unit's `1575`).
pub fn param_id(cmd: &str, p: &Value, key: &str) -> Result<String> {
    let Some(v) = p.get(key) else { return Err(bad(cmd, format!("`{key}` required (an id, a whole number, or a name)"))) };
    if let Some(s) = v.as_str() {
        return Ok(s.to_string());
    }
    v.as_u64()
        .and_then(|n| u32::try_from(n).ok())
        .map(|n| n.to_string())
        .ok_or_else(|| bad(cmd, format!("`{key}` must be a string or a whole number 0..={}, got {v}", u32::MAX)))
}

/// The `comments` in params. A longer text than a session keeps when it is opened is refused, so none is lost then.
fn comments_param<'a>(cmd: &str, p: &'a Value) -> Result<Option<&'a str>> {
    let max = orion_model::MAX_COMMENT_CHARS;
    match str_param(p, "comments") {
        Some(c) if c.chars().count() > max => Err(bad(cmd, format!("`comments` must be at most {max} characters"))),
        comments => Ok(comments),
    }
}

/// Resolve a track from `track` (id number or name) params.
pub fn track_param(e: &Engine, cmd: &str, p: &Value, key: &str) -> Result<Option<TrackId>> {
    let Some(v) = p.get(key) else { return Ok(None) };
    let s = e.session();
    if let Some(n) = v.as_u64() {
        return s.track(TrackId(n)).map(|t| Some(t.id)).ok_or_else(|| bad(cmd, format!("no track with id {n}")));
    }
    if let Some(name) = v.as_str() {
        return s.track_by_name(name).map(|t| Some(t.id)).ok_or_else(|| bad(cmd, format!("no track named `{name}`")));
    }
    Err(bad(cmd, format!("`{key}` must be a track id or name")))
}

/// Tracks to act on: `tracks` (array of ids/names) or `track`, else the selected tracks.
pub fn tracks_param(e: &Engine, cmd: &str, p: &Value) -> Result<Vec<TrackId>> {
    if let Some(arr) = p.get("tracks").and_then(Value::as_array) {
        let s = e.session();
        let mut out = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for v in arr {
            let id = match (v.as_u64(), v.as_str()) {
                (Some(n), _) => s.track(TrackId(n)).map(|t| t.id),
                (_, Some(name)) => s.track_by_name(name).map(|t| t.id),
                _ => None,
            };
            let id = id.ok_or_else(|| bad(cmd, format!("unknown track {v}")))?;
            // Duplicates multiply the work (each entry renders and keeps its own result), so drop
            // repeated ids instead of letting them blow the budget.
            if seen.insert(id) {
                out.push(id);
            }
        }
        return Ok(out);
    }
    if let Some(t) = track_param(e, cmd, p, "track")? {
        return Ok(vec![t]);
    }
    Ok(e.target_tracks())
}

/// Like `tracks_param` but errors when empty.
pub fn tracks_required(e: &Engine, cmd: &str, p: &Value) -> Result<Vec<TrackId>> {
    let t = tracks_param(e, cmd, p)?;
    if t.is_empty() { Err(bad(cmd, "no tracks: pass `track`/`tracks` or select tracks")) } else { Ok(t) }
}

pub use orion_time::MAX_POSITION;

/// Whether a file that calls itself `format` is one of `ours` (`orion-track-preset`). Files of earlier versions of the app
/// have another name in front of the same kind.
pub(crate) fn same_format(format: &str, ours: &str) -> bool {
    format.ends_with(ours.trim_start_matches(|c: char| c.is_ascii_alphanumeric()))
}

/// [`same_format`] for a preset read from its file.
pub(crate) fn is_format(preset: &Value, ours: &str) -> bool {
    preset.get("format").and_then(Value::as_str).is_some_and(|f| same_format(f, ours))
}

/// Position from `key`: a number of samples, or `{"seconds": x}`, or a string in the main counter format.
/// Values are clamped to ±[`MAX_POSITION`].
pub fn position_param(e: &Engine, cmd: &str, p: &Value, key: &str) -> Result<Option<Samples>> {
    Ok(position_param_raw(e, cmd, p, key)?.map(|v| v.clamp(-MAX_POSITION, MAX_POSITION)))
}

fn position_param_raw(e: &Engine, cmd: &str, p: &Value, key: &str) -> Result<Option<Samples>> {
    let Some(v) = p.get(key) else { return Ok(None) };
    let s = e.session();
    if let Some(n) = v.as_i64() {
        return Ok(Some(n));
    }
    if let Some(f) = v.as_f64() {
        return Ok(Some(orion_time::to_samples(f)));
    }
    if let Some(secs) = v.get("seconds").and_then(Value::as_f64) {
        return Ok(Some(s.sample_rate.samples(secs)));
    }
    if let Some(text) = v.as_str() {
        // Try each format, starting with an explicit prefix like "bars:5|1|000".
        let (fmt, body) = match text.split_once(':') {
            Some((f, b)) if orion_time::TimeFormat::from_id(f).is_some() => (orion_time::TimeFormat::from_id(f), b),
            _ => (None, text),
        };
        let fmts: Vec<orion_time::TimeFormat> = match fmt {
            Some(f) => vec![f],
            None => {
                let mut v = vec![s.edit.main_counter];
                v.extend(orion_time::TimeFormat::ALL);
                v
            }
        };
        for f in fmts {
            if let Ok(x) = s.parse_position(body, f) {
                return Ok(Some(x));
            }
        }
        return Err(bad(cmd, format!("cannot parse position `{text}`")));
    }
    Err(bad(cmd, format!("`{key}` must be samples, {{seconds}}, or a time string")))
}

/// Range from `start`/`end`/`length` params. A missing `start` defaults to the edit selection start;
/// with neither `end` nor `length` either, the whole edit selection is used.
pub fn range_param(e: &Engine, cmd: &str, p: &Value) -> Result<Range> {
    let mut st = if p.get("start").is_some_and(Value::is_null) { None } else { position_param(e, cmd, p, "start")? };
    let en = position_param(e, cmd, p, "end")?;
    let len = position_param(e, cmd, p, "length")?;
    if st.is_none() && (en.is_some() || len.is_some()) {
        st = Some(e.session().edit.selection.start);
    }
    match (st, en, len) {
        (Some(a), Some(b), _) => Ok(Range::new(a, b)),
        (Some(a), None, Some(l)) => Ok(Range::new(a, a.saturating_add(l))),
        (Some(a), None, None) => Ok(Range::point(a)),
        _ => Ok(e.session().edit.selection),
    }
}

pub fn clip_id(p: &Value, cmd: &str) -> Result<ClipId> {
    p.get("clip").and_then(Value::as_u64).map(ClipId).ok_or_else(|| bad(cmd, "`clip` id required"))
}

pub fn clip_ids_param(e: &Engine, p: &Value) -> Vec<ClipId> {
    if let Some(arr) = p.get("clips").and_then(Value::as_array) {
        // Each clip once, in the order given: a repeated id would otherwise be processed (and,
        // for a render, re-rendered into another source) once per repeat.
        let mut seen = std::collections::HashSet::new();
        return arr.iter().filter_map(Value::as_u64).map(ClipId).filter(|id| seen.insert(*id)).collect();
    }
    if let Some(n) = p.get("clip").and_then(Value::as_u64) {
        return vec![ClipId(n)];
    }
    let s = e.session();
    if !s.edit.selected_clips.is_empty() {
        return s.edit.selected_clips.clone();
    }
    // Clips touched by the edit selection on selected tracks.
    let r = s.edit.selection;
    s.tracks
        .iter()
        .filter(|t| s.edit.selected_tracks.contains(&t.id))
        .flat_map(|t| t.clips().iter().filter(move |c| if r.is_empty() { c.range().contains(r.start) } else { c.range().overlaps(&r) }).map(|c| c.id))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_unique_and_documented() {
        let mut seen = std::collections::HashSet::new();
        for c in command_specs() {
            assert!(seen.insert(c.id), "duplicate command id {}", c.id);
            assert!(!c.label.is_empty());
            assert!(c.id.contains('.'), "ids are namespaced: {}", c.id);
        }
        assert!(command_specs().len() > 150, "only {} commands", command_specs().len());
    }

    #[test]
    fn the_longest_comments_that_the_commands_take_are_whole_in_the_opened_session() {
        let text = "é".repeat(orion_model::MAX_COMMENT_CHARS);
        let mut e = crate::demo::demo_engine();
        e.execute("track.comments", &serde_json::json!({"track": "Kick", "comments": text})).unwrap();
        e.execute("markers.add", &serde_json::json!({"name": "Added", "at": 0, "comments": text})).unwrap();
        e.execute("markers.add", &serde_json::json!({"name": "Edited", "at": 0})).unwrap();
        e.execute("markers.edit", &serde_json::json!({"name": "Edited", "comments": text})).unwrap();
        let opened = orion_model::Session::from_json(&e.session().to_json().unwrap()).unwrap();
        assert_eq!(opened.track_by_name("Kick").unwrap().comments, text);
        for name in ["Added", "Edited"] {
            assert_eq!(opened.markers.iter().find(|m| m.name == name).unwrap().comments, text, "{name}");
        }
    }

    #[test]
    fn comments_that_an_opened_session_would_cut_are_refused() {
        let text = "é".repeat(orion_model::MAX_COMMENT_CHARS + 1);
        let mut e = crate::demo::demo_engine();
        e.execute("markers.add", &serde_json::json!({"name": "Verse", "at": 0})).unwrap();
        let before = e.session_arc();
        for (cmd, p) in [
            ("track.comments", serde_json::json!({"track": "Kick", "comments": text})),
            ("markers.add", serde_json::json!({"at": 0, "comments": text})),
            ("markers.edit", serde_json::json!({"name": "Verse", "comments": text})),
        ] {
            let refused = e.execute(cmd, &p).unwrap_err().to_string();
            assert!(refused.contains("`comments` must be at most 4096 characters"), "{cmd}: {refused}");
        }
        assert_eq!(e.session(), &*before);
    }

    /// Presets and clip groups of earlier versions, which have another name in front, still open.
    #[test]
    fn a_files_kind_is_known_whatever_app_name_stands_in_front() {
        assert!(super::same_format("orion-track-preset", "orion-track-preset") && super::same_format("earlier-track-preset", "orion-track-preset"));
        assert!(super::same_format("earlier.clipgroup", "orion.clipgroup"));
        assert!(!super::same_format("orion-group-attributes", "orion-track-preset") && !super::same_format("", "orion.clipgroup"));
    }

    #[test]
    fn every_command_survives_empty_params() {
        // Some commands scan for plugins: never the machine's installed ones.
        crate::cmd::clap::leave_out_system_plugin_folders();
        // No command may panic with `{}` params on an empty or demo session.
        for demo in [false, true] {
            for c in command_specs() {
                if matches!(c.id, "app.quit") {
                    continue;
                }
                let mut e = if demo { crate::demo::demo_engine() } else { Engine::default() };
                let r = e.execute(c.id, &serde_json::json!({}));
                if let Err(EngineError::Internal(id, msg)) = r {
                    panic!("{id} panicked: {msg}");
                }
            }
        }
    }
}

/// The session flag that the switch `id` of the View and Options menus turns on and off; `None` for other commands. Found
/// once, by asking each switch in an empty session.
pub fn switch_flag(id: &str) -> Option<&'static str> {
    static FLAGS: std::sync::OnceLock<std::collections::HashMap<&'static str, String>> = std::sync::OnceLock::new();
    let flags = FLAGS.get_or_init(|| {
        let mut e = Engine::default();
        let switches = view_more::specs().into_iter().chain(setup_more::specs()).filter(|c| c.params.starts_with("{value?: bool}"));
        switches.filter_map(|c| Some((c.id, e.execute(c.id, &serde_json::json!({"value": true})).ok()?.get("flag")?.as_str()?.to_owned()))).collect()
    });
    flags.get(id).map(String::as_str)
}
