//! MIDI note editing (MIDI Editor, pencil on MIDI tracks).
use super::{CommandSpec, always, bad, clip_id, has_tracks, i64_or, range_param, str_param, track_param, tracks_required};

use super::more_util::{set_text, text};
use crate::{Engine, Result, cmd};
use serde_json::{Value, json};
use soundcraft_midi::{KeyScale, Note, Scale, Sequence, parse_pitch_class, pitch_class_name};
use soundcraft_model::{ChannelFormat, Clip, ClipContent, ClipId, EditState, Insert, Route, Session, TrackId, TrackKind};
use soundcraft_time::{Samples, TICKS_PER_QUARTER};
use std::collections::BTreeSet;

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
        cmd!(
            "midi.note_add",
            "Add Note",
            [],
            None,
            "{clip, pitch, start_ticks, length_ticks?: 480, velocity?: 100, channel?: 0, to_scale?: false} (to_scale: the nearest pitch in the MIDI Editor's scale) — 960 ticks per quarter note",
            always,
            note_add
        ),
        cmd!(
            "midi.note_edit",
            "Edit Note",
            [],
            None,
            "{clip, index, pitch?, start_ticks?, length_ticks?, velocity?} — 960 ticks per quarter note",
            always,
            note_edit
        ),
        cmd!("midi.note_delete", "Delete Notes", [], None, "{clip, indices: [n]}", always, note_delete),
        cmd!(
            "midi.notes_move",
            "Move Notes",
            [],
            None,
            "{clip, indices: [n], ticks?: 0, semitones?: 0 | scale_steps?: 0, copy?: false} (scale_steps: degrees of the MIDI Editor's scale) — 960 ticks per quarter note",
            always,
            notes_move
        ),
        cmd!("midi.notes_split", "Split Notes at Ticks", [], None, "{clip, indices: [n], at_ticks? | grid_ticks?}", always, notes_split),
        cmd!(
            "midi.notes_join",
            "Join Notes",
            [],
            None,
            "{clip, indices: [n]} (touching or overlapping, same pitch and channel; the first note's velocity is kept)",
            always,
            notes_join
        ),
        cmd!(
            "midi.notes_velocity",
            "Change Note Velocity",
            [],
            None,
            "{clip, indices: [n], set?: 1-127 | add?: n | values?: [1-127 per index]} (exactly one of set, add and values)",
            always,
            notes_velocity
        ),
        cmd!(
            "midi.fret_write",
            "Write Fret Note",
            [],
            None,
            "{clip, string: 1-6 (1 = high E, standard tuning), fret: 0-24, start_ticks? (default: the insertion point, which then moves on by the length; playback goes on where it is), length_ticks? (default: midi.note_length, the grid unless set), velocity?: 100}",
            always,
            fret_write
        ),
        cmd!(
            noundo "midi.audition",
            "Audition Note",
            [],
            None,
            "{track, on: bool, note: 0-127 (required with on: true; without it, on: false releases every auditioned note on the track), velocity?: 1-127 (default 100)}",
            always,
            audition
        ),
        cmd!(noundo "midi.editor_tool", "MIDI Editor Tool", [], None, "{tool?: select|draw|erase} (without tool: the current one)", always, editor_tool),
        cmd!(noundo "midi.editor_view", "MIDI Editor View", [], None, "{view?: piano_roll|step_grid|fretboard} (without view: the current one)", always, editor_view),
        cmd!(noundo "midi.editor_note_names", "Show Note Names in the MIDI Editor", [], None, "{value?: bool} (toggles when omitted) — the pitch name on each note that has room for it → {value}", always, editor_note_names),
        cmd!(
            noundo "midi.reference_tracks",
            "Show Notes in MIDI Editor",
            [],
            None,
            "{tracks?, shown?: bool} (toggles when omitted) — MIDI tracks whose notes the MIDI Editor shows, read-only, behind the edited clip",
            has_tracks,
            reference_tracks
        ),
        cmd!(
            noundo "midi.scale",
            "MIDI Editor Scale",
            [],
            None,
            "{scale?: 'follow'|'none'|'major'|'natural_minor'|…, root?: 'C'…'B' or 0–11} (without scale: the current one) — rows the MIDI Editor highlights; 'follow' uses the session key at the edited clip's start",
            always,
            editor_scale
        ),
        cmd!(
            noundo "midi.scale_snap",
            "Snap to Scale",
            [],
            None,
            "{on?: bool} (toggles when omitted) — notes added with the pencil, dragged or moved with Up/Down in the MIDI Editor stay in its scale",
            always,
            set_scale_snap
        ),
        cmd!(
            "midi.notes_to_new_track",
            "Move Notes to New Track",
            [],
            None,
            "{clip, indices: [n], copy?: false} — moves (or copies) the notes to a new instrument track under the clip's track",
            always,
            notes_to_new_track
        ),
    ]
}

/// How the MIDI Editor shows the clip it edits: the piano roll, the Step Sequencer (#2394, which
/// edits through `midi.step_grid` and `midi.step_set`) or the fretboard (`midi.fret_write`).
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

    /// The view the MIDI Editor shows in `s`. A saved value naming no view known here
    /// (from a newer version, say) shows the piano roll.
    pub fn current(s: &Session) -> Self {
        let code = s.edit.value(VIEW_KEY, 0.0);
        Self::ALL.into_iter().find(|v| f64::from(*v as u8) == code).unwrap_or(MidiEditorView::PianoRoll)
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

    /// Whether the tool does anything in `view`. The Fretboard view writes the note of the fret
    /// clicked, with Select as with Draw; it has nothing for Erase to do.
    pub fn works_in(self, view: MidiEditorView) -> bool {
        !(self == MidiEditorTool::Erase && view == MidiEditorView::Fretboard)
    }
}

/// The key in the session's view settings that keeps the MIDI Editor's tool.
const TOOL_KEY: &str = "midi.editor_tool";

/// The key in the session's view settings that keeps whether the notes show their names.
const NAMES_KEY: &str = "midi.editor_note_names";

/// Whether the MIDI Editor's notes show their names, which they do until they are turned off.
pub fn midi_editor_note_names(s: &soundcraft_model::Session) -> bool {
    s.edit.values.get(NAMES_KEY).is_none_or(|v| *v > 0.5)
}

/// The settings of the MIDI Editor and Input Quantize that Undo and Redo leave as they are, like the
/// Edit mode: they are how you work, not part of the edit being undone.
pub(crate) const KEPT_BY_UNDO: [&str; 6] =
    [VIEW_KEY, TOOL_KEY, NAMES_KEY, "midi.input_quantize.grid_ticks", "midi.input_quantize.strength", "midi.input_quantize.swing"];

/// Set (or, without `tool`, report) the MIDI Editor's tool.
fn editor_tool(e: &mut Engine, p: &Value) -> Result<Value> {
    if p.get("tool").is_none_or(Value::is_null) {
        return Ok(json!({"tool": MidiEditorTool::current(e.session()).id()}));
    }
    let Some(id) = str_param(p, "tool") else {
        return Err(bad("midi.editor_tool", "tool must be a string: select, draw or erase"));
    };
    let tool = MidiEditorTool::from_id(id).ok_or_else(|| bad("midi.editor_tool", "unknown tool; use select, draw or erase"))?;
    if !tool.works_in(MidiEditorView::current(e.session())) {
        return Err(bad("midi.editor_tool", "the Erase tool does nothing in the Fretboard view: use Select or Draw there"));
    }
    if MidiEditorTool::current(e.session()) != tool {
        e.session_mut().edit.values.insert(TOOL_KEY.to_string(), f64::from(tool as u8));
    }
    Ok(json!({"tool": tool.id()}))
}

/// Show or hide the note names; without `value`, the other of the two.
fn editor_note_names(e: &mut Engine, p: &Value) -> Result<Value> {
    let shown = midi_editor_note_names(e.session());
    let value = match p.get("value") {
        None | Some(Value::Null) => !shown,
        Some(v) => v.as_bool().ok_or_else(|| bad("midi.editor_note_names", "`value` must be true or false"))?,
    };
    if value != shown {
        e.session_mut().edit.values.insert(NAMES_KEY.to_string(), f64::from(u8::from(value)));
    }
    Ok(json!({"value": value}))
}

/// Set (or, without `view`, report) the MIDI Editor's view. An unknown view is refused
/// and the current one kept, so no caller lands on an empty editor.
fn editor_view(e: &mut Engine, p: &Value) -> Result<Value> {
    if p.get("view").is_none() {
        return Ok(json!({"view": MidiEditorView::current(e.session()).id()}));
    }
    let Some(id) = str_param(p, "view") else {
        return Err(bad("midi.editor_view", "view must be a string: piano_roll, step_grid or fretboard"));
    };
    let view = MidiEditorView::from_id(id).ok_or_else(|| bad("midi.editor_view", "unknown view; use piano_roll, step_grid or fretboard"))?;
    if MidiEditorView::current(e.session()) != view {
        e.session_mut().edit.values.insert(VIEW_KEY.to_string(), f64::from(view as u8));
    }
    Ok(json!({"view": view.id()}))
}

/// Sound or release a note on a track's instrument, the way the MIDI Editor's piano keys and frets
/// do, whether or not the track is armed or monitored. The host plays it on the audio output; the
/// reply says `sent: false`, with a `reason`, when nothing can sound it (no audio output, as in
/// the CLI and headless MCP, no instrument on the track, or an inactive track), so a caller never
/// takes a silent note for a played one. Releases follow the same path: whoever sounds a note
/// releases it, or releases them all with `{track, on: false}`.
fn audition(e: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "midi.audition";
    let track = track_param(e, CMD, p, "track")?.ok_or_else(|| bad(CMD, "`track` required"))?;
    let on = p.get("on").ok_or_else(|| bad(CMD, "`on` required: true sounds the note, false releases it"))?;
    let on = on.as_bool().ok_or_else(|| bad(CMD, "`on` must be true or false"))?;
    let note = match p.get("note") {
        None if on => return Err(bad(CMD, "`note` required: a MIDI pitch, 0-127")),
        None => None,
        Some(v) => {
            Some(v.as_u64().and_then(|n| u8::try_from(n).ok()).filter(|n| *n <= 127).ok_or_else(|| bad(CMD, "`note` must be a MIDI pitch, 0-127"))?)
        }
    };
    let velocity = match p.get("velocity") {
        None => 100,
        Some(v) => {
            v.as_u64().and_then(|n| u8::try_from(n).ok()).filter(|n| (1..=127).contains(n)).ok_or_else(|| bad(CMD, "`velocity` must be 1-127"))?
        }
    };
    let t = e.session().track(track).ok_or_else(|| bad(CMD, "no such track"))?;
    if !t.kind.is_midi() {
        return Err(bad(CMD, format!("`{}` is not a MIDI or instrument track", t.name)));
    }
    let why = if t.inactive {
        Some(("inactive", "the track is inactive"))
    } else if t.instrument.is_none() {
        Some(("no_instrument", "the track has no instrument to play the note"))
    } else if !e.live_audio {
        Some(("no_audio_output", "there is no audio output to play the note on (the CLI and headless MCP have none)"))
    } else {
        None
    };
    // A release goes out even when nothing could sound now: the note may have been sounded
    // before the track or the output changed.
    let send = why.is_none() || (!on && e.live_audio);
    if send {
        e.transport_requests.push(crate::TransportRequest::Audition { track, note, velocity: if on { velocity } else { 0 } });
    }
    let mut reply = json!({"track": track.0, "note": note, "on": on, "sent": send});
    if let Some((code, message)) = why.filter(|_| !send) {
        reply["reason"] = json!(code);
        reply["message"] = json!(message);
    }
    Ok(reply)
}

/// The open strings of a six-string guitar in standard tuning, as MIDI pitches, from string 1 (the
/// high E) to string 6 (the low E).
pub const STANDARD_TUNING: [u8; 6] = [64, 59, 55, 50, 45, 40];

/// The highest fret `midi.fret_write` takes.
pub const MAX_FRET: u8 = 24;

/// The pitch of `fret` on `string` (1 = high E) in standard tuning, or `None` off the neck.
pub fn fret_pitch(string: u8, fret: u8) -> Option<u8> {
    let open = STANDARD_TUNING.get(usize::from(string).checked_sub(1)?)?;
    (fret <= MAX_FRET).then(|| open + fret)
}

/// A pitch's name in scientific pitch notation, the one guitarists use: middle C (60) is C4, so a
/// guitar's open strings read E2 A2 D3 G3 B3 E4. The piano roll keeps the app's own naming, where
/// middle C is C3 ([`soundcraft_midi::note_name`]).
pub fn scientific_note_name(pitch: u8) -> String {
    const CLASSES: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];
    let class = CLASSES.get(usize::from(pitch % 12)).copied().unwrap_or("?");
    format!("{class}{}", i32::from(pitch / 12) - 1)
}

/// The grid step in ticks at session tick `at`, from the session's grid value (a sixteenth for a
/// non-musical grid). A bar grid follows the meter there, so a bar in 3/4 is three quarter notes.
fn grid_ticks(s: &Session, at: i64) -> i64 {
    match s.edit.grid {
        soundcraft_time::GridValue::Note { value, dotted, triplet } => {
            let mut g = if value == soundcraft_time::NoteValue::Bar { s.tempo.meter_at_tick(at).ticks_per_bar() } else { value.ticks() };
            if dotted {
                g = g * 3 / 2;
            }
            if triplet {
                g = g * 2 / 3;
            }
            g.max(1)
        }
        _ => TICKS_PER_QUARTER / 4,
    }
}

/// Whether the transport plays once the requests already waiting for the host have run.
pub(crate) fn plays_on(e: &Engine) -> bool {
    use crate::TransportRequest as R;
    e.transport_requests.iter().fold(e.transport.playing, |playing, r| match r {
        R::Play | R::PlayFrom(_) | R::PlaySelection | R::PlayRange(_) | R::AuditionRange(_) | R::HalfSpeed => true,
        R::Stop | R::CancelTake | R::Pause | R::ResetSession => false,
        R::TogglePlay => !playing,
        _ => playing,
    })
}

/// Write the note a fret plays into a MIDI clip. Without `start_ticks` the note goes at the
/// insertion point, which must be inside the clip, and the insertion point then moves on by the
/// note's length, so successive frets write a line of notes. While playing, only the insertion point
/// moves and playback goes on where it is; stopped, the transport goes with it while the edit and
/// timeline selections are linked. While recording, the insertion point stays where it is, so only a
/// write with `start_ticks` is taken then.
fn fret_write(e: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "midi.fret_write";
    let id = clip_id(p, CMD)?;
    let string = p.get("string").and_then(Value::as_u64).ok_or_else(|| bad(CMD, "`string` required: 1 (high E) to 6 (low E)"))?;
    let fret = p.get("fret").and_then(Value::as_u64).ok_or_else(|| bad(CMD, "`fret` required: 0 to 24"))?;
    let pitch = u8::try_from(string)
        .ok()
        .zip(u8::try_from(fret).ok())
        .and_then(|(s, f)| fret_pitch(s, f))
        .ok_or_else(|| bad(CMD, "no such fret: strings are 1 (high E) to 6 (low E), frets 0 to 24"))?;
    let s = e.session();
    let Some((_, clip)) = s.find_clip(id) else { return Err(bad(CMD, "no such clip")) };
    let (sr, clip_start, clip_end) = (s.sample_rate, clip.start, clip.end());
    let base = s.tempo.samples_to_ticks(clip_start, sr);
    let len_ticks = s.tempo.samples_to_ticks(clip_end, sr) - base;
    let at_insertion = p.get("start_ticks").is_none();
    let start = if at_insertion {
        // Also a Record, or a Play in Record Ready, still waiting in this pass: it starts the take before this write is done.
        if e.transport.recording || e.records_on() {
            return Err(bad(CMD, "can't write at the insertion point while recording: stop recording first, or pass start_ticks"));
        }
        // Check the sample position first: rounding to ticks can pull a point just outside an
        // off-grid clip edge onto the clip's first or last tick.
        let insertion = s.edit.selection.start;
        let at = s.tempo.samples_to_ticks(insertion, sr) - base;
        if !(clip_start..clip_end).contains(&insertion) || !(0..len_ticks).contains(&at) {
            return Err(bad(CMD, "the insertion point is outside the clip: place it inside the clip, or pass start_ticks"));
        }
        at
    } else {
        // An explicit start has to be inside the clip too, as the insertion point does: a note
        // written past the clip's end would be stored where nothing plays or shows it.
        let at = p.get("start_ticks").and_then(Value::as_i64).ok_or_else(|| bad(CMD, "start_ticks must be a whole number of ticks"))?;
        if !(0..len_ticks).contains(&at) {
            return Err(bad(CMD, format!("start_ticks {at} is outside the clip: use 0 to {}", len_ticks - 1)));
        }
        at
    };
    let new_length = super::MidiNoteLength::current(s).ticks().unwrap_or_else(|| grid_ticks(s, base.saturating_add(start)));
    let length = i64_or(p, "length_ticks", new_length).max(1);
    let velocity = i64_or(p, "velocity", 100);
    let added = note_add(e, &json!({"clip": id.0, "pitch": pitch, "start_ticks": start, "length_ticks": length, "velocity": velocity}))?;
    let mut reply = json!({"index": added["index"], "notes": added["notes"], "pitch": pitch, "name": scientific_note_name(pitch), "start_ticks": start, "length_ticks": length, "note_map": added["note_map"]});
    if at_insertion {
        let playing = plays_on(e);
        let s = e.session_mut();
        let next = s.tempo.tick_to_samples(base.saturating_add(start).saturating_add(length), sr);
        s.edit.selection = soundcraft_time::Range::point(next);
        if !playing && s.edit.link_timeline_edit {
            s.edit.playhead = next;
            e.transport_requests.push(crate::TransportRequest::Locate(next));
        }
        reply["next"] = json!(next);
    }
    Ok(reply)
}

/// `edit.flags` key that marks a track as a MIDI Editor reference track.
fn reference_flag(t: TrackId) -> String {
    format!("midi_editor.reference.{}", t.0)
}

/// The MIDI tracks whose notes the MIDI Editor shows behind the edited clip, in track order.
/// A flag an older build left for a deleted track is ignored, and no later track gets its id: only Undo rewinds the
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

/// `edit.flags` text setting holding the MIDI Editor's scale: absent follows the session key.
const SCALE_SETTING: &str = "midi_editor.scale";

