//! Modal dialogs opened by menu-style invocations.

use crate::SoundApp;
use crate::controls::EditorUi as _;
use crate::theme::{Tokens, bold};
use craft_audio::EncodeFormat;
use craft_ui::contract::{Politeness, announce};
use egui::{Align2, vec2};
use serde_json::{Value, json};
use soundcraft_engine::Engine;
use soundcraft_engine::io::StripNames;
use soundcraft_model::{BitDepthSetting, BusId, Clip, ClipContent, ClipId, GroupId, Session, SourceId, TrackId};
use soundcraft_time::Samples;
use std::sync::Arc;

mod aaf_export;
mod audiosuite;
pub mod delete_playlists;
mod files;
pub mod memory_location;
mod strip_silence;

#[cfg(test)]
use audiosuite::SPEED_RAMP_CHOICES;
use audiosuite::audiosuite_window;
pub(crate) use audiosuite::title as audiosuite_title;
pub use files::{NotUnicode, ask_to_save, open_dropped_files, open_path, open_session_bytes, opens_session, run_or_ask, takes_path, unicode};
use files::{OPEN_PENDING, open_pending_session, path_dialog, templates_folder};
pub(crate) use files::{default_dir, opened};
use strip_silence::{AUTO_NAME_LABELS, STRIP_NAME_LABELS, StripRectangles, StripValues, auto_rename_action, strip_name_fields, strip_silence_action};
pub use strip_silence::{StripRects, strip_silence_rectangles};

pub mod new_tracks;
mod old_preset;
pub mod ops_windows;
pub mod plugin_crash;
pub mod position_forms;
pub(super) mod recent;
pub mod recovery;
mod rename_forms;
mod scroll_to_track;
pub mod send_new_track;
pub(crate) mod setup_forms;
pub mod spot;
mod value_forms;
use value_forms::HiddenWhen as _;

#[derive(Debug, Clone)]
pub enum Dialog {
    RelinkAudio {
        source: soundcraft_model::SourceId,
        name: String,
        path: String,
        confirmed: bool,
        error: String,
    },
    NewTracks(new_tracks::NewTracks),
    DuplicateTracks {
        tracks: Vec<TrackId>,
        playlists: bool,
        automation: bool,
        inserts: bool,
        sends: bool,
        groups: bool,
    },
    // A send's "new track...": the track the send will feed.
    SendToNewTrack(send_new_track::SendToNewTrack),
    // `template`: the path of a saved template to start from; empty for a blank (or demo) session.
    NewSession {
        name: String,
        sample_rate: u32,
        demo: bool,
        template: String,
    },
    TrackBounce(crate::track_bounce::Request),
    Bounce {
        path: String,
        format: EncodeFormat,
        bit_depth: String,
        sample_rate: u32,
        normalize: bool,
        dither: bool,
    },
    ClipGain {
        id: ClipId,
        pending_db: Option<f64>,
        last_live_db: Option<f32>,
        focus_slider: bool,
    },
    ScrollToTrack(scroll_to_track::ScrollToTrack),
    RenameTrack {
        id: TrackId,
        name: String,
    },
    SaveTrackPreset {
        track: TrackId,
        name: String,
        dir: std::path::PathBuf,
        confirm: bool, // once Save found a preset of that name
        error: Option<String>,
    },
    RenameClip {
        id: ClipId,
        name: String,
    },
    // The MIDI Editor's piano keys › Name…: the name of one key of a track; empty for none.
    NameKey {
        track: TrackId,
        key: u8,
        name: String,
    },
    BatchRenameTracks(Box<crate::batch_rename::BatchRename>),
    BatchRenameClips(Box<crate::batch_rename::BatchRename>),
    // A memory location: a new one OK adds (`id: None`), or an existing one to edit.
    MemoryLocation(Box<memory_location::Location>),
    // An Input or Output selector's Rename…: `bus` renames the bus called `old`, otherwise the output path.
    // `origin` is the selector it was opened from, which gets the focus back when it closes. `bus_id` is the bus a send's
    // menu picked: OK renames that bus by the name it has then, and the dialog closes if the bus is gone.
    RenamePath {
        bus: bool,
        bus_id: Option<BusId>,
        old: String,
        name: String,
        origin: egui::Id,
    },
    // Clip List › Clear: the clips and files `clip.clear` takes, the question that names what they bring down with them
    // (it is worded again when a command changes the session), and the question as the last pass drew it, which is
    // what a Remove in this pass answers. `plugins` are the plugins `message` names, by track and plugin: the question
    // names only the first few, so Remove compares these to know the plugins it detaches are the ones it asked about.
    ClearClips {
        clips: Vec<ClipId>,
        sources: Vec<SourceId>,
        message: String,
        shown: String,
        plugins: Vec<(TrackId, String)>,
    },
    // Options › Solo Mode › AFL or PFL with no AFL/PFL path: offers to open I/O Setup to choose one.
    AflPflPathPrompt,
    // Clip › Unloop…: the clips `clip.unloop` would take when it opened.
    Unloop {
        clips: Vec<ClipId>,
    },
    // Track › Delete: the tracks `track.delete` takes, their names when it opened, and the question that names them.
    DeleteTracks {
        tracks: Vec<TrackId>,
        names: Vec<String>,
        message: String,
    },
    // The end of a record pass started from the window held takes that would change an edit-locked clip: place them?
    // `held` is what was held when it opened, and `under` the edit-locked clips Place would cut then (id, start,
    // end): the question closes when either changes (another pass, Undo, a clip locked under a take).
    PlaceTakes {
        message: String,
        held: Vec<soundcraft_engine::io::HeldTake>,
        under: Vec<(ClipId, Samples, Samples)>,
    },
    // Track › Commit (`cmd`) of `tracks` that hold a plugin kept switched off after a crash, and the
    // question that names it.
    CommitWithout {
        cmd: String,
        tracks: Vec<TrackId>,
        names: Vec<String>,
        message: String,
    },
    // A track's playlist menu › Delete Unused…: the unused playlists of all tracks.
    DeletePlaylists {
        rows: Vec<delete_playlists::Row>,
    },
    PathPrompt {
        cmd: String,
        title: String,
        path: String,
        key: String,
    },
    Number {
        cmd: String,
        title: String,
        key: String,
        value: f64,
        suffix: String,
    },
    TempoChange {
        at: Samples,
        bpm: f64,
    }, // from double-clicking the tempo ruler
    /// A key change at `at`: a new one that replaces what is there (Event > Add Key Change), or with `edits` the one that
    /// is there (the Key ruler).
    KeyChange {
        at: Samples,
        key: soundcraft_engine::keys::Key,
        /// The key as its note was last chosen: switching the scale there and back keeps that spelling.
        picked: soundcraft_engine::keys::Key,
        edits: bool,
    },
    Spot(crate::spot::Spot),
    Fades {
        shape: String,
    },
    // Clip › Elastic Properties: the audio clips it is for and their ratio, None while they differ. `opened` is the ratio
    // it opened with, `refused` the last one the command turned down, with the reason.
    Elastic {
        clips: Vec<ClipId>,
        ratio: Option<f64>,
        opened: Option<f64>,
        refused: Option<(f64, String)>,
    },
    StripSilence {
        threshold: f64,
        min_ms: f64,
        pre_ms: f64,
        post_ms: f64,
    },
    // Strip Silence › Rename: `strip` holds the Strip Silence values to return to.
    StripSilenceRename {
        strip: [f64; 4],
        names: StripNames,
    },
    // Clip List › Auto Rename: the names that editing gives the clips it separates from `clips`.
    AutoRename {
        clips: Vec<ClipId>,
        names: StripNames,
    },
    // `id: None` creates (Track › Group…); `id: Some` modifies that group (Groups list › Modify Group…).
    // `attributes` has one flag per `GROUP_ATTRIBUTES` entry; `attributes_were` is what the group
    // linked when the dialog opened, so a Modify that leaves them alone keeps names this build
    // doesn't know.
    Group {
        id: Option<GroupId>,
        name: String,
        edit: bool,
        mix: bool,
        members: Vec<(u64, String, bool)>,
        attributes: Vec<bool>,
        attributes_were: Vec<bool>,
    },
    Session {
        frame_rate: String,
        bit_depth: String,
    },
    MidiInputFilter {
        mode: String,
        kinds: [bool; 8],
        opened: (&'static str, [bool; 8]),
        document_epoch: u64,
    },
    // Setup › Current Timecode Position…, Current Feet+Frames Position… and Video Sync Offset….
    Position(position_forms::PositionForm),
    // Clip › Loop…
    Loop(LoopFields),
    ScoreSetup {
        title: String,
        composer: String,
        bars_per_system: u32,
        show_track_names: bool,
    },
    SaveChanges {
        then: (String, Value),
    },
    AafExport(aaf_export::AafExport),
    AafExported(aaf_export::AafExported),
    /// `load`ed a track preset too old to describe its audio: whether to use what this session has under its ids.
    OldPreset {
        load: (String, Value),
        sounds: Vec<old_preset::Sound>,
    },
    /// `save` would replace what something else wrote to the session's file since it was opened or saved here.
    FileChanged {
        save: (String, Value),
    },
}

impl Dialog {
    /// A floating window: it can be moved, stays open after its actions, and leaves the keyboard
    /// shortcuts working (Strip Silence). Every other dialog is modal and centred.
    pub fn floats(&self) -> bool {
        matches!(self, Dialog::StripSilence { .. })
    }

    /// One whose answer replaces or closes the session: New Session, the Open prompt and the
    /// question about unsaved changes.
    pub fn replaces_session(&self) -> bool {
        match self {
            Dialog::NewSession { .. } | Dialog::SaveChanges { .. } => true,
            Dialog::PathPrompt { cmd, .. } => cmd == "session.open",
            _ => false,
        }
    }

    /// A modal window drawn by [`show`], which keeps the keyboard focus inside it (see `modal`). Strip Silence floats,
    /// Clip Gain is egui's own modal, Rename Bus and Rename Output leave the path selectors' menus usable and give the
    /// focus back themselves, and the shared forms look after their own focus.
    fn keeps_focus(&self) -> bool {
        !self.floats()
            && !matches!(self, Dialog::ClipGain { .. } | Dialog::RenamePath { .. })
            && !value_forms::handles(self)
            && !setup_forms::handles(self)
    }
}

/// Whether an Enter this pass is the floating window's, judged after the other panels' widgets
/// handled it: no control outside the window had the focus, the focus has not moved since the
/// shortcuts ran except into the window, and no click this pass landed outside it. A click into
/// another panel's text field with an Enter in the same pass gives the field the focus and takes
/// it back again (Enter ends the edit), so only the click shows whose Enter it was. When in doubt
/// the window does nothing: its default action removes audio.
/// Whether the keyboard focus is on one of the floating dialog's own controls.
fn focus_in_floating_window(app: &SoundApp, ctx: &egui::Context) -> bool {
    let Some(layer) = app.dialogs.floating_layer else { return false };
    ctx.memory(|m| m.focused()).and_then(|id| ctx.read_response(id)).is_some_and(|r| r.layer_id == layer)
}

fn floating_window_owns_enter(app: &SoundApp, ctx: &egui::Context) -> bool {
    let Some(layer) = app.dialogs.floating_layer else { return false };
    if app.dialogs.focus_elsewhere {
        return false;
    }
    let focused = ctx.memory(|m| m.focused());
    let in_window = focus_in_floating_window(app, ctx);
    if !in_window && focused != app.dialogs.focus_before {
        return false;
    }
    // A press or a release: the press of a click may have been taken by the widget it landed on
    // by now, and its release still says where the click ended.
    let clicked_at: Vec<egui::Pos2> = ctx.input(|i| {
        let events = i.events.iter().filter_map(|e| if let egui::Event::PointerButton { pos, .. } = e { Some(*pos) } else { None });
        events.chain(i.pointer.any_pressed().then(|| i.pointer.press_origin()).flatten()).collect()
    });
    clicked_at.into_iter().all(|pos| ctx.layer_id_at(pos) == Some(layer))
}

/// The Clip Looping dialog's fields. `length` is typed in `format`, measured from `start` (the
/// first selected clip's). `filled` is the text the field opened with and the exact length it
/// stands for. `fit` stretches the clip to a whole number of beats first, so the copies land on
/// the tempo grid.
#[derive(Debug, Clone)]
pub struct LoopFields {
    pub by: LoopBy,
    pub count: u32,
    pub length: String,
    pub format: soundcraft_time::TimeFormat,
    pub start: Samples,
    pub filled: (String, Samples),
    pub fit: bool,
}

/// The Clip Looping dialog's choice of how far a clip is looped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoopBy {
    /// Number of Loops.
    Count,
    /// Loop Length.
    Length,
    /// Loop Until End of Session or Next Clip.
    Fill,
}

pub(crate) const MIDI_FILTER_CHOICES: [(&str, &str); 8] = [
    ("notes", "Notes"),
    ("pitch_bend", "Pitch Bend"),
    ("mono_aftertouch", "Mono Aftertouch"),
    ("poly_aftertouch", "Poly Aftertouch"),
    ("program", "Program Change"),
    ("cc", "Control Change"),
    ("sysex", "System Exclusive"),
    ("realtime", "System Realtime"),
];

/// Open the dialog for command `id` from a click in a window. A command that must wait for the take being recorded
/// opens none: it is run so the engine refuses it, and the status line says why. False when no dialog opened.
pub(crate) fn open_or_refuse(app: &mut SoundApp, id: &str) -> bool {
    if app.engine.blocked_while_recording(id) {
        let _ = app.run(id, json!({}));
        return false;
    }
    app.dialogs.open_for_command(&app.engine, id)
}

/// The mode and checkboxes shown for the current recording policy, including legacy per-kind edits.
fn midi_filter_selection(s: &Session) -> (&'static str, [bool; 8]) {
    let filtered = MIDI_FILTER_CHOICES.map(|(key, _)| s.edit.flag(&format!("midi.filter.{key}")));
    if s.edit.flag("midi.filter.only") {
        ("only", filtered.map(|blocked| !blocked))
    } else if s.edit.flag("midi.filter.all") {
        ("all", filtered)
    } else if s.edit.flag("midi.filter.mode.all_except") || filtered.contains(&true) {
        ("all_except", filtered)
    } else {
        ("all", filtered)
    }
}

#[derive(Default)]
pub struct Dialogs {
    pub open: Option<Dialog>,
    /// Runs once the session has been saved from `SaveChanges`.
    after_save: Option<(String, Value)>,
    /// Import Audio's choice to link its file instead of copying it.
    link_audio: bool,
    /// The bit depth Export Clips as Files writes.
    pub clip_bit_depth: String,
    /// The Media Folder Import Audio copies its file to, instead of into the session.
    import_folder: Option<std::path::PathBuf>,
    /// A session the browser read while the open one had changes, waiting for `SaveChanges`.
    pending_session: Option<(String, Vec<u8>)>,
    /// How many Save Changes decisions ended without their action done: canceled, a Save that
    /// left the session unsaved, or the action itself failing.
    save_declined: u64,
    /// The naming scheme Strip Silence gives the clips it leaves, kept from one use to the next.
    pub strip_names: StripNames,
    /// The values Strip Silence last had, which it opens with next time.
    strip_values: StripValues,
    /// The Strip Silence rectangles the Edit window draws while Strip Silence is open.
    strip_rectangles: StripRectangles,
    /// True while a dialog was drawn on the previous frame.
    shown: bool,
    /// Existing Bounce destination announced on the previous frame, if any.
    bounce_replace_announced: Option<std::path::PathBuf>,
    /// The control that opened the dialog, which takes the keyboard focus back when it closes.
    return_focus: Option<egui::Id>,
    /// The widget that had the keyboard focus before the first dialog opened; it gets it back when the last closes, if
    /// no `return_focus` was named and it is still there.
    focused_at_open: Option<egui::Id>,
    /// The group an open Create Group dialog copies: its OK makes the copy, with the group's other settings.
    duplicate_of: Option<GroupId>,
    /// The reason a ratio was refused, as Elastic Properties put it on the status line (see [`forget_refusal`]).
    refusal: Option<String>,
    /// The layer of the floating window drawn last frame, so the shortcuts can tell its own
    /// controls from the rest of the app's.
    pub(crate) floating_layer: Option<egui::LayerId>,
    /// Set by the shortcuts, before any widget runs, when a control outside the floating window
    /// has the focus: an Enter this pass is that control's (a panel's text field gives the focus
    /// up on Enter and leaves the key), never the window's default action.
    pub(crate) focus_elsewhere: bool,
    /// The focused widget when the shortcuts ran, before any widget handled this pass's input, so
    /// the floating window can tell whether the focus moved since.
    pub(crate) focus_before: Option<egui::Id>,
    /// The setup or memory-location form open on the app's dialog host, while `open` is one.
    hosted: Option<setup_forms::Hosted>,
    /// A setup form whose held Create its command turned down, kept held until the host has drawn it once more with
    /// Enter up.
    turned_down: Option<craft_ui::dialog::DialogId>,
    /// Set once the hosted form closes on the host (a client's OK or Cancel), which can be before the app's next pass.
    hosted_closed: setup_forms::Closed,
    /// The position form whose value its command refused, with the reason as the status line says it, which goes with
    /// the form.
    refused: Option<(setup_forms::Hosted, String)>,
    /// The forms closed on the dialog host whose results are still to be taken.
    closing: Vec<craft_ui::dialog::DialogId>,
    /// The open dialog was set again in the place of the hosted form while that form was still open, so the form stays
    /// as it is and an answer a host client gives it before the next pass is for the form still shown.
    in_place: bool,
    /// A record pass asked for the Place Take question and it has not opened yet, or another dialog replaced it.
    place_takes_due: bool,
    /// How many times the open session was replaced or its history moved (Undo/Redo), each of which can give a track's or
    /// clip's id to another one: a rename form is for its track or clips as they were, so the same ids afterwards open a
    /// form of their own rather than the old one with its draft, and an answer the old form had is not applied to them.
    ids_epoch: u64,
    /// The current document's epoch, supplied by the app when it replaces the session.
    document_epoch: u64,
    /// The user's session templates folder (native apps set it): New Session lists the templates in it, and Save As
    /// Template starts there.
    pub template_dir: Option<std::path::PathBuf>,
    /// The folders in force when New Session opened, which its template list keeps to: `Some(None)` when it opened
    /// unconfined, `None` when it did not open through [`Dialogs::open_for_command`].
    template_roots: Option<Option<std::sync::Arc<soundcraft_engine::file_access::AutomationRoots>>>,
}

impl Dialogs {
    /// Returns the stable UI identifier of the currently open dialog.
    pub fn open_name(&self) -> Option<&'static str> {
        self.open.as_ref().map(|d| match d {
            Dialog::RelinkAudio { .. } => "relink_audio",
            Dialog::NewTracks(_) => "new_tracks",
            Dialog::DuplicateTracks { .. } => "duplicate_tracks",
            Dialog::SendToNewTrack(_) => "send_new_track",
            Dialog::NewSession { .. } => "new_session",
            Dialog::TrackBounce(_) => "track_bounce",
            Dialog::Bounce { .. } => "bounce",
            Dialog::ClipGain { .. } => "clip_gain",
            Dialog::ScrollToTrack(_) => "scroll_to_track",
            Dialog::RenameTrack { .. } => "rename_track",
            Dialog::SaveTrackPreset { .. } => "save_track_preset",
            Dialog::BatchRenameTracks(d) | Dialog::BatchRenameClips(d) => d.id(),
            Dialog::RenameClip { .. } => "rename_clip",
            Dialog::NameKey { .. } => "name_key",
            Dialog::MemoryLocation(l) if l.id.is_none() => "new_memory_location",
            Dialog::MemoryLocation(_) => "edit_memory_location",
            Dialog::RenamePath { .. } => "rename_path",
            Dialog::ClearClips { .. } => "clear_clips",
            Dialog::Unloop { .. } => "unloop",
            Dialog::AflPflPathPrompt => "afl_pfl_path_prompt",
            Dialog::DeleteTracks { .. } => "delete_tracks",
            Dialog::PlaceTakes { .. } => "place_takes",
            Dialog::CommitWithout { .. } => "commit_without",
            Dialog::DeletePlaylists { .. } => "delete_unused_playlists",
            Dialog::PathPrompt { .. } => "path",
            Dialog::AafExport(_) => "aaf_export",
            Dialog::AafExported(_) => "aaf_exported",
            Dialog::Number { .. } => "number",
            Dialog::TempoChange { .. } => "tempo_change",
            Dialog::KeyChange { .. } => "key_change",
            Dialog::Spot(_) => "spot",
            Dialog::Fades { .. } => "fades",
            Dialog::Elastic { .. } => "elastic_properties",
            Dialog::StripSilence { .. } => "strip_silence",
            Dialog::StripSilenceRename { .. } => "strip_silence_rename",
            Dialog::AutoRename { .. } => "auto_rename",
            Dialog::Group { id: None, .. } => "group",
            Dialog::Group { id: Some(_), .. } => "modify_group",
            Dialog::Session { .. } => "session",
            Dialog::MidiInputFilter { .. } => "midi_input_filter",
            Dialog::Position(p) => p.name(),
            Dialog::Loop(_) => "clip_looping",
            Dialog::ScoreSetup { .. } => "score_setup",
            Dialog::SaveChanges { .. } => "save_changes",
            Dialog::FileChanged { .. } => "file_changed",
            Dialog::OldPreset { .. } => "old_preset",
        })
    }

    /// Whether a Save Changes question waits for its answer: the question itself, or the Save As
    /// its Save opened for an untitled session. The action it carries on with hasn't run yet.
    pub fn deciding_save(&self) -> bool {
        matches!(self.open, Some(Dialog::SaveChanges { .. })) || (self.after_save.is_some() && self.open.is_some())
    }

    /// How many Save Changes decisions ended without the action they carried done (Cancel,
    /// Escape, a Save that failed, or the action failing). A caller that queued work behind a question compares it
    /// with the value it saw when the question was asked.
    pub fn save_declined(&self) -> u64 {
        self.save_declined
    }

    /// Whether a worker thread is finding Strip Silence rectangles.
    pub fn strip_scan_running(&self) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.strip_rectangles.running.is_some()
        }
        #[cfg(target_arch = "wasm32")]
        {
            false
        }
    }

    /// The open session was replaced: closes a dialog that holds track, clip, source, marker or group ids, since the new
    /// session can reuse those ids for other objects, one that holds a key change or a reading of the old session,
    /// or a File Changed question whose saved command and path belong to the old session.
    pub(crate) fn session_replaced(&mut self, document_epoch: u64) {
        self.document_epoch = document_epoch;
        self.ids_epoch = self.ids_epoch.wrapping_add(1);
        self.place_takes_due = false;
        if matches!(self.open, Some(Dialog::FileChanged { .. })) && self.after_save.take().is_some() {
            self.save_declined += 1;
        }
        if matches!(
            self.open,
            Some(
                Dialog::RelinkAudio { .. }
                    | Dialog::ClipGain { .. }
                    | Dialog::DuplicateTracks { .. }
                    | Dialog::RenameTrack { .. }
                    | Dialog::SaveTrackPreset { .. }
                    | Dialog::BatchRenameTracks(_)
                    | Dialog::BatchRenameClips(_)
                    | Dialog::RenameClip { .. }
                    | Dialog::NameKey { .. }
                    | Dialog::MemoryLocation(_)
                    | Dialog::RenamePath { .. }
                    | Dialog::ClearClips { .. }
                    | Dialog::Unloop { .. }
                    | Dialog::AflPflPathPrompt
                    | Dialog::DeleteTracks { .. }
                    | Dialog::PlaceTakes { .. }
                    | Dialog::CommitWithout { .. }
                    | Dialog::DeletePlaylists { .. }
                    | Dialog::AutoRename { .. }
                    | Dialog::Elastic { .. }
                    | Dialog::Spot(_)
                    | Dialog::Group { .. }
                    | Dialog::MidiInputFilter { .. }
                    | Dialog::KeyChange { .. }
                    | Dialog::Position(_)
                    | Dialog::ScrollToTrack(_)
                    | Dialog::SendToNewTrack(_)
                    | Dialog::FileChanged { .. }
                    | Dialog::OldPreset { .. }
            )
        ) {
            self.open = None;
        }
    }

    pub(crate) fn batch_rename_open(&self) -> bool {
        matches!(self.open, Some(Dialog::BatchRenameTracks(_) | Dialog::BatchRenameClips(_)))
    }

    pub(crate) fn open_clip_gain(&mut self, session: &Session, id: ClipId) {
        if audio_clip(session, id).is_some() {
            self.set(Dialog::ClipGain { id, pending_db: None, last_live_db: None, focus_slider: true });
        }
    }

    pub fn open_rename_track(&mut self, id: TrackId, name: &str) {
        self.set(Dialog::RenameTrack { id, name: name.to_string() });
    }

    /// Snapshot the targets so a selection change while the dialog is open cannot redirect it.
    pub(crate) fn open_duplicate_tracks(&mut self, e: &Engine, tracks: Vec<TrackId>) -> bool {
        if tracks.is_empty() || tracks.iter().any(|id| e.session().track(*id).is_none()) {
            return false;
        }
        self.set(Dialog::DuplicateTracks { tracks, playlists: true, automation: true, inserts: true, sends: true, groups: false });
        true
    }

    pub fn open_rename_clip(&mut self, id: ClipId, name: &str) {
        self.set(Dialog::RenameClip { id, name: name.to_string() });
    }

    pub(crate) fn open_name_key(&mut self, track: TrackId, key: u8, name: &str) {
        self.set(Dialog::NameKey { track, key, name: name.to_string() });
    }

    /// Rename… on the Input or Output selector `origin`: renames the bus (`bus`) or output path called `old`.
    pub fn open_rename_path(&mut self, bus: bool, old: &str, origin: egui::Id) {
        self.set(Dialog::RenamePath { bus, bus_id: None, old: old.to_string(), name: old.to_string(), origin });
    }

    /// Rename… on a send's menu: renames bus `id`, called `old`, however it is called when OK is pressed.
    pub fn open_rename_bus(&mut self, id: BusId, old: &str, origin: egui::Id) {
        self.set(Dialog::RenamePath { bus: true, bus_id: Some(id), old: old.to_string(), name: old.to_string(), origin });
    }

    /// The selector the open Rename… on a path was opened from.
    pub(crate) fn rename_path_origin(&self) -> Option<egui::Id> {
        match &self.open {
            Some(Dialog::RenamePath { origin, .. }) => Some(*origin),
            _ => None,
        }
    }

    /// The memory-location dialog for a new location of `kind`, at `at` (or where `markers.add` would put it) on
    /// marker ruler `ruler`. Nothing is added until OK.
    pub fn open_new_marker(&mut self, e: &Engine, kind: soundcraft_model::MarkerKind, at: Option<Samples>, ruler: u8) {
        self.set(Dialog::MemoryLocation(Box::new(memory_location::Location::new(e, kind, at, ruler))));
    }

    /// The memory-location dialog for the existing location `id`. False when it is gone.
    pub fn open_edit_marker(&mut self, e: &Engine, id: soundcraft_model::MarkerId) -> bool {
        let Some(d) = memory_location::Location::edit(e.session(), id) else { return false };
        self.set(Dialog::MemoryLocation(Box::new(d)));
        true
    }

    /// The Key Change dialog the Key ruler opens for `at`, filled in with the key in force there. OK edits the change at
    /// `at`, or adds one when none is there.
    pub(crate) fn open_key_change(&mut self, e: &Engine, at: Samples) {
        let edits = e.session().key_signatures.iter().any(|(t, _)| *t == at);
        self.open_key_change_as(e, at, edits);
    }

    /// The Key Change dialog Event > Add Key Change opens for `at`. OK always adds: the key it picks replaces what the
    /// position holds, also when a change there is gone by then.
    pub(crate) fn open_add_key_change(&mut self, e: &Engine, at: Samples) {
        self.open_key_change_as(e, at, false);
    }

    fn open_key_change_as(&mut self, e: &Engine, at: Samples, edits: bool) {
        let key = crate::edit_window::key_at(e.session(), at);
        self.set(Dialog::KeyChange { at, key, picked: key, edits });
    }

    /// Groups list › Modify Group…: the creation dialog, pre-filled from an existing group. False
    /// when the group is gone (deleted between the click and the menu).
    pub fn open_modify_group(&mut self, e: &Engine, id: GroupId) -> bool {
        let s = e.session();
        let Some(g) = s.group(id) else { return false };
        let members = s.tracks.iter().map(|t| (t.id.0, t.name.clone(), g.members.contains(&t.id))).collect();
        let attributes = attribute_flags(&g.attributes);
        self.set(Dialog::Group {
            id: Some(id),
            name: g.name.clone(),
            edit: g.edit,
            mix: g.mix,
            members,
            attributes_were: attributes.clone(),
            attributes,
        });
        true
    }

    /// Create Group, with `tracks` already in the group: Cmd+G and the Groups list's New Group button pass the
    /// selection, a track name's Group… the tracks it acts on.
    pub fn open_group(&mut self, e: &Engine, tracks: &[TrackId]) {
        let s = e.session();
        let members = s.tracks.iter().map(|t| (t.id.0, t.name.clone(), tracks.contains(&t.id))).collect();
        let attributes = attribute_flags(soundcraft_engine::cmd::DEFAULT_GROUP_ATTRIBUTES);
        self.set(Dialog::Group {
            id: None,
            name: format!("Group {}", s.groups.len() + 1),
            edit: true,
            mix: true,
            members,
            attributes_were: attributes.clone(),
            attributes,
        });
    }

    /// Clip List › Clear: confirm before clips and files leave the session. False when there is nothing to clear.
    pub fn open_clear(&mut self, e: &Engine, clips: Vec<ClipId>, sources: Vec<SourceId>) -> bool {
        let Some(message) = clear_message(e.session(), &clips, &sources) else { return false };
        let plugins = clear_plugins(e.session(), &sources);
        self.set(Dialog::ClearClips { clips, sources, shown: message.clone(), message, plugins });
        true
    }

    /// Track › Delete: confirm before tracks leave the session. False when none of `tracks` is in it.
    pub fn open_delete_tracks(&mut self, e: &Engine, tracks: Vec<TrackId>) -> bool {
        let Some(message) = delete_tracks_message(e.session(), &tracks) else { return false };
        let names = tracks.iter().map(|id| e.session().track(*id).map_or_else(String::new, |t| t.name.clone())).collect();
        self.set(Dialog::DeleteTracks { tracks, names, message });
        true
    }

    /// A record pass held takes that would change an edit-locked clip: the question is due. It opens once no other
    /// dialog is open ([`Self::open_due_place_takes`]), so it never closes one.
    pub(crate) fn ask_place_takes(&mut self) {
        self.place_takes_due = true;
    }

    /// A record pass ended without a question to ask (it held nothing, or it did not choose to ask): an earlier pass's
    /// question that is still waiting for another dialog to close is not due any more.
    pub(crate) fn no_place_takes_due(&mut self) {
        self.place_takes_due = false;
    }

    /// Whether the Place Take question is due and waits for its turn.
    #[cfg(test)]
    pub(crate) fn place_takes_waiting(&self) -> bool {
        self.place_takes_due
    }

    /// Open the due Place Take question when no dialog is open. It is dropped when nothing is left to ask about.
    fn open_due_place_takes(&mut self, e: &Engine) {
        if self.open.is_none() && std::mem::take(&mut self.place_takes_due) {
            self.open_place_takes(e);
        }
    }

    /// A record pass held takes that would change an edit-locked clip: ask whether to place them, naming the
    /// edit-locked clips. False when no take is held, or no edit-locked clip is under one any more.
    pub fn open_place_takes(&mut self, e: &Engine) -> bool {
        let Some(message) = place_takes_message(e) else { return false };
        let held = e.locked_takes.held.clone();
        let under = soundcraft_engine::io::edit_locked_under_held(e.session(), &held);
        self.set(Dialog::PlaceTakes { message, held, under });
        true
    }

    /// Track › Commit (`cmd`): asks first when `tracks` hold a plugin kept switched off after a crash,
    /// whose sound the new track would miss. False when there is nothing to ask.
    pub fn open_commit(&mut self, e: &Engine, cmd: &str, tracks: Vec<TrackId>) -> bool {
        let Some(message) = commit_without_message(e, &tracks) else { return false };
        let names = tracks.iter().map(|id| e.session().track(*id).map_or_else(String::new, |t| t.name.clone())).collect();
        self.set(Dialog::CommitWithout { cmd: cmd.into(), tracks, names, message });
        true
    }

    /// Undo or Redo ran. They roll the session's id counter back, so a track, clip or group made afterwards can take the
    /// id of one an open Delete Track, Clear or older preset question, rename form or group dialog (Create, Modify or Duplicate)
    /// names: close it rather than let it delete, remove, rename or change the wrong one, and drop an OK a host client
    /// gave the rename form before this pass, which would otherwise still be applied.
    pub(crate) fn history_moved(&mut self) {
        self.ids_epoch = self.ids_epoch.wrapping_add(1);
        if matches!(
            self.open,
            Some(
                Dialog::RelinkAudio { .. }
                    | Dialog::DeleteTracks { .. }
                    | Dialog::DuplicateTracks { .. }
                    | Dialog::CommitWithout { .. }
                    | Dialog::ClearClips { .. }
                    | Dialog::DeletePlaylists { .. }
                    | Dialog::Group { .. }
                    | Dialog::ScrollToTrack(_)
                    | Dialog::RenameTrack { .. }
                    | Dialog::SaveTrackPreset { .. }
                    | Dialog::RenameClip { .. }
                    | Dialog::NameKey { .. }
                    | Dialog::ClipGain { .. }
                    | Dialog::AutoRename { .. }
                    | Dialog::Elastic { .. }
                    | Dialog::OldPreset { .. }
            )
        ) {
            self.open = None;
            self.duplicate_of = None;
        }
    }

    /// Opens `d` in place of any open dialog. Its first frame clears the keyboard focus and ignores Enter, as for a
    /// dialog opened when none was open. A Place Take question it replaces is due again, after `d`.
    pub(crate) fn set(&mut self, d: Dialog) {
        if matches!(self.open, Some(Dialog::PlaceTakes { .. })) && !matches!(d, Dialog::PlaceTakes { .. }) {
            self.place_takes_due = true;
        }
        self.in_place = setup_forms::stays_open(self.hosted, &self.hosted_closed, &d, self.ids_epoch);
        self.open = Some(d);
        self.shown = false;
        self.duplicate_of = None;
    }

    /// Remembers the widget that has the keyboard focus as `d` opens, unless `d` took the place of a dialog that did.
    fn remember_focus(&mut self, ctx: &egui::Context, d: &Dialog) {
        if d.keeps_focus() && self.focused_at_open.is_none() {
            self.focused_at_open = ctx.memory(|m| m.focused());
        }
    }

    /// Gives the keyboard focus back to `opener` once the open dialog closes, so a keyboard user carries on from the
    /// control they started at.
    pub(crate) fn return_focus_to(&mut self, opener: egui::Id) {
        if self.open.is_some() {
            self.return_focus = Some(opener);
        }
    }

    /// Groups list › Duplicate…: Create Group, filled in from group `source` (its tracks, linking and a free name).
    /// Nothing is made until OK, which copies the group with these values and its other settings. False when the
    /// group is gone.
    pub fn open_duplicate_group(&mut self, e: &Engine, source: GroupId) -> bool {
        let s = e.session();
        let Some(g) = s.group(source) else { return false };
        let members = s.tracks.iter().map(|t| (t.id.0, t.name.clone(), g.members.contains(&t.id))).collect();
        let name = soundcraft_engine::cmd::duplicate_group_name(s, &g.name);
        let attributes = attribute_flags(&g.attributes);
        self.set(Dialog::Group { id: None, name, edit: g.edit, mix: g.mix, members, attributes_were: attributes.clone(), attributes });
        self.duplicate_of = Some(source);
        true
    }

    /// After a command changed the session: an open memory-location dialog checks its values against the session as it is
    /// now, so a host client's OK right after that command (freeing a number, say) is not held off by the last pass. An
    /// open Clear question words itself again, so the clips and plugins it names are the ones Remove takes now (a track
    /// duplicated meanwhile brings a plugin that plays the same file). Clips and files a command took away leave its
    /// lists, so Remove sends only ids that are still there, and the question closes when none is left. The plugins the
    /// question was asked about change only with its words, so a command that puts other plugins under the same words
    /// still makes Remove ask again. Elastic Properties closes when a clip it is for is gone, as OK would pass over that
    /// one without a word; with all of them there, it takes a refused ratio again: they may have room for it now.
    pub(crate) fn session_changed(&mut self, s: &Session) {
        match &mut self.open {
            Some(Dialog::MemoryLocation(l)) => l.recheck(s),
            Some(Dialog::ClearClips { clips, sources, message, plugins, .. }) => {
                let (live_clips, live_sources) = clear_targets(s, clips, sources);
                match clear_message(s, &live_clips, &live_sources) {
                    Some(now) => {
                        // Words that stay the same keep the plugins they were asked about: other plugins under the
                        // same words (the question names only the first few) are still a changed question, and
                        // Remove refuses it.
                        if now != *message {
                            *plugins = clear_plugins(s, &live_sources);
                        }
                        (*clips, *sources, *message) = (live_clips, live_sources, now);
                    }
                    None => {
                        self.open = None;
                        self.duplicate_of = None;
                    }
                }
            }
            Some(Dialog::Elastic { clips, refused, .. }) => {
                *refused = None;
                if clips.iter().any(|id| audio_clip(s, *id).is_none()) {
                    self.open = None;
                }
            }
            _ => {}
        }
    }

    /// Clip List › Auto Rename: the clips' naming scheme, filled in from the first clip's. False
    /// when none of the clips is in the session.
    pub fn open_auto_rename(&mut self, e: &Engine, clips: Vec<ClipId>) -> bool {
        let s = e.session();
        let Some((_, first)) = clips.iter().find_map(|id| s.find_clip(*id)) else { return false };
        let names = first.auto_name.and_then(|k| s.auto_names.get(&k)).map_or_else(StripNames::default, StripNames::from);
        self.set(Dialog::AutoRename { clips, names });
        true
    }

    /// Open Batch Rename Clips for these clips; false when none of them is on a track.
    pub(crate) fn open_batch_rename_clips(&mut self, e: &Engine, clips: &[ClipId]) -> bool {
        let Some(dialog) = crate::batch_rename::BatchRename::for_clips(e, clips) else { return false };
        self.after_save = None;
        self.set(Dialog::BatchRenameClips(Box::new(dialog)));
        true
    }

    /// Clip › Elastic Properties for the audio clips among the selected ones, filled in with their ratio when they share
    /// one. False when there is no audio clip.
    fn open_elastic(&mut self, e: &Engine) -> bool {
        let ids = e.target_clips();
        let (clips, ratios): (Vec<_>, Vec<_>) =
            ids.into_iter().filter_map(|id| Some((id, soundcraft_engine::cmd::elastic_ratio(e.session(), id)?))).unzip();
        let Some(&first) = ratios.first() else { return false };
        let ratio = ratios.iter().all(|r| (r - first).abs() < 1e-9).then_some(first);
        self.set(Dialog::Elastic { clips, ratio, opened: ratio, refused: None });
        true
    }

    /// Whether the save that is asked for is the one before quitting.
    pub(crate) fn saves_to_quit(&self) -> bool {
        self.after_save.as_ref().is_some_and(|(id, _)| id == "app.quit")
    }

    /// Closes the question about saving that `id` waits for, and lets go of `id`.
    pub(crate) fn drop_question(&mut self, id: &str) {
        if matches!(&self.open, Some(Dialog::SaveChanges { then }) if then.0 == id) {
            self.open = None;
        }
        self.after_save.take_if(|(then, _)| then == id);
    }

    /// Drops what was to follow a save chosen in `SaveChanges`; whether there was anything.
    pub(crate) fn stay_after_save(&mut self) -> bool {
        self.after_save.take().is_some()
    }

    /// Open the dialog for a command; false when it opens none: the command has no dialog, or nothing to show in it, or
    /// must wait for the take being recorded (running it then says why). A pending Save-then-continue action is then left
    /// in place.
    pub fn open_for_command(&mut self, e: &Engine, id: &str) -> bool {
        if e.blocked_while_recording(id) {
            return false;
        }
        let pending = self.after_save.take();
        let opened = self.open_command_dialog(e, id);
        if !opened {
            self.after_save = pending;
        }
        opened
    }

    fn open_command_dialog(&mut self, e: &Engine, id: &str) -> bool {
        // Unloop with no looped clip opens nothing.
        let unloop_clips = if id == "clip.unloop" { e.target_clips() } else { Vec::new() };
        if id == "clip.unloop" && !unloop_clips.iter().any(|&c| soundcraft_engine::cmd::is_looped(e.session(), c)) {
            return false;
        }
        if id == "track.batch_rename" {
            let Some(dialog) = crate::batch_rename::BatchRename::new(e) else { return false };
            self.set(Dialog::BatchRenameTracks(Box::new(dialog)));
            return true;
        }
        if id == "clip.batch_rename" {
            return self.open_batch_rename_clips(e, &e.target_clips());
        }
        let mut home = default_dir();
        // Save As Template starts in the templates folder New Session lists, made the first time it is needed.
        if id == "session.save_template"
            && let Some(dir) = self.template_dir.as_deref().and_then(templates_folder)
        {
            home = dir;
        }
        let name = e.session().name.clone();
        let d = match id {
            "clip.clear" => {
                let ed = &e.session().edit;
                return self.open_clear(e, ed.selected_clips.clone(), ed.selected_sources.clone());
            }
            "clip.unloop" => Dialog::Unloop { clips: unloop_clips },
            "track.duplicate" => return self.open_duplicate_tracks(e, e.target_tracks()),
            "file.export_aaf" => Dialog::AafExport(aaf_export::AafExport::new(e, &home)),
            "track.delete" => return self.open_delete_tracks(e, e.target_tracks()),
            "track.commit" => return self.open_commit(e, id, e.target_tracks()),
            // The command says why there is nothing to scroll to.
            "track.scroll_to" if e.session().tracks.is_empty() => return false,
            "track.scroll_to" => Dialog::ScrollToTrack(scroll_to_track::ScrollToTrack::new(e.session())),
            "track.playlist_delete_unused" => return self.open_delete_playlists(e, &e.target_tracks()),
            "markers.add" => Dialog::MemoryLocation(Box::new(memory_location::Location::new(e, soundcraft_model::MarkerKind::Marker, None, 1))),
            "track.new" => Dialog::NewTracks(new_tracks::NewTracks::default()),
            "session.new" => {
                self.template_roots = Some(soundcraft_engine::file_access::current());
                Dialog::NewSession { name: "Untitled".into(), sample_rate: 48_000, demo: false, template: String::new() }
            }
            "track.bounce" => Dialog::TrackBounce(crate::track_bounce::Request::new(e, e.session().edit.selected_tracks.clone(), &home)),
            "file.bounce_mix" => {
                let dir = e
                    .path
                    .as_deref()
                    .and_then(|p| std::path::Path::new(p).parent())
                    .filter(|d| !d.as_os_str().is_empty())
                    .map_or(home.clone(), |d| d.display().to_string());
                Dialog::Bounce {
                    path: format!("{dir}/{name} Bounce.wav"),
                    format: EncodeFormat::Wav,
                    bit_depth: "24".into(),
                    sample_rate: e.session().sample_rate.hz(),
                    normalize: false,
                    dither: false,
                }
            }
            "file.import_audio" => {
                (self.link_audio, self.import_folder) = (false, None);
                Dialog::PathPrompt { cmd: id.into(), title: "Import Audio".into(), path: home, key: "path".into() }
            }
            "file.import_midi" => Dialog::PathPrompt { cmd: id.into(), title: "Import MIDI".into(), path: home, key: "path".into() },
            "session.open" => Dialog::PathPrompt { cmd: id.into(), title: "Open Session".into(), path: home, key: "path".into() },
            "session.save" if save_finds_changes(e, id, &json!({})) => Dialog::FileChanged { save: (id.into(), json!({})) },
            "session.save" if e.path.is_some() => return false,
            "session.save" | "session.save_as" | "session.save_copy" => Dialog::PathPrompt {
                cmd: if id == "session.save_copy" { id } else { "session.save_as" }.into(),
                title: "Save Session As".into(),
                // The browser has no folders: the name becomes the bundle file's name.
                path: if home.is_empty() {
                    format!("{name}.{}", soundcraft_engine::io::BUNDLE_EXTENSION)
                } else {
                    format!("{home}/{name}/{name}.scraft")
                },
                key: "path".into(),
            },
            "edit.repeat" => Dialog::Number { cmd: id.into(), title: "Repeat".into(), key: "count".into(), value: 2.0, suffix: "times".into() },
            "edit.shift" => {
                Dialog::Number { cmd: id.into(), title: "Shift (seconds)".into(), key: "by_seconds".into(), value: 1.0, suffix: "s".into() }
            }
            "event.transpose" => {
                Dialog::Number { cmd: id.into(), title: "Transpose".into(), key: "semitones".into(), value: 12.0, suffix: "semitones".into() }
            }
            "event.quantize" => {
                Dialog::Number { cmd: id.into(), title: "Quantize strength".into(), key: "strength".into(), value: 100.0, suffix: "%".into() }
            }
            "event.add_key_change" => {
                self.open_add_key_change(e, e.session().edit.selection.start.max(0));
                return true;
            }
            "edit.fades_create" => Dialog::Fades { shape: "equal power".into() },
            "edit.strip_silence" => {
                let StripValues([threshold, min_ms, pre_ms, post_ms]) = self.strip_values;
                Dialog::StripSilence { threshold, min_ms, pre_ms, post_ms }
            }
            "track.group" => {
                self.open_group(e, &e.session().edit.selected_tracks);
                return true;
            }
            "setup.session" => {
                let bit_depth = match e.session().bit_depth {
                    BitDepthSetting::Int16 => "16",
                    BitDepthSetting::Int24 => "24",
                    BitDepthSetting::Float32 => "32f",
                };
                Dialog::Session { frame_rate: e.session().frame_rate.label().into(), bit_depth: bit_depth.into() }
            }
            "setup.midi_input_filter" => {
                let (mode, kinds) = midi_filter_selection(e.session());
                Dialog::MidiInputFilter { mode: mode.into(), kinds, opened: (mode, kinds), document_epoch: self.document_epoch }
            }
            "file.score_setup" => {
                let s = soundcraft_engine::score::ScoreSetup::from_session(e.session());
                Dialog::ScoreSetup { title: s.title, composer: s.composer, bars_per_system: s.bars_per_system, show_track_names: s.show_track_names }
            }
            "clip.auto_rename" => return self.open_auto_rename(e, e.session().edit.selected_clips.clone()),
            "clip.elastic_properties" => return self.open_elastic(e),
            "clip.rename" => {
                let target = e.target_clips().first().and_then(|id| e.session().find_clip(*id));
                let Some((_, clip)) = target else { return false };
                Dialog::RenameClip { id: clip.id, name: clip.name.clone() }
            }
            "clip.loop" => {
                let target = e.target_clips().first().and_then(|id| e.session().find_clip(*id));
                let Some((_, clip)) = target else { return false };
                let s = e.session();
                let format = s.edit.main_counter;
                let exact = clip.length.saturating_mul(4);
                let length = soundcraft_time::format_length(clip.start, exact, format, s.sample_rate, &s.tempo, s.frame_rate);
                Dialog::Loop(LoopFields {
                    by: LoopBy::Count,
                    count: 4,
                    length: length.clone(),
                    format,
                    start: clip.start,
                    filled: (length, exact),
                    fit: false,
                })
            }
            _ => match position_forms::open(e.session(), id, self.document_epoch).or_else(|| path_dialog(id, &home, &name)) {
                Some(d) => {
                    self.clip_bit_depth = "24".into();
                    d
                }
                None => return false,
            },
        };
        self.set(d);
        true
    }
}

