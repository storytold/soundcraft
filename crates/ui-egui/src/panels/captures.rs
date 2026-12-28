//! The list of captures in the windows of the Captured Amp and the IR Reverb: a folder of `.nam` files and impulse
//! responses as they were downloaded, by type, with a search. A click plays one, a pack is added with a button or by
//! dropping it, and a type that was guessed wrong is set by hand. All of it goes through `mix.capture_list`'s library
//! and the commands `mix.capture_add`, `mix.capture_type`, `mix.load_plugin_preset`, `mix.impulse_load` and
//! `mix.impulse_step`.

use super::impulse_window::REVERB;
use crate::SoundApp;
use crate::localization::{error_text, text};
use crate::theme::{Tokens, bold};
use egui::Ui;
use serde_json::Value;
use serde_json::json;
use soundcraft_engine::cmd::captures::{COLORS, Capture, Details, Library as Found, MAX_TYPE_CHARS, SPEAKERS, TYPES, add_file, details, library};
use soundcraft_engine::file_access::{self, AutomationRoots};
use soundcraft_model::TrackId;
use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

/// The most captures drawn at once: those around the one that plays. Search and the Previous and Next buttons reach the
/// others.
const MOST_SHOWN: usize = 200;

/// The height of the list. A window too low for it grows.
const LIST_HEIGHT: f32 = 200.0;

type Read = Result<Arc<Found>, String>;
type Roots = Option<Arc<AutomationRoots>>;

/// A folder as it was last read, and the read that is under way.
#[derive(Default)]
struct Library {
    read: Option<Read>,
    reading: Option<Arc<OnceLock<Read>>>,
}

/// What the windows know of the folders of captures, and what is typed in them.
#[derive(Default)]
pub(crate) struct Captures {
    folders: HashMap<String, Library>,
    search: HashMap<(TrackId, usize), String>,
    own_type: String,
    /// The capture each window's list was last scrolled to.
    in_view: HashMap<(TrackId, usize), PathBuf>,
    whole_pack: bool,
    /// The files each amp came from, by [`fingerprint`]: packs hold files with the same name, and Undo and linked
    /// tracks bring an amp to a slot without its file. Of two files that are alike, nothing tells which it is.
    loaded: HashMap<u64, HashSet<PathBuf>>,
    /// The folders of the agent who used a window last; none for a person. What is known was read within them.
    reader: Roots,
    /// The pack or file that is being added.
    adding: Option<Arc<OnceLock<Result<Value, String>>>>,
    /// What is fixed in the captures that were shown, once it is read; none for a file that can't be.
    details: HashMap<PathBuf, Arc<OnceLock<Option<Details>>>>,
}

impl Captures {
    /// Notes who uses the windows now: an agent whose input is being applied, or a person who presses or types. What
    /// was read for the one before is dropped, since the other may not be allowed to read it.
    pub(super) fn follow(&mut self, ctx: &egui::Context) {
        use egui::Event as E;
        let agent = agent();
        let acts = |e: &E| {
            matches!(
                e,
                E::PointerButton { pressed: true, .. }
                    | E::MouseWheel { .. }
                    | E::Key { pressed: true, .. }
                    | E::Text(_)
                    | E::AccessKitActionRequest(_)
            )
        };
        if agent.is_some() || ctx.input(|i| i.events.iter().any(acts)) {
            self.read_for(agent);
        }
    }

    fn read_for(&mut self, agent: Roots) {
        if self.reader.as_ref().map(Arc::as_ptr) != agent.as_ref().map(Arc::as_ptr) {
            self.reader = agent;
            self.folders.clear();
            self.details.clear();
        }
    }

    /// What is in `folder`, or none while it is read for the first time.
    fn library(&mut self, ctx: &egui::Context, folder: &str) -> Option<Read> {
        let library = self.folders.entry(folder.to_string()).or_default();
        if let Some(read) = library.reading.as_ref().and_then(|slot| slot.get()) {
            library.read = Some(read.clone());
            library.reading = None;
        }
        if library.read.is_none() && library.reading.is_none() {
            library.start(ctx, folder, &self.reader);
        }
        library.read.clone()
    }

