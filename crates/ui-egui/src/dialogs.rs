//! Modal dialogs opened by menu-style invocations.

use crate::SoundApp;
use crate::theme::{Tokens, bold};
use craft_audio::EncodeFormat;
use egui::{Align2, vec2};
use serde_json::{Value, json};
use soundcraft_engine::Engine;
use soundcraft_engine::io::StripNames;
use soundcraft_model::{ClipId, GroupId, Session, SourceId, TrackId};
use soundcraft_time::Samples;
use std::sync::Arc;

mod audiosuite;
mod files;
pub mod memory_location;
mod strip_silence;

#[cfg(test)]
use audiosuite::SPEED_RAMP_CHOICES;
use audiosuite::audiosuite_window;
pub use files::{NotUnicode, ask_to_save, open_path, open_session_bytes, run_or_ask, takes_path, unicode};
use files::{OPEN_PENDING, default_dir, open_pending_session, path_dialog};
use strip_silence::{AUTO_NAME_LABELS, STRIP_NAME_LABELS, StripRectangles, StripValues, auto_rename_action, strip_name_fields, strip_silence_action};
pub use strip_silence::{StripRects, strip_silence_rectangles};

pub mod new_tracks;
pub mod ops_windows;
pub(super) mod recent;
pub mod recovery;
pub mod spot;

#[derive(Debug, Clone)]
pub enum Dialog {
    NewTracks(new_tracks::NewTracks),
    NewSession { name: String, sample_rate: u32, demo: bool },
    Bounce { path: String, format: EncodeFormat, bit_depth: String, normalize: bool, dither: bool },
    RenameTrack { id: TrackId, name: String },
    RenameClip { id: ClipId, name: String },
    // A memory location: a new one OK adds (`id: None`), or an existing one to edit.
    MemoryLocation(Box<memory_location::Location>),
    ClearClips { clips: Vec<ClipId>, sources: Vec<SourceId>, message: String },
    // Clip › Unloop…: the clips `clip.unloop` would take when it opened.
    Unloop { clips: Vec<ClipId> },
    // Track › Delete: the tracks `track.delete` takes, their names when it opened, and the question that names them.
    DeleteTracks { tracks: Vec<TrackId>, names: Vec<String>, message: String },
    // The end of a record pass started from the window held takes that would change an edit-locked clip: place them?
    // `held` is what was held when it opened, and `under` the edit-locked clips Place would cut then (id, start,
    // end): the question closes when either changes (another pass, Undo, a clip locked under a take).
    PlaceTakes { message: String, held: Vec<soundcraft_engine::io::HeldTake>, under: Vec<(ClipId, Samples, Samples)> },
    PathPrompt { cmd: String, title: String, path: String, key: String },
    Number { cmd: String, title: String, key: String, value: f64, suffix: String },
    TempoChange { at: Samples, bpm: f64 }, // from double-clicking the tempo ruler
    Spot(crate::spot::Spot),
    Fades { shape: String },
    StripSilence { threshold: f64, min_ms: f64, pre_ms: f64, post_ms: f64 },
    // Strip Silence › Rename: `strip` holds the Strip Silence values to return to.
    StripSilenceRename { strip: [f64; 4], names: StripNames },
    // Clip List › Auto Rename: the names that editing gives the clips it separates from `clips`.
    AutoRename { clips: Vec<ClipId>, names: StripNames },
    // `id: None` creates (Track › Group…); `id: Some` modifies that group (Groups list › Modify Group…).
    Group { id: Option<GroupId>, name: String, edit: bool, mix: bool, members: Vec<(u64, String, bool)> },
    Session { frame_rate: String, bit_depth: String },
    // Clip › Loop…: `length` is typed in `format`, measured from `start` (the first selected clip's).
    // `filled` is the text the field opened with and the exact length it stands for.
    Loop { by: LoopBy, count: u32, length: String, format: soundcraft_time::TimeFormat, start: Samples, filled: (String, Samples) },
    ScoreSetup { title: String, composer: String, bars_per_system: u32, show_track_names: bool },
    SaveChanges { then: (String, Value) },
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

#[derive(Default)]
pub struct Dialogs {
    pub open: Option<Dialog>,
    /// Runs once the session has been saved from `SaveChanges`.
    after_save: Option<(String, Value)>,
    /// A session the browser read while the open one had changes, waiting for `SaveChanges`.
    pending_session: Option<(String, Vec<u8>)>,
    /// The naming scheme Strip Silence gives the clips it leaves, kept from one use to the next.
    pub strip_names: StripNames,
    /// The values Strip Silence last had, which it opens with next time.
    strip_values: StripValues,
    /// The Strip Silence rectangles the Edit window draws while Strip Silence is open.
    strip_rectangles: StripRectangles,
    /// True while a dialog was drawn on the previous frame.
    shown: bool,
}

impl Dialogs {
    /// Returns the stable UI identifier of the currently open dialog.
    pub fn open_name(&self) -> Option<&'static str> {
        self.open.as_ref().map(|d| match d {
            Dialog::NewTracks(_) => "new_tracks",
            Dialog::NewSession { .. } => "new_session",
            Dialog::Bounce { .. } => "bounce",
            Dialog::RenameTrack { .. } => "rename_track",
            Dialog::RenameClip { .. } => "rename_clip",
            Dialog::MemoryLocation(l) if l.id.is_none() => "new_memory_location",
            Dialog::MemoryLocation(_) => "edit_memory_location",
            Dialog::ClearClips { .. } => "clear_clips",
            Dialog::Unloop { .. } => "unloop",
            Dialog::DeleteTracks { .. } => "delete_tracks",
            Dialog::PlaceTakes { .. } => "place_takes",
            Dialog::PathPrompt { .. } => "path",
            Dialog::Number { .. } => "number",
            Dialog::TempoChange { .. } => "tempo_change",
            Dialog::Spot(_) => "spot",
            Dialog::Fades { .. } => "fades",
            Dialog::StripSilence { .. } => "strip_silence",
            Dialog::StripSilenceRename { .. } => "strip_silence_rename",
            Dialog::AutoRename { .. } => "auto_rename",
            Dialog::Group { id: None, .. } => "group",
            Dialog::Group { id: Some(_), .. } => "modify_group",
            Dialog::Session { .. } => "session",
            Dialog::Loop { .. } => "clip_looping",
            Dialog::ScoreSetup { .. } => "score_setup",
            Dialog::SaveChanges { .. } => "save_changes",
        })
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
    /// session can reuse those ids for other objects.
    pub(crate) fn session_replaced(&mut self) {
        if matches!(
            self.open,
            Some(
                Dialog::RenameTrack { .. }
                    | Dialog::RenameClip { .. }
                    | Dialog::MemoryLocation(_)
                    | Dialog::ClearClips { .. }
                    | Dialog::Unloop { .. }
                    | Dialog::DeleteTracks { .. }
                    | Dialog::PlaceTakes { .. }
                    | Dialog::AutoRename { .. }
                    | Dialog::Spot(_)
                    | Dialog::Group { .. }
            )
        ) {
            self.open = None;
        }
    }

    pub fn open_rename_track(&mut self, id: TrackId, name: &str) {
        self.set(Dialog::RenameTrack { id, name: name.to_string() });
    }

