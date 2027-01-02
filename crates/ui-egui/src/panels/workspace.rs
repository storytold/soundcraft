//! The Workspace window: a folder's files as a list that can be sorted, searched and worked by
//! mouse or keyboard, and the player that plays the chosen one before it is imported
//! (`file.preview_audio`), from any spot of its waveform.

mod details;
mod list;
mod overview;
#[cfg(not(target_arch = "wasm32"))]
mod places;
mod reader;
mod thumbs;

use super::windows::WorkspaceListing;
use crate::SoundApp;
#[cfg(not(target_arch = "wasm32"))]
use crate::controls::EditorUi as _;
use crate::localization::text;
use crate::theme::Tokens;
use details::Details;
use egui::{Button, Key, Modifiers, Role, Sense, Ui, WidgetInfo, vec2};
pub use list::Column;
use overview::Overview;
use reader::Reader;
use serde_json::json;
use soundcraft_engine::{TransportRequest, file_access};
use std::path::{Path, PathBuf};
use thumbs::Thumb;

/// The folders that may be read from: an agent's, or `None` for the person, who may read all.
type Roots = Option<std::sync::Arc<file_access::AutomationRoots>>;

fn same(a: &Roots, b: &Roots) -> bool {
    a.as_ref().map(std::sync::Arc::as_ptr) == b.as_ref().map(std::sync::Arc::as_ptr)
}

/// The Workspace window's choices, kept while the app runs.
#[derive(Default)]
pub struct WorkspacePanel {
    /// Whether the window was open in the last frame.
    open: bool,
    selected: Option<PathBuf>,
    /// The chosen one is a folder, whatever its name ends in.
    folder: bool,
    /// The folder the choices are for, as in `UiState::workspace_dir`.
    dir: String,
    /// What whoever made the last choice may read: threads look into the files for as long as it stands.
    roots: Roots,
    /// The list takes the keyboard when it is next drawn: the folder it had it in was left.
    focus_list: bool,
    /// The height a finger that scrolls the list, from one of its rows, was last at.
    swiping: Option<f32>,
    /// The folder shown is empty, so the way back up takes the keyboard for the list.
    focus_up: bool,
    /// The file being listened to, whoever asked for it.
    pub(crate) previewing: Option<PathBuf>,
    /// Whether that may download it when it is kept online: Auto Play may not.
    pub(crate) downloading: bool,
    /// What the list is searched for.
    search: String,
    /// When the listing shown came in.
    listed: Option<f64>,
    order: list::Order,
    details: Reader<Details>,
    thumbs: Reader<Thumb>,
    overview: Overview,
    #[cfg(not(target_arch = "wasm32"))]
    places: places::Places,
}

/// The row that has the keyboard in the current or last frame, for the shortcuts, which run before the list is drawn.
fn focused_row_id() -> egui::Id {
    egui::Id::unique("workspace_focused_row")
}

/// Whether the list has the keyboard.
pub(crate) fn has_keyboard(ctx: &egui::Context) -> bool {
    let row = ctx.data(|d| d.get_temp::<egui::Id>(focused_row_id()));
    row.is_some() && row == ctx.memory(|m| m.focused())
}

/// A path, its name and whether it is a folder.
type Entry = (PathBuf, String, bool);

/// How tall the waveform of the chosen file is.
const WAVEFORM: f32 = 60.0;
/// How much room the waveform, the bar on one line and the hint under the list need.
const BELOW: f32 = WAVEFORM + 74.0;
/// The quietest level the Volume slider has, in dB. There a file is silent.
const SILENT: f64 = -60.0;

/// The factor for a level of `db`.
pub(crate) fn gain(db: f64) -> f32 {
    if db <= SILENT { 0.0 } else { 10f64.powf(db.min(6.0) / 20.0) as f32 }
}

/// The window's egui id, by which its layer is told too.
pub(super) fn window_id() -> egui::Id {
    egui::Id::unique("Workspace")
}

