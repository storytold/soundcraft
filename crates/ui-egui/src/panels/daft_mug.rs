//! Daft Mug's window, as its author drew it: the 16 pads, the level at the output and the chosen pad's knobs, and the pages that
//! take their place: a pad's editor, its slices, its variants, the options and the terms.
//!
//! Pads are struck with the pointer, take audio files dropped on them and swap when one is dragged
//! onto another. Every change goes through a command (`mix.instrument_param`, `mix.pad_*`,
//! `mix.kit_*`), so it undoes and scripts like any edit. What is only listened to (a slice, a
//! variant, one band alone) goes to the playing instrument and is never in the session: it ends
//! with the page, or with the window ([`settle`]).

mod editor;
mod eq;
mod level;
mod library;
mod pads;
mod pages;
mod sound;
mod style;
mod tools;
mod wave;

use super::{SoundApp, Ui, json};
use egui::{Align2, Color32, Rect, Vec2, pos2, vec2};
use soundcraft_dsp::plugins::daft_mug::{INFO, Live, PADS, live, pad_param};
use soundcraft_mix::pads::Pads;
use soundcraft_model::{Insert, SourceAudio, TrackId};
use std::collections::HashMap;
use std::sync::Arc;
use style::{DIM, INK, Look, tinted};
use word as tr;

/// The room the window's contents take at first, and at least.
pub(super) const SIZE: Vec2 = vec2(1180.0, 790.0);
const LEAST: Vec2 = vec2(900.0, 600.0);
const HEAD: f32 = 112.0;
const STATUS: f32 = 32.0;

/// What takes the place of the pads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Page {
    #[default]
    Pads,
    Editor,
    Slices,
    Variants,
    Options,
    Terms,
}

/// One window, between its frames.
#[derive(Default)]
struct View {
    pad: usize,
    page: Page,
    /// The pad the pointer holds down.
    held: Option<usize>,
    /// A loop that a click began and the next click ends.
    looping: Option<usize>,
    /// How brightly each pad is still lit by its last hit.
    glow: [f32; PADS],
    voices: [u32; PADS],
    notes: u32,
    midi_glow: f32,
    meter: level::Meter,
    use_: Use,
    band: usize,
    slices: tools::Slices,
    variants: tools::Variants,
    wave: wave::Waves,
    library: library::Library,
    /// The pad whose name is typed on it.
    renaming: Option<(usize, String, bool)>,
    normalize: bool,
    /// What the last export or import wrote.
    note: String,
}

/// What the instrument and the app take, read now and then.
#[derive(Default)]
struct Use {
    at: Option<f64>,
    samples: usize,
    process: u64,
}

/// The windows' own state. Not saved.
#[derive(Default)]
pub(crate) struct State {
    views: HashMap<TrackId, View>,
    /// What the playing instruments were told to let hear, and the pass that wanted it.
    heard: Vec<(TrackId, u64)>,
    /// Where files dropped from outside load: a pad of a window, and how far to the front that is drawn.
    pub(crate) targets: Vec<(Rect, TrackId, usize, usize)>,
}

/// What everything in one window draws from.
struct Cx<'a> {
    tid: TrackId,
    ins: &'a Insert,
    pads: Pads,
    pad: usize,
    live: Option<Arc<Live>>,
    audio: Option<Arc<SourceAudio>>,
}

impl Cx<'_> {
    fn value(&self, pad: usize, what: &str) -> f32 {
        pad_param(pad, what).map_or(0.0, |p| self.ins.params.get(p.id).copied().unwrap_or(p.default))
    }

    /// The chosen pad's.
    fn v(&self, what: &str) -> f32 {
        self.value(self.pad, what)
    }

    fn shared(&self, id: &str) -> f32 {
        let default = INFO.param(id).map_or(0.0, |p| p.default);
        self.ins.params.get(id).copied().unwrap_or(default)
    }

    fn tint(&self, pad: usize) -> Color32 {
        tinted(self.pads.colour(pad))
    }

    fn loaded(&self, pad: usize) -> bool {
        self.pads.get(pad).is_some_and(|p| p.source.is_some())
    }

    /// The pad has a sample whose file is not there.
    fn missing(&self, app: &SoundApp, pad: usize) -> bool {
        self.pads.get(pad).and_then(|p| p.source).is_some_and(|s| app.engine.session().pool.get(s).is_none())
    }

    fn name(&self, pad: usize) -> &str {
        self.pads.get(pad).map_or("", |p| p.name.as_str())
    }

    /// The params of a pad command.
    fn at(&self, pad: usize) -> serde_json::Value {
        json!({"track": self.tid.0, "pad": pad + 1})
    }
}

