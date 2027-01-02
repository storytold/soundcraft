//! The command registry. One module per menu area; each exposes `specs()`.

use crate::{Engine, EngineError, Result};
pub(crate) use event::forget_stale_scale_spans;
pub(crate) use midi::NoteSteps;
use serde_json::Value;
use soundcraft_model::{ClipId, Session, TrackId};
use soundcraft_time::{BarBeat, Range, Samples, TICKS_PER_QUARTER, to_samples};
use std::sync::OnceLock;

pub(crate) use track::unique_folder_bus_name;
pub use track_paths::{PathRef, PathView, feeds_output, path_view, tracks_using_path};

mod aaf;
pub(crate) mod afl_pfl;
mod audio_midi;
mod audiosuite;
mod auto_rename;
mod batch_names;
pub(crate) mod clap;
mod clip;
mod clip_list;
mod clip_more;
mod clip_rename;
mod dawproject;
mod edit;
mod edit_more;
pub(crate) mod event;
pub(crate) mod event_more;
pub(crate) mod file;
pub mod folder_block;
mod health;
pub(crate) mod impulse;
mod impulse_library;
mod insert_sections;
mod instrument;
mod key_names;
#[cfg(any(unix, windows))]
mod media;
mod merge_strip;
pub(crate) mod midi;
pub(crate) mod midi_clipboard;
mod midi_learn;
mod midi_options;
mod midi_overlaps;
mod midi_range;
mod midi_set;
mod mix;
pub(crate) mod more_util;
mod options;
mod param_key;
mod patterns;
mod plugin_params;
mod plugin_presets;
mod plugin_state;
mod plugins;
mod query;
mod room_tone;
pub(crate) mod sampler;
mod send_new_track;
mod setup_more;
mod steps;
mod strip_silence;
mod surround;
mod tab;
pub(crate) mod track;
mod track_bounce;
pub(crate) mod track_more;
mod track_paths;
mod track_rename;
mod transport;
mod video;
pub(crate) mod view;
mod view_more;
mod vst3;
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

pub use mix::{current_value, send_level_target, send_slot_target, trimmable, trimmed_automation};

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
        e.last_selection = Some((soundcraft_time::Range::new(0, 10), Vec::new()));
        panic!("probe")
    }
}

#[cfg(test)]
pub(crate) use clap::leave_out_system_plugin_folders;
pub(crate) use clap::no_plugin;
pub use clap::{hosted_plugin_name, plugin_info};
pub use clip::{elastic_ratio, selected_gain_is_bypassed};
pub use clip_more::is_looped;
pub use event::humanize_preview;
pub use event::{notes_past_end, notes_past_end_in};
pub use event_more::{
    BEAT_ANALYSIS_MAX_MINUTES, BEAT_ANALYSIS_PREVIEW_LIMIT, MIDI_OFFSET_SECONDS, identify_start_tick, note_value_name, note_value_ticks,
    select_split_preview,
};
pub use file::{bounce_job, stems_job};
pub use impulse::impulse_files;
pub(crate) use impulse_library::Run as ImpulseRun;
pub use insert_sections::{INSERT_SECTIONS, InsertSection, SECTION_SLOTS};
pub use key_names::midi_key_names;
pub(crate) use midi::KEPT_BY_UNDO as MIDI_EDITOR_KEPT_BY_UNDO;
pub(crate) use midi::reference_kept_by_undo as midi_reference_kept_by_undo;
pub(crate) use midi::sort_edited_notes;
pub use midi::{
    MAX_FRET, MidiEditorTool, MidiEditorView, STANDARD_TUNING, ScaleChoice, fret_pitch, midi_editor_note_names, midi_editor_scale,
    midi_editor_scale_snap, midi_reference_tracks, scientific_note_name, session_key_at,
};
pub(crate) use midi::{SCALE_SNAP, scale_setting, set_scale_setting};
pub(crate) use midi_options::{HELD_KEY as MIDI_HELD_CLIP, KEPT_BY_UNDO as MIDI_OPTIONS_KEPT_BY_UNDO, hold_clip};
pub use midi_options::{MidiNoteColor, MidiNoteLength, MidiQuantize, midi_follows_track};
pub use mix::{DEFAULT_GROUP_ATTRIBUTES, GROUP_ATTRIBUTES, GroupAttribute, group_members};
pub use options::punches_audio_on_the_fly;
pub use patterns::{Pattern, edited_midi_clip, open_midi_clip, patterns, selected_midi_clip};
pub use query::name_holds;

