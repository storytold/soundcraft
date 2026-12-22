//! MIDI note editing (MIDI Editor, pencil on MIDI tracks).
use super::{CommandSpec, always, bad, clip_id, has_tracks, i64_or, range_param, str_param, tracks_required};

use crate::{Engine, Result, cmd};
use serde_json::{Value, json};
use soundcraft_midi::{Note, Sequence};
use soundcraft_model::{Clip, ClipContent, ClipId, Session, TrackId};
use soundcraft_time::TICKS_PER_QUARTER;

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(query "midi.notes", "List MIDI Notes", [], None, "{clip}", always, notes),
        cmd!(
            "midi.new_clip",
            "New MIDI Clip",
            ["Clip"],
            None,
            "{track, start?, end?|length?} (default: the edit selection, or 1 bar)",
            has_tracks,
            new_clip
        ),
        cmd!("midi.note_add", "Add Note", [], None, "{clip, pitch, start_ticks, length_ticks?: 480, velocity?: 100, channel?: 0}", always, note_add),
        cmd!("midi.note_edit", "Edit Note", [], None, "{clip, index, pitch?, start_ticks?, length_ticks?, velocity?}", always, note_edit),
        cmd!("midi.note_delete", "Delete Notes", [], None, "{clip, indices: [n]}", always, note_delete),
        cmd!("midi.notes_move", "Move Notes", [], None, "{clip, indices: [n], ticks?: 0, semitones?: 0}", always, notes_move),
        cmd!(
            "midi.notes_velocity",
            "Change Note Velocity",
            [],
            None,
            "{clip, indices: [n], set?: 1-127 | add?: n | values?: [1-127 per index]} (exactly one of set, add and values)",
            always,
            notes_velocity
        ),
        cmd!(noundo "midi.editor_tool", "MIDI Editor Tool", [], None, "{tool?: select|draw|erase} (without tool: the current one)", always, editor_tool),
        cmd!(noundo "midi.editor_view", "MIDI Editor View", [], None, "{view?: piano_roll|step_grid|fretboard} (without view: the current one)", always, editor_view),
        cmd!(
            noundo "midi.reference_tracks",
            "Show Notes in MIDI Editor",
            [],
            None,
            "{tracks?, shown?: bool} (toggles when omitted) — MIDI tracks whose notes the MIDI Editor shows, read-only, behind the edited clip",
            has_tracks,
            reference_tracks
        ),
    ]
}

/// How the MIDI Editor shows the clip it edits: the piano roll, or the Step Sequencer (#2394, which
/// edits through `midi.step_grid` and `midi.step_set`). The fretboard is named so the editor's view
/// switch can show it as not available yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MidiEditorView {
    PianoRoll,
    StepGrid,
    Fretboard,
}

impl MidiEditorView {
    pub const ALL: [MidiEditorView; 3] = [MidiEditorView::PianoRoll, MidiEditorView::StepGrid, MidiEditorView::Fretboard];

    /// The id `midi.editor_view` takes and returns.
    pub fn id(self) -> &'static str {
        match self {
            MidiEditorView::PianoRoll => "piano_roll",
            MidiEditorView::StepGrid => "step_grid",
            MidiEditorView::Fretboard => "fretboard",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|v| v.id() == id)
    }

    /// Whether the editor can show this view yet.
    pub fn available(self) -> bool {
        self != MidiEditorView::Fretboard
    }

    /// The view the MIDI Editor shows in `s`. A saved value naming a view that is not available
    /// (from a newer version, say) shows the piano roll.
    pub fn current(s: &Session) -> Self {
        let code = s.edit.value(VIEW_KEY, 0.0);
        Self::ALL.into_iter().find(|v| f64::from(*v as u8) == code && v.available()).unwrap_or(MidiEditorView::PianoRoll)
    }
}

/// The key in the session's view settings that keeps the MIDI Editor's view.
const VIEW_KEY: &str = "midi.editor_view";

/// The MIDI Editor's own tool, separate from the Edit window's. While the Edit window's Pencil is
/// on, a click in empty space adds a note with Select as with Draw, as it did before the editor had
/// tools; Erase still only erases.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MidiEditorTool {
    /// Select, move and trim notes.
    Select,
    /// Add a note with a click in empty space.
    Draw,
    /// Delete the notes clicked or dragged across.
    Erase,
}

impl MidiEditorTool {
    pub const ALL: [MidiEditorTool; 3] = [MidiEditorTool::Select, MidiEditorTool::Draw, MidiEditorTool::Erase];

