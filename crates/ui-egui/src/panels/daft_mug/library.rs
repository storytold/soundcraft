//! The presets of a pad and the kits, in the folder that the Daft Mug plug-in keeps them in, so that both find the same ones; and
//! the folder of its impulse responses.

use super::style::{self, DIM, INK, Look};
use super::word as tr;
use super::{Cx, View, choose, choose_folder, pad_command, said};
use crate::SoundApp;
use egui::{Rect, Ui, vec2};
use serde_json::json;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Pad,
    Kit,
}

impl Kind {
    fn ending(self) -> &'static str {
        if self == Kind::Pad { "dmpad" } else { "dmkit" }
    }

    fn folder(self) -> Option<PathBuf> {
        Some(home()?.join("Presets").join(if self == Kind::Pad { "Pads" } else { "Kits" }))
    }
}

/// Where the plug-in keeps its files.
fn home() -> Option<PathBuf> {
    let set = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    let base = if cfg!(windows) {
        set("APPDATA")?
    } else if cfg!(target_os = "macos") {
        set("HOME")?.join("Library")
    } else {
        set("XDG_CONFIG_HOME").or_else(|| Some(set("HOME")?.join(".config")))?
    };
    Some(base.join("DaftMug"))
}

struct Entry {
    name: String,
    category: String,
    path: PathBuf,
}

/// A preset about to be written.
struct Ask {
    kind: Kind,
    name: String,
    category: String,
    /// The pad's sample goes with its settings.
    sample: bool,
}

#[derive(Default)]
pub(super) struct Library {
    /// What was there when it was last looked at, and when.
    pads: Option<(f64, Vec<Entry>)>,
    kits: Option<(f64, Vec<Entry>)>,
    responses: Option<(f64, Vec<PathBuf>)>,
    ask: Option<Ask>,
    delete: Option<PathBuf>,
}

fn files(folder: &Path, endings: &[&str]) -> Vec<PathBuf> {
    let fits = |p: &Path| p.extension().and_then(|e| e.to_str()).is_some_and(|e| endings.iter().any(|x| x.eq_ignore_ascii_case(e)));
    let mut all: Vec<PathBuf> =
        std::fs::read_dir(folder).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_file() && fits(p)).collect();
    all.sort_by_key(|p| p.to_string_lossy().to_lowercase());
    all
}

