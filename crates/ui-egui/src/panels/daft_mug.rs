//! Daft Mug's window: the 16 pads, the level at the output, and the settings of the chosen pad.
//!
//! Pads are struck with the pointer, take audio files dropped on them and swap when one is dragged
//! onto another. Every change goes through a command (`mix.instrument_param`, `mix.pad_*`,
//! `mix.kit_*`), so it undoes and scripts like any edit. What is only listened to (a slice, a
//! variant, one band alone) goes to the playing instrument and is never in the session: it ends
//! with the window ([`settle`]).

mod pads;
mod sound;
mod style;
mod tools;
mod wave;

use super::{SoundApp, Tokens, Ui, json};
use crate::localization::text as tr;
use egui::{Color32, Rect, Vec2, pos2, vec2};
use soundcraft_dsp::plugins::daft_mug::{INFO, Live, PADS, live, pad_param};
use soundcraft_mix::pads::Pads;
use soundcraft_model::{Insert, SourceAudio, TrackId};
use std::collections::HashMap;
use std::sync::Arc;
use style::{CYAN, DIM, INK, tinted};

/// The room the window's contents take.
pub(super) const SIZE: Vec2 = vec2(1068.0, 636.0);
const HEAD: f32 = 60.0;
const GRID: f32 = 548.0;
const LEVELS: f32 = 40.0;

/// What the right side shows of the pad.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Tab {
    #[default]
    Sound,
    Envelope,
    Eq,
    Effects,
    Reverb,
    Slices,
    Variants,
}

const TABS: [(Tab, &str); 7] = [
    (Tab::Sound, "Sound"),
    (Tab::Envelope, "Envelope"),
    (Tab::Eq, "EQ"),
    (Tab::Effects, "Effects"),
    (Tab::Reverb, "Reverb"),
    (Tab::Slices, "Slices"),
    (Tab::Variants, "Variants"),
];

/// One window, between its frames.
#[derive(Default)]
struct View {
    pad: usize,
    tab: Tab,
    /// The pad the pointer holds down.
    held: Option<usize>,
    /// A loop that a click began and the next click ends.
    looping: Option<usize>,
    /// How brightly each pad is still lit by its last hit.
    glow: [f32; PADS],
    voices: [u32; PADS],
    notes: u32,
    midi_glow: f32,
    peaks: [f32; 2],
    clipped: bool,
    band: usize,
    slices: tools::Slices,
    variants: tools::Variants,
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

    /// The params of a pad command.
    fn at(&self, pad: usize) -> serde_json::Value {
        json!({"track": self.tid.0, "pad": pad + 1})
    }
}

/// Sets one of the chosen pad's parameters, as an undo step of its own.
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
    egui::ScrollArea::both().show(ui, |ui| {
        let (r, _) = ui.allocate_exact_size(SIZE, egui::Sense::hover());
        style::dress(ui);
        style::background(ui, r);
        let at = |x: f32, y: f32, w: f32, h: f32| Rect::from_min_size(r.min + vec2(x, y), vec2(w, h));
        listen(&cx, &mut view, ui);
        head(app, ui, &cx, &view, at(0.0, 0.0, SIZE.x, HEAD));
        pads::grid(app, ui, &cx, &mut view, at(12.0, HEAD + 4.0, GRID, GRID));
        levels(ui, &cx, &mut view, at(12.0 + GRID + 8.0, HEAD + 4.0, LEVELS, GRID));
        let left = 12.0 + GRID + 8.0 + LEVELS + 10.0;
        side(app, ui, &cx, &mut view, at(left, HEAD + 4.0, SIZE.x - left - 12.0, GRID + 12.0));
    });
    learn(app, &cx);
    if let Some(live) = &cx.live {
        // A dropped note or a level is on show for a moment: keep drawing while the instrument sounds.
        let busy = (0..PADS).any(|p| live.pad(p).0 > 0) || view.glow.iter().any(|g| *g > 0.0) || view.peaks.iter().any(|p| *p > 1.0e-3);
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
        view.peaks = [0.0; 2];
        return;
    };
    for (pad, (glow, before)) in view.glow.iter_mut().zip(&mut view.voices).enumerate() {
        let (now, _) = live.pad(pad);
        *glow = if now > *before { 1.0 } else { (*glow - fade * 2.2).max(0.0) };
        *before = now;
    }
    let notes = live.notes();
    view.midi_glow = if notes != view.notes { 1.0 } else { (view.midi_glow - fade * 4.0).max(0.0) };
    view.notes = notes;
    for (held, now) in view.peaks.iter_mut().zip(live.take_peaks()) {
        view.clipped |= now >= 1.0;
        *held = now.max(*held * (1.0 - fade * 1.6));
    }
}

/// Gives a pad the note that was played for it.
fn learn(app: &mut SoundApp, cx: &Cx<'_>) {
    let Some((pad, note)) = cx.live.as_ref().and_then(|l| l.take_learned()) else { return };
    if let Some(p) = pad_param(pad, "note") {
        let _ = app.run("mix.instrument_param", json!({"track": cx.tid.0, "param": p.id, "value": note}));
        app.ui.say(crate::localized_format!("Pad {pad} plays on {note}", pad = pad + 1, note = soundcraft_midi::note_name(note)));
    }
}