pub(crate) use edit::remember_selection;
pub(crate) use edit::set_locator_values;
pub use edit::{locator_values, locators};
pub(crate) use mix::{LinkedMoves, linked_inserts};
pub use mix::{output_routes_to_track, route_to_track_destinations, route_to_track_refusal};
pub use options::WAIT_FOR_NOTE;
pub(crate) use plugin_state::insert_mut;
pub use strip_silence::strip_silence_scan;
pub use tab::tab_stop_ahead;
pub use track::{can_merge_to_stereo, duplicate_group_name, group_show_only_available, group_show_only_changes, groups_suspended};
pub use track_bounce::{TrackBounceJob, track_bounce_job};
pub use view::shows_sub_counter;

pub type Run = fn(&mut Engine, &Value) -> Result<Value>;
/// How a registered command executes: immediately, or split into prepare + background write for native clip exports.
#[derive(Clone, Copy)]
pub enum CommandRun {
    Immediate(Run),
    ClipExport(fn(&Engine, &Value) -> Result<crate::io::ClipExport>),
}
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
    pub run: CommandRun,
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
    (query $($t:tt)*) => { $crate::cmd!(@spec Immediate, false, false, false; $($t)*) };
    (noundo $($t:tt)*) => { $crate::cmd!(@spec Immediate, true, false, false; $($t)*) };
    (view $($t:tt)*) => { $crate::cmd!(@spec Immediate, false, false, true; $($t)*) };
    (live $($t:tt)*) => { $crate::cmd!(@spec Immediate, false, false, false; $($t)*) };
    (clip_export $($t:tt)*) => { $crate::cmd!(@spec ClipExport, true, false, false; $($t)*) };
    (@spec $kind:ident, $journal:literal, $undoable:literal, $view:literal; $id:literal, $label:literal, [$($m:literal),*], $sc:expr, $params:literal, $en:expr, $run:expr) => {
        $crate::cmd::CommandSpec { id: $id, label: $label, menu: &[$($m),*], shortcut: $sc, params: $params, enabled: $en, run: $crate::cmd::CommandRun::$kind($run), journal: $journal, undoable: $undoable, view: $view }
    };
    ($id:literal, $($t:tt)*) => { $crate::cmd!(@spec Immediate, true, true, false; $id, $($t)*) };
}