    /// What is fixed in the capture at `path`, or none while it is read: a long response takes a moment.
    fn details(&mut self, ctx: &egui::Context, path: &Path) -> Option<Details> {
        if let Some(slot) = self.details.get(path) {
            return slot.get().cloned().flatten();
        }
        let slot = Arc::new(OnceLock::new());
        self.details.insert(path.to_path_buf(), Arc::clone(&slot));
        let (path, repaint) = (path.to_path_buf(), ctx.clone());
        in_background("capture-details", &self.reader, move || {
            let _ = slot.set(details(&path).ok());
            repaint.request_repaint();
        });
        None
    }

    /// Reads every folder again. What was known stays until that is done.
    fn read_again(&mut self, ctx: &egui::Context) {
        self.details.clear();
        for (folder, library) in &mut self.folders {
            library.start(ctx, folder, &self.reader);
        }
    }
}

/// Runs `work` on a thread of its own that may read and write what `roots` allow. Without a thread to spare it runs here.
fn in_background(name: &str, roots: &Roots, work: impl FnOnce() + Clone + Send + 'static) {
    let roots = roots.clone();
    let work = move || file_access::confine(roots.as_ref(), work);
    if std::thread::Builder::new().name(name.into()).spawn(work.clone()).is_err() {
        work();
    }
}

/// The folders of the agent who acts now, if it is one. A script of the person's own reads for the person.
fn agent() -> Roots {
    file_access::current().filter(|roots| !roots.is_local())
}

/// Tells the amps in inserts apart, by name and file. Taken from places all over the file, since a window asks for it in
/// every frame.
fn fingerprint(name: &str, state: &[u8]) -> u64 {
    const PIECES: usize = 256;
    let mut hasher = DefaultHasher::new();
    (name, state.len()).hash(&mut hasher);
    for piece in state.chunks((state.len() / PIECES).max(64)) {
        hasher.write(piece.get(..64).unwrap_or(piece));
    }
    hasher.finish()
}

impl Library {
    fn start(&mut self, ctx: &egui::Context, folder: &str, roots: &Roots) {
        let slot = Arc::new(OnceLock::new());
        self.reading = Some(Arc::clone(&slot));
        let (folder, repaint) = (PathBuf::from(folder), ctx.clone());
        in_background("captures", roots, move || {
            let _ = slot.set(library(&folder).map(Arc::new).map_err(|e| e.to_string()));
            repaint.request_repaint();
        });
    }
}

/// The folder that the window of `plugin` lists.
fn folder(app: &SoundApp, plugin: &str) -> String {
    let own = if plugin == REVERB { &app.ui.impulse_folder } else { &app.ui.capture_folder };
    if own.is_empty() { app.ui.capture_folder.clone() } else { own.clone() }
}

/// The captures that `plugin` in `slot` can play. Without a folder chooser (the browser, which has no folders to read)
/// it is there only once a folder is set.
pub(super) fn section(app: &mut SoundApp, ui: &mut Ui, tid: TrackId, slot: usize, plugin: &str) {
    app.captures.follow(ui.ctx());
    let folder = folder(app, plugin);
    if app.services.pick_folder.is_none() && folder.is_empty() {
        return;
    }
    ui.push_id(("captures", tid.0, slot), |ui| {
        folder_row(app, ui, plugin, &folder);
        let Some(all) = read(app, ui, &folder) else { return };
        let all = &all.captures;
        let words = search_words(app, (tid, slot));
        let shown: Vec<&Capture> = all.iter().filter(|c| c.plugin == plugin && c.matches(&words)).collect();
        let playing = playing(app, tid, slot, all);
        let mut ahead = Vec::new();
        ui.horizontal(|ui| {
            ahead = browse_buttons(ui, &shown, playing);
            search_field(app, ui, (tid, slot));
        });
        if let Some(c) = list_in_view(app, ui, (tid, slot), &shown, playing) {
            ahead = vec![c];
        }
        go(app, (tid, slot), &folder, &ahead);
        if let Some(playing) = playing {
            facts_row(app, ui, playing);
            type_row(app, ui, &folder, playing);
        }
    });
}