/// Notes what whoever acts now may read. What was read for another is dropped, also when the
/// newcomer may read all that the other could: the files, and the chosen file's waveform, are read
/// again for them, those on screen first. None of it shows until then, but the rows keep their
/// places, so a press lands on the file aimed at; they are sorted again once the files are read.
fn adopt(w: &mut WorkspacePanel) {
    let roots = file_access::current();
    let local = |r: &Roots| r.as_ref().is_some_and(|r| r.is_local());
    // A script of the person's own (`--control`) reads for the person.
    if same(&w.roots, &roots) || (local(&roots) && (w.roots.is_none() || local(&w.roots))) {
        return;
    }
    let before = std::mem::replace(&mut w.roots, roots);
    let could_read = |path: &Path| before.as_ref().is_none_or(|r| r.check(path, file_access::Access::Read).is_ok());
    let wider = w.roots.is_none() || local(&w.roots);
    let dir = if w.dir.is_empty() { crate::dialogs::default_dir() } else { w.dir.clone() };
    if wider && could_read(Path::new(&dir)) {
        w.details.hand_over(&w.roots);
        w.thumbs.hand_over(&w.roots);
        // What was read is dropped, and read again under the new scope. The rows stay where they
        // are meanwhile, which is the order the person aimed at.
        w.order.hold();
    }
    // The chosen file's waveform too: the newcomer's scope may refuse its path (a link may lead out
    // of the folder), and a link may have been pointed at another file with the same size and date.
    // It is read again with the next frame.
    w.overview.leave();
}

/// Input on the window says who uses it, before it starts any reading: a scroll, a title or a key
/// does as much as a choice. An agent's pointer passing over it is enough; the person takes it back
/// by pressing, scrolling or typing there.
pub(super) fn follow_input(app: &mut SoundApp, ctx: &egui::Context) {
    use egui::Event as E;
    let layer = egui::LayerId::new(egui::Order::Middle, window_id());
    let agent = file_access::current().is_some();
    let (pointer, pointed, keyed) = ctx.input(|i| {
        let pointed = i
            .events
            .iter()
            .any(|e| matches!(e, E::PointerButton { pressed: true, .. } | E::MouseWheel { .. }) || agent && matches!(e, E::PointerMoved(_)));
        let keyed = i.events.iter().any(|e| matches!(e, E::Key { pressed: true, .. } | E::Text(_) | E::AccessKitActionRequest(_)));
        (i.pointer.latest_pos(), pointed, keyed)
    });
    let here = pointed && pointer.and_then(|p| ctx.layer_id_at(p)) == Some(layer);
    let typed = keyed && ctx.memory(|m| m.focused()).and_then(|id| ctx.read_response(id)).is_some_and(|r| r.layer_id == layer);
    if here || typed {
        adopt(&mut app.workspace);
    }
}

/// Notes whether the window is open. Closing it ends a preview.
pub(super) fn follow(app: &mut SoundApp) {
    let open = app.ui.show_workspace;
    let was = std::mem::replace(&mut app.workspace.open, open);
    // Opened by an agent, it reads only as far as the agent may, also in a folder the person turned to.
    if open && !was {
        adopt(&mut app.workspace);
    }
    if was && !open {
        stop(app);
        // What is still being read of the folder and the file is given up.
        let w = &mut app.workspace;
        w.details.leave();
        w.thumbs.leave();
        w.overview.leave();
        (w.order, w.listed) = Default::default();
        (w.focus_list, w.focus_up) = (false, false);
    }
    follow_folder(app);
}

/// Notices that a command or a recalled configuration turned to another folder.
pub(crate) fn follow_folder(app: &mut SoundApp) {
    if app.workspace.dir != app.ui.workspace_dir {
        // (at once: a request would also end a preview asked for since)
        app.stop_preview();
        let dir = app.ui.workspace_dir.clone();
        turn_to(app, dir);
    }
}

/// Follows a command that may have closed the window or turned to another folder, before the next command runs:
/// a preview asked for earlier ends or never begins, one asked for later plays.
pub(crate) fn after_command(app: &mut SoundApp) {
    let opened = !app.workspace.open && app.ui.show_workspace;
    let closed = app.workspace.open && !app.ui.show_workspace;
    if closed || app.workspace.dir != app.ui.workspace_dir {
        app.engine.transport_requests.retain(|r| !matches!(r, TransportRequest::Preview { .. }));
        #[cfg(not(target_arch = "wasm32"))]
        drop(app.engine.take_preview());
        app.stop_preview();
        follow(app);
    }
    // An agent's command may change what is read (the order, a recalled configuration): it reads
    // for the agent from here on. Whoever opens the window reads for themselves.
    if app.ui.show_workspace && (opened || file_access::current().is_some()) {
        adopt(&mut app.workspace);
    }
    // (the next command may close the window before it was ever drawn)
    app.workspace.open = app.ui.show_workspace;
}