/// Sets one of the chosen pad's parameters, as an undo step of its own.
/// `text` in the interface's language, but for the names the plug-in has the same in every one.
fn word(text: &str) -> &str {
    match text {
        "Pitch" | "Delay" | "DELAY" | "MIDI Learn" | "Gate" | "Retrigger" | "Loop" => text,
        "One Shot" => "One-shot",
        _ => crate::localization::text(text),
    }
}

fn set(app: &mut SoundApp, cx: &Cx<'_>, what: &str, value: f32) {
    if let Some(p) = pad_param(cx.pad, what) {
        let _ = app.run("mix.instrument_param", json!({"track": cx.tid.0, "param": p.id, "value": value}));
    }
}

/// A command on a pad with more to it than the pad. What went wrong is said on the status line by the command.
fn pad_command(app: &mut SoundApp, cx: &Cx<'_>, id: &str, pad: usize, more: serde_json::Value) -> bool {
    let mut p = cx.at(pad);
    if let (Some(p), Some(more)) = (p.as_object_mut(), more.as_object()) {
        p.extend(more.iter().map(|(k, v)| (k.clone(), v.clone())));
    }
    match app.run(id, p) {
        Ok(_) => true,
        Err(e) => {
            app.ui.say(crate::localization::error_text(&e));
            false
        }
    }
}

/// The window's contents.
pub(super) fn show(app: &mut SoundApp, ui: &mut Ui, tid: TrackId, ins: &Insert) {
    let mut view = app.daft_mug.views.remove(&tid).unwrap_or_default();
    let pads = Pads::read(ins);
    let s = app.engine.session();
    let audio = pads.get(view.pad).and_then(|p| s.pool.get(p.source?)).cloned();
    let cx = Cx { tid, ins, pads, pad: view.pad, live: live(tid.0), audio };
    egui::ScrollArea::both().auto_shrink(false).show(ui, |ui| {
        let (r, _) = ui.allocate_exact_size(ui.available_size().max(LEAST), egui::Sense::hover());
        style::dress(ui);
        style::background(ui, r);
        listen(&cx, &mut view, ui);
        head(app, ui, &cx, &mut view, r.with_max_y(r.top() + HEAD));
        status(app, ui, &cx, &mut view, r.with_min_y(r.bottom() - STATUS));
        let body = Rect::from_min_max(pos2(r.left(), r.top() + HEAD), pos2(r.right(), r.bottom() - STATUS));
        match view.page {
            Page::Pads => main(app, ui, &cx, &mut view, body),
            Page::Editor => editor::show(app, ui, &cx, &mut view, body),
            Page::Slices => tools::slices(app, ui, &cx, &mut view, body),
            Page::Variants => tools::variants(app, ui, &cx, &mut view, body),
            Page::Options => pages::options(app, ui, &cx, &mut view, body),
            Page::Terms => pages::terms(ui, &mut view, body),
        }
        library::dialogs(app, ui, &cx, &mut view, r);
    });
    learn(app, &cx);
    if let Some(live) = &cx.live {
        live.show_spectrum_of((view.page == Page::Editor).then_some(cx.pad));
        // A dropped note or a level is on show for a moment: keep drawing while the instrument sounds.
        let busy = (0..PADS).any(|p| live.pad(p).0 > 0) || view.glow.iter().any(|g| *g > 0.0) || view.meter.moving();
        if busy || view.midi_glow > 0.0 || live.learning().is_some() {
            ui.ctx().request_repaint();
        } else {
            ui.ctx().request_repaint_after_secs(0.1);
        }
        let pass = ui.ctx().cumulative_pass_nr();
        app.daft_mug.heard.retain(|(t, _)| *t != tid);
        app.daft_mug.heard.push((tid, pass));
    }
    app.daft_mug.views.insert(tid, view);
}