/// The scale the MIDI Editor highlights, as chosen by the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScaleChoice {
    /// Not chosen: use the session key at the edited clip's start.
    Follow,
    /// Highlighting turned off.
    Off,
    Fixed(KeyScale),
}

impl ScaleChoice {
    /// The scale to highlight for a clip starting at `at`.
    pub fn resolve(self, s: &Session, at: Samples) -> Option<KeyScale> {
        match self {
            ScaleChoice::Follow => session_key_at(s, at),
            ScaleChoice::Off => None,
            ScaleChoice::Fixed(k) => Some(k),
        }
    }
}

/// `edit.flags` flag: the MIDI Editor snaps new and moved notes to its scale.
pub(crate) const SCALE_SNAP: &str = "midi_editor.scale_snap";

/// Whether the MIDI Editor snaps new and moved notes to its scale (when it shows one).
pub fn midi_editor_scale_snap(s: &Session) -> bool {
    s.edit.flag(SCALE_SNAP)
}

/// The scale the MIDI Editor highlights for clip `id`, if any.
fn clip_scale(s: &Session, id: ClipId) -> Option<KeyScale> {
    let (_, c) = s.find_clip(id)?;
    midi_editor_scale(s).resolve(s, c.start)
}

/// The scale of clip `id` for a command that needs one.
fn scale_for(e: &Engine, id: ClipId, cmd: &str) -> Result<KeyScale> {
    clip_scale(e.session(), id).ok_or_else(|| bad(cmd, "the MIDI Editor highlights no scale for this clip; choose one with midi.scale"))
}

fn set_scale_snap(e: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "midi.scale_snap";
    let on = match p.get("on") {
        None | Some(Value::Null) => !midi_editor_scale_snap(e.session()),
        Some(v) => v.as_bool().ok_or_else(|| bad(CMD, "`on` must be true or false"))?,
    };
    if midi_editor_scale_snap(e.session()) != on {
        e.session_mut().edit.set_flag(SCALE_SNAP, on);
    }
    let choice = midi_editor_scale(e.session());
    // The scale is named as `midi.scale` names it.
    let mut out = scale_reply(choice);
    out["on"] = json!(on);
    if on && choice == ScaleChoice::Off {
        out["note"] = json!("no scale is highlighted, so notes are not snapped until one is chosen");
    } else if on && choice == ScaleChoice::Follow && !e.session().key_signatures.iter().any(|(_, k)| KeyScale::parse(k).is_some()) {
        // The command takes no clip, so a key that starts after a given clip can't be told here.
        out["note"] = json!(
            "the scale follows the session key, but the session has no key, so notes are not snapped until a key is added or a scale is chosen"
        );
    }
    Ok(out)
}

/// The stored scale setting as it is, absent when following; Undo and Redo carry it over.
pub(crate) fn scale_setting(edit: &EditState) -> Option<String> {
    text(edit, SCALE_SETTING)
}

pub(crate) fn set_scale_setting(edit: &mut EditState, value: Option<&str>) {
    set_text(edit, SCALE_SETTING, value);
}

/// The MIDI Editor's scale choice. A saved value it can't read counts as not chosen.
pub fn midi_editor_scale(s: &Session) -> ScaleChoice {
    match text(&s.edit, SCALE_SETTING).as_deref() {
        None => ScaleChoice::Follow,
        Some("none") => ScaleChoice::Off,
        Some(v) => KeyScale::parse(v).map_or(ScaleChoice::Follow, ScaleChoice::Fixed),
    }
}

/// The session key in effect at `at`, if its text reads as a key ("D minor"); otherwise no key.
pub fn session_key_at(s: &Session, at: Samples) -> Option<KeyScale> {
    // A session file may list its key changes in any order; of several at one position the last is in force.
    s.key_signatures.iter().filter(|(t, _)| *t <= at).max_by_key(|(t, _)| *t).and_then(|(_, k)| KeyScale::parse(k))
}

/// Set (or, without `scale`, report) the scale the MIDI Editor highlights. The reply names it as the
/// parameters do, so a script can put back what it read.
fn editor_scale(e: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "midi.scale";
    let root = match p.get("root") {
        None | Some(Value::Null) => None,
        Some(v) => Some(
            v.as_u64()
                .filter(|n| *n < 12)
                .and_then(|n| u8::try_from(n).ok())
                .or_else(|| v.as_str().and_then(parse_pitch_class))
                .ok_or_else(|| bad(CMD, "`root` must be a note name C to B or a number 0 to 11"))?,
        ),
    };
    if p.get("scale").is_none_or(Value::is_null) {
        // Not read as a query: the root asked for would be dropped without a word.
        if root.is_some() {
            return Err(bad(CMD, "`root` needs a `scale`"));
        }
        return Ok(scale_reply(midi_editor_scale(e.session())));
    }
    let Some(scale) = str_param(p, "scale") else {
        return Err(bad(CMD, "`scale` must be a string: follow, none or a scale id"));
    };
    let choice = match scale {
        "follow" | "none" if root.is_some() => return Err(bad(CMD, format!("`root` does not apply to `{scale}`"))),
        "follow" => ScaleChoice::Follow,
        "none" => ScaleChoice::Off,
        id => {
            let scale = Scale::from_id(id).ok_or_else(|| {
                let ids: Vec<_> = Scale::ALL.iter().map(|s| s.id()).collect();
                bad(CMD, format!("unknown scale `{id}`; use follow, none or one of {}", ids.join(", ")))
            })?;
            let root = root.unwrap_or(match midi_editor_scale(e.session()) {
                ScaleChoice::Fixed(k) => k.root,
                _ => 0,
            });
            ScaleChoice::Fixed(KeyScale::new(root, scale))
        }
    };
    let value = match choice {
        ScaleChoice::Follow => None,
        ScaleChoice::Off => Some("none".to_string()),
        ScaleChoice::Fixed(k) => Some(k.storage()),
    };
    if scale_setting(&e.session().edit) != value {
        set_scale_setting(&mut e.session_mut().edit, value.as_deref());
    }
    Ok(scale_reply(choice))
}

fn scale_reply(choice: ScaleChoice) -> Value {
    let scales = Scale::ALL.map(Scale::id);
    match choice {
        ScaleChoice::Follow => json!({"scale": "follow", "scales": scales}),
        ScaleChoice::Off => json!({"scale": "none", "scales": scales}),
        ScaleChoice::Fixed(k) => json!({"scale": k.scale.id(), "root": pitch_class_name(k.root), "scales": scales}),
    }
}

pub(super) fn seq_mut<'a>(e: &'a mut Engine, id: ClipId, cmd: &str) -> Result<&'a mut Sequence> {
    match e.session_mut().find_clip_mut(id).map(|c| &mut c.content) {
        Some(ClipContent::Midi { sequence }) => Ok(sequence),
        Some(_) => Err(bad(cmd, "not a MIDI clip")),
        None => Err(bad(cmd, "no such clip")),
    }
}

/// A new instrument track with the default instrument, named after `source` plus `suffix` and
/// placed right under it. It keeps the source's timebase, so notes moved there stay on the same
/// beats when the tempo changes, its key names and colour, and its folder and output, so the notes
/// keep playing through the mix they came from.
pub(super) fn new_note_track(s: &mut Session, source: TrackId, suffix: &str) -> TrackId {
    let (name, ticks, color, folder, output) = s.track(source).map_or_else(
        || (suffix.to_string(), true, Default::default(), None, Route::Main),
        |t| (format!("{} {suffix}", t.name), t.ticks_timebase, t.color, t.folder, t.mixer.output.clone()),
    );
    let nt = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some(&name));
    let key_names = super::key_names::key_names_of_copy(&s.edit, source, nt);
    s.edit.flags.extend(key_names);
    if let (Some(i), Some(ni)) = (s.track_index(source), s.track_index(nt)) {
        let tr = s.tracks.remove(ni);
        s.tracks.insert((i + 1).min(s.tracks.len()), tr);
    }
    if let Some(t) = s.track_mut(nt) {
        t.ticks_timebase = ticks;
        t.color = color;
        t.folder = folder;
        t.mixer.output = output;
        t.instrument = Some(Insert::new(super::track::DEFAULT_INSTRUMENT));
    }
    nt
}

/// Puts `notes` on `track`, which [`new_note_track`] made for this command, in a copy of clip
/// `from`: the same place, length, swing and Clip Effects, a new id, and only these notes.
/// Controllers and SysEx stay on `from`. (Split, trim, Merge MIDI and consolidate re-anchor packets
/// to the new clip start.) It clears nothing: the track holds only this command's other copies, and
/// clips that overlapped on the source keep each other there, with all their notes. Returns the new
/// clip's id.
pub(super) fn place_notes(s: &mut Session, track: TrackId, from: &Clip, notes: Vec<Note>) -> ClipId {
    let mut c = from.clone();
    c.id = crate::clip_effects::id_for_copy(s, from.id);
    c.content = ClipContent::Midi { sequence: Sequence { notes, ctrls: Vec::new(), sysex: Vec::new() } };
    let id = c.id;
    if let Some(pl) = s.track_mut(track).and_then(|t| t.playlist_mut()) {
        pl.clips.push(c);
        pl.sort();
    }
    id
}

/// Runs `edit` on a copy of MIDI clip `id`'s sequence and stores the copy only if it changed, so
/// an edit that changes nothing leaves no undo step and keeps Redo. `None` if `id` is not a MIDI clip.
pub(super) fn edit_seq<R>(e: &mut Engine, id: ClipId, edit: impl FnOnce(&mut Sequence) -> R) -> Option<R> {
    let mut next = seq_ref(e, id, "").ok()?.clone();
    let r = edit(&mut next);
    if seq_ref(e, id, "").is_ok_and(|now| next != *now)
        && let Ok(seq) = seq_mut(e, id, "")
    {
        *seq = next;
    }
    Some(r)
}

/// [`edit_seq`] that also sorts the copy ([`sort_tracked`]) and gives where each note went in the
/// sort. `edit` must leave the notes and controllers in the order it found them: they are compared
/// with the old ones, by place in the list, to keep the clip's Step Swing history
/// ([`crate::clip_effects::follow_swing`]). `None` if `id` is not a MIDI clip.
pub(super) fn edit_seq_sorted<R>(e: &mut Engine, id: ClipId, edit: impl FnOnce(&mut Sequence) -> R) -> Option<(R, Vec<usize>)> {
    let (r, new_of, before, after) = edit_seq(e, id, |sequence| {
        let before = (sequence.notes.clone(), sequence.ctrls.clone());
        let r = edit(sequence);
        let after = (sequence.notes.clone(), sequence.ctrls.clone());
        let new_of = sort_tracked(sequence);
        (r, new_of, before, after)
    })?;
    // The notes Step Swing moved are known by what they are now: the edit may change that too.
    if before.0 != after.0 {
        crate::clip_effects::follow_swing(e.session_mut(), id, (&before.0, &after.0), (&before.1, &after.1));
    }
    Some((r, new_of))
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
    let pitch = i64_or(p, "pitch", 60).clamp(0, 127);
    let to_scale = match p.get("to_scale") {
        None | Some(Value::Null) => false,
        Some(v) => v.as_bool().ok_or_else(|| bad("midi.note_add", "`to_scale` must be true or false"))?,
    };
    let pitch = if to_scale { scale_for(e, id, "midi.note_add")?.clamp_midi(pitch) } else { pitch as u8 };
    let n = Note {
        pitch,
        velocity: i64_or(p, "velocity", 100).clamp(1, 127) as u8,
        release_velocity: 64,
        channel: i64_or(p, "channel", 0).clamp(0, 15) as u8,
        start: i64_or(p, "start_ticks", 0).max(0),
        length: i64_or(p, "length_ticks", TICKS_PER_QUARTER / 2).max(1),
    };
    let seq = seq_mut(e, id, "midi.note_add")?;
    let added = seq.notes.len();
    seq.notes.push(n);
    let new_of = sort_tracked(seq);
    let index = new_of.get(added).copied().unwrap_or(0);
    Ok(json!({"index": index, "notes": seq.notes.len(), "note_map": [note_map(id, new_of.iter().take(added).copied().map(Some))]}))
}

fn note_edit(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = clip_id(p, "midi.note_edit")?;
    let idx = p.get("index").and_then(Value::as_u64).ok_or_else(|| bad("midi.note_edit", "`index` required"))? as usize;
    let seq = seq_mut(e, id, "midi.note_edit")?;
    let before = seq.notes.clone();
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
    let ctrls_before = seq.ctrls.clone();
    pressure_follows(&mut seq.ctrls, &before, &seq.notes, false);
    let (after, ctrls_after) = (seq.notes.clone(), seq.ctrls.clone());
    let new_of = sort_tracked(seq);
    // The notes Step Swing moved are known by what they are now: the edit changes that too.
    crate::clip_effects::follow_swing(e.session_mut(), id, (&before, &after), (&ctrls_before, &ctrls_after));
    Ok(json!({"note": edited, "index": new_of.get(idx), "note_map": [note_map(id, new_of.iter().copied().map(Some))]}))
}

/// The notes a command acts on, from `indices`: a list of note indices (whole numbers from 0).
/// Anything else is refused, so a typo can't pass for an edit of nothing. Out-of-range and
/// repeated indices are left for the command to ignore.
pub(super) fn indices(p: &Value, cmd: &str) -> Result<Vec<usize>> {
    let list = match p.get("indices") {
        Some(Value::Array(a)) => a,
        Some(v) => return Err(bad(cmd, format!("`indices` must be a list of note indices, not {v}"))),
        None => return Err(bad(cmd, "`indices` required")),
    };
    list.iter()
        .map(|v| {
            // One too large for this platform's `usize` (on wasm32, say) comes back as
            // `usize::MAX`, out of range, rather than wrapped onto another note.
            v.as_u64()
                .map(|n| usize::try_from(n).unwrap_or(usize::MAX))
                .ok_or_else(|| bad(cmd, format!("`indices` holds {v}, which is not a note index (a whole number from 0)")))
        })
        .collect()
}

fn note_delete(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = clip_id(p, "midi.note_delete")?;
    let idx = indices(p, "midi.note_delete")?;
    let seq = seq_mut(e, id, "midi.note_delete")?;
    let before = seq.notes.len();
    let mut i = 0;
    seq.notes.retain(|_| {
        let keep = !idx.contains(&i);
        i += 1;
        keep
    });
    // The notes kept stay in order: each one moves down by the deleted notes before it.
    let mut kept = 0;
    let new_of = (0..before).map(|i| {
        (!idx.contains(&i)).then(|| {
            kept += 1;
            kept - 1
        })
    });
    let map = note_map(id, new_of);
    Ok(json!({"deleted": before - seq.notes.len(), "note_map": [map]}))
}

fn notes_move(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = clip_id(p, "midi.notes_move")?;
    let idx = indices(p, "midi.notes_move")?;
    let dt = i64_or(p, "ticks", 0);
    let ds = i64_or(p, "semitones", 0);
    let steps = match p.get("scale_steps") {
        None | Some(Value::Null) => None,
        Some(_) if p.get("semitones").is_some_and(|v| !v.is_null()) => {
            return Err(bad("midi.notes_move", "give `semitones` or `scale_steps`, not both"));
        }
        Some(v) => {
            let n = v.as_i64().ok_or_else(|| bad("midi.notes_move", "`scale_steps` must be a whole number"))?;
            Some((scale_for(e, id, "midi.notes_move")?, n))
        }
    };
    let run = e.note_steps.take();
    // With `copy`, the notes stay where they are and moved copies of them are added.
    let copy = p.get("copy").and_then(Value::as_bool).unwrap_or(false);
    let s = e.session();
    // A refused move changes nothing, so it must not end the run of steps either.
    let Some((_, clip)) = s.find_clip(id) else {
        e.note_steps = run;
        return Err(bad("midi.notes_move", "no such clip"));
    };
    let ClipContent::Midi { sequence } = &clip.content else {
        e.note_steps = run;
        return Err(bad("midi.notes_move", "not a MIDI clip"));
    };
    let notes = &sequence.notes;
    let len_ticks = s.tempo.samples_to_ticks(clip.end(), s.sample_rate) - s.tempo.samples_to_ticks(clip.start, s.sample_rate);
    // Clamp the shared delta so the earliest selected note stops at tick 0 and the selection keeps its spacing.
    let earliest = notes.iter().enumerate().filter(|(i, _)| idx.contains(i)).map(|(_, n)| n.start).min();
    let dt = match earliest {
        Some(m) => dt.max(0i64.saturating_sub(m).min(0)),
        None => dt,
    };
    let shift = |n: &Note| {
        let pitch = match steps {
            Some((k, steps)) => k.step_midi(n.pitch, steps),
            None => i64::from(n.pitch).saturating_add(ds).clamp(0, 127) as u8,
        };
        Note { start: n.start.saturating_add(dt).max(0), pitch, ..*n }
    };
    // A copy that lands on its own note (a move held back at tick 0 or at the pitch range's edge)
    // would only stack a duplicate on it, and one that starts past the clip's end would neither be
    // drawn nor played: leave those copies out.
    let moved: Vec<Note> = notes
        .iter()
        .enumerate()
        .filter(|(i, _)| idx.contains(i))
        .map(|(_, n)| (n, shift(n)))
        .filter(|(n, m)| !copy || (m != *n && m.start < len_ticks))
        .map(|(_, m)| m)
        .collect();
    let before = notes.len();
    // Notes already as far as they go, or no copy to add: nothing to undo, so no step for it, and the run of steps goes on.
    let picked: Vec<usize> = (0..before).filter(|i| idx.contains(i)).collect();
    let nothing = if copy { moved.is_empty() } else { picked.iter().all(|&i| shift(&notes[i]) == notes[i]) };
    if nothing {
        e.note_steps = run;
        let map = note_map(id, (0..before).map(Some));
        let (moved, indices) = if copy { (0, Vec::new()) } else { (idx.len(), picked) };
        return Ok(json!({"moved": moved, "indices": indices, "note_map": [map]}));
    }
    let seq = match seq_mut(e, id, "midi.notes_move") {
        Ok(seq) => seq,
        Err(err) => {
            e.note_steps = run;
            return Err(err);
        }
    };
    let with_pressure = has_pressure(&seq.ctrls);
    // Copies come without aftertouch: it stays with the notes it was played on.
    let run = run.filter(|_| !copy);
    let mut run = run.filter(|run| run.continues(id, seq, &idx)).or_else(|| (with_pressure && !copy).then(|| NoteSteps::begin(id, seq)));
    let was = seq.notes.clone();
    // The aftertouch as it is now, in the order the move leaves it in: a run works it out from its first step.
    let ctrls_was = match &run {
        Some(run) => run.pressure(&seq.notes),
        None => seq.ctrls.clone(),
    };
    if copy {
        seq.notes.extend_from_slice(&moved);
    } else {
        for (i, n) in seq.notes.iter_mut().enumerate() {
            if idx.contains(&i) {
                *n = shift(n);
            }
        }
    }
    if let Some(run) = &run {
        seq.ctrls = run.pressure(&seq.notes);
    }
    let (now, ctrls_now) = (seq.notes.clone(), seq.ctrls.clone());
    let new_of = sort_tracked(seq);
    // Where the moved notes, or their copies, ended up after sorting, so the editor can keep them
    // selected. The copies were appended, so theirs are the places past the notes there before.
    let mut indices: Vec<usize> = if copy {
        new_of.get(before..).unwrap_or_default().to_vec()
    } else {
        (0..before).filter(|i| idx.contains(i)).filter_map(|i| new_of.get(i).copied()).collect()
    };
    indices.sort_unstable();
    if let Some(run) = &mut run {
        for place in &mut run.places {
            *place = new_of.get(*place).copied().unwrap_or(*place);
        }
        run.moving.clone_from(&indices);
        run.left = seq.clone();
    }
    e.note_steps = run;
    crate::clip_effects::follow_swing(e.session_mut(), id, (&was, &now), (&ctrls_was, &ctrls_now));
    let map = note_map(id, new_of.iter().take(before).copied().map(Some));
    Ok(json!({"moved": if copy { moved.len() } else { idx.len() }, "indices": indices, "note_map": [map]}))
}