    /// The id `midi.editor_tool` takes and returns.
    pub fn id(self) -> &'static str {
        match self {
            MidiEditorTool::Select => "select",
            MidiEditorTool::Draw => "draw",
            MidiEditorTool::Erase => "erase",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.id() == id)
    }

    /// The tool the MIDI Editor uses in `s`; Select when none was chosen or the saved one is unknown.
    pub fn current(s: &Session) -> Self {
        let code = s.edit.value(TOOL_KEY, 0.0);
        Self::ALL.into_iter().find(|t| f64::from(*t as u8) == code).unwrap_or(MidiEditorTool::Select)
    }
}

/// The key in the session's view settings that keeps the MIDI Editor's tool.
const TOOL_KEY: &str = "midi.editor_tool";

/// The MIDI Editor's settings that Undo and Redo leave as they are, like the Edit mode: they are
/// how the editor is used, not part of the edit being undone.
pub(crate) const KEPT_BY_UNDO: [&str; 2] = [VIEW_KEY, TOOL_KEY];

/// Set (or, without `tool`, report) the MIDI Editor's tool.
fn editor_tool(e: &mut Engine, p: &Value) -> Result<Value> {
    if p.get("tool").is_none_or(Value::is_null) {
        return Ok(json!({"tool": MidiEditorTool::current(e.session()).id()}));
    }
    let Some(id) = str_param(p, "tool") else {
        return Err(bad("midi.editor_tool", "tool must be a string: select, draw or erase"));
    };
    let tool = MidiEditorTool::from_id(id).ok_or_else(|| bad("midi.editor_tool", "unknown tool; use select, draw or erase"))?;
    if MidiEditorTool::current(e.session()) != tool {
        e.session_mut().edit.values.insert(TOOL_KEY.to_string(), f64::from(tool as u8));
    }
    Ok(json!({"tool": tool.id()}))
}

/// Set (or, without `view`, report) the MIDI Editor's view. A view that is not available yet is
/// refused and the current one kept, so no caller lands on an empty editor.
fn editor_view(e: &mut Engine, p: &Value) -> Result<Value> {
    if p.get("view").is_none() {
        return Ok(json!({"view": MidiEditorView::current(e.session()).id()}));
    }
    let Some(id) = str_param(p, "view") else {
        return Err(bad("midi.editor_view", "view must be a string: piano_roll, step_grid or fretboard"));
    };
    let view = MidiEditorView::from_id(id).ok_or_else(|| bad("midi.editor_view", "unknown view; use piano_roll, step_grid or fretboard"))?;
    if !view.available() {
        return Err(bad("midi.editor_view", "the fretboard view is not available yet"));
    }
    if MidiEditorView::current(e.session()) != view {
        e.session_mut().edit.values.insert(VIEW_KEY.to_string(), f64::from(view as u8));
    }
    Ok(json!({"view": view.id()}))
}

/// `edit.flags` key that marks a track as a MIDI Editor reference track.
fn reference_flag(t: TrackId) -> String {
    format!("midi_editor.reference.{}", t.0)
}

/// The MIDI tracks whose notes the MIDI Editor shows behind the edited clip, in track order.
/// A flag left by a deleted track is ignored, and no later track gets its id: only Undo rewinds the
/// ID counter, and [`reference_kept_by_undo`] leaves out the tracks it removes.
pub fn midi_reference_tracks(s: &Session) -> Vec<TrackId> {
    s.tracks.iter().filter(|t| t.kind.is_midi() && s.edit.flag(&reference_flag(t.id))).map(|t| t.id).collect()
}

/// The reference flags `to` needs changed, with their new values, to show the tracks `from` shows:
/// Undo and Redo keep them, like [`KEPT_BY_UNDO`]. Only tracks in both sessions count. Undo rewinds
/// the ID counter, so a flag kept for a track it removed would show the next track made, and a track
/// it brings back comes with its own flag.
pub(crate) fn reference_kept_by_undo(from: &Session, to: &Session) -> Vec<(String, bool)> {
    let changed = |id| {
        let flag = reference_flag(id);
        let shown = from.edit.flag(&flag);
        (to.edit.flag(&flag) != shown && to.track(id).is_some()).then_some((flag, shown))
    };
    from.tracks.iter().filter(|t| t.kind.is_midi()).filter_map(|t| changed(t.id)).collect()
}

fn reference_tracks(e: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "midi.reference_tracks";
    // `tracks_param` reads only a list, so a name or number there would fall through to the
    // selected tracks and change the wrong ones.
    if p.get("tracks").is_some_and(|v| !v.is_null() && !v.is_array()) {
        return Err(bad(CMD, "`tracks` must be a list of track ids or names"));
    }
    let tracks = tracks_required(e, CMD, p)?;
    let s = e.session();
    if let Some(t) = tracks.iter().find_map(|id| s.track(*id).filter(|t| !t.kind.is_midi())) {
        return Err(bad(CMD, format!("{} is not a MIDI track", t.name)));
    }
    let shown = match p.get("shown") {
        None => !tracks.iter().all(|t| s.edit.flag(&reference_flag(*t))),
        Some(v) => v.as_bool().ok_or_else(|| bad(CMD, "`shown` must be true or false"))?,
    };
    let s = e.session_mut();
    for t in &tracks {
        s.edit.set_flag(&reference_flag(*t), shown);
    }
    Ok(json!({"shown": shown, "tracks": tracks, "reference": midi_reference_tracks(e.session())}))
}