pub(crate) fn stop(app: &mut SoundApp) {
    if app.workspace.previewing.is_some() {
        let _ = app.run("file.preview_stop", json!({}));
    }
}

/// Shows `dir` from the next frame on.
pub(super) fn go_to(app: &mut SoundApp, dir: String) {
    stop(app);
    turn_to(app, dir);
}

/// Begins anew with `dir`: nothing is chosen or searched for in it.
fn turn_to(app: &mut SoundApp, dir: String) {
    let w = &mut app.workspace;
    w.dir.clone_from(&dir);
    w.selected = None;
    w.search.clear();
    w.roots = file_access::current();
    app.ui.workspace_dir = dir;
}

/// The parent-folder button takes the keyboard after a step into an empty folder.
pub(super) fn up_button(app: &mut SoundApp, up: &egui::Response) {
    if std::mem::take(&mut app.workspace.focus_up) {
        up.request_focus();
    }
}

/// Chooses `path` for whoever clicked it, also when another had chosen it before.
fn click(app: &mut SoundApp, path: &Path, is_dir: bool) {
    if app.workspace.selected.as_deref() == Some(path) {
        adopt(&mut app.workspace);
    }
    choose(app, path, is_dir);
}

/// Chooses `path`, and plays it when that is asked for (Auto Play).
fn choose(app: &mut SoundApp, path: &Path, is_dir: bool) {
    if app.workspace.selected.as_deref() == Some(path) && app.workspace.folder == is_dir {
        return;
    }
    stop(app);
    let w = &mut app.workspace;
    (w.selected, w.folder) = (Some(path.to_owned()), is_dir);
    adopt(w);
    // Going through a folder downloads nothing: a file kept online is played by hand. The list may not know of
    // it yet, so the preview looks too.
    let online = app.workspace.details.get(path).is_some_and(|d| d.online());
    if app.ui.workspace_auto_play && !is_dir && is_audio(path) && !online && !busy(app) {
        preview_with(app, path, 0.0, false);
    }
}

/// Whether the session plays or records, which leaves no room for a preview.
fn busy(app: &SoundApp) -> bool {
    app.is_playing() || app.engine.transport.recording
}

/// Goes into a folder; imports or opens a file.
fn open(app: &mut SoundApp, path: &Path, is_dir: bool) {
    if !is_dir {
        stop(app);
        crate::dialogs::open_path(app, path);
        return;
    }
    // The folder is kept as text in the preferences.
    match crate::dialogs::unicode(path) {
        Ok(p) => {
            let p = p.to_owned();
            go_to(app, p);
            app.workspace.focus_list = true;
        }
        Err(e) => app.ui.say(crate::localization::error_text(&e.to_string())),
    }
}

/// A line of controls across the window. It counts as that wide whatever is on it: the window would
/// grow, and stay so, by what a line was too wide for a single frame.
pub(super) fn line(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    let mut rect = ui.available_rect_before_wrap();
    rect.set_height(ui.spacing().interact_size.y);
    let mut row = ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(egui::Layout::left_to_right(egui::Align::Center)));
    add(&mut row);
    let used = row.min_rect();
    ui.advance_cursor_after_rect(egui::Rect::from_x_y_ranges(rect.x_range(), used.y_range()));
}