pub fn command_specs() -> &'static [CommandSpec] {
    static SPECS: OnceLock<Vec<CommandSpec>> = OnceLock::new();
    SPECS.get_or_init(|| {
        let mut v = Vec::new();
        v.extend(file::specs());
        v.extend(aaf::specs());
        v.extend(dawproject::specs());
        v.extend(edit::specs());
        v.extend(edit_more::specs());
        v.extend(folder_block::specs());
        v.extend(view::specs());
        v.extend(track::specs());
        v.extend(track_bounce::specs());
        v.extend(track_rename::specs());
        v.extend(clip::specs());
        v.extend(clip_rename::specs());
        v.extend(event::specs());
        v.extend(mix::specs());
        v.extend(options::specs());
        v.extend(afl_pfl::specs());
        v.extend(transport::specs());
        v.extend(tab::specs());
        v.extend(query::specs());
        v.extend(health::specs());
        #[cfg(any(unix, windows))]
        v.extend(media::specs());
        v.extend(audiosuite::specs());
        v.extend(audio_midi::specs());
        v.extend(midi::specs());
        v.extend(midi_options::specs());
        v.extend(patterns::specs());
        v.extend(midi_range::specs());
        v.extend(midi_clipboard::specs());
        v.extend(midi_learn::specs());
        v.extend(midi_overlaps::specs());
        v.extend(midi_set::specs());
        v.extend(key_names::specs());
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
        v.extend(impulse::specs());
        v.extend(impulse_library::specs());
        v.extend(video::specs());
        v.extend(zoom_toggle::specs());
        v.extend(strip_silence::specs());
        v.extend(send_new_track::specs());
        v.extend(room_tone::specs());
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
pub const WINDOW_ONLY: &[&str] = &[
    "window.plugin",
    "window.plugin_close",
    "window.plugin_keep",
    "window.plugin_ask_again",
    "window.plugin_compare",
    "window.plugin_copy_settings",
    "window.plugin_paste_settings",
    "window.plugin_presets",
    "window.plugin_preset",
];

/// Commands that start playback or recording. This registry has them, but all they do is ask the open
/// window's audio engine to start.
const STARTS_TRANSPORT: &[&str] = &[
    "transport.play",
    "transport.toggle",
    "transport.record",
    "transport.record_ready",
    "transport.half_speed",
    "transport.play_selection",
    "transport.audition",
    "edit.play_timeline",
];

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

pub(crate) fn validate_automation_target(e: &Engine, cmd: &str, tracks: &[TrackId], param: &soundcraft_model::AutoParam) -> Result<()> {
    for t in tracks {
        if let Some((plugin, id)) = e.session().track(*t).and_then(|tr| not_automatable(tr, param)) {
            return Err(bad(cmd, format!("{plugin} parameter `{id}` is not automatable")));
        }
    }
    Ok(())
}

/// The name of the plug-in in `param`'s slot on `track` and the parameter's id, when that plug-in
/// marks the parameter as not automatable.
pub(crate) fn not_automatable<'a>(track: &soundcraft_model::Track, param: &'a soundcraft_model::AutoParam) -> Option<(&'static str, &'a str)> {
    let soundcraft_model::AutoParam::Plugin { slot, param } = param else { return None };
    let ins = soundcraft_model::TrackPlugins::plugin_at(track, *slot)?;
    let info = clap::plugin_info(&ins.plugin)?;
    (!info.param(param)?.automatable).then_some((info.name, param.as_str()))
}

/// Whether automation of `param` that comes from another track can't go on `track`: the plug-in there marks the
/// parameter as not automatable, or it is kept switched off and nothing is automated there yet. A lane holds its first
/// and last value, so the new one would need the value the parameter stands at, which isn't known then.
pub(crate) fn takes_no_automation(track: &soundcraft_model::Track, param: &soundcraft_model::AutoParam) -> bool {
    let empty = || track.lane(param).is_none_or(|l| l.points.is_empty());
    not_automatable(track, param).is_some() || (empty() && clap::held_lane(track, param).is_some())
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
    let max = soundcraft_model::MAX_COMMENT_CHARS;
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

/// `params` without a `tracks`, `clips` or `clip` that is null, which means the same as leaving it out.
pub fn without_null_targets(params: &Value) -> std::borrow::Cow<'_, Value> {
    let mut params = std::borrow::Cow::Borrowed(params);
    for key in ["tracks", "clips", "clip"] {
        if params.get(key).is_some_and(Value::is_null)
            && let Some(p) = params.to_mut().as_object_mut()
        {
            p.remove(key);
        }
    }
    params
}

/// The list given as `key`, or `None` when it is left out or null. Anything else is refused: taken as left out, a
/// single name or id would turn the command on the selection instead of what it names. `of` says what is listed.
pub fn list_param<'a>(p: &'a Value, cmd: &str, key: &str, of: &str) -> Result<Option<&'a [Value]>> {
    match p.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(list)) => Ok(Some(list)),
        Some(_) => Err(not_a_list(cmd, key, of)),
    }
}