/// The whole folder of captures, for the Pedalboard: what is clicked, or what Previous and Next go to, nearest first. With `slot`, what that plays is marked, and its
/// type can be set.
pub(super) fn choose(app: &mut SoundApp, ui: &mut Ui, tid: TrackId, slot: Option<usize>) -> Vec<Capture> {
    let plugin = soundcraft_dsp::plugins::captured_amp::INFO.id;
    let folder = folder(app, plugin);
    if app.services.pick_folder.is_none() && folder.is_empty() {
        ui.label(text("No folder chooser here: add a capture with the mix.capture_insert command"));
        return Vec::new();
    }
    folder_row(app, ui, plugin, &folder);
    let Some(all) = read(app, ui, &folder) else { return Vec::new() };
    let all = &all.captures;
    // (no slot has this number)
    let at = (tid, usize::MAX);
    let words = search_words(app, at);
    let shown: Vec<&Capture> = all.iter().filter(|c| c.matches(&words)).collect();
    let playing = slot.and_then(|slot| playing(app, tid, slot, all));
    let mut ahead = Vec::new();
    ui.horizontal(|ui| {
        if slot.is_some() {
            ahead = browse_buttons(ui, &shown, playing);
        }
        search_field(app, ui, at);
    });
    if let Some(c) = list_in_view(app, ui, at, &shown, playing) {
        ahead = vec![c];
    }
    if let Some(playing) = playing {
        facts_row(app, ui, playing);
        type_row(app, ui, &folder, playing);
    }
    ahead.into_iter().cloned().collect()
}

/// What is in `folder`. Without a folder, while it is read for the first time and when it can't be, there is none, and
/// the window says so.
fn read(app: &mut SoundApp, ui: &mut Ui, folder: &str) -> Option<Arc<Found>> {
    if folder.is_empty() {
        return None;
    }
    match app.captures.library(ui.ctx(), folder) {
        None => {
            ui.label(text("Reading the folder…"));
            None
        }
        Some(Ok(all)) => {
            if !all.skipped.is_empty() {
                let why: Vec<_> = all.skipped.iter().map(|(_, why)| error_text(why)).collect();
                let line = crate::localized_format!("Folders that can't be read: {n}", n = all.skipped.len());
                ui.label(egui::RichText::new(line).color(ui.visuals().warn_fg_color)).on_hover_text(why.join("\n"));
            }
            if let Some(why) = &all.types_error {
                ui.label(egui::RichText::new(error_text(why)).color(ui.visuals().warn_fg_color));
            }
            Some(all)
        }
        Some(Err(why)) => {
            ui.label(egui::RichText::new(error_text(&why)).color(ui.visuals().warn_fg_color));
            None
        }
    }
}

fn search_words(app: &SoundApp, at: (TrackId, usize)) -> String {
    app.captures.search.get(&at).map(|words| words.trim().to_lowercase()).unwrap_or_default()
}