pub(super) fn seq_ref<'a>(e: &'a Engine, id: ClipId, cmd: &str) -> Result<&'a Sequence> {
    match e.session().find_clip(id).map(|(_, c)| &c.content) {
        Some(ClipContent::Midi { sequence }) => Ok(sequence),
        Some(_) => Err(bad(cmd, "not a MIDI clip")),
        None => Err(bad(cmd, "no such clip")),
    }
}

pub(super) fn seq_mut<'a>(e: &'a mut Engine, id: ClipId, cmd: &str) -> Result<&'a mut Sequence> {
    match e.session_mut().find_clip_mut(id).map(|c| &mut c.content) {
        Some(ClipContent::Midi { sequence }) => Ok(sequence),
        Some(_) => Err(bad(cmd, "not a MIDI clip")),
        None => Err(bad(cmd, "no such clip")),
    }
}

fn notes(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = clip_id(p, "midi.notes")?;
    match e.session().find_clip(id).map(|(_, c)| &c.content) {
        Some(ClipContent::Midi { sequence }) => Ok(json!({"notes": sequence.notes})),
        _ => Err(bad("midi.notes", "not a MIDI clip")),
    }
}

fn new_clip(e: &mut Engine, p: &Value) -> Result<Value> {
    let t = tracks_required(e, "midi.new_clip", p)?.first().copied().ok_or_else(|| bad("midi.new_clip", "no track"))?;
    if !e.session().track(t).is_some_and(|x| x.kind.is_midi()) {
        return Err(bad("midi.new_clip", "not a MIDI or instrument track"));
    }
    let mut r = range_param(e, "midi.new_clip", p)?;
    if r.is_empty() {
        let s = e.session();
        let bar = soundcraft_time::GridValue::Note { value: soundcraft_time::NoteValue::Bar, dotted: false, triplet: false };
        let start = bar.line_at_or_before(r.start, s.sample_rate, &s.tempo, s.frame_rate);
        r = soundcraft_time::Range::new(start, bar.next_line(start, s.sample_rate, &s.tempo, s.frame_rate));
    }
    let s = e.session_mut();
    let id = s.new_clip_id();
    let name = s.track(t).map(|x| x.name.clone()).unwrap_or_default();
    crate::edit::place_clip(s, t, Clip::midi(id, name, r.start, r.len(), Sequence::default()));
    Ok(json!({"clip": id, "start": r.start, "end": r.end}))
}

fn note_add(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = clip_id(p, "midi.note_add")?;
    let n = Note {
        pitch: i64_or(p, "pitch", 60).clamp(0, 127) as u8,
        velocity: i64_or(p, "velocity", 100).clamp(1, 127) as u8,
        release_velocity: 64,
        channel: i64_or(p, "channel", 0).clamp(0, 15) as u8,
        start: i64_or(p, "start_ticks", 0).max(0),
        length: i64_or(p, "length_ticks", TICKS_PER_QUARTER / 2).max(1),
    };
    let seq = seq_mut(e, id, "midi.note_add")?;
    seq.notes.push(n);
    seq.sort();
    let index = seq.notes.iter().position(|x| *x == n).unwrap_or(0);
    Ok(json!({"index": index, "notes": seq.notes.len()}))
}

fn note_edit(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = clip_id(p, "midi.note_edit")?;
    let idx = p.get("index").and_then(Value::as_u64).ok_or_else(|| bad("midi.note_edit", "`index` required"))? as usize;
    let seq = seq_mut(e, id, "midi.note_edit")?;
    let n = seq.notes.get_mut(idx).ok_or_else(|| bad("midi.note_edit", "index out of range"))?;
    if let Some(v) = p.get("pitch").and_then(Value::as_i64) {
        n.pitch = v.clamp(0, 127) as u8;
    }
    if let Some(v) = p.get("start_ticks").and_then(Value::as_i64) {
        n.start = v.max(0);
    }
    if let Some(v) = p.get("length_ticks").and_then(Value::as_i64) {
        n.length = v.max(1);
    }
    if let Some(v) = p.get("velocity").and_then(Value::as_i64) {
        n.velocity = v.clamp(1, 127) as u8;
    }
    let edited = *n;
    seq.sort();
    Ok(json!({"note": edited, "index": seq.notes.iter().position(|x| *x == edited)}))
}

fn indices(p: &Value) -> Vec<usize> {
    p.get("indices").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_u64).map(|x| x as usize).collect()).unwrap_or_default()
}