/// The folder's path and the search field, on the line of the parent-folder button.
pub(super) fn path_and_search(app: &mut SoundApp, ui: &mut Ui, dir: &str) {
    const SEARCH: f32 = 170.0;
    #[cfg(not(target_arch = "wasm32"))]
    places::favorite_button(app, ui, dir);
    let room = (ui.available_width() - SEARCH - ui.spacing().item_spacing.x).max(40.0);
    ui.allocate_ui_with_layout(vec2(room, ui.spacing().interact_size.y), egui::Layout::left_to_right(egui::Align::Center), |ui| {
        ui.set_min_width(room);
        ui.add(egui::Label::new(egui::RichText::new(dir).small()).truncate()).on_hover_text(dir);
    });
    let field = egui::TextEdit::singleline(&mut app.workspace.search).hint_text(text("Search this folder")).desired_width(SEARCH - 12.0);
    let r = ui.add(field);
    if r.gained_focus() {
        // A folder that is slow to come in doesn't take the keyboard from here.
        app.workspace.focus_list = false;
    }
    let search = app.workspace.search.clone();
    r.widget_info(|| WidgetInfo { label: Some(text("Search this folder").to_owned()), ..WidgetInfo::text_edit(true, "", &search, "") });
}

/// Everything under the path: the list, the player and the hint.
pub(super) fn content(app: &mut SoundApp, ui: &mut Ui, dir: &str, listing: Option<WorkspaceListing>) {
    let roots = app.workspace.roots.clone();
    if app.workspace.details.show(dir, &roots) {
        // What is known of its files begins anew, so all of them have to be asked for again.
        app.workspace.order = list::Order::default();
    }
    app.workspace.thumbs.show(dir, &roots);
    let below = if room_to_play(ui).is_some() { BELOW } else { BELOW + ui.spacing().interact_size.y + ui.spacing().item_spacing.y };
    #[cfg(not(target_arch = "wasm32"))]
    if ui.available_width() >= places::ROOM {
        // Both columns keep to this height: a separator would take all there is.
        let height = (ui.available_height() - below).max(60.0);
        let mut to = None;
        ui.allocate_ui_with_layout(vec2(ui.available_width(), height), egui::Layout::left_to_right(egui::Align::Min), |ui| {
            ui.allocate_ui_with_layout(vec2(places::WIDTH, height), egui::Layout::top_down(egui::Align::Min), |ui| {
                ui.set_max_width(places::WIDTH);
                to = places::show(app, ui, dir);
            });
            ui.rule();
            ui.vertical(|ui| files(app, ui, listing.as_ref(), 0.0));
        });
        // Only now: the list drawn here is still that of the folder before.
        if let Some(path) = to {
            open(app, &path, true);
        }
    } else {
        files(app, ui, listing.as_ref(), below);
    }
    #[cfg(target_arch = "wasm32")]
    files(app, ui, listing.as_ref(), below);
    let audio = app.workspace.selected.clone().filter(|p| !app.workspace.folder && is_audio(p));
    waveform(app, ui, audio.as_deref());
    bar(app, ui, audio.as_deref());
    let open = text("Double-click to import audio/MIDI at the insertion point or open a session.");
    ui.label(egui::RichText::new(format!("{} {open}", text("Drag audio onto a track, or below the last one for a new track."))).small());
}

/// The list of files, once the folder was read, with room for `below` under it.
fn files(app: &mut SoundApp, ui: &mut Ui, listing: Option<&WorkspaceListing>, below: f32) {
    if let Some(listing) = listing {
        // Also when it holds the same files as before: they may have changed.
        if app.workspace.listed.replace(listing.at) != Some(listing.at) {
            app.workspace.details.listed_again();
            app.workspace.thumbs.listed_again();
        }
        list::show(app, ui, listing, below);
    } else {
        ui.label(egui::RichText::new(text("Reading the folder…")).small());
        ui.add_space((ui.available_height() - below).max(0.0));
    }
}

/// Why the chosen file can't be played now.
fn hindrance(app: &SoundApp, audio: Option<&Path>) -> Option<&'static str> {
    if audio.is_none() {
        Some(text("Choose an audio file to listen to it before importing it."))
    } else if busy(app) {
        Some(text("Stop playback to listen to a file."))
    } else {
        None
    }
}

/// Where the preview of `path` is, in seconds.
fn position(app: &SoundApp, path: &Path) -> Option<f64> {
    if app.workspace.previewing.as_deref() != Some(path) {
        return None;
    }
    app.player().and_then(soundcraft_playback::Player::preview_status).map(|s| s.position)
}