fn stem(p: &Path) -> String {
    p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

fn list(kind: Kind) -> Vec<Entry> {
    let Some(folder) = kind.folder() else { return Vec::new() };
    let of = |dir: &Path, category: &str| {
        let entry = |path: PathBuf| Entry { name: stem(&path), category: category.to_owned(), path };
        files(dir, &[kind.ending()]).into_iter().map(entry).collect::<Vec<_>>()
    };
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(&folder).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
    dirs.sort();
    let mut all = of(&folder, "");
    for d in dirs {
        let name = d.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        all.extend(of(&d, &name));
    }
    all
}

impl Library {
    fn entries(&mut self, kind: Kind, now: f64) -> &[Entry] {
        let held = if kind == Kind::Pad { &mut self.pads } else { &mut self.kits };
        if held.as_ref().is_none_or(|(at, _)| now - at > 2.0) {
            *held = Some((now, list(kind)));
        }
        held.as_ref().map_or(&[], |(_, l)| l)
    }

    /// The impulse responses there are.
    pub(super) fn responses(&mut self, now: f64) -> &[PathBuf] {
        if self.responses.as_ref().is_none_or(|(at, _)| now - at > 2.0) {
            let all = home().map(|h| files(&h.join("IR"), &["wav", "aif", "aiff", "flac"])).unwrap_or_default();
            self.responses = Some((now, all));
        }
        self.responses.as_ref().map_or(&[], |(_, l)| l)
    }
}

/// Copies an impulse response into the plug-in's folder, where it stays in the list. Where it went.
pub(super) fn keep_response(view: &mut View, from: &str) -> Option<PathBuf> {
    let dir = home()?.join("IR");
    std::fs::create_dir_all(&dir).ok()?;
    let from = Path::new(from);
    let ending = from.extension()?.to_string_lossy().into_owned();
    let name = |n: usize| if n < 2 { format!("{}.{ending}", stem(from)) } else { format!("{} ({n}).{ending}", stem(from)) };
    let to = (1..1000).map(|n| dir.join(name(n))).find(|p| p == from || !p.exists())?;
    if to != from {
        std::fs::copy(from, &to).ok()?;
    }
    view.library.responses = None;
    Some(to)
}

fn open_one(app: &mut SoundApp, cx: &Cx<'_>, kind: Kind, path: &Path) {
    let path = path.to_string_lossy();
    match kind {
        Kind::Pad => {
            pad_command(app, cx, "mix.pad_open", cx.pad, json!({"path": path}));
        }
        Kind::Kit => run_kit(app, cx, "mix.kit_open", json!({"path": path})),
    }
}

fn run_kit(app: &mut SoundApp, cx: &Cx<'_>, id: &str, mut p: serde_json::Value) {
    p["track"] = json!(cx.tid.0);
    match app.run(id, p) {
        Ok(v) => said(app, &v),
        Err(e) => app.ui.say(crate::localization::error_text(&e)),
    }
}

/// A menu of the presets, by category. Gives the one picked.
fn pick(ui: &mut Ui, all: &[Entry]) -> Option<PathBuf> {
    if all.is_empty() {
        ui.weak(tr("(no preset)"));
        return None;
    }
    let mut picked = None;
    let mut rest = all;
    while let Some(first) = rest.first() {
        let n = rest.iter().take_while(|e| e.category == first.category).count();
        let (now, later) = rest.split_at(n);
        let title = if first.category.is_empty() { tr("No category") } else { &first.category };
        ui.menu_button(title, |ui| {
            egui::ScrollArea::vertical().max_height(420.0).show(ui, |ui| {
                for e in now {
                    if ui.button(&e.name).clicked() {
                        picked = Some(e.path.clone());
                    }
                }
            });
        });
        rest = later;
    }
    picked
}

/// What the Presets menu of a pad, or the Kits menu, holds.
pub(super) fn entries(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>, view: &mut View, kind: Kind) {
    let pad = kind == Kind::Pad;
    if ui.button(tr(if pad { "Save This Pad's Settings..." } else { "Save This Kit..." })).clicked() {
        let name = if pad { cx.name(cx.pad).to_owned() } else { String::new() };
        view.library.ask = Some(Ask { kind, name, category: String::new(), sample: false });
        ui.close();
    }
    let all = view.library.entries(kind, app.uptime);
    let mut load = None;
    let mut delete = None;
    ui.menu_button(tr(if pad { "Load into This Pad" } else { "Load a Kit" }), |ui| load = pick(ui, all));
    ui.menu_button(tr("Delete"), |ui| delete = pick(ui, all));
    if let Some(path) = load {
        open_one(app, cx, kind, &path);
        ui.close();
    }
    if delete.is_some() {
        view.library.delete = delete;
        ui.close();
    }
    ui.separator();
    if let Some(folder) = kind.folder()
        && ui.button(tr("Open the Presets Folder")).clicked()
    {
        let _ = std::fs::create_dir_all(&folder);
        ui.ctx().open_url(egui::OpenUrl::new_tab(url_of(&folder)));
        ui.close();
    }
    if ui.button(tr(if pad { "Load a Preset from a File..." } else { "Load a Kit from a File..." })).clicked()
        && let Some(path) = choose(app, if pad { "mix.pad_open" } else { "mix.kit_open" }, &[kind.ending()])
    {
        open_one(app, cx, kind, Path::new(&path));
    }
    if pad {
        return;
    }
    if ui.button(tr("Collect the Kit's Files in a Folder...")).clicked()
        && let Some(folder) = choose_folder(app)
    {
        let name = Path::new(&folder).file_name().map_or_else(|| "Kit".into(), |n| n.to_string_lossy().into_owned());
        run_kit(app, cx, "mix.kit_save", json!({"path": Path::new(&folder).join(format!("{name}.dmkit")), "replace": true}));
    }
    if ui.button(tr("Export All Pads as WAV (24-bit)...")).clicked()
        && let Some(folder) = choose_folder(app)
    {
        run_kit(app, cx, "mix.pad_export", json!({"folder": folder}));
    }
}

/// A folder as an address the system opens.
fn url_of(folder: &Path) -> String {
    let path = folder.to_string_lossy().replace('\\', "/");
    let path: String = path
        .bytes()
        .map(|b| if b.is_ascii_alphanumeric() || b"/:-_.~".contains(&b) { char::from(b).to_string() } else { format!("%{b:02X}") })
        .collect();
    if path.starts_with('/') { format!("file://{path}") } else { format!("file:///{path}") }
}

/// The Kits button of the header.
pub(super) fn kits(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>, view: &mut View, r: Rect) {
    let resp = style::button(ui, r, tr("Kits"), Look::Glass, None, true);
    egui::Popup::menu(&resp).show(|ui| entries(app, ui, cx, view, Kind::Kit));
}

/// The questions the menus lead to, over the page.
pub(super) fn dialogs(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>, view: &mut View, r: Rect) {
    if view.library.ask.is_none() && view.library.delete.is_none() {
        return;
    }
    let id = ui.scope_id().with("daft_ask");
    // Nothing under it takes the pointer.
    ui.interact(r, id.with("veil"), egui::Sense::click());
    ui.painter().rect_filled(r, 0.0, style::black(0.6));
    let card = Rect::from_center_size(r.center(), vec2(430.0, 236.0));
    ui.painter().rect_filled(card, 18.0, egui::Color32::from_rgb(0x1a, 0x0e, 0x36));
    let leave = ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
    if let Some(path) = view.library.delete.clone() {
        let body = style::card(ui.painter(), card, tr("DELETE"));
        let text = crate::localized_format!("Delete “{name}” for good?", name = stem(&path));
        style::fit(ui.painter(), body.with_max_y(body.top() + 60.0), egui::Align::Center, &text, style::font(14.0), INK, 3);
        match answer(ui, body, tr("Delete")) {
            Some(true) => {
                if let Err(e) = std::fs::remove_file(&path) {
                    app.ui.say(e.to_string());
                }
                (view.library.pads, view.library.kits, view.library.delete) = (None, None, None);
            }
            Some(false) => view.library.delete = None,
            None if leave => view.library.delete = None,
            None => {}
        }
        return;
    }
    let Some(mut ask) = view.library.ask.take() else { return };
    let pad = ask.kind == Kind::Pad;
    let body = style::card(ui.painter(), card, tr(if pad { "SAVE A PAD PRESET" } else { "SAVE A KIT" }));
    for (i, (label, text)) in [(tr("Name"), &mut ask.name), (tr("Category (Kicks, Snares...)"), &mut ask.category)].into_iter().enumerate() {
        let row = Rect::from_min_size(body.min + vec2(0.0, i as f32 * 34.0), vec2(body.width(), 28.0));
        style::fit(ui.painter(), row.with_max_x(row.left() + 170.0), egui::Align::Min, label, style::font(13.0), DIM, 1);
        let field = egui::TextEdit::singleline(text).char_limit(60);
        crate::widgets::named_text_field(ui.put(row.with_min_x(row.left() + 176.0), field), label);
    }
    let with = Rect::from_min_size(body.min + vec2(176.0, 70.0), vec2(body.width() - 176.0, 28.0));
    if pad && style::button(ui, with, tr("With its sample"), Look::Glass, Some(ask.sample), true).clicked() {
        ask.sample = !ask.sample;
    }
    match answer(ui, body, tr("Save")) {
        Some(true) if !ask.name.trim().is_empty() => save(app, cx, view, &ask),
        Some(false) => {}
        _ if leave => {}
        _ => view.library.ask = Some(ask),
    }
}

/// The two buttons at the foot of a question.
fn answer(ui: &Ui, body: Rect, yes: &str) -> Option<bool> {
    let key = |x: f32| Rect::from_min_size(egui::pos2(body.right() - x, body.bottom() - 34.0), vec2(120.0, 34.0));
    let yes = style::button(ui, key(250.0), yes, Look::Glass, None, true).clicked();
    let no = style::button(ui, key(120.0), tr("Cancel"), Look::Glass, None, true).clicked();
    (yes || no).then_some(yes)
}

fn save(app: &mut SoundApp, cx: &Cx<'_>, view: &mut View, ask: &Ask) {
    let clean =
        |s: &str| s.trim().chars().map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { ' ' } else { c }).collect::<String>().trim().to_owned();
    let Some(mut folder) = ask.kind.folder() else { return };
    let category = clean(&ask.category);
    if !category.is_empty() {
        folder.push(&category);
    }
    if let Err(e) = std::fs::create_dir_all(&folder) {
        app.ui.say(e.to_string());
        return;
    }
    let path = folder.join(format!("{}.{}", clean(&ask.name), ask.kind.ending()));
    let p = json!({"path": path, "category": category, "replace": true, "sample": ask.sample});
    match ask.kind {
        Kind::Pad => {
            if pad_command(app, cx, "mix.pad_save", cx.pad, p) {
                app.ui.say(crate::localized_format!("Written to {path}", path = path.display()));
            }
        }
        Kind::Kit => run_kit(app, cx, "mix.kit_save", p),
    }
    (view.library.pads, view.library.kits) = (None, None);
}
