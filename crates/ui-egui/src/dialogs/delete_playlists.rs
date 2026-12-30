//! Delete Unused Playlists: the playlists no track plays, over all tracks, each with a box to choose it.
use super::{Dialog, Dialogs, buttons_enabled};
use serde_json::{Value, json};
use soundcraft_engine::Engine;
use soundcraft_model::{ClipId, Playlist, Session, Track, TrackId};

/// The list's tallest height, in points; it scrolls past that.
const LIST_HEIGHT: f32 = 260.0;

/// One unused playlist, as it was when the dialog opened.
#[derive(Debug, Clone)]
pub struct Row {
    track: TrackId,
    index: usize,
    /// The playlist's name, sent back so a list that changed meanwhile deletes nothing else.
    name: String,
    /// The clips it held: another playlist can have taken its name and place since.
    clips: Vec<ClipId>,
    /// "track: playlist", the row's label.
    label: String,
    pub delete: bool,
}

impl Dialogs {
    /// Asks which unused playlists to delete, over all tracks, with those of `chosen` ticked. False when no track has
    /// one.
    pub fn open_delete_playlists(&mut self, e: &Engine, chosen: &[TrackId]) -> bool {
        let row = |(t, index, p): (&Track, usize, &Playlist)| {
            let label = crate::localized_format!("{track}: {playlist}", track = t.name, playlist = p.name);
            Row { track: t.id, index, name: p.name.clone(), clips: p.clips.iter().map(|c| c.id).collect(), label, delete: chosen.contains(&t.id) }
        };
        let rows: Vec<Row> = unused(e.session()).map(row).collect();
        if rows.is_empty() {
            return false;
        }
        self.set(Dialog::DeletePlaylists { rows });
        true
    }
}

/// The playlists no track plays, each with its track and its index there.
fn unused(s: &Session) -> impl Iterator<Item = (&Track, usize, &Playlist)> {
    let listed = |t: &Track, i: usize, p: &Playlist| i != t.active_playlist && !soundcraft_engine::layers::is_layers(p);
    s.tracks.iter().flat_map(move |t| t.playlists.iter().enumerate().filter(move |(i, p)| listed(t, *i, p)).map(move |(i, p)| (t, i, p)))
}

/// Whether the unused playlists are still the ones listed. Two of a track can share a name, so one deleted meanwhile
/// could leave another in its place, so their clips count too.
pub(super) fn unchanged(s: &Session, rows: &[Row]) -> bool {
    let mut now = unused(s);
    let same = rows.iter().all(|r| {
        now.next().is_some_and(|(t, i, p)| {
            (t.id, i, p.name.as_str()) == (r.track, r.index, r.name.as_str()) && p.clips.iter().map(|c| c.id).eq(r.clips.iter().copied())
        })
    });
    same && now.next().is_none()
}

/// What the menus say in place of a dialog with no playlist to choose.
pub(crate) fn say_none(app: &mut crate::SoundApp) {
    app.ui.say(crate::localization::text("No track has an unused playlist.").to_owned());
}

/// The form. Returns the parameters of `track.playlist_delete_unused` once Delete is pressed.
pub(super) fn form(ui: &mut egui::Ui, rows: &mut [Row], enter: bool, first_frame: bool) -> Option<Value> {
    ui.set_min_width(320.0);
    ui.label(crate::localization::text("Choose the unused playlists to delete. The playlist each track plays stays."));
    let mut all = rows.iter().all(|r| r.delete);
    let select_all = crate::widgets::checkbox(ui, &mut all, crate::localization::text("Select All"));
    if first_frame {
        select_all.request_focus();
    }
    if select_all.changed() {
        rows.iter_mut().for_each(|r| r.delete = all);
    }
    ui.separator();
    egui::ScrollArea::vertical().id_salt("unused_playlists").max_height(LIST_HEIGHT).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        for (i, row) in rows.iter_mut().enumerate() {
            // Two rows can share a label, so the box takes its place in the list for an id.
            let r = ui.push_id(i, |ui| crate::widgets::checkbox(ui, &mut row.delete, &row.label)).inner;
            // egui doesn't scroll to a control that Tab moves the focus to.
            if r.gained_focus() {
                r.scroll_to_me(None);
            }
        }
    });
    let chosen: Vec<Value> = rows.iter().filter(|r| r.delete).map(|r| json!({"track": r.track.0, "index": r.index, "name": r.name})).collect();
    buttons_enabled(ui, "Delete", enter, !chosen.is_empty()).then(|| json!({"playlists": chosen}))
}