/// Notes moved step by step with `midi.notes_move`, as the arrow keys do. Aftertouch is worked out from where the
/// first step began, so steps bring it where one move over the same distance would, also past another sounding note.
pub(crate) struct NoteSteps {
    clip: ClipId,
    /// The clip's contents before the first step.
    start: Sequence,
    /// Where each note of `start` is now.
    places: Vec<usize>,
    /// The notes being moved, and what the last step left: anything else begins a new run.
    moving: Vec<usize>,
    left: Sequence,
}

impl NoteSteps {
    fn begin(clip: ClipId, seq: &Sequence) -> Self {
        NoteSteps { clip, start: seq.clone(), places: (0..seq.notes.len()).collect(), moving: Vec::new(), left: Sequence::default() }
    }

    /// The aftertouch of the clip when the notes of `start` are where `notes`, the clip's now, has them.
    fn pressure(&self, notes: &[Note]) -> Vec<soundcraft_midi::CtrlEvent> {
        let now: Vec<Note> = self.places.iter().filter_map(|&i| notes.get(i).copied()).collect();
        let mut ctrls = self.start.ctrls.clone();
        pressure_follows(&mut ctrls, &self.start.notes, &now, false);
        ctrls
    }

    fn continues(&self, clip: ClipId, seq: &Sequence, moving: &[usize]) -> bool {
        self.clip == clip && self.moving.len() == moving.len() && self.moving.iter().all(|i| moving.contains(i)) && self.left == *seq
    }
}

fn has_pressure(ctrls: &[soundcraft_midi::CtrlEvent]) -> bool {
    ctrls.iter().any(|c| matches!(c.kind, soundcraft_midi::CtrlKind::PolyPressure(_)))
}

/// Finds the notes of a key that sound at a tick.
struct NotesByKey {
    keys: std::collections::HashMap<(u8, u8), Vec<KeyNote>>,
    /// The channels the notes are on.
    channels: Vec<u8>,
}

struct KeyNote {
    note: Note,
    /// Its index in the list this was made from.
    index: usize,
    /// The last end of the notes of the key up to this one.
    last_end: i64,
}

impl NotesByKey {
    fn new(notes: &[Note]) -> Self {
        let mut keys: std::collections::HashMap<_, Vec<KeyNote>> = std::collections::HashMap::new();
        for (index, note) in notes.iter().enumerate() {
            keys.entry((note.channel, note.pitch)).or_default().push(KeyNote { note: *note, index, last_end: 0 });
        }
        for notes in keys.values_mut() {
            notes.sort_by_key(|n| n.note.start);
            let mut last = i64::MIN;
            for n in notes {
                last = last.max(n.note.end());
                n.last_end = last;
            }
        }
        let channels: std::collections::BTreeSet<u8> = keys.keys().map(|(channel, _)| *channel).collect();
        NotesByKey { keys, channels: channels.into_iter().collect() }
    }

    /// The notes that sound at `tick`, the last one first; one that ends there still does.
    fn sounding(&self, channel: u8, key: u8, tick: i64) -> impl Iterator<Item = &KeyNote> {
        let notes = self.keys.get(&(channel, key)).map_or(&[][..], Vec::as_slice);
        let began = notes.partition_point(|n| n.note.start <= tick);
        notes.iter().take(began).rev().take_while(move |n| n.last_end >= tick).filter(move |n| n.note.end() >= tick)
    }

    /// The note an aftertouch event on `key` was played on: the last one that began by then and had not ended, or for a
    /// value of 0 where one note ends and the next begins, the one that ends. With it, whether the event is the release
    /// at that note's end.
    fn played_on(&self, c: &soundcraft_midi::CtrlEvent, key: u8) -> Option<(&KeyNote, bool)> {
        let ending = || self.sounding(c.channel, key, c.tick).find(|n| n.note.end() == c.tick && n.note.start < c.tick);
        let release = if c.value == 0 { ending() } else { None };
        release.map(|n| (n, true)).or_else(|| self.sounding(c.channel, key, c.tick).next().map(|n| (n, false)))
    }

    /// The note each of `ctrls` was played on, as [`Self::played_on`] says. Aftertouch after a note's end, with no other
    /// note there, belongs to the note of the event before it on its key: a keyboard may send the closing 0 a little late.
    fn owners(&self, ctrls: &[soundcraft_midi::CtrlEvent]) -> Vec<Option<(&KeyNote, bool)>> {
        let mut last: std::collections::HashMap<(u8, u8), &KeyNote> = std::collections::HashMap::new();
        let mut owners: Vec<_> = ctrls.iter().map(|_| None).collect();
        let mut order: Vec<_> = ctrls.iter().zip(owners.iter_mut()).collect();
        order.sort_by_key(|(c, _)| c.tick);
        for (c, owner) in order {
            let soundcraft_midi::CtrlKind::PolyPressure(key) = c.kind else { continue };
            let before = last.remove(&(c.channel, key));
            *owner = self.played_on(c, key).or_else(|| before.map(|n| (n, c.value == 0)));
            if let Some((n, _)) = *owner {
                last.insert((c.channel, key), n);
            }
        }
        owners
    }

    /// The notes that sound at `tick` on a key, of any channel: playback sends the notes of every channel on one, so
    /// aftertouch of two channels meets there.
    fn sounding_key(&self, key: u8, tick: i64) -> impl Iterator<Item = &KeyNote> {
        self.channels.iter().flat_map(move |channel| self.sounding(*channel, key, tick))
    }
}

/// Where an aftertouch event goes: its channel, key and tick.
type Spot = (u8, u8, i64);

/// Where an aftertouch event goes, with the note it was played on (`None` when there is none).
struct Place {
    owner: Option<usize>,
    spot: Spot,
}

/// Puts the aftertouch events where `places` say: `None` for one this move has nothing to do with, and its own spot for
/// one the move holds back. Aftertouch is per key, so an event that goes to another key stays where it is instead when
/// an event held back on that key was played over the same note there: the two could not be told apart. That keeps one
/// more event behind, so it goes on until none is added. The events of one note go to another key with their release or
/// not at all: a key would be left pressed.
/// `are` holds the notes as they are now.
fn settle_pressure(ctrls: &mut [soundcraft_midi::CtrlEvent], mut places: Vec<Option<Place>>, are: &NotesByKey) {
    use soundcraft_midi::CtrlKind;
    let key_of = |c: &soundcraft_midi::CtrlEvent| match c.kind {
        CtrlKind::PolyPressure(key) => Some(key),
        _ => None,
    };
    let mut stay: std::collections::HashMap<u8, Vec<i64>> = std::collections::HashMap::new();
    // The notes whose release is among the events, and those of them that leave an event behind.
    let mut released = std::collections::HashSet::new();
    let mut split = std::collections::HashSet::new();
    for (c, place) in ctrls.iter().zip(&places) {
        let (Some(key), Some(place)) = (key_of(c), place) else { continue };
        if c.value == 0 {
            released.extend(place.owner);
        }
        if place.spot == (c.channel, key, c.tick) {
            stay.entry(key).or_default().push(c.tick);
            split.extend(place.owner);
        }
    }
    let covers = |n: &Note, tick: i64| n.start <= tick && tick < n.end();
    loop {
        let mut added = false;
        for (c, place) in ctrls.iter().zip(places.iter_mut()) {
            let (Some(key), Some(Place { owner, spot: (channel, to, tick) })) = (key_of(c), &*place) else { continue };
            let (owner, channel, to, tick) = (*owner, *channel, *to, *tick);
            let without_release = (channel, to) != (c.channel, key) && owner.is_some_and(|n| released.contains(&n) && split.contains(&n));
            let met = to != key
                && stay
                    .get(&to)
                    .is_some_and(|left| are.sounding_key(to, tick).any(|n| covers(&n.note, tick) && left.iter().any(|t| covers(&n.note, *t))));
            if met || without_release {
                *place = None;
                split.extend(owner);
                stay.entry(key).or_default().push(c.tick);
                added = true;
            }
        }
        if !added {
            break;
        }
    }
    for (c, place) in ctrls.iter_mut().zip(places) {
        if let (CtrlKind::PolyPressure(key), Some(Place { spot: (channel, to, tick), .. })) = (&mut c.kind, place) {
            *key = to;
            c.channel = channel;
            c.tick = tick;
        }
    }
}

/// Keeps the events of each note that moves in time on its key in order: where one stays, no pressure goes past a
/// release that stays, and no release past an event that stays. A release where several notes end is each one's, so
/// what it holds back for one can hold back another's: it goes on until none is added.
fn keep_pressure_order(ctrls: &[soundcraft_midi::CtrlEvent], places: &mut [Option<Place>], were: &NotesByKey, before: &[Note], after: &[Note]) {
    let mut of_notes: std::collections::BTreeMap<usize, Vec<usize>> = std::collections::BTreeMap::new();
    for (i, (c, place)) in ctrls.iter().zip(places.iter()).enumerate() {
        let owner = place.as_ref().and_then(|p| p.owner);
        if let Some(owner) = owner {
            of_notes.entry(owner).or_default().push(i);
        }
        if let (0, soundcraft_midi::CtrlKind::PolyPressure(key)) = (c.value, c.kind) {
            let ends = were.sounding(c.channel, key, c.tick).filter(|n| Some(n.index) != owner && n.note.end() == c.tick && n.note.start < c.tick);
            ends.for_each(|n| of_notes.entry(n.index).or_default().push(i));
        }
    }
    while of_notes.iter().fold(false, |held, (owner, events)| {
        before.get(*owner).zip(after.get(*owner)).is_some_and(|(old, new)| hold_back(ctrls, places, events, old, new)) || held
    }) {}
}

/// One round of [`keep_pressure_order`] over the `events` of a note that was `old` and is `new`. Returns whether it held one back.
fn hold_back(ctrls: &[soundcraft_midi::CtrlEvent], places: &mut [Option<Place>], events: &[usize], old: &Note, new: &Note) -> bool {
    if (old.channel, old.pitch) != (new.channel, new.pitch) {
        return false;
    }
    let mut events = events.to_vec();
    let later = new.start > old.start;
    // The side they move to first.
    if later {
        events.reverse();
    }
    events.sort_by_key(|&i| ctrls.get(i).map(|c| if later { c.tick.saturating_neg() } else { c.tick }));
    // Where the nearest event and the nearest release that stay are.
    let (mut any, mut release, mut held) = (None, None, false);
    for i in events {
        let (Some(c), Some(place)) = (ctrls.get(i), places.get_mut(i)) else { continue };
        // (one without a place is the release of a note that doesn't move)
        let mut stays = c.tick;
        let tick = place.as_mut().map_or(&mut stays, |p| &mut p.spot.2);
        let stop: Option<i64> = if c.value == 0 { any } else { release };
        if stop.is_some_and(|stop| if later { *tick > stop } else { *tick < stop }) {
            held |= *tick != c.tick;
            *tick = c.tick;
        }
        if *tick == c.tick {
            any = Some(c.tick);
            if c.value == 0 {
                release = any;
            }
        }
    }
    held
}

/// Moves polyphonic aftertouch with the notes it was played on: `before` holds the notes as they were and `after` as
/// they are, in the same order. An event belongs to the last note of its key and channel that began by then and had not
/// ended; a value of 0 where one note ends and the next begins lets go of the one that ends. After a note's end, with
/// no other there, it belongs to the note of the event before it. It keeps its time when only one end of that note
/// moved: `trims_start` says the edit only moves note starts, with the ends staying, which the notes alone cannot show
/// where an end is at the largest tick. It stays where it is when another note sounds with it, on its key or on the one
/// it would go to, whatever that note's channel: aftertouch is per key, so it could no longer be told from that note's.
/// It also stays where another event left behind on that key was played over the same note ([`settle_pressure`]), and
/// where it would go past the release that ends it, or a release past the pressure it ends ([`keep_pressure_order`]).
pub(super) fn pressure_follows(ctrls: &mut [soundcraft_midi::CtrlEvent], before: &[Note], after: &[Note], trims_start: bool) {
    pressure_follows_by(ctrls, before, after, trims_start, before);
}

/// [`pressure_follows`] for Step Swing: `keeps_end[i]` marks notes whose end stays fixed (so their untracked pressure keeps
/// its time), and `fresh[i]` those it moves for the first time (the two slices are one argument). Only the pressure of a
/// note moved for the first time is given to it by where it sounds; that of one it moved before is known by
/// `tracked_owners[k]` and `target_ticks[k]`, which supply the recorded owner note index and destination tick for events
/// already tracked by Step Swing, and any other event of it stays: the note may sound over it only since it moved.
/// Returns, per control event, its owner note index and whether it moved with it.
pub(super) fn pressure_follows_swing(
    ctrls: &mut [soundcraft_midi::CtrlEvent],
    before: &[Note],
    after: &[Note],
    (keeps_end, fresh): (&[bool], &[bool]),
    tracked_owners: &[Option<usize>],
    target_ticks: &[Option<i64>],
) -> Vec<Option<(usize, bool)>> {
    use soundcraft_midi::CtrlKind;
    if !has_pressure(ctrls) {
        return vec![None; ctrls.len()];
    }
    let change = |i: usize| before.get(i).zip(after.get(i));
    let moved = |i: usize| change(i).is_some_and(|(old, new)| (old.start, old.channel, old.pitch) != (new.start, new.channel, new.pitch));
    let has_any_move = (0..before.len()).any(moved);
    let (were, are) = (NotesByKey::new(before), NotesByKey::new(after));
    let inferred = were.owners(ctrls);
    let old_ticks: Vec<i64> = ctrls.iter().map(|c| c.tick).collect();
    let mut owners_out: Vec<Option<usize>> = vec![None; ctrls.len()];
    let mut places: Vec<Option<Place>> = Vec::with_capacity(ctrls.len());
    for (k, c) in ctrls.iter().enumerate() {
        let CtrlKind::PolyPressure(key) = c.kind else {
            places.push(None);
            continue;
        };
        if let Some(Some(owner_idx)) = tracked_owners.get(k) {
            let owner_idx = *owner_idx;
            if let Some(slot) = owners_out.get_mut(k) {
                *slot = Some(owner_idx);
            }
            let Some((old, new)) = change(owner_idx) else {
                places.push(None);
                continue;
            };
            let target = target_ticks.get(k).and_then(|t| *t).unwrap_or(c.tick);
            let (home, spot) = ((c.channel, key, c.tick), (new.channel, new.pitch, target));
            if spot == home || !has_any_move {
                places.push(None);
                continue;
            }
            let along = |i: usize| {
                change(i).is_some_and(|(o, n)| {
                    o.pitch == old.pitch
                        && (o.channel == old.channel || new.pitch != old.pitch)
                        && n.start.saturating_sub(o.start) == new.start.saturating_sub(old.start)
                })
            };
            let release = c.value == 0;
            let sounds = |n: &Note, tick: i64| tick < n.end() && !(release && n.start == tick);
            let other = |n: &KeyNote| n.index != owner_idx && !along(n.index) && sounds(&n.note, target);
            let taken =
                if new.pitch == key { are.sounding(new.channel, key, target).any(other) } else { are.sounding_key(new.pitch, target).any(other) };
            places.push(Some(Place { owner: Some(owner_idx), spot: if taken { home } else { spot } }));
            continue;
        }
        let Some((owner, release)) = inferred.get(k).copied().flatten() else {
            places.push(None);
            continue;
        };
        if !fresh.get(owner.index).copied().unwrap_or(false) {
            places.push(None);
            continue;
        }
        if let Some(slot) = owners_out.get_mut(k) {
            *slot = Some(owner.index);
        }
        if !has_any_move || !moved(owner.index) || keeps_end.get(owner.index).copied().unwrap_or(false) {
            places.push(None);
            continue;
        }
        let Some((old, new)) = change(owner.index) else {
            places.push(None);
            continue;
        };
        let by = new.start.saturating_sub(old.start);
        let at = c.tick;
        let tick = at.saturating_add(by);
        let sounds = |n: &Note, tick: i64| tick < n.end() && !(release && n.start == tick);
        let along = |i: usize| {
            change(i).is_some_and(|(o, n)| {
                o.pitch == old.pitch
                    && (o.channel == old.channel || new.pitch != old.pitch)
                    && n.start.saturating_sub(o.start) == new.start.saturating_sub(old.start)
            })
        };
        let both = |n: &Note| sounds(n, at) || (release && n.end() == at && n.start < at);
        let together = |i: usize| along(i) && change(i).is_some_and(|(_, n)| (n.channel, n.pitch) == (new.channel, new.pitch));
        let shared = were.sounding(c.channel, key, at).any(|n| n.index != owner.index && !together(n.index) && both(&n.note));
        let taken = || {
            let other = |n: &KeyNote| n.index != owner.index && !along(n.index) && sounds(&n.note, tick);
            if new.pitch == key { are.sounding(new.channel, key, tick).any(other) } else { are.sounding_key(new.pitch, tick).any(other) }
        };
        let (home, spot) = ((c.channel, key, at), (new.channel, new.pitch, tick));
        places.push((spot != home).then(|| Place { owner: Some(owner.index), spot: if shared || taken() { home } else { spot } }));
    }
    if has_any_move {
        keep_pressure_order(ctrls, &mut places, &were, before, after);
        settle_pressure(ctrls, places, &are);
    }
    ctrls.iter().zip(old_ticks).zip(owners_out).map(|((c, was), owner)| owner.map(|idx| (idx, c.tick != was))).collect()
}