fn folder_row(app: &mut SoundApp, ui: &mut Ui, plugin: &str, folder: &str) {
    ui.horizontal_wrapped(|ui| {
        // The IR Reverb's window has a button for its folder already.
        if plugin != REVERB
            && let Some(pick) = &app.services.pick_folder
            && ui.button(text("Captures Folder…")).clicked()
            && let Some(chosen) = pick(Path::new(folder))
        {
            match crate::dialogs::unicode(&chosen) {
                Ok(chosen) => app.ui.capture_folder = chosen.to_string(),
                Err(e) => app.ui.say(error_text(&e.to_string())),
            }
        }
        if folder.is_empty() {
            ui.label(egui::RichText::new(text("Choose a folder for the captures you download")).color(Tokens::current().text_dim));
            return;
        }
        if let Some(pick) = &app.services.pick_open
            && ui
                .add_enabled(app.captures.adding.is_none(), egui::Button::new(text("Add Captures…")))
                .on_hover_text(text("Puts a downloaded .zip pack or a single file into the folder"))
                .clicked()
            && let Some(path) = pick("mix.capture_add", &["zip", "nam", "wav", "aif", "aiff", "flac"])
        {
            add(app, ui.ctx(), folder, &path);
        }
        if ui.button(text("Read Folder Again")).clicked() {
            app.captures.read_again(ui.ctx());
        }
        if plugin != REVERB {
            let name = Path::new(folder).file_name().map_or_else(|| folder.into(), |name| name.to_string_lossy());
            ui.add(egui::Label::new(egui::RichText::new(name).color(Tokens::current().text_dim)).truncate()).on_hover_text(folder);
        }
    });
}

/// The capture that `slot` plays, if it is one of `all`.
fn playing<'a>(app: &SoundApp, tid: TrackId, slot: usize, all: &'a [Capture]) -> Option<&'a Capture> {
    let session = app.engine.session();
    let insert = session.track(tid)?.mixer.inserts.get(slot)?.as_ref()?;
    let of = all.iter().filter(|c| c.plugin == insert.plugin);
    if insert.plugin == REVERB {
        let source = session.source(insert.sample?)?;
        let file = Path::new(&source.path);
        // Once a save has given it a file of the session's own, only the name is left. Until then a file elsewhere
        // with the same name is another response.
        let here = of.clone().find(|c| c.path == file);
        if here.is_some() || file.is_absolute() {
            return here;
        }
        // `mix.impulse_step` names a response with its folders, or by a folder alone that holds no other.
        let name = Path::new(&source.name);
        let whole = |c: &&Capture| Path::new(&c.pack).join(&c.name) == name;
        return of
            .clone()
            .find(whole)
            .or_else(|| only(of.clone().filter(|c| c.name == source.name)))
            .or_else(|| only(of.filter(|c| Path::new(&c.pack).starts_with(name) || c.path.ends_with(name))));
    }
    match app.captures.loaded.get(&fingerprint(&insert.preset, insert.state.as_ref()?.as_ref())) {
        // (the other one need not be in the folder that is listed)
        Some(files) => of.clone().find(|c| files.len() == 1 && files.contains(&c.path)),
        None => only(of.filter(|c| c.name == insert.preset)),
    }
}

/// The one there is: of two with the same name, nothing tells which it is.
fn only<'a>(mut found: impl Iterator<Item = &'a Capture>) -> Option<&'a Capture> {
    found.next().filter(|_| found.next().is_none())
}

/// Previous and Next, from the one that plays: the captures to go to, nearest first.
fn browse_buttons<'a>(ui: &mut Ui, shown: &[&'a Capture], playing: Option<&Capture>) -> Vec<&'a Capture> {
    let place = playing.and_then(|p| shown.iter().position(|c| c.path == p.path));
    let playable = |c: &&'a Capture| c.error.is_none();
    // From one that isn't in the list, both go to its start.
    let next: Vec<_> = shown[place.map_or(0, |at| at + 1)..].iter().copied().filter(playable).collect();
    let previous = place.map_or_else(|| next.clone(), |at| shown[..at].iter().rev().copied().filter(playable).collect());
    let mut chosen = Vec::new();
    for (label, to) in [("Previous Capture", previous), ("Next Capture", next)] {
        if ui.add_enabled(!to.is_empty(), egui::Button::new(text(label))).clicked() {
            chosen = to;
        }
    }
    chosen
}

fn search_field(app: &mut SoundApp, ui: &mut Ui, at: (TrackId, usize)) {
    let label = ui.label(text("Search"));
    let search = app.captures.search.entry(at).or_default();
    ui.add(egui::TextEdit::singleline(search).desired_width(120.0)).labelled_by(label.id);
}