fn group_dialog_command(id: Option<GroupId>, duplicate_of: Option<GroupId>, params: &mut Value) -> &'static str {
    match (id, duplicate_of) {
        (Some(group), _) => {
            params["group"] = json!(group.0);
            "track.group_modify"
        }
        (None, Some(source)) => {
            params["group"] = json!(source.0);
            "track.group_duplicate"
        }
        (None, None) => "track.group",
    }
}

/// Draws a question about `tracks` with the button `ok`. None until it is answered; then the command's parameters, or
/// None with `changed` said when something replaced the named tracks while the question was open.
fn named_tracks_question(
    app: &mut SoundApp,
    ui: &mut egui::Ui,
    (tracks, names, message): (&[TrackId], &[String], &str),
    (ok, changed): (&str, &str),
    enter: bool,
    first_frame: bool,
) -> Option<Option<Value>> {
    ui.set_max_width(340.0);
    ui.add(crate::controls::report_text(message));
    if !buttons_focused(ui, ok, enter, first_frame) {
        return None;
    }
    if named_tracks_unchanged(app.engine.session(), tracks, names) {
        return Some(Some(json!({"tracks": tracks.iter().map(|t| t.0).collect::<Vec<_>>()})));
    }
    app.ui.say(changed.to_owned());
    Some(None)
}

/// Whether every track the Delete Track or Commit question named is still in the session under the name it showed.
fn named_tracks_unchanged(s: &Session, tracks: &[TrackId], names: &[String]) -> bool {
    tracks.len() == names.len() && tracks.iter().zip(names).all(|(id, name)| s.track(*id).is_some_and(|t| &t.name == name))
}

/// `names` in a row, the first few of them when there are many.
fn first_few(names: &[String]) -> String {
    const NAMED: usize = 5;
    let listed = names.iter().take(NAMED).map(String::as_str).collect::<Vec<_>>().join(", ");
    if names.len() > NAMED { crate::localized_format!("{names} and {n} more", names = listed, n = names.len() - NAMED) } else { listed }
}

/// The Delete Track question: the track's name, or how many tracks and the first few names. None when none of
/// `tracks` is in the session.
fn delete_tracks_message(s: &Session, tracks: &[TrackId]) -> Option<String> {
    let names: Vec<&str> = tracks.iter().filter_map(|id| s.track(*id)).map(|t| t.name.as_str()).collect();
    let mut text = match names.as_slice() {
        [] => return None,
        [name] => crate::localized_format!("Delete the track \"{name}\"?", name = name),
        many => {
            let quoted: Vec<String> = many.iter().map(|n| format!("\"{n}\"")).collect();
            crate::localized_format!("Delete {n} tracks ({names})?", n = many.len(), names = first_few(&quoted))
        }
    };
    // `track.delete` moves a deleted folder's other tracks out of it rather than deleting them.
    if s.tracks.iter().any(|t| !tracks.contains(&t.id) && t.folder.is_some_and(|f| tracks.contains(&f))) {
        text += crate::localization::text(" The tracks inside the folder stay in the session.");
    }
    Some(text)
}

/// The Place Take question: the edit-locked clips the held takes would change now (the first few by name), what
/// placing does, and where a take not placed stays. None when no take is held over an edit-locked clip.
fn place_takes_message(e: &Engine) -> Option<String> {
    const NAMED: usize = 5;
    let names = soundcraft_engine::io::edit_locked_names_under_held(e.session(), &e.locked_takes.held);
    if names.is_empty() {
        return None;
    }
    let mut listed = names.iter().take(NAMED).map(|n| format!("\"{n}\"")).collect::<Vec<_>>().join(", ");
    if names.len() > NAMED {
        listed = crate::localized_format!("{names} and {n} more", names = listed, n = names.len() - NAMED);
    }
    let mut text = crate::localized_format!("The take would change the edit-locked clip(s) {names}.", names = listed);
    text += crate::localization::text(
        " Place cuts the locked clip around the take, and the pieces stay edit-locked. Cancel leaves the take off the timeline",
    );
    text += crate::localization::text(" (they stay in the Clip List)");
    text.push('.');
    Some(text)
}

/// The Commit question for tracks with a plugin that is kept switched off, or None when none of `tracks` has one.
fn commit_without_message(e: &Engine, tracks: &[TrackId]) -> Option<String> {
    let mut names = std::collections::BTreeSet::new();
    let mut silent = Vec::new();
    for t in tracks.iter().filter_map(|id| e.session().track(*id)) {
        for (name, instrument) in e.switched_off_on(t.id) {
            names.insert(name);
            if instrument {
                silent.push(t.name.as_str());
            }
        }
    }
    if names.is_empty() {
        return None;
    }
    let quoted = |names: Vec<&str>| names.iter().map(|n| format!("“{n}”")).collect::<Vec<_>>().join(", ");
    let plugins = quoted(names.iter().map(String::as_str).collect());
    let mut text = if soundcraft_dsp::plugin_activity::all_held() {
        crate::localized_format!("Installed plugins are off because SoundCraft closed unexpectedly during playback: {plugins}.", plugins = plugins)
    } else if names.len() == 1 {
        crate::localized_format!("{plugin} is switched off because SoundCraft closed unexpectedly while using it.", plugin = plugins)
    } else {
        crate::localized_format!("{plugins} are switched off because SoundCraft closed unexpectedly while using them.", plugins = plugins)
    };
    text.push(' ');
    text += &match silent.as_slice() {
        [] if names.len() == 1 => crate::localization::text("What you commit will be without it.").to_owned(),
        [] => crate::localization::text("What you commit will be without them.").to_owned(),
        [track] => crate::localized_format!("Committing “{track}” gives you a silent track, because its instrument is off.", track = track),
        _ => crate::localized_format!("Committing {tracks} gives you silent tracks, because their instruments are off.", tracks = quoted(silent)),
    };
    Some(text)
}

/// The clips and files of a Clear question that are still in the session: `clip.clear` refuses an id that is gone.
fn clear_targets(s: &Session, clips: &[ClipId], sources: &[SourceId]) -> (Vec<ClipId>, Vec<SourceId>) {
    (clips.iter().copied().filter(|c| s.find_clip(*c).is_some()).collect(), sources.iter().copied().filter(|f| s.source(*f).is_some()).collect())
}

/// The plugins that lose their audio when `sources` are cleared, by track and plugin, every one of them (the question
/// names only the first few).
fn clear_plugins(s: &Session, sources: &[SourceId]) -> Vec<(TrackId, String)> {
    soundcraft_engine::plugins_playing(s, &sources.iter().copied().collect()).map(|(track, plugin)| (track.id, plugin.plugin.clone())).collect()
}

fn clear_message(s: &Session, clips: &[ClipId], sources: &[SourceId]) -> Option<String> {
    let listed: std::collections::BTreeSet<ClipId> = clips.iter().copied().collect();
    let names: Vec<&str> = s.tracks.iter().flat_map(|t| t.clips()).filter(|c| listed.contains(&c.id)).map(|c| c.name.as_str()).collect();
    let files: Vec<_> = sources.iter().filter_map(|id| s.source(*id)).collect();
    // Whole phrases per noun and number: a language cannot make its plurals by appending a suffix.
    let clip_count = |n: usize| {
        if n == 1 { crate::localization::text("1 clip").to_owned() } else { crate::localized_format!("{n} clips", n = n) }
    };
    let file_count = |n: usize| {
        if n == 1 { crate::localization::text("1 file").to_owned() } else { crate::localized_format!("{n} files", n = n) }
    };
    let what = match (names.as_slice(), files.as_slice()) {
        ([], []) => return None,
        ([name], []) => crate::localized_format!("the clip \"{name}\"", name = name),
        ([], [f]) => crate::localized_format!("the file \"{name}\"", name = f.name),
        (c, []) => clip_count(c.len()),
        ([], f) => file_count(f.len()),
        (c, f) => crate::localized_format!("{clips} and {files}", clips = clip_count(c.len()), files = file_count(f.len())),
    };
    let mut text = crate::localized_format!("Remove {what} from the session?", what = what);
    let used: Vec<(&str, usize)> =
        files.iter().map(|f| (f.name.as_str(), s.clips_using(f.id).filter(|c| !listed.contains(&c.id)).count())).filter(|(_, n)| *n > 0).collect();
    let n: usize = used.iter().map(|u| u.1).sum();
    let users = if n == 1 {
        crate::localization::text("a clip on the timeline, which is removed too.").to_owned()
    } else {
        crate::localized_format!("{n} clips on the timeline, which are removed too.", n = n)
    };
    match used.as_slice() {
        [] => {}
        [_] if files.len() == 1 => text += &crate::localized_format!(" It is used by {users}", users = users),
        u if u.len() == files.len() => text += &crate::localized_format!(" They are used by {users}", users = users),
        [(name, _)] => text += &crate::localized_format!(" \"{name}\" is used by {users}", name = name, users = users),
        many => text += &crate::localized_format!(" {n} of the files are used by {users}", n = many.len(), users = users),
    }
    let playing = soundcraft_engine::plugins_playing(s, &sources.iter().copied().collect())
        .map(|(track, plugin)| {
            let name = crate::mix_window::plugin_info(&plugin.plugin).map_or(plugin.plugin.as_str(), |p| p.name);
            crate::localized_format!("{plugin} on {track}", plugin = name, track = track.name)
        })
        .collect::<Vec<_>>();
    match playing.as_slice() {
        [] => {}
        [one] => text += &crate::localized_format!(" This plugin loses the audio it plays: {plugin}.", plugin = one),
        many => text += &crate::localized_format!(" These plugins lose the audio they play: {plugins}.", plugins = first_few(many)),
    }
    if !files.is_empty() && files.iter().all(|f| !f.unsaved) {
        text += if files.len() == 1 {
            crate::localization::text(" The file stays on disk.")
        } else {
            crate::localization::text(" The files stay on disk.")
        };
    }
    Some(text)
}

/// The file a bounce in `format` writes for the path in the form: the path itself when its
/// extension already names the format (`Mix.aifc` and `Mix.AIFF` stay as picked, so the file
/// the save dialog confirmed is the one written), otherwise the path with the format's extension.
pub fn bounce_path(path: &str, format: EncodeFormat) -> std::path::PathBuf {
    let p = std::path::Path::new(path);
    let named = p.extension().and_then(std::ffi::OsStr::to_str).and_then(craft_audio::encode_format_for);
    if named == Some(format) { p.to_path_buf() } else { p.with_extension(format.extension()) }
}

/// What Duplicate Tracks copies along: playlists, automation, inserts, sends and group membership, in this order.
fn duplicate_options(ui: &mut egui::Ui, options: [&mut bool; 5]) {
    let labels = [
        crate::localization::text("Playlists"),
        crate::localization::text("Automation"),
        crate::localization::text("Inserts"),
        crate::localization::text("Sends"),
        crate::localization::text("Group Membership"),
    ];
    for (value, label) in options.into_iter().zip(labels) {
        crate::widgets::checkbox(ui, value, label);
    }
}

/// The Duplicate Tracks form: the options, then the command to run when it is confirmed.
fn duplicate_tracks_form(ui: &mut egui::Ui, enter: bool, tracks: &[TrackId], options: [&mut bool; 5]) -> Option<(String, Value)> {
    let [playlists, automation, inserts, sends, groups] = options;
    duplicate_options(ui, [&mut *playlists, &mut *automation, &mut *inserts, &mut *sends, &mut *groups]);
    buttons(ui, "Duplicate", enter).then(|| {
        (
            "track.duplicate".into(),
            json!({"tracks": tracks, "playlists": playlists, "automation": automation, "inserts": inserts, "sends": sends, "groups": groups}),
        )
    })
}

/// The Bounce form's file row: a path field and a Browse button that also picks the format.
fn bounce_file_row(app: &mut SoundApp, ui: &mut egui::Ui, path: &mut String, format: &mut EncodeFormat) {
    ui.horizontal(|ui| {
        ui.caption(crate::localization::text("File"));
        crate::widgets::named_text_field(ui.add(crate::controls::Input::new(path).desired_width(420.0)), crate::localization::text("File"));
        if let Some(pick) = &app.services.pick_save
            && ui.action(crate::localization::text("Browse…")).clicked()
            && let Some(p) = pick("file.bounce_mix", std::path::Path::new(path.as_str()))
        {
            match unicode(&p) {
                Ok(text) => {
                    *path = text.to_owned();
                    if let Some(picked) = p.extension().and_then(std::ffi::OsStr::to_str).and_then(craft_audio::encode_format_for) {
                        *format = picked;
                    }
                }
                Err(e) => app.ui.say(crate::localization::error_text(&e.to_string())),
            }
        }
    });
}

/// Import Audio's choice of where its file is copied: the session, or one of the Media Folders.
#[cfg(any(unix, windows))]
fn import_folder(app: &mut SoundApp, ui: &mut egui::Ui) -> Option<std::path::PathBuf> {
    use crate::localization::text;
    let catalog = &app.engine.media_catalog;
    // A name that isn't Unicode can't be given to the command.
    let folders: Vec<&std::path::PathBuf> = catalog.folders.iter().filter(|f| catalog.enabled && f.to_str().is_some()).collect();
    let chosen = &mut app.dialogs.import_folder;
    if chosen.as_ref().is_some_and(|f| !folders.contains(&f)) {
        *chosen = None;
    }
    if folders.is_empty() {
        return None;
    }
    let shown = chosen.as_ref().map_or_else(|| text("The session's folder").to_owned(), |f| f.display().to_string());
    crate::controls::Picker::from_label(text("Copy to")).selected_text(shown).width(300.0).truncate().show_ui(ui, |ui| {
        ui.choose(chosen, None, text("The session's folder"));
        for folder in folders {
            ui.choose(chosen, Some(folder.clone()), folder.display().to_string());
        }
    });
    chosen.clone()
}

#[cfg(not(any(unix, windows)))]
fn import_folder(_: &mut SoundApp, _: &mut egui::Ui) -> Option<std::path::PathBuf> {
    None
}

fn bit_depth_combo(ui: &mut egui::Ui, bit_depth: &mut String) {
    let selected = crate::localized_format!("{b}-bit", b = bit_depth);
    crate::controls::Picker::from_label(crate::localization::text("Bit Depth")).selected_text(selected).show_ui(ui, |ui| {
        for b in ["16", "24", "32f"] {
            ui.choose(bit_depth, b.to_string(), crate::localized_format!("{b}-bit", b = b));
        }
    });
}

/// The path prompt's form; the command to run once it is confirmed.
fn path_prompt_form(
    app: &mut SoundApp,
    ui: &mut egui::Ui,
    cmd: &str,
    path: &mut String,
    key: &str,
    enter: bool,
    first_frame: bool,
) -> Option<(String, Value)> {
    let label = if key == "dir" { crate::localization::text("Folder path") } else { crate::localization::text("File path") };
    let field = ui.add(crate::controls::Input::new(path).desired_width(420.0));
    // Craft can route Enter to the field before the dialog sees it. Ignore the key that opened the prompt,
    // and leave Enter to any open popup (such as the field's own edit menu).
    let enter = enter
        || !first_frame
            && !crate::framework::any_popup_open(ui.ctx())
            && field.has_focus()
            && crate::widgets::fresh_press(ui.ctx(), |key, mods| key == egui::Key::Enter && mods.is_none());
    // The path takes the focus as the dialog opens: Enter in it follows the dialog's Enter rule (it never replaces
    // another session), where a focused Replace button would take Enter as a click.
    if !focus_is_in_dialog(ui.ctx(), ui.layer_id()) {
        crate::controls::take_input_focus(&field);
    }
    crate::widgets::named_text_field(field, label);
    let mut params = json!({});
    if cmd == "file.import_audio" && cfg!(any(unix, windows)) {
        crate::widgets::checkbox(ui, &mut app.dialogs.link_audio, crate::localization::text("Link to the file instead of copying it")).on_hover_text(
            crate::localization::text("The session plays the file from where it is. Moving or changing the file changes the session."),
        );
        if app.dialogs.link_audio {
            params["link"] = json!(true);
        } else if let Some(folder) = import_folder(app, ui) {
            params["media_folder"] = json!(folder);
        }
    }
    if cmd == "file.export_clips" {
        bit_depth_combo(ui, &mut app.dialogs.clip_bit_depth);
        params["bit_depth"] = json!(app.dialogs.clip_bit_depth);
    }
    let mut picked = None;
    // Import Audio picks several files at once; every other open dialog takes one.
    let multi = cmd == "file.import_audio" && app.services.pick_open_many.is_some();
    if multi
        && let Some(pick) = &app.services.pick_open_many
        && ui.action(crate::localization::text("Browse…")).clicked()
    {
        // Choosing them is the go-ahead: they come in at once, with the choices made here.
        let files = pick(cmd);
        let texts: Result<Vec<&str>, _> = files.iter().map(|f| unicode(f)).collect();
        match texts.as_deref() {
            Ok([]) => {}
            Ok([one]) => {
                params[key] = json!(one);
                return Some((cmd.to_string(), params));
            }
            Ok(several) => {
                params["paths"] = json!(several);
                return Some((cmd.to_string(), params));
            }
            Err(e) => app.ui.say(crate::localization::error_text(&e.to_string())),
        }
    }
    // These write the file, which need not exist yet, so their Browse asks where to save.
    let saves = matches!(
        cmd,
        "session.save_as"
            | "session.save_copy"
            | "session.save_template"
            | "file.export_selected_tracks_as_session"
            | "file.export_session_text"
            | "file.export_midi"
            | "file.export_sibelius"
            | "file.print_score"
            | "file.export_clip_groups"
            | "track.save_preset"
    );
    if let Some(pick) = &app.services.pick_open
        && !multi
        && !saves
        && key != "dir"
        && ui.action(crate::localization::text("Browse…")).clicked()
        && let Some(p) = pick(cmd, &[])
    {
        picked = Some(p);
    }
    if let Some(pick) = &app.services.pick_folder
        && key == "dir"
        && ui.action(crate::localization::text("Browse…")).clicked()
        && let Some(p) = pick(std::path::Path::new(path.as_str()))
    {
        picked = Some(p);
    }
    if let Some(pick) = &app.services.pick_save
        && saves
        && ui.action(crate::localization::text("Browse…")).clicked()
        && let Some(p) = pick(cmd, std::path::Path::new(path.as_str()))
    {
        picked = Some(p);
    }
    match picked.as_deref().map(unicode) {
        Some(Ok(text)) => *path = text.to_owned(),
        Some(Err(e)) => app.ui.say(crate::localization::error_text(&e.to_string())),
        None => {}
    }
    let file = soundcraft_engine::io::written_file(cmd, path);
    let replaces = soundcraft_engine::io::replaces(&app.engine, cmd, &file);
    if cmd == "session.save_copy" {
        let preview = soundcraft_engine::io::session_copy_preview(&app.engine);
        if preview["ready"] != true {
            let missing = preview["missing_audio"].as_u64().unwrap_or_default();
            let invalid = preview["invalid_audio"].as_u64().unwrap_or_default();
            ui.add(crate::controls::report_text(crate::localized_format!(
                "Restore missing or invalid audio before copying (missing: {}, invalid: {}).",
                missing,
                invalid
            )));
            buttons_enabled(ui, "Copy", false, false);
            return None;
        }
        let linked = preview["linked_audio"].as_u64().unwrap_or_default();
        if linked > 0 {
            ui.add(crate::controls::report_text(crate::localized_format!("Audio sources that will stay linked outside the copy: {}.", linked)));
        }
        ui.caption(crate::localization::text("Video and external plugin assets are not checked."));
    }
    if replaces {
        ui.add(crate::controls::report_text(crate::localized_format!(
            "“{}” already exists. Do you want to replace it?",
            file.file_name().unwrap_or_default().to_string_lossy()
        )));
    }
    #[cfg(target_arch = "wasm32")]
    let ready = true;
    #[cfg(not(target_arch = "wasm32"))]
    let ready = cmd != "file.export_clips" || !app.clip_export.busy();
    // Leave default focus in the path while a busy export disables OK.
    let focus_ok = ready && !focus_is_in_dialog(ui.ctx(), ui.layer_id());
    if dialog_buttons(ui, if replaces { "Replace" } else { "OK" }, enter && !replaces, ready, focus_ok, ConfirmKeys::Fresh) {
        params[key] = json!(path);
        if replaces {
            params["replace"] = json!(true);
        }
        return Some((cmd.to_string(), params));
    }
    None
}

