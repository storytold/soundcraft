//! MIDI note editing (MIDI Editor, pencil on MIDI tracks).
use super::{CommandSpec, always, bad, clip_id, has_tracks, i64_or, range_param, str_param, track_param, tracks_required};

use super::more_util::{set_text, text};
use crate::{Engine, Result, cmd};
use serde_json::{Value, json};
use soundcraft_midi::{KeyScale, Note, Scale, Sequence, parse_pitch_class, pitch_class_name};
use soundcraft_model::{Clip, ClipContent, ClipId, EditState, Session, TrackId};
use soundcraft_time::{Samples, TICKS_PER_QUARTER};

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
        cmd!(
            "midi.fret_write",
            "Write Fret Note",
            [],
            None,
            "{clip, string: 1-6 (1 = high E, standard tuning), fret: 0-24, start_ticks? (default: the insertion point, which then moves on by the length; playback goes on where it is), length_ticks? (default: the grid), velocity?: 100}",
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
    if !tool.works_in(MidiEditorView::current(e.session())) {
        return Err(bad("midi.editor_tool", "the Erase tool does nothing in the Fretboard view: use Select or Draw there"));
    }
    if MidiEditorTool::current(e.session()) != tool {
        e.session_mut().edit.values.insert(TOOL_KEY.to_string(), f64::from(tool as u8));
    }
    Ok(json!({"tool": tool.id()}))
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
fn plays_on(e: &Engine) -> bool {
    use crate::TransportRequest as R;
    e.transport_requests.iter().fold(e.transport.playing, |playing, r| match r {
        R::Play | R::PlayFrom(_) | R::PlaySelection => true,
        R::Stop | R::Pause | R::ResetSession => false,
        R::TogglePlay => !playing,
        _ => playing,
    })
}

/// Write the note a fret plays into a MIDI clip. Without `start_ticks` the note goes at the
/// insertion point, which must be inside the clip, and the insertion point then moves on by the
/// note's length, so successive frets write a line of notes. While playing, only the insertion point
/// moves and playback goes on where it is; stopped, the transport goes with it. While recording, the
/// insertion point stays where it is, so only a write with `start_ticks` is taken then.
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
        // Also a Record still waiting in this pass: it starts the take before this write is done.
        if e.transport.recording || e.transport_requests.iter().any(|r| matches!(r, crate::TransportRequest::Record)) {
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
    let length = i64_or(p, "length_ticks", grid_ticks(s, base.saturating_add(start))).max(1);
    let velocity = i64_or(p, "velocity", 100);
    let added = note_add(e, &json!({"clip": id.0, "pitch": pitch, "start_ticks": start, "length_ticks": length, "velocity": velocity}))?;
    let mut reply = json!({"index": added["index"], "notes": added["notes"], "pitch": pitch, "name": scientific_note_name(pitch), "start_ticks": start, "length_ticks": length});
    if at_insertion {
        let playing = plays_on(e);
        let s = e.session_mut();
        let next = s.tempo.tick_to_samples(base.saturating_add(start).saturating_add(length), sr);
        s.edit.selection = soundcraft_time::Range::point(next);
        if !playing {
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
    s.key_signatures.iter().rev().find(|(t, _)| *t <= at).and_then(|(_, k)| KeyScale::parse(k))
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
        e.execute("event.add_key_change", &json!({"key": "my own key", "at": 48000})).unwrap();
        e.execute("event.add_key_change", &json!({"key": "Bb major", "at": 96000})).unwrap();
        let s = e.session();
        assert_eq!(session_key_at(s, 47999), Some(KeyScale::new(2, Scale::NaturalMinor)));
        assert_eq!(session_key_at(s, 48000), None, "unreadable key text is no key");
        assert_eq!(ScaleChoice::Follow.resolve(s, 96000), Some(KeyScale::new(10, Scale::Major)));
        assert_eq!(ScaleChoice::Off.resolve(s, 96000), None);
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