/// The [`list`] of the window `at`, scrolled to the one that plays when that is another than before.
fn list_in_view<'a>(app: &mut SoundApp, ui: &mut Ui, at: (TrackId, usize), shown: &[&'a Capture], playing: Option<&Capture>) -> Option<&'a Capture> {
    let now = playing.map(|p| &p.path).filter(|path| shown.iter().any(|c| c.path == **path));
    let bring = now.is_some() && now != app.captures.in_view.get(&at);
    let clicked = list(ui, shown, playing, bring);
    if bring && let Some(path) = now {
        app.captures.in_view.insert(at, path.clone());
    }
    clicked
}

/// The captures by type and pack: the one that is clicked. `bring` scrolls to the one that plays.
fn list<'a>(ui: &mut Ui, shown: &[&'a Capture], playing: Option<&Capture>, bring: bool) -> Option<&'a Capture> {
    if shown.is_empty() {
        ui.label(egui::RichText::new(text("No captures found")).color(Tokens::current().text_dim));
        return None;
    }
    // The part of a long list that holds the one that plays.
    let at = playing.and_then(|p| shown.iter().position(|c| c.path == p.path)).unwrap_or(0);
    let drawn = shown.chunks(MOST_SHOWN).nth(at / MOST_SHOWN).unwrap_or_default();
    let mut chosen = None;
    egui::ScrollArea::vertical().max_height(LIST_HEIGHT).min_scrolled_height(LIST_HEIGHT).auto_shrink([false, true]).show(ui, |ui| {
        let (mut kind, mut pack) = ("", None);
        for c in drawn {
            if kind != c.kind {
                (kind, pack) = (&c.kind, None);
                ui.label(egui::RichText::new(text(kind)).font(bold(12.0)));
            }
            if pack != Some(&c.pack) {
                pack = Some(&c.pack);
                if !c.pack.is_empty() {
                    ui.label(egui::RichText::new(&c.pack).color(Tokens::current().text_dim));
                }
            }
            ui.horizontal(|ui| {
                ui.add_space(12.0);
                let selected = playing.is_some_and(|p| p.path == c.path);
                let row = ui.add_enabled(c.error.is_none(), egui::Button::selectable(selected, &c.name));
                let row = match (&c.error, &c.gear) {
                    (Some(why), _) => row.on_disabled_hover_text(error_text(why)),
                    (None, Some(gear)) => row.on_hover_text(gear),
                    (None, None) => row,
                };
                // The packs' own lines are not read out with a row, and many packs hold a file of the same name.
                if !c.pack.is_empty() {
                    row.ctx.accesskit_node_builder(row.id, |node| node.set_description(c.pack.as_str()));
                }
                if row.gained_focus() || (bring && selected) {
                    row.scroll_to_me(None);
                }
                if row.clicked() {
                    chosen = Some(*c);
                }
            });
        }
        if let Some(more) = shown.len().checked_sub(drawn.len()).filter(|more| *more > 0) {
            ui.label(crate::localized_format!("{n} more: search to find them", n = more));
        }
    });
    chosen
}

/// What is fixed in `capture`, in words, what matters most first.
pub(super) fn facts(app: &mut SoundApp, ui: &Ui, capture: &Capture) -> Vec<String> {
    let Some(d) = app.captures.details(ui.ctx(), &capture.path) else { return Vec::new() };
    let number = |x: f64, digits: usize| {
        let decimal = craft_ui::runtime::env::Env::of(ui).units().reader(None).decimal_separator();
        format!("{x:.digits$}").replace('.', decimal.encode_utf8(&mut [0; 4]))
    };
    let mut facts = Vec::new();
    if let (Some(ms), Some(repeats)) = (d.echo_ms, d.repeats) {
        facts.push(crate::localized_format!("Echo {ms} ms, repeats: {n}", ms = number(ms, 0), n = repeats));
    } else if let Some(seconds) = d.rings_seconds {
        facts.push(if seconds < 1.0 {
            crate::localized_format!("Rings {ms} ms", ms = number(seconds * 1000.0, 0))
        } else {
            crate::localized_format!("Rings {seconds} s", seconds = number(seconds, 1))
        });
    }
    facts.extend(d.gear);
    facts.extend(d.tone.map(|tone| crate::localized_format!("Tone: {tone}", tone = tone)));
    facts.extend(d.made_by.map(|name| crate::localized_format!("Made by {name}", name = name)));
    facts.push(crate::localized_format!("Recorded at {khz} kHz", khz = number(f64::from(d.sample_rate) / 1000.0, 1)));
    facts
}