/// The Strip Silence form: the Strip Silence command to run, or the values to carry into Rename.
fn strip_silence_form(
    ui: &mut egui::Ui,
    values: &mut [f64; 4],
    strip_names: &StripNames,
    enter: bool,
) -> (Option<(String, Value)>, Option<[f64; 4]>) {
    let mut action = None;
    let mut rename_from = None;
    let [threshold, min_ms, pre_ms, post_ms] = values;
    let before = [*threshold, *min_ms, *pre_ms, *post_ms];
    crate::widgets::fine_slider(ui, threshold, -96.0..=0.0, crate::localization::text("Threshold dB"));
    crate::widgets::fine_slider(ui, min_ms, 0.0..=4000.0, crate::localization::text("Min strip duration ms"));
    crate::widgets::fine_slider(ui, pre_ms, 0.0..=500.0, crate::localization::text("Clip start pad ms"));
    crate::widgets::fine_slider(ui, post_ms, 0.0..=2000.0, crate::localization::text("Clip end pad ms"));
    let values = [*threshold, *min_ms, *pre_ms, *post_ms];
    // The Edit window is drawn before this window, so it draws the rectangles for new values in the next frame.
    if values != before {
        ui.ctx().request_repaint();
    }
    if !strip_names.name.trim().is_empty() {
        let names = format!("New clips are named {}, {} and so on.", strip_names.clip_name(0), strip_names.clip_name(1));
        ui.caption(egui::RichText::new(names).small().color(Tokens::current().text_dim));
    }
    ui.rule();
    ui.horizontal(|ui| {
        let mut mode = None;
        let mut rename = false;
        // These actions share the session's keyboard. The host has removed
        // transport Space and held Enter from the events its buttons see.
        if ui.button(crate::localization::text("Extract")).clicked() {
            mode = Some("extract");
        }
        if ui.button(crate::localization::text("Rename…")).clicked() {
            rename = true;
        }
        if ui.button(crate::localization::text("Separate")).clicked() {
            mode = Some("separate");
        }
        // Enter on a focused Extract or Separate clicks that button, so Enter presses Strip only when neither was clicked.
        // The button is its own string ("Strip Silence"), not the Channel Strip plug-in's
        // short name "Strip", so translations can give them different words (#1610).
        // This window floats beside the session, so it never takes the focus by itself.
        if dialog_buttons(ui, "Strip Silence", enter, true, false, ConfirmKeys::Session) && mode.is_none() {
            mode = Some("strip");
        }
        // Enter on a focused Rename… also presses Strip, so Rename… goes first.
        if rename {
            rename_from = Some(values);
        } else if let Some(mode) = mode {
            action = Some(strip_silence_action(mode, values, strip_names));
        }
    });
    (action, rename_from)
}

/// Puts what a dialog's command did on the status line, where its result says more than "done".
fn report(app: &mut SoundApp, cmd: &str, v: &Value) {
    if cmd == "media.relink" {
        app.ui.say(crate::localization::text("Audio relinked").to_owned());
    }
    if cmd == "file.export_clips" {
        let dir = v["dir"].as_str().unwrap_or_default();
        app.ui.say(if v["clipped"].as_u64().unwrap_or(0) == 0 {
            crate::localized_format!("Exported {} clip(s) to {}", v["written"], dir)
        } else {
            crate::localized_format!(
                "Exported {} clip(s) to {}. Cut off at full scale: {}. Choose 32f-bit to keep the level.",
                v["written"],
                dir,
                v["clipped"]
            )
        });
    } else if cmd == "clip.loop" {
        // Fit to Grid left some clips alone: say so, instead of showing a partial result as success.
        let skipped = v["skipped"].as_array().map_or(&[][..], Vec::as_slice);
        if let Some(first) = skipped.first() {
            let reason = first["reason"].as_str().unwrap_or_default();
            app.ui.say(crate::localized_format!("{n} clip(s) were not looped: {reason}", n = skipped.len(), reason = reason));
        }
    } else if cmd == "clip.elastic_properties" {
        match v["skipped"].as_u64().unwrap_or(0) {
            0 => {}
            1 => app.ui.say(crate::localized_format!("1 clip was not stretched: its audio file is missing")),
            n => app.ui.say(crate::localized_format!("{n} clips were not stretched: their audio files are missing", n = n)),
        }
    }
}

pub(crate) fn audio_clip(session: &Session, id: ClipId) -> Option<&Clip> {
    session.find_clip(id).map(|(_, clip)| clip).filter(|clip| matches!(clip.content, ClipContent::Audio { .. }))
}

/// Resolve the menu's one target using the same selection rule as the gain command.
pub(crate) fn selected_audio_clip(engine: &Engine) -> Option<ClipId> {
    let clips = engine.target_clips();
    let [id] = clips.as_slice() else { return None };
    audio_clip(engine.session(), *id).map(|clip| clip.id)
}

/// Keep the pending value local until Apply, so any number of adjustments make one Undo entry.
fn show_clip_gain(
    app: &mut SoundApp,
    ctx: &egui::Context,
    id: ClipId,
    pending_db: &mut Option<f64>,
    last_live_db: &mut Option<f32>,
    focus_slider: &mut bool,
) -> bool {
    let session_view = crate::framework::session_view_id(app.ui.mix_separate || app.ui.window == crate::MainWindow::Edit);
    let Some(clip) = audio_clip(app.engine.session(), id) else {
        crate::framework::focus_session_view(ctx, session_view);
        return false;
    };
    // Until the slider is edited, it follows changes made through the control channel.
    let live_db = clip.gain_db;
    let mut db = pending_db.unwrap_or(f64::from(live_db));
    let cancel_key = crate::framework::escape_pressed(ctx);
    let title = crate::localization::text("Clip Gain");
    let dialog_id = egui::Id::unique("clip_gain_dialog");
    let (cancel, apply, slider_focused) = egui::Modal::new(dialog_id)
        .area(egui::Modal::default_area(dialog_id).accessible_name(title))
        .show(ctx, |ui| {
            ui.caption(egui::RichText::new(title).heading());
            ui.add(crate::controls::report_text(&clip.name));
            let label = format!("{title} (dB)");
            let slider = crate::widgets::FineSlider::new(&mut db, -144.0..=36.0).text(&label).suffix(" dB").default_value(0.0).show(ui);
            // The prior modal layer can still belong to Search on the handoff pass.
            if *focus_slider && !ui.is_sizing_pass() && ui.memory(|memory| memory.allows_interaction(ui.layer_id())) {
                slider.request_focus();
                *focus_slider = false;
            }
            if slider.changed() {
                *pending_db = Some(db);
            }
            let can_apply = pending_db.is_some() && db as f32 != live_db;
            let (cancel, apply) = ui
                .horizontal(|ui| {
                    (
                        ui.action(crate::localization::text("Cancel")).clicked(),
                        ui.add_enabled_control(can_apply, crate::controls::Action::new(crate::localization::text("Apply"))).clicked(),
                    )
                })
                .inner;
            (cancel, apply, slider.has_focus())
        })
        .inner;
    if cancel_key || cancel || apply {
        if apply && !cancel_key && !cancel {
            let _ = app.run("clip.gain", json!({"clips": [id.0], "db": db}));
        }
        crate::framework::focus_session_view(ctx, session_view);
        return false;
    }
    // Remember changes even when focused or editing so leaving the slider never announces an old value.
    let live_changed = last_live_db.replace(live_db).is_some_and(|previous| previous != live_db);
    if live_changed && pending_db.is_none() && !slider_focused && !*focus_slider {
        let value = crate::localization::current_language().localize_decimal(&live_db.to_string());
        announce(ctx, format!("{title}: {value} dB"), Politeness::Polite);
    }
    true
}

/// With no dialog open, forget the last one and give the keyboard focus back to the control that opened it.
fn no_dialog_open(app: &mut SoundApp, ctx: &egui::Context) {
    app.dialogs.shown = false;
    app.dialogs.bounce_replace_announced = None;
    app.dialogs.duplicate_of = None;
    let before = app.dialogs.focused_at_open.take().filter(|id| ctx.read_response(*id).is_some());
    if let Some(opener) = app.dialogs.return_focus.take().or(before) {
        ctx.memory_mut(|m| m.request_focus(opener));
    }
}

/// Filter keys before both the default action and egui's focused buttons see them.
/// Return whether the window can use a fresh Enter for its default action.
fn filter_floating_dialog_keys(app: &SoundApp, ctx: &egui::Context, floating: bool) -> bool {
    if !floating {
        return true;
    }
    let owns_enter = floating_window_owns_enter(app, ctx);
    let mac = ctx.os().is_mac();
    // The floating window stays open with its button focused, so a held Enter (or Space) would
    // press that button again on every repeat and rerun its scan. Only a fresh press counts.
    ctx.input_mut(|i| {
        i.events.retain(|e| match e {
            egui::Event::Key { key: egui::Key::Enter | egui::Key::Space, pressed: true, repeat: true, .. } => false,
            // Enter stays out of the session shortcuts while Strip Silence floats.
            // Its Go to End chord must not edit audio instead.
            egui::Event::Key { key: egui::Key::Enter, pressed: true, modifiers, .. } if owns_enter => {
                !crate::shortcuts::go_to_end_chord(*modifiers, mac)
            }
            _ => true,
        })
    });
    // A fresh Enter or Space it cannot claim (a click this pass landed outside it) must not reach
    // its own focused button either: egui takes the key as a click on that button before the
    // outside press clears its focus. Keys aimed at other windows' controls are left alone.
    if !owns_enter && focus_in_floating_window(app, ctx) {
        ctx.input_mut(|i| i.events.retain(|e| !matches!(e, egui::Event::Key { key: egui::Key::Enter | egui::Key::Space, pressed: true, .. })));
    }
    owns_enter
}

/// The title bar text of dialog `d`, in English: the window translates it.
fn dialog_title(d: &Dialog) -> &str {
    match d {
        Dialog::NewTracks(_) => "New Tracks",
        Dialog::DuplicateTracks { .. } => "Duplicate Tracks",
        Dialog::SendToNewTrack(_) => "New Track",
        Dialog::NewSession { .. } => "New Session",
        Dialog::TrackBounce(_) => "Bounce Tracks to Audio",
        Dialog::Bounce { .. } => "Bounce Mix",
        Dialog::AafExport(_) | Dialog::AafExported(_) => "Export AAF",
        Dialog::ClipGain { .. } => "Clip Gain",
        Dialog::ScrollToTrack(_) => "Scroll to Track",
        Dialog::RenameTrack { .. } => "Rename Track",
        Dialog::SaveTrackPreset { .. } => "Save Track Preset",
        Dialog::BatchRenameTracks(d) | Dialog::BatchRenameClips(d) => d.title(),
        Dialog::RenameClip { .. } => "Rename Clip",
        Dialog::NameKey { .. } => "Name Key",
        Dialog::MemoryLocation(l) if l.id.is_none() => "New Memory Location",
        Dialog::MemoryLocation(_) => "Edit Memory Location",
        Dialog::RenamePath { bus: true, .. } => "Rename Bus",
        Dialog::RenamePath { bus: false, .. } => "Rename Output",
        Dialog::RelinkAudio { .. } => "Relink Missing Audio",
        Dialog::ClearClips { .. } => "Clear",
        Dialog::Unloop { .. } => "Unloop",
        Dialog::AflPflPathPrompt => "AFL/PFL Path",
        Dialog::DeleteTracks { tracks, .. } if tracks.len() == 1 => "Delete Track",
        Dialog::DeleteTracks { .. } => "Delete Tracks",
        Dialog::CommitWithout { .. } => "Commit Without a Plugin",
        Dialog::DeletePlaylists { .. } => "Delete Unused Playlists",
        Dialog::PlaceTakes { .. } => "Place Take",
        Dialog::PathPrompt { title, .. } | Dialog::Number { title, .. } => title.as_str(),
        Dialog::TempoChange { .. } => "Tempo Change (BPM)",
        Dialog::KeyChange { .. } => "Key Change",
        Dialog::Spot(spot) if spot.copies() => "Spot Copy",
        Dialog::Spot(_) => "Spot",
        Dialog::Fades { .. } => "Fades",
        Dialog::Elastic { .. } => "Elastic Properties",
        Dialog::StripSilence { .. } => "Strip Silence",
        Dialog::StripSilenceRename { .. } | Dialog::AutoRename { .. } => "Rename Selected Clips",
        Dialog::Group { id: None, .. } => "Create Group",
        Dialog::Group { id: Some(_), .. } => "Modify Group",
        Dialog::Session { .. } => "Session Setup",
        Dialog::MidiInputFilter { .. } => "MIDI Input Filter",
        Dialog::Position(p) => p.title(),
        Dialog::Loop { .. } => "Clip Looping",
        Dialog::ScoreSetup { .. } => "Score Setup",
        Dialog::SaveChanges { then } if then.0 == "session.revert" => "Revert to Saved",
        Dialog::SaveChanges { .. } => "Unsaved Changes",
        Dialog::FileChanged { .. } => "Session File Changed",
        Dialog::OldPreset { .. } => "Older Track Preset",
    }
}

/// Says in the question whether to save that a recording is lost without it, when there is one.
fn warn_of_unsaved_recording(ui: &mut egui::Ui, e: &Engine) {
    if e.has_unsaved_recording() {
        let lost = crate::localization::text("The new recording isn't saved yet. If you don't save, it will be lost.");
        ui.caption(egui::RichText::new(lost).font(bold(13.0)));
    }
}

fn show_batch_rename(app: &mut SoundApp, ctx: &egui::Context, mut dialog: Box<crate::batch_rename::BatchRename>, first_frame: bool) {
    if dialog.modal(app, ctx, first_frame) {
        app.dialogs.open = Some(if dialog.is_clips() { Dialog::BatchRenameClips(dialog) } else { Dialog::BatchRenameTracks(dialog) });
    } else {
        // For one more frame egui takes the focus from whatever is under a modal, so the next frame gives it back again.
        let opener = app.dialogs.return_focus;
        no_dialog_open(app, ctx);
        app.dialogs.return_focus = opener;
        ctx.request_repaint();
    }
}

fn prepare_first_dialog_frame(app: &mut SoundApp, ctx: &egui::Context, d: &Dialog) -> bool {
    let first_frame = !std::mem::replace(&mut app.dialogs.shown, true);
    if first_frame || !matches!(d, Dialog::Bounce { .. }) {
        app.dialogs.bounce_replace_announced = None;
    }
    if first_frame {
        app.dialogs.remember_focus(ctx, d);
        ctx.memory_mut(|m| {
            m.stop_text_input();
            m.data.remove::<bool>(name_field_focused_id());
            // A preset save's outcome belongs to the dialog that made it, however that one closed
            // (Cancel, OK, or a replaced session).
            m.data.remove::<String>(attribute_preset_outcome_key());
        });
    }
    first_frame
}

fn show_shared_form(
    app: &mut SoundApp,
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    d: &mut Dialog,
    title: &str,
    keep: &mut bool,
    action: &mut Option<(String, Value)>,
) -> bool {
    let shared = value_forms::handles(d) || setup_forms::handles(d);
    if shared {
        let outcome = if setup_forms::handles(d) { setup_forms::show(app, ctx, d, title) } else { value_forms::show(ui, d, title) };
        match outcome {
            value_forms::Outcome::Open => {}
            value_forms::Outcome::Cancelled => *keep = false,
            value_forms::Outcome::Accepted(cmd, params) => *action = Some((cmd, params)),
        }
    }
    shared
}

/// Whether `d` is a Place Take question that no longer describes what Place would do. It is about the takes and the
/// edit-locked clips it named: another pass (from the control port, say) changed what is held, or Undo or a lock
/// changed the edit-locked clips under a take. Such a question closes, so Place never places takes it did not
/// describe or cuts a clip it did not name.
fn place_takes_question_is_stale(app: &SoundApp, d: &Dialog) -> bool {
    let Dialog::PlaceTakes { held, under, .. } = d else { return false };
    *held != app.engine.locked_takes.held
        || *under != soundcraft_engine::io::edit_locked_under_held(app.engine.session(), &app.engine.locked_takes.held)
}

/// Closes the Place Take question `d` when it is stale ([`place_takes_question_is_stale`]). True when it did.
fn close_stale_place_takes(app: &mut SoundApp, ctx: &egui::Context, d: &Dialog) -> bool {
    if !place_takes_question_is_stale(app, d) {
        return false;
    }
    no_dialog_open(app, ctx);
    // A later pass may have asked for its own question.
    if app.dialogs.place_takes_due {
        ctx.request_repaint();
    }
    true
}

/// Show the open dialog, if any.
pub fn show(app: &mut SoundApp, ui: &mut egui::Ui) {
    let ctx = &ui.ctx().clone();
    audiosuite_window(app, ctx);
    crate::track_bounce::show(app, ctx);
    crate::bounce::show(app, ctx);
    crate::freeze::show(app, ctx);
    crate::import::show(app, ctx);
    #[cfg(not(target_arch = "wasm32"))]
    crate::clip_export::show(app, ctx);
    let working = crate::work::show(app, ctx);
    // Whichever window shows, closing Strip Silence drops its rectangles and stops their scan.
    if !matches!(app.dialogs.open, Some(Dialog::StripSilence { .. } | Dialog::StripSilenceRename { .. })) {
        app.dialogs.strip_rectangles = StripRectangles::default();
    }
    setup_forms::finish(app);
    setup_forms::close_stale(app);
    forget_refusal(app, ctx);
    app.dialogs.open_due_place_takes(&app.engine);
    let Some(mut d) = app.dialogs.open.take() else {
        no_dialog_open(app, ctx);
        return;
    };
    if close_stale_place_takes(app, ctx, &d) {
        return;
    }
    // On the first frame a dialog is drawn, clear the keyboard focus a widget outside it may still hold, and ignore Enter:
    // an Enter in that frame is the one that opened the dialog from a menu item or the command palette.
    let first_frame = prepare_first_dialog_frame(app, ctx, &d);
    if let Dialog::BatchRenameTracks(dialog) | Dialog::BatchRenameClips(dialog) = d {
        show_batch_rename(app, ctx, dialog, first_frame);
        return;
    }
    if let Dialog::ClipGain { id, pending_db, last_live_db, focus_slider } = &mut d {
        if first_frame {
            ctx.request_repaint();
        }
        if show_clip_gain(app, ctx, *id, pending_db, last_live_db, focus_slider) {
            app.dialogs.open = Some(d);
        } else {
            no_dialog_open(app, ctx);
        }
        return;
    }
    let mut keep = true;
    let mut action: Option<(String, Value)> = None;
    let mut bounce_params: Option<Value> = None;
    let mut save_first: Option<(String, Value)> = None;
    let mut save_preset = false;
    let mut save_as = false;
    let confirmed = matches!(d, Dialog::SaveChanges { .. });
    // Strip Silence's Rename button, and the naming scheme its dialog's OK keeps.
    let mut rename_from: Option<[f64; 4]> = None;
    let mut renamed: Option<StripNames> = None;
    let strip_names = app.dialogs.strip_names.clone();
    let title = dialog_title(&d).to_string();
    // egui treats Enter on a focused button, checkbox, radio button or combo box as a click, so Enter presses the default
    // button only when no widget has the keyboard focus or a text field has it. A held Enter's repeats do not press it.
    let owns_enter = filter_floating_dialog_keys(app, ctx, d.floats());
    let fresh_enter =
        |i: &egui::InputState| i.events.iter().any(|e| matches!(e, egui::Event::Key { key: egui::Key::Enter, pressed: true, repeat: false, .. }));
    let mut esc = false;
    // The one-value, setup and rename forms and the memory-location dialog are craft-ui's shared parameter dialog, which
    // takes its own Enter and Escape; all but the one-value forms run on the app's dialog host.
    let shared = show_shared_form(app, ui, ctx, &mut d, &title, &mut keep, &mut action);
    let mut hidden = false;
    let window = egui::Window::new(egui::RichText::new(crate::localization::text(&title)).font(bold(13.0)))
        .id(egui::Id::unique(&title))
        .collapsible(false)
        .resizable(false);
    let window = if d.floats() {
        window.pivot(Align2::CENTER_CENTER).default_pos(ctx.content_rect().center() + vec2(0.0, -80.0))
    } else {
        window.anchor(Align2::CENTER_CENTER, vec2(0.0, -80.0))
    };
    let floating = d.floats();
    let body = |ui: &mut egui::Ui| {
        let context = ui.ctx().clone();
        let ctx = &context;
        // While a list or a field's menu is open, Enter and Escape belong to it, not to its dialog.
        let popup_open = crate::framework::any_popup_open(ctx);
        let enter = !first_frame
            && !popup_open
            && owns_enter
            && ctx.input(fresh_enter)
            && (!crate::framework::widget_has_keyboard(ctx) || ctx.text_edit_focused());
        // A Craft text or number field can take Escape before the window sees it.
        // Modal dialogs with Craft fields cancel on the first press, including while editing a field.
        esc |= !working
            && !popup_open
            && (crate::framework::escape_pressed(ctx)
                || !first_frame
                    && matches!(
                        &d,
                        Dialog::PathPrompt { .. }
                            | Dialog::Bounce { .. }
                            | Dialog::AafExport(_)
                            | Dialog::Loop(_)
                            | Dialog::StripSilenceRename { .. }
                    )
                    && crate::widgets::fresh_press(ctx, |key, mods| key == egui::Key::Escape && mods.is_none()));
        // Escape owns the whole frame: no focused button or other control may act first.
        if esc {
            return;
        }
        ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
        match &mut d {
            form @ Dialog::RelinkAudio { .. } => action = relink_form(form, ui, &app.services, enter),
            Dialog::NewTracks(tracks) => action = new_tracks_form(app, ui, tracks, enter),
            Dialog::SendToNewTrack(d) => action = d.show(ui, enter).map(|params| ("mix.send_new_track".into(), params)),
            Dialog::DuplicateTracks { tracks, playlists, automation, inserts, sends, groups } => {
                action = duplicate_tracks_form(ui, enter, tracks, [playlists, automation, inserts, sends, groups]);
            }
            Dialog::TrackBounce(request) => {
                action = request.form(ui, &mut app.engine, enter, first_frame).map(|params| ("track.bounce".into(), params));
            }
            Dialog::Bounce { path, format, bit_depth, sample_rate, normalize, dither } => {
                bounce_file_row(app, ui, path, format);
                ui.horizontal(|ui| {
                    crate::controls::Picker::from_label(crate::localization::text("Format")).selected_text(format.container().name()).show_ui(
                        ui,
                        |ui| {
                            for &f in EncodeFormat::ALL {
                                ui.choose(format, f, f.container().name());
                            }
                        },
                    );
                    bit_depth_combo(ui, bit_depth);
                });
                ui.horizontal(|ui| {
                    let label = ui.caption(crate::localization::text("Sample Rate"));
                    let presets = crate::controls::Picker::new("bounce_sample_rate").selected_text(format!("{sample_rate} Hz")).show_ui(ui, |ui| {
                        for rate in soundcraft_time::SampleRate::COMMON {
                            ui.choose(sample_rate, rate, format!("{rate} Hz"));
                        }
                    });
                    presets.response.labelled_by(label.id);
                    let custom = ui.caption(crate::localization::text("Custom"));
                    ui.add(crate::controls::Number::new(sample_rate).range(8_000..=768_000).unit(" Hz")).labelled_by(custom.id);
                });
                crate::widgets::checkbox(ui, normalize, crate::localization::text("Normalize to -0.1 dBFS"));
                // 32-bit float keeps every sample as it is: there is nothing to dither. Disabled in place, not in a
                // scope of its own, so a drag from Normalize still reaches it.
                crate::widgets::checkbox_enabled(ui, bit_depth.as_str() != "32f", dither, crate::localization::text("Dither (TPDF)")).on_hover_text(
                    crate::localization::text(
                        "Adds ±1 LSB triangular dither when writing 16- or 24-bit files. Leave it off when the master chain already dithers.",
                    ),
                );
                ui.caption(
                    egui::RichText::new(crate::localization::text("Bounces the edit selection, or the whole session when nothing is selected."))
                        .small()
                        .color(Tokens::current().text_dim),
                );
                let p = bounce_path(path, *format);
                let replace = !cfg!(target_arch = "wasm32") && std::fs::symlink_metadata(&p).is_ok();
                // A change away from focus (including editing the path) must be heard, not just painted.
                let previous = &mut app.dialogs.bounce_replace_announced;
                if replace {
                    let warning = crate::localized_format!(
                        "“{}” already exists. Do you want to replace it?",
                        p.file_name().unwrap_or_default().to_string_lossy()
                    );
                    if previous.as_ref() != Some(&p) {
                        announce(ctx, warning.clone(), Politeness::Polite);
                        *previous = Some(p.clone());
                    }
                    ui.add(crate::controls::report_text(warning));
                } else if previous.take().is_some() {
                    announce(ctx, crate::localization::text("Bounce is available."), Politeness::Polite);
                }
                // Enter never replaces a file by itself, so the focus doesn't start on Replace.
                let (ok, focus) = if replace { ("Replace", DialogFocus::Cancel) } else { ("Bounce", DialogFocus::Ok) };
                if buttons_with_focus(ui, ok, enter && !replace, true, focus, ConfirmKeys::Fresh) {
                    let mut params = json!({"path": p.to_string_lossy(), "format": format.extension(), "bit_depth": bit_depth, "normalize": normalize, "dither": *dither && bit_depth.as_str() != "32f", "replace": replace});
                    if *sample_rate != app.engine.session().sample_rate.hz() {
                        params["sample_rate"] = json!(sample_rate);
                    }
                    bounce_params = Some(params);
                }
            }
            Dialog::SaveTrackPreset { name, dir, confirm, error, .. } => {
                save_preset = crate::track_presets::save_form(ui, name, dir, confirm, error, enter);
            }
            Dialog::BatchRenameTracks(_) | Dialog::BatchRenameClips(_) => {} // Drawn as its own modal above.
            Dialog::ClipGain { .. } => {}                                    // Drawn as its own modal above.
            Dialog::RenamePath { bus, bus_id, old, name, .. } => {
                // A bus picked by id is renamed by the name it has now; one that is gone closes the dialog.
                let current = match bus_id {
                    Some(id) => app.engine.session().bus(*id).map(|b| b.name.clone()),
                    None => Some(old.clone()),
                };
                match current {
                    Some(current) => action = rename_path_action(ui, *bus, old, &current, name, enter),
                    None => keep = false,
                }
            }
            Dialog::ClearClips { clips, sources, message, shown, plugins } => {
                ui.set_max_width(340.0);
                // The question this pass draws: what a Remove in the next pass answers, even when this one rewords it.
                let drawn = message.clone();
                // A live region: the question can change while the keyboard focus stays on Remove.
                let question = ui.add(crate::controls::report_text(message.as_str()));
                let _ = question.ctx.accesskit_node_builder(question.id, |node| node.set_live(egui::accesskit::Live::Polite));
                // Only a fresh Enter or Space presses Remove: a held key's repeats must not answer the reworded question.
                if buttons(ui, "Remove", enter) {
                    // Remove answers the question the last pass drew. When a command reworded it since, or the
                    // session now brings down something else (other plugins, or an id that is gone), nothing is
                    // removed: the new question is shown.
                    let (live_clips, live_sources) = clear_targets(app.engine.session(), clips, sources);
                    let current = clear_message(app.engine.session(), &live_clips, &live_sources);
                    let live_plugins = clear_plugins(app.engine.session(), &live_sources);
                    let refusal = crate::localization::text("The question changed since Clear was chosen; read it again. Nothing was removed.");
                    let unchanged = *message == *shown
                        && *clips == live_clips
                        && *sources == live_sources
                        && *plugins == live_plugins
                        && current.as_ref().is_some_and(|c| c == message);
                    if unchanged {
                        // The refusal of an earlier Remove is answered now; any other status stays.
                        if app.ui.status == refusal {
                            app.ui.status.clear();
                        }
                        action = Some(("clip.clear".into(), json!({"clips": clips, "sources": sources, "with_clips": true})));
                    } else {
                        // With nothing left to clear, the question closes instead of refusing for ever.
                        match current {
                            Some(c) => {
                                (*clips, *sources, *message, *plugins) = (live_clips, live_sources, c, live_plugins);
                                ctx.request_repaint();
                            }
                            None => keep = false,
                        }
                        app.ui.say(refusal.to_owned());
                    }
                }
                *shown = drawn;
            }
            Dialog::DeleteTracks { tracks, names, message } => {
                // The keyboard focus starts on Delete, so Enter deletes, Tab reaches Cancel and Escape cancels.
                let changed = crate::localization::text("The tracks changed since Delete was chosen; nothing was deleted.");
                if let Some(answer) = named_tracks_question(app, ui, (tracks, names, message), ("Delete", changed), enter, first_frame) {
                    keep = answer.is_some();
                    action = answer.map(|params| ("track.delete".into(), params));
                }
            }
            Dialog::CommitWithout { cmd, tracks, names, message } => {
                let changed = crate::localization::text("The tracks changed since Commit was chosen; nothing was committed.");
                if let Some(answer) = named_tracks_question(app, ui, (tracks, names, message), ("Commit Anyway", changed), enter, first_frame) {
                    keep = answer.is_some();
                    action = answer.map(|params| (cmd.clone(), params));
                }
            }
            Dialog::PlaceTakes { message, .. } => action = place_takes_form(ui, message, first_frame).or(action.take()),
            Dialog::ScrollToTrack(form) => {
                if let Some(track) = form.show(ui, app.engine.session(), enter, first_frame) {
                    action = Some(("track.scroll_to".into(), json!({"track": track.0})));
                }
            }
            Dialog::DeletePlaylists { rows } => {
                if let Some(params) = delete_playlists::form(ui, rows, enter, first_frame) {
                    if delete_playlists::unchanged(app.engine.session(), rows) {
                        action = Some(("track.playlist_delete_unused".into(), params));
                    } else {
                        keep = false;
                        app.ui.say(crate::localization::text("The unused playlists changed since the list opened; nothing was deleted.").to_owned());
                    }
                }
            }
            Dialog::Unloop { clips } => {
                ui.set_max_width(340.0);
                ui.caption(crate::localization::text(
                    "Remove deletes the loop iterations and keeps the source clip. Flatten keeps each loop iteration as its own clip.",
                ));
                ui.rule();
                ui.horizontal(|ui| {
                    if ui.action(crate::localization::text("Flatten")).clicked() {
                        action = Some(unloop_action(clips, false));
                    }
                    // A Flatten click in the same frame as Enter wins, also when the focused Remove took the Enter.
                    if buttons(ui, "Remove", enter && action.is_none()) && action.is_none() {
                        action = Some(unloop_action(clips, true));
                    }
                });
            }
            Dialog::AflPflPathPrompt => keep = afl_pfl_path_prompt(app, ui, enter),
            Dialog::PathPrompt { cmd, path, key, .. } => {
                if let Some(c) = path_prompt_form(app, ui, cmd, path, key, enter, first_frame) {
                    action = Some(c);
                }
            }
            Dialog::Number { .. }
            | Dialog::TempoChange { .. }
            | Dialog::KeyChange { .. }
            | Dialog::Fades { .. }
            | Dialog::Elastic { .. }
            | Dialog::Session { .. }
            | Dialog::MidiInputFilter { .. }
            | Dialog::Position(_)
            | Dialog::ScoreSetup { .. }
            | Dialog::NewSession { .. }
            | Dialog::MemoryLocation(_)
            | Dialog::RenameTrack { .. }
            | Dialog::RenameClip { .. }
            | Dialog::NameKey { .. }
            | Dialog::AutoRename { .. } => {}
            Dialog::Spot(d) => {
                d.refresh(app.engine.session(), app.engine.revision);
                crate::spot::fields(ui, app.engine.session(), d);
                if buttons(ui, "OK", enter) {
                    keep = false;
                    action = d.command(app.engine.session());
                }
            }
            Dialog::StripSilence { threshold, min_ms, pre_ms, post_ms } => {
                let mut values = [*threshold, *min_ms, *pre_ms, *post_ms];
                let (a, r) = strip_silence_form(ui, &mut values, &strip_names, enter);
                [*threshold, *min_ms, *pre_ms, *post_ms] = values;
                action = a.or(action.take());
                rename_from = r.or(rename_from);
            }
            Dialog::StripSilenceRename { names, .. } => {
                strip_name_fields(ui, names, STRIP_NAME_LABELS);
                let cleared = ui.action(crate::localization::text("Clear")).clicked();
                if cleared {
                    *names = StripNames::default();
                }
                // Enter on a focused Clear clicks it, and leaves the dialog open.
                if buttons(ui, "OK", enter) && !cleared {
                    renamed = Some(names.clone());
                }
            }
            Dialog::Group { id, name, edit, mix, members, attributes, attributes_were } => {
                // The form is taller than a short window: it scrolls, and OK below it stays in
                // view (room is left for the title bar and the OK row).
                let body = (ui.ctx().content_rect().height() - 140.0).max(120.0);
                egui::ScrollArea::vertical().id_salt("group_form").max_height(body).min_scrolled_height(body).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.caption(crate::localization::text("Name"));
                        let field = ui.add(egui::TextEdit::singleline(name));
                        // The form starts on its name, so Space can't confirm it by accident as on a focused OK.
                        if !focus_is_in_dialog(ui.ctx(), ui.layer_id()) {
                            field.request_focus();
                        }
                        crate::widgets::named_text_field(field, crate::localization::text("Name"));
                    });
                    ui.horizontal(|ui| {
                        crate::widgets::checkbox(ui, edit, crate::localization::text("Edit group"));
                        crate::widgets::checkbox(ui, mix, crate::localization::text("Mix group"));
                    });
                    ui.caption(crate::localization::text("Tracks"));
                    egui::ScrollArea::vertical().id_salt("group_tracks").max_height(180.0).show(ui, |ui| {
                        for (_, n, on) in members.iter_mut() {
                            crate::widgets::checkbox(ui, on, n.as_str());
                        }
                    });
                    group_attribute_boxes(ui, attributes);
                    group_attribute_presets(app, ui, attributes);
                    // egui doesn't scroll to a control Tab moves the focus to: bring one of the
                    // form's into view, so Space never toggles a box the user can't see.
                    let ctx = ui.ctx().clone();
                    let gained = ctx.memory(|m| m.focused().filter(|id| !m.had_focus_last_frame(*id)));
                    if let Some(rect) = gained.and_then(|id| ctx.read_response(id)).map(|r| r.rect).filter(|r| ui.min_rect().contains(r.center())) {
                        ui.scroll_to_rect(rect, None);
                    }
                });
                let any = members.iter().any(|m| m.2);
                // Both commands reject an empty group, so don't offer an OK that can only fail.
                if buttons_with_focus(ui, "OK", enter && !preset_name_focused(ctx), any, DialogFocus::Ok, ConfirmKeys::Group) {
                    let duplicate_of = app.dialogs.duplicate_of;
                    let mut params = group_params(id.is_none() && duplicate_of.is_none(), name, *edit, *mix, members, attributes, attributes_were);
                    let cmd = group_dialog_command(*id, duplicate_of, &mut params);
                    action = Some((cmd.into(), params));
                }
            }
            Dialog::Loop(fields) => {
                let s = app.engine.session();
                ui.horizontal(|ui| {
                    let count_label = crate::widgets::radio_value(ui, &mut fields.by, LoopBy::Count, crate::localization::text("Number of Loops"));
                    ui.add_enabled_control(fields.by == LoopBy::Count, crate::controls::Number::new(&mut fields.count).range(1..=1000))
                        .labelled_by(count_label.id);
                });
                ui.horizontal(|ui| {
                    let length_label = crate::widgets::radio_value(ui, &mut fields.by, LoopBy::Length, crate::localization::text("Loop Length"));
                    ui.add_enabled_control(fields.by == LoopBy::Length, crate::controls::Input::new(&mut fields.length).desired_width(140.0))
                        .labelled_by(length_label.id);
                    ui.caption(crate::localization::text(fields.format.label()));
                });
                crate::widgets::radio_value(ui, &mut fields.by, LoopBy::Fill, crate::localization::text("Loop Until End of Session or Next Clip"));
                crate::widgets::checkbox(ui, &mut fields.fit, crate::localization::text("Fit to Grid"));
                let params = loop_params(s, fields);
                if buttons_enabled(ui, "OK", enter, params.is_some()) {
                    action = params.map(|p| ("clip.loop".into(), p));
                }
            }
            Dialog::OldPreset { load, sounds } => action = old_preset::form(ui, load, sounds, enter),
            Dialog::FileChanged { save } => {
                let name = &app.engine.session().name;
                ui.caption(crate::localized_format!("“{name}” was changed outside this window since you last opened or saved it.", name = name));
                ui.caption(crate::localization::text("Replace overwrites those changes. Save As keeps both versions."));
                ui.rule();
                ui.horizontal(|ui| {
                    if ui.action(crate::localization::text("Replace")).clicked() {
                        let (cmd, mut params) = save.clone();
                        params["replace"] = json!(true);
                        action = Some((cmd, params));
                    }
                    if buttons(ui, "Save As…", enter) {
                        save_as = true;
                    }
                });
            }
            Dialog::SaveChanges { then } => {
                let name = &app.engine.session().name;
                let revert = then.0 == "session.revert";
                // Discarding here is the whole point: carry `replace: true` so the command doesn't refuse it (#2027, #3446).
                let discard = || {
                    let mut params = then.1.clone();
                    if let (true, Value::Object(map)) =
                        (matches!(then.0.as_str(), "session.new" | "session.open" | "session.close" | "session.revert"), &mut params)
                    {
                        map.insert("replace".into(), json!(true));
                    }
                    (then.0.clone(), params)
                };
                if revert || cfg!(target_arch = "wasm32") {
                    let (question, ok) = if revert {
                        (crate::localized_format!("Revert “{name}” to its last saved version?", name = name), "Revert")
                    } else {
                        (crate::localized_format!("Close “{name}” without saving?", name = name), "Don't Save")
                    };
                    ui.caption(crate::localized_format!("{question} Your changes will be lost.", question = question));
                    // Enter doesn't press a button that throws work away, and the focus starts on Cancel.
                    if buttons_with_focus(ui, ok, false, true, DialogFocus::Cancel, ConfirmKeys::Fresh) {
                        action = Some(discard());
                    }
                } else {
                    ui.caption(crate::localized_format!("Save changes to “{name}” before closing?", name = name));
                    warn_of_unsaved_recording(ui, &app.engine);
                    ui.rule();
                    ui.horizontal(|ui| {
                        if ui.action(crate::localization::text("Don't Save")).clicked() {
                            action = Some(discard());
                        }
                        if buttons(ui, "Save", enter) {
                            save_first = Some(then.clone());
                        }
                    });
                }
            }
            Dialog::AafExport(form) => action = form.show(app, ui, enter, first_frame),
            Dialog::AafExported(done) => keep &= !done.show(ui, enter),
        }
    };
    // Hosted forms handle their own keys. Strip Silence keeps its layer for deciding which Enter can remove audio.
    app.dialogs.floating_layer = if shared || floating || confirmed || !crate::os_dialog::native(ctx) {
        let shown = window.hidden_when(shared, &mut hidden).show(ctx, body);
        hold_focus(ctx, &d, shown.as_ref().map(|r| &r.response));
        shown.filter(|_| floating).map(|r| r.response.layer_id)
    } else {
        let closed = crate::os_dialog::show(ctx, window, &title, true, crate::os_dialog::Size::Content, body);
        esc |= closed;
        None
    };
    // Strip Silence keeps the values it shows, however it closes: Escape, Cancel or one of its actions.
    match &d {
        Dialog::StripSilence { threshold, min_ms, pre_ms, post_ms } => {
            app.dialogs.strip_values = StripValues([*threshold, *min_ms, *pre_ms, *post_ms])
        }
        Dialog::StripSilenceRename { strip, .. } => app.dialogs.strip_values = StripValues(*strip),
        _ => {}
    }
    if esc || ctx.memory(|m| m.data.get_temp::<bool>(egui::Id::unique("dlg_cancel")).unwrap_or(false)) {
        cancel_deferred_quit_for_dialog(app, &d);
        keep = false;
        action = None;
        bounce_params = None;
        save_first = None;
        if confirmed || app.dialogs.after_save.is_some() {
            app.dialogs.save_declined += 1;
        }
        app.dialogs.after_save = None;
        app.dialogs.pending_session = None;
        ctx.memory_mut(|m| m.data.remove::<bool>(egui::Id::unique("dlg_cancel")));
    }
    cancel_opening_for_quit(app, &d, action.is_some());
    keep = finish_track_preset_save(app, ctx, &mut d, save_preset, keep);
    if let Some(strip) = rename_from
        && keep
    {
        d = Dialog::StripSilenceRename { strip, names: strip_names };
    }
    // OK, Cancel and Escape in Rename Selected Clips go back to Strip Silence; OK keeps the names.
    // Enter on a focused Cancel also presses OK, and `keep` is false then, so Cancel wins.
    let back = match &d {
        Dialog::StripSilenceRename { strip, .. } if !keep || renamed.is_some() => Some(*strip),
        _ => None,
    };
    if let Some([threshold, min_ms, pre_ms, post_ms]) = back {
        if let Some(names) = renamed
            && keep
        {
            app.dialogs.strip_names = names;
        }
        d = Dialog::StripSilence { threshold, min_ms, pre_ms, post_ms };
        keep = true;
    }
    if let Some(then) = save_first {
        keep = false;
        if !app.dialogs.open_for_command(&app.engine, "session.save") {
            action = Some(("session.save".into(), json!({})));
        }
        app.dialogs.after_save = Some(then);
    }
    // Both questions keep what waits for the save.
    let next = match (&d, &action) {
        (Dialog::FileChanged { save }, None) if save_as => Some(save_beside(&app.engine, &save.0)),
        (Dialog::PathPrompt { .. }, Some((cmd, params))) if save_finds_changes(&app.engine, cmd, params) => {
            Some(Dialog::FileChanged { save: (cmd.clone(), params.clone()) })
        }
        _ => None,
    };
    if let Some(next) = next {
        let pending = app.dialogs.after_save.take();
        app.dialogs.set(next);
        app.dialogs.after_save = pending;
        return;
    }
    if let Some(params) = bounce_params {
        keep = !crate::bounce::start(app, &params);
    }
    if let Some((cmd, params)) = &action
        && !confirmed
        && ask_to_save(app, cmd, params)
    {
        keep = false;
        action = None;
    }
    let mut done = false;
    let saving = action.as_ref().is_some_and(|(cmd, _)| cmd.starts_with("session.save"));
    if let Some((cmd, params)) = action {
        if cmd == "file.export_aaf" {
            let result = run_then(app, &cmd, params, crate::opening::run);
            done = result.is_ok();
            keep = aaf_export::finish(app, &mut d, result);
        } else {
            (keep, done) = submit_dialog(app, ctx, &mut d, &cmd, params);
        }
    }
    // A publication began before the save: it is refused, so what waited on it is dropped. Say so.
    if saving && crate::bounce::publishing(app) && app.dialogs.after_save.take().is_some() {
        app.dialogs.save_declined += 1;
        app.ui.say(crate::localization::text("Wait for the bounce to finish publishing: nothing was saved and the session stays open").to_owned());
    }
    if saving {
        run_after_save(app, done);
    }
    if keep {
        app.dialogs.open = Some(d);
    } else {
        // A preset save's outcome belongs to the dialog that made it, not the next one.
        ctx.memory_mut(|m| m.data.remove::<String>(attribute_preset_outcome_key()));
    }
    setup_forms::close_stale(app);
    forget_refusal(app, ctx);
    wake_due_place_takes(app, ctx);
}