/// The waveform of the chosen file. A click plays the file from there; with the keyboard there,
/// Left and Right go back and on, and Home plays from the start.
fn waveform(app: &mut SoundApp, ui: &mut Ui, audio: Option<&Path>) {
    let t = Tokens::current();
    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), WAVEFORM), Sense::click());
    ui.painter().rect(rect, 3.0, t.waveform_ground, egui::Stroke::new(1.0, t.border_light), egui::StrokeKind::Inside);
    let Some(path) = audio else {
        // The last file, which may be long and on a slow drive, isn't read on.
        app.workspace.overview.leave();
        r.widget_info(|| WidgetInfo::labeled(Role::Slider, false, text("Preview position")));
        return;
    };
    let known = app.workspace.details.get(path);
    // A file kept online is downloaded by reading it: that waits until it is played.
    let fetch = app.workspace.previewing.as_deref() == Some(path) && app.workspace.downloading;
    let (w, stamp) = (&mut app.workspace, known.as_ref().and_then(|d| d.stamp));
    let troubled = known.as_ref().is_some_and(|d| d.trouble.is_some());
    w.overview.show(path, stamp, troubled, fetch, &w.roots, ui.ctx());
    let online = known.as_ref().is_some_and(Details::online);
    let length = app.workspace.overview.with(overview::Peaks::length).or(known.and_then(|d| d.length)).filter(|n| *n > 0.0);
    let at = position(app, path);
    let inner = rect.shrink2(vec2(2.0, 4.0));
    let part = |seconds: f64| length.map_or(0.0, |n| (seconds / n).clamp(0.0, 1.0)) as f32;
    let head = at.map(|at| inner.min.x + inner.width() * part(at));
    let step = 1.0 / ui.ctx().pixels_per_point();
    let columns = (inner.width() / step).max(0.0) as usize;
    let bars: Vec<egui::Shape> = app.workspace.overview.with(|peaks| {
        (0..columns)
            .filter_map(|i| {
                let (lo, hi) = peaks.between(i as f64 / columns as f64, (i + 1) as f64 / columns as f64)?;
                let x = inner.min.x + (i as f32 + 0.5) * step;
                let y = |level: f32| inner.center().y - level.clamp(-1.0, 1.0) * inner.height() / 2.0;
                let color = if head.is_some_and(|head| x > head) { t.accent.gamma_multiply(0.6) } else { t.accent };
                // Silence is a line too.
                Some(egui::Shape::vline(x, y(hi) - step / 2.0..=y(lo) + step / 2.0, egui::Stroke::new(step, color)))
            })
            .collect()
    });
    ui.painter().extend(bars);
    if let Some(x) = head {
        ui.painter().vline(x, inner.y_range(), egui::Stroke::new(1.5, t.playhead));
    }
    let ready = !busy(app) && length.is_some();
    let spoken = at.unwrap_or(0.0);
    r.widget_info(|| WidgetInfo::slider(ready, spoken, text("Preview position")));
    ui.ctx().accesskit_node_builder(r.id, |node| {
        node.set_min_numeric_value(0.0);
        node.set_max_numeric_value(length.unwrap_or(0.0));
        node.set_value(progress(at, length));
    });
    if r.has_focus() {
        ui.painter().rect_stroke(rect, 3.0, egui::Stroke::new(1.5, t.accent), egui::StrokeKind::Inside);
    }
    let Some(length) = length.filter(|_| ready) else {
        if busy(app) {
            r.on_hover_text(text("Stop playback to listen to a file."));
        } else if online {
            r.on_hover_text(kept_online());
        }
        return;
    };
    let mut to = None;
    if ui.memory(|m| m.has_focus(r.id)) {
        let filter = egui::EventFilter { horizontal_arrows: true, ..Default::default() };
        ui.memory_mut(|m| m.set_focus_lock_filter(r.id, filter));
        let jump = (length / 20.0).min(5.0);
        to = ui.input_mut(|i| {
            let mut take = |key| i.consume_key(Modifiers::NONE, key);
            if take(Key::ArrowRight) {
                Some((spoken + jump).min(length))
            } else if take(Key::ArrowLeft) {
                Some((spoken - jump).max(0.0))
            } else if take(Key::Home) {
                Some(0.0)
            } else {
                None
            }
        });
    }
    if r.clicked() {
        r.request_focus();
        // Pressed by the keyboard, it plays from where it is.
        to = Some(r.interact_pointer_pos().map_or(spoken, |p| f64::from(((p.x - inner.min.x) / inner.width()).clamp(0.0, 1.0)) * length));
    }
    r.on_hover_text(text("Click to play the file from there without importing it"));
    if let Some(to) = to {
        // The very end is taken for past it, and plays from the start.
        preview(app, path, to.min((length - 0.01).max(0.0)));
    }
}