/// Says what no knob changes in the capture that plays.
fn facts_row(app: &mut SoundApp, ui: &mut Ui, playing: &Capture) {
    let facts = facts(app, ui, playing);
    if !facts.is_empty() {
        ui.label(crate::localized_format!("Fixed in the capture: {facts}", facts = facts.join(" · ")));
    }
}

/// Sets what the capture that plays is of, or its whole pack.
fn type_row(app: &mut SoundApp, ui: &mut Ui, folder: &str, playing: &Capture) {
    let (mut chosen, mut color, mut speakers) = (None, None, None);
    ui.horizontal_wrapped(|ui| {
        let label = ui.label(text("Type"));
        let combo = egui::ComboBox::from_id_salt("capture_type").selected_text(text(&playing.kind)).show_ui(ui, |ui| {
            if ui.selectable_label(false, text("Go by the File")).clicked() {
                chosen = Some(None);
            }
            for kind in TYPES {
                if ui.selectable_label(playing.kind == kind, text(kind)).clicked() {
                    chosen = Some(Some(kind.to_string()));
                }
            }
        });
        combo.response.labelled_by(label.id);
        let own = ui.label(text("Own type"));
        let field = egui::TextEdit::singleline(&mut app.captures.own_type).desired_width(90.0).char_limit(MAX_TYPE_CHARS);
        let field = ui.add(field).labelled_by(own.id);
        let entered = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        let typed = !app.captures.own_type.trim().is_empty();
        if (ui.add_enabled(typed, egui::Button::new(text("Set Type"))).clicked() || entered) && typed {
            chosen = Some(Some(app.captures.own_type.clone()));
        }
        if !playing.pack.is_empty() {
            ui.checkbox(&mut app.captures.whole_pack, text("Whole pack"));
        }
        color = color_menu(ui);
        if has_speakers(&playing.kind) {
            speakers = speakers_box(ui, playing.speakers);
        }
    });
    let whole = app.captures.whole_pack && !playing.pack.is_empty();
    let path = if whole { playing.path.parent().unwrap_or(&playing.path) } else { &playing.path }.to_string_lossy();
    if let Some(kind) = chosen
        && app.run("mix.capture_type", json!({"folder": folder, "path": path, "type": kind})).is_ok()
    {
        app.captures.read_again(ui.ctx());
        // (kept when it can't be set, to try again)
        if kind.as_ref() == Some(&app.captures.own_type) {
            app.captures.own_type.clear();
        }
        let kind = kind.as_deref().map_or_else(|| text("Go by the File"), text);
        app.ui.say(crate::localized_format!("Type: {kind}", kind = kind));
    }
    if let Some(color) = color
        && app.run("mix.capture_color", json!({"folder": folder, "path": path, "color": color})).is_ok()
    {
        app.captures.read_again(ui.ctx());
        app.ui.say(crate::localized_format!("Color: {color}", color = text(color.unwrap_or("Color of Its Type"))));
    }
    if let Some(speakers) = speakers
        && app.run("mix.capture_speakers", json!({"folder": folder, "path": path, "speakers": speakers})).is_ok()
    {
        app.captures.read_again(ui.ctx());
        app.ui.say(crate::localized_format!("Speakers: {speakers}", speakers = speakers.unwrap_or_else(|| text("Go by the Name"))));
    }
}

/// Whether a capture of type `kind` is of speakers, alone or in an amp.
pub(super) fn has_speakers(kind: &str) -> bool {
    matches!(kind, "Speaker Cabinet" | "Amp with Speaker")
}