fn note_delete(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = clip_id(p, "midi.note_delete")?;
    let idx = indices(p);
    let seq = seq_mut(e, id, "midi.note_delete")?;
    let before = seq.notes.len();
    let mut i = 0;
    seq.notes.retain(|_| {
        let keep = !idx.contains(&i);
        i += 1;
        keep
    });
    Ok(json!({"deleted": before - seq.notes.len()}))
}

fn notes_move(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = clip_id(p, "midi.notes_move")?;
    let idx = indices(p);
    let dt = i64_or(p, "ticks", 0);
    let ds = i64_or(p, "semitones", 0);
    let seq = seq_mut(e, id, "midi.notes_move")?;
    // Clamp the shared delta so the earliest selected note stops at tick 0 and the selection keeps its spacing.
    let earliest = seq.notes.iter().enumerate().filter(|(i, _)| idx.contains(i)).map(|(_, n)| n.start).min();
    let dt = match earliest {
        Some(m) => dt.max(0i64.saturating_sub(m).min(0)),
        None => dt,
    };
    for (i, n) in seq.notes.iter_mut().enumerate() {
        if idx.contains(&i) {
            n.start = n.start.saturating_add(dt).max(0);
            n.pitch = i64::from(n.pitch).saturating_add(ds).clamp(0, 127) as u8;
        }
    }
    let moved: Vec<Note> = seq.notes.iter().enumerate().filter(|(i, _)| idx.contains(i)).map(|(_, n)| *n).collect();
    seq.sort();
    // Where the moved notes ended up after sorting, so the editor can keep them selected.
    let mut taken = vec![false; seq.notes.len()];
    let mut indices = Vec::with_capacity(moved.len());
    for m in &moved {
        if let Some(j) = seq.notes.iter().enumerate().position(|(j, n)| !taken[j] && n == m) {
            taken[j] = true;
            indices.push(j);
        }
    }
    indices.sort_unstable();
    Ok(json!({"moved": idx.len(), "indices": indices}))
}

/// Set or shift the velocity of the notes at `indices` only: exactly one of a `set` value, an
/// `add` offset, or `values`, one velocity per index. Each result is clamped to 1–127. A missing,
/// malformed, repeated or out-of-range index, a value that is not a whole number, or more than
/// one of `set`, `add` and `values` is refused and changes nothing. Returns `indices`, where each
/// edited note sits after the re-sort, in the order the request named them, and `moved`,
/// `[old, new]` for every note (edited or not) whose index changed.
fn notes_velocity(e: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "midi.notes_velocity";
    let id = clip_id(p, CMD)?;
    let idx: Vec<usize> = p
        .get("indices")
        .and_then(Value::as_array)
        .and_then(|a| a.iter().map(|x| x.as_u64().and_then(|x| usize::try_from(x).ok())).collect::<Option<Vec<usize>>>())
        .ok_or_else(|| bad(CMD, "`indices` must be a list of note indices"))?;
    let whole = |key: &str| -> Result<Option<i64>> {
        match p.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(v) => v.as_i64().map(Some).ok_or_else(|| bad(CMD, format!("`{key}` must be a whole number"))),
        }
    };
    let set = whole("set")?;
    let add = whole("add")?;
    let values: Option<Vec<i64>> = match p.get("values") {
        None | Some(Value::Null) => None,
        Some(v) => Some(
            v.as_array()
                .and_then(|a| a.iter().map(Value::as_i64).collect::<Option<Vec<i64>>>())
                .ok_or_else(|| bad(CMD, "`values` must be a list of whole numbers"))?,
        ),
    };
    match [set.is_some(), add.is_some(), values.is_some()].iter().filter(|x| **x).count() {
        0 => return Err(bad(CMD, "`set`, `add` or `values` required")),
        1 => {}
        _ => return Err(bad(CMD, "give only one of `set`, `add` and `values`")),
    }
    if values.as_ref().is_some_and(|v| v.len() != idx.len()) {
        return Err(bad(CMD, "`values` needs one entry per index"));
    }
    let seq = seq_mut(e, id, CMD)?;
    let mut seen = vec![false; seq.notes.len()];
    for &i in &idx {
        match seen.get_mut(i) {
            None => return Err(bad(CMD, "index out of range")),
            Some(s) if *s => return Err(bad(CMD, "an index is named twice")),
            Some(s) => *s = true,
        }
    }
    let mut edited = Vec::with_capacity(idx.len());
    for (k, &i) in idx.iter().enumerate() {
        let Some(n) = seq.notes.get_mut(i) else { continue };
        let v = match (&values, set) {
            (Some(vals), _) => vals.get(k).copied().unwrap_or(1),
            (None, Some(v)) => v,
            (None, None) => i64::from(n.velocity).saturating_add(add.unwrap_or(0)),
        };
        n.velocity = v.clamp(1, 127) as u8;
        edited.push(i);
    }
    let new_of = sort_tracked(seq);
    let after: Vec<usize> = edited.iter().filter_map(|&i| new_of.get(i).copied()).collect();
    let moved: Vec<[usize; 2]> = new_of.iter().enumerate().filter(|(old, new)| old != *new).map(|(old, &new)| [old, new]).collect();
    Ok(json!({"changed": after.len(), "indices": after, "moved": moved}))
}