/// Goes to another page. What was only listened to ends.
fn turn_to(cx: &Cx<'_>, view: &mut View, page: Page) {
    if let Some(live) = &cx.live {
        quiet(live);
    }
    (view.held, view.looping) = (None, None);
    view.page = page;
}

/// Ends what was only listened to in windows that are no longer drawn. After every window has been.
pub(crate) fn settle(app: &mut SoundApp, ctx: &egui::Context) {
    let pass = ctx.cumulative_pass_nr();
    let gone: Vec<TrackId> = app.daft_mug.heard.iter().filter(|(_, p)| p + 2 < pass).map(|(t, _)| *t).collect();
    app.daft_mug.heard.retain(|(t, _)| !gone.contains(t));
    for t in gone {
        if let Some(live) = live(t.0) {
            quiet(&live);
        }
        if let Some(v) = app.daft_mug.views.get_mut(&t) {
            (v.held, v.looping) = (None, None);
        }
    }
}

/// The instrument plays what is set, and nothing else.
fn quiet(live: &Live) {
    for pad in 0..PADS {
        live.preview_region(pad, None);
        live.preview_variant(pad, None);
        live.solo_band(pad, None);
    }
    live.show_spectrum_of(None);
    live.learn(None);
}

/// Takes in what the instrument plays.
fn listen(cx: &Cx<'_>, view: &mut View, ui: &Ui) {
    let fade = ui.input(|i| i.stable_dt).min(0.1);
    let Some(live) = &cx.live else {
        view.glow = [0.0; PADS];
        view.meter = level::Meter::default();
        return;
    };
    for (pad, (glow, before)) in view.glow.iter_mut().zip(&mut view.voices).enumerate() {
        let (now, _) = live.pad(pad);
        *glow = if now > *before { 1.0 } else { (*glow - fade * 2.2).max(0.0) };
        *before = now;
    }
    let notes = live.notes();
    view.midi_glow = if notes != view.notes { 1.0 } else { (view.midi_glow - fade * 2.4).max(0.0) };
    view.notes = notes;
    view.meter.take(live, fade);
}

/// Gives a pad the note that was played for it.
fn learn(app: &mut SoundApp, cx: &Cx<'_>) {
    let Some((pad, note)) = cx.live.as_ref().and_then(|l| l.take_learned()) else { return };
    if let Some(p) = pad_param(pad, "note") {
        let _ = app.run("mix.instrument_param", json!({"track": cx.tid.0, "param": p.id, "value": note}));
        app.ui.say(crate::localized_format!("Pad {pad} plays on {note}", pad = pad + 1, note = soundcraft_midi::note_name(note)));
    }
}

/// The logo, which opens the terms, undo and redo, the kits, the options and the light of the notes that come in.
fn head(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>, view: &mut View, r: Rect) {
    let at = style::logo(ui, Rect::from_min_max(r.min + vec2(14.0, 4.0), pos2(r.left() + 314.0, r.bottom() - 4.0)));
    let logo = ui.interact(at, ui.scope_id().with("daft_logo"), egui::Sense::click());
    logo.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tr("Terms of Use")));
    crate::widgets::show_focus(ui.painter(), at, &logo);
    if logo.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
        turn_to(cx, view, Page::Terms);
    }
    ui.painter().text(pos2(at.right() + 18.0, r.center().y), Align2::LEFT_CENTER, tr("16-pad sampler"), style::font(13.0), DIM);
    let key = |right: f32| Rect::from_min_max(pos2(r.right() - right - 100.0, r.top() + 38.0), pos2(r.right() - right, r.top() + 74.0));
    for (right, name, command, what) in [
        (452.0, "Undo", "edit.undo", app.engine.undo_label().map(str::to_owned)),
        (342.0, "Redo", "edit.redo", app.engine.redo_label().map(str::to_owned)),
    ] {
        let resp = style::button(ui, key(right), tr(name), Look::Glass, None, what.is_some());
        let tip = what.map_or_else(|| tr("Nothing here").to_owned(), |w| format!("{} : {}", tr(name), tr(&w)));
        if resp.on_hover_text(tip).clicked() {
            let _ = app.run(command, json!({}));
        }
    }
    library::kits(app, ui, cx, view, key(232.0));
    if style::button(ui, key(122.0), tr("Options"), Look::Glass, Some(view.page == Page::Options), true).clicked() {
        turn_to(cx, view, if view.page == Page::Options { Page::Pads } else { Page::Options });
    }
    let badge = Rect::from_min_max(pos2(r.right() - 100.0, r.top() + 38.0), pos2(r.right() - 10.0, r.top() + 74.0));
    let p = ui.painter();
    style::glass(p, badge, 10.0, style::GREEN, 0.10 + 0.9 * view.midi_glow, 1.0 + 0.4 * view.midi_glow);
    p.text(badge.center(), Align2::CENTER_CENTER, "MIDI IN", style::strong(12.0), INK);
}