/// The dialog just closed may have been what a due Place Take question waited for: draw another frame to open it.
pub(crate) fn wake_due_place_takes(app: &SoundApp, ctx: &egui::Context) {
    if app.dialogs.place_takes_due && app.dialogs.open.is_none() {
        ctx.request_repaint();
    }
}

/// What the status line says after `transport.place_held_takes`: the clips placed, whether a locked clip was cut,
/// and the takes left out because their track, playlist or file is gone.
pub(crate) fn placed_takes_status(v: &Value) -> String {
    let n = |key: &str| v[key].as_u64().unwrap_or(0);
    let left_out = crate::localized_format!("{} take(s) not placed: their track, playlist or file is no longer in the session", n("left_out"));
    if n("placed") == 0 {
        return left_out;
    }
    let mut text = crate::localized_format!("Placed {} clip(s)", n("placed"));
    if n("cut") > 0 {
        text += crate::localization::text("; the edit-locked clip was cut around the take");
    }
    if n("left_out") > 0 {
        text = format!("{text}; {left_out}");
    }
    text
}

/// The Place Take question; the command to run once Place is pressed. The question opens by itself at the end of a
/// pass, so the keyboard focus starts on Cancel (`focus`, the first frame): a Space or Enter meant for the transport
/// leaves the locked clip alone. Tab reaches Place, and Escape keeps the take off the timeline.
fn place_takes_form(ui: &mut egui::Ui, message: &str, focus: bool) -> Option<(String, Value)> {
    ui.set_max_width(340.0);
    ui.label(message);
    // Enter presses the focused button only: it is never OK by default here.
    button_row(ui, "Place", false, true, focus.then_some(DialogFocus::Cancel), ConfirmKeys::Fresh)
        .then(|| ("transport.place_held_takes".into(), json!({})))
}

/// Takes the reason a ratio was refused off the status line once its dialog is gone: it closed, also by Undo or another
/// session, or another took its place.
fn forget_refusal(app: &mut SoundApp, ctx: &egui::Context) {
    if matches!(app.dialogs.open, Some(Dialog::Elastic { refused: Some(_), .. })) {
        return;
    }
    if app.dialogs.refusal.take().is_some_and(|why| why == app.ui.status) {
        app.ui.status.clear();
        // The status line was drawn before the dialogs.
        ctx.request_repaint();
    }
}

/// Withdrawing Quit on Cancel or Escape stops a close waiting for a running clip export.
fn cancel_deferred_quit_for_dialog(app: &mut SoundApp, d: &Dialog) {
    #[cfg(not(target_arch = "wasm32"))]
    if matches!(d, Dialog::SaveChanges { then } if then.0 == "app.quit") || app.dialogs.after_save.as_ref().is_some_and(|(id, _)| id == "app.quit") {
        app.clip_export.cancel_deferred_quit();
    }
    #[cfg(target_arch = "wasm32")]
    let _ = (app, d);
}

/// Quitting without saving: the session still being read isn't opened. (Save can still be backed out of.)
fn cancel_opening_for_quit(app: &mut SoundApp, d: &Dialog, answered: bool) {
    if answered && matches!(d, Dialog::SaveChanges { then } if then.0 == "app.quit") {
        crate::opening::cancel(app);
    }
}

/// Goes on with what waited for a save, once it is `done`: a failed one goes no further, also when the session had no
/// change of its own to save.
fn run_after_save(app: &mut SoundApp, done: bool) {
    let Some((then, params)) = app.dialogs.after_save.take() else { return };
    if !done || app.engine.is_dirty() {
        // The save did not finish: what it was to carry on with does not run.
        app.dialogs.save_declined += 1;
        return;
    }
    if !app.unstored_plugins.is_empty() {
        // Saved, but without a change made in a plugin's window: ask again, now that the user can know.
        let why = "The session was saved, but a plugin's newest settings couldn't be read. Save tries again, Don't Save goes on without them.";
        app.ui.say(crate::localization::text(why).to_owned());
        app.dialogs.open = Some(Dialog::SaveChanges { then: (then, params) });
        return;
    }
    if then == "app.quit" {
        crate::opening::cancel(app);
    }
    if let Err(e) = run_then(app, &then, params, crate::opening::after_save) {
        app.ui.status = crate::localization::error_text(&e);
        app.dialogs.save_declined += 1;
    }
}

fn new_tracks_form(app: &mut SoundApp, ui: &mut egui::Ui, tracks: &mut new_tracks::NewTracks, enter: bool) -> Option<(String, Value)> {
    if tracks.rows.iter().any(|row| soundcraft_model::TrackKind::from_id(&row.kind) == Some(soundcraft_model::TrackKind::Audio)) {
        app.probe_input_width();
    }
    tracks.show(ui, enter).map(|params| ("track.new".into(), params))
}

fn relink_form(form: &mut Dialog, ui: &mut egui::Ui, services: &crate::Services, enter: bool) -> Option<(String, Value)> {
    let Dialog::RelinkAudio { source, name, path, confirmed, error } = form else { return None };
    ui.label(name.as_str());
    ui.caption(crate::localization::text("Keep the selected file available. Matching missing references will share this link."));
    ui.horizontal(|ui| {
        let field = egui::TextEdit::singleline(path).desired_width(320.0).hint_text(crate::localization::text("Audio file"));
        if ui.add(field).changed() {
            *confirmed = false;
            error.clear();
        }
        if let Some(pick) = &services.pick_open
            && ui.action(crate::localization::text("Browse…")).clicked()
            && let Some(selected) = pick("media.relink", &[])
        {
            *confirmed = false;
            match selected.into_os_string().into_string() {
                Ok(file) => {
                    *path = file;
                    error.clear();
                }
                Err(_) => {
                    path.clear();
                    *error = crate::localization::text("The selected path is not valid Unicode.").to_string();
                }
            }
        }
    });
    crate::widgets::checkbox(ui, confirmed, crate::localization::text("I have checked that this is the original audio"));
    if !error.is_empty() {
        use craft_ui::contract::Show as _;
        craft_ui::notices::Notice::new(craft_theme::variant::Tone::Bad, error.clone()).announce(Politeness::Polite).show(ui);
    }
    let ready = *confirmed && !path.trim().is_empty();

    dialog_buttons(ui, "Relink Audio", enter, ready, false, ConfirmKeys::Fresh)
        .then(|| ("media.relink".into(), json!({"source": source.0, "path": path, "allow_unverified": true})))
}

/// Whether saving with `cmd` would replace changes made to the session's file outside this session.
fn save_finds_changes(e: &Engine, cmd: &str, params: &Value) -> bool {
    if params["replace"] == true {
        return false;
    }
    let path = params["path"].as_str().or(e.path.as_deref());
    path.is_some_and(|path| soundcraft_engine::io::changed_on_disk(e, cmd, &soundcraft_engine::io::written_file(cmd, path)))
}

/// The path prompt that saves the session beside its own file, which `cmd` was going to replace, under a free name.
fn save_beside(e: &Engine, cmd: &str) -> Dialog {
    let own = std::path::Path::new(e.path.as_deref().unwrap_or_default());
    let stem = own.file_stem().unwrap_or_default().to_string_lossy();
    let named = |n: u32| own.with_file_name(format!("{stem} {n}.scraft"));
    let path = (2..1000).map(named).find(|p| !p.exists()).unwrap_or_else(|| named(1000));
    Dialog::PathPrompt {
        cmd: if cmd == "session.save_copy" { cmd } else { "session.save_as" }.into(),
        title: "Save Session As".into(),
        path: path.display().to_string(),
        key: "path".into(),
    }
}

fn submit_dialog(app: &mut SoundApp, ctx: &egui::Context, d: &mut Dialog, cmd: &str, params: Value) -> (bool, bool) {
    #[cfg(not(target_arch = "wasm32"))]
    if cmd == "file.export_clips" {
        crate::clip_export::start(app, ctx, &params);
        return (d.floats(), true);
    }
    let Dialog::TrackBounce(request) = d else {
        return run_dialog_action(app, d, cmd, params);
    };
    if let Err(error) = crate::track_bounce::start(app, ctx, &params) {
        request.reject(params, error.clone());
        app.ui.say(error);
        return (true, false);
    }
    (false, true)
}

/// Runs the command dialog `d`'s OK chose, and returns whether `d` stays open and whether the command went through.
fn run_dialog_action(app: &mut SoundApp, d: &mut Dialog, cmd: &str, mut params: Value) -> (bool, bool) {
    // A new send starts at the Sends Default to preference, as from the send menu; re-targeting keeps the send's level.
    if let Dialog::SendToNewTrack(d) = d
        && d.new_send
    {
        params["level_db"] = json!(app.ui.sends_default.level_db());
    }
    if cmd == "file.import_audio" {
        // Decoded in the background so a long file doesn't freeze the app (#597).
        crate::import::start(app, params);
        return (d.floats(), true);
    }
    if cmd == "file.import_video" {
        // Read, and its soundtrack decoded, in the background too (#2252).
        crate::import::start_video(app, params);
        return (d.floats(), true);
    }
    if cmd == "file.import_dawproject" {
        crate::import::start_dawproject(app, params);
        return (d.floats(), true);
    }
    // Asked once: a load with `use_sources` has its answer.
    let (path, answered) = (params["path"].clone(), !params["use_sources"].is_null());
    match run_then(app, cmd, params, if matches!(d, Dialog::SaveChanges { .. }) { crate::opening::answer } else { crate::opening::run }) {
        Ok(v) => {
            // A save that couldn't copy a file asks for it back and for another save: closing or replacing the
            // session now would hide that, and lose the audio the next save needs.
            if cmd.starts_with("session.save") && crate::app::save_left_audio_out(&v) {
                app.dialogs.after_save = None;
                app.dialogs.pending_session = None;
            }
            report(app, cmd, &v);
            if !answered {
                old_preset::ask(app, cmd, &path, &v);
            } else if v["warning"].is_null() {
                // Replaces the first load's request to load the sound again, and keeps what the recall did about its
                // sends (a send left out, a bus made), which `run` has already said.
                let loaded = crate::localization::text("Track preset loaded with its sound").to_owned();
                app.ui.say(match crate::track_presets::result_note(&v) {
                    Some(note) => format!("{loaded} · {note}"),
                    None => loaded,
                });
            }
            // As with a new bus, a new send opens its Send window, so its fader is on screen.
            if let Dialog::SendToNewTrack(d) = d
                && d.new_send
            {
                app.ui.send_window = Some((d.track, d.slot));
            }
        }
        Err(e) => {
            app.ui.status = crate::localization::error_text(&e);
            // Don't Save (or Revert) carried on with an action that failed.
            app.dialogs.save_declined += u64::from(matches!(d, Dialog::SaveChanges { .. }));
            if let Dialog::RelinkAudio { error, .. } = d {
                *error = app.ui.status.clone();
                return (true, false);
            }
            // Elastic Properties stays open too, with the reason under its field: the clips can't be stretched that far.
            if let Dialog::Elastic { ratio: Some(ratio), refused, .. } = d {
                let why = crate::mix_window::drop_notice::reason(&e);
                app.ui.say(why.clone());
                app.dialogs.refusal = Some(why.clone());
                *refused = Some((*ratio, why));
                return (true, false);
            }
            // A floating window (Strip Silence) stays open as it does on success, so the selection or settings can be
            // corrected. A group the command refuses (a name already in use) keeps its form, so what was typed and
            // ticked can be corrected instead of entered again.
            return (d.floats() || matches!(d, Dialog::Group { .. }), false);
        }
    }
    (d.floats(), true)
}

/// The whole-number range a number dialog's command takes, if it takes only whole numbers.
fn whole_count(cmd: &str) -> Option<(f64, f64)> {
    (cmd == "edit.repeat").then_some((1.0, 999.0))
}

/// The parameters a number dialog sends: a whole-number command gets its value rounded into range.
fn number_params(cmd: &str, key: &str, value: f64) -> Value {
    let value = match whole_count(cmd) {
        Some((low, high)) if value.is_finite() => value.round().clamp(low, high),
        Some((low, _)) => low,
        None => value,
    };
    if key == "by_seconds" { json!({"by": {"seconds": value}}) } else { json!({key: value}) }
}

/// Runs a dialog's command, or what `SaveChanges` carries on with, through `open`.
fn run_then(app: &mut SoundApp, cmd: &str, params: Value, open: fn(&mut SoundApp, &str, Value) -> Result<Value, String>) -> Result<Value, String> {
    if cmd == OPEN_PENDING {
        open_pending_session(app);
        return Ok(Value::Null);
    }
    // Save Changes can be answered after a publication began: the quit waits for it, like a window close.
    if cmd == "app.quit" && crate::bounce::defer_close(app) {
        // Don't Save was the answer: the quit that follows the write doesn't ask again.
        app.bounce_close_decided = true;
        return Ok(Value::Null);
    }
    open(app, cmd, params)
}

/// Cancel/OK row; returns true when OK was pressed (or Enter).
/// One flag per `GROUP_ATTRIBUTES` entry: whether `names` holds it.
fn attribute_flags<S: AsRef<str>>(names: &[S]) -> Vec<bool> {
    soundcraft_engine::cmd::GROUP_ATTRIBUTES.iter().map(|a| names.iter().any(|n| n.as_ref() == a.id)).collect()
}

/// The name a group attribute's checkbox shows and is read by: "Main volume", or for a per-slot
/// control, its slot's letter in it ("Send C level").
fn attribute_name(a: &soundcraft_engine::cmd::GroupAttribute) -> String {
    let Some(slot) = a.slot else { return crate::localization::text(a.label).to_owned() };
    let letter = char::from(b'A' + slot as u8);
    match a.label {
        "Insert {} controls" => crate::localized_format!("Insert {} controls", letter),
        "Insert {} bypass" => crate::localized_format!("Insert {} bypass", letter),
        "Send {} level" => crate::localized_format!("Send {} level", letter),
        "Send {} mute" => crate::localized_format!("Send {} mute", letter),
        "Send {} pan" => crate::localized_format!("Send {} pan", letter),
        other => other.replace("{}", &letter.to_string()),
    }
}

/// The group attributes shown under `section`, with their index in `GROUP_ATTRIBUTES`.
fn in_section(section: &str) -> impl Iterator<Item = (usize, &'static soundcraft_engine::cmd::GroupAttribute)> + '_ {
    soundcraft_engine::cmd::GROUP_ATTRIBUTES.iter().enumerate().filter(move |(_, a)| a.section == section)
}

/// The group dialog's Attributes: a checkbox per control the group can link, under its section's
/// heading. Per-slot sections (Inserts A–J, Sends A–J) sit side by side, a row per slot. Each box
/// is named by its own label, which says the slot and control ("Insert A bypass").
fn group_attribute_boxes(ui: &mut egui::Ui, flags: &mut [bool]) {
    let attrs = soundcraft_engine::cmd::GROUP_ATTRIBUTES;
    let mut sections: Vec<&'static str> = Vec::new();
    for a in attrs {
        if !sections.contains(&a.section) {
            sections.push(a.section);
        }
    }
    ui.add_space(4.0);
    ui.caption(egui::RichText::new(crate::localization::text("Attributes")).strong());
    let mut i = 0;
    while let Some(&section) = sections.get(i) {
        let per_slot = in_section(section).any(|(_, a)| a.slot.is_some());
        if !per_slot {
            ui.caption(crate::localization::text(section));
            ui.horizontal_wrapped(|ui| {
                for (k, a) in in_section(section) {
                    if let Some(on) = flags.get_mut(k) {
                        crate::widgets::checkbox(ui, on, &attribute_name(a));
                    }
                }
            });
            i += 1;
            continue;
        }
        // The per-slot sections that follow each other, side by side.
        let mut run = Vec::new();
        while let Some(&next) = sections.get(i).filter(|n| in_section(n).any(|(_, a)| a.slot.is_some())) {
            run.push(next);
            i += 1;
        }
        ui.horizontal_top(|ui| {
            for section in run {
                ui.vertical(|ui| {
                    ui.caption(crate::localization::text(section));
                    egui::Grid::new(("group_attributes", section)).spacing(vec2(8.0, 2.0)).show(ui, |ui| {
                        let mut row = None;
                        for (k, a) in in_section(section) {
                            if row.is_some() && row != a.slot {
                                ui.end_row();
                            }
                            row = a.slot;
                            if let Some(on) = flags.get_mut(k) {
                                crate::widgets::checkbox(ui, on, &attribute_name(a));
                            }
                        }
                        ui.end_row();
                    });
                });
            }
        });
    }
}

/// Where the group dialog keeps the id of its Preset name field.
fn attribute_preset_field_key() -> egui::Id {
    egui::Id::unique("group_attribute_preset_field")
}

/// Whether the group dialog's Preset name field has the keyboard: Enter there saves the preset, not the group.
fn preset_name_focused(ctx: &egui::Context) -> bool {
    let field: Option<egui::Id> = ctx.memory(|m| m.data.get_temp(attribute_preset_field_key()));
    field.is_some() && ctx.memory(|m| m.focused()) == field
}

/// Where the group dialog keeps what its last preset save did, while it stays open.
fn attribute_preset_outcome_key() -> egui::Id {
    egui::Id::unique("group_attribute_preset_outcome")
}

/// Where the group dialog keeps its attribute presets. The space keeps the folder apart from every
/// plugin's preset folder, whose names `preset_folder_name` writes without one.
fn attribute_preset_dir(app: &SoundApp) -> Option<std::path::PathBuf> {
    app.preset_dir.as_ref().map(|d| d.join("Group Attributes"))
}

/// The group dialog's attribute presets: a list that sets the boxes from a saved preset, and a name
/// field with Save preset that saves the boxes as one. Both run the engine's preset commands, so
/// the CLI and agents read and write the same files.
fn group_attribute_presets(app: &mut SoundApp, ui: &mut egui::Ui, flags: &mut [bool]) {
    let Some(dir) = attribute_preset_dir(app) else {
        ui.caption(crate::localization::text("User presets need the desktop app."));
        return;
    };
    let shown_key = egui::Id::unique("group_attribute_preset_shown");
    let name_key = egui::Id::unique("group_attribute_preset_name");
    let list_key = egui::Id::unique("group_attribute_preset_list");
    let outcome_key = attribute_preset_outcome_key();
    // The preset last loaded or saved, named only while the boxes still match it.
    let shown: Option<String> =
        ui.ctx().memory(|m| m.data.get_temp::<(String, Vec<bool>)>(shown_key)).filter(|(_, was)| was.as_slice() == &*flags).map(|(n, _)| n);
    let mut chosen = None;
    // The folder is read when the list opens and kept while it stays open, not every frame.
    let open = crate::controls::Picker::from_label(crate::localization::text("Attribute preset"))
        .selected_text(shown.clone().unwrap_or_else(|| crate::localization::text("None").to_owned()))
        .show_ui(ui, |ui| {
            let names: Vec<String> = ui.ctx().memory(|m| m.data.get_temp(list_key)).unwrap_or_else(|| attribute_preset_names(&dir));
            for n in &names {
                if ui.choice(shown.as_deref() == Some(n.as_str()), n).clicked() {
                    chosen = Some(n.clone());
                }
            }
            ui.ctx().memory_mut(|m| m.data.insert_temp(list_key, names));
        })
        .inner
        .is_some();
    if !open {
        ui.ctx().memory_mut(|m| m.data.remove::<Vec<String>>(list_key));
    }
    if let Some(n) = chosen {
        match app.run_quietly("track.group_attributes_load_preset", json!({"path": dir.join(format!("{n}.json")).to_string_lossy()})) {
            Ok(v) => {
                let loaded: Vec<&str> = v["attributes"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
                for (flag, on) in flags.iter_mut().zip(attribute_flags(&loaded)) {
                    *flag = on;
                }
                let now = flags.to_vec();
                ui.ctx().memory_mut(|m| {
                    m.data.insert_temp(shown_key, (n, now));
                    m.data.remove::<String>(outcome_key);
                });
            }
            Err(err) => {
                let said = format!("{}: {}", crate::localization::text("Could not load the preset"), crate::localization::error_text(&err));
                ui.ctx().memory_mut(|m| m.data.insert_temp(outcome_key, said));
            }
        }
    }
    let mut name: String = ui.ctx().memory(|m| m.data.get_temp(name_key)).unwrap_or_else(|| crate::localization::text("Group attributes").to_owned());
    let mut save = false;
    ui.horizontal(|ui| {
        let field = crate::widgets::named_text_field(
            ui.add(egui::TextEdit::singleline(&mut name).desired_width(160.0)),
            crate::localization::text("Preset name"),
        );
        // Enter in the name field saves the preset; the dialog's OK doesn't take it (see `preset_name_focused`).
        ui.ctx().memory_mut(|m| m.data.insert_temp(attribute_preset_field_key(), field.id));
        if field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            save = true;
            field.request_focus();
        }
        if ui.action(crate::localization::text("Save preset")).clicked() {
            save = true;
        }
    });
    if save {
        let clean = crate::panels::preset_name(&name);
        // The name the engine stores: a blank one falls back to the file name.
        let stored_name = if name.trim().is_empty() { clean.as_str() } else { name.trim() };
        let path = dir.join(format!("{clean}.json"));
        let on: Vec<&str> = soundcraft_engine::cmd::GROUP_ATTRIBUTES.iter().zip(flags.iter()).filter(|(_, on)| **on).map(|(a, _)| a.id).collect();
        // Another name can make the same file name ("Vox/Lead", "Vox_Lead"): keep that preset. A file that can't
        // be read says nothing about its name; the save then refuses it with the engine's reason.
        let taken = path.exists()
            && app
                .run("track.group_attributes_load_preset", json!({"path": path.to_string_lossy()}))
                .is_ok_and(|held| held["name"].as_str() != Some(stored_name));
        let saved = if taken {
            Err(crate::localization::text("Another preset already uses this file name").to_owned())
        } else {
            attribute_preset_target(&dir, &path)
                .and_then(|()| {
                    app.run("track.group_attributes_save_preset", json!({"path": path.to_string_lossy(), "name": stored_name, "attributes": on}))
                        .map(|_| ())
                })
                .map_err(|why| format!("{}: {}", crate::localization::text("Could not save the preset"), crate::localization::error_text(&why)))
        };
        app.ui.status = match saved {
            Ok(()) => {
                let now = flags.to_vec();
                ui.ctx().memory_mut(|m| m.data.insert_temp(shown_key, (clean.clone(), now)));
                crate::localized_format!("Saved preset {clean}", clean = clean)
            }
            Err(why) => why,
        };
        let said = app.ui.status.clone();
        ui.ctx().memory_mut(|m| m.data.insert_temp(outcome_key, said));
    }
    ui.ctx().memory_mut(|m| m.data.insert_temp(name_key, name));
    // What the last save did, in the dialog as a live region, so a screen reader announces a
    // refusal the status bar alone would only paint.
    if let Some(said) = ui.ctx().memory(|m| m.data.get_temp::<String>(outcome_key)) {
        let resp = ui.add(crate::controls::report_text(said));
        let _ = resp.ctx.accesskit_node_builder(resp.id, |node| node.set_live(egui::accesskit::Live::Polite));
    }
}

/// The presets in `dir`, by file name, sorted.
fn attribute_preset_names(dir: &std::path::Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|x| x == "json"))
                .filter_map(|p| p.file_stem().and_then(std::ffi::OsStr::to_str).map(str::to_string))
                .filter(|n| !n.starts_with('.'))
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