/// [`Sequence::sort`], returning the new index of every note by its old index. The notes are
/// put in order here with the same stable sort and key, so notes the key ties (identical except
/// for release velocity) keep their order and each one's new place is known; `Sequence::sort` then
/// finds the notes already in order and sorts only the controllers and SysEx.
fn sort_tracked(seq: &mut Sequence) -> Vec<usize> {
    let mut order: Vec<usize> = (0..seq.notes.len()).collect();
    order.sort_by_key(|&i| seq.notes.get(i).map(|a| (a.start, a.pitch, a.channel, a.length, a.velocity)));
    let sorted: Vec<Note> = order.iter().filter_map(|&i| seq.notes.get(i).copied()).collect();
    seq.notes = sorted;
    seq.sort();
    let mut new_of = vec![0; order.len()];
    for (new, &old) in order.iter().enumerate() {
        if let Some(slot) = new_of.get_mut(old) {
            *slot = new;
        }
    }
    new_of
}

#[cfg(test)]
mod tests {
    use super::*;
    use soundcraft_model::{ChannelFormat, TrackKind};

    #[test]
    fn editor_tool_switches_and_refuses_unknown_tools() {
        let mut e = Engine::default();
        assert_eq!(e.execute("midi.editor_tool", &json!({})).unwrap()["tool"], "select");
        for tool in ["draw", "erase", "select"] {
            e.execute("midi.editor_tool", &json!({"tool": tool})).unwrap();
            assert_eq!(e.execute("midi.editor_tool", &json!({})).unwrap()["tool"], tool);
        }
        e.execute("midi.editor_tool", &json!({"tool": "erase"})).unwrap();
        assert!(e.execute("midi.editor_tool", &json!({"tool": "split"})).is_err());
        assert!(e.execute("midi.editor_tool", &json!({"tool": 2})).is_err(), "a tool that is not a string is refused, not read as a query");
        assert_eq!(e.execute("midi.editor_tool", &json!({})).unwrap()["tool"], "erase", "a refused tool keeps the current one");
    }

    #[test]
    fn undo_and_redo_keep_the_editor_tool() {
        let mut e = Engine::default();
        e.execute("track.new", &json!({"kind": "midi", "name": "Keys"})).unwrap();
        let t = e.session().tracks[0].id;
        let clip = e.execute("midi.new_clip", &json!({"track": t.0, "start": 0, "end": 96_000})).unwrap()["clip"].clone();
        e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": 0, "length_ticks": 480})).unwrap();
        e.execute("midi.editor_tool", &json!({"tool": "erase"})).unwrap();
        e.execute("midi.note_delete", &json!({"clip": clip, "indices": [0]})).unwrap();
        e.execute("midi.editor_tool", &json!({"tool": "select"})).unwrap();
        e.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(e.execute("midi.editor_tool", &json!({})).unwrap()["tool"], "select", "Undo must not bring Erase back");
        e.execute("midi.editor_tool", &json!({"tool": "draw"})).unwrap();
        e.execute("edit.redo", &json!({})).unwrap();
        assert_eq!(e.execute("midi.editor_tool", &json!({})).unwrap()["tool"], "draw", "nor Redo change the tool");
    }

    #[test]
    fn editor_view_switches_to_the_step_sequencer_and_refuses_views_not_built_yet() {
        let mut e = Engine::default();
        assert_eq!(e.execute("midi.editor_view", &json!({"view": "step_grid"})).unwrap()["view"], "step_grid");
        assert_eq!(e.execute("midi.editor_view", &json!({})).unwrap()["view"], "step_grid", "the view is kept");
        assert_eq!(e.execute("midi.editor_view", &json!({"view": "piano_roll"})).unwrap()["view"], "piano_roll");
        for view in [json!("fretboard"), json!("score"), json!(1), Value::Null] {
            let before = e.session().edit.values.clone();
            assert!(e.execute("midi.editor_view", &json!({"view": view})).is_err(), "{view} should be refused");
            assert_eq!(e.session().edit.values, before, "a refused {view} changed the settings");
            assert_eq!(e.execute("midi.editor_view", &json!({})).unwrap()["view"], "piano_roll");
        }
    }