/// The bar under the waveform: plays or stops the chosen file, says how far it is, and holds how
/// files are played, on a line of its own where the window is narrow.
fn bar(app: &mut SoundApp, ui: &mut Ui, audio: Option<&Path>) {
    let Some(room) = room_to_play(ui) else {
        line(ui, |ui| play_or_stop(app, ui, audio));
        line(ui, |ui| how_to_play(app, ui));
        return;
    };
    line(ui, |ui| {
        ui.allocate_ui_with_layout(vec2(room, ui.spacing().interact_size.y), egui::Layout::left_to_right(egui::Align::Center), |ui| {
            ui.set_min_width(room);
            play_or_stop(app, ui, audio);
        });
        how_to_play(app, ui);
    });
}

fn settings_width() -> egui::Id {
    egui::Id::unique("workspace_settings_width")
}

/// The room for the Preview button and what it says beside the settings, if there is enough.
fn room_to_play(ui: &Ui) -> Option<f32> {
    // How wide the settings are depends on the language: as they were in the last frame.
    let settings = ui.data(|d| d.get_temp::<f32>(settings_width())).unwrap_or(330.0);
    Some(ui.available_width() - settings - ui.spacing().item_spacing.x).filter(|room| *room >= 220.0)
}

/// Loop, Auto Play and the level.
fn how_to_play(app: &mut SoundApp, ui: &mut Ui) {
    let from = ui.cursor().min.x;
    toggle(ui, &mut app.ui.workspace_loop, text("Loop"), text("Start the file over at its end"));
    toggle(ui, &mut app.ui.workspace_auto_play, text("Auto Play"), text("Play a file as soon as it is chosen"));
    let mut db = app.ui.workspace_volume.clamp(SILENT, 6.0);
    let slider = crate::widgets::FineSlider::new(&mut db, SILENT..=6.0).text(text("Volume")).suffix(" dB").default_value(0.0).show_value(false);
    let r = slider.show(ui);
    if r.changed() {
        app.ui.workspace_volume = db;
    }
    r.on_hover_text(if db <= SILENT { "-∞ dB".to_owned() } else { format!("{db:.1} dB") });
    let used = ui.min_rect().max.x - from;
    ui.data_mut(|d| d.insert_temp(settings_width(), used));
}

/// A button that stands out from the window in every theme.
fn framed(label: &str) -> Button<'_> {
    let t = Tokens::current();
    Button::new(label).stroke(egui::Stroke::new(1.0, t.button_border))
}

fn toggle(ui: &mut Ui, on: &mut bool, label: &str, hint: &str) {
    let t = Tokens::current();
    // (with a border as well, so that it stays as wide)
    let border = egui::Stroke::new(1.0, t.mode_on);
    let button = if *on { Button::new(egui::RichText::new(label).color(t.mode_on_text)).fill(t.mode_on).stroke(border) } else { framed(label) };
    let r = ui.add(button).on_hover_text(hint);
    if r.clicked() {
        *on = !*on;
    }
    r.widget_info(|| WidgetInfo::selected(Role::Button, true, *on, label));
}

fn play_or_stop(app: &mut SoundApp, ui: &mut Ui, audio: Option<&Path>) {
    let small = |s: String| egui::RichText::new(s).small();
    if let Some(path) = app.workspace.previewing.clone() {
        if ui.add(framed(text("Stop Preview"))).clicked() {
            stop(app);
        }
        let status = app.player().and_then(soundcraft_playback::Player::preview_status);
        ui.label(small(progress(status.map(|s| s.position), status.and_then(|s| s.length))));
        ui.add(egui::Label::new(small(file_name(&path))).truncate());
        // The position moves without any input.
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(40));
        return;
    }
    let why = hindrance(app, audio);
    let button = ui.add_enabled(why.is_none(), framed(text("Preview")));
    if let Some(why) = why {
        button.on_disabled_hover_text(why);
    } else if button.on_hover_text(text("Listen to the chosen file without importing it")).clicked()
        && let Some(path) = audio
    {
        preview(app, path, 0.0);
    }
    if let Some(path) = audio {
        ui.add(egui::Label::new(small(file_name(path))).truncate());
    }
}