/// Make sure a preset save writes inside the preset folder: the folder must be a real directory
/// (made if missing) and the preset, if it exists, a real file, not a link to somewhere else.
fn attribute_preset_target(dir: &std::path::Path, path: &std::path::Path) -> Result<(), String> {
    match std::fs::symlink_metadata(dir) {
        Ok(meta) if meta.file_type().is_dir() => {}
        Ok(_) => return Err("the preset folder is not a directory".into()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => std::fs::create_dir_all(dir).map_err(|e| e.to_string())?,
        Err(error) => return Err(error.to_string()),
    }
    match std::fs::symlink_metadata(path) {
        Ok(meta) if !meta.file_type().is_file() => Err("the preset is not a regular file".into()),
        _ => Ok(()),
    }
}

/// The params of the group dialog's OK. A new group always says what it links; a Modify or a
/// Duplicate (`new` false) sends `attributes` only when they changed, so saved names this build
/// doesn't know survive it.
fn group_params(
    new: bool,
    name: &str,
    edit: bool,
    mix: bool,
    members: &[(u64, String, bool)],
    attributes: &[bool],
    attributes_were: &[bool],
) -> Value {
    let ids: Vec<u64> = members.iter().filter(|m| m.2).map(|m| m.0).collect();
    let mut params = json!({"name": name, "edit": edit, "mix": mix, "tracks": ids});
    if new || attributes != attributes_were {
        let names: Vec<&str> = soundcraft_engine::cmd::GROUP_ATTRIBUTES.iter().zip(attributes).filter(|(_, on)| **on).map(|(a, _)| a.id).collect();
        params["attributes"] = json!(names);
    }
    params
}

/// The AFL/PFL path prompt's body. OK opens I/O Setup on the AFL/PFL Path row; Cancel leaves the
/// solo mode as it is. Whether the prompt stays open.
fn afl_pfl_path_prompt(app: &mut SoundApp, ui: &mut egui::Ui, enter: bool) -> bool {
    ui.set_max_width(340.0);
    ui.label(crate::localization::text("AFL and PFL need an AFL/PFL path. Open I/O Setup to choose one?"));
    let ok = buttons(ui, "OK", enter);
    if ok {
        // The focus goes to the AFL/PFL Path row, not back to what had it when the prompt opened.
        app.dialogs.focused_at_open = None;
        app.dialogs.return_focus = None;
        app.ui.show_io_setup = true;
        app.focus_afl_pfl_path = true;
    }
    !ok
}

fn buttons(ui: &mut egui::Ui, ok: &str, enter: bool) -> bool {
    buttons_enabled(ui, ok, enter, true)
}

/// True when the widget with the keyboard focus is on `layer`. A focused widget egui hasn't drawn yet took the focus in
/// this pass (a craft-ui checkbox registers at the end of it), so it keeps it; one that is gone loses it by the next.
pub(crate) fn focus_is_on_layer(ctx: &egui::Context, layer: egui::LayerId) -> bool {
    ctx.memory(|m| m.focused()).is_some_and(|id| ctx.read_response(id).is_none_or(|r| r.layer_id == layer))
}

/// Save Track Preset's OK, when `save` is asked of a dialog that is still `keep`ing open: the dialog is saved, asks to
/// replace, or stays open with the error. Whether it stays open.
fn finish_track_preset_save(app: &mut SoundApp, ctx: &egui::Context, d: &mut Dialog, save: bool, keep: bool) -> bool {
    if !save || !keep {
        return keep;
    }
    let Dialog::SaveTrackPreset { track, name, dir, confirm, error } = d else {
        return true;
    };
    match crate::track_presets::save(app, *track, name, dir, *confirm) {
        Ok(true) => return false,
        Ok(false) => *confirm = true,
        Err(e) => {
            (*confirm, *error) = (false, Some(e));
            refocus_name_field(ctx);
        }
    }
    true
}

/// `focus_is_on_layer` for a dialog's window: also true while a list or edit menu one of its controls opened is up,
/// including on the pass a Craft menu opens and moves focus to a foreground layer above `window` (before
/// `craft_popup_open` sees it on the next pass).
pub(crate) fn focus_is_in_dialog(ctx: &egui::Context, window: egui::LayerId) -> bool {
    crate::framework::any_popup_open(ctx)
        || focus_is_on_layer(ctx, window)
        || ctx.memory(|m| m.focused()).is_some_and(|id| ctx.read_response(id).is_some_and(|r| r.layer_id.order > window.order))
}

/// Whether this pass's only Enter or Space presses are a held key's repeats, which egui takes as clicks on the focused
/// button too.
pub(crate) fn only_key_repeats(ui: &egui::Ui) -> bool {
    // A shared button has already taken its key out of egui's events: the routed ones still hold it.
    let routed = craft_ui::runtime::keys::pass_events(ui.ctx());
    ui.input(|i| {
        let mut repeats = routed.iter().map(|(_, e)| e).chain(&i.events).filter_map(|e| match e {
            egui::Event::Key { key: egui::Key::Enter | egui::Key::Space, pressed: true, repeat, .. } => Some(*repeat),
            _ => None,
        });
        repeats.next().is_some_and(|first| first && repeats.all(|r| r))
    })
}

/// Makes a shown dialog window behave as a modal dialog for the keyboard and assistive technology. Call it every
/// frame the window shows, after its contents:
/// - the window is reported as `role` (`Dialog`, or `AlertDialog` for a question that interrupts) and modal;
/// - it is egui's modal layer, so the focus stays inside it;
/// - while nothing inside it has the focus, the focus moves to its first control, so screen readers announce the
///   dialog. Dialogs with a default button give it the focus themselves (see `buttons_with_focus`).
///
/// Tab goes round inside the dialog once the runtime keeps Tab in an app's own modal layer (storytold/craft-libs#3721);
/// until then it stops at the dialog's last control.
pub(crate) fn modal(ctx: &egui::Context, window: &egui::Response, role: egui::accesskit::Role) {
    ctx.accesskit_node_builder(window.id, |b| {
        b.set_role(role);
        b.set_modal();
    });
    ctx.memory_mut(|m| m.set_modal_layer(window.layer_id));
    if !focus_is_in_dialog(ctx, window.layer_id) {
        let first = ctx.memory(|m| m.focus_candidates().iter().find(|c| c.layer == window.layer_id).map(|c| c.id));
        if let Some(first) = first {
            ctx.memory_mut(|m| m.request_focus(first));
        }
    }
}

/// `buttons`, but a greyed-out OK when the dialog's values can't be submitted yet. Cancel always works.
pub(crate) fn buttons_enabled(ui: &mut egui::Ui, ok: &str, enter: bool, ready: bool) -> bool {
    buttons_with_focus(ui, ok, enter, ready, DialogFocus::Ok, ConfirmKeys::Fresh)
}

/// Makes the window of dialog `d` modal (see `modal`), if `d` keeps the focus.
fn hold_focus(ctx: &egui::Context, d: &Dialog, window: Option<&egui::Response>) {
    if let Some(window) = window.filter(|_| d.keeps_focus()) {
        // A question about unsaved changes, a file changed elsewhere or an older preset's sound interrupts, so it is an alert; the rest are ordinary dialogs.
        let alert = matches!(d, Dialog::SaveChanges { .. } | Dialog::FileChanged { .. } | Dialog::OldPreset { .. });
        modal(ctx, window, if alert { egui::accesskit::Role::AlertDialog } else { egui::accesskit::Role::Dialog });
    }
}

/// Which of a dialog's buttons takes the focus while nothing in the dialog has it.
#[derive(Clone, Copy, PartialEq)]
enum DialogFocus {
    Ok,
    Cancel,
}

/// `buttons_enabled` with the focus on `focus` while nothing in the dialog has it, so a screen reader announces the
/// dialog and Enter still presses OK, as it did with no focus. While OK is greyed out, Cancel takes the focus.
fn buttons_with_focus(ui: &mut egui::Ui, ok: &str, enter: bool, ready: bool, focus: DialogFocus, keys: ConfirmKeys) -> bool {
    let focus = if ready { focus } else { DialogFocus::Cancel };
    let unfocused = !focus_is_in_dialog(ui.ctx(), ui.layer_id());
    button_row(ui, ok, enter, ready, unfocused.then_some(focus), keys)
}

/// `buttons` for a question that puts the keyboard focus on OK as it opens (`focus`, its first frame): OK takes
/// only a fresh Enter or Space, the pointer, or an assistive-technology click. egui presses a focused button on a repeated key too, so an Enter
/// still held from the action that opened the question would otherwise answer it.
fn buttons_focused(ui: &mut egui::Ui, ok: &str, enter: bool, focus: bool) -> bool {
    dialog_buttons(ui, ok, enter, true, focus, ConfirmKeys::Fresh)
}

/// How a dialog's confirm button takes the keyboard: `Fresh` drops a held key's repeats, `Session` is Strip Silence's
/// floating window, whose default action observes the session's key filter first.
#[derive(Clone, Copy, PartialEq)]
enum ConfirmKeys {
    Fresh,
    /// Group alone accepts a held Enter on its already focused OK.
    Group,
    Session,
}

fn dialog_buttons(ui: &mut egui::Ui, ok: &str, enter: bool, ready: bool, focus: bool, keys: ConfirmKeys) -> bool {
    button_row(ui, ok, enter, ready, focus.then_some(DialogFocus::Ok), keys)
}

fn button_row(ui: &mut egui::Ui, ok: &str, enter: bool, ready: bool, focus: Option<DialogFocus>, keys: ConfirmKeys) -> bool {
    let modal = !matches!(keys, ConfirmKeys::Session);
    let mut pressed = enter && ready;
    let mut canceled = false;
    // Craft routes focused key presses before the host sees its remaining
    // events. Inspect the routed events too, including simultaneous assistive
    // actions, so a held key can never confirm a destructive question.
    let events = if modal { craft_ui::runtime::keys::pass_events(ui.ctx()) } else { Vec::new() };
    let (held_key_only, fresh_plain, repeated_enter) = ui.input(|i| {
        let mut any = false;
        let mut fresh = false;
        let mut plain = false;
        let mut repeated_enter = false;
        for event in events.iter().map(|(_, event)| event).chain(&i.events) {
            if let egui::Event::Key { key: egui::Key::Enter | egui::Key::Space, pressed: true, repeat, modifiers, .. } = event {
                any = true;
                repeated_enter |= *repeat && modifiers.is_none() && matches!(event, egui::Event::Key { key: egui::Key::Enter, .. });
                fresh |= !repeat;
                plain |= !repeat && modifiers.is_none();
            }
        }
        (modal && any && !fresh, modal && plain, repeated_enter)
    });
    ui.rule();
    ui.horizontal(|ui| {
        let cancel = crate::localization::text("Cancel");
        let cancel = if matches!(keys, ConfirmKeys::Session) { ui.button(cancel) } else { ui.action(cancel) };
        if focus == Some(DialogFocus::Cancel) {
            cancel.request_focus();
        }
        // A held key does not answer a question. The filter drops keyboard repeats only: a pointer
        // click or an assistive-technology click in such a frame still does.
        let pressed_now = |r: &egui::Response| {
            let assistive = r.ctx.input(|i| i.has_accesskit_action_request(r.id, egui::accesskit::Action::Click))
                || events.iter().any(|(_, event)| match event {
                    egui::Event::AccessKitActionRequest(request) => {
                        request.action == egui::accesskit::Action::Click && request.target_node == r.id.accesskit_id()
                    }
                    _ => false,
                });
            // A dialog can replace another between two presses, before Craft
            // has registered its new stop. Only honor the key if this button
            // already held the focus when it arrived.
            let keyed = fresh_plain && r.enabled() && r.has_focus() && !r.gained_focus();
            keyed || r.clicked() && (r.clicked_by(egui::PointerButton::Primary) || assistive || !held_key_only)
        };
        if pressed_now(&cancel) {
            canceled = true;
            ui.ctx().memory_mut(|m| m.data.insert_temp(egui::Id::unique("dlg_cancel"), true));
        }
        let label = crate::localization::text(ok);
        // Strip Silence floats over a live session. Its default action must
        // observe the session's key filter before deciding whether to run.
        // An OK that changes its meaning, as Bounce does to Replace, is another button: it doesn't keep the focus.
        let r = ui
            .push_id(ok, |ui| {
                if matches!(keys, ConfirmKeys::Session) {
                    let t = Tokens::current();
                    let label = egui::RichText::new(label).strong().color(t.on_selection);
                    ui.add_enabled(ready, egui::Button::new(label).fill(t.accent))
                } else {
                    ui.add_enabled_control(ready, crate::widgets::primary_button(label))
                }
            })
            .inner;
        if focus == Some(DialogFocus::Ok) {
            r.request_focus();
        }
        let group_repeat = keys == ConfirmKeys::Group && repeated_enter && r.enabled() && r.has_focus() && !r.gained_focus();
        if pressed_now(&r) || group_repeat {
            pressed = true;
        }
    });
    pressed && !canceled
}

/// The Rename Bus or Rename Output dialog's body: the setup.io rename it submits. OK stays
/// disabled while the name is empty or unchanged, since the engine would refuse either. A
/// stored name with surrounding spaces counts as unchanged until the text is edited, so
/// confirming it untouched does not trim it. `old` is the name the dialog opened with and `current` the name the path
/// has now, which the rename addresses.
fn rename_path_action(ui: &mut egui::Ui, bus: bool, old: &str, current: &str, name: &mut String, enter: bool) -> Option<(String, Value)> {
    name_field(ui, name);
    let new_name = name.trim();
    let ready = !new_name.is_empty() && new_name != old && name.as_str() != old;
    let action_name = if bus { "rename_bus" } else { "rename_output" };
    dialog_buttons(ui, "OK", enter, ready, false, ConfirmKeys::Fresh)
        .then(|| ("setup.io".into(), json!({"action": action_name, "name": current, "new_name": new_name})))
}

/// Set once a dialog's name field has taken the focus; a dialog's first frame clears it.
fn name_field_focused_id() -> egui::Id {
    egui::Id::unique("dialog_name_field_focused")
}

/// Has `name_field` take the focus again next pass, in a dialog that goes back to it.
pub(crate) fn refocus_name_field(ctx: &egui::Context) {
    ctx.data_mut(|d| d.insert_temp(name_field_focused_id(), false));
}

/// A name field that takes the focus with its text selected when its dialog opens, so typing replaces the old name.
/// It takes the focus only then, and after an Enter in it that leaves the dialog open: Tab can move it to Cancel or
/// OK, and Enter presses the button it is on.
pub(crate) fn name_field(ui: &mut egui::Ui, name: &mut String) {
    let mut out = egui::TextEdit::singleline(name).show(ui);
    let _ = crate::widgets::named_text_field(out.response.response.clone(), crate::localization::text("Name"));
    // Not in a pass with an Enter in its input: a single-line field gives the focus up on Enter, and the Enter that
    // opened the dialog can still be in its first frame's input.
    let focused = ui.ctx().data(|d| d.get_temp::<bool>(name_field_focused_id())).unwrap_or(false);
    if !focused && !ui.input(|i| i.key_pressed(egui::Key::Enter)) {
        ui.ctx().data_mut(|d| d.insert_temp(name_field_focused_id(), true));
        out.response.request_focus();
        let all = egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(name.chars().count()));
        out.state.cursor.set_char_range(Some(all));
        out.state.store(ui.ctx(), out.response.id);
    }
    // Enter in the field gives the focus up. When OK isn't ready the dialog stays open, so the field takes the focus
    // back next frame and typing goes on in it; a dialog that closes isn't drawn again. A Tab or a click away is kept.
    if out.response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
        ui.ctx().data_mut(|d| d.insert_temp(name_field_focused_id(), false));
    }
}

/// The command the Unloop dialog runs: Remove (`remove`) or Flatten.
fn unloop_action(clips: &[ClipId], remove: bool) -> (String, Value) {
    ("clip.unloop".into(), json!({"clips": clips, "mode": if remove { "remove" } else { "flatten" }}))
}

/// The command the tempo-change dialog runs on OK.
fn tempo_change_action(at: Samples, bpm: f64) -> (String, Value) {
    ("event.tempo".into(), json!({"bpm": bpm, "at": at}))
}

/// The `clip.loop` params the Clip Looping dialog's OK sends; None while the typed length does not
/// read as a duration longer than zero. An untouched length field sends the exact length it was
/// filled with, which its text can round. `fit` asks the engine to stretch the clip to a whole
/// number of beats first, so its copies land on the tempo grid.
fn loop_params(s: &Session, fields: &LoopFields) -> Option<Value> {
    let LoopFields { by, count, length, format, start, filled, fit } = fields;
    let (count, format, start, fit) = (*count, *format, *start, *fit);
    let mut params = match *by {
        LoopBy::Count => json!({"count": count}),
        LoopBy::Length if *length == filled.0 => json!({"length": filled.1}),
        LoopBy::Length => loop_length(s, length, format, start).filter(|l| *l > 0).map(|l| json!({"length": l}))?,
        LoopBy::Fill => json!({"fill": true}),
    };
    if fit {
        params["fit"] = Value::Bool(true);
    }
    Some(params)
}

/// A duration typed in `format`, the way `format_length` writes it, for a span that starts at `start`.
fn loop_length(s: &Session, text: &str, format: soundcraft_time::TimeFormat, start: Samples) -> Option<Samples> {
    typed_length(s, text, format, start, false)
}