/// Which speakers a cabinet has, for its picture on the Pedalboard. `Some(None)` goes by its names.
fn speakers_box(ui: &mut Ui, now: Option<&'static str>) -> Option<Option<&'static str>> {
    let mut chosen = None;
    let label = ui.label(text("Speakers"));
    let combo = egui::ComboBox::from_id_salt("capture_speakers").width(80.0).selected_text(now.unwrap_or("–")).show_ui(ui, |ui| {
        if ui.selectable_label(false, text("Go by the Name")).clicked() {
            chosen = Some(None);
        }
        for speakers in SPEAKERS {
            if ui.selectable_label(now == Some(speakers), speakers).clicked() {
                chosen = Some(Some(speakers));
            }
        }
    });
    combo.response.labelled_by(label.id);
    chosen
}

/// The colours a capture can be drawn in on the Pedalboard, by name. `Some(None)` is the one of its type.
fn color_menu(ui: &mut Ui) -> Option<Option<&'static str>> {
    let mut chosen = None;
    ui.menu_button(text("Color"), |ui| {
        if ui.button(text("Color of Its Type")).clicked() {
            chosen = Some(None);
        }
        for (name, [r, g, b]) in COLORS {
            let swatch = egui::RichText::new("⏺ ").color(egui::Color32::from_rgb(r, g, b));
            if ui.button((swatch, text(name))).clicked() {
                chosen = Some(Some(name));
            }
        }
    });
    chosen
}

/// The capture that `slot` plays, from the folder of its plugin, when that was read.
pub(super) fn known(app: &mut SoundApp, ctx: &egui::Context, tid: TrackId, slot: usize, plugin: &str) -> Option<Capture> {
    // The Pedalboard adds from the one folder of captures; the IR Reverb may have one of its own.
    let folders = [app.ui.capture_folder.clone(), folder(app, plugin)];
    folders.iter().filter(|f| !f.is_empty()).find_map(|f| {
        let all = app.captures.library(ctx, f)?.ok()?;
        playing(app, tid, slot, &all.captures).cloned()
    })
}

/// Plays the first of `ahead` that loads. The status line says which were passed over.
fn go(app: &mut SoundApp, at: (TrackId, usize), folder: &str, ahead: &[&Capture]) {
    let mut skipped = Vec::new();
    for c in ahead {
        match load(app, at, folder, c) {
            Ok(()) => return super::impulse_window::say_skipped(app, &skipped),
            Err(why) => skipped.push(why),
        }
    }
}

/// Has the effect in `at`, which plays captures of its kind, play `c` from the Pedalboard's folder, or says why not.
pub(super) fn swap(app: &mut SoundApp, at: (TrackId, usize), c: &Capture) -> Result<(), String> {
    let folder = folder(app, soundcraft_dsp::plugins::captured_amp::INFO.id);
    load(app, at, &folder, c)
}

/// Loads `c`, or says why not. A response is only tried, as with Previous and Next Response.
fn load(app: &mut SoundApp, at: (TrackId, usize), folder: &str, c: &Capture) -> Result<(), String> {
    let path = c.path.to_string_lossy();
    if c.plugin == REVERB {
        app.run("mix.impulse_step", json!({"track": at.0.0, "slot": at.1, "folder": folder, "path": path})).map(|_| ())
    } else if super::plugins::load_preset_file(app, at.0, at.1, &path) {
        Ok(())
    } else {
        Err(app.ui.status.clone())
    }
}

/// Remembers that the amp in `slot` came from `file`, however it was loaded.
pub(super) fn note_loaded(app: &mut SoundApp, (tid, slot): (TrackId, usize), file: &str) {
    let insert = app.engine.session().track(tid).and_then(|t| t.mixer.inserts.get(slot)?.as_ref());
    if let Some(amp) = insert.and_then(|insert| Some(fingerprint(&insert.preset, insert.state.as_ref()?.as_ref()))) {
        app.captures.loaded.entry(amp).or_default().insert(file.into());
    }
}