/// Plays the file at `path` from second `at` on.
fn preview(app: &mut SoundApp, path: &Path, at: f64) {
    preview_with(app, path, at, true);
}

/// [`preview`], which leaves a file kept online alone without `download`.
fn preview_with(app: &mut SoundApp, path: &Path, at: f64, download: bool) {
    let path = match crate::dialogs::unicode(path) {
        Ok(p) => p.to_owned(),
        Err(e) => return app.ui.say(crate::localization::error_text(&e.to_string())),
    };
    match app.run("file.preview_audio", json!({"path": path, "at": at, "download": download})) {
        Ok(r) if r["sent"] == false && app.player().is_some_and(|p| !p.silent) => {
            app.ui.say(text("The audio output stopped. Use Reconnect audio device in Setup › Playback Engine.").to_owned());
        }
        Ok(r) if r["sent"] == false => app.ui.say(text("There is no audio output to play the file on.").to_owned()),
        Ok(_) => {}
        // `run` put the reason on the status line.
        Err(_) => app.ui.announce_status(),
    }
}

/// The largest file looked into for the list, in bytes, of a format that is read whole for it.
const WHOLE: u64 = 256 << 20;

/// Opens the audio file at `path` on a thread that looks into it, giving up once `wanted` says no.
/// One larger than `most` bytes is left alone if its format is read whole, and one kept online
/// without `download`.
#[cfg(not(target_arch = "wasm32"))]
fn decoder(
    path: &Path,
    most: u64,
    download: bool,
    wanted: impl Fn() -> bool + Send + Sync + 'static,
) -> Result<craft_audio::Decoder<'static>, String> {
    Ok(soundcraft_engine::io::PreviewSource::later(path).at_most(most).downloading(download).decoder(wanted)?.0)
}

/// Whether `error`, from [`decoder`], only says that the file was left online.
#[cfg(not(target_arch = "wasm32"))]
fn left_online(error: &str) -> bool {
    soundcraft_engine::io::PreviewSource::left_online(error)
}

#[cfg(target_arch = "wasm32")]
fn left_online(_: &str) -> bool {
    false
}

/// Whether `error`, from [`decoder`], leaves the file without a fault.
#[cfg(not(target_arch = "wasm32"))]
fn sound_file(error: &str) -> bool {
    soundcraft_engine::io::PreviewSource::sound_file(error)
}

#[cfg(target_arch = "wasm32")]
fn sound_file(_: &str) -> bool {
    false
}

/// (the browser opens no files in place)
#[cfg(target_arch = "wasm32")]
fn decoder(_: &Path, _: u64, _: bool, _: impl Fn() -> bool + Send + Sync + 'static) -> Result<craft_audio::Decoder<'static>, String> {
    Err("the browser has no files to read".into())
}

/// What is said of a file kept online, which is left alone until it is played or imported.
fn kept_online() -> &'static str {
    text("This file is kept online. Preview or import it to download it.")
}

/// Whether the file is one that can be listened to, by its name.
fn is_audio(path: &Path) -> bool {
    let ext = path.extension().and_then(std::ffi::OsStr::to_str).unwrap_or("").to_ascii_lowercase();
    craft_audio::DECODE_EXTENSIONS.contains(&ext.as_str())
}

pub(crate) fn file_name(path: &Path) -> String {
    path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().into_owned()
}

/// "0:07": minutes and seconds.
fn clock(seconds: f64) -> String {
    let s = seconds.max(0.0) as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

/// "0:07 / 3:15", or only the position when the file doesn't say how long it is.
fn progress(position: Option<f64>, length: Option<f64>) -> String {
    let position = position.unwrap_or(0.0);
    match length {
        Some(length) => format!("{} / {}", clock(position.min(length)), clock(length)),
        None => clock(position),
    }
}