/// A duration typed in `format`, the way `format_length` writes it, or `None` when the text is not
/// one. Bars|Beats are counted in the meter at the span's start, as `format_length` counts them:
/// forward from `anchor` for a span that starts there, or back from it (`before`) for one that ends
/// there, as a pre-roll does; a span that would reach back past the session start is counted forward
/// from zero, the way the Transport window shows it.
pub(crate) fn typed_length(s: &Session, text: &str, format: soundcraft_time::TimeFormat, anchor: Samples, before: bool) -> Option<Samples> {
    if format != soundcraft_time::TimeFormat::BarsBeats {
        return soundcraft_time::parse_position(text, format, s.sample_rate, &s.tempo, s.frame_rate, 0, 0).ok().filter(|l| *l >= 0);
    }
    let parts: Vec<i64> = text.split(['|', '.', ' ']).filter(|p| !p.is_empty()).map(str::parse::<i64>).collect::<Result<_, _>>().ok()?;
    if parts.is_empty() || parts.len() > 3 || parts.iter().any(|p| *p < 0) {
        return None;
    }
    // Zero is zero samples, also from a point between two ticks, which the tick round trip would move.
    if parts.iter().all(|p| *p == 0) {
        return Some(0);
    }
    let at = s.tempo.samples_to_ticks(anchor, s.sample_rate);
    let part = |i: usize, unit: i64| parts.get(i).copied().unwrap_or(0).checked_mul(unit);
    let ticks_in =
        |meter: soundcraft_time::MeterEvent| part(0, meter.ticks_per_bar())?.checked_add(part(1, meter.ticks_per_beat())?)?.checked_add(part(2, 1)?);
    if before {
        // `format_length` counts in the meter at the span's start, so the meter is the one whose
        // stretch holds the start it gives; the meter at `anchor` when none does.
        let meters = s.tempo.meters();
        let counted = (0..meters.len()).rev().filter(|i| meters[*i].tick <= at).find_map(|i| {
            let from = at.checked_sub(ticks_in(meters[i])?)?;
            let next = meters.get(i + 1).map_or(i64::MAX, |m| m.tick);
            (from < next && (i == 0 || from >= meters[i].tick)).then_some(from)
        });
        let from = match counted {
            Some(from) => from,
            None => at.checked_sub(ticks_in(s.tempo.meter_at_tick(at))?)?,
        };
        // Past the session start the span is counted forward from zero, in the meter there.
        return Some(if from >= 0 {
            anchor.saturating_sub(s.tempo.tick_to_samples(from, s.sample_rate))
        } else {
            s.tempo.tick_to_samples(ticks_in(s.tempo.meter_at_tick(0))?, s.sample_rate)
        });
    }
    let ticks = ticks_in(s.tempo.meter_at_tick(at))?;
    Some(s.tempo.tick_to_samples(at.checked_add(ticks)?, s.sample_rate).saturating_sub(anchor))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dialogs::new_tracks::set_new_track_kind;

    #[test]
    fn midi_filter_only_mode_reopens_the_selected_kinds() {
        let mut engine = Engine::default();
        engine.execute("setup.midi_input_filter", &json!({"mode": "only", "kinds": ["notes", "cc"]})).unwrap();
        let mut dialogs = Dialogs::default();
        assert!(dialogs.open_for_command(&engine, "setup.midi_input_filter"));
        assert!(
            matches!(&dialogs.open, Some(Dialog::MidiInputFilter { mode, kinds, .. }) if mode == "only" && kinds[0] && kinds[5] && kinds.iter().enumerate().all(|(i, selected)| *selected == (i == 0 || i == 5)))
        );
    }

    #[test]
    fn the_repeat_dialog_sends_a_whole_count_in_range() {
        for (typed, sent) in [(2.5, 3.0), (2.4, 2.0), (0.2, 1.0), (-4.0, 1.0), (1500.0, 999.0), (f64::NAN, 1.0)] {
            assert_eq!(number_params("edit.repeat", "count", typed), json!({"count": sent}), "typed {typed}");
        }
        // Other number dialogs keep their fractions.
        assert_eq!(number_params("midi.transpose", "semitones", 2.5), json!({"semitones": 2.5}));
        assert_eq!(number_params("edit.shift", "by_seconds", 0.25), json!({"by": {"seconds": 0.25}}));
    }

    /// Opens and settles the dialog for a chosen desktop operating system.
    fn tracks_dialog(os: egui::os::OperatingSystem) -> (egui::Context, SoundApp) {
        let ctx = egui::Context::default();
        ctx.set_os(os);
        crate::framework::install_headless(&ctx);
        crate::fonts::install(&ctx, true);
        let mut app = SoundApp::new(Engine::default(), None, crate::Services::default());
        assert!(app.dialogs.open_for_command(&app.engine, "track.new"));
        for _ in 0..3 {
            dialog_frame(&ctx, &mut app, vec![]);
        }
        (ctx, app)
    }

    /// Runs one dialog frame with synthetic input events.
    fn dialog_frame(ctx: &egui::Context, app: &mut SoundApp, events: Vec<egui::Event>) {
        let raw =
            egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(1600.0, 1000.0))), events, ..Default::default() };
        let mut output = ctx.run_ui(raw, |ui| {
            crate::shortcuts::handle(app, ui.ctx());
            show(app, ui);
        });
        output.textures_delta.clear();
    }

    /// A session that fails to open leaves its error on the status line also when the transport
    /// was armed for recording: the stop comes before the open, not as a request after it.
    #[test]
    fn a_failed_open_keeps_its_error_with_record_ready_armed() {
        let mut app = SoundApp::new(Engine::default(), None, crate::Services::default());
        app.run("track.new", json!({"name": "Vox", "kind": "audio", "format": "mono"})).unwrap();
        app.run("mix.record_arm", json!({"value": true})).unwrap();
        app.run("transport.record_ready", json!({})).unwrap();
        app.handle_transport(1.0 / 60.0);
        assert!(app.record_ready());
        app.dialogs.pending_session = Some(("broken.sc".into(), b"not a session".to_vec()));
        open_pending_session(&mut app);
        let status = app.ui.status.clone();
        assert!(!status.starts_with("Opened") && !status.starts_with("Record Ready"), "{status}");
        app.handle_transport(1.0 / 60.0);
        assert_eq!(app.ui.status, status, "nothing later replaces the result of the open");
    }

    /// Constructs one non-repeating key-press event for dialog tests.
    fn key(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }
    }

    /// Returns every editable value from the active New Tracks row.
    fn track_fields(app: &SoundApp) -> (u32, &str, &str, &str, &str) {
        match app.dialogs.open.as_ref().unwrap() {
            Dialog::NewTracks(tracks) => {
                let row = tracks.active_row().unwrap();
                (row.count, &row.format, &row.kind, &row.timebase, &row.name)
            }
            other => panic!("unexpected dialog: {other:?}"),
        }
    }

    /// Opening selects the count, and bare arrows adjust it within its bounds.
    #[test]
    fn new_tracks_focus_selects_count_and_arrows_clamp_it() {
        let (ctx, mut app) = tracks_dialog(egui::os::OperatingSystem::Mac);
        dialog_frame(&ctx, &mut app, vec![egui::Event::Text("7".into())]);
        assert_eq!(track_fields(&app).0, 7, "typing must replace the selected initial value");
        dialog_frame(&ctx, &mut app, vec![key(egui::Key::ArrowUp, egui::Modifiers::NONE)]);
        assert_eq!(track_fields(&app).0, 8);
        dialog_frame(&ctx, &mut app, vec![key(egui::Key::ArrowDown, egui::Modifiers::NONE)]);
        assert_eq!(track_fields(&app).0, 7);
        if let Some(Dialog::NewTracks(tracks)) = &mut app.dialogs.open {
            tracks.rows[0].count = 128;
        }
        dialog_frame(&ctx, &mut app, vec![key(egui::Key::ArrowUp, egui::Modifiers::NONE)]);
        assert_eq!(track_fields(&app).0, 128);
        if let Some(Dialog::NewTracks(tracks)) = &mut app.dialogs.open {
            tracks.rows[0].count = 1;
        }
        dialog_frame(&ctx, &mut app, vec![key(egui::Key::ArrowDown, egui::Modifiers::NONE)]);
        assert_eq!(track_fields(&app).0, 1);
    }

    /// macOS command-arrow families edit format, type and timebase without changing count.
    #[test]
    fn new_tracks_mac_chords_change_settings_without_changing_count() {
        for ctrl in [false, true] {
            let (ctx, mut app) = tracks_dialog(egui::os::OperatingSystem::Mac);
            let cmd = egui::Modifiers { command: true, mac_cmd: true, ctrl, ..Default::default() };
            dialog_frame(&ctx, &mut app, vec![key(egui::Key::ArrowRight, cmd)]);
            assert_eq!(track_fields(&app), (1, "Stereo", "audio", "samples", "Audio"));
            dialog_frame(&ctx, &mut app, vec![key(egui::Key::ArrowLeft, cmd)]);
            assert_eq!(track_fields(&app).1, "Mono");
            dialog_frame(&ctx, &mut app, vec![key(egui::Key::ArrowLeft, cmd)]);
            assert_eq!(track_fields(&app).1, soundcraft_model::ChannelFormat::ALL.last().unwrap().label());
            dialog_frame(&ctx, &mut app, vec![key(egui::Key::ArrowRight, cmd)]);
            dialog_frame(&ctx, &mut app, vec![key(egui::Key::ArrowDown, cmd)]);
            assert_eq!(track_fields(&app), (1, "Mono", "aux", "samples", "Aux"));
            dialog_frame(&ctx, &mut app, vec![key(egui::Key::ArrowUp, cmd)]);
            assert_eq!(track_fields(&app).2, "audio");
            // The type list starts with the two folders and wraps from the first to the last type.
            dialog_frame(&ctx, &mut app, vec![key(egui::Key::ArrowUp, cmd)]);
            assert_eq!(track_fields(&app).2, "basic_folder");
            dialog_frame(&ctx, &mut app, vec![key(egui::Key::ArrowUp, cmd)]);
            assert_eq!(track_fields(&app).2, "folder");
            dialog_frame(&ctx, &mut app, vec![key(egui::Key::ArrowUp, cmd)]);
            assert_eq!(track_fields(&app).2, "video");
            for _ in 0..3 {
                dialog_frame(&ctx, &mut app, vec![key(egui::Key::ArrowDown, cmd)]);
            }
            assert_eq!(track_fields(&app).4, "Audio");
            assert!(app.engine.session().tracks.is_empty());
        }
        let (ctx, mut app) = tracks_dialog(egui::os::OperatingSystem::Mac);
        let cmd_alt = egui::Modifiers { command: true, mac_cmd: true, alt: true, ..Default::default() };
        for (arrow, expected) in [(egui::Key::ArrowDown, "ticks"), (egui::Key::ArrowUp, "samples")] {
            dialog_frame(&ctx, &mut app, vec![key(arrow, cmd_alt)]);
            assert_eq!(track_fields(&app).3, expected);
            assert_eq!(track_fields(&app).0, 1);
            assert_eq!(track_fields(&app).2, "audio");
        }
    }

    /// Type changes update default names while preserving names entered by the user.
    #[test]
    fn new_tracks_type_changes_preserve_custom_names() {
        let (ctx, mut app) = tracks_dialog(egui::os::OperatingSystem::Mac);
        if let Some(Dialog::NewTracks(tracks)) = &mut app.dialogs.open {
            tracks.rows[0].name = "Dialogue cinema".into();
        }
        let cmd = egui::Modifiers { command: true, mac_cmd: true, ..Default::default() };
        dialog_frame(&ctx, &mut app, vec![key(egui::Key::ArrowDown, cmd)]);
        assert_eq!(track_fields(&app).4, "Dialogue cinema");
        let mut kind = "audio".to_string();
        let mut name = "Audio".to_string();
        set_new_track_kind(&mut kind, &mut name, soundcraft_model::TrackKind::Instrument);
        assert_eq!(name, "Inst");
        name = "Foley".to_string();
        set_new_track_kind(&mut kind, &mut name, soundcraft_model::TrackKind::Aux);
        assert_eq!(name, "Foley");
    }

    /// Enter creates, while Escape cancels even when both keys arrive in one frame.
    #[test]
    fn new_tracks_enter_creates_and_escape_cancels_on_each_platform() {
        for os in [egui::os::OperatingSystem::Mac, egui::os::OperatingSystem::Windows, egui::os::OperatingSystem::Nix] {
            let (ctx, mut app) = tracks_dialog(os);
            dialog_frame(&ctx, &mut app, vec![egui::Event::Text("3".into())]);
            dialog_frame(&ctx, &mut app, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
            assert!(app.dialogs.open.is_none());
            assert_eq!(app.engine.session().tracks.len(), 3);
            assert!(app.engine.session().markers.is_empty(), "Enter must not add a background marker");
            assert!(app.dialogs.open_for_command(&app.engine, "track.new"));
            dialog_frame(&ctx, &mut app, vec![]);
            dialog_frame(&ctx, &mut app, vec![key(egui::Key::Escape, egui::Modifiers::NONE)]);
            assert!(app.dialogs.open.is_none());
            assert_eq!(app.engine.session().tracks.len(), 3);
            assert!(app.dialogs.open_for_command(&app.engine, "track.new"));
            dialog_frame(&ctx, &mut app, vec![]);
            dialog_frame(&ctx, &mut app, vec![key(egui::Key::Enter, egui::Modifiers::NONE), key(egui::Key::Escape, egui::Modifiers::NONE)]);
            assert!(app.dialogs.open.is_none());
            assert_eq!(app.engine.session().tracks.len(), 3, "Escape must cancel a simultaneous Enter");
        }
    }

    /// Row shortcuts change the form without submitting when Enter arrives in the same frame.
    #[test]
    fn new_tracks_row_shortcuts_take_precedence_over_simultaneous_enter() {
        let (ctx, mut app) = tracks_dialog(egui::os::OperatingSystem::Mac);
        let rows = egui::Modifiers { command: true, mac_cmd: true, shift: true, ..Default::default() };
        dialog_frame(&ctx, &mut app, vec![key(egui::Key::ArrowUp, rows), key(egui::Key::Enter, egui::Modifiers::NONE)]);
        let Some(Dialog::NewTracks(tracks)) = &app.dialogs.open else { panic!("missing New Tracks dialog") };
        assert_eq!(tracks.rows.len(), 1, "the last row cannot be removed");
        assert!(app.engine.session().tracks.is_empty());

        dialog_frame(&ctx, &mut app, vec![key(egui::Key::ArrowDown, rows), key(egui::Key::Enter, egui::Modifiers::NONE)]);
        let Some(Dialog::NewTracks(tracks)) = &app.dialogs.open else { panic!("missing New Tracks dialog") };
        assert_eq!(tracks.rows.len(), 2);
        assert!(app.engine.session().tracks.is_empty());

        dialog_frame(&ctx, &mut app, vec![key(egui::Key::ArrowUp, rows), key(egui::Key::Enter, egui::Modifiers::NONE)]);
        let Some(Dialog::NewTracks(tracks)) = &app.dialogs.open else { panic!("missing New Tracks dialog") };
        assert_eq!(tracks.rows.len(), 1);
        assert!(app.engine.session().tracks.is_empty());
    }

    /// Escape prevents a simultaneous Enter from starting a background bounce.
    #[test]
    fn simultaneous_enter_and_escape_does_not_start_a_bounce() {
        let ctx = egui::Context::default();
        crate::framework::install_headless(&ctx);
        crate::fonts::install(&ctx, true);
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, crate::Services::default());
        assert!(app.dialogs.open_for_command(&app.engine, "file.bounce_mix"));
        for _ in 0..3 {
            dialog_frame(&ctx, &mut app, vec![]);
        }
        dialog_frame(&ctx, &mut app, vec![key(egui::Key::Enter, egui::Modifiers::NONE), key(egui::Key::Escape, egui::Modifiers::NONE)]);
        assert!(app.dialogs.open.is_none());
        assert!(app.bounce.is_none());
    }

    /// Escape prevents a simultaneous Save from scheduling the deferred session action.
    #[test]
    fn simultaneous_save_and_escape_does_not_continue_after_saving() {
        let ctx = egui::Context::default();
        crate::framework::install_headless(&ctx);
        crate::fonts::install(&ctx, true);
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, crate::Services::default());
        let tracks = app.engine.session().tracks.len();
        app.dialogs.open = Some(Dialog::SaveChanges { then: ("session.close".into(), json!({})) });
        for _ in 0..3 {
            dialog_frame(&ctx, &mut app, vec![]);
        }
        dialog_frame(&ctx, &mut app, vec![key(egui::Key::Enter, egui::Modifiers::NONE), key(egui::Key::Escape, egui::Modifiers::NONE)]);
        assert!(app.dialogs.open.is_none());
        assert!(app.dialogs.after_save.is_none());
        assert_eq!(app.engine.session().tracks.len(), tracks);
    }

    /// Save in the question about a plugin's change goes on only when that change is in the file: it asks again when the
    /// plugin still can't be read, and a save that fails leaves the session open.
    #[test]
    fn save_goes_on_only_when_the_plugin_change_is_saved() {
        let dir = std::env::temp_dir().join(format!("soundcraft-save-unread-plugin-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let ctx = egui::Context::default();
        crate::fonts::install(&ctx, true);
        let (mut app, readable) = crate::tests::app_with_an_unread_change();
        app.run("session.save_as", json!({"path": dir.join("Song.scraft")})).unwrap();
        let tracks = app.engine.session().tracks.len();
        let press_save = |app: &mut SoundApp| {
            for _ in 0..3 {
                dialog_frame(&ctx, app, vec![]);
            }
            let press = key(egui::Key::Enter, egui::Modifiers::NONE);
            let mut release = press.clone();
            if let egui::Event::Key { pressed, .. } = &mut release {
                *pressed = false;
            }
            dialog_frame(&ctx, app, vec![press]);
            dialog_frame(&ctx, app, vec![release]);
        };
        assert!(ask_to_save(&mut app, "session.close", &json!({})));
        press_save(&mut app);
        assert_eq!(app.engine.session().tracks.len(), tracks, "not read: the session stays");
        assert_eq!(app.dialogs.open_name(), Some("save_changes"), "and the question comes again");

        // A file where the folder to save into should be.
        let song = app.engine.path.clone().unwrap();
        app.engine.path = Some(format!("{song}/in the way.scraft"));
        press_save(&mut app);
        assert_eq!(app.engine.session().tracks.len(), tracks, "a failed save goes no further: {}", app.ui.status);
        assert_eq!(app.dialogs.open_name(), None, "{}", app.ui.status);

        app.engine.path = Some(song);
        readable.store(true, std::sync::atomic::Ordering::Relaxed);
        assert!(ask_to_save(&mut app, "session.close", &json!({})));
        press_save(&mut app);
        assert!(app.engine.session().tracks.is_empty(), "saved, so the session closes: {}", app.ui.status);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A save that couldn't copy a linked file keeps the session open with its warning. Once the file is back, the
    /// same answer saves and closes.
    #[test]
    fn a_save_with_a_warning_does_not_go_on_to_close_the_session() {
        let dir = std::env::temp_dir().join(format!("soundcraft-warned-close-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("away.wav");
        let tone = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.5; 48_000]] };
        let bytes = craft_audio::encode(&tone, &craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav)).unwrap();
        std::fs::write(&file, &bytes).unwrap();

        let ctx = egui::Context::default();
        crate::fonts::install(&ctx, true);
        let mut app = SoundApp::new(Engine::default(), None, crate::Services::default());
        app.run("file.import_audio", json!({"paths": [file.to_string_lossy()], "link": true})).unwrap();
        app.run("session.save_as", json!({"path": dir.join("Song/Song.scraft").to_string_lossy()})).unwrap();
        // The link names another network share, which the saved session can't open.
        let share = r"\\studio-nas\loops\away.wav";
        let disk = soundcraft_mix::open_streamed(&file, 48_000, 0).unwrap().expect("a WAV plays from disk");
        let s = app.engine.session_mut();
        s.sources[0].path = share.into();
        let id = s.sources[0].id;
        s.pool.insert(id, disk);

        let save_and_close = |app: &mut SoundApp| {
            app.dialogs.open = Some(Dialog::SaveChanges { then: ("session.close".into(), json!({})) });
            let enter = key(egui::Key::Enter, egui::Modifiers::NONE);
            let mut release = enter.clone();
            if let egui::Event::Key { pressed, .. } = &mut release {
                *pressed = false;
            }
            for events in [vec![], vec![], vec![enter], vec![release]] {
                dialog_frame(&ctx, app, events);
            }
        };
        std::fs::OpenOptions::new().write(true).open(&file).unwrap().set_len(1 << 10).unwrap();
        save_and_close(&mut app);
        assert_eq!(app.engine.session().sources.len(), 1, "the session stays open");
        assert!(app.ui.status.starts_with(share), "{}", app.ui.status);
        assert!(app.dialogs.open.is_none() && app.dialogs.after_save.is_none());

        std::fs::write(&file, &bytes).unwrap();
        save_and_close(&mut app);
        assert!(app.engine.session().sources.is_empty(), "nothing was left out, so it closes: {}", app.ui.status);
        // The saved copy plays from disk, and its overview is written beside it on another thread.
        assert!(soundcraft_engine::io::finish_overviews(std::time::Duration::from_secs(60)));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The save decision lasts through the Save As that Save opens for an untitled session, and
    /// ends when that is canceled.
    #[test]
    fn deciding_save_lasts_through_the_save_as_it_opens() {
        let ctx = egui::Context::default();
        crate::fonts::install(&ctx, true);
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        assert!(!app.dialogs.deciding_save());
        app.dialogs.open = Some(Dialog::SaveChanges { then: ("session.close".into(), json!({})) });
        assert!(app.dialogs.deciding_save());
        for _ in 0..3 {
            dialog_frame(&ctx, &mut app, vec![]);
        }
        dialog_frame(&ctx, &mut app, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
        assert!(matches!(&app.dialogs.open, Some(Dialog::PathPrompt { cmd, .. }) if cmd == "session.save_as"));
        assert!(app.dialogs.deciding_save());
        for _ in 0..3 {
            dialog_frame(&ctx, &mut app, vec![]);
        }
        assert_eq!(app.dialogs.save_declined(), 0);
        dialog_frame(&ctx, &mut app, vec![key(egui::Key::Escape, egui::Modifiers::NONE)]);
        assert!(app.dialogs.open.is_none());
        assert!(!app.dialogs.deciding_save());
        assert_eq!(app.dialogs.save_declined(), 1);
    }

    /// Don't Save, answered while the mix is being written, quits once it is written: the question is not asked again.
    #[test]
    fn dont_save_answered_during_publication_quits_without_asking_again() {
        let ctx = egui::Context::default();
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, crate::Services::default());
        app.run("track.new", json!({})).unwrap();
        let dir = tempfile::tempdir().unwrap();
        crate::bounce::start(&mut app, &json!({"path": dir.path().join("Mix.wav"), "start": 0, "end": 1024}));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while !app.bounce.as_ref().is_some_and(|job| job.is_publishing()) {
            assert!(app.bounce.is_some() && std::time::Instant::now() < deadline, "{}", app.ui.status);
            crate::bounce::step(&mut app, &ctx);
        }
        assert!(run_then(&mut app, "app.quit", json!({}), crate::opening::run).is_ok());
        assert!(!app.quit_requested, "the quit waits for the write");
        let mut closed = false;
        while app.bounce.is_some() {
            assert!(std::time::Instant::now() < deadline, "{}", app.ui.status);
            let out = ctx.run_logic(&egui::RawInput::default(), |ctx| crate::bounce::step(&mut app, ctx));
            closed |= out.viewport_commands.get(&egui::ViewportId::ROOT).is_some_and(|v| v.iter().any(|c| matches!(c, egui::ViewportCommand::Close)));
        }
        assert!(closed, "the close was not sent after the write");
        assert!(app.quit_requested, "the answer was ignored: the window would ask again");
    }

    /// Windows and Linux chords cover every editable field and row action.
    #[test]
    fn new_tracks_windows_and_linux_chords_cover_every_field_and_row_action() {
        for os in [egui::os::OperatingSystem::Windows, egui::os::OperatingSystem::Nix] {
            let (ctx, mut app) = tracks_dialog(os);
            let ctrl = egui::Modifiers { command: true, ctrl: true, ..Default::default() };

            dialog_frame(&ctx, &mut app, vec![key(egui::Key::ArrowRight, ctrl)]);
            assert_eq!(track_fields(&app).1, "Stereo");
            dialog_frame(&ctx, &mut app, vec![key(egui::Key::ArrowLeft, ctrl)]);
            assert_eq!(track_fields(&app).1, "Mono");
            dialog_frame(&ctx, &mut app, vec![key(egui::Key::ArrowDown, ctrl)]);
            assert_eq!(track_fields(&app).2, "aux");
            dialog_frame(&ctx, &mut app, vec![key(egui::Key::ArrowUp, ctrl)]);
            assert_eq!(track_fields(&app).2, "audio");

            let ctrl_alt = egui::Modifiers { alt: true, ..ctrl };
            dialog_frame(&ctx, &mut app, vec![key(egui::Key::ArrowDown, ctrl_alt)]);
            assert_eq!(track_fields(&app).3, "ticks");
            dialog_frame(&ctx, &mut app, vec![key(egui::Key::ArrowUp, ctrl_alt)]);
            assert_eq!(track_fields(&app).3, "samples");

            for alt in [false, true] {
                let rows = egui::Modifiers { shift: true, alt, ..ctrl };
                dialog_frame(&ctx, &mut app, vec![key(egui::Key::ArrowDown, rows)]);
                let Some(Dialog::NewTracks(tracks)) = &app.dialogs.open else { panic!("missing dialog") };
                assert_eq!(tracks.rows.len(), 2);
                dialog_frame(&ctx, &mut app, vec![key(egui::Key::ArrowUp, rows)]);
                let Some(Dialog::NewTracks(tracks)) = &app.dialogs.open else { panic!("missing dialog") };
                assert_eq!(tracks.rows.len(), 1);
            }

            let Some(Dialog::NewTracks(tracks)) = &mut app.dialogs.open else { panic!("missing dialog") };
            tracks.rows[0].kind = "video".into();
            tracks.rows[0].timebase = "ticks".into();
            dialog_frame(&ctx, &mut app, vec![key(egui::Key::ArrowRight, ctrl), key(egui::Key::ArrowUp, ctrl_alt)]);
            assert_eq!(track_fields(&app).1, "Mono", "Video has no format control");
            assert_eq!(track_fields(&app).3, "ticks", "Video has no timebase control");
        }
    }

    /// A name that is not valid Unicode is not opened under a lossy rendering (another file): the
    /// status line names its bytes.
    #[cfg(unix)]
    #[test]
    fn non_unicode_paths_are_reported_not_mangled() {
        use std::os::unix::ffi::OsStrExt;
        assert_eq!(unicode(std::path::Path::new("/a/café.wav")), Ok("/a/café.wav"));
        let latin1 = std::path::Path::new(std::ffi::OsStr::from_bytes(b"/a/caf\xe9.scraft"));
        assert_eq!(unicode(latin1), Err(NotUnicode(latin1.to_path_buf())));
        let mut app = SoundApp::new(Engine::default(), None, crate::Services::default());
        open_path(&mut app, latin1);
        assert_eq!(app.ui.status, r#""/a/caf\xE9.scraft" is not valid Unicode"#);
        assert!(app.engine.path.is_none() && app.dialogs.open.is_none());
    }

    /// Issue #2237: a movie dropped on the window (or opened from the command line) imports as
    /// File › Import › Video does. It went down the audio import, which left out the picture
    /// and failed for a movie without sound.
    #[test]
    fn a_dropped_movie_imports_its_picture_even_without_audio() {
        let dir = std::env::temp_dir().join(format!("sc-ui-movie-drop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mp4 = soundcraft_video::synth::h264_mp4(30, 10).unwrap();
        let mkv = soundcraft_video::synth::h264_mkv(0, None).unwrap();
        // The upper-case extension is as some cameras and exports write it.
        for (name, bytes) in [("Picture.MP4", mp4), ("picture.mkv", mkv)] {
            let movie = dir.join(name);
            std::fs::write(&movie, bytes).unwrap();
            let mut app = SoundApp::new(Engine::default(), None, crate::Services::default());
            app.run("edit.select", json!({"start": 4800, "end": 4800})).unwrap();
            open_path(&mut app, &movie);
            assert!(app.imports.busy() && app.engine.session().tracks.is_empty(), "{name}: read in the background (#2252)");
            let ctx = egui::Context::default();
            for _ in 0..2_000 {
                crate::import::step(&mut app, &ctx);
                if !app.imports.busy() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            let s = app.engine.session();
            let video: Vec<_> = s.tracks.iter().filter(|t| t.kind == soundcraft_model::TrackKind::Video).collect();
            assert_eq!(video.len(), 1, "{name}, status line: {}", app.ui.status);
            assert_eq!(video[0].clips().iter().map(|c| c.start).collect::<Vec<_>>(), vec![4800], "{name}: at the edit selection");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `soundcraft clip.mp4 song.scraft`: the movie is queued before the session opens, and goes into that session
    /// rather than being dropped as one chosen in the session it replaced.
    #[test]
    fn a_movie_opened_before_a_session_file_goes_into_that_session() {
        let dir = tempfile::tempdir().unwrap();
        let movie = dir.path().join("clip.mp4");
        std::fs::write(&movie, soundcraft_video::synth::h264_mp4(30, 10).unwrap()).unwrap();
        let song = dir.path().join("song.scraft");
        let mut saved = SoundApp::new(Engine::default(), None, crate::Services::default());
        saved.run("track.new", json!({"count": 1, "format": "mono", "name": "Vox"})).unwrap();
        saved.run("session.save_as", json!({"path": song})).unwrap();

        let mut app = SoundApp::new(Engine::default(), None, crate::Services::default());
        open_path(&mut app, &movie);
        open_path(&mut app, &song);
        let ctx = egui::Context::default();
        for _ in 0..2_000 {
            crate::opening::step(&mut app);
            crate::import::step(&mut app, &ctx);
            if !app.opening.busy() && !app.imports.busy() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let tracks = &app.engine.session().tracks;
        assert!(tracks.iter().any(|t| t.name == "Vox"), "the session opened: {}", app.ui.status);
        assert!(tracks.iter().any(|t| t.kind == soundcraft_model::TrackKind::Video), "with the movie: {}", app.ui.status);
    }

    #[test]
    fn file_commands_get_path_prompts_with_sensible_names() {
        let e = soundcraft_engine::demo::demo_engine();
        let mut d = Dialogs::default();
        for (id, ext) in [("file.export_sibelius", ".musicxml"), ("file.print_score", ".svg"), ("file.export_clip_groups", ".scgrp")] {
            assert!(takes_path(id), "{id}");
            assert!(d.open_for_command(&e, id), "{id}");
            match d.open.take() {
                Some(Dialog::PathPrompt { cmd, path, key, .. }) => {
                    assert_eq!(cmd, id);
                    assert_eq!(key, "path");
                    assert!(path.ends_with(ext), "{path}");
                }
                other => panic!("{id}: {other:?}"),
            }
        }
        // Optional-path commands run directly.
        assert!(!takes_path("file.send_to_sibelius"));
        assert!(!takes_path("edit.copy"));
        assert!(d.open_for_command(&e, "file.score_setup"));
        assert!(matches!(d.open, Some(Dialog::ScoreSetup { bars_per_system: 4, .. })));
    }

    #[test]
    fn clip_unloop_opens_unloop_and_sends_the_chosen_mode() {
        let mut e = soundcraft_engine::demo::demo_engine();
        let mut d = Dialogs::default();
        e.execute("edit.select_none", &json!({})).unwrap();
        assert!(!d.open_for_command(&e, "clip.unloop"));
        let track = e.session().track_by_name("Snare").unwrap().id;
        let clip = e.session().track(track).unwrap().clips()[0].id;
        e.execute("edit.select", &json!({"clips": [clip.0]})).unwrap();
        assert!(!d.open_for_command(&e, "clip.unloop"), "a clip that is not looped opens no dialog");
        assert!(d.open.is_none());
        e.execute("clip.loop", &json!({"clip": clip.0, "count": 3})).unwrap();
        e.execute("edit.select", &json!({"clips": [clip.0]})).unwrap();
        assert!(d.open_for_command(&e, "clip.unloop"));
        assert_eq!(d.open_name(), Some("unloop"));
        let Some(Dialog::Unloop { clips }) = d.open.take() else { panic!("Unloop… did not open the Unloop dialog") };
        assert_eq!(clips, vec![clip]);
        let count = |e: &Engine| e.session().track(track).map_or(0, |t| t.clips().len());
        let before = count(&e);
        let (cmd, params) = unloop_action(&clips, false);
        assert_eq!(params["mode"], "flatten");
        e.execute(&cmd, &params).unwrap();
        assert_eq!(count(&e), before, "Flatten keeps every iteration");
        assert!(e.session().track(track).unwrap().clips().iter().all(|c| c.loop_id.is_none()));
        e.execute("edit.undo", &json!({})).unwrap();
        let (cmd, params) = unloop_action(&clips, true);
        assert_eq!(params["mode"], "remove");
        e.execute(&cmd, &params).unwrap();
        assert_eq!(count(&e), before - 2, "Remove keeps only the source clip");
    }

    #[test]
    fn unloop_without_a_looped_clip_keeps_the_pending_save_action() {
        let mut e = soundcraft_engine::demo::demo_engine();
        let mut d = Dialogs { after_save: Some(("app.quit".into(), json!({}))), ..Dialogs::default() };
        let clip = e.session().track_by_name("Snare").unwrap().clips()[0].id;
        e.execute("edit.select", &json!({"clips": [clip.0]})).unwrap();
        assert!(!d.open_for_command(&e, "clip.unloop"));
        assert!(d.after_save.is_some(), "an Unloop that opens nothing must not drop the action waiting on Save");
    }

    #[test]
    fn a_command_with_nothing_to_ask_about_keeps_the_pending_save_action() {
        let e = Engine::default();
        for id in
            ["track.playlist_delete_unused", "track.delete", "clip.clear", "clip.rename", "clip.loop", "clip.auto_rename", "clip.elastic_properties"]
        {
            let mut d = Dialogs { after_save: Some(("app.quit".into(), json!({}))), ..Dialogs::default() };
            assert!(!d.open_for_command(&e, id), "{id}");
            assert!(d.after_save.is_some(), "{id}");
        }
    }

    #[test]
    fn replacing_the_session_closes_dialogs_that_hold_its_ids() {
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, crate::Services::default());
        app.dialogs.set(Dialog::RelinkAudio {
            source: soundcraft_model::SourceId(1),
            name: "Voice".into(),
            path: "picked.wav".into(),
            confirmed: true,
            error: String::new(),
        });
        app.document_replaced();
        assert!(app.dialogs.open.is_none());
        app.dialogs.set(Dialog::Unloop { clips: vec![ClipId(1)] });
        app.document_replaced();
        assert!(app.dialogs.open.is_none(), "Unloop must not act on clips of the new session");
        app.dialogs.set(Dialog::ClearClips {
            clips: vec![ClipId(1)],
            sources: Vec::new(),
            message: String::new(),
            shown: String::new(),
            plugins: Vec::new(),
        });
        app.document_replaced();
        assert!(app.dialogs.open.is_none());
        app.dialogs.set(Dialog::Group {
            id: None,
            name: "Group".into(),
            edit: true,
            mix: true,
            members: vec![(1, "Kick".into(), true)],
            attributes: Vec::new(),
            attributes_were: Vec::new(),
        });
        app.document_replaced();
        assert!(app.dialogs.open.is_none(), "Create Group must not group tracks of the new session");
        app.dialogs.set(Dialog::NewSession { name: "Untitled".into(), sample_rate: 48_000, demo: false, template: String::new() });
        app.document_replaced();
        assert_eq!(app.dialogs.open_name(), Some("new_session"), "a dialog without session ids stays open");
    }

    #[test]
    fn replacing_the_session_discards_a_change_meter_draft() {
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, crate::Services::default());
        app.ops.time_op = "change meter".into();
        app.ops.meter_num = 7;
        app.ops.meter_den = 8;
        app.ui.show_time_ops = true;
        app.document_replaced();
        assert!(!app.ui.show_time_ops, "Apply must not write the old session's meter into the new one");
        assert_eq!((app.ops.time_op.as_str(), app.ops.meter_num, app.ops.meter_den), ("insert", 4, 4));
        app.ops.time_op = "cut".into();
        app.ui.show_time_ops = true;
        app.document_replaced();
        assert!(app.ui.show_time_ops, "another Time Operations mode stays open");
        assert_eq!(app.ops.time_op, "cut");
    }

    #[test]
    fn clip_rename_opens_the_rename_dialog_for_the_selected_clip() {
        let mut e = soundcraft_engine::demo::demo_engine();
        let mut d = Dialogs::default();
        e.execute("edit.select_none", &json!({})).unwrap();
        assert!(!d.open_for_command(&e, "clip.rename"));
        let clip = e.session().track_by_name("Kick").unwrap().clips()[0].clone();
        e.execute("edit.select", &json!({"clips": [clip.id.0]})).unwrap();
        assert!(d.open_for_command(&e, "clip.rename"));
        assert!(matches!(d.open, Some(Dialog::RenameClip { id, ref name }) if id == clip.id && *name == clip.name));
    }

    #[test]
    fn speed_ramp_menu_opens_the_window_and_its_choices_reach_the_engine() {
        let mut app = SoundApp::new(Engine::default(), None, crate::Services::default());
        crate::menus::invoke_menu(&mut app, "audiosuite.process", "AudioSuite > Pitch Shift > Vari-Fi");
        assert_eq!(app.ui.audiosuite.as_deref(), Some("speed_ramp"));
        // Renders the Kick clip with `params` and returns its new length and samples.
        let render = |params: Value| {
            let mut e = soundcraft_engine::demo::demo_engine();
            let clip = e.session().track_by_name("Kick").unwrap().clips()[0].id;
            e.execute("audiosuite.process", &json!({"process": "speed_ramp", "params": params, "clips": [clip.0]})).unwrap();
            let c = e.session().track_by_name("Kick").unwrap().clips()[0].clone();
            (c.length, e.session().pool.get(c.source().unwrap()).unwrap().buffer.channels.clone())
        };
        let defaults: serde_json::Map<String, Value> = SPEED_RAMP_CHOICES.iter().map(|(id, _, d, _)| (id.to_string(), json!(d))).collect();
        let (length, audio) = render(Value::Object(defaults));
        assert!(render(json!({})) == (length, audio.clone()), "the window's defaults are the engine's");
        let (extended, _) = render(json!({"selection": 1.0}));
        assert_eq!(extended, (length as f64 * 1.5).round() as i64, "Extend makes the clip 150 % long");
        let (_, fast) = render(json!({"change": 1.0}));
        assert_ne!(fast, audio, "Speed Up renders a different ramp");
        let (_, unfaded) = render(json!({"fades": 0.0}));
        assert_ne!(unfaded, audio, "Fades Off renders without the fade");
    }

    #[test]
    fn tempo_change_dialog_runs_a_real_command_at_its_position() {
        let (cmd, params) = tempo_change_action(96_000, 133.5);
        assert!(soundcraft_engine::command_specs().iter().any(|c| c.id == cmd), "{cmd} is not a command");
        assert_eq!(params["at"], 96_000);
        assert_eq!(params["bpm"], 133.5);
    }

    #[test]
    fn strip_silence_buttons_send_strip_extract_and_separate() {
        let mut e = soundcraft_engine::demo::demo_engine();
        let kick = e.session().track_by_name("Kick").unwrap().id;
        let end = e.session().content_end();
        e.execute("edit.select", &json!({"tracks": [kick.0], "start": 0, "end": end})).unwrap();
        let mut d = Dialogs::default();
        assert!(d.open_for_command(&e, "edit.strip_silence"));
        let Some(Dialog::StripSilence { threshold, min_ms, pre_ms, post_ms }) = d.open.take() else {
            panic!("Strip Silence did not open its dialog")
        };
        let values = [threshold, min_ms, pre_ms, post_ms];
        let clips = |e: &Engine| e.session().track(kick).unwrap().clips().iter().map(|c| (c.start, c.end())).collect::<Vec<_>>();
        let covered = |c: &[(i64, i64)]| c.iter().map(|(a, b)| b - a).sum::<i64>();
        let before = clips(&e);
        let mut run = |mode: &str| {
            let (cmd, params) = strip_silence_action(mode, values, &StripNames::default());
            assert_eq!(params["mode"], mode);
            e.execute(&cmd, &params).unwrap();
            let after = clips(&e);
            e.execute("edit.undo", &json!({})).unwrap();
            after
        };
        let (strip, extract, separate) = (run("strip"), run("extract"), run("separate"));
        assert!(separate.len() > before.len(), "Separate cuts the clips");
        assert_eq!(covered(&separate), covered(&before), "Separate keeps all the audio");
        assert!(!strip.is_empty() && !extract.is_empty());
        assert_eq!(covered(&strip) + covered(&extract), covered(&before), "Strip and Extract keep opposite parts");
    }

    /// Opens Strip Silence over the demo's Kick, selected end to end.
    fn strip_silence_dialog() -> (egui::Context, SoundApp, TrackId) {
        let ctx = egui::Context::default();
        crate::framework::install_headless(&ctx);
        crate::fonts::install(&ctx, true);
        let mut e = soundcraft_engine::demo::demo_engine();
        let kick = e.session().track_by_name("Kick").unwrap().id;
        let end = e.session().content_end();
        e.execute("edit.select", &json!({"tracks": [kick.0], "start": 0, "end": end})).unwrap();
        let mut app = SoundApp::new(e, None, crate::Services::default());
        // (the command is done when the click is handled, however busy the computer is)
        app.work.wait = std::time::Duration::from_secs(60);
        assert!(app.dialogs.open_for_command(&app.engine, "edit.strip_silence"));
        for _ in 0..3 {
            dialog_frame(&ctx, &mut app, vec![]);
        }
        (ctx, app, kick)
    }

    fn strip_silence_open(app: &SoundApp) -> bool {
        matches!(app.dialogs.open, Some(Dialog::StripSilence { .. }))
    }

    /// Strip Silence stays open after its action, ready for the next selection, until Escape (#1381).
    #[test]
    fn strip_silence_stays_open_after_its_action() {
        let (ctx, mut app, kick) = strip_silence_dialog();
        let clips = |app: &SoundApp| app.engine.session().track(kick).unwrap().clips().iter().map(|c| (c.start, c.end())).collect::<Vec<_>>();
        let before = clips(&app);
        let history = app.engine.undo_history().len();
        let press = key(egui::Key::Enter, egui::Modifiers::NONE);
        let repeat = egui::Event::Key { key: egui::Key::Enter, physical_key: None, pressed: true, repeat: true, modifiers: egui::Modifiers::NONE };
        dialog_frame(&ctx, &mut app, vec![press, repeat]);
        assert_ne!(clips(&app), before, "Enter presses Strip");
        assert_eq!(app.engine.undo_history().len(), history + 1, "a press and repeat in one frame run Strip once");
        assert!(strip_silence_open(&app), "the window stays open after Strip");
        dialog_frame(&ctx, &mut app, vec![key(egui::Key::Escape, egui::Modifiers::NONE)]);
        assert!(app.dialogs.open.is_none(), "Escape still closes it");
    }

    /// The zoom keys keep working while Strip Silence is open (#1380).
    #[test]
    fn zoom_keys_work_while_strip_silence_is_open() {
        let (ctx, mut app, _) = strip_silence_dialog();
        let spp = |app: &SoundApp| app.engine.session().edit.zoom.samples_per_px;
        let before = spp(&app);
        dialog_frame(&ctx, &mut app, vec![key(egui::Key::T, egui::Modifiers::NONE)]);
        let zoomed_in = spp(&app);
        assert!(zoomed_in < before, "T zooms in: {before} -> {zoomed_in}");
        dialog_frame(&ctx, &mut app, vec![key(egui::Key::R, egui::Modifiers::NONE)]);
        assert!(spp(&app) > zoomed_in, "R zooms out");
        assert!(strip_silence_open(&app));
    }

    /// Strip Silence's title bar drags the window (#1378).
    #[test]
    fn strip_silence_window_can_be_moved() {
        let (ctx, mut app, _) = strip_silence_dialog();
        let rect = |ctx: &egui::Context| ctx.memory(|m| m.areas().top_layer_id(egui::Order::Middle).and_then(|l| m.area_rect(l.id))).unwrap();
        let start = rect(&ctx);
        let grab = start.left_top() + vec2(start.width() / 2.0, 10.0);
        let drop = grab + vec2(-200.0, 150.0);
        let button =
            |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
        dialog_frame(&ctx, &mut app, vec![egui::Event::PointerMoved(grab)]);
        dialog_frame(&ctx, &mut app, vec![button(grab, true)]);
        dialog_frame(&ctx, &mut app, vec![egui::Event::PointerMoved(grab + vec2(-100.0, 75.0))]);
        dialog_frame(&ctx, &mut app, vec![egui::Event::PointerMoved(drop)]);
        dialog_frame(&ctx, &mut app, vec![button(drop, false)]);
        dialog_frame(&ctx, &mut app, vec![]);
        let moved = rect(&ctx).left_top() - start.left_top();
        assert!((moved - vec2(-200.0, 150.0)).length() < 1.0, "the window moved by {moved:?}");
        assert!(strip_silence_open(&app));
    }

    #[test]
    fn strip_silence_sends_the_naming_scheme_only_with_a_name() {
        let values = [-48.0, 50.0, 5.0, 20.0];
        let (_, plain) = strip_silence_action("strip", values, &StripNames::default());
        assert!(plain.get("name").is_none() && plain.get("suffix").is_none());
        let names = StripNames { name: "SFX".into(), number: 23, zeros: 1, suffix: ".Reel1".into() };
        let (cmd, params) = strip_silence_action("separate", values, &names);
        assert_eq!((params["name"].clone(), params["number"].clone(), params["zeros"].clone()), (json!("SFX"), json!(23), json!(1)));
        assert_eq!(params["suffix"], ".Reel1");
        let mut e = soundcraft_engine::demo::demo_engine();
        let kick = e.session().track_by_name("Kick").unwrap().id;
        let end = e.session().content_end();
        e.execute("edit.select", &json!({"tracks": [kick.0], "start": 0, "end": end})).unwrap();
        e.execute(&cmd, &params).unwrap();
        let named: Vec<String> = e.session().track(kick).unwrap().clips().iter().map(|c| c.name.clone()).collect();
        assert!(named.len() > 1);
        assert_eq!(named[..2], ["SFX023.Reel1", "SFX024.Reel1"]);
    }

    #[test]
    fn clear_question_is_assembled_in_portuguese() {
        let _scope = crate::localization::enter(crate::localization::Language::PortugueseBrazil);
        let mut e = soundcraft_engine::demo::demo_engine();
        let kick = e.session().sources.iter().find(|f| f.name == "Kick").map(|f| f.id).unwrap();
        let kick_clips: Vec<ClipId> = e.session().clips_using(kick).map(|c| c.id).collect();
        let message = |d: &Dialogs| match &d.open {
            Some(Dialog::ClearClips { message, .. }) => message.clone(),
            other => panic!("{other:?}"),
        };
        let mut d = Dialogs::default();
        assert!(d.open_clear(&e, kick_clips, vec![kick]));
        let combined = message(&d);
        assert_eq!(combined, "Remover 3 clipes e 1 arquivo da sessão?");
        e.session_mut().sources.iter_mut().for_each(|f| f.unsaved = false);
        assert!(d.open_clear(&e, vec![], vec![kick]));
        assert_eq!(
            message(&d),
            "Remover o arquivo \"Kick\" da sessão? Ele é usado por 3 clipes na linha do tempo, que também serão removidos. O arquivo permanece no disco."
        );
    }

    #[test]
    fn clear_question_is_assembled_in_czech() {
        let _scope = crate::localization::enter(crate::localization::Language::Czech);
        let mut e = soundcraft_engine::demo::demo_engine();
        let kick = e.session().sources.iter().find(|f| f.name == "Kick").map(|f| f.id).unwrap();
        let kick_clips: Vec<ClipId> = e.session().clips_using(kick).map(|c| c.id).collect();
        let message = |d: &Dialogs| match &d.open {
            Some(Dialog::ClearClips { message, .. }) => message.clone(),
            other => panic!("{other:?}"),
        };
        let mut d = Dialogs::default();
        assert!(d.open_clear(&e, kick_clips, vec![kick]));
        let combined = message(&d);
        assert_eq!(combined, "Odebrat klip: 3 a soubor: 1 z relace?");
        e.session_mut().sources.iter_mut().for_each(|f| f.unsaved = false);
        assert!(d.open_clear(&e, vec![], vec![kick]));
        assert_eq!(message(&d), "Odebrat soubor „Kick“ z relace? Použití: klipy na časové ose: 3; budou také odebrány. Soubor zůstane na disku.");
    }

    #[test]
    fn clear_always_asks_and_names_the_timeline_clips_that_go_too() {
        let mut e = soundcraft_engine::demo::demo_engine();
        let file = |e: &Engine, name: &str| e.session().sources.iter().find(|f| f.name == name).map(|f| f.id).unwrap();
        let (kick, hats) = (file(&e, "Kick"), file(&e, "Hats"));
        let kick_clips: Vec<ClipId> = e.session().clips_using(kick).map(|c| c.id).collect();
        let snare = e.session().track_by_name("Snare").unwrap().clips()[0].id;
        let message = |d: &Dialogs| match &d.open {
            Some(Dialog::ClearClips { message, .. }) => message.clone(),
            other => panic!("{other:?}"),
        };
        let mut d = Dialogs::default();
        assert!(!d.open_for_command(&e, "clip.clear"));
        e.execute("edit.select", &json!({"clips": [snare]})).unwrap();
        assert!(d.open_for_command(&e, "clip.clear"));
        assert_eq!(message(&d), "Remove the clip \"Snare\" from the session?");
        e.execute("edit.select", &json!({"sources": [kick]})).unwrap();
        assert!(d.open_for_command(&e, "clip.clear"));
        assert!(matches!(&d.open, Some(Dialog::ClearClips { clips, sources, .. }) if clips.is_empty() && *sources == vec![kick]));
        assert_eq!(message(&d), "Remove the file \"Kick\" from the session? It is used by 3 clips on the timeline, which are removed too.");
        assert!(d.open_clear(&e, kick_clips.clone(), vec![kick]));
        assert_eq!(message(&d), "Remove 3 clips and 1 file from the session?");
        assert!(d.open_clear(&e, kick_clips, vec![kick, hats]));
        assert_eq!(message(&d), "Remove 3 clips and 2 files from the session? \"Hats\" is used by a clip on the timeline, which is removed too.");
        e.session_mut().sources.iter_mut().for_each(|f| f.unsaved = false);
        assert!(d.open_clear(&e, vec![], vec![kick, hats]));
        assert_eq!(
            message(&d),
            "Remove 2 files from the session? They are used by 4 clips on the timeline, which are removed too. The files stay on disk."
        );
    }

    #[test]
    fn clear_names_the_plugins_that_lose_their_audio() {
        let mut e = soundcraft_engine::demo::demo_engine();
        let kick = e.session().sources.iter().find(|f| f.name == "Kick").map(|f| f.id).unwrap();
        let clips: Vec<ClipId> = e.session().clips_using(kick).map(|c| c.id).collect();
        let ask = |e: &Engine| {
            let mut d = Dialogs::default();
            assert!(d.open_clear(e, clips.clone(), vec![kick]));
            match d.open {
                Some(Dialog::ClearClips { message, .. }) => message,
                other => panic!("{other:?}"),
            }
        };
        let playing = |plugin| Some(soundcraft_model::Insert { sample: Some(kick), ..soundcraft_model::Insert::new(plugin) });
        let track = |e: &Engine, name: &str| e.session().track_by_name(name).unwrap().id;
        let (keys, verb) = (track(&e, "Keys"), track(&e, "Verb"));
        e.session_mut().track_mut(keys).unwrap().instrument = playing("sampler");
        assert_eq!(ask(&e), "Remove 3 clips and 1 file from the session? This plugin loses the audio it plays: Sampler on Keys.");
        e.session_mut().track_mut(verb).unwrap().mixer.inserts[4] = playing("ir_reverb");
        assert!(ask(&e).ends_with(" These plugins lose the audio they play: Sampler on Keys, Convolution Reverb on Verb."), "{}", ask(&e));
    }

    #[test]
    fn an_open_clear_question_names_the_plugins_that_lose_their_audio_now() {
        let mut e = soundcraft_engine::demo::demo_engine();
        let kick = e.session().sources.iter().find(|f| f.name == "Kick").map(|f| f.id).unwrap();
        let clips: Vec<ClipId> = e.session().clips_using(kick).map(|c| c.id).collect();
        let keys = e.session().track_by_name("Keys").unwrap().id;
        e.session_mut().track_mut(keys).unwrap().instrument =
            Some(soundcraft_model::Insert { sample: Some(kick), ..soundcraft_model::Insert::new("sampler") });
        let mut d = Dialogs::default();
        assert!(d.open_clear(&e, clips, vec![kick]));
        let message = |d: &Dialogs| match &d.open {
            Some(Dialog::ClearClips { message, .. }) => message.clone(),
            other => panic!("{other:?}"),
        };
        assert!(message(&d).ends_with(" This plugin loses the audio it plays: Sampler on Keys."), "{}", message(&d));
        e.execute("track.duplicate", &json!({"track": keys.0})).unwrap();
        d.session_changed(e.session());
        assert!(message(&d).contains(" These plugins lose the audio they play: Sampler on Keys, Sampler on "), "{}", message(&d));
    }

    #[test]
    fn elastic_properties_closes_when_a_clip_it_is_for_is_removed() {
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, crate::Services::default());
        let clips = ["Pad", "Bass"].map(|t| app.engine.session().track_by_name(t).unwrap().clips()[0].id);
        app.run("edit.select", json!({"clips": clips})).unwrap();
        assert!(app.dialogs.open_for_command(&app.engine, "clip.elastic_properties"));
        app.run("edit.clear", json!({"clips": [clips[1]]})).unwrap();
        assert_eq!(app.dialogs.open_name(), None);
    }

    #[test]
    fn clip_loop_opens_clip_looping_for_the_selected_clip() {
        let mut e = soundcraft_engine::demo::demo_engine();
        let mut d = Dialogs::default();
        e.execute("edit.select_none", &json!({})).unwrap();
        assert!(!d.open_for_command(&e, "clip.loop"));
        let clip = e.session().track_by_name("Kick").unwrap().clips()[0].clone();
        e.execute("edit.select", &json!({"clips": [clip.id.0]})).unwrap();
        assert!(d.open_for_command(&e, "clip.loop"));
        assert_eq!(d.open_name(), Some("clip_looping"));
        let Some(Dialog::Loop(fields)) = &d.open else { panic!("{:?}", d.open) };
        assert_eq!((fields.by, fields.count, fields.start), (LoopBy::Count, 4, clip.start));
        assert!(!fields.fit, "the dialog opens with Fit to Grid off");
        assert_eq!(fields.format, e.session().edit.main_counter);
        // OK on the untouched field loops exactly four times, whatever its text rounds to.
        let sent = loop_params(e.session(), &LoopFields { by: LoopBy::Length, ..fields.clone() });
        assert_eq!(sent, Some(json!({"length": clip.length * 4})));
    }

    #[test]
    fn loop_length_reads_a_duration_in_every_time_format() {
        let e = soundcraft_engine::demo::demo_engine();
        let s = e.session();
        let start = s.sample_rate.samples(3.0);
        for format in soundcraft_time::TimeFormat::ALL {
            for len in [s.sample_rate.samples(2.0), s.sample_rate.samples(7.5)] {
                let text = soundcraft_time::format_length(start, len, format, s.sample_rate, &s.tempo, s.frame_rate);
                assert_eq!(loop_length(s, &text, format, start), Some(len), "{format:?} {text}");
            }
        }
        let bars = soundcraft_time::TimeFormat::BarsBeats;
        assert_eq!(loop_length(s, "1| 0| 000", bars, start), loop_length(s, "1", bars, start));
        assert_eq!(loop_length(s, "-1| 0| 000", bars, start), None);
        assert_eq!(loop_length(s, "two bars", bars, start), None);
    }

    /// A pre-roll is read back from the span that ends at the selection start, the way the
    /// Transport window writes it, and one reaching past zero is counted from zero.
    #[test]
    fn typed_length_reads_a_span_back_from_its_end() {
        let e = soundcraft_engine::demo::demo_engine();
        let s = e.session();
        let end = s.sample_rate.samples(9.0);
        for format in soundcraft_time::TimeFormat::ALL {
            for len in [s.sample_rate.samples(0.5), s.sample_rate.samples(2.0), s.sample_rate.samples(7.5)] {
                let text = soundcraft_time::format_length(end - len, len, format, s.sample_rate, &s.tempo, s.frame_rate);
                assert_eq!(typed_length(s, &text, format, end, true), Some(len), "{format:?} {text}");
            }
        }
        let bars = soundcraft_time::TimeFormat::BarsBeats;
        let early = s.sample_rate.samples(1.0);
        let text = soundcraft_time::format_length(0, s.sample_rate.samples(4.0), bars, s.sample_rate, &s.tempo, s.frame_rate);
        assert_eq!(typed_length(s, &text, bars, early, true), Some(s.sample_rate.samples(4.0)));
        let min_secs = soundcraft_time::TimeFormat::MinSecs;
        assert_eq!(typed_length(s, "-0:01.000", min_secs, end, true), None, "a length is never negative");
    }

    /// A zero Bars|Beats length is zero samples, also from a point between two ticks.
    #[test]
    fn typed_length_reads_zero_bars_as_zero_samples() {
        let e = soundcraft_engine::demo::demo_engine();
        let mut s = e.session().clone();
        let sr = s.sample_rate;
        s.tempo = soundcraft_time::TempoMap::new(120.0, 4, 4).unwrap();
        // 12 samples past a beat, half a tick at 120 bpm and 48 kHz.
        let anchor = sr.samples(4.0) + 12;
        assert_ne!(s.tempo.tick_to_samples(s.tempo.samples_to_ticks(anchor, sr), sr), anchor);
        let bars = soundcraft_time::TimeFormat::BarsBeats;
        for text in ["0", "0| 0| 000"] {
            assert_eq!(typed_length(&s, text, bars, anchor, true), Some(0), "{text} back");
            assert_eq!(typed_length(&s, text, bars, anchor, false), Some(0), "{text} forward");
        }
    }

    /// A pre-roll in Bars|Beats is counted in the meter at its start, as the Transport window
    /// writes it, also when the meter changes between that start and the selection start.
    #[test]
    fn typed_length_counts_a_pre_roll_in_the_meter_at_its_start() {
        let e = soundcraft_engine::demo::demo_engine();
        let mut s = e.session().clone();
        let sr = s.sample_rate;
        s.tempo = soundcraft_time::TempoMap::new(120.0, 4, 4).unwrap();
        // 4/4 from zero, 3/4 from 2 s (one 4/4 bar at 120 bpm).
        let change = s.tempo.samples_to_ticks(sr.samples(2.0), sr);
        s.tempo.set_meter(change, 3, 4).unwrap();
        let bars = soundcraft_time::TimeFormat::BarsBeats;
        let end = sr.samples(3.5);
        // 3.5 s back from 3.5 s starts at zero, in 4/4: one bar and three beats.
        let text = soundcraft_time::format_length(0, end, bars, sr, &s.tempo, s.frame_rate);
        assert_eq!(text, "1| 3| 000");
        assert_eq!(typed_length(&s, &text, bars, end, true), Some(end));
        for len in [sr.samples(0.5), sr.samples(1.5), sr.samples(2.5), sr.samples(3.0)] {
            let text = soundcraft_time::format_length(end - len, len, bars, sr, &s.tempo, s.frame_rate);
            assert_eq!(typed_length(&s, &text, bars, end, true), Some(len), "{text}");
        }
    }

    #[test]
    fn clip_looping_sends_the_chosen_option() {
        let e = soundcraft_engine::demo::demo_engine();
        let s = e.session();
        let samples = soundcraft_time::TimeFormat::Samples;
        let filled = ("0:01.000".to_string(), 48_001);
        let send = |by, length: &str, fit: bool| {
            loop_params(s, &LoopFields { by, count: 3, length: length.to_string(), format: samples, start: 0, filled: filled.clone(), fit })
        };
        assert_eq!(send(LoopBy::Count, "", false), Some(json!({"count": 3})));
        assert_eq!(send(LoopBy::Length, "4800", false), Some(json!({"length": 4800})));
        assert_eq!(send(LoopBy::Length, "0:01.000", false), Some(json!({"length": 48_001})));
        assert_eq!(send(LoopBy::Length, "0", false), None);
        assert_eq!(send(LoopBy::Length, "soon", false), None);
        assert_eq!(send(LoopBy::Fill, "soon", false), Some(json!({"fill": true})));
        // Fit to Grid rides along with whichever loop option is chosen.
        assert_eq!(send(LoopBy::Count, "", true), Some(json!({"count": 3, "fit": true})));
        assert_eq!(send(LoopBy::Fill, "soon", true), Some(json!({"fill": true, "fit": true})));
        assert_eq!(send(LoopBy::Length, "0", true), None, "a length that does not read sends nothing, fit or not");
        assert!(soundcraft_engine::command_specs().iter().any(|c| c.id == "clip.loop"));
    }

    /// A dialog body like Rename Bus: Name, a spare button to click, and an OK that waits for a new name.
    struct NameDialog {
        name: String,
        submitted: Option<String>,
    }

    fn name_dialog() -> egui_kittest::Harness<'static, NameDialog> {
        let mut h =
            egui_kittest::Harness::builder().with_context_setup(crate::framework::install_headless).with_size(vec2(600.0, 400.0)).build_ui_state(
                |ui, d: &mut NameDialog| {
                    name_field(ui, &mut d.name);
                    let _ = ui.button("Elsewhere");
                    // As `show` reads it: a fresh Enter, while no widget or a text field has the keyboard.
                    let fresh = ui.input(|i| {
                        i.events.iter().any(|e| matches!(e, egui::Event::Key { key: egui::Key::Enter, pressed: true, repeat: false, .. }))
                    });
                    let enter = fresh && (!crate::framework::widget_has_keyboard(ui.ctx()) || ui.ctx().text_edit_focused());
                    let ready = !d.name.trim().is_empty() && d.name.trim() != "Bus 1";
                    if dialog_buttons(ui, "OK", enter, ready, false, ConfirmKeys::Fresh) {
                        d.submitted = Some(d.name.clone());
                    }
                },
                NameDialog { name: "Bus 1".into(), submitted: None },
            );
        h.run_steps(3);
        h
    }

    /// A question whose OK takes the focus as it opens, as Delete Track's does, ignores a held Enter's repeats, but an
    /// assistive-technology click on OK still presses it, even in a frame whose only key press is such a repeat.
    #[test]
    fn an_assistive_click_on_a_focused_ok_counts_in_a_frame_with_a_held_enters_repeat() {
        use egui_kittest::kittest::{NodeT, Queryable};
        // State: (OK pressed, request the focus for OK this frame).
        let mut h =
            egui_kittest::Harness::builder().with_context_setup(crate::framework::install_headless).with_size(vec2(600.0, 400.0)).build_ui_state(
                |ui, (pressed, focus): &mut (bool, bool)| {
                    if buttons_focused(ui, "OK", false, std::mem::take(focus)) {
                        *pressed = true;
                    }
                },
                (false, false),
            );
        h.run_steps(2);
        // Enter goes down before OK has the focus, as the Enter that opens a question does, and stays held: egui
        // reads a press of a key that is not down as a fresh one, whatever the event says.
        let press = |repeat| egui::Event::Key { key: egui::Key::Enter, physical_key: None, pressed: true, repeat, modifiers: egui::Modifiers::NONE };
        h.event(press(false));
        h.run_steps(1);
        h.state_mut().1 = true;
        h.run_steps(3);
        assert!(h.get_by_role_and_label(egui::accesskit::Role::Button, "OK").is_focused(), "the question opens on OK");
        assert!(!h.state().0, "the Enter went down before OK had the focus");
        let repeat = press(true);
        h.event(repeat.clone());
        h.run_steps(2);
        assert!(!h.state().0, "a held Enter's repeat does not press the focused OK");
        // Both in one frame: the harness runs a frame per queued event, so they go straight into the next frame's input.
        let (target_node, target_tree) = h.get_by_role_and_label(egui::accesskit::Role::Button, "OK").accesskit_node().locate();
        let click = egui::accesskit::ActionRequest { action: egui::accesskit::Action::Click, target_node, target_tree, data: None };
        h.input_mut().events.extend([repeat, egui::Event::AccessKitActionRequest(click)]);
        h.run_steps(2);
        assert!(h.state().0, "the assistive click on OK pressed it");
    }

    /// Enter in Name while OK is not ready leaves the dialog open, and Name keeps the keyboard, so typing
    /// goes on replacing the name without a Tab or a click.
    #[test]
    fn enter_on_an_unchanged_name_keeps_typing_in_name() {
        use egui_kittest::kittest::Queryable;
        let mut h = name_dialog();
        let name = || egui::accesskit::Role::TextInput;
        assert!(h.get_by_role_and_label(name(), "Name").is_focused(), "the dialog opens in Name");
        h.key_press(egui::Key::Enter);
        h.run_steps(3);
        assert_eq!(h.state().submitted, None, "OK is not ready on the unchanged name");
        assert!(h.get_by_role_and_label(name(), "Name").is_focused(), "Name has the keyboard again after Enter");
        h.event(egui::Event::Text("Drums".into()));
        h.run_steps(2);
        assert_eq!(h.state().name, "Drums", "the typed name replaced the old one");
        h.key_press(egui::Key::Enter);
        h.run_steps(2);
        assert_eq!(h.state().submitted.as_deref(), Some("Drums"), "Enter on the new name presses OK");
    }

    /// Only Enter in Name brings the focus back to it: a click elsewhere or a Tab keeps the focus where it went.
    #[test]
    fn a_click_or_a_tab_away_from_name_is_not_undone() {
        use egui_kittest::kittest::Queryable;
        let mut h = name_dialog();
        let (input, button) = (egui::accesskit::Role::TextInput, egui::accesskit::Role::Button);
        h.get_by_role_and_label(button, "Elsewhere").click();
        h.run_steps(3);
        assert!(!h.get_by_role_and_label(input, "Name").is_focused(), "a click away from Name keeps it away");

        let mut h = name_dialog();
        h.key_press(egui::Key::Enter);
        h.run_steps(3);
        assert!(h.get_by_role_and_label(input, "Name").is_focused());
        h.key_press(egui::Key::Tab);
        h.run_steps(3);
        assert!(!h.get_by_role_and_label(input, "Name").is_focused(), "Tab after the Enter moves on and stays moved");
    }

    /// A held Enter's repeats don't press OK once Tab has moved the focus there; a fresh Enter does.
    #[test]
    fn a_held_enters_repeats_do_not_press_a_focused_ok() {
        use egui_kittest::kittest::Queryable;
        let mut h = name_dialog();
        h.event(egui::Event::Text("Drums".into()));
        h.run_steps(2);
        let enter =
            |pressed, repeat| egui::Event::Key { key: egui::Key::Enter, physical_key: None, pressed, repeat, modifiers: egui::Modifiers::NONE };
        // Enter goes down on another button and stays held while Tab moves on to OK.
        h.key_press(egui::Key::Tab);
        h.run_steps(2);
        h.event(enter(true, false));
        h.run_steps(2);
        assert_eq!(h.state().submitted, None, "Enter on another button is not OK");
        for _ in 0..2 {
            h.key_press(egui::Key::Tab);
            h.run_steps(2);
        }
        assert!(h.get_by_role_and_label(egui::accesskit::Role::Button, "OK").is_focused(), "Tab reached OK");
        h.event(enter(true, true));
        h.run_steps(2);
        assert_eq!(h.state().submitted, None, "a repeat of a held Enter is not a press of OK");
        h.event(enter(false, false));
        h.run_steps(2);
        h.key_press(egui::Key::Enter);
        h.run_steps(2);
        assert_eq!(h.state().submitted.as_deref(), Some("Drums"), "a fresh Enter on OK presses it");
    }

    /// Track › Delete asks first: the question names the track, the keyboard focus moves into it, Escape keeps the
    /// track, and Delete removes it as one undoable step. A programmatic `track.delete` still asks nothing.
    #[test]
    fn track_delete_from_the_menu_asks_first_and_escape_keeps_the_track() {
        let ctx = egui::Context::default();
        crate::framework::install_headless(&ctx);
        crate::fonts::install(&ctx, true);
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, crate::Services::default());
        let kick = app.engine.session().track_by_name("Kick").unwrap().id;
        let tracks = app.engine.session().tracks.len();
        app.engine.execute("edit.select", &json!({"tracks": [kick.0]})).unwrap();
        let open_dialog = |ctx: &egui::Context, app: &mut SoundApp| {
            crate::menus::invoke_menu(app, "track.delete", "Track > Delete");
            assert_eq!(app.dialogs.open_name(), Some("delete_tracks"));
            assert!(app.engine.session().track(kick).is_some(), "the menu must not delete before the answer");
            dialog_frame(ctx, app, vec![]);
            assert!(crate::framework::widget_has_keyboard(ctx), "the dialog must take the keyboard focus");
        };
        assert!(!crate::framework::widget_has_keyboard(&ctx));
        open_dialog(&ctx, &mut app);
        match &app.dialogs.open {
            Some(Dialog::DeleteTracks { message, .. }) => assert!(message.contains("\"Kick\""), "{message}"),
            other => panic!("{other:?}"),
        }
        dialog_frame(&ctx, &mut app, vec![key(egui::Key::Escape, egui::Modifiers::NONE)]);
        assert!(app.dialogs.open.is_none());
        assert_eq!(app.engine.session().tracks.len(), tracks, "Escape must keep the track");

        open_dialog(&ctx, &mut app);
        dialog_frame(&ctx, &mut app, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
        assert!(app.dialogs.open.is_none());
        assert!(app.engine.session().track(kick).is_none());
        app.run("edit.undo", json!({})).unwrap();
        assert!(app.engine.session().track(kick).is_some(), "undo must bring the track back");

        let snare = app.engine.session().track_by_name("Snare").unwrap().id;
        app.run("track.delete", json!({"tracks": [snare.0]})).unwrap();
        assert!(app.dialogs.open.is_none(), "a programmatic call opens no dialog");
        assert!(app.engine.session().track(snare).is_none());
    }

    #[test]
    fn delete_tracks_question_names_the_tracks_and_the_folder_tracks_that_stay() {
        let mut e = soundcraft_engine::demo::demo_engine();
        let ids: Vec<TrackId> = e.session().tracks.iter().map(|t| t.id).collect();
        let message = |d: &Dialogs| match &d.open {
            Some(Dialog::DeleteTracks { message, .. }) => message.clone(),
            other => panic!("{other:?}"),
        };
        let mut d = Dialogs::default();
        assert!(!d.open_delete_tracks(&e, vec![TrackId(u64::MAX)]), "nothing to delete opens nothing");
        assert!(d.open_delete_tracks(&e, ids[..2].to_vec()));
        let two = message(&d);
        for t in &ids[..2] {
            assert!(two.contains(&e.session().track(*t).unwrap().name), "{two}");
        }
        // A long list names a few tracks and counts the rest, so the question stays short.
        let mut many = ids.clone();
        while many.len() < 12 {
            e.execute("track.new", &json!({"kind": "audio"})).unwrap();
            many = e.session().tracks.iter().map(|t| t.id).collect();
        }
        assert!(d.open_delete_tracks(&e, many.clone()));
        let long = message(&d);
        let last = &e.session().track(*many.last().unwrap()).unwrap().name;
        assert!(!long.contains(&format!("\"{last}\"")) && long.contains(&many.len().to_string()), "{long}");
        // Deleting a folder keeps the tracks inside it, and the question says so.
        e.execute("track.move_to_new_folder", &json!({"tracks": [ids[0].0]})).unwrap();
        let folder = e.session().track(ids[0]).and_then(|t| t.folder).unwrap();
        assert!(d.open_delete_tracks(&e, vec![ids[1]]));
        let plain = message(&d);
        assert!(d.open_delete_tracks(&e, vec![folder]));
        let with_folder = message(&d);
        assert!(with_folder.len() > plain.len() && with_folder.contains("stay"), "{with_folder}");
    }

    /// Undo and Redo roll the id counter back, so a new track can take the id an open Delete Track question names. The
    /// question closes when they run, and if the named tracks change anyway, Delete removes nothing.
    #[test]
    fn a_delete_question_never_deletes_a_track_it_did_not_name() {
        let ctx = egui::Context::default();
        crate::framework::install_headless(&ctx);
        crate::fonts::install(&ctx, true);
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, crate::Services::default());
        let before: Vec<TrackId> = app.engine.session().tracks.iter().map(|t| t.id).collect();
        app.run("track.new", json!({"kind": "audio"})).unwrap();
        let made = app.engine.session().tracks.iter().map(|t| t.id).find(|t| !before.contains(t)).unwrap();
        assert!(app.dialogs.open_delete_tracks(&app.engine, vec![made]));
        dialog_frame(&ctx, &mut app, vec![]);
        app.run("edit.undo", json!({})).unwrap();
        assert!(app.dialogs.open.is_none(), "Undo must close a question about tracks it may have taken away");
        app.run("track.new", json!({"kind": "audio"})).unwrap();
        assert!(app.engine.session().track(made).is_some(), "the new track took the old id, which is the hazard");

        // A change the question was not closed for: the track under the id it shows is not the one it named.
        let kick = app.engine.session().track_by_name("Kick").unwrap().id;
        assert!(app.dialogs.open_delete_tracks(&app.engine, vec![kick]));
        dialog_frame(&ctx, &mut app, vec![]);
        app.engine.execute("track.rename", &json!({"track": kick.0, "name": "Not Kick"})).unwrap();
        dialog_frame(&ctx, &mut app, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
        assert!(app.dialogs.open.is_none());
        assert!(app.engine.session().track(kick).is_some(), "Delete must not remove a track the question did not name");
        assert!(!app.ui.status.is_empty(), "the refusal is reported");
    }

    /// A command that changes what Clear brings down, such as a client duplicating a track whose Sampler plays the file,
    /// rewords the question; a Remove given in the same pass answered the old words, so it removes nothing.
    #[test]
    fn a_remove_given_as_the_clear_question_changes_removes_nothing() {
        let ctx = egui::Context::default();
        crate::framework::install_headless(&ctx);
        crate::fonts::install(&ctx, true);
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, crate::Services::default());
        let kick = app.engine.session().sources.iter().find(|f| f.name == "Kick").map(|f| f.id).unwrap();
        let clips: Vec<ClipId> = app.engine.session().clips_using(kick).map(|c| c.id).collect();
        let keys = app.engine.session().track_by_name("Keys").unwrap().id;
        app.engine.session_mut().track_mut(keys).unwrap().instrument =
            Some(soundcraft_model::Insert { sample: Some(kick), ..soundcraft_model::Insert::new("sampler") });
        assert!(app.dialogs.open_clear(&app.engine, clips, vec![kick]));
        dialog_frame(&ctx, &mut app, vec![]);
        app.run("track.duplicate", json!({"track": keys.0})).unwrap();
        dialog_frame(&ctx, &mut app, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
        assert_eq!(app.dialogs.open_name(), Some("clear_clips"), "the reworded question stays open");
        assert!(app.engine.session().source(kick).is_some(), "Remove must not answer a question the user did not see");
        assert!(!app.ui.status.is_empty(), "the refusal is reported");
        match &app.dialogs.open {
            Some(Dialog::ClearClips { message, .. }) => assert!(message.contains("These plugins lose the audio they play"), "{message}"),
            other => panic!("{other:?}"),
        }
        let release = egui::Event::Key { key: egui::Key::Enter, physical_key: None, pressed: false, repeat: false, modifiers: egui::Modifiers::NONE };
        dialog_frame(&ctx, &mut app, vec![release]);
        dialog_frame(&ctx, &mut app, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
        assert!(app.dialogs.open.is_none(), "{:?} {}", app.dialogs.open, app.ui.status);
        assert!(app.engine.session().source(kick).is_none(), "a Remove on the question as drawn removes the file");
        assert!(!app.ui.status.contains("Nothing was removed"), "the refusal is answered: {}", app.ui.status);
    }

    /// An Enter that arrives in the pass that refuses a Remove was given before the reworded question was on screen, so
    /// it is refused too; the question is answered by an Enter after that.
    #[test]
    fn an_enter_in_the_pass_after_a_refusal_is_refused_too() {
        let ctx = egui::Context::default();
        crate::framework::install_headless(&ctx);
        crate::fonts::install(&ctx, true);
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, crate::Services::default());
        let kick = app.engine.session().sources.iter().find(|f| f.name == "Kick").map(|f| f.id).unwrap();
        let keys = app.engine.session().track_by_name("Keys").unwrap().id;
        app.engine.session_mut().track_mut(keys).unwrap().instrument =
            Some(soundcraft_model::Insert { sample: Some(kick), ..soundcraft_model::Insert::new("sampler") });
        assert!(app.dialogs.open_clear(&app.engine, Vec::new(), vec![kick]));
        dialog_frame(&ctx, &mut app, vec![]);
        // A change the question was not told of: this pass draws the old words and finds the new ones on Remove.
        let verb = app.engine.session().track_by_name("Verb").unwrap().id;
        app.engine.session_mut().track_mut(verb).unwrap().instrument =
            Some(soundcraft_model::Insert { sample: Some(kick), ..soundcraft_model::Insert::new("sampler") });
        let release = egui::Event::Key { key: egui::Key::Enter, physical_key: None, pressed: false, repeat: false, modifiers: egui::Modifiers::NONE };
        dialog_frame(&ctx, &mut app, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
        dialog_frame(&ctx, &mut app, vec![release.clone(), key(egui::Key::Enter, egui::Modifiers::NONE)]);
        assert!(app.engine.session().source(kick).is_some(), "an Enter given before the new question was drawn must not remove");
        dialog_frame(&ctx, &mut app, vec![release, key(egui::Key::Enter, egui::Modifiers::NONE)]);
        assert!(app.engine.session().source(kick).is_none(), "an Enter after the new question was drawn removes");
    }

    /// The question names only the first few plugins, so a plugin that takes the place of one it does not name must still
    /// ask again.
    #[test]
    fn remove_asks_again_when_other_plugins_play_the_file_under_the_same_words() {
        let ctx = egui::Context::default();
        crate::framework::install_headless(&ctx);
        crate::fonts::install(&ctx, true);
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, crate::Services::default());
        let kick = app.engine.session().sources.iter().find(|f| f.name == "Kick").map(|f| f.id).unwrap();
        let (keys, verb) = (app.engine.session().track_by_name("Keys").unwrap().id, app.engine.session().track_by_name("Verb").unwrap().id);
        let playing = Some(soundcraft_model::Insert { sample: Some(kick), ..soundcraft_model::Insert::new("sampler") });
        app.engine.session_mut().track_mut(keys).unwrap().instrument = playing.clone();
        assert!(app.dialogs.open_clear(&app.engine, Vec::new(), vec![kick]));
        dialog_frame(&ctx, &mut app, vec![]);
        // The Sampler moves to another track with the same name: the words stay, the plugin is another one.
        app.engine.session_mut().track_mut(keys).unwrap().instrument = None;
        app.engine.session_mut().track_mut(keys).unwrap().name = "Old Keys".into();
        app.engine.session_mut().track_mut(verb).unwrap().instrument = playing;
        // The last change goes through a command, which words the question again from the session as it is now.
        app.run("track.rename", json!({"track": verb.0, "name": "Keys"})).unwrap();
        dialog_frame(&ctx, &mut app, vec![]);
        dialog_frame(&ctx, &mut app, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
        assert!(app.engine.session().source(kick).is_some(), "Remove must not detach plugins it did not ask about");
        assert_eq!(app.dialogs.open_name(), Some("clear_clips"));
        assert!(app.ui.status.contains("Nothing was removed"), "{}", app.ui.status);
    }

    /// A command that takes one of the listed files away leaves the question about the other, and Remove sends only that
    /// one; with none left the question closes.
    #[test]
    fn a_clear_question_drops_files_that_are_gone() {
        let ctx = egui::Context::default();
        crate::framework::install_headless(&ctx);
        crate::fonts::install(&ctx, true);
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, crate::Services::default());
        let file = |app: &SoundApp, name: &str| app.engine.session().sources.iter().find(|f| f.name == name).map(|f| f.id).unwrap();
        let (kick, hats) = (file(&app, "Kick"), file(&app, "Hats"));
        assert!(app.dialogs.open_clear(&app.engine, Vec::new(), vec![kick, hats]));
        dialog_frame(&ctx, &mut app, vec![]);
        app.run("clip.clear", json!({"sources": [hats.0], "with_clips": true})).unwrap();
        assert!(matches!(&app.dialogs.open, Some(Dialog::ClearClips { sources, .. }) if *sources == vec![kick]));
        dialog_frame(&ctx, &mut app, vec![]);
        dialog_frame(&ctx, &mut app, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
        assert!(app.engine.session().source(kick).is_none(), "Remove takes the file that is left: {}", app.ui.status);
        assert!(app.dialogs.open.is_none());

        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, crate::Services::default());
        let kick = file(&app, "Kick");
        assert!(app.dialogs.open_clear(&app.engine, Vec::new(), vec![kick]));
        app.run("clip.clear", json!({"sources": [kick.0], "with_clips": true})).unwrap();
        assert!(app.dialogs.open.is_none(), "nothing is left to clear");
    }

    /// Undo and Redo roll the id counter back, so a file or clip made afterwards can take an id the open Clear question
    /// names: the question closes rather than remove the one that took it.
    #[test]
    fn undo_closes_an_open_clear_question() {
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, crate::Services::default());
        let kick = app.engine.session().sources.iter().find(|f| f.name == "Kick").map(|f| f.id).unwrap();
        assert!(app.dialogs.open_clear(&app.engine, Vec::new(), vec![kick]));
        app.dialogs.history_moved();
        assert!(app.dialogs.open.is_none());
    }

    /// The question about an older preset names a sound by its id, which Undo can give to another sound.
    #[test]
    fn undo_closes_an_open_older_preset_question() {
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, crate::Services::default());
        old_preset::ask(&mut app, "load", &json!("old.json"), &json!({"tracks": [1], "session_sources": [{"source": 2, "name": "Kick"}]}));
        assert!(matches!(app.dialogs.open, Some(Dialog::OldPreset { .. })));
        app.dialogs.history_moved();
        assert!(app.dialogs.open.is_none());
    }

    /// A repeat of a held Enter does not press Remove once the keyboard focus is there; a fresh Enter does.
    #[test]
    fn a_held_enters_repeats_do_not_press_remove() {
        let ctx = egui::Context::default();
        crate::framework::install_headless(&ctx);
        crate::fonts::install(&ctx, true);
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, crate::Services::default());
        let kick = app.engine.session().sources.iter().find(|f| f.name == "Kick").map(|f| f.id).unwrap();
        assert!(app.dialogs.open_clear(&app.engine, Vec::new(), vec![kick]));
        // The Enter that chose Clear goes down in the frame the dialog opens, and is still held after.
        dialog_frame(&ctx, &mut app, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
        // Let the sizing pass finish with Enter still down, then Tab to Cancel and Remove.
        dialog_frame(&ctx, &mut app, vec![]);
        for _ in 0..2 {
            dialog_frame(&ctx, &mut app, vec![key(egui::Key::Tab, egui::Modifiers::NONE)]);
            dialog_frame(
                &ctx,
                &mut app,
                vec![egui::Event::Key { key: egui::Key::Tab, physical_key: None, pressed: false, repeat: false, modifiers: egui::Modifiers::NONE }],
            );
        }
        // Desktop windows deliver held key presses with `repeat: false`.
        let held = egui::Event::Key { key: egui::Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE };
        for _ in 0..3 {
            dialog_frame(&ctx, &mut app, vec![held.clone()]);
        }
        assert!(app.engine.session().source(kick).is_some(), "a repeated Enter must not remove");
        let release = egui::Event::Key { key: egui::Key::Enter, physical_key: None, pressed: false, repeat: false, modifiers: egui::Modifiers::NONE };
        dialog_frame(&ctx, &mut app, vec![release]);
        dialog_frame(&ctx, &mut app, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
        assert!(app.engine.session().source(kick).is_none(), "a fresh Enter removes");
    }

    /// An Enter still held from the action that opened Delete Track repeats into the dialog; only a fresh press deletes.
    #[test]
    fn a_held_enter_does_not_press_delete() {
        let ctx = egui::Context::default();
        crate::framework::install_headless(&ctx);
        crate::fonts::install(&ctx, true);
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, crate::Services::default());
        let kick = app.engine.session().track_by_name("Kick").unwrap().id;
        assert!(app.dialogs.open_delete_tracks(&app.engine, vec![kick]));
        // The Enter that chose Delete goes down in the frame the dialog opens, and is still held after.
        dialog_frame(&ctx, &mut app, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
        assert!(crate::framework::widget_has_keyboard(&ctx), "Delete holds the focus");
        // Desktop windows deliver held key presses with `repeat: false`.
        let held = egui::Event::Key { key: egui::Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE };
        for _ in 0..3 {
            dialog_frame(&ctx, &mut app, vec![held.clone()]);
        }
        assert!(app.engine.session().track(kick).is_some(), "a repeated Enter must not delete");
        assert_eq!(app.dialogs.open_name(), Some("delete_tracks"));
        let release = egui::Event::Key { key: egui::Key::Enter, physical_key: None, pressed: false, repeat: false, modifiers: egui::Modifiers::NONE };
        dialog_frame(&ctx, &mut app, vec![release]);
        assert!(app.engine.session().track(kick).is_some());
        dialog_frame(&ctx, &mut app, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
        assert!(app.engine.session().track(kick).is_none(), "a fresh Enter deletes");
    }

    /// An audio track whose clips (start, length) come from recorded files, the first `locked` of them
    /// edit-locked, and a take of `take.1` frames recorded at `take.0` that is held over them. Each file is a
    /// new one in `dir`.
    fn held_audio_take(dir: &std::path::Path, clips: &[(i64, usize)], locked: usize, take: (i64, usize)) -> (Engine, Vec<ClipId>) {
        std::fs::create_dir_all(dir).unwrap();
        let wav = |name: &str, frames: usize| {
            let path = dir.join(name);
            let buf = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; frames]] };
            std::fs::write(&path, craft_audio::encode(&buf, &craft_audio::EncodeOptions::default()).unwrap()).unwrap();
            path
        };
        let mut e = Engine::default();
        let id = e.execute("track.new", &json!({"name": "Vox", "kind": "audio", "format": "mono"})).unwrap()["tracks"][0].as_u64().unwrap();
        let t = soundcraft_model::TrackId(id);
        for (k, (at, frames)) in clips.iter().enumerate() {
            soundcraft_engine::io::add_recording(&mut e, *at, vec![(t, wav(&format!("Base_{k}.wav"), *frames))], None);
        }
        let ids: Vec<ClipId> = e.session().tracks[0].clips().iter().map(|c| c.id).collect();
        e.execute("clip.edit_lock", &json!({"clips": ids[..locked].iter().map(|c| c.0).collect::<Vec<_>>()})).unwrap();
        assert!(soundcraft_engine::io::add_recording(&mut e, take.0, vec![(t, wav("Take_01.wav", take.1))], None).is_empty());
        (e, ids)
    }

    /// Tab from Cancel, which has the focus as the Place Take question opens, to Place.
    fn tab_to_place(ctx: &egui::Context, app: &mut SoundApp) {
        dialog_frame(ctx, app, vec![key(egui::Key::Tab, egui::Modifiers::NONE)]);
    }

    /// The Place Take question names the edit-locked clip the held take would change. Escape, or a Space or Enter
    /// meant for the transport, keeps the take off the timeline; Place cuts the locked clip around it, the pieces
    /// staying edit-locked, as one undo step.
    #[test]
    fn place_take_question_names_the_locked_clip_and_places_only_on_place() {
        let ctx = egui::Context::default();
        crate::fonts::install(&ctx, true);
        let dir = std::env::temp_dir().join(format!("soundcraft-place-question-{}", std::process::id()));
        let (e, ids) = held_audio_take(&dir, &[(0, 96_000)], 1, (48_000, 24_000));
        let locked = e.session().find_clip(ids[0]).unwrap().1.clone();
        let mut app = SoundApp::new(e, None, crate::Services::default());
        let clips = |app: &SoundApp| app.engine.session().tracks[0].clips().iter().map(|c| (c.start, c.end(), c.edit_locked)).collect::<Vec<_>>();
        let before = clips(&app);
        assert!(app.dialogs.open_place_takes(&app.engine));
        match &app.dialogs.open {
            Some(Dialog::PlaceTakes { message, .. }) => assert!(message.contains(&format!("\"{}\"", locked.name)), "{message}"),
            other => panic!("{other:?}"),
        }
        dialog_frame(&ctx, &mut app, vec![]);
        assert!(crate::framework::widget_has_keyboard(&ctx), "the question takes the keyboard focus");
        dialog_frame(&ctx, &mut app, vec![key(egui::Key::Escape, egui::Modifiers::NONE)]);
        assert!(app.dialogs.open.is_none());
        assert_eq!(clips(&app), before, "Escape places nothing");
        assert!(!app.engine.locked_takes.held.is_empty(), "the take is still held");

        for stray in [egui::Key::Space, egui::Key::Enter] {
            assert!(app.dialogs.open_place_takes(&app.engine));
            dialog_frame(&ctx, &mut app, vec![]);
            dialog_frame(&ctx, &mut app, vec![key(stray, egui::Modifiers::NONE)]);
            // Released, so the next press of the key is a fresh one.
            let release = egui::Event::Key { key: stray, physical_key: None, pressed: false, repeat: false, modifiers: egui::Modifiers::NONE };
            dialog_frame(&ctx, &mut app, vec![release]);
            assert!(app.dialogs.open.is_none(), "{stray:?} answers Cancel");
            assert_eq!(clips(&app), before, "{stray:?} places nothing");
        }

        assert!(app.dialogs.open_place_takes(&app.engine));
        dialog_frame(&ctx, &mut app, vec![]);
        tab_to_place(&ctx, &mut app);
        dialog_frame(&ctx, &mut app, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
        let after = clips(&app);
        assert!(after.windows(2).all(|w| w[0].1 <= w[1].0), "no overlap: {after:?}");
        assert_eq!(after.iter().filter(|c| c.2).map(|c| (c.0, c.1)).collect::<Vec<_>>(), [(0, 48_000), (72_000, before[0].1)], "{after:?}");
        assert!(app.engine.locked_takes.held.is_empty());
        app.run("edit.undo", json!({})).unwrap();
        assert_eq!(clips(&app), before, "one undo step");
    }

    /// The Place Take question places only the takes it described: when another pass (one the control port ran,
    /// which holds its take without asking) replaces what is held while the question is open, the question closes
    /// and nothing is placed. The later take stays held for an intentional Place Held Takes.
    #[test]
    fn place_take_question_never_places_a_later_pass() {
        use soundcraft_engine::io::LockedTakes;
        let ctx = egui::Context::default();
        crate::fonts::install(&ctx, true);
        let dir = std::env::temp_dir().join(format!("soundcraft-place-later-{}", std::process::id()));
        let (e, _) = held_audio_take(&dir, &[(0, 96_000)], 1, (48_000, 24_000));
        let t = e.session().tracks[0].id;
        let later_take = dir.join("Take_02.wav");
        let buf = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; 12_000]] };
        std::fs::write(&later_take, craft_audio::encode(&buf, &craft_audio::EncodeOptions::default()).unwrap()).unwrap();
        let mut app = SoundApp::new(e, None, crate::Services::default());
        let clips = |app: &SoundApp| app.engine.session().tracks[0].clips().iter().map(|c| (c.start, c.end(), c.edit_locked)).collect::<Vec<_>>();
        let before = clips(&app);
        assert!(app.dialogs.open_place_takes(&app.engine));
        dialog_frame(&ctx, &mut app, vec![]);
        tab_to_place(&ctx, &mut app);
        // Another pass ends while the question is open: its take replaces the held one.
        app.engine.locked_takes = LockedTakes::default();
        assert!(soundcraft_engine::io::add_recording(&mut app.engine, 12_000, vec![(t, later_take)], None).is_empty());
        let later = app.engine.locked_takes.held.clone();
        assert!(
            later.len() == 1 && later[0].file.as_deref().is_some_and(|f| f.ends_with("Take_02.wav")),
            "the later pass holds its own take: {later:?}"
        );
        dialog_frame(&ctx, &mut app, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
        assert!(app.dialogs.open.is_none(), "the question closes");
        assert_eq!(clips(&app), before, "Place never placed the later take");
        assert_eq!(app.engine.locked_takes.held, later, "the later take is still held");
    }

    /// The Place Take question names every edit-locked clip Place would cut. When a clip under the held take
    /// becomes edit-locked while the question is open (`clip.edit_lock` from the control port, or an Undo that
    /// brings one back), the held takes are unchanged but Place would cut a clip the question did not name: the
    /// question closes and nothing is placed. The take stays held for an intentional Place Held Takes.
    #[test]
    fn place_take_question_closes_when_another_clip_under_the_take_is_edit_locked() {
        let ctx = egui::Context::default();
        crate::fonts::install(&ctx, true);
        let dir = std::env::temp_dir().join(format!("soundcraft-place-relocked-{}", std::process::id()));
        let (e, ids) = held_audio_take(&dir, &[(0, 60_000), (60_000, 36_000)], 1, (48_000, 24_000));
        let b = ids[1];
        let mut app = SoundApp::new(e, None, crate::Services::default());
        let clips = |app: &SoundApp| app.engine.session().tracks[0].clips().iter().map(|c| (c.start, c.end(), c.edit_locked)).collect::<Vec<_>>();
        assert!(app.dialogs.open_place_takes(&app.engine));
        dialog_frame(&ctx, &mut app, vec![]);
        tab_to_place(&ctx, &mut app);
        let held = app.engine.locked_takes.held.clone();
        app.run("clip.edit_lock", json!({"clips": [b.0]})).unwrap();
        let before = clips(&app);
        dialog_frame(&ctx, &mut app, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
        assert!(app.dialogs.open.is_none(), "the question closes");
        assert_eq!(clips(&app), before, "Place never cut the clip the question did not name");
        assert_eq!(app.engine.locked_takes.held, held, "the take is still held");
    }

    /// After Place, the status line says how many clips were placed and how many takes were left out (their track,
    /// playlist or file is gone), and claims a cut only when a placed take cut an edit-locked clip.
    #[test]
    fn place_take_status_reports_takes_left_out() {
        let dir = std::env::temp_dir().join(format!("soundcraft-place-status-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let wav = |name: &str, frames: usize| {
            let path = dir.join(name);
            let buf = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; frames]] };
            std::fs::write(&path, craft_audio::encode(&buf, &craft_audio::EncodeOptions::default()).unwrap()).unwrap();
            path
        };
        for both_gone in [true, false] {
            let ctx = egui::Context::default();
            crate::fonts::install(&ctx, true);
            let mut e = Engine::default();
            let mut tracks = Vec::new();
            for name in ["A", "B"] {
                let id = e.execute("track.new", &json!({"name": name, "kind": "audio", "format": "mono"})).unwrap()["tracks"][0].as_u64().unwrap();
                let t = soundcraft_model::TrackId(id);
                soundcraft_engine::io::add_recording(&mut e, 0, vec![(t, wav(&format!("Base_{name}.wav"), 96_000))], None);
                let base = e.session().track(t).unwrap().clips()[0].id;
                e.execute("clip.edit_lock", &json!({"clips": [base.0]})).unwrap();
                tracks.push(t);
            }
            let takes = tracks.iter().zip(["A", "B"]).map(|(t, n)| (*t, wav(&format!("Take_{n}.wav"), 24_000))).collect();
            assert!(soundcraft_engine::io::add_recording(&mut e, 12_000, takes, None).is_empty());
            e.session_mut().sources.retain(|s| s.name != "Take_B" && !(both_gone && s.name == "Take_A"));
            let mut app = SoundApp::new(e, None, crate::Services::default());
            assert!(app.dialogs.open_place_takes(&app.engine));
            dialog_frame(&ctx, &mut app, vec![]);
            tab_to_place(&ctx, &mut app);
            dialog_frame(&ctx, &mut app, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
            let status = app.ui.status.clone();
            if both_gone {
                assert!(status.contains("2 take(s) not placed") && !status.contains("cut"), "{status}");
            } else {
                assert!(status.contains("Placed 1 clip(s)") && status.contains("cut") && status.contains("1 take(s) not placed"), "{status}");
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A whole app frame, as the window runs it: the rename form runs on the app's dialog host, after the dialogs.
    fn hosted_frame(ctx: &egui::Context, app: &mut SoundApp, events: Vec<egui::Event>) {
        let raw =
            egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(1600.0, 1000.0))), events, ..Default::default() };
        let mut output = ctx.run_ui(raw, |ui| {
            app.logic(&ui.ctx().clone());
            app.ui(ui);
        });
        output.textures_delta.clear();
    }

    /// A due Place Take question never closes another dialog, and another dialog never loses it: it opens once no
    /// other is open, and comes back after Unsaved Changes is canceled.
    #[test]
    fn place_take_question_waits_for_other_dialogs() {
        let ctx = egui::Context::default();
        crate::fonts::install(&ctx, true);
        crate::framework::install_headless(&ctx);
        let dir = std::env::temp_dir().join(format!("soundcraft-place-waits-{}", std::process::id()));
        let (e, ids) = held_audio_take(&dir, &[(0, 96_000)], 1, (48_000, 24_000));
        let mut app = SoundApp::new(e, None, crate::Services::default());
        // A dialog open when a pass ends stays.
        app.dialogs.open_rename_clip(ids[0], "typed");
        app.dialogs.ask_place_takes();
        hosted_frame(&ctx, &mut app, vec![]);
        assert_eq!(app.dialogs.open_name(), Some("rename_clip"));
        // The form takes keys once the host has drawn it, and closes a pass after its Escape.
        hosted_frame(&ctx, &mut app, vec![]);
        hosted_frame(&ctx, &mut app, vec![key(egui::Key::Escape, egui::Modifiers::NONE)]);
        hosted_frame(&ctx, &mut app, vec![]);
        hosted_frame(&ctx, &mut app, vec![]);
        assert_eq!(app.dialogs.open_name(), Some("place_takes"));
        // Closing the session asks to save over the question, which follows the Cancel.
        assert!(ask_to_save(&mut app, "session.close", &json!({})));
        hosted_frame(&ctx, &mut app, vec![]);
        assert_eq!(app.dialogs.open_name(), Some("save_changes"));
        hosted_frame(&ctx, &mut app, vec![key(egui::Key::Escape, egui::Modifiers::NONE)]);
        hosted_frame(&ctx, &mut app, vec![]);
        assert_eq!(app.dialogs.open_name(), Some("place_takes"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A question waiting for another dialog is withdrawn by a later pass that does not ask (the control port's
    /// default, `keep`): when the dialog closes, no question opens about that pass's take.
    #[test]
    fn a_later_pass_that_does_not_ask_withdraws_a_waiting_place_take_question() {
        use soundcraft_engine::io::OverEditLocked;
        let ctx = egui::Context::default();
        crate::fonts::install(&ctx, true);
        crate::framework::install_headless(&ctx);
        let dir = std::env::temp_dir().join(format!("soundcraft-place-withdrawn-{}", std::process::id()));
        let (e, ids) = held_audio_take(&dir, &[(0, 96_000)], 1, (48_000, 24_000));
        let track = e.session().tracks[0].id;
        let mut app = SoundApp::new(e, None, crate::Services::default());
        app.dialogs.open_rename_clip(ids[0], "typed");
        app.dialogs.ask_place_takes();
        // A pass that keeps its take off the timeline ends while Rename is open.
        let later = dir.join("Take_02.wav");
        let buf = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; 24_000]] };
        std::fs::write(&later, craft_audio::encode(&buf, &craft_audio::EncodeOptions::default()).unwrap()).unwrap();
        app.engine.over_edit_locked = OverEditLocked::Keep;
        app.take_plan = Some(soundcraft_engine::io::Recording {
            start: 48_000,
            pass: None,
            punch: None,
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![soundcraft_engine::io::Take { track, path: later, channels: 1, bus: false, input_offset: 0 }],
            new_playlists: false,
            placed: Vec::new(),
        });
        app.engine.transport.recording = true;
        app.stop_play();
        assert!(!app.engine.locked_takes.held.is_empty(), "the later take is held");
        hosted_frame(&ctx, &mut app, vec![]);
        assert_eq!(app.dialogs.open_name(), Some("rename_clip"));
        // The form takes keys once the host has drawn it, and closes a pass after its Escape.
        hosted_frame(&ctx, &mut app, vec![]);
        hosted_frame(&ctx, &mut app, vec![key(egui::Key::Escape, egui::Modifiers::NONE)]);
        hosted_frame(&ctx, &mut app, vec![]);
        hosted_frame(&ctx, &mut app, vec![]);
        assert!(app.dialogs.open.is_none(), "no question opens for a pass that did not ask");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Place Held Takes run from the command palette or a menu says what it did, as the question's Place does.
    #[test]
    fn place_held_takes_from_the_palette_updates_the_status() {
        let dir = std::env::temp_dir().join(format!("soundcraft-place-palette-{}", std::process::id()));
        let (e, _) = held_audio_take(&dir, &[(0, 96_000)], 1, (48_000, 24_000));
        let mut app = SoundApp::new(e, None, crate::Services::default());
        app.ui.status = "1 take(s) not placed".into();
        crate::menus::invoke_menu(&mut app, "transport.place_held_takes", "");
        assert!(app.ui.status.contains("Placed 1 clip(s)"), "{}", app.ui.status);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The track being recorded stays through the pass: Track › New, Duplicate and Delete open no
    /// dialog and do nothing, and an undo that would remove the track (here: undoing its creation)
    /// is refused. The take is placed at Stop, and the creation can be undone after it.
    #[test]
    fn the_track_being_recorded_stays_until_the_pass_stops() {
        use soundcraft_playback::midi::{MidiInputs, RecordedMidi};
        let mut app = SoundApp::new(Engine::default(), None, crate::Services::default());
        app.run("track.new", json!({"name": "Keys", "kind": "instrument", "format": "mono"})).unwrap();
        let keys = app.engine.session().tracks[0].id;
        app.run("mix.record_arm", json!({"tracks": [keys.0], "value": true})).unwrap();
        app.midi_inputs = Some(MidiInputs::with_port_names(Vec::new(), vec!["Keys".to_string()]));
        app.run("transport.record", json!({})).unwrap();
        app.handle_transport(0.0);
        assert!(app.engine.transport.recording);
        app.midi_take.push(RecordedMidi { at: 2_400, port: 0, status: 0x90, data1: 60, data2: 100, arrived: 0, echo: false });
        app.midi_take.push(RecordedMidi { at: 4_800, port: 0, status: 0x80, data1: 60, data2: 0, arrived: 0, echo: false });
        app.handle_transport(0.5);
        for id in ["track.new", "track.duplicate", "track.delete"] {
            assert!(!app.dialogs.open_for_command(&app.engine, id), "{id}: no dialog");
            assert!(app.run(id, json!({"tracks": [keys.0]})).is_err(), "{id}");
        }
        assert!(app.run("edit.undo", json!({})).is_err(), "undoing the track's creation waits for Stop");
        assert_eq!(app.ui.status, "Stop recording first");
        assert_eq!(app.engine.session().tracks.len(), 1);
        app.run("transport.stop", json!({})).unwrap();
        app.handle_transport(0.0);
        assert_eq!(app.engine.session().track(keys).map(|t| t.clips().len()), Some(1), "the take is placed");
        app.run("edit.undo", json!({})).unwrap();
        assert!(app.engine.session().track(keys).is_some_and(|t| t.clips().is_empty()), "the take is undone first");
        app.run("edit.undo", json!({})).unwrap();
        assert!(app.engine.session().tracks.is_empty(), "then the track");
    }

    /// The track's right-click menu greys out Delete and the other Track commands that wait for
    /// the take, as the Track menu does, so Delete asks nothing it can't do; a command that keeps
    /// the track stays available, and after Stop Delete comes back.
    #[test]
    fn the_track_menu_greys_out_what_waits_for_the_take() {
        use soundcraft_playback::midi::{MidiInputs, RecordedMidi};
        let mut app = SoundApp::new(Engine::default(), None, crate::Services::default());
        app.run("track.new", json!({"name": "Keys", "kind": "instrument", "format": "mono"})).unwrap();
        let keys = app.engine.session().tracks[0].id;
        app.run("mix.record_arm", json!({"tracks": [keys.0], "value": true})).unwrap();
        app.midi_inputs = Some(MidiInputs::with_port_names(Vec::new(), vec!["Keys".to_string()]));
        app.run("transport.record", json!({})).unwrap();
        app.handle_transport(0.0);
        app.midi_take.push(RecordedMidi { at: 2_400, port: 0, status: 0x90, data1: 60, data2: 100, arrived: 0, echo: false });
        app.handle_transport(0.5);
        let enabled = |app: &SoundApp, cmd: &str| crate::edit_window::track_menu_item_enabled(app, cmd, &[keys.0]);
        for cmd in ["track.delete", "track.split_into_mono", "track.move_to_new_folder"] {
            assert!(!enabled(&app, cmd), "{cmd}: greyed out during the pass");
        }
        assert!(enabled(&app, "track.hide"), "a command that keeps the track stays available");
        assert!(app.engine.transport.recording);
        app.run("transport.stop", json!({})).unwrap();
        app.handle_transport(0.0);
        assert!(enabled(&app, "track.delete"), "Delete comes back after Stop");
    }

    /// A menu command that waits for the take, picked where its greyed-out item is not checked
    /// (Search, or `ui.menu.invoke` from the control port), is refused as its shortcut is: New
    /// Session and Open Session reach no save question, which would stop the take, and Track ›
    /// New... opens no dialog; the take goes on and the status line says why. After Stop the menu
    /// opens New Tracks again.
    #[test]
    fn a_blocked_menu_command_during_a_pass_leaves_the_take_running() {
        use soundcraft_playback::midi::{MidiInputs, RecordedMidi};
        let mut app = SoundApp::new(Engine::default(), None, crate::Services::default());
        app.run("track.new", json!({"name": "Keys", "kind": "instrument", "format": "mono"})).unwrap();
        let keys = app.engine.session().tracks[0].id;
        app.run("mix.record_arm", json!({"tracks": [keys.0], "value": true})).unwrap();
        app.midi_inputs = Some(MidiInputs::with_port_names(Vec::new(), vec!["Keys".to_string()]));
        // A modified session: New and Open would ask whether to save it first.
        app.run("track.rename", json!({"track": keys.0, "name": "Lead"})).unwrap();
        app.run("transport.record", json!({})).unwrap();
        app.handle_transport(0.0);
        app.midi_take.push(RecordedMidi { at: 2_400, port: 0, status: 0x90, data1: 60, data2: 100, arrived: 0, echo: false });
        app.handle_transport(0.5);
        for (id, path) in [
            ("session.new", "File > New Session..."),
            ("session.open", "File > Open Session..."),
            ("ui.new_tracks_dialog", "Track > New..."),
            ("track.create_click", "Track > Create Click Track"),
        ] {
            app.ui.status.clear();
            crate::menus::invoke_menu(&mut app, id, path);
            assert!(app.engine.transport.recording, "{id}: the take goes on");
            assert!(app.dialogs.open.is_none(), "{id}: no dialog or save question");
            assert_eq!(app.ui.status, "Stop recording first", "{id}");
        }
        assert_eq!(app.engine.session().tracks.len(), 1);
        app.run("transport.stop", json!({})).unwrap();
        app.handle_transport(0.0);
        crate::menus::invoke_menu(&mut app, "ui.new_tracks_dialog", "Track > New...");
        assert_eq!(app.dialogs.open_name(), Some("new_tracks"), "after Stop the menu opens New Tracks");
    }

    /// The New Tracks buttons and empty-area double-clicks open no dialog during a pass and say why on the status
    /// line, without adding a track; after Stop they open New Tracks.
    #[test]
    fn a_new_tracks_click_during_a_pass_says_why_it_opens_nothing() {
        let mut app = SoundApp::new(Engine::default(), None, crate::Services::default());
        app.engine.transport.recording = true;
        app.ui.status.clear();
        assert!(!open_or_refuse(&mut app, "track.new"));
        assert!(app.dialogs.open.is_none());
        assert_eq!(app.ui.status, "Stop recording first");
        assert!(app.engine.session().tracks.is_empty(), "no track was added");
        app.engine.transport.recording = false;
        assert!(open_or_refuse(&mut app, "track.new"));
        assert_eq!(app.dialogs.open_name(), Some("new_tracks"));
    }

    /// What leaves the session while a take is recording is refused with the reason, also without unsaved changes:
    /// Quit in the window's own menu, closing the window, a dropped session file and one the browser read. No question
    /// opens and the window stays. After Stop, Quit asks about the take (#3786).
    #[test]
    fn leaving_the_session_during_a_pass_is_refused_and_the_take_goes_on() {
        use soundcraft_playback::midi::{MidiInputs, RecordedMidi};
        let ctx = egui::Context::default();
        crate::framework::install_headless(&ctx);
        let close_window = |app: &mut SoundApp| {
            let mut raw = egui::RawInput::default();
            raw.viewports.entry(egui::ViewportId::ROOT).or_default().events.push(egui::ViewportEvent::Close);
            let mut out = ctx.run_ui(raw, |ui| app.close_path(ui.ctx()));
            out.textures_delta.clear();
            out.viewport_output[&egui::ViewportId::ROOT].commands.contains(&egui::ViewportCommand::CancelClose)
        };
        for modified in [true, false] {
            let mut app = SoundApp::new(Engine::default(), None, crate::Services::default());
            app.run("track.new", json!({"name": "Keys", "kind": "instrument", "format": "mono"})).unwrap();
            app.run("mix.record_arm", json!({"value": true})).unwrap();
            let bytes = serde_json::to_vec(app.engine.session()).unwrap();
            app.midi_inputs = Some(MidiInputs::with_port_names(Vec::new(), vec!["Keys".to_string()]));
            if !modified {
                app.engine.mark_clean();
            }
            app.run("transport.record", json!({})).unwrap();
            app.handle_transport(0.0);
            app.midi_take.push(RecordedMidi { at: 2_400, port: 0, status: 0x90, data1: 60, data2: 100, arrived: 0, echo: false });
            app.handle_transport(0.5);
            assert_eq!(app.engine.is_dirty(), modified);
            for way in ["quit", "close", "drop", "browser"] {
                app.ui.status.clear();
                match way {
                    "quit" => assert!(run_or_ask(&mut app, "app.quit", json!({})).is_err()),
                    "close" => assert!(close_window(&mut app), "the window stays open"),
                    "drop" => {
                        open_path(&mut app, std::path::Path::new("Other.scraft"));
                    }
                    _ => open_session_bytes(&mut app, "Other.scraft".into(), bytes.clone()),
                }
                assert!(app.engine.transport.recording, "{way}: the take goes on");
                assert!(app.dialogs.open.is_none() && !app.quit_requested && !app.opening.pending(), "{way}");
                assert_eq!(app.ui.status, "Stop recording first", "{way}");
            }
            app.run("transport.stop", json!({})).unwrap();
            app.handle_transport(0.0);
            assert_eq!(app.engine.session().tracks[0].clips().len(), 1, "the take is placed at Stop");
            assert!(close_window(&mut app), "held open by the question");
            assert!(matches!(app.dialogs.open, Some(Dialog::SaveChanges { .. })));
        }
    }

    /// A shortcut for a command that waits for the take (New Session, Open Session, New Tracks) is
    /// refused during the pass, as its greyed-out menu item is: the take goes on, no dialog or
    /// save question opens, and the status line says why. After Stop the shortcut opens its dialog.
    #[test]
    fn a_blocked_shortcut_during_a_pass_leaves_the_take_running() {
        use soundcraft_playback::midi::{MidiInputs, RecordedMidi};
        let ctx = egui::Context::default();
        ctx.set_os(egui::os::OperatingSystem::Mac);
        crate::framework::install_headless(&ctx);
        crate::fonts::install(&ctx, true);
        let mut app = SoundApp::new(Engine::default(), None, crate::Services::default());
        app.run("track.new", json!({"name": "Keys", "kind": "instrument", "format": "mono"})).unwrap();
        let keys = app.engine.session().tracks[0].id;
        app.run("mix.record_arm", json!({"tracks": [keys.0], "value": true})).unwrap();
        app.midi_inputs = Some(MidiInputs::with_port_names(Vec::new(), vec!["Keys".to_string()]));
        app.run("transport.record", json!({})).unwrap();
        app.handle_transport(0.0);
        app.midi_take.push(RecordedMidi { at: 2_400, port: 0, status: 0x90, data1: 60, data2: 100, arrived: 0, echo: false });
        app.handle_transport(0.5);
        let cmd = egui::Modifiers { command: true, mac_cmd: true, ..Default::default() };
        let cmd_shift = egui::Modifiers { shift: true, ..cmd };
        for (k, mods, id) in [(egui::Key::N, cmd, "session.new"), (egui::Key::O, cmd, "session.open"), (egui::Key::N, cmd_shift, "track.new")] {
            app.ui.status.clear();
            let release = egui::Event::Key { key: k, physical_key: None, pressed: false, repeat: false, modifiers: mods };
            dialog_frame(&ctx, &mut app, vec![key(k, mods), release]);
            assert!(app.engine.transport.recording, "{id}: the take goes on");
            assert!(app.dialogs.open.is_none(), "{id}: no dialog or save question");
            assert_eq!(app.ui.status, "Stop recording first", "{id}");
        }
        assert_eq!(app.engine.session().tracks.len(), 1);
        assert!(app.engine.session().track(keys).is_some_and(|t| t.clips().is_empty()), "the take is not placed yet");
        app.run("transport.stop", json!({})).unwrap();
        app.handle_transport(0.0);
        dialog_frame(&ctx, &mut app, vec![key(egui::Key::N, cmd)]);
        assert!(matches!(app.dialogs.open, Some(Dialog::NewSession { .. })), "after Stop Cmd+N opens New Session");
    }
}