/// Whether `plugin` plays what a folder of captures holds.
pub(super) fn plays_captures(plugin: &str) -> bool {
    plugin == REVERB || soundcraft_dsp::keeps_file(plugin)
}

fn is_zip(path: &Path) -> bool {
    path.extension().is_some_and(|x| x.eq_ignore_ascii_case("zip"))
}

/// Puts the pack or file at `path` into `folder`, on a thread of its own: a large pack takes a while. [`added`] says how
/// it went.
fn add(app: &mut SoundApp, ctx: &egui::Context, folder: &str, path: &Path) {
    let path = match crate::dialogs::unicode(path) {
        Ok(path) => path,
        Err(e) => return app.ui.say(error_text(&e.to_string())),
    };
    if app.captures.adding.is_some() {
        return app.ui.say(text("Other captures are still being added: try again when that is done").to_string());
    }
    // (a dropped file is no press or key, but says who is here as well)
    app.captures.read_for(agent());
    let slot = Arc::new(OnceLock::new());
    app.captures.adding = Some(Arc::clone(&slot));
    let (folder, path, repaint) = (PathBuf::from(folder), PathBuf::from(path), ctx.clone());
    in_background("capture-add", &file_access::current(), move || {
        let _ = slot.set(add_file(&folder, &path).map_err(|e| e.to_string()));
        repaint.request_repaint();
    });
    app.ui.say(text("Adding captures…").to_string());
}

/// Says how adding went, once it is done, and reads the folders again. Called in every frame, as the window it began in
/// may be closed by then.
pub(crate) fn added(app: &mut SoundApp, ctx: &egui::Context) {
    let Some(done) = app.captures.adding.as_ref().and_then(|slot| slot.get().cloned()) else { return };
    app.captures.adding = None;
    app.captures.follow(ctx);
    app.captures.read_again(ctx);
    let done = match done {
        Ok(done) => done,
        Err(why) => return app.ui.say(error_text(&why)),
    };
    let count = |of: &str| done[of].as_array().map_or(0, Vec::len);
    app.ui.say(match count("skipped") {
        0 => crate::localized_format!("Added captures: {n}", n = count("added")),
        skipped => crate::localized_format!("Added captures: {n}, skipped: {skipped}", n = count("added"), skipped = skipped),
    });
}

/// Whether the effect in `slot` has a use for a file dropped on its window.
pub(crate) fn takes(app: &SoundApp, tid: TrackId, slot: usize, path: &Path) -> bool {
    let insert = app.engine.session().track(tid).and_then(|t| t.mixer.inserts.get(slot)?.as_ref());
    insert.is_some_and(|insert| {
        is_zip(path)
            || if insert.plugin == REVERB {
                crate::sampler_window::is_audio_name(path)
            } else {
                path.extension().is_some_and(|x| x.eq_ignore_ascii_case("nam"))
            }
    })
}

/// Plays a file dropped on the window of the effect in `slot`, or adds a dropped pack to its folder. A refusal goes to
/// the status line.
pub(crate) fn dropped(app: &mut SoundApp, ctx: &egui::Context, tid: TrackId, slot: usize, path: &Path) {
    let plugin = app.engine.session().track(tid).and_then(|t| Some(t.mixer.inserts.get(slot)?.as_ref()?.plugin.clone())).unwrap_or_default();
    if is_zip(path) {
        let folder = folder(app, &plugin);
        if folder.is_empty() {
            return app.ui.say(text("Choose a folder for the captures you download").to_string());
        }
        return add(app, ctx, &folder, path);
    }
    match crate::dialogs::unicode(path) {
        Ok(path) if plugin == REVERB => {
            let _ = app.run("mix.impulse_load", json!({"track": tid.0, "slot": slot, "path": path}));
        }
        Ok(path) => {
            super::plugins::load_preset_file(app, tid, slot, path);
        }
        Err(e) => app.ui.say(error_text(&e.to_string())),
    }
}
