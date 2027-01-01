//! The empty session's hint: with no tracks, the edit window offers the ways to start (a new track, imported audio,
//! a recording, a recent session) as the shared empty state ([`Notice`] in its centred layout). Each action runs the
//! command its menu item runs, except Record, which makes a track and starts recording on it at once
//! ([`record_on_new_track`]).

use crate::SoundApp;
use craft_theme::variant::Tone;
use craft_ui::contract::Show as _;
use craft_ui::notices::{CentredActions, Notice, NoticeAction, NoticeLayout};
use egui::{Rect, Ui};
use serde_json::json;

/// How many recent sessions the hint offers; File › Open Recent lists them all.
const RECENT: usize = 3;

/// The widest the hint gets, in points: about a long recent session's name.
const NOTICE_WIDTH: f32 = 420.0;

/// What an action of the hint does.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Start {
    /// Track › New…: the New Tracks dialog.
    NewTrack,
    /// File › Import › Audio…: the import dialog.
    ImportAudio,
    /// One mono audio track, record-enabled, then Record: a take in one click.
    Record,
    /// Opens this recent session.
    Open(String),
}

/// The hint's actions, in order: the three ways to start, then up to [`RECENT`] recent sessions that still exist.
pub(super) fn actions(recent: &[String], exists: &[bool]) -> Vec<Start> {
    let mut out = vec![Start::NewTrack, Start::ImportAudio, Start::Record];
    let here = recent.iter().zip(exists.iter().copied().chain(std::iter::repeat(true))).filter(|(_, e)| *e);
    out.extend(here.take(RECENT).map(|(p, _)| Start::Open(p.clone())));
    out
}

fn label(action: &Start) -> String {
    match action {
        Start::NewTrack => crate::localization::text("New Track…").to_string(),
        Start::ImportAudio => crate::localization::text("Import Audio…").to_string(),
        Start::Record => crate::localization::text("Record on a New Track").to_string(),
        Start::Open(path) => crate::localized_format!("Open {name}", name = crate::dialogs::recent::label(path)),
    }
}

/// Shows the hint at the top of `room`, centred across it, when the session has no tracks, and runs the action taken.
pub(super) fn show(app: &mut SoundApp, ui: &mut Ui, room: Rect) {
    if !app.engine.session().tracks.is_empty() {
        return;
    }
    // A pane below its minimum size scrolls a larger body (`docking::minimum_body`): keep to what shows.
    let room = room.intersect(ui.clip_rect());
    if !room.is_positive() {
        return;
    }
    let title = crate::localization::text("This session is empty");
    // Once each time it comes up, so when the last frame didn't show it: a screen reader isn't told of it otherwise.
    let frame = ui.ctx().cumulative_frame_nr();
    if app.start_hint_frame.replace(frame).is_none_or(|last| last.saturating_add(1) < frame) {
        craft_ui::runtime::access::announce(ui.ctx(), title, craft_ui::runtime::access::Politeness::Polite);
    }
    let exists = app.recent_exists(Some(ui.ctx()));
    let actions = actions(&app.ui.recent_sessions, &exists);
    let mut notice = Notice::new(Tone::Neutral, crate::localization::text("Add a track, bring in audio or record to begin."))
        .layout(NoticeLayout::Centred)
        .centred_actions(CentredActions::Column)
        .title(title);
    for action in &actions {
        notice = notice.action(NoticeAction::new(label(action)));
    }
    // Its own layer over the timeline: the timeline's click and drag catchers cover the same room. The layer is only
    // as wide as the notice, centred at the top of the room, so beside it a double-click still opens New Tracks.
    // In the background order: an area comes to the front of its order whenever it shows again, and this one must
    // stay under the floating windows.
    let shown = egui::Area::new(ui.scope_id().with("start_hint"))
        .order(egui::Order::Background)
        .pivot(egui::Align2::CENTER_TOP)
        .fixed_pos(egui::pos2(room.center().x, room.min.y))
        .constrain_to(room)
        .show(ui.ctx(), |ui| {
            ui.set_max_width(room.width().min(NOTICE_WIDTH));
            // A short pane scrolls the actions (three recent sessions make six) instead of clipping them.
            egui::ScrollArea::vertical().max_height(room.height()).auto_shrink([true, true]).show(ui, |ui| notice.show(ui).action).inner
        });
    let taken = shown.inner.and_then(|i| actions.get(i).cloned());
    if let Some(action) = taken {
        run(app, action);
    }
}