/// `key` isn't a list, or lists something that isn't one of `of`.
pub fn not_a_list(cmd: &str, key: &str, of: &str) -> EngineError {
    bad(cmd, format!("`{key}` must be a list of {of}"))
}

/// The ids listed as `key`, in the order given, or `None` when it is left out or null.
pub fn ids_param(p: &Value, cmd: &str, key: &str, of: &str) -> Result<Option<Vec<u64>>> {
    let Some(list) = list_param(p, cmd, key, of)? else { return Ok(None) };
    list.iter().map(|v| v.as_u64().ok_or_else(|| not_a_list(cmd, key, of))).collect::<Result<_>>().map(Some)
}

/// Tracks to act on: `tracks` (array of ids/names) or `track`, else the selected tracks.
pub fn tracks_param(e: &Engine, cmd: &str, p: &Value) -> Result<Vec<TrackId>> {
    if let Some(arr) = list_param(p, cmd, "tracks", "track ids or names")? {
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

pub use soundcraft_time::MAX_POSITION;

enum MusicalTime {
    Beats(i64),
    Bar(BarBeat),
}

fn musical_time(cmd: &str, p: &Value, key: &str) -> Result<Option<MusicalTime>> {
    let Some(unit) = p.get(key).and_then(Value::as_object) else { return Ok(None) };
    let (beats, bars) = (unit.get("beats"), unit.get("bars"));
    if beats.is_none() && bars.is_none() {
        return Ok(None);
    }
    if unit.len() != 1 {
        return Err(bad(cmd, format!("`{key}` must contain just one time unit")));
    }
    if let Some(beats) = beats {
        let beats = beats.as_f64().ok_or_else(|| bad(cmd, format!("`{key}.beats` must be a number of quarter notes")))?;
        return Ok(Some(MusicalTime::Beats(to_samples(beats * TICKS_PER_QUARTER as f64))));
    }
    let bar_beat = bars
        .and_then(Value::as_str)
        .and_then(|text| text.trim().split_once(':'))
        .and_then(|(bar, beat)| Some(BarBeat { bar: bar.trim().parse().ok()?, beat: beat.trim().parse().ok()?, tick: 0 }))
        .filter(|bb| bb.beat > 0)
        .ok_or_else(|| bad(cmd, format!(r#"`{key}.bars` must be a "bar:beat" string with a positive beat"#)))?;
    Ok(Some(MusicalTime::Bar(bar_beat)))
}

/// Timeline position from samples, a time string, or a seconds, quarter-note, or bar:beat object.
/// Values are clamped to ±[`MAX_POSITION`].
pub fn position_param(e: &Engine, cmd: &str, p: &Value, key: &str) -> Result<Option<Samples>> {
    let s = e.session();
    let ticks = match musical_time(cmd, p, key)? {
        Some(MusicalTime::Beats(ticks)) => ticks,
        Some(MusicalTime::Bar(bb)) => {
            let meter = s.tempo.meter_at_tick(s.tempo.bar_start_tick(bb.bar));
            if bb.beat > i64::from(meter.numerator) {
                return Err(bad(cmd, format!("`{key}.bars` specifies beat {} in a bar with {} beats", bb.beat, meter.numerator)));
            }
            s.tempo.tick_at_bar_beat(bb)
        }
        None => return sample_time_param(e, cmd, p, key),
    };
    Ok(Some(samples_at_tick(s, ticks).clamp(-MAX_POSITION, MAX_POSITION)))
}

fn samples_at_tick(s: &Session, tick: i64) -> Samples {
    // Leave headroom for the tempo map's segment subtraction, even for huge input values.
    s.tempo.tick_to_samples(tick.clamp(i64::MIN / 2, i64::MAX / 2), s.sample_rate)
}

/// A fixed sample amount with no single musical origin. Preserve its legacy input formats.
pub(super) fn sample_amount_param(e: &Engine, cmd: &str, p: &Value, key: &str) -> Result<Option<Samples>> {
    if musical_time(cmd, p, key)?.is_some() {
        return Err(bad(cmd, format!("`{key}` requires a fixed sample or time amount")));
    }
    sample_time_param(e, cmd, p, key)
}

fn range_length_param(e: &Engine, cmd: &str, p: &Value, start: Samples) -> Result<Option<Samples>> {
    let s = e.session();
    match musical_time(cmd, p, "length")? {
        Some(MusicalTime::Beats(ticks)) => {
            let start_tick = s.tempo.samples_to_ticks(start, s.sample_rate);
            let end_tick = start_tick.saturating_add(ticks);
            let length = samples_at_tick(s, end_tick).saturating_sub(samples_at_tick(s, start_tick));
            Ok(Some(length.clamp(-MAX_POSITION, MAX_POSITION)))
        }
        Some(MusicalTime::Bar(_)) => Err(bad(cmd, "`length.bars` is a timeline position. Use `end.bars` or `length.beats`.")),
        None => sample_time_param(e, cmd, p, "length"),
    }
}

fn sample_time_param(e: &Engine, cmd: &str, p: &Value, key: &str) -> Result<Option<Samples>> {
    Ok(sample_time_param_raw(e, cmd, p, key)?.map(|v| v.clamp(-MAX_POSITION, MAX_POSITION)))
}

pub(super) fn sample_time_param_raw(e: &Engine, cmd: &str, p: &Value, key: &str) -> Result<Option<Samples>> {
    let Some(v) = p.get(key) else { return Ok(None) };
    let s = e.session();
    if let Some(n) = v.as_i64() {
        return Ok(Some(n));
    }
    if let Some(f) = v.as_f64() {
        return Ok(Some(soundcraft_time::to_samples(f)));
    }
    if let Some(secs) = v.get("seconds").and_then(Value::as_f64) {
        return Ok(Some(s.sample_rate.samples(secs)));
    }
    if let Some(text) = v.as_str() {
        // Try each format, starting with an explicit prefix like "bars:5|1|000".
        let (fmt, body) = match text.split_once(':') {
            Some((f, b)) if soundcraft_time::TimeFormat::from_id(f).is_some() => (soundcraft_time::TimeFormat::from_id(f), b),
            _ => (None, text),
        };
        let fmts: Vec<soundcraft_time::TimeFormat> = match fmt {
            Some(f) => vec![f],
            None => {
                let mut v = vec![s.edit.main_counter];
                v.extend(soundcraft_time::TimeFormat::ALL);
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
    let len = range_length_param(e, cmd, p, st.unwrap_or(e.session().edit.selection.start))?;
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

/// Clips to act on: `clips` (array of ids) or `clip`, else the selected clips ([`Engine::target_clips`]).
pub fn clip_ids_param(e: &Engine, cmd: &str, p: &Value) -> Result<Vec<ClipId>> {
    if let Some(ids) = ids_param(p, cmd, "clips", "clip ids (numbers)")? {
        // Each clip once, in the order given: a repeated id would otherwise be processed (and,
        // for a render, re-rendered into another source) once per repeat.
        let mut seen = std::collections::HashSet::new();
        return Ok(ids.into_iter().map(ClipId).filter(|id| seen.insert(*id)).collect());
    }
    match p.get("clip") {
        None | Some(Value::Null) => Ok(e.target_clips()),
        Some(v) => v.as_u64().map(|n| vec![ClipId(n)]).ok_or_else(|| bad(cmd, "`clip` must be a clip id (a number)")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn changing_tempo_and_meter() -> Engine {
        let mut e = Engine::default();
        let tempo = &mut e.session_mut().tempo;
        tempo.set_tempo(0, 120.0).unwrap();
        tempo.set_tempo(4 * TICKS_PER_QUARTER, 60.0).unwrap();
        tempo.set_meter(4 * TICKS_PER_QUARTER, 3, 4).unwrap();
        e
    }

    #[test]
    fn timeline_positions_accept_musical_unit_objects() {
        use serde_json::json;
        let mut e = changing_tempo_and_meter();
        for at in [json!({"beats": 6.0}), json!({"bars": "2:3"}), json!({"seconds": 4.0}), json!(192_000), json!("bars_beats:2|3|0")] {
            let result = e.execute("transport.locate", &json!({"at": at})).unwrap();
            assert_eq!(result["at"], 192_000);
        }
        // Bar three begins after the shorter three-beat bar, not after eight quarter notes.
        assert_eq!(e.execute("transport.locate", &json!({"at": {"bars": "3:1"}})).unwrap()["at"], 240_000);
        assert_eq!(position_param(&e, "transport.locate", &json!({"at": {"beats": 1e300}}), "at").unwrap(), Some(MAX_POSITION));
    }

    #[test]
    fn range_beats_use_the_starting_tempo_and_preserve_the_sample_origin() {
        use serde_json::json;
        let mut e = changing_tempo_and_meter();
        e.session_mut().edit.selection = Range::point(72_007);
        let length = json!({"length": {"beats": 2}});
        let across_tempo_change = range_param(&e, "edit.copy", &length).unwrap();
        assert_eq!(across_tempo_change, Range::new(72_007, 144_007));
        let from_zero = range_param(&e, "edit.copy", &json!({"start": 0, "length": {"beats": 2}})).unwrap();
        assert_eq!(from_zero, Range::new(0, 48_000));
        let with_end = range_param(&e, "edit.copy", &json!({"start": 72_000, "end": {"bars": "2:2"}})).unwrap();
        assert_eq!(with_end, Range::new(72_000, 144_000));
        let zero_length = range_param(&e, "edit.copy", &json!({"length": {"beats": 0}})).unwrap();
        assert_eq!(zero_length, Range::point(72_007));
    }

    #[test]
    fn rejects_ambiguous_musical_units_before_changing_the_session() {
        use serde_json::json;
        let mut e = changing_tempo_and_meter();
        for at in
            [json!({"seconds": 1.0, "beats": 2}), json!({"beats": "six"}), json!({"bars": "1:0"}), json!({"bars": "1:2:3"}), json!({"bars": "2:4"})]
        {
            assert!(e.execute("transport.locate", &json!({"at": at})).is_err());
        }
        assert!(range_param(&e, "edit.copy", &json!({"length": {"bars": "2:3"}})).is_err());
        assert!(e.execute("options.pre_roll", &json!({"length": {"beats": 2}})).is_err());
        assert_eq!(e.session().edit.selection, Range::point(0));
        assert!(e.transport_requests.is_empty());
    }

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
        let text = "é".repeat(soundcraft_model::MAX_COMMENT_CHARS);
        let mut e = crate::demo::demo_engine();
        e.execute("track.comments", &serde_json::json!({"track": "Kick", "comments": text})).unwrap();
        e.execute("markers.add", &serde_json::json!({"name": "Added", "at": 0, "comments": text})).unwrap();
        e.execute("markers.add", &serde_json::json!({"name": "Edited", "at": 0})).unwrap();
        e.execute("markers.edit", &serde_json::json!({"name": "Edited", "comments": text})).unwrap();
        let opened = soundcraft_model::Session::from_json(&e.session().to_json().unwrap()).unwrap();
        assert_eq!(opened.track_by_name("Kick").unwrap().comments, text);
        for name in ["Added", "Edited"] {
            assert_eq!(opened.markers.iter().find(|m| m.name == name).unwrap().comments, text, "{name}");
        }
    }

    #[test]
    fn comments_that_an_opened_session_would_cut_are_refused() {
        let text = "é".repeat(soundcraft_model::MAX_COMMENT_CHARS + 1);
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

    /// The demo session with the Kick track and its first clip selected.
    fn kick_selected() -> Engine {
        let mut e = crate::demo::demo_engine();
        let clip = e.session().track_by_name("Kick").unwrap().clips()[0].id;
        e.execute("edit.select", &json!({"tracks": ["Kick"], "clips": [clip]})).unwrap();
        e
    }

    /// Whether the help of `c` has the parameter `word` (with its `?` when it can be left out).
    fn documents(c: &CommandSpec, word: &str) -> bool {
        c.params.split(|ch: char| !(ch.is_ascii_alphanumeric() || "_?".contains(ch))).any(|w| w == word)
    }

    /// The commands that document `key?`.
    fn commands_with(key: &str) -> Vec<&'static CommandSpec> {
        let optional = format!("{key}?");
        let commands: Vec<_> = command_specs().iter().filter(|c| documents(c, &optional)).collect();
        assert!(commands.len() > 3, "only {} commands document `{optional}`", commands.len());
        commands
    }

    /// What `c` needs besides its targets: without it, that is what the command refuses.
    fn needed(c: &CommandSpec, key: &str, path: &std::path::Path) -> Value {
        let process = if key == "tracks" { "signal_generator" } else { "normalize" };
        let mut params = json!({});
        for (word, value) in [
            ("path", json!(path)),
            ("dir", json!(path)),
            ("process", json!(process)),
            ("plugin", json!("eq_1band")),
            ("group", json!("Drums")),
            ("folder", json!("Band")),
            ("name", json!("New")),
            ("at", json!(0)),
            ("db", json!(0)),
            ("output", json!("Phones")),
        ] {
            if documents(c, word) {
                params[word] = value;
            }
        }
        params
    }

    /// Commands that refuse a wrong target in other words: Duplicate, Repeat and a closed folder's blocks have their own,
    /// and Import Session Data reads its file first.
    const OTHER_WORDS: [&str; 6] =
        ["edit.duplicate", "edit.duplicate_extend", "edit.move_block", "edit.repeat", "edit.trim_block", "file.import_session_data"];

    /// Gives every command that documents `key?` each of `values` for it, with what else it needs: all must be refused
    /// for that parameter and leave the session alone.
    fn every_command_refuses(key: &str, values: &[Value]) {
        let mut e = kick_selected();
        for (id, params) in [
            ("edit.room_tone_set", json!({})),
            ("track.group", json!({"tracks": ["Snare", "Hats"], "name": "Drums"})),
            ("track.new", json!({"name": "Band", "kind": "folder"})),
            ("edit.select", json!({"tracks": ["Kick"], "start": 0, "end": 4_800})),
        ] {
            e.execute(id, &params).unwrap_or_else(|err| panic!("{id}: {err}"));
        }
        let before = e.session().clone();
        let path = std::env::temp_dir().join("soundcraft-refused-target");
        for c in commands_with(key) {
            for v in values {
                let mut params = needed(c, key, &path);
                params[key] = v.clone();
                let why = e.execute(c.id, &params).expect_err(c.id).to_string();
                assert!(why.contains(&format!("`{key}` must be ")) || OTHER_WORDS.contains(&c.id), "{params}: {why}");
                assert_eq!(*e.session(), before, "{} with {params}", c.id);
            }
        }
    }

    #[test]
    fn every_command_refuses_tracks_that_are_no_list() {
        every_command_refuses("tracks", &[json!("Pad"), json!(1), json!({"Pad": true})]);
    }

    #[test]
    fn every_command_refuses_clips_that_are_no_list_of_ids() {
        every_command_refuses("clips", &[json!(1), json!("1"), json!(["1"]), json!([1, null])]);
    }

    #[test]
    fn every_command_refuses_a_clip_that_is_no_id() {
        every_command_refuses("clip", &[json!("1"), json!([1])]);
    }

    #[test]
    fn a_refused_target_says_what_the_parameter_takes() {
        let mut e = kick_selected();
        for (id, params, why) in [
            ("track.delete", json!({"tracks": "Pad"}), "`tracks` must be a list of track ids or names"),
            ("clip.gain", json!({"clips": 1, "db": -6}), "`clips` must be a list of clip ids (numbers)"),
            ("clip.gain", json!({"clips": ["1"], "db": -6}), "`clips` must be a list of clip ids (numbers)"),
            ("clip.gain", json!({"clip": "1", "db": -6}), "`clip` must be a clip id (a number)"),
            ("edit.select", json!({"sources": 1}), "`sources` must be a list of audio file ids (numbers)"),
        ] {
            assert_eq!(e.execute(id, &params).unwrap_err().to_string(), format!("bad parameters for `{id}`: {why}"), "{params}");
        }
    }

    /// Also where leaving it out means something else than the selection, such as every MIDI track.
    #[test]
    fn every_command_takes_a_target_that_is_null_as_left_out() {
        let dir = std::env::temp_dir().join(format!("soundcraft-null-target-{}", std::process::id()));
        let mut wrong = Vec::new();
        for key in ["tracks", "clips", "clip"] {
            for c in commands_with(key) {
                let run = |null: bool| {
                    std::fs::create_dir_all(&dir).unwrap();
                    let mut e = kick_selected();
                    e.execute("mix.record_arm", &json!({"tracks": ["Snare"], "value": true})).unwrap();
                    let clip = e.session().track_by_name("Kick").unwrap().clips()[0].range();
                    e.session_mut().edit.selection = soundcraft_time::Range::new(clip.start + 4_800, clip.start + 100_800);
                    let mut params = json!({});
                    for (word, value) in [("path", json!(dir.join("out"))), ("process", json!("signal_generator"))] {
                        if documents(c, word) || documents(c, &format!("{word}?")) {
                            params[word] = value;
                        }
                    }
                    if null {
                        params[key] = Value::Null;
                    }
                    let mut answer = e.execute(c.id, &params).map_err(|e| e.to_string());
                    if c.id == "event.beat_detective_apply"
                        && let Ok(preview) = &mut answer
                    {
                        // The comparison runs in two engines. Each preview must identify its own session.
                        assert_eq!(preview["preview_context"]["session_serial"], json!(e.session_serial()));
                        preview["preview_context"]["session_serial"] = Value::Null;
                    }
                    let _ = std::fs::remove_dir_all(&dir);
                    let clips = |t: &soundcraft_model::Track| t.clips().iter().map(soundcraft_model::Clip::range).collect::<Vec<_>>();
                    (answer, e.session().tracks.iter().map(clips).collect::<Vec<_>>())
                };
                if run(true) != run(false) {
                    wrong.push((c.id, key));
                }
            }
        }
        assert!(wrong.is_empty(), "null isn't taken as left out by {wrong:?}");
    }

    #[test]
    fn a_refused_cut_of_clip_gain_leaves_the_clipboard_alone() {
        let mut e = kick_selected();
        e.execute("edit.copy", &json!({"start": 0, "end": 48_000})).unwrap();
        let copied = e.clipboard.clone();
        e.execute("edit.cut_clip_gain", &json!({"start": 0, "end": 48_000, "clips": 1})).unwrap_err();
        assert_eq!(e.clipboard, copied);
    }

    #[test]
    fn a_target_that_is_null_means_the_selection() {
        let mut e = kick_selected();
        assert_eq!(e.execute("clip.gain", &json!({"clips": null, "clip": null, "db": -6})).unwrap(), json!({"clips": 1}));
        assert_eq!(e.session().track_by_name("Kick").unwrap().clips()[0].gain_db, -6.0);
        e.execute("mix.mute", &json!({"tracks": null, "value": true})).unwrap();
        let muted: Vec<_> = e.session().tracks.iter().filter(|t| t.mixer.mute).map(|t| t.name.as_str()).collect();
        assert_eq!(muted, ["Kick"]);
    }
}