/// What sounds, which pad is chosen, and what all of it takes.
fn status(app: &SoundApp, ui: &Ui, cx: &Cx<'_>, view: &mut View, r: Rect) {
    let now = app.uptime;
    if view.use_.at.is_none_or(|t| now - t >= 2.0) {
        let session = app.engine.session();
        let mut ids: Vec<_> = cx.pads.0.iter().flat_map(|p| [p.source, p.original, p.response]).flatten().collect();
        ids.sort_unstable_by_key(|s| s.0);
        ids.dedup();
        let bytes = |s: &SourceAudio| s.buffer.channels.iter().map(|c| c.len() * 4).sum::<usize>();
        view.use_ = Use {
            at: Some(now),
            samples: ids.into_iter().filter_map(|s| session.pool.get(s)).map(|a| bytes(a)).sum(),
            process: soundcraft_mix::process_memory().unwrap_or(0),
        };
    }
    let p = ui.painter();
    p.rect_filled(r, 0.0, style::black(0.45));
    let voices: u32 = cx.live.as_ref().map_or(0, |l| (0..PADS).map(|i| l.pad(i).0).sum());
    let most = cx.shared("global_maxvoices").round();
    let (first, last) = (soundcraft_midi::note_name(36), soundcraft_midi::note_name(51));
    let left = [
        crate::localized_format!("Voices: {n} / {most}", n = voices, most = most),
        crate::localized_format!("Pad chosen: {n}", n = cx.pad + 1),
        crate::localized_format!("MIDI notes {first} → {last} by default", first = first, last = last),
    ];
    let ink = DIM.lerp_to_gamma(Color32::WHITE, 0.2);
    p.text(pos2(r.left() + 24.0, r.center().y), Align2::LEFT_CENTER, left.join("     ·     "), style::font(12.0), ink);
    let size = |bytes: f64| format!("{:.1} {}", bytes / 1_048_576.0, tr("MB"));
    let cpu = app.player().map_or(0.0, |p| p.audio_load().average * 100.0);
    let right = [
        crate::localized_format!("Audio CPU: {n} %", n = cpu.round()),
        crate::localized_format!("Samples: {size}", size = size(view.use_.samples as f64)),
        crate::localized_format!("Memory: {size}", size = size(view.use_.process as f64)),
    ];
    p.text(pos2(r.right() - 18.0, r.center().y), Align2::RIGHT_CENTER, right.join("     ·     "), style::font(12.0), ink);
}

/// The level, the pads and the chosen pad.
fn main(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>, view: &mut View, r: Rect) {
    let area = r.shrink2(vec2(20.0, 8.0));
    let side = area.with_min_x(area.right() - (area.width() / 3.0).clamp(330.0, 420.0));
    let meter = area.with_max_x(area.left() + 92.0);
    level::meter(ui, view, meter);
    let grid = Rect::from_min_max(pos2(meter.right() + 18.0, area.top()), pos2(side.left() - 18.0, area.bottom()));
    pads::grid(app, ui, cx, view, grid);
    chosen(app, ui, cx, view, side);
}