/// The logo, the kits, the settings for all pads and the output.
fn head(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>, view: &View, r: Rect) {
    style::logo(ui, Rect::from_min_size(r.min + vec2(10.0, 2.0), vec2(74.0, 58.0)));
    let inside = Rect::from_min_max(pos2(r.min.x + 96.0, r.min.y + 4.0), r.max - vec2(12.0, 0.0));
    ui.scope_builder(egui::UiBuilder::new().max_rect(inside).layout(egui::Layout::left_to_right(egui::Align::Center)), |ui| {
        kits(app, ui, cx);
        ui.menu_button(tr("Voices"), |ui| voices(app, ui, cx));
        ui.add_space(6.0);
        let lit = CYAN.gamma_multiply(0.25 + 0.75 * view.midi_glow);
        let (dot, _) = ui.allocate_exact_size(vec2(12.0, 12.0), egui::Sense::hover());
        ui.painter().circle_filled(dot.center(), 5.0, lit);
        ui.label(egui::RichText::new("MIDI").color(DIM));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let on = cx.shared("global_limiter") >= 0.5;
            sound::shared_knob(app, ui, cx, "global_ceiling", "Ceiling");
            if style::lit_button(ui, tr("Limiter"), on).clicked() {
                let _ = app.run("mix.instrument_param", json!({"track": cx.tid.0, "param": "global_limiter", "value": f32::from(u8::from(!on))}));
            }
            sound::shared_knob(app, ui, cx, "global_master", "Master");
        });
    });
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

fn kits(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>) {
    let whole = json!({"track": cx.tid.0});
    let run = |app: &mut SoundApp, id: &str, key: &str, value: String| {
        let mut p = whole.clone();
        p[key] = json!(value);
        if key == "path" && id == "mix.kit_save" {
            p["replace"] = json!(true);
        }
        match app.run(id, p) {
            Ok(v) => said(app, &v),
            Err(e) => app.ui.say(crate::localization::error_text(&e)),
        }
    };
    ui.menu_button(tr("Kits"), |ui| {
        if ui.button(tr("Load Kit...")).clicked()
            && let Some(path) = choose(app, "mix.kit_open", &["dmkit"])
        {
            run(app, "mix.kit_open", "path", path);
        }
        if ui.button(tr("Save Kit...")).clicked()
            && let Some(path) = choose_new(app, tr("Save Kit..."), "Kit", "dmkit")
        {
            run(app, "mix.kit_save", "path", path);
        }
        ui.separator();
        if ui.button(tr("Export All Pads as WAV...")).clicked()
            && let Some(folder) = choose_folder(app)
        {
            run(app, "mix.pad_export", "folder", folder);
        }
    });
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

/// How many voices there are, and which goes when there are too many.
fn voices(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>) {
    for (id, name) in [("global_maxvoices", "Voices in all"), ("global_voicesperpad", "Voices for each pad")] {
        let Some(p) = INFO.param(id) else { continue };
        let mut n = cx.shared(id).round() as u32;
        ui.horizontal(|ui| {
            let label = ui.label(tr(name));
            let field = ui.add(egui::DragValue::new(&mut n).range(p.min as u32..=p.max as u32)).labelled_by(label.id);
            if field.changed() {
                let _ = app.engine.execute_merged(
                    "mix.instrument_param",
                    &json!({"track": cx.tid.0, "param": id, "value": n}),
                    &format!("instrument_param:{}:{id}", cx.tid.0),
                );
            }
        });
    }
    ui.separator();
    ui.label(tr("When there are too many"));
    let now = cx.shared("global_steal").round() as usize;
    for (i, name) in INFO.param("global_steal").map_or(&[][..], |p| p.choices).iter().enumerate() {
        if ui.radio(i == now, tr(name)).clicked() {
            let _ = app.run("mix.instrument_param", json!({"track": cx.tid.0, "param": "global_steal", "value": i}));
        }
    }
}

/// The level at the output, and how much the limiter takes.
fn levels(ui: &mut Ui, cx: &Cx<'_>, view: &mut View, r: Rect) {
    let p = ui.painter();
    style::glass(p, r, 8.0, INK, 0.0);
    let y = |level: f32, r: Rect| {
        let db = 20.0 * level.max(1.0e-6).log10();
        egui::lerp(r.bottom()..=r.top(), ((db + 60.0) / 60.0).clamp(0.0, 1.0))
    };
    let bars = Rect::from_min_max(r.min + vec2(7.0, 34.0), r.max - vec2(7.0, 26.0));
    let rms = cx.live.as_ref().map_or([0.0; 2], |l| l.rms());
    for (c, (peak, rms)) in view.peaks.iter().zip(rms).enumerate() {
        let bar = Rect::from_min_size(pos2(bars.left() + c as f32 * 14.0, bars.top()), vec2(12.0, bars.height()));
        p.rect_filled(bar, 2.0, Color32::from_black_alpha(150));
        let of = |level: f32| Rect::from_min_max(pos2(bar.left(), y(level, bar)), bar.max);
        crate::widgets::vgradient(p, of(rms), CYAN, style::VIOLET);
        p.rect_filled(of(*peak).with_max_y(of(*peak).top() + 2.0), 0.0, INK);
    }
    let clip = Rect::from_min_size(r.min + vec2(5.0, 5.0), vec2(30.0, 12.0));
    let resp = ui.interact(clip, ui.scope_id().with("daft_clip"), egui::Sense::click());
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, view.clipped, tr("Clip")));
    let p = ui.painter();
    p.rect_filled(clip, 3.0, if view.clipped { style::RED } else { Color32::from_black_alpha(130) });
    p.text(clip.center(), egui::Align2::CENTER_CENTER, "CLIP", style::font(8.0), if view.clipped { Color32::WHITE } else { DIM });
    if resp.on_hover_text(tr("Click to reset")).clicked() {
        view.clipped = false;
    }
    let taken = cx.live.as_ref().map_or(1.0, |l| l.limiter_gain());
    let lim = Rect::from_min_size(r.min + vec2(5.0, 19.0), vec2(30.0, 12.0));
    p.rect_filled(lim, 3.0, if taken < 0.99 { style::AMBER } else { Color32::from_black_alpha(130) });
    p.text(lim.center(), egui::Align2::CENTER_CENTER, "LIM", style::font(8.0), if taken < 0.99 { Color32::BLACK } else { DIM });
    let loudest = 20.0 * view.peaks[0].max(view.peaks[1]).max(1.0e-6).log10();
    let shown = if loudest < -59.0 { "-∞".to_string() } else { format!("{loudest:.1}") };
    p.text(pos2(r.center().x, r.bottom() - 13.0), egui::Align2::CENTER_CENTER, shown, style::font(10.0), INK);
}