    pub fn open_rename_clip(&mut self, id: ClipId, name: &str) {
        self.set(Dialog::RenameClip { id, name: name.to_string() });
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

    /// Groups list › Modify Group…: the creation dialog, pre-filled from an existing group. False
    /// when the group is gone (deleted between the click and the menu).
    pub fn open_modify_group(&mut self, e: &Engine, id: GroupId) -> bool {
        let s = e.session();
        let Some(g) = s.group(id) else { return false };
        let members = s.tracks.iter().map(|t| (t.id.0, t.name.clone(), g.members.contains(&t.id))).collect();
        self.set(Dialog::Group { id: Some(id), name: g.name.clone(), edit: g.edit, mix: g.mix, members });
        true
    }

    /// Clip List › Clear: confirm before clips and files leave the session. False when there is nothing to clear.
    pub fn open_clear(&mut self, e: &Engine, clips: Vec<ClipId>, sources: Vec<SourceId>) -> bool {
        let Some(message) = clear_message(e.session(), &clips, &sources) else { return false };
        self.set(Dialog::ClearClips { clips, sources, message });
        true
    }

    /// Track › Delete: confirm before tracks leave the session. False when none of `tracks` is in it.
    pub fn open_delete_tracks(&mut self, e: &Engine, tracks: Vec<TrackId>) -> bool {
        let Some(message) = delete_tracks_message(e.session(), &tracks) else { return false };
        let names = tracks.iter().map(|id| e.session().track(*id).map_or_else(String::new, |t| t.name.clone())).collect();
        self.set(Dialog::DeleteTracks { tracks, names, message });
        true
    }

    /// A record pass held takes that would change an edit-locked clip: ask whether to place them, naming the
    /// edit-locked clips. False when no take is held.
    pub fn open_place_takes(&mut self, e: &Engine) -> bool {
        let Some(message) = place_takes_message(&e.locked_takes) else { return false };
        let held = e.locked_takes.held.clone();
        let under = soundcraft_engine::io::edit_locked_under_held(e.session(), &held);
        self.set(Dialog::PlaceTakes { message, held, under });
        true
    }

    /// Undo or Redo ran. They roll the session's id counter back, so a track made afterwards can take the id of one
    /// an open Delete Track question names: close the question rather than let it delete the wrong track.
    pub(crate) fn history_moved(&mut self) {
        if matches!(self.open, Some(Dialog::DeleteTracks { .. })) {
            self.open = None;
        }
    }

    /// Opens `d` in place of any open dialog. Its first frame clears the keyboard focus and ignores Enter, as for a
    /// dialog opened when none was open.
    pub(crate) fn set(&mut self, d: Dialog) {
        self.open = Some(d);
        self.shown = false;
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

    /// Open the dialog for a command; false when the command has no dialog.
    pub fn open_for_command(&mut self, e: &Engine, id: &str) -> bool {
        // Unloop with no looped clip opens nothing, so it leaves a pending Save-then-continue action in place.
        let unloop_clips = if id == "clip.unloop" { soundcraft_engine::cmd::clip_ids_param(e, &json!({})) } else { Vec::new() };
        if id == "clip.unloop" && !unloop_clips.iter().any(|&c| soundcraft_engine::cmd::is_looped(e.session(), c)) {
            return false;
        }
        self.after_save = None;
        let home = default_dir();
        let name = e.session().name.clone();
        let d = match id {
            "clip.clear" => {
                let ed = &e.session().edit;
                return self.open_clear(e, ed.selected_clips.clone(), ed.selected_sources.clone());
            }
            "clip.unloop" => Dialog::Unloop { clips: unloop_clips },
            "track.delete" => return self.open_delete_tracks(e, e.target_tracks()),
            "markers.add" => Dialog::MemoryLocation(Box::new(memory_location::Location::new(e, soundcraft_model::MarkerKind::Marker, None, 1))),
            "track.new" => Dialog::NewTracks(new_tracks::NewTracks::default()),
            "session.new" => Dialog::NewSession { name: "Untitled".into(), sample_rate: 48_000, demo: false },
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
                    normalize: false,
                    dither: false,
                }
            }
            "file.import_audio" => Dialog::PathPrompt { cmd: id.into(), title: "Import Audio".into(), path: home, key: "path".into() },
            "file.import_midi" => Dialog::PathPrompt { cmd: id.into(), title: "Import MIDI".into(), path: home, key: "path".into() },
            "session.open" => Dialog::PathPrompt { cmd: id.into(), title: "Open Session".into(), path: home, key: "path".into() },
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
            "edit.fades_create" => Dialog::Fades { shape: "equal power".into() },
            "edit.strip_silence" => {
                let StripValues([threshold, min_ms, pre_ms, post_ms]) = self.strip_values;
                Dialog::StripSilence { threshold, min_ms, pre_ms, post_ms }
            }
            "track.group" => {
                let s = e.session();
                let members = s.tracks.iter().map(|t| (t.id.0, t.name.clone(), s.edit.selected_tracks.contains(&t.id))).collect();
                Dialog::Group { id: None, name: format!("Group {}", s.groups.len() + 1), edit: true, mix: true, members }
            }
            "setup.session" => Dialog::Session { frame_rate: e.session().frame_rate.label().into(), bit_depth: "24".into() },
            "file.score_setup" => {
                let s = soundcraft_engine::score::ScoreSetup::from_session(e.session());
                Dialog::ScoreSetup { title: s.title, composer: s.composer, bars_per_system: s.bars_per_system, show_track_names: s.show_track_names }
            }
            "clip.auto_rename" => return self.open_auto_rename(e, e.session().edit.selected_clips.clone()),
            "clip.rename" => {
                let target = soundcraft_engine::cmd::clip_ids_param(e, &json!({})).first().and_then(|id| e.session().find_clip(*id));
                let Some((_, clip)) = target else { return false };
                Dialog::RenameClip { id: clip.id, name: clip.name.clone() }
            }
            "clip.loop" => {
                let target = soundcraft_engine::cmd::clip_ids_param(e, &json!({})).first().and_then(|id| e.session().find_clip(*id));
                let Some((_, clip)) = target else { return false };
                let s = e.session();
                let format = s.edit.main_counter;
                let exact = clip.length.saturating_mul(4);
                let length = soundcraft_time::format_length(clip.start, exact, format, s.sample_rate, &s.tempo, s.frame_rate);
                Dialog::Loop { by: LoopBy::Count, count: 4, length: length.clone(), format, start: clip.start, filled: (length, exact) }
            }
            _ => match path_dialog(id, &home, &name) {
                Some(d) => d,
                None => return false,
            },
        };
        self.set(d);
        true
    }
}

/// Whether every track the Delete Track question named is still in the session under the name it showed.
fn delete_tracks_unchanged(s: &Session, tracks: &[TrackId], names: &[String]) -> bool {
    tracks.len() == names.len() && tracks.iter().zip(names).all(|(id, name)| s.track(*id).is_some_and(|t| &t.name == name))
}

/// The Delete Track question: the track's name, or how many tracks and the first few names. None when none of
/// `tracks` is in the session.
fn delete_tracks_message(s: &Session, tracks: &[TrackId]) -> Option<String> {
    const NAMED: usize = 5;
    let names: Vec<&str> = tracks.iter().filter_map(|id| s.track(*id)).map(|t| t.name.as_str()).collect();
    let mut text = match names.as_slice() {
        [] => return None,
        [name] => crate::localized_format!("Delete the track \"{name}\"?", name = name),
        many => {
            let quoted: Vec<String> = many.iter().take(NAMED).map(|n| format!("\"{n}\"")).collect();
            let mut listed = quoted.join(", ");
            if many.len() > NAMED {
                listed = crate::localized_format!("{names} and {n} more", names = listed, n = many.len() - NAMED);
            }
            crate::localized_format!("Delete {n} tracks ({names})?", n = many.len(), names = listed)
        }
    };
    // `track.delete` moves a deleted folder's other tracks out of it rather than deleting them.
    if s.tracks.iter().any(|t| !tracks.contains(&t.id) && t.folder.is_some_and(|f| tracks.contains(&f))) {
        text += crate::localization::text(" The tracks inside the folder stay in the session.");
    }
    Some(text)
}

/// The Place Take question: the edit-locked clips the held takes would change (the first few by name), what
/// placing does, and where a take not placed stays. None when no take is held.
fn place_takes_message(locked: &soundcraft_engine::io::LockedTakes) -> Option<String> {
    const NAMED: usize = 5;
    if locked.held.is_empty() {
        return None;
    }
    let mut names: Vec<&str> = Vec::new();
    for n in locked.held.iter().flat_map(|h| &h.locked) {
        if !names.contains(&n.as_str()) {
            names.push(n);
        }
    }
    let mut listed = names.iter().take(NAMED).map(|n| format!("\"{n}\"")).collect::<Vec<_>>().join(", ");
    if names.len() > NAMED {
        listed = crate::localized_format!("{names} and {n} more", names = listed, n = names.len() - NAMED);
    }
    let mut text = crate::localized_format!("The take would change the edit-locked clip(s) {names}.", names = listed);
    text += crate::localization::text(
        " Place cuts the locked clip around the take, and the pieces stay edit-locked. Cancel leaves the take off the timeline",
    );
    if locked.holds_audio() {
        text += crate::localization::text(" (audio takes stay in the Clip List)");
    }
    if locked.holds_midi() {
        text += crate::localization::text(" (a MIDI take is kept until the next record pass ends)");
    }
    text.push('.');
    Some(text)
}

fn clear_message(s: &Session, clips: &[ClipId], sources: &[SourceId]) -> Option<String> {
    let listed: std::collections::BTreeSet<ClipId> = clips.iter().copied().collect();
    let names: Vec<&str> = s.tracks.iter().flat_map(|t| t.clips()).filter(|c| listed.contains(&c.id)).map(|c| c.name.as_str()).collect();
    let files: Vec<_> = sources.iter().filter_map(|id| s.source(*id)).collect();
    let count = |n: usize, what: &str| {
        if n == 1 { crate::localized_format!("1 {what}", what = what) } else { crate::localized_format!("{n} {what}s", n = n, what = what) }
    };
    let what = match (names.as_slice(), files.as_slice()) {
        ([], []) => return None,
        ([name], []) => crate::localized_format!("the clip \"{name}\"", name = name),
        ([], [f]) => crate::localized_format!("the file \"{name}\"", name = f.name),
        (c, []) => count(c.len(), crate::localization::text("clip")),
        ([], f) => count(f.len(), crate::localization::text("file")),
        (c, f) => crate::localized_format!(
            "{clips} and {files}",
            clips = count(c.len(), crate::localization::text("clip")),
            files = count(f.len(), crate::localization::text("file"))
        ),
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

/// The Bounce form's file row: a path field and a Browse button that also picks the format.
fn bounce_file_row(app: &mut SoundApp, ui: &mut egui::Ui, path: &mut String, format: &mut EncodeFormat) {
    ui.horizontal(|ui| {
        ui.label(crate::localization::text("File"));
        crate::widgets::named_text_field(ui.add(egui::TextEdit::singleline(path).desired_width(420.0)), crate::localization::text("File"));
        if let Some(pick) = &app.services.pick_save
            && ui.button(crate::localization::text("Browse…")).clicked()
            && let Some(p) = pick("file.bounce_mix", std::path::Path::new(path.as_str()))
        {
            match unicode(&p) {
                Ok(text) => {
                    *path = text.to_owned();
                    if let Some(picked) = p.extension().and_then(std::ffi::OsStr::to_str).and_then(craft_audio::encode_format_for) {
                        *format = picked;
                    }
                }
                Err(e) => app.ui.status = crate::localization::error_text(&e.to_string()),
            }
        }
    });
}

/// The path prompt's form; the command to run once it is confirmed.
fn path_prompt_form(app: &mut SoundApp, ui: &mut egui::Ui, cmd: &str, path: &mut String, key: &str, enter: bool) -> Option<(String, Value)> {
    let label = if key == "dir" { crate::localization::text("Folder path") } else { crate::localization::text("File path") };
    crate::widgets::named_text_field(ui.add(egui::TextEdit::singleline(path).desired_width(420.0)), label);
    let mut picked = None;
    // Import Audio picks several files at once; every other open dialog takes one.
    let multi = cmd == "file.import_audio" && app.services.pick_open_many.is_some();
    if multi
        && let Some(pick) = &app.services.pick_open_many
        && ui.button(crate::localization::text("Browse…")).clicked()
    {
        let mut files = pick(cmd);
        if files.len() > 1 {
            let texts: Result<Vec<&str>, _> = files.iter().map(|f| unicode(f)).collect();
            match texts {
                Ok(texts) => return Some((cmd.to_string(), json!({"paths": texts}))),
                Err(e) => app.ui.status = crate::localization::error_text(&e.to_string()),
            }
        } else {
            picked = files.pop();
        }
    }
    if let Some(pick) = &app.services.pick_open
        && !multi
        && cmd != "session.save_as"
        && cmd != "session.save_copy"
        && key != "dir"
        && ui.button(crate::localization::text("Browse…")).clicked()
        && let Some(p) = pick(cmd, &[])
    {
        picked = Some(p);
    }
    if let Some(pick) = &app.services.pick_folder
        && key == "dir"
        && ui.button(crate::localization::text("Browse…")).clicked()
        && let Some(p) = pick(std::path::Path::new(path.as_str()))
    {
        picked = Some(p);
    }
    if let Some(pick) = &app.services.pick_save
        && (cmd == "session.save_as" || cmd == "session.save_copy")
        && ui.button(crate::localization::text("Browse…")).clicked()
        && let Some(p) = pick(cmd, std::path::Path::new(path.as_str()))
    {
        picked = Some(p);
    }
    match picked.as_deref().map(unicode) {
        Some(Ok(text)) => *path = text.to_owned(),
        Some(Err(e)) => app.ui.status = crate::localization::error_text(&e.to_string()),
        None => {}
    }
    let file = soundcraft_engine::io::session_file(path);
    let replaces = soundcraft_engine::io::replaces(&app.engine, cmd, &file);
    if replaces {
        ui.label(crate::localized_format!("“{}” already exists. Do you want to replace it?", file.file_name().unwrap_or_default().to_string_lossy()));
    }
    if buttons(ui, crate::localization::text(if replaces { "Replace" } else { "OK" }), enter && !replaces) {
        let mut v = json!({});
        v[key] = json!(path);
        if replaces {
            v["replace"] = json!(true);
        }
        return Some((cmd.to_string(), v));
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
        ui.label(egui::RichText::new(names).small().color(Tokens::current().text_dim));
    }
    ui.separator();
    ui.horizontal(|ui| {
        let mut mode = None;
        let mut rename = false;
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
        if buttons(ui, "Strip Silence", enter) && mode.is_none() {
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

/// Show the open dialog, if any.
pub fn show(app: &mut SoundApp, ctx: &egui::Context) {
    audiosuite_window(app, ctx);
    crate::bounce::show(app, ctx);
    crate::import::show(app, ctx);
    // Whichever window shows, closing Strip Silence drops its rectangles and stops their scan.
    if !matches!(app.dialogs.open, Some(Dialog::StripSilence { .. } | Dialog::StripSilenceRename { .. })) {
        app.dialogs.strip_rectangles = StripRectangles::default();
    }
    let Some(mut d) = app.dialogs.open.take() else {
        app.dialogs.shown = false;
        return;
    };
    // A Place Take question is about the takes and the edit-locked clips it named. Another pass (from the control
    // port, say) changed what is held, or Undo or a lock changed the edit-locked clips under a take: close it, so
    // Place never places takes it did not describe or cuts a clip it did not name.
    if let Dialog::PlaceTakes { held, under, .. } = &d
        && (*held != app.engine.locked_takes.held
            || *under != soundcraft_engine::io::edit_locked_under_held(app.engine.session(), &app.engine.locked_takes.held))
    {
        app.dialogs.shown = false;
        return;
    }
    // On the first frame a dialog is drawn, clear the keyboard focus a widget outside it may still hold, and ignore Enter:
    // an Enter in that frame is the one that opened the dialog from a menu item or the command palette.
    let first_frame = !std::mem::replace(&mut app.dialogs.shown, true);
    if first_frame {
        ctx.memory_mut(|m| m.stop_text_input());
    }
    let mut keep = true;
    let mut action: Option<(String, Value)> = None;
    let mut bounce_params: Option<Value> = None;
    let mut save_first: Option<(String, Value)> = None;
    let confirmed = matches!(d, Dialog::SaveChanges { .. });
    // Strip Silence's Rename button, and the naming scheme its dialog's OK keeps.
    let mut rename_from: Option<[f64; 4]> = None;
    let mut renamed: Option<StripNames> = None;
    let strip_names = app.dialogs.strip_names.clone();
    let title = match &d {
        Dialog::NewTracks(_) => "New Tracks",
        Dialog::NewSession { .. } => "New Session",
        Dialog::Bounce { .. } => "Bounce Mix",
        Dialog::RenameTrack { .. } => "Rename Track",
        Dialog::RenameClip { .. } => "Rename Clip",
        Dialog::MemoryLocation(l) if l.id.is_none() => "New Memory Location",
        Dialog::MemoryLocation(_) => "Edit Memory Location",
        Dialog::ClearClips { .. } => "Clear",
        Dialog::Unloop { .. } => "Unloop",
        Dialog::DeleteTracks { tracks, .. } if tracks.len() == 1 => "Delete Track",
        Dialog::DeleteTracks { .. } => "Delete Tracks",
        Dialog::PlaceTakes { .. } => "Place Take",
        Dialog::PathPrompt { title, .. } | Dialog::Number { title, .. } => title.as_str(),
        Dialog::TempoChange { .. } => "Tempo Change (BPM)",
        Dialog::Spot(_) => "Spot",
        Dialog::Fades { .. } => "Fades",
        Dialog::StripSilence { .. } => "Strip Silence",
        Dialog::StripSilenceRename { .. } | Dialog::AutoRename { .. } => "Rename Selected Clips",
        Dialog::Group { id: None, .. } => "Create Group",
        Dialog::Group { id: Some(_), .. } => "Modify Group",
        Dialog::Session { .. } => "Session Setup",
        Dialog::Loop { .. } => "Clip Looping",
        Dialog::ScoreSetup { .. } => "Score Setup",
        Dialog::SaveChanges { then } if then.0 == "session.revert" => "Revert to Saved",
        Dialog::SaveChanges { .. } => "Unsaved Changes",
    }
    .to_string();
    // egui treats Enter on a focused button, checkbox, radio button or combo box as a click, so Enter presses the default
    // button only when no widget has the keyboard focus or a text field has it. A held Enter's repeats do not press it.
    let fresh_enter =
        |i: &egui::InputState| i.events.iter().any(|e| matches!(e, egui::Event::Key { key: egui::Key::Enter, pressed: true, repeat: false, .. }));
    let enter = !first_frame && ctx.input(fresh_enter) && (!crate::framework::widget_has_keyboard(ctx) || ctx.text_edit_focused());
    let esc = crate::framework::escape_pressed(ctx);
    egui::Window::new(egui::RichText::new(crate::localization::text(&title)).font(bold(13.0)))
        .id(egui::Id::unique(&title))
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, vec2(0.0, -80.0))
        .show(ctx, |ui| {
            // Escape owns the whole frame: no focused button or other control may act first.
            if esc {
                return;
            }
            ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
            match &mut d {
                Dialog::NewTracks(tracks) => {
                    if let Some(params) = tracks.show(ui, enter) {
                        action = Some(("track.new".into(), params));
                    }
                }
                Dialog::NewSession { name, sample_rate, demo } => {
                    ui.horizontal(|ui| {
                        ui.label(crate::localization::text("Name"));
                        crate::widgets::named_text_field(ui.text_edit_singleline(name), crate::localization::text("Name"));
                    });
                    egui::ComboBox::from_label(crate::localization::text("Sample Rate")).selected_text(format!("{sample_rate} Hz")).show_ui(ui, |ui| {
                        for r in soundcraft_time::SampleRate::COMMON {
                            ui.selectable_value(sample_rate, r, format!("{r} Hz"));
                        }
                    });
                    crate::widgets::checkbox(ui, demo, crate::localization::text("Start from the demo session"));
                    if buttons(ui, "Create", enter) {
                        action = Some((
                            "session.new".into(),
                            json!({"name": name, "sample_rate": sample_rate, "template": if *demo { "demo" } else { "blank" }}),
                        ));
                    }
                }
                Dialog::Bounce { path, format, bit_depth, normalize, dither } => {
                    bounce_file_row(app, ui, path, format);
                    ui.horizontal(|ui| {
                        egui::ComboBox::from_label(crate::localization::text("Format")).selected_text(format.container().name()).show_ui(ui, |ui| {
                            for &f in EncodeFormat::ALL {
                                ui.selectable_value(format, f, f.container().name());
                            }
                        });
                        egui::ComboBox::from_label(crate::localization::text("Bit Depth")).selected_text(format!("{bit_depth}-bit")).show_ui(ui, |ui| {
                            for b in ["16", "24", "32f"] {
                                ui.selectable_value(bit_depth, b.to_string(), crate::localized_format!("{b}-bit", b = b));
                            }
                        });
                    });
                    crate::widgets::checkbox(ui, normalize, crate::localization::text("Normalize to -0.1 dBFS"));
                    // 32-bit float keeps every sample as it is: there is nothing to dither.
                    ui.add_enabled_ui(bit_depth.as_str() != "32f", |ui| {
                        crate::widgets::checkbox(ui, dither, crate::localization::text("Dither (TPDF)"))
                            .on_hover_text(crate::localization::text("Adds ±1 LSB triangular dither when writing 16- or 24-bit files. Leave it off when the master chain already dithers."));
                    });
                    ui.label(
                        egui::RichText::new(crate::localization::text("Bounces the edit selection, or the whole session when nothing is selected."))
                            .small()
                            .color(Tokens::current().text_dim),
                    );
                    if buttons(ui, "Bounce", enter) {
                        let p = bounce_path(path, *format);
                        bounce_params = Some(
                            json!({"path": p.to_string_lossy(), "format": format.extension(), "bit_depth": bit_depth, "normalize": normalize, "dither": *dither && bit_depth.as_str() != "32f"}),
                        );
                    }
                }
                Dialog::RenameTrack { id, name } => {
                    name_field(ui, name);
                    if buttons(ui, "OK", enter) {
                        action = Some(("track.rename".into(), json!({"track": id.0, "name": name})));
                    }
                }
                Dialog::RenameClip { id, name } => {
                    name_field(ui, name);
                    if buttons(ui, "OK", enter) {
                        action = Some(("clip.rename".into(), json!({"clip": id.0, "name": name})));
                    }
                }
                Dialog::MemoryLocation(l) => {
                    action = memory_location::form(ui, app.engine.session(), l, enter).or(action.take());
                }
                Dialog::ClearClips { clips, sources, message } => {
                    ui.set_max_width(340.0);
                    ui.label(message.as_str());
                    if buttons(ui, "Remove", enter) {
                        action = Some(("clip.clear".into(), json!({"clips": clips, "sources": sources, "with_clips": true})));
                    }
                }
                Dialog::DeleteTracks { tracks, names, message } => {
                    ui.set_max_width(340.0);
                    ui.label(message.as_str());
                    // The keyboard focus starts on Delete, so Enter deletes, Tab reaches Cancel and Escape cancels.
                    if buttons_focused(ui, "Delete", enter, first_frame) {
                        if delete_tracks_unchanged(app.engine.session(), tracks, names) {
                            action = Some(("track.delete".into(), json!({"tracks": tracks.iter().map(|t| t.0).collect::<Vec<_>>()})));
                        } else {
                            // Something replaced the named tracks while the question was open: delete nothing.
                            keep = false;
                            app.ui.status = crate::localization::text("The tracks changed since Delete was chosen; nothing was deleted.").to_owned();
                        }
                    }
                }
                Dialog::PlaceTakes { message, .. } => action = place_takes_form(ui, message, enter, first_frame).or(action.take()),
                Dialog::Unloop { clips } => {
                    ui.set_max_width(340.0);
                    ui.label(crate::localization::text(
                        "Remove deletes the loop iterations and keeps the source clip. Flatten keeps each loop iteration as its own clip.",
                    ));
                    ui.separator();
                    ui.horizontal(|ui| {
                        if ui.button(crate::localization::text("Flatten")).clicked() {
                            action = Some(unloop_action(clips, false));
                        }
                        // A Flatten click in the same frame as Enter wins.
                        if buttons(ui, "Remove", enter && action.is_none()) {
                            action = Some(unloop_action(clips, true));
                        }
                    });
                }
                Dialog::PathPrompt { cmd, path, key, .. } => {
                    if let Some(c) = path_prompt_form(app, ui, cmd, path, key, enter) {
                        action = Some(c);
                    }
                }
                Dialog::Number { cmd, key, value, suffix, .. } => {
                    ui.horizontal(|ui| {
                        ui.add(egui::DragValue::new(value).speed(0.1)).accessible_name(crate::localized_format!("Value in {suffix}", suffix = suffix));
                        ui.label(suffix.as_str());
                    });
                    if buttons(ui, "OK", enter) {
                        let v = if key == "by_seconds" { json!({"by": {"seconds": value}}) } else { json!({key.as_str(): value}) };
                        action = Some((cmd.clone(), v));
                    }
                }
                Dialog::TempoChange { at, bpm } => {
                    ui.horizontal(|ui| {
                        // Same limits the engine enforces (time crate `valid_bpm`).
                        ui.add(egui::DragValue::new(bpm).speed(0.1).range(5.0..=1000.0)).accessible_name(crate::localization::text("Tempo (BPM)"));
                        ui.label(crate::localization::text("bpm"));
                    });
                    if buttons(ui, "OK", enter) {
                        action = Some(tempo_change_action(*at, *bpm));
                    }
                }
                Dialog::Spot(d) => {
                    crate::spot::fields(ui, app.engine.session(), d);
                    if buttons(ui, "OK", enter) {
                        keep = false;
                        action = d.command(app.engine.session());
                    }
                }
                Dialog::Fades { shape } => {
                    for s in soundcraft_model::FadeShape::ALL {
                        ui.radio_value(shape, s.label().to_lowercase(), crate::localization::text(s.label()));
                    }
                    if buttons(ui, "OK", enter) {
                        action = Some(("edit.fades_create".into(), json!({"shape": shape})));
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
                    let cleared = ui.button(crate::localization::text("Clear")).clicked();
                    if cleared {
                        *names = StripNames::default();
                    }
                    // Enter on a focused Clear clicks it, and leaves the dialog open.
                    if buttons(ui, "OK", enter) && !cleared {
                        renamed = Some(names.clone());
                    }
                }
                Dialog::AutoRename { clips, names } => {
                    ui.label(crate::localization::text("Text for naming the clips that editing makes from the selected clips:"));
                    strip_name_fields(ui, names, AUTO_NAME_LABELS);
                    if buttons(ui, "OK", enter) {
                        action = Some(auto_rename_action(clips, names));
                    }
                }
                Dialog::Group { id, name, edit, mix, members } => {
                    ui.horizontal(|ui| {
                        ui.label(crate::localization::text("Name"));
                        crate::widgets::named_text_field(ui.text_edit_singleline(name), crate::localization::text("Name"));
                    });
                    ui.horizontal(|ui| {
                        crate::widgets::checkbox(ui, edit, crate::localization::text("Edit group"));
                        crate::widgets::checkbox(ui, mix, crate::localization::text("Mix group"));
                    });
                    ui.label(crate::localization::text("Tracks"));
                    egui::ScrollArea::vertical().max_height(180.0).show(ui, |ui| {
                        for (_, n, on) in members.iter_mut() {
                            crate::widgets::checkbox(ui, on, n.as_str());
                        }
                    });
                    let ids: Vec<u64> = members.iter().filter(|m| m.2).map(|m| m.0).collect();
                    // Both commands reject an empty group, so don't offer an OK that can only fail.
                    if buttons_enabled(ui, "OK", enter, !ids.is_empty()) {
                        let mut params = json!({"name": name, "edit": edit, "mix": mix, "tracks": ids});
                        let cmd = match id {
                            Some(g) => {
                                params["group"] = json!(g.0);
                                "track.group_modify"
                            }
                            None => "track.group",
                        };
                        action = Some((cmd.into(), params));
                    }
                }
                Dialog::Session { frame_rate, bit_depth } => {
                    egui::ComboBox::from_label(crate::localization::text("Timecode Rate")).selected_text(crate::localization::text(frame_rate.as_str())).show_ui(ui, |ui| {
                        for r in soundcraft_time::FrameRate::ALL {
                            ui.selectable_value(frame_rate, r.label().to_string(), crate::localization::text(r.label()));
                        }
                    });
                    egui::ComboBox::from_label(crate::localization::text("Bit Depth")).selected_text(crate::localization::text(bit_depth.as_str())).show_ui(ui, |ui| {
                        for b in ["16", "24", "32f"] {
                            ui.selectable_value(bit_depth, b.to_string(), crate::localization::text(b));
                        }
                    });
                    if buttons(ui, "OK", enter) {
                        action = Some(("setup.session".into(), json!({"frame_rate": frame_rate, "bit_depth": bit_depth})));
                    }
                }
                Dialog::Loop { by, count, length, format, start, filled } => {
                    let s = app.engine.session();
                    ui.horizontal(|ui| {
                        let count_label = ui.radio_value(by, LoopBy::Count, crate::localization::text("Number of Loops"));
                        ui.add_enabled(*by == LoopBy::Count, egui::DragValue::new(count).range(1..=1000)).labelled_by(count_label.id);
                    });
                    ui.horizontal(|ui| {
                        let length_label = ui.radio_value(by, LoopBy::Length, crate::localization::text("Loop Length"));
                        ui.add_enabled(*by == LoopBy::Length, egui::TextEdit::singleline(length).desired_width(140.0)).labelled_by(length_label.id);
                        ui.label(crate::localization::text(format.label()));
                    });
                    ui.radio_value(by, LoopBy::Fill, crate::localization::text("Loop Until End of Session or Next Clip"));
                    let params = loop_params(s, *by, *count, length, *format, *start, filled);
                    if buttons_enabled(ui, "OK", enter, params.is_some()) {
                        action = params.map(|p| ("clip.loop".into(), p));
                    }
                }
                Dialog::ScoreSetup { title, composer, bars_per_system, show_track_names } => {
                    egui::Grid::new("score_setup").num_columns(2).spacing(vec2(10.0, 8.0)).show(ui, |ui| {
                        ui.label(crate::localization::text("Title"));
                        // The painted label is not an accesskit name; name the field itself.
                        crate::widgets::named_text_field(ui.text_edit_singleline(title), crate::localization::text("Score title"));
                        ui.end_row();
                        ui.label(crate::localization::text("Composer"));
                        crate::widgets::named_text_field(ui.text_edit_singleline(composer), crate::localization::text("Score composer"));
                        ui.end_row();
                        ui.label(crate::localization::text("Bars per system"));
                        ui.add(egui::DragValue::new(bars_per_system).range(1..=16)).accessible_name(crate::localization::text("Bars per system"));
                        ui.end_row();
                    });
                    crate::widgets::checkbox(ui, show_track_names, crate::localization::text("Show track names"));
                    if buttons(ui, "OK", enter) {
                        action = Some((
                            "file.score_setup".into(),
                            json!({"title": title, "composer": composer, "bars_per_system": bars_per_system, "show_track_names": show_track_names}),
                        ));
                    }
                }
                Dialog::SaveChanges { then } => {
                    let name = &app.engine.session().name;
                    let revert = then.0 == "session.revert";
                    if revert || cfg!(target_arch = "wasm32") {
                        let (question, ok) = if revert {
                            (crate::localized_format!("Revert “{name}” to its last saved version?", name = name), "Revert")
                        } else {
                            (crate::localized_format!("Close “{name}” without saving?", name = name), "Don't Save")
                        };
                        ui.label(crate::localized_format!("{question} Your changes will be lost.", question = question));
                        if buttons(ui, ok, false) {
                            action = Some(then.clone());
                        }
                    } else {
                        ui.label(crate::localized_format!("Save changes to “{name}” before closing?", name = name));
                        ui.separator();
                        ui.horizontal(|ui| {
                            if ui.button(crate::localization::text("Don't Save")).clicked() {
                                action = Some(then.clone());
                            }
                            if buttons(ui, "Save", enter) {
                                save_first = Some(then.clone());
                            }
                        });
                    }
                }
            }
        });
    // Strip Silence keeps the values it shows, however it closes: Escape, Cancel or one of its actions.
    match &d {
        Dialog::StripSilence { threshold, min_ms, pre_ms, post_ms } => {
            app.dialogs.strip_values = StripValues([*threshold, *min_ms, *pre_ms, *post_ms])
        }
        Dialog::StripSilenceRename { strip, .. } => app.dialogs.strip_values = StripValues(*strip),
        _ => {}
    }
    if esc || ctx.memory(|m| m.data.get_temp::<bool>(egui::Id::unique("dlg_cancel")).unwrap_or(false)) {
        keep = false;
        action = None;
        bounce_params = None;
        save_first = None;
        app.dialogs.after_save = None;
        app.dialogs.pending_session = None;
        ctx.memory_mut(|m| m.data.remove::<bool>(egui::Id::unique("dlg_cancel")));
    }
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
    if let Some(params) = bounce_params {
        keep = false;
        crate::bounce::start(app, &params);
    }
    if let Some((cmd, params)) = &action
        && !confirmed
        && ask_to_save(app, cmd, params)
    {
        keep = false;
        action = None;
    }
    let saving = action.as_ref().is_some_and(|(cmd, _)| cmd.starts_with("session.save"));
    if let Some((cmd, params)) = action {
        keep = false;
        if cmd == "file.import_audio" {
            // Decoded in the background so a long file doesn't freeze the app (#597).
            crate::import::start(app, params);
        } else {
            match run_then(app, &cmd, params) {
                Ok(v) if cmd == "transport.place_held_takes" => app.ui.status = placed_takes_status(&v),
                Ok(v) if cmd == "file.export_clips" => {
                    app.ui.status = crate::localized_format!("Exported {} clip(s) to {}", v["written"], v["dir"].as_str().unwrap_or_default());
                }
                Ok(_) => {}
                Err(e) => app.ui.status = e,
            }
        }
    }
    if saving
        && let Some((then, params)) = app.dialogs.after_save.take()
        && !app.engine.is_dirty()
        && let Err(e) = run_then(app, &then, params)
    {
        app.ui.status = e;
    }
    if keep {
        app.dialogs.open = Some(d);
    }
}

/// What the status line says after `transport.place_held_takes`: the clips placed, whether a locked clip was cut,
/// and the takes left out because their track, playlist or file is gone.
fn placed_takes_status(v: &Value) -> String {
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

/// The Place Take question; the command to run once Place is pressed. The keyboard focus starts on Place (`focus`,
/// the first frame), so Enter places, Tab reaches Cancel and Escape keeps the take off the timeline.
fn place_takes_form(ui: &mut egui::Ui, message: &str, enter: bool, focus: bool) -> Option<(String, Value)> {
    ui.set_max_width(340.0);
    ui.label(message);
    buttons_focused(ui, "Place", enter, focus).then(|| ("transport.place_held_takes".into(), json!({})))
}

/// Runs a dialog's command, or what `SaveChanges` carries on with.
fn run_then(app: &mut SoundApp, cmd: &str, params: Value) -> Result<Value, String> {
    if cmd == OPEN_PENDING {
        open_pending_session(app);
        return Ok(Value::Null);
    }
    app.run(cmd, params)
}

/// Cancel/OK row; returns true when OK was pressed (or Enter).
fn buttons(ui: &mut egui::Ui, ok: &str, enter: bool) -> bool {
    buttons_enabled(ui, ok, enter, true)
}

/// `buttons`, but a greyed-out OK when the dialog's values can't be submitted yet. Cancel always works.
pub(crate) fn buttons_enabled(ui: &mut egui::Ui, ok: &str, enter: bool, ready: bool) -> bool {
    dialog_buttons(ui, ok, enter, ready, false, false)
}

/// `buttons` for a question that puts the keyboard focus on OK as it opens (`focus`, its first frame): OK takes
/// only a fresh Enter or Space, or the pointer. egui presses a focused button on a repeated key too, so an Enter
/// still held from the action that opened the question would otherwise answer it.
fn buttons_focused(ui: &mut egui::Ui, ok: &str, enter: bool, focus: bool) -> bool {
    dialog_buttons(ui, ok, enter, true, focus, true)
}

fn dialog_buttons(ui: &mut egui::Ui, ok: &str, enter: bool, ready: bool, focus: bool, fresh_keys_only: bool) -> bool {
    let mut pressed = enter && ready;
    let mut canceled = false;
    ui.separator();
    ui.horizontal(|ui| {
        if ui.button(crate::localization::text("Cancel")).clicked() {
            canceled = true;
            ui.ctx().memory_mut(|m| m.data.insert_temp(egui::Id::unique("dlg_cancel"), true));
        }
        let b = egui::Button::new(egui::RichText::new(crate::localization::text(ok)).strong()).fill(Tokens::current().accent);
        let r = ui.add_enabled(ready, b);
        if focus {
            r.request_focus();
        }
        let held_key_only = fresh_keys_only
            && ui.input(|i| {
                let keys = i.events.iter().filter_map(|e| match e {
                    egui::Event::Key { key: egui::Key::Enter | egui::Key::Space, pressed: true, repeat, .. } => Some(*repeat),
                    _ => None,
                });
                let (mut any, mut fresh) = (false, false);
                for repeat in keys {
                    any = true;
                    fresh |= !repeat;
                }
                any && !fresh
            });
        if r.clicked() && !(held_key_only && !r.clicked_by(egui::PointerButton::Primary)) {
            pressed = true;
        }
    });
    pressed && !canceled
}

/// A name field that takes the focus with its text selected, so typing replaces the old name.
fn name_field(ui: &mut egui::Ui, name: &mut String) {
    let mut out = egui::TextEdit::singleline(name).show(ui);
    let _ = crate::widgets::named_text_field(out.response.response.clone(), crate::localization::text("Name"));
    if !out.response.has_focus() {
        out.response.request_focus();
        let all = egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(name.chars().count()));
        out.state.cursor.set_char_range(Some(all));
        out.state.store(ui.ctx(), out.response.id);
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
/// filled with, which its text can round.
fn loop_params(
    s: &Session,
    by: LoopBy,
    count: u32,
    length: &str,
    format: soundcraft_time::TimeFormat,
    start: Samples,
    filled: &(String, Samples),
) -> Option<Value> {
    match by {
        LoopBy::Count => Some(json!({"count": count})),
        LoopBy::Length if length == filled.0 => Some(json!({"length": filled.1})),
        LoopBy::Length => loop_length(s, length, format, start).filter(|l| *l > 0).map(|l| json!({"length": l})),
        LoopBy::Fill => Some(json!({"fill": true})),
    }
}

/// A duration typed in `format`, the way `format_length` writes it, for a span that starts at `start`.
fn loop_length(s: &Session, text: &str, format: soundcraft_time::TimeFormat, start: Samples) -> Option<Samples> {
    if format != soundcraft_time::TimeFormat::BarsBeats {
        return soundcraft_time::parse_position(text, format, s.sample_rate, &s.tempo, s.frame_rate, 0, 0).ok();
    }
    let parts: Vec<i64> = text.split(['|', '.', ' ']).filter(|p| !p.is_empty()).map(str::parse::<i64>).collect::<Result<_, _>>().ok()?;
    if parts.is_empty() || parts.len() > 3 || parts.iter().any(|p| *p < 0) {
        return None;
    }
    let from = s.tempo.samples_to_ticks(start, s.sample_rate);
    let meter = s.tempo.meter_at_tick(from);
    let part = |i: usize, unit: i64| parts.get(i).copied().unwrap_or(0).checked_mul(unit);
    let ticks = part(0, meter.ticks_per_bar())?.checked_add(part(1, meter.ticks_per_beat())?)?.checked_add(part(2, 1)?)?;
    Some(s.tempo.tick_to_samples(from.checked_add(ticks)?, s.sample_rate).saturating_sub(start))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dialogs::new_tracks::set_new_track_kind;

    /// Opens and settles the dialog for a chosen desktop operating system.
    fn tracks_dialog(os: egui::os::OperatingSystem) -> (egui::Context, SoundApp) {
        let ctx = egui::Context::default();
        ctx.set_os(os);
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
            show(app, ui.ctx());
        });
        output.textures_delta.clear();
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
            // The type list starts with the folder and wraps from it to the last type.
            dialog_frame(&ctx, &mut app, vec![key(egui::Key::ArrowUp, cmd)]);
            assert_eq!(track_fields(&app).2, "folder");
            dialog_frame(&ctx, &mut app, vec![key(egui::Key::ArrowUp, cmd)]);
            assert_eq!(track_fields(&app).2, "video");
            dialog_frame(&ctx, &mut app, vec![key(egui::Key::ArrowDown, cmd)]);
            dialog_frame(&ctx, &mut app, vec![key(egui::Key::ArrowDown, cmd)]);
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
    fn replacing_the_session_closes_dialogs_that_hold_its_ids() {
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, crate::Services::default());
        app.dialogs.set(Dialog::Unloop { clips: vec![ClipId(1)] });
        app.document_replaced();
        assert!(app.dialogs.open.is_none(), "Unloop must not act on clips of the new session");
        app.dialogs.set(Dialog::ClearClips { clips: vec![ClipId(1)], sources: Vec::new(), message: String::new() });
        app.document_replaced();
        assert!(app.dialogs.open.is_none());
        app.dialogs.set(Dialog::Group { id: None, name: "Group".into(), edit: true, mix: true, members: vec![(1, "Kick".into(), true)] });
        app.document_replaced();
        assert!(app.dialogs.open.is_none(), "Create Group must not group tracks of the new session");
        app.dialogs.set(Dialog::NewSession { name: "Untitled".into(), sample_rate: 48_000, demo: false });
        app.document_replaced();
        assert_eq!(app.dialogs.open_name(), Some("new_session"), "a dialog without session ids stays open");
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
    fn clip_loop_opens_clip_looping_for_the_selected_clip() {
        let mut e = soundcraft_engine::demo::demo_engine();
        let mut d = Dialogs::default();
        e.execute("edit.select_none", &json!({})).unwrap();
        assert!(!d.open_for_command(&e, "clip.loop"));
        let clip = e.session().track_by_name("Kick").unwrap().clips()[0].clone();
        e.execute("edit.select", &json!({"clips": [clip.id.0]})).unwrap();
        assert!(d.open_for_command(&e, "clip.loop"));
        assert_eq!(d.open_name(), Some("clip_looping"));
        let Some(Dialog::Loop { by, count, length, format, start, filled }) = &d.open else { panic!("{:?}", d.open) };
        assert_eq!((*by, *count, *start), (LoopBy::Count, 4, clip.start));
        assert_eq!(*format, e.session().edit.main_counter);
        // OK on the untouched field loops exactly four times, whatever its text rounds to.
        let sent = loop_params(e.session(), LoopBy::Length, *count, length, *format, *start, filled);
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

    #[test]
    fn clip_looping_sends_the_chosen_option() {
        let e = soundcraft_engine::demo::demo_engine();
        let s = e.session();
        let samples = soundcraft_time::TimeFormat::Samples;
        let filled = ("0:01.000".to_string(), 48_001);
        let send = |by, length: &str| loop_params(s, by, 3, length, samples, 0, &filled);
        assert_eq!(send(LoopBy::Count, ""), Some(json!({"count": 3})));
        assert_eq!(send(LoopBy::Length, "4800"), Some(json!({"length": 4800})));
        assert_eq!(send(LoopBy::Length, "0:01.000"), Some(json!({"length": 48_001})));
        assert_eq!(send(LoopBy::Length, "0"), None);
        assert_eq!(send(LoopBy::Length, "soon"), None);
        assert_eq!(send(LoopBy::Fill, "soon"), Some(json!({"fill": true})));
        assert!(soundcraft_engine::command_specs().iter().any(|c| c.id == "clip.loop"));
    }

    /// Track › Delete asks first: the question names the track, the keyboard focus moves into it, Escape keeps the
    /// track, and Delete removes it as one undoable step. A programmatic `track.delete` still asks nothing.
    #[test]
    fn track_delete_from_the_menu_asks_first_and_escape_keeps_the_track() {
        let ctx = egui::Context::default();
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

    /// An Enter still held from the action that opened Delete Track repeats into the dialog; only a fresh press deletes.
    #[test]
    fn a_held_enter_does_not_press_delete() {
        let ctx = egui::Context::default();
        crate::fonts::install(&ctx, true);
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, crate::Services::default());
        let kick = app.engine.session().track_by_name("Kick").unwrap().id;
        assert!(app.dialogs.open_delete_tracks(&app.engine, vec![kick]));
        // The Enter that chose Delete goes down in the frame the dialog opens, and is still held after.
        dialog_frame(&ctx, &mut app, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
        assert!(crate::framework::widget_has_keyboard(&ctx), "Delete holds the focus");
        let held = egui::Event::Key { key: egui::Key::Enter, physical_key: None, pressed: true, repeat: true, modifiers: egui::Modifiers::NONE };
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

    /// The Place Take question names the edit-locked clip the held take would change. Escape keeps the take off
    /// the timeline; Place cuts the locked clip around it, the pieces staying edit-locked, as one undo step.
    #[test]
    fn place_take_question_names_the_locked_clip_and_places_only_on_place() {
        use soundcraft_engine::io::{MidiTakeEvent, add_midi_recording};
        let ctx = egui::Context::default();
        crate::fonts::install(&ctx, true);
        let mut e = Engine::default();
        let id = e.execute("track.new", &json!({"name": "Keys", "kind": "instrument"})).unwrap()["tracks"][0].as_u64().unwrap();
        e.execute("mix.record_arm", &json!({"tracks": [id], "value": true})).unwrap();
        let note = |at| {
            [
                MidiTakeEvent { at, device: 0, status: 0x90, data1: 60, data2: 100 },
                MidiTakeEvent { at: at + 2_400, device: 0, status: 0x80, data1: 60, data2: 0 },
            ]
        };
        add_midi_recording(&mut e, soundcraft_time::Range::new(0, 96_000), &[note(12_000), note(60_000)].concat(), &[], false);
        let locked = e.session().tracks[0].clips()[0].clone();
        e.execute("clip.edit_lock", &json!({"clips": [locked.id.0]})).unwrap();
        assert!(add_midi_recording(&mut e, soundcraft_time::Range::new(48_000, 72_000), &note(50_000), &[], false).clips.is_empty());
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

        assert!(app.dialogs.open_place_takes(&app.engine));
        dialog_frame(&ctx, &mut app, vec![]);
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
        use soundcraft_engine::io::{LockedTakes, MidiTakeEvent, add_midi_recording};
        let ctx = egui::Context::default();
        crate::fonts::install(&ctx, true);
        let mut e = Engine::default();
        let id = e.execute("track.new", &json!({"name": "Keys", "kind": "instrument"})).unwrap()["tracks"][0].as_u64().unwrap();
        e.execute("mix.record_arm", &json!({"tracks": [id], "value": true})).unwrap();
        let note = |at| {
            [
                MidiTakeEvent { at, device: 0, status: 0x90, data1: 60, data2: 100 },
                MidiTakeEvent { at: at + 2_400, device: 0, status: 0x80, data1: 60, data2: 0 },
            ]
        };
        add_midi_recording(&mut e, soundcraft_time::Range::new(0, 96_000), &[note(12_000), note(60_000)].concat(), &[], false);
        let locked = e.session().tracks[0].clips()[0].id;
        e.execute("clip.edit_lock", &json!({"clips": [locked.0]})).unwrap();
        assert!(add_midi_recording(&mut e, soundcraft_time::Range::new(48_000, 72_000), &note(50_000), &[], false).clips.is_empty());
        let mut app = SoundApp::new(e, None, crate::Services::default());
        let clips = |app: &SoundApp| app.engine.session().tracks[0].clips().iter().map(|c| (c.start, c.end(), c.edit_locked)).collect::<Vec<_>>();
        let before = clips(&app);
        assert!(app.dialogs.open_place_takes(&app.engine));
        dialog_frame(&ctx, &mut app, vec![]);
        // Another pass ends while the question is open: its take replaces the held one.
        app.engine.locked_takes = LockedTakes::default();
        assert!(add_midi_recording(&mut app.engine, soundcraft_time::Range::new(12_000, 24_000), &note(14_000), &[], false).clips.is_empty());
        let later = app.engine.locked_takes.held.clone();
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
        use soundcraft_engine::io::{MidiTakeEvent, add_midi_recording};
        let ctx = egui::Context::default();
        crate::fonts::install(&ctx, true);
        let mut e = Engine::default();
        let id = e.execute("track.new", &json!({"name": "Keys", "kind": "instrument"})).unwrap()["tracks"][0].as_u64().unwrap();
        e.execute("mix.record_arm", &json!({"tracks": [id], "value": true})).unwrap();
        let note = |at| {
            [
                MidiTakeEvent { at, device: 0, status: 0x90, data1: 60, data2: 100 },
                MidiTakeEvent { at: at + 2_400, device: 0, status: 0x80, data1: 60, data2: 0 },
            ]
        };
        add_midi_recording(&mut e, soundcraft_time::Range::new(0, 60_000), &note(12_000), &[], false);
        add_midi_recording(&mut e, soundcraft_time::Range::new(60_000, 96_000), &note(70_000), &[], false);
        let (a, b) = (e.session().tracks[0].clips()[0].id, e.session().tracks[0].clips()[1].id);
        e.execute("clip.edit_lock", &json!({"clips": [a.0]})).unwrap();
        assert!(add_midi_recording(&mut e, soundcraft_time::Range::new(48_000, 72_000), &note(50_000), &[], false).clips.is_empty());
        let mut app = SoundApp::new(e, None, crate::Services::default());
        let clips = |app: &SoundApp| app.engine.session().tracks[0].clips().iter().map(|c| (c.start, c.end(), c.edit_locked)).collect::<Vec<_>>();
        assert!(app.dialogs.open_place_takes(&app.engine));
        dialog_frame(&ctx, &mut app, vec![]);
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
}