/// [`pressure_follows`], with `reach` as the notes `before` are taken to span when it is told which one an event belongs to.
fn pressure_follows_by(ctrls: &mut [soundcraft_midi::CtrlEvent], before: &[Note], after: &[Note], trims_start: bool, reach: &[Note]) {
    use soundcraft_midi::CtrlKind;
    let change = |i: usize| before.get(i).zip(after.get(i));
    let moved = |i: usize| change(i).is_some_and(|(old, new)| (old.start, old.channel, old.pitch) != (new.start, new.channel, new.pitch));
    if !has_pressure(ctrls) || !(0..before.len()).any(moved) {
        return;
    }
    let (were, are) = (NotesByKey::new(reach), NotesByKey::new(after));
    let place = |c: &soundcraft_midi::CtrlEvent, key: u8, owner: Option<(&KeyNote, bool)>| -> Option<Place> {
        let at = c.tick;
        let (owner, release) = owner.filter(|(n, _)| moved(n.index))?;
        let (old, new) = change(owner.index)?;
        let by = new.start.saturating_sub(old.start);
        // Not by `Note::end`, which stops at the largest tick.
        let by = if trims_start || old.length.saturating_sub(new.length) == by { 0 } else { by };
        let tick = at.saturating_add(by);
        // A release at a tick comes before the notes that begin there.
        let sounds = |n: &Note, tick: i64| tick < n.end() && !(release && n.start == tick);
        // Notes that were on its key and moved the same way shared the event before, too.
        let along = |i: usize| {
            change(i).is_some_and(|(o, n)| {
                o.pitch == old.pitch
                    && (o.channel == old.channel || new.pitch != old.pitch)
                    && n.start.saturating_sub(o.start) == new.start.saturating_sub(old.start)
            })
        };
        // Where notes that move differently sound together, it can't be told whose the event is. A release where both end is both's.
        let both = |n: &Note| sounds(n, at) || (release && n.end() == at && n.start < at);
        // One that keeps the key while this one leaves it doesn't move along, though neither moves in time.
        let together = |i: usize| along(i) && change(i).is_some_and(|(_, n)| (n.channel, n.pitch) == (new.channel, new.pitch));
        let shared = were.sounding(c.channel, key, at).any(|n| n.index != owner.index && !together(n.index) && both(&n.note));
        let taken = || {
            // On a new key the notes of every channel count; on the same key, those of its new channel.
            let other = |n: &KeyNote| n.index != owner.index && !along(n.index) && sounds(&n.note, tick);
            if new.pitch == key { are.sounding(new.channel, key, tick).any(other) } else { are.sounding_key(new.pitch, tick).any(other) }
        };
        let (home, spot) = ((c.channel, key, at), (new.channel, new.pitch, tick));
        (spot != home).then(|| Place { owner: Some(owner.index), spot: if shared || taken() { home } else { spot } })
    };
    let mut places: Vec<_> = ctrls
        .iter()
        .zip(were.owners(ctrls))
        .map(|(c, owner)| match c.kind {
            CtrlKind::PolyPressure(key) => place(c, key, owner),
            _ => None,
        })
        .collect();
    keep_pressure_order(ctrls, &mut places, &were, before, after);
    settle_pressure(ctrls, places, &are);
}

/// Moves polyphonic aftertouch with the notes of a whole clip transposed by `semitones`: `before` holds the notes as
/// they were and `after` as they are, in the same order. Every event goes with its key, except where the notes
/// clamped at the top or bottom key have put a note from another key: it stays where it is then, as in
/// [`pressure_follows`].
pub(super) fn pressure_transposes(ctrls: &mut [soundcraft_midi::CtrlEvent], before: &[Note], after: &[Note], semitones: i64) {
    use soundcraft_midi::CtrlKind;
    if !has_pressure(ctrls) {
        return;
    }
    let (were, are) = (NotesByKey::new(before), NotesByKey::new(after));
    let places = ctrls
        .iter()
        .zip(were.owners(ctrls))
        .map(|(c, owner)| {
            let CtrlKind::PolyPressure(key) = c.kind else { return None };
            let to = (i64::from(key) + semitones).clamp(0, 127) as u8;
            // A release at a tick comes before the notes that begin there.
            let foreign = |n: &KeyNote| {
                n.note.start <= c.tick
                    && c.tick < n.note.end()
                    && !(c.value == 0 && n.note.start == c.tick)
                    && before.get(n.index).is_some_and(|o| o.pitch != key)
            };
            let owner = owner.map(|(n, _)| n.index);
            (to != key).then(|| Place { owner, spot: (c.channel, if are.sounding_key(to, c.tick).any(foreign) { key } else { to }, c.tick) })
        })
        .collect();
    settle_pressure(ctrls, places, &are);
}

fn seq_mut_copy(e: &Engine, id: ClipId, cmd: &str) -> Result<Sequence> {
    match e.session().find_clip(id).map(|(_, c)| &c.content) {
        Some(ClipContent::Midi { sequence }) => Ok(sequence.clone()),
        Some(_) => Err(bad(cmd, "not a MIDI clip")),
        None => Err(bad(cmd, "no such clip")),
    }
}

/// Make the clip `kept` plus `new`, sorted, and say where `new` ended up. Matching by value would
/// pick the wrong one of two equal notes. Each note comes with the index it had, or the note it was made from had:
/// notes that start together on one pitch stay in that order.
fn replace_notes(seq: &mut Sequence, kept: Vec<(usize, Note)>, new: Vec<(usize, Note)>) -> Vec<usize> {
    let mut notes: Vec<(usize, Note, bool)> =
        kept.into_iter().map(|(i, n)| (i, n, false)).chain(new.into_iter().map(|(i, n)| (i, n, true))).collect();
    notes.sort_by_key(|(i, n, _)| (n.start, n.pitch, *i));
    let indices = notes.iter().enumerate().filter(|(_, n)| n.2).map(|(at, _)| at).collect();
    seq.notes = notes.into_iter().map(|n| n.1).collect();
    sort_tracked(seq);
    indices
}

/// Most pieces one split may make, so a fine grid on a very long note cannot exhaust memory.
const MAX_SPLIT_PIECES: usize = 10_000;

/// The note numbers in `indices`. A missing list or an entry that is not one is refused, never read as "none".
pub(super) fn note_set(p: &Value, cmd: &str) -> Result<BTreeSet<usize>> {
    p.get("indices")
        .and_then(Value::as_array)
        .and_then(|a| a.iter().map(|x| x.as_u64().and_then(|x| usize::try_from(x).ok())).collect())
        .ok_or_else(|| bad(cmd, "`indices` must be a list of note numbers"))
}
fn notes_split(e: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "midi.notes_split";
    let id = clip_id(p, CMD)?;
    let idx = note_set(p, CMD)?;
    // A value that is there but not a number must not read as left out.
    let number = |key: &str| match p.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v.as_i64().map(Some).ok_or_else(|| bad(CMD, format!("`{key}` must be a whole number"))),
    };
    let at = number("at_ticks")?;
    let grid = number("grid_ticks")?;
    if at.is_some() == grid.is_some() {
        return Err(bad(CMD, "give one of `at_ticks` or `grid_ticks`"));
    }
    if grid.is_some_and(|g| g <= 0) {
        return Err(bad(CMD, "`grid_ticks` must be positive"));
    }
    // A copy to work on: a call that changes nothing must not add an undo step or drop the redo history.
    let mut seq = seq_mut_copy(e, id, CMD)?;
    let mut kept = Vec::new();
    let mut pieces = Vec::new();
    // Each note cut, with the piece that keeps its start.
    let mut shortened = Vec::new();
    // The pieces cuts made: a note no cut crosses is not one.
    let mut made = 0;
    let mut split = 0;
    for (i, n) in seq.notes.iter().enumerate() {
        if !idx.contains(&i) {
            kept.push((i, *n));
            continue;
        }
        // In `i128`: a note near the last tick can end past the largest `i64`.
        let end = i128::from(n.start) + i128::from(n.length);
        let mut from = n.start;
        let first = pieces.len();
        // The next cut strictly after `from`: the given tick, or the next grid line.
        while let Some(cut) = match grid {
            Some(g) => from.div_euclid(g).checked_add(1).and_then(|line| line.checked_mul(g)),
            None => at.filter(|t| *t > from),
        }
        .filter(|cut| i128::from(*cut) < end)
        {
            if made >= MAX_SPLIT_PIECES {
                return Err(bad(CMD, "too many pieces: use a coarser grid or fewer notes"));
            }
            made += 1;
            pieces.push((i, Note { start: from, length: cut.saturating_sub(from), ..*n }));
            from = cut;
        }
        if from != n.start {
            split += 1;
            if made >= MAX_SPLIT_PIECES {
                return Err(bad(CMD, "too many pieces: use a coarser grid or fewer notes"));
            }
            made += 1;
        }
        // What the cuts left of its length.
        pieces.push((i, Note { start: from, length: n.length.saturating_sub(from.saturating_sub(n.start)), ..*n }));
        shortened.extend(pieces.get(first).map(|&(_, piece)| (*n, piece)));
    }
    let indices = if split > 0 {
        let indices = replace_notes(&mut seq, kept, pieces);
        *seq_mut(e, id, CMD)? = seq;
        let (was, now): (Vec<_>, Vec<_>) = shortened.into_iter().unzip();
        crate::clip_effects::follow_swing(e.session_mut(), id, (&was, &now), (&[], &[]));
        indices
    } else {
        idx.into_iter().filter(|i| *i < seq.notes.len()).collect()
    };
    Ok(json!({"split": split, "indices": indices}))
}

fn notes_join(e: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "midi.notes_join";
    let id = clip_id(p, CMD)?;
    let idx = note_set(p, CMD)?;
    // A copy to work on: a call that changes nothing must not add an undo step or drop the redo history.
    let mut seq = seq_mut_copy(e, id, CMD)?;
    let mut kept = Vec::new();
    let mut chosen = Vec::new();
    for (i, n) in seq.notes.iter().enumerate() {
        if idx.contains(&i) { chosen.push((i, *n)) } else { kept.push((i, *n)) }
    }
    let before = chosen.len();
    chosen.sort_by_key(|(_, n)| (n.channel, n.pitch, n.start));
    // In `i128`: a note near the last tick can end past the largest `i64`.
    let end_of = |n: &Note| i128::from(n.start) + i128::from(n.length);
    let mut joined: Vec<(usize, Note)> = Vec::with_capacity(before);
    for (i, n) in chosen {
        let end = end_of(&n);
        match joined.last_mut() {
            // The earliest note gives the velocity, the one that ends last the release velocity.
            Some((_, last)) if last.channel == n.channel && last.pitch == n.pitch && i128::from(n.start) <= end_of(last) => {
                if end > end_of(last) {
                    last.length = i64::try_from(end - i128::from(last.start)).map_err(|_| bad(CMD, "the joined note would be too long"))?;
                    last.release_velocity = n.release_velocity;
                }
            }
            _ => joined.push((i, n)),
        }
    }
    let removed = before - joined.len();
    let indices = if removed > 0 {
        // The note each joined one begins with, and what it is now.
        let (was, now): (Vec<_>, Vec<_>) = joined.iter().filter_map(|&(i, n)| Some((*seq.notes.get(i)?, n))).unzip();
        let indices = replace_notes(&mut seq, kept, joined);
        *seq_mut(e, id, CMD)? = seq;
        crate::clip_effects::follow_swing(e.session_mut(), id, (&was, &now), (&[], &[]));
        indices
    } else {
        idx.into_iter().filter(|i| *i < seq.notes.len()).collect()
    };
    Ok(json!({"joined": removed, "indices": indices}))
}

/// Set or shift the velocity of the notes at `indices` only: exactly one of a `set` value, an
/// `add` offset, or `values`, one velocity per index. Each result is clamped to 1–127. A missing,
/// malformed, repeated or out-of-range index, a value that is not a whole number, or more than
/// one of `set`, `add` and `values` is refused and changes nothing. Returns `indices`, where each
/// edited note sits after the re-sort, in the order the request named them, and `moved`,
/// `[old, new]` for every note (edited or not) whose index changed. The notes are put in order by
/// start and pitch with a stable sort, so notes that start together on one pitch keep their order.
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
    // Velocity and the tie-breakers channel and length stay out of the key: notes that start together
    // on one pitch keep their stored order, whatever it is, so the last one (the one a synth plays,
    // and the step shows) is still the last after the edit, as in `midi.step_set`.
    let new_of = sort_notes_by(seq, |a| (a.start, a.pitch));
    let after: Vec<usize> = edited.iter().filter_map(|&i| new_of.get(i).copied()).collect();
    let moved: Vec<[usize; 2]> = new_of.iter().enumerate().filter(|(old, new)| old != *new).map(|(old, &new)| [old, new]).collect();
    Ok(json!({"changed": after.len(), "indices": after, "moved": moved, "note_map": [note_map(id, new_of.iter().copied().map(Some))]}))
}

/// Where a command put each of a clip's notes: `new_of[old index]` is the note's index after the
/// command, `null` for a note it deleted. Commands that change notes answer a list of these as
/// `note_map`, so a client holding note indices (the MIDI Editor's selection) can follow the
/// notes themselves rather than guess them back from their values.
pub(super) fn note_map(id: ClipId, new_of: impl IntoIterator<Item = Option<usize>>) -> Value {
    json!({"clip": id.0, "new_of": new_of.into_iter().collect::<Vec<_>>()})
}

/// Puts an edited clip's notes in order by start and pitch, and its controllers and SysEx by tick,
/// and returns the new index of every note by its old index. Velocity, channel and length stay out
/// of the order, unlike in [`Sequence::sort`]: of notes that start together on one pitch the last is
/// the one a synth plays and a step shows, so an edit elsewhere in the clip must not swap them.
pub(super) fn sort_tracked(seq: &mut Sequence) -> Vec<usize> {
    let new_of = sort_notes_by(seq, |a| (a.start, a.pitch));
    seq.ctrls.sort_by_key(|c| c.tick);
    seq.sysex.sort_by_key(|e| e.tick);
    new_of
}

/// [`sort_tracked`] after an operation that can bring notes together (Quantize). `was` is each note's start and pitch
/// before it: notes that started together keep their order, and of those that meet now, the ones from the place that
/// sounded louder go last.
pub(super) fn sort_moved(seq: &mut Sequence, was: &[(i64, u8)]) -> Vec<usize> {
    // The velocity heard at each old place: the last note's there.
    let heard: std::collections::HashMap<(i64, u8), u8> = was.iter().copied().zip(seq.notes.iter().map(|n| n.velocity)).collect();
    let mut order: Vec<usize> = (0..seq.notes.len()).collect();
    order.sort_by_key(|&i| was.get(i).and_then(|w| heard.get(w)));
    seq.notes = order.iter().filter_map(|&i| seq.notes.get(i).copied()).collect();
    let new_of = sort_tracked(seq);
    let mut tracked = vec![0; order.len()];
    for (at, &i) in order.iter().enumerate() {
        if let (Some(slot), Some(&to)) = (tracked.get_mut(i), new_of.get(at)) {
            *slot = to;
        }
    }
    tracked
}

/// [`sort_tracked`] for a sequence whose old indices nobody holds.
pub(crate) fn sort_edited_notes(seq: &mut Sequence) {
    sort_tracked(seq);
}

/// Puts the notes in order by `key` with a stable sort, so notes it ties keep their places, and
/// returns the new index of every note by its old index. An edit that leaves every note where it
/// starts uses a key without velocity: of two notes that start together on one pitch, the next edit
/// then finds the same one again. [`Sequence::sort`] would let them trade places.
pub(super) fn sort_notes_by<K: Ord>(seq: &mut Sequence, key: impl Fn(&Note) -> K) -> Vec<usize> {
    let mut order: Vec<usize> = (0..seq.notes.len()).collect();
    order.sort_by_key(|&i| seq.notes.get(i).map(&key));
    let sorted: Vec<Note> = order.iter().filter_map(|&i| seq.notes.get(i).copied()).collect();
    seq.notes = sorted;
    let mut new_of = vec![0; order.len()];
    for (new, &old) in order.iter().enumerate() {
        if let Some(slot) = new_of.get_mut(old) {
            *slot = new;
        }
    }
    new_of
}