/// The chosen pad: its name, its sample, and one group of its settings.
fn side(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>, view: &mut View, r: Rect) {
    style::glass(ui.painter(), r, 12.0, cx.tint(cx.pad), 0.5);
    let r = r.shrink(10.0);
    let title = Rect::from_min_size(r.min, vec2(r.width(), 30.0));
    ui.scope_builder(egui::UiBuilder::new().max_rect(title).layout(egui::Layout::left_to_right(egui::Align::Center)), |ui| {
        ui.label(egui::RichText::new(format!("{:02}", cx.pad + 1)).font(crate::theme::bold(20.0)).color(cx.tint(cx.pad)));
        pads::name_field(app, ui, cx);
        pads::colour_button(app, ui, cx);
        if ui.button(tr("Load...")).on_hover_text(tr("Choose an audio file for this pad")).clicked() {
            pads::load(app, cx, cx.pad);
        }
        ui.add_enabled_ui(cx.loaded(cx.pad), |ui| {
            if ui.button(tr("Clear")).clicked() {
                pad_command(app, cx, "mix.pad_clear", cx.pad, json!({}));
            }
        });
    });
    let strip = Rect::from_min_size(r.min + vec2(0.0, 36.0), vec2(r.width(), 128.0));
    wave::strip(app, ui, cx, view, strip);
    let tabs = Rect::from_min_size(pos2(r.left(), strip.bottom() + 8.0), vec2(r.width(), 26.0));
    let before = view.tab;
    ui.scope_builder(egui::UiBuilder::new().max_rect(tabs).layout(egui::Layout::left_to_right(egui::Align::Center)), |ui| {
        ui.spacing_mut().item_spacing.x = 3.0;
        for (tab, name) in TABS {
            if ui.selectable_label(view.tab == tab, egui::RichText::new(tr(name)).font(style::font(11.5))).clicked() {
                view.tab = tab;
            }
        }
    });
    if view.tab != before
        && let Some(live) = &cx.live
    {
        // What was only listened to stays in its tab.
        live.preview_variant(cx.pad, None);
        live.preview_region(cx.pad, None);
        live.solo_band(cx.pad, None);
    }
    if let Some(live) = &cx.live {
        live.show_spectrum_of((view.tab == Tab::Eq).then_some(cx.pad));
    }
    let body = Rect::from_min_max(pos2(r.left(), tabs.bottom() + 8.0), r.max);
    ui.scope_builder(egui::UiBuilder::new().max_rect(body).id_salt(("daft_tab", cx.pad)), |ui| {
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| match view.tab {
            Tab::Sound => sound::sound(app, ui, cx),
            Tab::Envelope => sound::envelope(app, ui, cx),
            Tab::Eq => sound::eq(app, ui, cx, view),
            Tab::Effects => sound::effects(app, ui, cx),
            Tab::Reverb => sound::reverb(app, ui, cx),
            Tab::Slices => tools::slices(app, ui, cx, view),
            Tab::Variants => tools::variants(app, ui, cx, view),
        });
    });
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

/// The dim colour of the theme for what lies outside the window's own look.
fn outside() -> Color32 {
    Tokens::current().text_dim
}