fn run(app: &mut SoundApp, action: Start) {
    let result = match action {
        Start::NewTrack => {
            crate::menus::invoke_menu(app, "track.new", "Track > New...");
            Ok(())
        }
        Start::ImportAudio => {
            crate::menus::invoke_menu(app, "file.import_audio", "File > Import > Audio...");
            Ok(())
        }
        Start::Record => record_on_new_track(app),
        Start::Open(path) => crate::dialogs::run_or_ask(app, "session.open", json!({"path": path})).map(|_| ()),
    };
    if let Err(e) = result {
        app.ui.status = e;
    }
}

/// A mono audio track, record-enabled, then Record: each step is what its own control does. Recording starts here
/// rather than through the transport queue, so a pass that can't start (no input device, or none ready) is known at
/// once: the new track is then taken back as a cancelled gesture, so the session and its history are as they were
/// (the Redo list, and an entry the new step pushed past the history limit, come back), the hint stays and the status
/// keeps the reason. A pass that waits to be armed (an input callback of the last take still runs) is started: the
/// track stays and the pass begins once the input is armed, or is given up with its reason. While a take is already
/// being recorded, or a pass waits, nothing is made: the pass is refused up front.
fn record_on_new_track(app: &mut SoundApp) -> Result<(), String> {
    const GESTURE: &str = "start_hint.record_on_new_track";
    // Undo can take the only track away while its take is still being recorded: the hint shows again, but a new pass
    // can't start under that one, and the running take must not count as this track's. Refused before anything changes.
    if app.engine.transport.recording || app.record_arming.is_some() {
        return Err(crate::localization::text("Cannot record: a take is already being recorded. Stop it first.").to_string());
    }
    let made = {
        let _language = crate::localization::enter(app.ui.language);
        app.engine.execute_merged("track.new", &json!({}), GESTURE).map_err(|e| e.to_string())?
    };
    app.dialogs.session_changed(app.engine.session());
    let tracks = made.get("tracks").cloned().unwrap_or_else(|| json!([]));
    // Part of the same gesture: record-enable changes the session, which would otherwise end it.
    let started =
        app.engine.execute_merged("mix.record_arm", &json!({"tracks": tracks, "value": true}), GESTURE).map_err(|e| e.to_string()).map(|_| {
            app.start_recording(None);
            app.engine.transport.recording || app.record_arming.is_some()
        });
    if started == Ok(true) {
        app.engine.end_merge();
        return Ok(());
    }
    let why = started.err().unwrap_or_else(|| app.ui.status.clone());
    if !app.engine.cancel_merge(GESTURE) {
        // Something in between ended the gesture: an ordinary Undo still takes the track away.
        app.engine.end_merge();
        let _ = app.run("edit.undo", json!({}));
    }
    app.dialogs.session_changed(app.engine.session());
    Err(why)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hint_offers_the_ways_to_start_then_only_recent_sessions_that_exist() {
        let recent: Vec<String> = (0..6).map(|i| format!("/s/{i}.scraft")).collect();
        let exists = [true, false, true, true, true, true];
        let got = actions(&recent, &exists);
        let starts = got.iter().take_while(|a| !matches!(a, Start::Open(_))).count();
        assert!(starts >= 3, "new track, import and record come first: {got:?}");
        let opened: Vec<&String> = got.iter().filter_map(|a| if let Start::Open(p) = a { Some(p) } else { None }).collect();
        assert!(!opened.contains(&&recent[1]), "a missing session is not offered");
        assert!(opened.len() < recent.len(), "the hint offers fewer sessions than the menu lists");
        assert!(opened.windows(2).all(|w| recent.iter().position(|p| p == w[0]) < recent.iter().position(|p| p == w[1])), "newest first");
        assert_eq!(actions(&[], &[]).len(), starts, "with no recent sessions only the ways to start remain");
    }

    /// A pass waiting to be armed is a pass under way: Record on a New Track makes no second one beside it, and
    /// leaves the session as it was.
    #[test]
    fn record_on_a_new_track_is_refused_while_a_pass_waits_to_be_armed() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.record_arming = Some(crate::WaitingPass { takes: Vec::new(), asked: None, from_stop: true, inputs: Vec::new() });
        let tracks = app.engine.session().tracks.len();
        assert!(record_on_new_track(&mut app).is_err());
        assert_eq!(app.engine.session().tracks.len(), tracks, "no track is made");
        assert!(app.record_arming.is_some(), "the waiting pass is left alone");
    }
}