fn notes_to_new_track(e: &mut Engine, p: &Value) -> Result<Value> {
    let cmd = "midi.notes_to_new_track";
    let id = clip_id(p, cmd)?;
    let picked: BTreeSet<usize> = indices(p, cmd)?.into_iter().collect();
    // Read wrongly, a copy would remove the notes from the source.
    let copy = match p.get("copy") {
        None | Some(Value::Null) => false,
        Some(v) => v.as_bool().ok_or_else(|| bad(cmd, "`copy` must be true or false"))?,
    };
    let (track, clip) = e.session().find_clip(id).map(|(t, c)| (t, c.clone())).ok_or_else(|| bad(cmd, "no such clip"))?;
    let ClipContent::Midi { sequence } = &clip.content else { return Err(bad(cmd, "not a MIDI clip")) };
    let (moved, kept): (Vec<(usize, &Note)>, Vec<(usize, &Note)>) = sequence.notes.iter().enumerate().partition(|(i, _)| picked.contains(i));
    if moved.is_empty() {
        return Err(bad(cmd, "no notes at those indices"));
    }
    let moved: Vec<Note> = moved.into_iter().map(|(_, n)| *n).collect();
    let kept: Vec<Note> = kept.into_iter().map(|(_, n)| *n).collect();
    let n = moved.len();
    let s = e.session_mut();
    if !copy
        && let Some(c) = s.find_clip_mut(id)
        && let ClipContent::Midi { sequence } = &mut c.content
    {
        sequence.notes = kept;
    }
    let nt = new_note_track(s, track, if copy { "Copy" } else { "Split" });
    let nc = place_notes(s, nt, &clip, moved);
    Ok(json!({"track": nt, "clip": nc, "notes": n, "copy": copy}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TransportRequest;
    use soundcraft_model::{ChannelFormat, TrackKind};

    #[test]
    fn the_scale_choice_is_saved_and_can_follow_the_session_key_again() {
        let mut e = Engine::default();
        assert_eq!(midi_editor_scale(e.session()), ScaleChoice::Follow);
        let r = e.execute("midi.scale", &json!({"scale": "dorian", "root": "D"})).unwrap();
        assert_eq!((&r["scale"], &r["root"]), (&json!("dorian"), &json!("D")));
        let dorian = ScaleChoice::Fixed(KeyScale::new(2, Scale::Dorian));
        let back = Session::from_json(&e.session().to_json().unwrap()).unwrap();
        assert_eq!(midi_editor_scale(&back), dorian, "the choice is saved with the session");
        // A new scale keeps the chosen root; a flat name picks the same root as its sharp.
        e.execute("midi.scale", &json!({"scale": "blues"})).unwrap();
        assert_eq!(midi_editor_scale(e.session()), ScaleChoice::Fixed(KeyScale::new(2, Scale::Blues)));
        e.execute("midi.scale", &json!({"scale": "major", "root": "Eb"})).unwrap();
        assert_eq!(midi_editor_scale(e.session()), ScaleChoice::Fixed(KeyScale::new(3, Scale::Major)));
        e.execute("midi.scale", &json!({"scale": "none"})).unwrap();
        assert_eq!(midi_editor_scale(e.session()), ScaleChoice::Off);
        e.execute("midi.scale", &json!({"scale": "follow"})).unwrap();
        assert_eq!(midi_editor_scale(e.session()), ScaleChoice::Follow);
    }

    #[test]
    fn a_scale_read_without_parameters_can_be_put_back() {
        let mut e = Engine::default();
        for choice in [json!({"scale": "follow"}), json!({"scale": "none"}), json!({"scale": "harmonic_minor", "root": "F#"})] {
            e.execute("midi.scale", &choice).unwrap();
            let (before, chosen) = (e.session().edit.flags.clone(), midi_editor_scale(e.session()));
            let read = e.execute("midi.scale", &json!({})).unwrap();
            assert_eq!((&read["scale"], read.get("root")), (&choice["scale"], choice.get("root")));
            assert_eq!(e.session().edit.flags, before, "reading changes nothing");
            e.execute("midi.scale", &json!({"scale": "major", "root": "C"})).unwrap();
            e.execute("midi.scale", &read).unwrap();
            assert_eq!(midi_editor_scale(e.session()), chosen, "{read}");
        }
    }

    #[test]
    fn undo_and_redo_keep_the_scale_choice() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
        e.execute("midi.new_clip", &json!({"track": t.0})).unwrap();
        e.execute("midi.scale", &json!({"scale": "dorian", "root": "D"})).unwrap();
        let dorian = ScaleChoice::Fixed(KeyScale::new(2, Scale::Dorian));
        assert!(e.undo());
        assert_eq!(midi_editor_scale(e.session()), dorian, "undoing an edit keeps the scale");
        e.execute("midi.scale", &json!({"scale": "follow"})).unwrap();
        assert!(e.redo());
        assert_eq!(midi_editor_scale(e.session()), ScaleChoice::Follow, "redoing an edit keeps following");
    }

    /// An engine with one MIDI clip holding C–E–G (60, 64, 67), in C major.
    fn c_major_chord() -> (Engine, u64) {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
        let clip = e.execute("midi.new_clip", &json!({"track": t.0})).unwrap()["clip"].as_u64().unwrap();
        for pitch in [60, 64, 67] {
            e.execute("midi.note_add", &json!({"clip": clip, "pitch": pitch, "start_ticks": 0})).unwrap();
        }
        e.execute("midi.scale", &json!({"scale": "major", "root": "C"})).unwrap();
        (e, clip)
    }

    fn pitches(e: &mut Engine, clip: u64) -> Vec<u64> {
        let r = e.execute("midi.notes", &json!({"clip": clip})).unwrap();
        r["notes"].as_array().unwrap().iter().map(|n| n["pitch"].as_u64().unwrap()).collect()
    }

    #[test]
    fn notes_move_by_scale_steps_and_keep_the_chord_in_key() {
        let (mut e, clip) = c_major_chord();
        e.execute("midi.notes_move", &json!({"clip": clip, "indices": [0, 1, 2], "scale_steps": 1})).unwrap();
        assert_eq!(pitches(&mut e, clip), [62, 65, 69], "C–E–G up one step is D–F–A");
        // Far past the top, each note stops at the highest C-major pitch in MIDI range (127, G).
        e.execute("midi.notes_move", &json!({"clip": clip, "indices": [0, 1, 2], "scale_steps": i64::MAX})).unwrap();
        assert_eq!(pitches(&mut e, clip), [127, 127, 127]);
    }

    #[test]
    fn copies_moved_by_scale_steps_leave_the_chord_in_place() {
        let (mut e, clip) = c_major_chord();
        e.execute("midi.notes_move", &json!({"clip": clip, "indices": [0, 1, 2], "ticks": 960, "scale_steps": 1, "copy": true})).unwrap();
        assert_eq!(pitches(&mut e, clip), [60, 64, 67, 62, 65, 69], "C–E–G stays and its copy is D–F–A");
    }

    #[test]
    fn a_move_of_zero_scale_steps_keeps_an_off_scale_pitch() {
        let (mut e, clip) = c_major_chord();
        e.execute("midi.note_add", &json!({"clip": clip, "pitch": 61, "start_ticks": 960})).unwrap();
        // A drag that only moves notes in time sends zero steps.
        e.execute("midi.notes_move", &json!({"clip": clip, "indices": [3], "ticks": 480, "scale_steps": 0})).unwrap();
        assert_eq!(pitches(&mut e, clip), [60, 64, 67, 61], "C♯ stays C♯");
    }

    #[test]
    fn scale_steps_without_a_scale_or_with_semitones_change_nothing() {
        let (mut e, clip) = c_major_chord();
        let both = json!({"clip": clip, "indices": [0], "semitones": 1, "scale_steps": 1});
        assert!(e.execute("midi.notes_move", &both).is_err());
        assert!(e.execute("midi.note_add", &json!({"clip": clip, "pitch": 61, "to_scale": "yes"})).is_err());
        e.execute("midi.scale", &json!({"scale": "none"})).unwrap();
        assert!(e.execute("midi.notes_move", &json!({"clip": clip, "indices": [0], "scale_steps": 1})).is_err());
        assert!(e.execute("midi.note_add", &json!({"clip": clip, "pitch": 61, "to_scale": true})).is_err());
        assert_eq!(pitches(&mut e, clip), [60, 64, 67]);
    }

    #[test]
    fn a_note_added_to_the_scale_takes_the_nearest_scale_pitch() {
        let (mut e, clip) = c_major_chord();
        e.execute("midi.note_add", &json!({"clip": clip, "pitch": 70, "start_ticks": 960, "to_scale": true})).unwrap();
        assert_eq!(pitches(&mut e, clip), [60, 64, 67, 69], "B♭ is between A and B: the lower one");
        // Following the session key works the same way.
        e.execute("event.add_key_change", &json!({"key": "D major", "at": 0})).unwrap();
        e.execute("midi.scale", &json!({"scale": "follow"})).unwrap();
        e.execute("midi.note_add", &json!({"clip": clip, "pitch": 65, "start_ticks": 1920, "to_scale": true})).unwrap();
        assert_eq!(pitches(&mut e, clip), [60, 64, 67, 69, 64], "F is between E and F♯ in D major: the lower one");
    }

    #[test]
    fn snap_to_scale_is_saved_and_kept_by_undo() {
        let (mut e, _) = c_major_chord();
        assert!(!midi_editor_scale_snap(e.session()));
        e.execute("midi.scale_snap", &json!({})).unwrap();
        assert!(midi_editor_scale_snap(e.session()));
        let back = Session::from_json(&e.session().to_json().unwrap()).unwrap();
        assert!(midi_editor_scale_snap(&back), "saved with the session");
        // The notes were added before the toggle, so the session Undo goes back to has it off.
        assert!(e.undo());
        assert!(midi_editor_scale_snap(e.session()), "undoing an edit keeps Snap to Scale on");
        e.execute("midi.scale_snap", &json!({"on": false})).unwrap();
        assert!(e.redo());
        assert!(!midi_editor_scale_snap(e.session()), "redoing an edit keeps it off");
        let scale = e.execute("midi.scale", &json!({})).unwrap();
        let r = e.execute("midi.scale_snap", &json!({"on": true})).unwrap();
        assert_eq!((&r["scale"], &r["root"]), (&scale["scale"], &scale["root"]), "the reply names the scale as midi.scale does");
        e.execute("midi.scale", &json!({"scale": "none"})).unwrap();
        let r = e.execute("midi.scale_snap", &json!({"on": true})).unwrap();
        assert!(r["note"].is_string(), "turning it on with no scale says it has no effect");
        assert!(e.execute("midi.scale_snap", &json!({"on": "yes"})).is_err());
    }

    #[test]
    fn snap_to_scale_warns_when_following_a_session_with_no_key() {
        let (mut e, _) = c_major_chord();
        e.execute("midi.scale", &json!({"scale": "follow"})).unwrap();
        let r = e.execute("midi.scale_snap", &json!({"on": true})).unwrap();
        assert!(r["note"].is_string(), "following with no session key snaps nothing");
        let r = e.execute("midi.scale_snap", &json!({"on": false})).unwrap();
        assert!(r.get("note").is_none(), "turning it off needs no warning");
        e.execute("event.add_key_change", &json!({"key": "D major", "at": 0})).unwrap();
        let r = e.execute("midi.scale_snap", &json!({"on": true})).unwrap();
        assert!(r.get("note").is_none(), "a session key gives a scale to follow");
        e.execute("midi.scale", &json!({"scale": "major", "root": "C"})).unwrap();
        e.session_mut().key_signatures.clear();
        let r = e.execute("midi.scale_snap", &json!({"on": true})).unwrap();
        assert!(r.get("note").is_none(), "a chosen scale needs no key");
    }

    #[test]
    fn a_bad_scale_or_root_changes_nothing() {
        let mut e = Engine::default();
        e.execute("midi.scale", &json!({"scale": "lydian", "root": 5})).unwrap();
        let before = e.session().edit.flags.clone();
        for p in [
            json!({"root": "D"}),
            json!({"scale": 2}),
            json!({"scale": "klezmer"}),
            json!({"scale": "major", "root": "H"}),
            json!({"scale": "major", "root": 12}),
            json!({"scale": "none", "root": "C"}),
        ] {
            assert!(e.execute("midi.scale", &p).is_err(), "{p}");
            assert_eq!(e.session().edit.flags, before, "{p}");
        }
    }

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
    fn editor_view_switches_to_the_step_sequencer_and_refuses_unknown_views() {
        let mut e = Engine::default();
        assert_eq!(e.execute("midi.editor_view", &json!({"view": "step_grid"})).unwrap()["view"], "step_grid");
        assert_eq!(e.execute("midi.editor_view", &json!({})).unwrap()["view"], "step_grid", "the view is kept");
        assert_eq!(e.execute("midi.editor_view", &json!({"view": "piano_roll"})).unwrap()["view"], "piano_roll");
        for view in [json!("score"), json!(1), Value::Null] {
            let before = e.session().edit.values.clone();
            assert!(e.execute("midi.editor_view", &json!({"view": view})).is_err(), "{view} should be refused");
            assert_eq!(e.session().edit.values, before, "a refused {view} changed the settings");
            assert_eq!(e.execute("midi.editor_view", &json!({})).unwrap()["view"], "piano_roll");
        }
    }

    #[test]
    fn following_uses_the_key_in_effect_and_ignores_unreadable_keys() {
        let mut e = Engine::default();
        e.execute("event.add_key_change", &json!({"key": "D minor", "at": 0})).unwrap();
        // `event.add_key_change` rejects unknown key names, but an older or hand-edited session file may still hold one.
        e.session_mut().key_signatures.push((48000, "my own key".to_owned()));
        e.execute("event.add_key_change", &json!({"key": "Bb major", "at": 96000})).unwrap();
        let s = e.session();
        assert_eq!(session_key_at(s, 47999), Some(KeyScale::new(2, Scale::NaturalMinor)));
        assert_eq!(session_key_at(s, 48000), None, "unreadable key text is no key");
        assert_eq!(ScaleChoice::Follow.resolve(s, 96000), Some(KeyScale::new(10, Scale::Major)));
        assert_eq!(ScaleChoice::Off.resolve(s, 96000), None);
    }

    #[test]
    fn following_reads_key_changes_stored_out_of_order_in_time_order() {
        let mut e = Engine::default();
        e.session_mut().key_signatures = [(48000, "C major"), (48000, "E minor"), (0, "A minor")].map(|(at, k)| (at, k.to_owned())).to_vec();
        let s = e.session();
        assert_eq!(session_key_at(s, 47999), Some(KeyScale::new(9, Scale::NaturalMinor)));
        assert_eq!(session_key_at(s, 48000), Some(KeyScale::new(4, Scale::NaturalMinor)), "the last of two at one position");
    }

    #[test]
    fn the_fretboard_view_can_be_chosen_and_kept() {
        let mut e = Engine::default();
        assert_eq!(e.execute("midi.editor_view", &json!({"view": "fretboard"})).unwrap()["view"], "fretboard");
        assert_eq!(e.execute("midi.editor_view", &json!({})).unwrap()["view"], "fretboard");
        assert_eq!(MidiEditorView::current(e.session()), MidiEditorView::Fretboard);
    }

    /// A one-bar MIDI clip at the start of a new instrument track, with the insertion point at 0.
    fn guitar_clip(e: &mut Engine) -> u64 {
        let t = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Guitar"));
        e.execute("midi.new_clip", &json!({"track": t.0, "start": 0})).unwrap()["clip"].as_u64().unwrap()
    }

    #[test]
    fn a_fret_writes_its_pitch_at_the_insertion_point_and_moves_on() {
        let mut e = Engine::default();
        let clip = guitar_clip(&mut e);
        let open = e.execute("midi.fret_write", &json!({"clip": clip, "string": 2, "fret": 0})).unwrap();
        assert_eq!(open["name"], "B3", "the reply names the note as guitarists do, middle C being C4");
        let fifth = e.execute("midi.fret_write", &json!({"clip": clip, "string": 2, "fret": 5})).unwrap();
        let notes = e.execute("midi.notes", &json!({"clip": clip})).unwrap()["notes"].clone();
        let (a, b) = (&notes[0], &notes[1]);
        assert!(b["pitch"].as_i64() > a["pitch"].as_i64(), "a higher fret plays a higher note: {notes}");
        assert_eq!(b["pitch"].as_i64().unwrap() - a["pitch"].as_i64().unwrap(), 5, "each fret is a semitone");
        assert!(b["start"].as_i64() > a["start"].as_i64(), "the second fret is written after the first: {notes}");
        assert_eq!(a["start"].as_i64().unwrap() + a["length"].as_i64().unwrap(), b["start"].as_i64().unwrap(), "with no gap");
        assert!(fifth["next"].as_i64() > open["next"].as_i64(), "the insertion point moves on each time");
        // The open B string sounds lower than the open high E and higher than the open G.
        assert!(fret_pitch(1, 0) > fret_pitch(2, 0) && fret_pitch(2, 0) > fret_pitch(3, 0));
        // Writing two notes is two undo steps, and undoing one takes back its insertion point too.
        let before = e.session().edit.selection;
        e.execute("edit.undo", &json!({})).unwrap();
        assert!(e.session().edit.selection.start < before.start);
        assert_eq!(e.execute("midi.notes", &json!({"clip": clip})).unwrap()["notes"].as_array().map(Vec::len), Some(1));
    }

    /// Like the other note commands, a fret write says where the notes that were there went.
    #[test]
    fn a_fret_write_maps_each_note_to_its_new_index() {
        let mut e = Engine::default();
        let clip = guitar_clip(&mut e);
        for (fret, start) in [(3, 480), (5, 960)] {
            e.execute("midi.fret_write", &json!({"clip": clip, "string": 2, "fret": fret, "start_ticks": start, "length_ticks": 240})).unwrap();
        }
        let first = e.execute("midi.fret_write", &json!({"clip": clip, "string": 2, "fret": 0, "start_ticks": 0, "length_ticks": 240})).unwrap();
        assert_eq!(first["index"], 0);
        assert_eq!(first["note_map"], json!([{"clip": clip, "new_of": [1, 2]}]), "both notes moved one place on");
    }

    #[test]
    fn a_fret_write_during_a_take_leaves_the_take_where_it_is() {
        let mut e = Engine::default();
        let clip = guitar_clip(&mut e);
        e.transport.recording = true;
        e.transport_requests.clear();
        let (at, playhead) = (e.session().edit.selection, e.session().edit.playhead);
        let refused = e.execute("midi.fret_write", &json!({"clip": clip, "string": 1, "fret": 0}));
        assert!(refused.as_ref().is_err_and(|m| m.to_string().contains("recording")), "the refusal says why: {refused:?}");
        // An explicit start still writes, as it never moves the insertion point.
        e.execute("midi.fret_write", &json!({"clip": clip, "string": 1, "fret": 0, "start_ticks": 0})).unwrap();
        assert_eq!(e.execute("midi.notes", &json!({"clip": clip})).unwrap()["notes"].as_array().map(Vec::len), Some(1));
        assert_eq!((e.session().edit.selection, e.session().edit.playhead), (at, playhead));
        assert!(!e.transport_requests.iter().any(|r| matches!(r, crate::TransportRequest::Locate(_))), "nothing seeks the take");
    }

    #[test]
    fn a_fret_write_while_playing_moves_only_the_insertion_point() {
        let locates = |e: &Engine| e.transport_requests.iter().any(|r| matches!(r, crate::TransportRequest::Locate(_)));
        // Playing, or about to play once the requests before the write have run.
        for pending in [false, true] {
            let mut e = Engine::default();
            let clip = guitar_clip(&mut e);
            e.transport_requests.clear();
            if pending {
                e.execute("transport.play", &json!({})).unwrap();
            } else {
                e.transport.playing = true;
            }
            for _ in 0..2 {
                let before = e.session().edit.selection.start;
                let wrote = e.execute("midi.fret_write", &json!({"clip": clip, "string": 1, "fret": 0})).unwrap();
                assert!(e.session().edit.selection.start > before, "the insertion point moves on: {wrote}");
                assert!(!locates(&e), "pending {pending}: playback goes on where it is");
            }
            // Stopped, the transport goes with the insertion point, as after a click in the timeline.
            e.transport.playing = false;
            e.transport_requests.clear();
            e.execute("midi.fret_write", &json!({"clip": clip, "string": 1, "fret": 0})).unwrap();
            assert!(locates(&e));
        }
    }

    /// Unlinked, a line of notes moves the edit insertion alone, as Tab does: Play still starts where it did (#1925).
    #[test]
    fn an_unlinked_fret_write_leaves_the_playhead() {
        let mut e = Engine::default();
        let clip = guitar_clip(&mut e);
        e.execute("options.link_timeline_edit", &json!({"value": false})).unwrap();
        let before = e.session().edit.clone();
        let wrote = e.execute("midi.fret_write", &json!({"clip": clip, "string": 1, "fret": 0})).unwrap();
        let edit = &e.session().edit;
        assert_eq!(edit.selection.start, wrote["next"], "the insertion point moves on");
        assert_eq!((edit.timeline_selection, edit.playhead), (before.timeline_selection, before.playhead));
        assert_eq!(e.transport_requests, []);
    }

    #[test]
    fn a_fret_write_after_a_record_in_the_same_pass_is_refused_too() {
        let mut e = Engine::default();
        let clip = guitar_clip(&mut e);
        e.transport_requests.clear();
        e.execute("transport.record", &json!({})).unwrap();
        let refused = e.execute("midi.fret_write", &json!({"clip": clip, "string": 1, "fret": 0}));
        assert!(refused.as_ref().is_err_and(|m| m.to_string().contains("recording")), "a Record waiting in this pass counts: {refused:?}");
        assert!(!e.transport_requests.iter().any(|r| matches!(r, crate::TransportRequest::Locate(_))), "nothing will seek the take");
    }

    #[test]
    fn a_bar_grid_writes_a_bar_of_the_meter() {
        let mut e = Engine::default();
        e.session_mut().tempo = soundcraft_time::TempoMap::new(120.0, 3, 4).unwrap();
        e.session_mut().edit.grid = soundcraft_time::GridValue::Note { value: soundcraft_time::NoteValue::Bar, dotted: false, triplet: false };
        let clip = guitar_clip(&mut e);
        let end = e.session().find_clip(ClipId(clip)).map(|(_, c)| c.end()).unwrap();
        let wrote = e.execute("midi.fret_write", &json!({"clip": clip, "string": 1, "fret": 0})).unwrap();
        assert!(wrote["length_ticks"].as_i64() < Some(soundcraft_time::NoteValue::Whole.ticks()), "a 3/4 bar is shorter than a whole note: {wrote}");
        assert_eq!(wrote["next"].as_i64(), Some(end), "the insertion point moves on to the next bar line");
    }

    #[test]
    fn a_fret_off_the_neck_or_outside_the_clip_writes_nothing() {
        let mut e = Engine::default();
        let clip = guitar_clip(&mut e);
        for bad in [json!({"string": 0, "fret": 0}), json!({"string": 7, "fret": 0}), json!({"string": 1, "fret": 99}), json!({"string": 1})] {
            let mut p = bad.clone();
            p["clip"] = json!(clip);
            assert!(e.execute("midi.fret_write", &p).is_err(), "{bad} should be refused");
        }
        e.execute("transport.locate", &json!({"at": 10_000_000})).unwrap();
        assert!(e.execute("midi.fret_write", &json!({"clip": clip, "string": 1, "fret": 0})).is_err(), "the insertion point is past the clip");
        assert_eq!(e.execute("midi.notes", &json!({"clip": clip})).unwrap()["notes"].as_array().map(Vec::len), Some(0));
        // An explicit start writes there and leaves the insertion point alone.
        let at = e.session().edit.selection;
        e.execute("midi.fret_write", &json!({"clip": clip, "string": 6, "fret": 3, "start_ticks": 240})).unwrap();
        assert_eq!(e.session().edit.selection, at);
    }

    #[test]
    fn an_audition_goes_to_an_unarmed_track_and_its_release_follows() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
        e.session_mut().track_mut(t).unwrap().instrument = Some(soundcraft_model::Insert::new("subtractive_synth"));
        assert!(!e.session().track(t).unwrap().mixer.record_arm);
        // No audio output (the CLI, headless MCP): the reply says so, and nothing is queued.
        let r = e.execute("midi.audition", &json!({"track": t.0, "note": 60, "on": true})).unwrap();
        assert_eq!((r["sent"].clone(), r["reason"].clone()), (json!(false), json!("no_audio_output")));
        assert!(e.transport_requests.is_empty());
        // With one, the note goes to the host, then its release, then a release of them all.
        e.live_audio = true;
        let r = e.execute("midi.audition", &json!({"track": "Keys", "note": 60, "velocity": 90, "on": true})).unwrap();
        assert_eq!(r["sent"], true);
        e.execute("midi.audition", &json!({"track": t.0, "note": 60, "on": false})).unwrap();
        e.execute("midi.audition", &json!({"track": t.0, "on": false})).unwrap();
        assert_eq!(
            e.transport_requests,
            [
                TransportRequest::Audition { track: t, note: Some(60), velocity: 90 },
                TransportRequest::Audition { track: t, note: Some(60), velocity: 0 },
                TransportRequest::Audition { track: t, note: None, velocity: 0 },
            ]
        );
        assert!(!e.can_undo(), "auditioning changes nothing in the session");
        // A track without an instrument says why it is silent, and still lets a release through.
        e.transport_requests.clear();
        e.session_mut().track_mut(t).unwrap().instrument = None;
        let r = e.execute("midi.audition", &json!({"track": t.0, "note": 60, "on": true})).unwrap();
        assert_eq!((r["sent"].clone(), r["reason"].clone()), (json!(false), json!("no_instrument")));
        assert_eq!(e.execute("midi.audition", &json!({"track": t.0, "note": 60, "on": false})).unwrap()["sent"], true);
    }

    #[test]
    fn a_hostile_audition_is_refused_and_queues_nothing() {
        let mut e = Engine { live_audio: true, ..Default::default() };
        let t = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
        e.session_mut().track_mut(t).unwrap().instrument = Some(soundcraft_model::Insert::new("subtractive_synth"));
        let audio = e.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Vox"));
        for p in [
            json!({"track": 999_999, "note": 60, "on": true}),
            json!({"track": "nobody", "note": 60, "on": true}),
            json!({"track": audio.0, "note": 60, "on": true}),
            json!({"note": 60, "on": true}),
            json!({"track": t.0, "note": 128, "on": true}),
            json!({"track": t.0, "note": -1, "on": true}),
            json!({"track": t.0, "note": "C3", "on": true}),
            json!({"track": t.0, "note": 60.5, "on": true}),
            json!({"track": t.0, "on": true}),
            json!({"track": t.0, "note": 60}),
            json!({"track": t.0, "note": 60, "on": "yes"}),
            json!({"track": t.0, "note": 60, "on": true, "velocity": 0}),
            json!({"track": t.0, "note": 60, "on": true, "velocity": 300}),
        ] {
            assert!(e.execute("midi.audition", &p).is_err(), "{p} should be refused");
        }
        assert!(e.transport_requests.is_empty());
    }

    #[test]
    fn erase_is_refused_in_the_fretboard_view() {
        let mut e = Engine::default();
        e.execute("midi.editor_view", &json!({"view": "fretboard"})).unwrap();
        assert!(e.execute("midi.editor_tool", &json!({"tool": "erase"})).is_err(), "Erase has nothing to do on the neck");
        assert_eq!(MidiEditorTool::current(e.session()), MidiEditorTool::Select, "the tool is kept");
        assert!(e.execute("midi.editor_tool", &json!({"tool": "draw"})).is_ok());
        e.execute("midi.editor_view", &json!({"view": "piano_roll"})).unwrap();
        assert!(e.execute("midi.editor_tool", &json!({"tool": "erase"})).is_ok(), "the piano roll takes Erase");
    }

    #[test]
    fn an_explicit_start_outside_the_clip_writes_nothing() {
        let mut e = Engine::default();
        let clip = guitar_clip(&mut e);
        let s = e.session();
        let (_, c) = s.find_clip(ClipId(clip)).unwrap();
        let len = s.tempo.samples_to_ticks(c.end(), s.sample_rate) - s.tempo.samples_to_ticks(c.start, s.sample_rate);
        for start in [len, len + 1160, -1] {
            let r = e.execute("midi.fret_write", &json!({"clip": clip, "string": 1, "fret": 0, "start_ticks": start}));
            assert!(r.is_err(), "start_ticks {start} is outside a clip of {len} ticks");
        }
        assert_eq!(e.execute("midi.notes", &json!({"clip": clip})).unwrap()["notes"].as_array().map(Vec::len), Some(0));
        assert!(
            e.execute("midi.fret_write", &json!({"clip": clip, "string": 1, "fret": 0, "start_ticks": len - 1})).is_ok(),
            "the clip's last tick is inside it"
        );
    }

    #[test]
    fn an_insertion_point_just_before_an_off_grid_clip_writes_nothing() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Guitar"));
        // A clip that starts between two ticks.
        let r = e.execute("midi.new_clip", &json!({"track": t.0, "start": 48_010, "length": 96_000})).unwrap();
        let (clip, start) = (r["clip"].as_u64().unwrap(), r["start"].as_i64().unwrap());
        let s = e.session();
        let tick = |at| s.tempo.samples_to_ticks(at, s.sample_rate);
        // A point before the clip that rounds to the clip's first tick.
        let before = (start - 100..start).find(|at| tick(*at) == tick(start)).expect("a point before the clip on its first tick");
        e.execute("transport.locate", &json!({"at": before})).unwrap();
        assert!(e.execute("midi.fret_write", &json!({"clip": clip, "string": 1, "fret": 0})).is_err(), "the insertion point is before the clip");
        assert_eq!(e.execute("midi.notes", &json!({"clip": clip})).unwrap()["notes"].as_array().map(Vec::len), Some(0));
        e.execute("transport.locate", &json!({"at": start})).unwrap();
        assert!(e.execute("midi.fret_write", &json!({"clip": clip, "string": 1, "fret": 0})).is_ok(), "the clip's own start is inside it");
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
        // Two notes identical except for velocity: velocity is not a sort key, so they keep their places.
        for v in [80, 100] {
            e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": 0, "velocity": v})).unwrap();
        }
        let vel_at = |e: &mut Engine, i: u64| e.execute("midi.notes", &json!({"clip": clip})).unwrap()["notes"][i as usize]["velocity"].as_i64();
        // Raising the first past the second leaves both where they were; the reply follows the edited note.
        let r = e.execute("midi.notes_velocity", &json!({"clip": clip, "indices": [0], "set": 110})).unwrap();
        assert_eq!(r["indices"][0].as_u64(), Some(0), "the edited note keeps its place: {r}");
        assert_eq!(vel_at(&mut e, 0), Some(110), "the reported index holds the edited note");
        assert_eq!(vel_at(&mut e, 1), Some(100), "the other note is untouched");
        assert!(r["moved"].as_array().is_some_and(Vec::is_empty), "no note changed places: {r}");
        // Lowering it below the other note again keeps it in place, so the next edit finds it again.
        let r = e.execute("midi.notes_velocity", &json!({"clip": clip, "indices": [0], "set": 76})).unwrap();
        assert_eq!(r["indices"][0].as_u64(), Some(0), "{r}");
        assert_eq!(vel_at(&mut e, 0), Some(76));
        assert_eq!(vel_at(&mut e, 1), Some(100));
    }

    #[test]
    fn notes_velocity_keeps_the_stored_order_of_notes_that_start_together() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
        let clip = e.execute("midi.new_clip", &json!({"track": t.0})).unwrap()["clip"].as_u64().unwrap();
        // A session from outside can store tied notes out of channel/length order.
        let seq = seq_mut(&mut e, ClipId(clip), "test").unwrap();
        seq.notes = [120, 480, 240].map(|length| Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: 0, length }).to_vec();
        let r = e.execute("midi.notes_velocity", &json!({"clip": clip, "indices": [2], "set": 90})).unwrap();
        assert_eq!(r["indices"][0].as_u64(), Some(2), "the edited note keeps its place: {r}");
        assert!(r["moved"].as_array().is_some_and(Vec::is_empty), "no note changed places: {r}");
        let lengths: Vec<i64> = seq_ref(&e, ClipId(clip), "test").unwrap().notes.iter().map(|n| n.length).collect();
        assert_eq!(lengths, [120, 480, 240], "the stored order is kept");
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
    fn notes_move_that_moves_nothing_leaves_no_undo_step() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
        let clip = e.execute("midi.new_clip", &json!({"track": t.0})).unwrap()["clip"].as_u64().unwrap();
        e.execute("midi.note_add", &json!({"clip": clip, "pitch": 127, "start_ticks": 0})).unwrap();
        // Already at the start and at the highest pitch.
        let r = e.execute("midi.notes_move", &json!({"clip": clip, "indices": [0], "ticks": -10, "semitones": 1})).unwrap();
        assert_eq!(r["indices"], json!([0]), "the note stays selected");
        e.execute("edit.undo", &json!({})).unwrap();
        let n = e.execute("midi.notes", &json!({"clip": clip})).unwrap();
        assert!(n["notes"].as_array().unwrap().is_empty(), "undo takes back the added note, not the move");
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

    /// A clip with a note at 60 and one at 64 together, and one at 60 later, each with aftertouch; 72 has some without
    /// a note.
    fn aftertouch_clip() -> (Engine, u64) {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
        let clip = e.execute("midi.new_clip", &json!({"track": t.0})).unwrap()["clip"].as_u64().unwrap();
        for (pitch, start) in [(60, 0), (64, 0), (60, 960)] {
            e.execute("midi.note_add", &json!({"clip": clip, "pitch": pitch, "start_ticks": start, "length_ticks": 480})).unwrap();
        }
        let pressure = |tick, key| soundcraft_midi::CtrlEvent { tick, channel: 0, kind: soundcraft_midi::CtrlKind::PolyPressure(key), value: 90 };
        seq_mut(&mut e, ClipId(clip), "test").unwrap().ctrls =
            vec![pressure(100, 60), pressure(100, 64), pressure(480, 60), pressure(700, 72), pressure(1000, 60)];
        (e, clip)
    }

    fn aftertouch(e: &mut Engine, clip: u64) -> Vec<(i64, u8)> {
        let seq = seq_mut(e, ClipId(clip), "test").unwrap();
        let key = |c: &soundcraft_midi::CtrlEvent| match c.kind {
            soundcraft_midi::CtrlKind::PolyPressure(key) => Some((c.tick, key)),
            _ => None,
        };
        let mut out: Vec<_> = seq.ctrls.iter().filter_map(key).collect();
        out.sort_unstable();
        out
    }

    #[test]
    fn transpose_takes_the_aftertouch_of_every_key_along() {
        let (mut e, clip) = aftertouch_clip();
        let before = aftertouch(&mut e, clip);
        e.execute("event.transpose", &json!({"clips": [clip], "semitones": 5})).unwrap();
        assert_eq!(aftertouch(&mut e, clip), [(100, 65), (100, 69), (480, 65), (700, 77), (1000, 65)]);
        e.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(aftertouch(&mut e, clip), before);
    }

    #[test]
    fn moving_notes_takes_only_their_own_aftertouch_along() {
        let (mut e, clip) = aftertouch_clip();
        // The first note at 60: not the one beside it at 64, nor the later one at 60.
        e.execute("midi.notes_move", &json!({"clip": clip, "indices": [0], "semitones": 2, "ticks": 10})).unwrap();
        assert_eq!(aftertouch(&mut e, clip), [(100, 64), (110, 62), (490, 62), (700, 72), (1000, 60)]);
        let last = seq_mut(&mut e, ClipId(clip), "test").unwrap().notes.len() - 1;
        e.execute("midi.note_edit", &json!({"clip": clip, "index": last, "pitch": 48})).unwrap();
        assert_eq!(aftertouch(&mut e, clip), [(100, 64), (110, 62), (490, 62), (700, 72), (1000, 48)]);
    }

    #[test]
    fn setting_a_pitch_or_channel_takes_the_aftertouch_along() {
        let (mut e, clip) = aftertouch_clip();
        e.execute("midi.notes_set", &json!({"clip": clip, "indices": [0], "pitch": 62})).unwrap();
        assert_eq!(aftertouch(&mut e, clip), [(100, 62), (100, 64), (480, 62), (700, 72), (1000, 60)]);
        e.execute("midi.notes_set", &json!({"clip": clip, "indices": [0], "channel": 3})).unwrap();
        let seq = seq_mut(&mut e, ClipId(clip), "test").unwrap();
        let on_3: Vec<_> = seq.ctrls.iter().filter(|c| c.channel == 3).map(|c| (c.tick, c.kind)).collect();
        let key = soundcraft_midi::CtrlKind::PolyPressure(62);
        assert_eq!(on_3, [(100, key), (480, key)], "only the changed note's own");
    }

    #[test]
    fn aftertouch_follows_a_note_whose_end_is_past_the_largest_tick() {
        let (mut e, clip) = aftertouch_clip();
        let seq = seq_mut(&mut e, ClipId(clip), "test").unwrap();
        seq.notes = vec![Note { start: 100, length: i64::MAX, ..seq.notes[0] }];
        seq.ctrls.truncate(1);
        seq.ctrls[0].tick = 200;
        e.execute("midi.notes_move", &json!({"clip": clip, "indices": [0], "ticks": 480})).unwrap();
        assert_eq!(aftertouch(&mut e, clip), [(680, 60)]);
    }

    #[test]
    fn a_copied_note_leaves_the_aftertouch_with_the_original() {
        let (mut e, clip) = aftertouch_clip();
        let before = aftertouch(&mut e, clip);
        let copies = e.execute("midi.notes_move", &json!({"clip": clip, "indices": [0], "semitones": 2, "copy": true})).unwrap()["indices"].clone();
        assert_eq!(aftertouch(&mut e, clip), before);
        e.execute("midi.notes_move", &json!({"clip": clip, "indices": copies, "semitones": 1})).unwrap();
        assert_eq!(aftertouch(&mut e, clip), before, "a step of the copy moves nothing of the original");
    }

    #[test]
    fn aftertouch_keeps_its_time_when_the_start_of_its_note_is_dragged() {
        let (mut e, clip) = aftertouch_clip();
        let before = aftertouch(&mut e, clip);
        e.execute("midi.note_edit", &json!({"clip": clip, "index": 0, "start_ticks": 50, "length_ticks": 430})).unwrap();
        assert_eq!(aftertouch(&mut e, clip), before);
    }

    #[test]
    fn aftertouch_does_not_slide_into_the_next_note_of_its_key() {
        let (mut e, clip) = aftertouch_clip();
        let before = aftertouch(&mut e, clip);
        // The first note at 60 now ends inside the one at 960, and its later aftertouch would be in there too.
        let first = [0, 1].into_iter().find(|&i| seq_mut(&mut e, ClipId(clip), "test").unwrap().notes[i].pitch == 60).unwrap();
        e.execute("midi.notes_move", &json!({"clip": clip, "indices": [first], "ticks": 600})).unwrap();
        let after = aftertouch(&mut e, clip);
        assert!(after.contains(&(480, 60)), "stays: {after:?} from {before:?}");
        assert!(after.contains(&(700, 60)), "goes along: {after:?}");
    }

    #[test]
    fn a_note_stepped_through_a_sounding_key_leaves_that_keys_aftertouch() {
        let (mut e, clip) = aftertouch_clip();
        let mut moving = json!([0]);
        // From 60 to 66, over the note that sounds at 64.
        for _ in 0..6 {
            moving = e.execute("midi.notes_move", &json!({"clip": clip, "indices": moving, "semitones": 1})).unwrap()["indices"].clone();
        }
        let notes = &seq_mut(&mut e, ClipId(clip), "test").unwrap().notes;
        assert_eq!(notes.iter().map(|n| (n.start, n.pitch)).collect::<Vec<_>>(), [(0, 64), (0, 66), (960, 60)]);
        // As one move over the same distance does.
        let stepped = aftertouch(&mut e, clip);
        assert_eq!(stepped, [(100, 64), (100, 66), (480, 66), (700, 72), (1000, 60)]);
        for _ in 0..6 {
            moving = e.execute("midi.notes_move", &json!({"clip": clip, "indices": moving, "semitones": -1})).unwrap()["indices"].clone();
        }
        assert_eq!(aftertouch(&mut e, clip), [(100, 60), (100, 64), (480, 60), (700, 72), (1000, 60)]);
    }

    #[test]
    fn undo_or_an_edit_between_steps_begins_a_new_run() {
        let (mut e, clip) = aftertouch_clip();
        e.execute("midi.notes_move", &json!({"clip": clip, "indices": [0], "semitones": 1})).unwrap();
        // Aftertouch added after a step is not lost by the next one.
        let added = soundcraft_midi::CtrlEvent { tick: 200, channel: 0, kind: soundcraft_midi::CtrlKind::PolyPressure(61), value: 50 };
        seq_mut(&mut e, ClipId(clip), "test").unwrap().ctrls.push(added);
        e.execute("midi.notes_move", &json!({"clip": clip, "indices": [0], "semitones": 1})).unwrap();
        assert!(aftertouch(&mut e, clip).contains(&(200, 62)));
        e.execute("edit.undo", &json!({})).unwrap();
        e.execute("midi.notes_move", &json!({"clip": clip, "indices": [0], "semitones": -1})).unwrap();
        assert!(aftertouch(&mut e, clip).contains(&(200, 60)));
    }

    /// Notes played late, each with its own aftertouch, that Quantize pulls to the grid by different amounts.
    #[test]
    fn quantize_takes_the_aftertouch_of_each_note_along() {
        let (mut e, clip) = aftertouch_clip();
        let seq = seq_mut(&mut e, ClipId(clip), "test").unwrap();
        for n in &mut seq.notes {
            n.start += if n.pitch == 60 { 50 } else { 20 };
        }
        for c in &mut seq.ctrls {
            c.tick += if c.kind == soundcraft_midi::CtrlKind::PolyPressure(60) { 50 } else { 20 };
        }
        let played = aftertouch(&mut e, clip);
        e.execute("event.quantize", &json!({"clip": clip, "grid": "1/4"})).unwrap();
        // 72 has no note, so its aftertouch stays.
        assert_eq!(aftertouch(&mut e, clip), vec![(100, 60), (100, 64), (480, 60), (720, 72), (1000, 60)]);
        e.undo();
        assert_eq!(aftertouch(&mut e, clip), played);
    }

    /// Quantize pulls two notes of one key over each other: the release can't go along, so the pressure it ends must not
    /// go past it.
    #[test]
    fn quantize_never_moves_pressure_past_its_release() {
        let (mut e, clip) = aftertouch_clip();
        let seq = seq_mut(&mut e, ClipId(clip), "test").unwrap();
        let note = |start, length| Note { start, length, ..seq.notes[0] };
        seq.notes = vec![note(460, 490), note(970, 400)];
        let event = |tick, value| soundcraft_midi::CtrlEvent { tick, value, ..seq.ctrls[0] };
        seq.ctrls = vec![event(935, 80), event(950, 0)];
        e.execute("event.quantize", &json!({"clip": clip, "grid": "1/8"})).unwrap();
        let seq = seq_mut(&mut e, ClipId(clip), "test").unwrap();
        assert_eq!(seq.notes[0].start, 480);
        assert_eq!(seq.ctrls.last().map(|c| c.value), Some(0), "the key is let go last: {:?}", seq.ctrls);
    }

    /// Change Duration can leave the closing 0 behind the note's end, and a keyboard can send it a little late: it still
    /// goes along with the note.
    #[test]
    fn quantize_takes_a_release_after_the_end_of_its_note_along() {
        let (mut e, clip) = aftertouch_clip();
        let seq = seq_mut(&mut e, ClipId(clip), "test").unwrap();
        seq.notes = vec![Note { start: 440, length: 440, ..seq.notes[0] }];
        let event = |tick, value| soundcraft_midi::CtrlEvent { tick, value, ..seq.ctrls[0] };
        seq.ctrls = vec![event(600, 40), event(865, 80), event(900, 0)];
        e.execute("event.quantize", &json!({"clip": clip, "grid": "1/8"})).unwrap();
        let seq = seq_mut(&mut e, ClipId(clip), "test").unwrap();
        assert_eq!(seq.notes[0].start, 480);
        assert_eq!(seq.ctrls.iter().map(|c| (c.tick, c.value)).collect::<Vec<_>>(), [(640, 40), (905, 80), (940, 0)]);
    }

    /// Aftertouch where two notes of a key sound together and Quantize moves them differently stays: it can't be told whose it is.
    #[test]
    fn quantize_leaves_the_aftertouch_two_notes_share() {
        let press = |tick, value| soundcraft_midi::CtrlEvent { tick, kind: soundcraft_midi::CtrlKind::PolyPressure(60), value, channel: 0 };
        let note = |start, length| Note { start, length, pitch: 60, velocity: 100, release_velocity: 0, channel: 0 };
        let ticks = |starts: [i64; 2], notes: &[Note], ctrls: &[(i64, u8)]| {
            let mut ctrls: Vec<_> = ctrls.iter().map(|&(tick, value)| press(tick, i32::from(value))).collect();
            let after: Vec<_> = notes.iter().zip(starts).map(|(n, start)| Note { start, ..*n }).collect();
            pressure_follows(&mut ctrls, notes, &after, false);
            ctrls.iter().map(|c| c.tick).collect::<Vec<_>>()
        };
        let overlapping = [note(100, 800), note(800, 400)];
        assert_eq!(ticks([0, 960], &overlapping, &[(200, 90), (850, 80), (1_000, 70), (1_200, 0)]), [100, 850, 1_160, 1_360]);
        // A release where both notes end is both's. It stays, and no pressure of either goes past it.
        let together = [note(300, 600), note(700, 200)];
        assert_eq!(ticks([960, 480], &together, &[(500, 90), (900, 0)]), [500, 900]);
        // So is one of a note that doesn't move: the pressure of the other doesn't go past it.
        let one_stays = [note(200, 500), note(500, 200)];
        assert_eq!(ticks([600, 500], &one_stays, &[(350, 90), (700, 0)]), [350, 700]);
    }

    /// The release of a note moved to another key can't go along, because another note sounds there by then: the pressure
    /// it ends must not go to that key without it.
    #[test]
    fn pressure_does_not_go_to_another_key_without_its_release() {
        let (mut e, clip) = aftertouch_clip();
        let seq = seq_mut(&mut e, ClipId(clip), "test").unwrap();
        let note = |start, pitch| Note { start, pitch, ..seq.notes[0] };
        seq.notes = vec![note(0, 60), note(300, 62)];
        let event = |tick, value| soundcraft_midi::CtrlEvent { tick, value, kind: soundcraft_midi::CtrlKind::PolyPressure(60), ..seq.ctrls[0] };
        seq.ctrls = vec![event(100, 80), event(400, 0)];
        e.execute("midi.notes_move", &json!({"clip": clip, "indices": [0], "semitones": 2})).unwrap();
        let after = aftertouch(&mut e, clip);
        assert_eq!(after[0].1, after[1].1, "one key: {after:?}");
    }

    /// Transposed up, 126 meets the 127 that can go no further, and its release falls in that note: its pressure must not
    /// go up without it.
    #[test]
    fn transposed_pressure_does_not_go_up_without_its_release() {
        let (mut e, clip) = stacked_notes(&[(126, 0), (127, 0)]);
        let seq = seq_mut(&mut e, ClipId(clip), "test").unwrap();
        seq.notes[1].start = 300;
        seq.ctrls.truncate(1);
        seq.ctrls.push(soundcraft_midi::CtrlEvent { tick: 400, value: 0, ..seq.ctrls[0] });
        e.execute("event.transpose", &json!({"clips": [clip], "semitones": 1})).unwrap();
        let after = aftertouch(&mut e, clip);
        assert_eq!(after[0].1, after[1].1, "one key: {after:?}");
    }

    /// Two notes that meet, on the keys `first` and `second`, and the aftertouch of the first with its closing 0.
    fn meeting_notes(first: u8, second: u8) -> (Engine, u64) {
        let (mut e, clip) = aftertouch_clip();
        let seq = seq_mut(&mut e, ClipId(clip), "test").unwrap();
        let note = |pitch, start| Note { pitch, start, length: 480, channel: 0, velocity: 100, release_velocity: 64 };
        seq.notes = vec![note(first, 0), note(second, 480)];
        let pressure = |tick, value| soundcraft_midi::CtrlEvent { tick, channel: 0, kind: soundcraft_midi::CtrlKind::PolyPressure(first), value };
        seq.ctrls = vec![pressure(100, 90), pressure(480, 0)];
        (e, clip)
    }

    #[test]
    fn the_closing_aftertouch_goes_with_the_note_that_ends() {
        // Onto the key of the note that begins where it ends.
        let (mut e, clip) = meeting_notes(60, 62);
        e.execute("midi.notes_move", &json!({"clip": clip, "indices": [0], "semitones": 2})).unwrap();
        assert_eq!(aftertouch(&mut e, clip), [(100, 62), (480, 62)]);
        // Of two on one key, only the one that moves takes its own.
        let (mut e, clip) = meeting_notes(64, 64);
        e.execute("midi.notes_move", &json!({"clip": clip, "indices": [1], "semitones": 1})).unwrap();
        assert_eq!(aftertouch(&mut e, clip), [(100, 64), (480, 64)]);
        let (mut e, clip) = meeting_notes(64, 64);
        e.execute("midi.notes_move", &json!({"clip": clip, "indices": [0], "semitones": 1})).unwrap();
        assert_eq!(aftertouch(&mut e, clip), [(100, 65), (480, 65)]);
    }

    #[test]
    fn aftertouch_of_notes_pushed_together_at_the_top_is_not_mixed() {
        let (mut e, clip) = aftertouch_clip();
        let seq = seq_mut(&mut e, ClipId(clip), "test").unwrap();
        let note = |pitch| Note { pitch, start: 0, length: 480, channel: 0, velocity: 100, release_velocity: 64 };
        let pressure = |key| soundcraft_midi::CtrlEvent { tick: 100, channel: 0, kind: soundcraft_midi::CtrlKind::PolyPressure(key), value: 90 };
        seq.notes = vec![note(120), note(121)];
        seq.ctrls = vec![pressure(120), pressure(121)];
        e.execute("midi.notes_move", &json!({"clip": clip, "indices": [0, 1], "semitones": 1})).unwrap();
        assert_eq!(aftertouch(&mut e, clip), [(100, 121), (100, 122)], "keys that stay apart move as before");
        e.execute("midi.notes_move", &json!({"clip": clip, "indices": [0, 1], "semitones": 12})).unwrap();
        let after = aftertouch(&mut e, clip);
        assert_ne!(after[0], after[1], "{after:?}");
    }

    #[test]
    fn aftertouch_goes_along_when_a_note_is_moved_and_resized_at_once() {
        let (mut e, clip) = aftertouch_clip();
        e.execute("midi.note_edit", &json!({"clip": clip, "index": 0, "start_ticks": 2000, "length_ticks": 240})).unwrap();
        assert!(aftertouch(&mut e, clip).contains(&(2100, 60)));
    }

    /// Notes on the given keys and channels over one span, each key with aftertouch at tick 100 on the key's channel.
    fn stacked_notes(keys: &[(u8, u8)]) -> (Engine, u64) {
        let (mut e, clip) = aftertouch_clip();
        let seq = seq_mut(&mut e, ClipId(clip), "test").unwrap();
        let note = |(pitch, channel)| Note { pitch, start: 0, length: 480, channel, velocity: 100, release_velocity: 64 };
        let pressure =
            |(key, channel)| soundcraft_midi::CtrlEvent { tick: 100, channel, kind: soundcraft_midi::CtrlKind::PolyPressure(key), value: 90 };
        seq.notes = keys.iter().copied().map(note).collect();
        seq.ctrls = keys.iter().copied().map(pressure).collect();
        (e, clip)
    }

    #[test]
    fn a_refused_move_does_not_end_the_run_of_steps() {
        let (mut e, clip) = aftertouch_clip();
        let mut moving = json!([0]);
        let step = |e: &mut Engine, clip: u64, moving: &mut serde_json::Value| {
            let r = e.execute("midi.notes_move", &json!({"clip": clip, "indices": moving.clone(), "semitones": 1}));
            r.map(|r| *moving = r["indices"].clone())
        };
        // To 64, where another note sounds: the aftertouch stays on 60.
        for _ in 0..4 {
            step(&mut e, clip, &mut moving).unwrap();
        }
        assert!(aftertouch(&mut e, clip).contains(&(100, 60)));
        assert!(step(&mut e, clip + 100, &mut moving).is_err());
        step(&mut e, clip, &mut moving).unwrap();
        assert!(aftertouch(&mut e, clip).contains(&(100, 65)), "{:?}", aftertouch(&mut e, clip));
    }

    #[test]
    fn transposed_notes_clamped_together_do_not_mix_their_aftertouch() {
        let (mut e, clip) = stacked_notes(&[(125, 0), (126, 0)]);
        e.execute("event.transpose", &json!({"clips": [clip], "semitones": 2})).unwrap();
        assert_eq!(aftertouch(&mut e, clip), [(100, 125), (100, 126)]);
        let (mut e, clip) = stacked_notes(&[(125, 0), (126, 0), (127, 0)]);
        e.execute("event.transpose", &json!({"clips": [clip], "semitones": 1})).unwrap();
        assert_eq!(aftertouch(&mut e, clip), [(100, 125), (100, 126), (100, 127)], "none goes onto a key that another one keeps");
    }

    #[test]
    fn aftertouch_left_on_a_key_is_not_met_by_aftertouch_moving_there() {
        let (mut e, clip) = stacked_notes(&[(125, 0), (126, 0), (127, 0)]);
        e.execute("midi.notes_move", &json!({"clip": clip, "indices": [0, 1, 2], "semitones": 1})).unwrap();
        assert_eq!(aftertouch(&mut e, clip), [(100, 125), (100, 126), (100, 127)]);
    }

    #[test]
    fn aftertouch_of_notes_that_do_not_move_holds_none_back() {
        // What a deleted note left on its key.
        let (mut e, clip) = stacked_notes(&[(60, 0), (64, 0)]);
        e.execute("midi.note_delete", &json!({"clip": clip, "indices": [1]})).unwrap();
        e.execute("midi.notes_move", &json!({"clip": clip, "indices": [0], "semitones": 4})).unwrap();
        assert_eq!(aftertouch(&mut e, clip), [(100, 64), (100, 64)]);
        // A long note moves onto the key of a later, shorter one: only what comes during that one stays behind.
        let (mut e, clip) = stacked_notes(&[(60, 0), (64, 0)]);
        let seq = seq_mut(&mut e, ClipId(clip), "test").unwrap();
        seq.notes[0].length = 1920;
        seq.notes[1].start = 960;
        seq.ctrls[1].tick = 1000;
        seq.ctrls.push(soundcraft_midi::CtrlEvent { tick: 1000, ..seq.ctrls[0] });
        let before = aftertouch(&mut e, clip);
        e.execute("midi.notes_move", &json!({"clip": clip, "indices": [0], "semitones": 4})).unwrap();
        assert_eq!(aftertouch(&mut e, clip), [(100, 64), (1000, 60), (1000, 64)]);
        // And what went along comes back with the note, also after another edit.
        e.execute("midi.note_edit", &json!({"clip": clip, "index": 1, "velocity": 50})).unwrap();
        e.execute("midi.notes_move", &json!({"clip": clip, "indices": [0], "semitones": -4})).unwrap();
        assert_eq!(aftertouch(&mut e, clip), before);
    }

    #[test]
    fn aftertouch_does_not_go_onto_a_key_another_channel_sounds_on() {
        // Playback puts every channel's notes on one, so the key is shared.
        let (mut e, clip) = stacked_notes(&[(60, 1), (62, 2)]);
        e.execute("midi.notes_move", &json!({"clip": clip, "indices": [0], "semitones": 2})).unwrap();
        assert_eq!(aftertouch(&mut e, clip), [(100, 60), (100, 62)]);
    }

    #[test]
    fn aftertouch_two_notes_share_stays_when_one_of_them_leaves_the_key() {
        for (pressed, released) in [(200, 480), (200, 580)] {
            for command in ["midi.notes_move", "midi.notes_set"] {
                let (mut e, clip) = clip_with(&[(60, 0, 480), (60, 100, 480)]);
                let press = |tick, value| soundcraft_midi::CtrlEvent { tick, channel: 0, kind: soundcraft_midi::CtrlKind::PolyPressure(60), value };
                seq_mut(&mut e, ClipId(clip), "test").unwrap().ctrls = vec![press(pressed, 80), press(released, 0)];
                e.execute(command, &json!({"clip": clip, "indices": [1], "semitones": 2, "pitch": 62})).unwrap();
                let keys = aftertouch(&mut e, clip);
                assert!(keys.iter().all(|k| k.1 == keys[0].1), "{command}: a key is pressed and never let go: {keys:?}");
                assert!(keys.contains(&(pressed, 60)), "{command}: {keys:?}");
            }
        }
    }

    #[test]
    fn aftertouch_keeps_its_time_when_a_start_trim_reaches_the_largest_tick() {
        let (mut e, clip) = aftertouch_clip();
        let seq = seq_mut(&mut e, ClipId(clip), "test").unwrap();
        seq.notes = vec![Note { start: 100, length: i64::MAX, ..seq.notes[0] }];
        seq.ctrls.truncate(1);
        seq.ctrls[0].tick = 1000;
        e.execute("midi.notes_set", &json!({"clip": clip, "indices": [0], "start_add": 480})).unwrap();
        assert_eq!(aftertouch(&mut e, clip), [(1000, 60)]);
    }

    fn clip_with(notes: &[(u8, i64, i64)]) -> (Engine, u64) {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
        let clip = e.execute("midi.new_clip", &json!({"track": t.0})).unwrap()["clip"].as_u64().unwrap();
        for (pitch, start, length) in notes {
            e.execute("midi.note_add", &json!({"clip": clip, "pitch": pitch, "start_ticks": start, "length_ticks": length})).unwrap();
        }
        (e, clip)
    }

    fn spans(e: &mut Engine, clip: u64) -> Vec<(u8, i64, i64)> {
        seq_mut(e, ClipId(clip), "test").unwrap().notes.iter().map(|n| (n.pitch, n.start, n.start + n.length)).collect()
    }

    #[test]
    fn split_pieces_cover_the_note_and_join_puts_it_back() {
        let (mut e, clip) = clip_with(&[(60, 100, 900), (64, 0, 2000)]);
        let before = spans(&mut e, clip);
        // Index 0 is the note at tick 0 (64), index 1 the one at 100 (60).
        let r = e.execute("midi.notes_split", &json!({"clip": clip, "indices": [1], "grid_ticks": 480})).unwrap();
        let pieces: Vec<_> = spans(&mut e, clip).into_iter().filter(|n| n.0 == 60).collect();
        assert_eq!(pieces, [(60, 100, 480), (60, 480, 960), (60, 960, 1000)]);
        assert!(spans(&mut e, clip).contains(&before[0]), "an unlisted note is left alone");
        e.execute("midi.notes_join", &json!({"clip": clip, "indices": r["indices"]})).unwrap();
        assert_eq!(spans(&mut e, clip), before);
    }

    #[test]
    fn split_at_a_tick_cuts_only_notes_that_cross_it_in_one_undo_step() {
        let (mut e, clip) = clip_with(&[(60, 0, 480), (62, 480, 480), (64, 0, 960)]);
        let before = spans(&mut e, clip);
        let r = e.execute("midi.notes_split", &json!({"clip": clip, "indices": [0, 1, 2], "at_ticks": 480})).unwrap();
        assert_eq!(r["split"], 1, "notes that only touch the tick stay whole");
        assert_eq!(spans(&mut e, clip).len(), before.len() + 1);
        e.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(spans(&mut e, clip), before);
    }

    #[test]
    fn join_leaves_gaps_and_other_pitches_alone() {
        let (mut e, clip) = clip_with(&[(60, 0, 480), (60, 240, 480), (60, 960, 480), (62, 720, 240)]);
        let r = e.execute("midi.notes_join", &json!({"clip": clip, "indices": [0, 1, 2, 3]})).unwrap();
        assert_eq!(r["joined"], 1);
        assert_eq!(spans(&mut e, clip), [(60, 0, 720), (62, 720, 960), (60, 960, 1440)]);
    }

    #[test]
    fn split_and_join_refuse_malformed_indices() {
        let (mut e, clip) = clip_with(&[(60, 0, 480), (60, 480, 480)]);
        let before = spans(&mut e, clip);
        for indices in [json!(null), json!(0), json!("0"), json!([0, "1"]), json!([0, -1])] {
            for (cmd, mut p) in [("midi.notes_split", json!({"at_ticks": 240})), ("midi.notes_join", json!({}))] {
                p["clip"] = json!(clip);
                p["indices"] = indices.clone();
                assert!(e.execute(cmd, &p).is_err(), "{cmd} {p}");
            }
        }
        assert_eq!(spans(&mut e, clip), before);
    }

    #[test]
    fn split_and_join_keep_the_length_of_a_note_that_ends_past_the_last_tick() {
        let (mut e, clip) = clip_with(&[(60, i64::MAX - 100, 480)]);
        let lengths = |e: &mut Engine| -> Vec<i64> {
            let r = e.execute("midi.notes", &json!({"clip": clip})).unwrap();
            r["notes"].as_array().unwrap().iter().map(|n| n["length"].as_i64().unwrap()).collect()
        };
        e.execute("midi.notes_split", &json!({"clip": clip, "indices": [0], "at_ticks": i64::MAX - 50})).unwrap();
        assert_eq!(lengths(&mut e), [50, 430]);
        e.execute("midi.notes_join", &json!({"clip": clip, "indices": [0, 1]})).unwrap();
        assert_eq!(lengths(&mut e), [480]);
        // The last tick is inside the note too.
        e.execute("midi.notes_split", &json!({"clip": clip, "indices": [0], "at_ticks": i64::MAX})).unwrap();
        assert_eq!(lengths(&mut e), [100, 380]);
        // A joined length that no note can hold is refused, and nothing changes.
        let (mut e, clip) = clip_with(&[(60, 0, i64::MAX)]);
        e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": 10, "length_ticks": i64::MAX})).unwrap();
        assert!(e.execute("midi.notes_join", &json!({"clip": clip, "indices": [0, 1]})).is_err());
        assert_eq!(e.execute("midi.notes", &json!({"clip": clip})).unwrap()["notes"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn splitting_one_note_leaves_an_uncut_one_at_the_last_tick_whole() {
        let (mut e, clip) = clip_with(&[(60, 0, 480), (62, i64::MAX, 480)]);
        e.execute("midi.notes_split", &json!({"clip": clip, "indices": [0, 1], "at_ticks": 240})).unwrap();
        let lengths: Vec<_> = seq_mut(&mut e, ClipId(clip), "test").unwrap().notes.iter().map(|n| (n.pitch, n.length)).collect();
        assert_eq!(lengths, [(60, 240), (60, 240), (62, 480)]);
    }

    #[test]
    fn split_refuses_bad_or_runaway_requests_without_changing_notes() {
        let (mut e, clip) = clip_with(&[(60, 0, i64::MAX)]);
        let before = spans(&mut e, clip);
        for p in [json!({}), json!({"at_ticks": 1, "grid_ticks": 1}), json!({"grid_ticks": 0}), json!({"grid_ticks": 1})] {
            let mut p = p;
            p["clip"] = json!(clip);
            p["indices"] = json!([0]);
            assert!(e.execute("midi.notes_split", &p).is_err(), "{p}");
        }
        assert_eq!(spans(&mut e, clip), before);
    }

    #[test]
    fn notes_move_with_copy_keeps_the_originals_and_adds_moved_copies() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
        let clip = e.execute("midi.new_clip", &json!({"track": t.0})).unwrap()["clip"].as_u64().unwrap();
        for (pitch, start) in [(60, 0), (64, 480)] {
            e.execute("midi.note_add", &json!({"clip": clip, "pitch": pitch, "start_ticks": start})).unwrap();
        }
        let notes = |e: &Engine| match e.session().find_clip(ClipId(clip)).map(|(_, c)| &c.content) {
            Some(ClipContent::Midi { sequence }) => sequence.notes.clone(),
            _ => Vec::new(),
        };
        let originals = notes(&e);
        let r = e.execute("midi.notes_move", &json!({"clip": clip, "indices": [0, 1], "ticks": 960, "semitones": 2, "copy": true})).unwrap();
        let after = notes(&e);
        assert_eq!(after.len(), originals.len() * 2, "the copies are added");
        assert!(originals.iter().all(|o| after.contains(o)), "the originals stay where they were");
        let copies: Vec<usize> = serde_json::from_value(r["indices"].clone()).unwrap();
        assert_eq!(copies.len(), originals.len());
        for (o, c) in originals.iter().zip(&copies) {
            let n = after[*c];
            assert!(n.start > o.start && n.pitch > o.pitch, "the reported indices are the moved copies");
        }
        assert!(e.undo(), "one undo step");
        assert_eq!(notes(&e), originals);
    }

    #[test]
    fn notes_move_with_copy_reports_the_copies_not_an_equal_note_already_there() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
        let clip = e.execute("midi.new_clip", &json!({"track": t.0})).unwrap()["clip"].as_u64().unwrap();
        // The note at 480 equals the copy of the first note moved by 480.
        for (pitch, start) in [(60, 0), (64, 0), (60, 480)] {
            e.execute("midi.note_add", &json!({"clip": clip, "pitch": pitch, "start_ticks": start})).unwrap();
        }
        let r = e.execute("midi.notes_move", &json!({"clip": clip, "indices": [0, 1], "ticks": 480, "copy": true})).unwrap();
        let copies: Vec<usize> = serde_json::from_value(r["indices"].clone()).unwrap();
        // The sorted notes are (0,60) (0,64) (480,60) and then the copies; index 2 is the note that was there.
        assert_eq!(copies, [3, 4], "the note that was already there is not reported as a copy");
        // The notes that were there keep their places, which the map says for the editor's selection.
        assert_eq!(r["note_map"], json!([{"clip": clip, "new_of": [0, 1, 2]}]));
    }

    #[test]
    fn a_copy_past_the_clip_end_is_not_added() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
        // One bar of 4/4: 3840 ticks.
        let clip = e.execute("midi.new_clip", &json!({"track": t.0})).unwrap()["clip"].as_u64().unwrap();
        for start in [0, 2880] {
            e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": start})).unwrap();
        }
        let r = e.execute("midi.notes_move", &json!({"clip": clip, "indices": [0, 1], "ticks": 1920, "copy": true})).unwrap();
        let notes = e.execute("midi.notes", &json!({"clip": clip})).unwrap();
        let starts: Vec<i64> = notes["notes"].as_array().unwrap().iter().map(|n| n["start"].as_i64().unwrap()).collect();
        assert!(starts.iter().all(|s| *s < 3840), "a copy starts past the end of the clip: {starts:?}");
        assert_eq!(r["moved"].as_u64(), Some(1), "only the copy that lands in the clip is added");
    }

    #[test]
    fn notes_move_with_copy_adds_no_copy_on_top_of_its_own_note() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
        let clip = e.execute("midi.new_clip", &json!({"track": t.0})).unwrap()["clip"].as_u64().unwrap();
        for (pitch, start) in [(60, 0), (127, 480), (60, 960)] {
            e.execute("midi.note_add", &json!({"clip": clip, "pitch": pitch, "start_ticks": start})).unwrap();
        }
        let notes = |e: &Engine| match e.session().find_clip(ClipId(clip)).map(|(_, c)| &c.content) {
            Some(ClipContent::Midi { sequence }) => sequence.notes.len(),
            _ => 0,
        };
        let r = e.execute("midi.notes_move", &json!({"clip": clip, "indices": [0], "ticks": -480, "copy": true})).unwrap();
        assert_eq!((notes(&e), r["moved"].as_u64()), (3, Some(0)), "held at tick 0, the copy would sit on the note");
        let r = e.execute("midi.notes_move", &json!({"clip": clip, "indices": [1, 2], "semitones": 2, "copy": true})).unwrap();
        assert_eq!((notes(&e), r["moved"].as_u64()), (4, Some(1)), "only the note below the top of the range gets a copy");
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
    fn malformed_indices_are_refused_and_change_nothing() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
        let clip = e.execute("midi.new_clip", &json!({"track": t.0})).unwrap()["clip"].as_u64().unwrap();
        for start in [0, 480] {
            e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": start})).unwrap();
        }
        let before = e.execute("midi.notes", &json!({"clip": clip})).unwrap();
        for cmd in ["midi.note_delete", "midi.notes_move"] {
            for bad in [json!(["0"]), json!([1.0]), json!([-1]), json!([null]), json!([0, "1"]), json!(0), json!(null)] {
                let r = e.execute(cmd, &json!({"clip": clip, "indices": bad, "semitones": 2}));
                assert!(r.is_err(), "{cmd} accepted indices {bad}");
            }
            assert!(e.execute(cmd, &json!({"clip": clip, "semitones": 2})).is_err(), "{cmd} accepted no indices");
            let err = e.execute(cmd, &json!({"clip": clip, "indices": [0, "1"], "semitones": 2})).unwrap_err();
            assert!(err.to_string().contains("\"1\""), "{cmd} did not name the bad entry: {err}");
        }
        assert_eq!(e.execute("midi.notes", &json!({"clip": clip})).unwrap(), before);
        // Out-of-range indices are still ignored, as documented.
        assert!(e.execute("midi.note_delete", &json!({"clip": clip, "indices": [99]})).is_ok());
    }

    #[test]
    fn notes_to_new_track_moves_exactly_the_given_notes() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
        let clip = e.execute("midi.new_clip", &json!({"track": t.0})).unwrap()["clip"].as_u64().unwrap();
        for pitch in [60, 62, 64] {
            e.execute("midi.note_add", &json!({"clip": clip, "pitch": pitch, "start_ticks": 0})).unwrap();
        }
        let pitches = |e: &Engine, c: u64| -> Vec<u8> {
            match e.session().find_clip(ClipId(c)).map(|(_, x)| &x.content) {
                Some(ClipContent::Midi { sequence }) => sequence.notes.iter().map(|n| n.pitch).collect(),
                _ => Vec::new(),
            }
        };
        let r = e.execute("midi.notes_to_new_track", &json!({"clip": clip, "indices": [0, 2]})).unwrap();
        assert_eq!(pitches(&e, r["clip"].as_u64().unwrap()), [60, 64]);
        assert_eq!(pitches(&e, clip), [62]);
        let r = e.execute("midi.notes_to_new_track", &json!({"clip": clip, "indices": [0], "copy": true})).unwrap();
        assert_eq!(pitches(&e, r["clip"].as_u64().unwrap()), [62]);
        assert_eq!(pitches(&e, clip), [62], "a copy leaves the source as it was");
        assert!(e.execute("midi.notes_to_new_track", &json!({"clip": clip, "indices": [5]})).is_err());
    }

    #[test]
    fn notes_moved_from_a_track_in_a_folder_keep_its_folder_output_and_colour() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Violins"));
        let folder = e.execute("track.new", &json!({"kind": "folder", "name": "Strings"})).unwrap()["tracks"][0].clone();
        e.execute("track.move_to_folder", &json!({"tracks": [t.0], "folder": folder})).unwrap();
        e.execute("track.color", &json!({"tracks": [t.0], "color": [1, 2, 3]})).unwrap();
        let clip = e.execute("midi.new_clip", &json!({"track": t.0})).unwrap()["clip"].clone();
        e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": 0})).unwrap();
        let r = e.execute("midi.notes_to_new_track", &json!({"clip": clip, "indices": [0]})).unwrap();
        let s = e.session();
        let (src, new) = (s.track(t).unwrap(), s.track(TrackId(r["track"].as_u64().unwrap())).unwrap());
        assert!(src.folder.is_some());
        assert_eq!(new.folder, src.folder);
        assert_eq!(new.mixer.output, src.mixer.output);
        assert!(matches!(new.mixer.output, Route::Bus(_)), "the folder's bus");
        assert_eq!(new.color, [1, 2, 3]);
    }

    #[test]
    fn a_copy_flag_that_is_not_a_bool_is_refused_and_moves_nothing() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
        let clip = e.execute("midi.new_clip", &json!({"track": t.0})).unwrap()["clip"].clone();
        e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": 0})).unwrap();
        let tracks = e.session().tracks.len();
        for copy in [json!("true"), json!(1)] {
            assert!(e.execute("midi.notes_to_new_track", &json!({"clip": clip, "indices": [0], "copy": copy})).is_err());
        }
        assert_eq!(e.execute("midi.notes", &json!({"clip": clip})).unwrap()["notes"].as_array().map(Vec::len), Some(1));
        assert_eq!(e.session().tracks.len(), tracks);
    }

    #[test]
    fn rejects_audio_tracks() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        assert!(e.execute("midi.new_clip", &json!({"track": t.0})).is_err());
    }

    #[test]
    fn a_split_or_join_that_changes_nothing_keeps_the_redo_history() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
        let clip = e.execute("midi.new_clip", &json!({"track": t.0})).unwrap()["clip"].as_u64().unwrap();
        e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": 0})).unwrap();
        e.execute("midi.note_add", &json!({"clip": clip, "pitch": 64, "start_ticks": 960})).unwrap();
        e.execute("edit.undo", &json!({})).unwrap();
        e.execute("midi.notes_split", &json!({"clip": clip, "indices": [0], "at_ticks": 5000})).unwrap();
        e.execute("midi.notes_join", &json!({"clip": clip, "indices": [0]})).unwrap();
        e.execute("edit.redo", &json!({})).unwrap();
        assert_eq!(e.execute("midi.notes", &json!({"clip": clip})).unwrap()["notes"].as_array().map(Vec::len), Some(2));
    }

    #[test]
    fn the_piece_limit_counts_the_last_piece() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
        let clip = e.execute("midi.new_clip", &json!({"track": t.0})).unwrap()["clip"].as_u64().unwrap();
        let length = MAX_SPLIT_PIECES + 1;
        e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": 0, "length_ticks": length})).unwrap();
        assert!(e.execute("midi.notes_split", &json!({"clip": clip, "indices": [0], "grid_ticks": 1})).is_err());
    }

    #[test]
    fn notes_no_cut_crosses_do_not_count_as_pieces() {
        let (mut e, clip) = clip_with(&[(60, 0, 100)]);
        let count = MAX_SPLIT_PIECES + 1;
        let seq = seq_mut(&mut e, ClipId(clip), "test").unwrap();
        seq.notes = vec![seq.notes[0]; count];
        let indices: Vec<_> = (0..count).collect();
        let r = e.execute("midi.notes_split", &json!({"clip": clip, "indices": indices, "at_ticks": 500})).unwrap();
        assert_eq!(r["split"], 0);
    }
}
