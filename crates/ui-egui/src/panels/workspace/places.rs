//! The folders at the left of the Workspace window: the user's favorites, the standard folders and
//! the drives.

use crate::SoundApp;
use crate::localization::text;
use crate::theme::Tokens;
use craft_browse::places::{Directories, StandardFolder, SystemDirectories, folder_within, same_folder};
use egui::{Button, Role, Ui, WidgetInfo};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// How wide the list of places is.
pub(super) const WIDTH: f32 = 136.0;
/// The narrowest window with room for it.
pub(super) const ROOM: f32 = 560.0;
/// How often the drives are looked for while the window is open.
const LOOK_EVERY: Duration = Duration::from_secs(5);

type Found = Vec<(String, PathBuf)>;
type Standard = Vec<(StandardFolder, PathBuf)>;

/// The standard folders and the drives, as a thread last found them: a sleeping or network drive
/// takes its time to answer.
#[derive(Default)]
pub(super) struct Places {
    found: Arc<Mutex<(Standard, Found)>>,
    looking: Option<std::thread::JoinHandle<()>>,
    looked: Option<Instant>,
}

impl Places {
    fn look(&mut self, ctx: &egui::Context) {
        let busy = self.looking.as_ref().is_some_and(|t| !t.is_finished());
        if busy || self.looked.is_some_and(|at| at.elapsed() < LOOK_EVERY) {
            return;
        }
        self.looked = Some(Instant::now());
        let (found, ctx) = (Arc::clone(&self.found), ctx.clone());
        self.looking = std::thread::Builder::new()
            .name("workspace-places".into())
            .spawn(move || {
                // Apart, as one drive that doesn't answer would hold up the folders too.
                let standard: Standard = SystemDirectories.standard().into_iter().filter(|(kind, _)| name(*kind).is_some()).collect();
                update(&mut found.lock().unwrap_or_else(PoisonError::into_inner).0, standard, &ctx);
                let drives: Found = SystemDirectories.volumes().into_iter().filter(|v| mounted(&v.path)).map(|v| (v.name, v.path)).collect();
                update(&mut found.lock().unwrap_or_else(PoisonError::into_inner).1, drives, &ctx);
            })
            .ok();
    }
}

/// Whether a drive is behind `path`. macOS keeps folders of Time Machine among the drives, which are
/// on the disk of the folder they are in; the start-up disk's entry there is a link.
#[cfg(target_os = "macos")]
fn mounted(path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let disk = |p: &Path| std::fs::metadata(p).map(|m| m.dev()).ok();
    path.is_symlink() || disk(path) != path.parent().and_then(disk)
}

#[cfg(not(target_os = "macos"))]
fn mounted(_: &Path) -> bool {
    true
}

fn update<T: PartialEq>(old: &mut T, new: T, ctx: &egui::Context) {
    if *old != new {
        *old = new;
        ctx.request_repaint();
    }
}

/// What a standard folder is called, if sounds are kept in it.
fn name(kind: StandardFolder) -> Option<&'static str> {
    match kind {
        StandardFolder::Home => Some("Home"),
        StandardFolder::Desktop => Some("Desktop"),
        StandardFolder::Documents => Some("Documents"),
        StandardFolder::Downloads => Some("Downloads"),
        StandardFolder::Music => Some("Music"),
        StandardFolder::Pictures | StandardFolder::Movies => None,
    }
}

/// The name a favorite goes by.
fn folder_name(path: &Path) -> String {
    path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned())
}

/// The writing on a button, readable on the colour of a chosen one too.
fn lettering(on: bool, label: &str) -> egui::RichText {
    let label = egui::RichText::new(label);
    if on { label.color(Tokens::current().on_selection) } else { label }
}

/// The switch that makes the folder shown a favorite, or no longer one.
pub(super) fn favorite_button(app: &mut SoundApp, ui: &mut Ui, dir: &str) {
    let dir = Path::new(dir);
    let on = app.ui.workspace_favorites.iter().any(|f| same_folder(f, dir));
    let r = ui.add(Button::selectable(on, lettering(on, "★")));
    r.widget_info(|| WidgetInfo::selected(Role::Button, true, on, text("Favorite folder")));
    if r.on_hover_text(text(if on { "Take this folder out of the favorites" } else { "Add this folder to the favorites" })).clicked() {
        if on {
            app.ui.workspace_favorites.retain(|f| !same_folder(f, dir));
        } else {
            app.ui.workspace_favorites.push(dir.to_owned());
        }
        // Saved now, not only when the app is closed.
        app.recent_changed = true;
    }
}

/// The list of places. A click on one shows it.
pub(super) fn show(app: &mut SoundApp, ui: &mut Ui, dir: &str) {
    app.workspace.places.look(ui.ctx());
    ui.ctx().request_repaint_after(LOOK_EVERY);
    let (standard, drives) = app.workspace.places.found.lock().unwrap_or_else(PoisonError::into_inner).clone();
    // (named here: the thread that looks for them doesn't know the language)
    let standard: Found = standard.into_iter().filter_map(|(kind, path)| Some((text(name(kind)?).to_owned(), path))).collect();
    let favorites: Found = app.ui.workspace_favorites.iter().map(|f| (folder_name(f), f.clone())).collect();
    let shown = Path::new(dir);
    // The one that holds the folder shown the closest is marked, once.
    let holds = favorites.iter().chain(&standard).chain(&drives).map(|(_, p)| p).filter(|p| folder_within(shown, p));
    let marked = holds.max_by_key(|p| p.components().count()).cloned();
    let (mut to, mut away, mut left) = (None, None, marked);
    egui::ScrollArea::vertical().id_salt("workspace_places").auto_shrink([false, false]).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        for (title, places) in [("Favorites", &favorites), ("Places", &standard), ("Drives", &drives)] {
            if places.is_empty() && title != "Favorites" {
                continue;
            }
            ui.add_space(4.0);
            ui.label(egui::RichText::new(text(title)).font(crate::theme::bold(11.0)).color(Tokens::current().text_dim));
            if places.is_empty() {
                ui.label(egui::RichText::new(text("Press ★ to keep a folder here.")).small());
            }
            for (name, path) in places {
                let on = left.as_ref() == Some(path);
                if on {
                    left = None;
                }
                let button = Button::selectable(on, lettering(on, name)).truncate().min_size(egui::vec2(ui.available_width(), 0.0));
                let r = ui.push_id((title, path), |ui| ui.add(button)).inner.on_hover_text(path.display().to_string());
                r.widget_info(|| WidgetInfo::selected(Role::Button, true, on, name));
                if title == "Favorites" {
                    r.context_menu(|ui| {
                        if ui.button(text("Remove from Favorites")).clicked() {
                            away = Some(path.clone());
                            ui.close();
                        }
                    });
                }
                if r.clicked() {
                    to = Some(path.clone());
                }
            }
        }
    });
    if let Some(path) = away {
        app.ui.workspace_favorites.retain(|f| *f != path);
        app.recent_changed = true;
    }
    if let Some(path) = to {
        super::open(app, &path, true);
    }
}