    #[test]
    fn create_clip_add_edit_move_delete() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
        let r = e.execute("midi.new_clip", &json!({"track": t.0})).unwrap();
        let clip = r["clip"].as_u64().unwrap();
        e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": 0})).unwrap();
        e.execute("midi.note_add", &json!({"clip": clip, "pitch": 64, "start_ticks": 480})).unwrap();
        e.execute("midi.note_edit", &json!({"clip": clip, "index": 0, "velocity": 30})).unwrap();
        e.execute("midi.notes_move", &json!({"clip": clip, "indices": [1], "semitones": 3})).unwrap();
        let n = e.execute("midi.notes", &json!({"clip": clip})).unwrap();
        assert_eq!(n["notes"][0]["velocity"], 30);
        assert_eq!(n["notes"][1]["pitch"], 67);
        e.execute("midi.note_delete", &json!({"clip": clip, "indices": [0]})).unwrap();
        assert_eq!(e.execute("midi.notes", &json!({"clip": clip})).unwrap()["notes"].as_array().map(Vec::len), Some(1));
        assert!(e.execute("midi.note_edit", &json!({"clip": clip, "index": 99})).is_err());
    }

    #[test]
    fn notes_velocity_changes_only_the_named_notes() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
        let clip = e.execute("midi.new_clip", &json!({"track": t.0})).unwrap()["clip"].as_u64().unwrap();
        for s in [0, 480, 960, 1440] {
            e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": s, "velocity": 100})).unwrap();
        }
        let vels = |e: &mut Engine| -> Vec<i64> {
            let n = e.execute("midi.notes", &json!({"clip": clip})).unwrap();
            n["notes"].as_array().unwrap().iter().map(|x| x["velocity"].as_i64().unwrap()).collect()
        };
        e.execute("midi.notes_velocity", &json!({"clip": clip, "indices": [0, 2], "add": 20})).unwrap();
        let v = vels(&mut e);
        assert!(v[0] > v[1] && v[2] > v[3], "the named notes rose: {v:?}");
        assert_eq!((v[1], v[3]), (100, 100), "the others, including the last note, kept theirs: {v:?}");
        e.execute("midi.notes_velocity", &json!({"clip": clip, "indices": [1], "set": 300})).unwrap();
        assert_eq!(vels(&mut e)[1], 127, "set is clamped to the top of the range, not wrapped");
        e.execute("midi.notes_velocity", &json!({"clip": clip, "indices": [1], "set": -5})).unwrap();
        assert_eq!(vels(&mut e)[1], 1, "and to the bottom");
        assert!(e.execute("midi.notes_velocity", &json!({"clip": clip, "indices": [1]})).is_err());
        e.execute("midi.notes_velocity", &json!({"clip": clip, "indices": [3, 0], "values": [40, 50]})).unwrap();
        let v = vels(&mut e);
        assert!(v[3] < v[0] && v[0] < v[2], "each named note took its own value: {v:?}");
        assert!(e.execute("midi.notes_velocity", &json!({"clip": clip, "indices": [0, 1], "values": [40]})).is_err());
        let before = vels(&mut e);
        for bad in [json!([90, null]), json!([90, "loud"]), json!(90)] {
            assert!(e.execute("midi.notes_velocity", &json!({"clip": clip, "indices": [0, 1], "values": bad})).is_err(), "{bad} is refused");
        }
        assert_eq!(vels(&mut e), before, "a refused call changes nothing");
    }

    #[test]
    fn notes_velocity_refuses_bad_indices_and_conflicting_or_malformed_changes() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
        let clip = e.execute("midi.new_clip", &json!({"track": t.0})).unwrap()["clip"].as_u64().unwrap();
        for s in [0, 480] {
            e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": s, "velocity": 100})).unwrap();
        }
        let vels = |e: &mut Engine| -> Vec<i64> {
            let n = e.execute("midi.notes", &json!({"clip": clip})).unwrap();
            n["notes"].as_array().unwrap().iter().map(|x| x["velocity"].as_i64().unwrap()).collect()
        };
        let before = vels(&mut e);
        for p in [
            json!({"clip": clip, "add": 10}),
            json!({"clip": clip, "indices": 0, "add": 10}),
            json!({"clip": clip, "indices": [-1, 1], "values": [40]}),
            json!({"clip": clip, "indices": [-1, 1], "values": [40, 50]}),
            json!({"clip": clip, "indices": [0.5], "add": 10}),
            json!({"clip": clip, "indices": [0, 0], "values": [40, 50]}),
            json!({"clip": clip, "indices": [0, 7], "add": 10}),
            json!({"clip": clip, "indices": [0], "set": "90", "add": 10}),
            json!({"clip": clip, "indices": [0], "set": 90.5}),
            json!({"clip": clip, "indices": [0], "add": "10"}),
            json!({"clip": clip, "indices": [0], "set": 90, "add": 10}),
            json!({"clip": clip, "indices": [0], "set": 90, "values": [40]}),
        ] {
            assert!(e.execute("midi.notes_velocity", &p).is_err(), "{p} is refused");
        }
        assert_eq!(vels(&mut e), before, "a refused call changes nothing");
        let r = e.execute("midi.notes_velocity", &json!({"clip": clip, "indices": [], "add": 10})).unwrap();
        assert_eq!(r["changed"], 0, "an empty selection is a valid request that changes nothing");
    }

    #[test]
    fn notes_velocity_reports_where_each_edited_note_went() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
        let clip = e.execute("midi.new_clip", &json!({"track": t.0})).unwrap()["clip"].as_u64().unwrap();
        // Two notes identical except for velocity: they sort by it.
        for v in [80, 100] {
            e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": 0, "velocity": v})).unwrap();
        }
        let vel_at = |e: &mut Engine, i: u64| e.execute("midi.notes", &json!({"clip": clip})).unwrap()["notes"][i as usize]["velocity"].as_i64();
        // Raising the first past the second swaps them; the reply follows the edited note.
        let r = e.execute("midi.notes_velocity", &json!({"clip": clip, "indices": [0], "set": 110})).unwrap();
        let at = r["indices"][0].as_u64().unwrap();
        assert_eq!(vel_at(&mut e, at), Some(110), "the reported index holds the edited note");
        assert!(r["moved"].as_array().is_some_and(|m| m.len() == 2), "both notes changed places: {r}");
        // Setting a note to its twin's velocity: the reply names the edited note, not the twin.
        assert_eq!(at, 1);
        let twin = vel_at(&mut e, 0);
        let r = e.execute("midi.notes_velocity", &json!({"clip": clip, "indices": [1], "set": twin})).unwrap();
        assert_eq!(r["indices"][0].as_u64(), Some(1), "a tie keeps the edited note where it was, and the reply says so");
        assert!(r["moved"].as_array().is_some_and(Vec::is_empty));
    }

    #[test]
    fn notes_move_left_past_zero_keeps_spacing() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
        let r = e.execute("midi.new_clip", &json!({"track": t.0})).unwrap();
        let clip = r["clip"].as_u64().unwrap();
        for s in [100, 200, 300] {
            e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": s})).unwrap();
        }
        e.execute("midi.notes_move", &json!({"clip": clip, "indices": [0, 1], "ticks": -150})).unwrap();
        let n = e.execute("midi.notes", &json!({"clip": clip})).unwrap();
        let starts: Vec<i64> = n["notes"].as_array().unwrap().iter().map(|x| x["start"].as_i64().unwrap()).collect();
        assert_eq!(starts, [0, 100, 300]);
    }

    #[test]
    fn notes_move_without_left_overflow_does_not_shift_selection() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
        let clip = e.execute("midi.new_clip", &json!({"track": t.0})).unwrap()["clip"].as_u64().unwrap();
        for s in [0, 100] {
            e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": s})).unwrap();
        }
        seq_mut(&mut e, ClipId(clip), "test").unwrap().notes[0].start = -50;
        e.execute("midi.notes_move", &json!({"clip": clip, "indices": [0, 1], "ticks": 0})).unwrap();
        let n = e.execute("midi.notes", &json!({"clip": clip})).unwrap();
        let starts: Vec<i64> = n["notes"].as_array().unwrap().iter().map(|x| x["start"].as_i64().unwrap()).collect();
        assert_eq!(starts, [0, 100]);
    }

    #[test]
    fn notes_move_huge_params_do_not_overflow() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
        let r = e.execute("midi.new_clip", &json!({"track": t.0})).unwrap();
        let clip = r["clip"].as_u64().unwrap();
        e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": 480})).unwrap();
        e.execute("midi.notes_move", &json!({"clip": clip, "indices": [0], "ticks": i64::MAX})).unwrap();
        let n = e.execute("midi.notes", &json!({"clip": clip})).unwrap();
        assert_eq!(n["notes"][0]["start"], i64::MAX);
        e.execute("midi.notes_move", &json!({"clip": clip, "indices": [0], "semitones": i64::MAX})).unwrap();
        let n = e.execute("midi.notes", &json!({"clip": clip})).unwrap();
        assert_eq!(n["notes"][0]["pitch"], 127);
    }

    #[test]
    fn notes_move_reports_where_the_moved_notes_went() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
        let clip = e.execute("midi.new_clip", &json!({"track": t.0})).unwrap()["clip"].as_u64().unwrap();
        for start in [0, 480, 960] {
            e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": start})).unwrap();
        }
        let r = e.execute("midi.notes_move", &json!({"clip": clip, "indices": [0], "ticks": 720})).unwrap();
        assert_eq!(r["indices"], json!([1]));
        let notes = e.execute("midi.notes", &json!({"clip": clip})).unwrap();
        assert_eq!(notes["notes"][1]["start"], 720);
    }

    #[test]
    fn reference_tracks_toggle_and_are_saved_with_the_session() {
        let mut e = Engine::default();
        let keys = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
        let pad = e.session_mut().add_track(TrackKind::Midi, ChannelFormat::Stereo, Some("Pad"));
        e.execute("midi.reference_tracks", &json!({"tracks": ["Pad"]})).unwrap();
        assert_eq!(midi_reference_tracks(e.session()), [pad]);
        let back = Session::from_json(&e.session().to_json().unwrap()).unwrap();
        assert_eq!(midi_reference_tracks(&back), [pad], "the choice is saved with the session");
        // Toggling a mix of on and off turns them all on; toggling again turns them all off.
        e.execute("midi.reference_tracks", &json!({"tracks": [keys.0, pad.0]})).unwrap();
        assert_eq!(midi_reference_tracks(e.session()), [keys, pad]);
        e.execute("midi.reference_tracks", &json!({"tracks": [keys.0, pad.0]})).unwrap();
        assert!(midi_reference_tracks(e.session()).is_empty());
    }

    #[test]
    fn reference_tracks_refuse_audio_tracks_and_change_nothing() {
        let mut e = Engine::default();
        e.session_mut().add_track(TrackKind::Midi, ChannelFormat::Stereo, Some("Pad"));
        let bass = e.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Bass"));
        let before = e.session().edit.flags.clone();
        assert!(e.execute("midi.reference_tracks", &json!({"tracks": ["Pad", bass.0]})).is_err());
        assert_eq!(e.session().edit.flags, before);
    }

    #[test]
    fn reference_tracks_refuse_a_tracks_value_that_is_not_a_list() {
        let mut e = Engine::default();
        let keys = e.session_mut().add_track(TrackKind::Midi, ChannelFormat::Stereo, Some("Keys"));
        e.session_mut().add_track(TrackKind::Midi, ChannelFormat::Stereo, Some("Pad"));
        e.execute("edit.select", &json!({"tracks": ["Keys"]})).unwrap();
        let before = e.session().edit.flags.clone();
        for tracks in [json!("Pad"), json!(keys.0), json!({"a": 1}), json!(true)] {
            assert!(e.execute("midi.reference_tracks", &json!({"tracks": tracks})).is_err(), "{tracks}");
            assert_eq!(e.session().edit.flags, before, "{tracks} changed the selected tracks");
        }
        // A null means the same as leaving it out: the selected tracks.
        e.execute("midi.reference_tracks", &json!({"tracks": null})).unwrap();
        assert_eq!(midi_reference_tracks(e.session()), [keys]);
    }

    #[test]
    fn undo_and_redo_keep_the_reference_tracks() {
        let mut e = Engine::default();
        e.execute("track.new", &json!({"kind": "midi", "name": "Keys"})).unwrap();
        e.execute("track.new", &json!({"kind": "midi", "name": "Lead"})).unwrap();
        let lead = e.session().track_by_name("Lead").unwrap().id;
        let clip = e.execute("midi.new_clip", &json!({"track": "Keys", "start": 0, "end": 96_000})).unwrap()["clip"].clone();
        e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60})).unwrap();
        e.execute("midi.reference_tracks", &json!({"tracks": ["Lead"], "shown": true})).unwrap();
        e.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(midi_reference_tracks(e.session()), [lead], "undoing a note must not hide Lead");
        e.execute("midi.reference_tracks", &json!({"tracks": ["Lead"], "shown": false})).unwrap();
        e.execute("edit.redo", &json!({})).unwrap();
        assert!(midi_reference_tracks(e.session()).is_empty(), "nor redoing it show Lead again");
    }

    #[test]
    fn a_track_made_after_undo_does_not_take_over_a_reference_flag() {
        let mut e = Engine::default();
        let new_track = |e: &mut Engine, name: &str| {
            e.execute("track.new", &json!({"kind": "midi", "name": name})).unwrap();
            e.session().track_by_name(name).unwrap().id
        };
        let pad = new_track(&mut e, "Pad");
        e.execute("midi.reference_tracks", &json!({"tracks": ["Pad"], "shown": true})).unwrap();
        e.execute("edit.undo", &json!({})).unwrap();
        e.execute("edit.redo", &json!({})).unwrap();
        assert_eq!(midi_reference_tracks(e.session()), [pad], "Pad comes back as it was");
        e.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(new_track(&mut e, "Bells"), pad, "Undo rewound the ID counter");
        assert!(midi_reference_tracks(e.session()).is_empty(), "nobody chose to show Bells");
    }

    #[test]
    fn rejects_audio_tracks() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        assert!(e.execute("midi.new_clip", &json!({"track": t.0})).is_err());
    }
}