/// The chosen pad on its metal: its name, its sample and its knobs.
fn chosen(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>, view: &mut View, r: Rect) {
    style::metal(ui, r, 10.0, 4.5);
    let r = r.shrink2(vec2(20.0, 18.0));
    let row = |y: f32, h: f32| Rect::from_min_size(r.min + vec2(0.0, y), vec2(r.width(), h));
    let name = cx.name(cx.pad);
    let title = if name.is_empty() { format!("Pad {:02}", cx.pad + 1) } else { format!("Pad {:02}  ·  {name}", cx.pad + 1) };
    style::fit(ui.painter(), row(0.0, 30.0), egui::Align::Min, &title, style::strong(22.0), INK, 1);
    let file = cx.pads.get(cx.pad).and_then(|p| app.engine.session().source(p.original.or(p.source)?)).map(|s| s.name.clone());
    let info = match file {
        Some(name) if cx.missing(app, cx.pad) => crate::localized_format!("Error: file not found ({name})", name = name),
        Some(name) => name,
        None => tr("No sample: drop a file on the pad, or use its folder").to_owned(),
    };
    style::fit(ui.painter(), row(30.0, 20.0), egui::Align::Min, &info, style::font(13.0), DIM, 1);
    wave::overview(app, ui, cx, view, row(58.0, 110.0));
    sound::knobs(app, ui, cx, row(178.0, 232.0));
    if style::button(ui, row(420.0, 38.0), tr("Edit This Pad"), Look::Metal, None, true).clicked() {
        turn_to(cx, view, Page::Editor);
    }
}

/// A file the person chooses to open.
fn choose(app: &SoundApp, id: &str, endings: &[&str]) -> Option<String> {
    app.services.pick_open.as_ref().and_then(|pick| pick(id, endings)).map(|p| p.to_string_lossy().into_owned())
}

/// A file the person chooses to write, with this ending. The chooser has asked before one is replaced.
fn choose_new(app: &SoundApp, title: &str, name: &str, ending: &str) -> Option<String> {
    let name: String = name.chars().map(|c| if c.is_alphanumeric() || " -_".contains(c) { c } else { '_' }).collect();
    let picked = app.services.pick_save.as_ref().and_then(|pick| pick(title, std::path::Path::new(&format!("{name}.{ending}"))))?;
    let picked = if picked.extension().is_none() { picked.with_extension(ending) } else { picked };
    Some(picked.to_string_lossy().into_owned())
}

fn choose_folder(app: &SoundApp) -> Option<String> {
    app.services.pick_folder.as_ref().and_then(|pick| pick(std::path::Path::new(""))).map(|p| p.to_string_lossy().into_owned())
}

/// Says what a command on files did.
fn said(app: &mut SoundApp, v: &serde_json::Value) {
    let names = |key: &str| v[key].as_array().map(|a| a.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join(", ")).unwrap_or_default();
    let (missing, files) = (names("missing"), names("files"));
    if !missing.is_empty() {
        app.ui.say(crate::localized_format!("Samples not found: {names}", names = missing));
    } else if !files.is_empty() {
        app.ui.say(crate::localized_format!("Written to {path}", path = files));
    } else if let Some(path) = v["path"].as_str() {
        app.ui.say(crate::localized_format!("Written to {path}", path = path));
    }
}

impl SoundApp {
    /// The pad a file dropped at `pos` loads into, and how far to the front it is drawn.
    pub(crate) fn drop_pad_in_front(&self, pos: Option<egui::Pos2>) -> Option<(TrackId, usize, usize)> {
        let at = pos?;
        let under = self.daft_mug.targets.iter().filter(|(r, ..)| r.contains(at));
        under.max_by_key(|(.., front)| *front).map(|(_, t, pad, front)| (*t, *pad, *front))
    }

    /// The first pad with nothing in it, when the track's instrument is a Daft Mug.
    pub(crate) fn free_pad(&self, track: TrackId) -> Option<usize> {
        let ins = self.engine.session().track(track)?.instrument.as_ref().filter(|i| soundcraft_mix::pads::has_pads(i))?;
        Some(Pads::read(ins).0.iter().position(|p| p.source.is_none()).unwrap_or(0))
    }

    /// Loads files into a pad and the ones after it, as one undo step.
    pub(crate) fn load_pads(&mut self, track: TrackId, pad: usize, paths: &[String]) {
        match self.run("mix.pad_load", json!({"track": track.0, "pad": pad + 1, "paths": paths})) {
            Ok(_) => {
                self.show_plugin_window((track, soundcraft_mix::INSTRUMENT_SLOT), false);
                if let Some(v) = self.daft_mug.views.get_mut(&track) {
                    v.pad = pad;
                }
            }
            Err(e) => self.ui.say(crate::localization::error_text(&e)),
        }
    }
}
