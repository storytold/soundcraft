//! The Track Meter and Main Meter tabs of the end dock, and the loudness block they share with the Master strip of the Mix
//! window: one measure at a time from a drop-down (M, S, I or LRA, as in EBU R 128), the true peak always beside it, and
//! RESET for the highest values, the integrated loudness and the range.

use crate::SoundApp;
use crate::localization::text;
use crate::theme::{Tokens, bold, regular, rgb};
use crate::widgets::{SelectorLabels, clip_light, inset, meter_scale, multi_meter, selector_box_named};
use egui::{Align2, Rect, Sense, Stroke, Ui, pos2, vec2};
use serde_json::{Value, json};
use soundcraft_mix::Loudness;
use soundcraft_model::{ChannelFormat, TrackKind};

/// How wide the block is beside the Master strip's fader.
pub(crate) const BLOCK_W: f32 = 92.0;
/// The least height of the block: what it says, without its bar.
const BLOCK_MIN_H: f32 = 116.0;
/// What the bar of a loudness goes from; the top is 0 LUFS.
const FLOOR_LUFS: f32 = -60.0;
/// The top of the bar of a loudness range, LU.
const TOP_LU: f32 = 30.0;
/// The true peak EBU R 128 allows, dBTP.
const PEAK_LIMIT: f32 = -1.0;

/// Which loudness the block shows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Measure {
    #[default]
    Momentary,
    ShortTerm,
    Integrated,
    Range,
}

impl Measure {
    const ALL: [Self; 4] = [Self::Momentary, Self::ShortTerm, Self::Integrated, Self::Range];

    fn code(self) -> &'static str {
        match self {
            Self::Momentary => "M",
            Self::ShortTerm => "S",
            Self::Integrated => "I",
            Self::Range => "LRA",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Momentary => "Momentary",
            Self::ShortTerm => "Short-term",
            Self::Integrated => "Integrated",
            Self::Range => "Loudness range",
        }
    }

    fn unit(self) -> &'static str {
        if self == Self::Range { "LU" } else { "LUFS" }
    }

    /// Its value, and the highest since the last reset where there is one; none until measured.
    fn read(self, l: &Loudness) -> (Option<f32>, Option<f32>) {
        let level = |v: f32| (v.is_finite() && v > soundcraft_dsp::MIN_DB).then_some(v);
        match self {
            Self::Momentary => (level(l.momentary_lufs), level(l.max_momentary_lufs)),
            Self::ShortTerm => (level(l.short_term_lufs), level(l.max_short_term_lufs)),
            Self::Integrated => (level(l.integrated_lufs), None),
            Self::Range => (level(l.max_short_term_lufs).map(|_| l.range_lu), None),
        }
    }

    /// Where `v` is on its bar, 0..1.
    fn on_bar(self, v: f32) -> f32 {
        let at = if self == Self::Range { v / TOP_LU } else { (v - FLOOR_LUFS) / -FLOOR_LUFS };
        at.clamp(0.0, 1.0)
    }

    fn marks(self) -> &'static [f32] {
        if self == Self::Range { &[30.0, 25.0, 20.0, 15.0, 10.0, 5.0] } else { &[0.0, -6.0, -12.0, -18.0, -24.0, -30.0, -40.0, -50.0] }
    }
}

/// `meters.measure`: `{value?: "momentary" | "short_term" | "integrated" | "range"}`, the loudness the meters show.
pub(crate) fn command(app: &mut SoundApp, p: &Value) -> Result<Value, String> {
    if let Some(v) = p.get("value") {
        app.ui.loudness_measure =
            serde_json::from_value(v.clone()).map_err(|_| text("value must be momentary, short_term, integrated or range").to_owned())?;
    }
    Ok(json!({"value": app.ui.loudness_measure}))
}

fn tenths(v: Option<f32>) -> String {
    v.map_or_else(|| "–".into(), |v| format!("{v:.1}"))
}

/// A reading for a screen reader: `name`, then `shown`.
fn say(ui: &Ui, r: Rect, what: &str, name: &str, shown: &str) {
    let resp = ui.interact(r, ui.scope_id().with(what), Sense::hover());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, format!("{name}: {shown}")));
}

fn reset_key(ui: &mut Ui, r: Rect) -> egui::Response {
    let centered = egui::Layout::centered_and_justified(egui::Direction::LeftToRight);
    ui.new_child(egui::UiBuilder::new().max_rect(r).layout(centered)).button(egui::RichText::new(text("RESET")).font(bold(10.0)))
}

/// The loudness of the main mix in `r`.
pub(crate) fn loudness_block(app: &mut SoundApp, ui: &mut Ui, r: Rect) {
    let t = Tokens::current();
    let l = if app.player.is_some() { app.meter_snapshot.loudness } else { Loudness::default() };
    let m = app.ui.loudness_measure;
    let row = |y: f32, h: f32| Rect::from_min_size(pos2(r.min.x, y), vec2(r.width(), h));

    let list = row(r.min.y, 18.0);
    let mut c = ui.new_child(egui::UiBuilder::new().max_rect(list));
    let full = |m: Measure| format!("{} · {}", m.code(), text(m.name()));
    let (value, name) = (full(m), text("Loudness measure"));
    // Its letter alone where the name doesn't fit.
    let wide = c.painter().layout_no_wrap(value.clone(), regular(11.5), t.text).size().x;
    let shown = if wide < list.width() - 22.0 { &value } else { m.code() };
    let labels = SelectorLabels { name, value: &value, tooltip: &value };
    let choice = selector_box_named(&mut c, list.width(), list.height(), shown, t.text, labels);
    egui::Popup::menu(&choice).show(|ui| {
        for one in Measure::ALL {
            if ui.selectable_label(one == m, full(one)).clicked() {
                app.ui.loudness_measure = one;
            }
        }
    });

    let (now, most) = m.read(&l);
    let value = row(list.max.y + 4.0, 30.0);
    inset(ui.painter(), value, t.counter_bg);
    ui.painter().text(value.center() - vec2(0.0, 4.0), Align2::CENTER_CENTER, tenths(now), bold(16.0), t.counter_text);
    ui.painter().text(value.center_bottom() - vec2(0.0, 1.0), Align2::CENTER_BOTTOM, m.unit(), regular(8.0), t.counter_text);
    say(ui, value, "loudness-value", text(m.name()), &format!("{} {}", tenths(now), m.unit()));

    // From the bottom up: RESET, the true peak.
    let reset = row(r.max.y - 18.0, 18.0);
    if reset_key(ui, reset).on_hover_text(text("Starts a new analysis: clears the highest values, the integrated loudness and the range")).clicked() {
        let _ = app.run("meters.loudness_reset", json!({}));
    }
    let peak = row(reset.min.y - 21.0, 16.0);
    inset(ui.painter(), peak, t.counter_bg);
    let db = (l.true_peak_db.is_finite() && l.true_peak_db > soundcraft_dsp::MIN_DB).then_some(l.true_peak_db);
    let over = db.is_some_and(|v| v > PEAK_LIMIT);
    let said = format!("{} dBTP", tenths(db));
    ui.painter().text(peak.center(), Align2::CENTER_CENTER, &said, bold(10.0), if over { t.meter_red } else { t.counter_text });
    ui.painter().text(pos2(r.center().x, peak.min.y - 1.0), Align2::CENTER_BOTTOM, "True Peak", regular(9.0), t.text_dim);
    say(ui, peak, "true-peak", "True Peak", &said);

    let bar = Rect::from_min_max(pos2(r.min.x, value.max.y + 4.0), pos2(r.max.x, peak.min.y - 16.0));
    let highest = matches!(m, Measure::Momentary | Measure::ShortTerm);
    let bar = if highest && bar.height() >= 12.0 {
        let shown = format!("Max {}", tenths(most));
        ui.painter().text(bar.center_top(), Align2::CENTER_TOP, &shown, regular(10.0), t.text);
        say(ui, Rect::from_min_size(bar.min, vec2(bar.width(), 12.0)), "loudness-max", text(m.name()), &shown);
        bar.with_min_y(bar.min.y + 16.0)
    } else {
        bar
    };
    if bar.height() >= 40.0 {
        loudness_bar(ui, bar, m, now, most);
    }
}

/// The bar of the measure, with its scale and a line at its highest.
fn loudness_bar(ui: &Ui, r: Rect, m: Measure, now: Option<f32>, most: Option<f32>) {
    let t = Tokens::current();
    let p = ui.painter();
    let bar = Rect::from_min_max(pos2(r.center().x - 4.0, r.min.y + 4.0), pos2(r.center().x + 18.0, r.max.y - 4.0));
    p.rect_filled(bar, 1.0, t.meter_bg);
    let y = |v: f32| bar.max.y - bar.height() * m.on_bar(v);
    if let Some(v) = now {
        p.rect_filled(bar.with_min_y(y(v)), 1.0, t.accent);
    }
    let mut last = f32::NEG_INFINITY;
    for mark in m.marks() {
        let at = y(*mark);
        if at - last < 10.0 {
            continue;
        }
        last = at;
        p.hline(bar.min.x - 4.0..=bar.min.x - 1.0, at, Stroke::new(1.0, t.text_dim));
        p.text(pos2(bar.min.x - 6.0, at), Align2::RIGHT_CENTER, format!("{mark:.0}"), regular(9.0), t.text);
    }
    if let Some(v) = most {
        p.hline(bar.x_range(), y(v), Stroke::new(2.0, t.meter_yellow));
    }
}

/// The level meters of `format`'s channels in `r`, with their scale. True when a lit clip light was pressed.
fn levels(ui: &mut Ui, r: Rect, md: &crate::MeterDisplay, format: ChannelFormat, name: &str) -> bool {
    let t = Tokens::current();
    let n = format.channels().clamp(1, soundcraft_mix::MAX_CHANNELS);
    let labels: Vec<String> = (0..n).map(|c| if n == 1 { String::new() } else { format.channel_label(c) }).collect();
    // The scale is left of the bars, which are no wider than they need to be.
    let bars = r.with_min_x(r.min.x + 20.0);
    let width = bars.width().min(n as f32 * 34.0);
    let bars = Rect::from_center_size(bars.center(), vec2(width, bars.height()));
    multi_meter(ui, bars, md.level.get(..n).unwrap_or_default(), md.hold.get(..n).unwrap_or_default(), &labels, md.clip);
    meter_scale(ui.painter(), bars.with_max_y(bars.max.y - 16.0), bars.min.x - 1.0, t.text_dim);
    clip_light(ui, bars, ui.scope_id().with("clip"), md.clip, name)
}

/// The widest a fader is beside a meter.
const FADER_W: f32 = 84.0;

/// Where a fader, its level, the meter and its highest peak go in `r`: the first two on the left, the others beside them.
struct Beside {
    fader: Rect,
    level: Rect,
    meter: Rect,
    peak: Rect,
}

impl Beside {
    fn new(r: Rect) -> Self {
        let split = r.min.x + (r.width() * 0.46).min(FADER_W);
        let foot = r.max.y - 18.0;
        let part = |x0: f32, x1: f32, y0: f32, y1: f32| Rect::from_min_max(pos2(x0, y0), pos2(x1, y1.max(y0)));
        Self {
            fader: part(r.min.x, split, r.min.y, foot - 4.0),
            level: part(r.min.x, split, foot, r.max.y),
            meter: part(split + 6.0, r.max.x, r.min.y, foot - 4.0),
            peak: part(split + 6.0, r.max.x, foot, r.max.y),
        }
    }

    /// Whether the fader has room to move.
    fn roomy(&self) -> bool {
        self.fader.height() >= 80.0
    }
}

/// The fader of the main mix: the Master track's. In a session without one it stands at 0 dB, and moving it makes the track.
fn main_fader(app: &mut SoundApp, ui: &mut Ui, at: &Beside) {
    let id = ui.scope_id().with("main-fader");
    let session = app.engine.session_arc();
    let masters = || session.tracks.iter().filter(|t| t.kind == TrackKind::Master);
    if let Some(master) = masters().find(|t| !t.inactive).or_else(|| masters().next()) {
        crate::mix_window::level_fader(app, ui, master, at.fader, at.level, id);
        return;
    }
    let t = Tokens::current();
    let moved = crate::widgets::fader(ui, at.fader, 0.0, id, text("Main output level"));
    inset(ui.painter(), at.level, t.counter_bg);
    ui.painter().text(at.level.center(), Align2::CENTER_CENTER, "0.0 dB", bold(11.0), t.counter_text);
    let grabbed = ui.ctx().read_response(id).is_some_and(|resp| {
        let grabbed = resp.dragged();
        if !grabbed {
            resp.on_hover_text(text("Moving this fader adds a Master track to the session"));
        }
        grabbed
    });
    let Some(db) = moved.filter(|db| grabbed && *db != 0.0) else { return };
    // The tracks that were selected stay so: the new one is not what was being worked on.
    let selected = session.edit.selected_tracks.clone();
    if app.run("track.new", json!({"kind": "master", "format": session.main_format().label()})).is_err() {
        return;
    }
    let _ = app.run("edit.select", json!({"tracks": selected}));
    if let Some(made) = app.engine.session().master().map(|m| m.id) {
        crate::mix_window::move_track_fader(app, made, 0.0, db);
    }
}

/// The highest sample peak since the last reset, under a meter.
fn highest(ui: &Ui, r: Rect, md: &crate::MeterDisplay) {
    let t = Tokens::current();
    let db = (md.max > 0.0).then(|| 20.0 * md.max.log10());
    let shown = format!("{} dBFS", tenths(db));
    inset(ui.painter(), r, t.counter_bg);
    ui.painter().text(r.center(), Align2::CENTER_CENTER, &shown, bold(11.0), if md.clip { t.meter_red } else { t.counter_text });
    say(ui, r, "highest", text("Highest peak"), &shown);
}

/// The Track Meter tab: the selected track's fader and level, top to bottom.
pub(crate) fn track_meter(app: &mut SoundApp, ui: &mut Ui) {
    let t = Tokens::current();
    let all = ui.available_rect_before_wrap().shrink(8.0);
    ui.painter().rect_filled(ui.available_rect_before_wrap(), 0.0, t.panel_bg);
    let session = app.engine.session_arc();
    let track = session.edit.selected_tracks.iter().find_map(|id| session.track(*id).filter(|t| t.kind.is_audio_path()));
    let Some(track) = track else {
        ui.painter().text(all.center(), Align2::CENTER_CENTER, text("Select an audio track"), regular(11.0), t.text_dim);
        return;
    };
    let name = Rect::from_min_size(all.min, vec2(all.width(), 18.0));
    ui.painter().rect_filled(name.with_max_x(name.min.x + 5.0), 1.0, rgb(track.color));
    let mut c = ui.new_child(egui::UiBuilder::new().max_rect(name.with_min_x(name.min.x + 10.0)));
    c.add(egui::Label::new(egui::RichText::new(&track.name).font(bold(12.0)).color(t.text)).truncate());
    let md = app.meters.get(&track.id).copied().unwrap_or_default();
    let format = if track.kind == TrackKind::Master { session.main_format() } else { track.format };
    let reset = Rect::from_min_max(pos2(all.min.x, all.max.y - 18.0), all.max);
    let at = Beside::new(Rect::from_min_max(pos2(all.min.x, name.max.y + 6.0), pos2(all.max.x, reset.min.y - 4.0)));
    if at.roomy() {
        let id = ui.scope_id().with(("track-fader", track.id.0));
        crate::mix_window::level_fader(app, ui, track, at.fader, at.level, id);
    }
    if at.meter.height() > 30.0 && levels(ui, at.meter, &md, format, &track.name) {
        let _ = app.run("track.clear_clip_indicators", json!({}));
    }
    highest(ui, at.peak, &md);
    if reset_key(ui, reset).on_hover_text(text("Clears the highest peaks and the clip lights")).clicked() {
        let _ = app.run("track.clear_clip_indicators", json!({}));
    }
}

/// The Main Meter tab: the fader and the level of the main mix, and its loudness.
pub(crate) fn main_meter(app: &mut SoundApp, ui: &mut Ui) {
    let t = Tokens::current();
    let all = ui.available_rect_before_wrap().shrink(8.0);
    ui.painter().rect_filled(ui.available_rect_before_wrap(), 0.0, t.panel_bg);
    let block = all.with_min_x(all.max.x - BLOCK_W.max(all.width() * 0.5 - 4.0).min(140.0));
    let left = all.with_max_x(block.min.x - 8.0);
    let at = Beside::new(left);
    let md = app.main_meter;
    let format = app.engine.session().main_format();
    if at.roomy() {
        main_fader(app, ui, &at);
    }
    if at.meter.height() > 30.0 && levels(ui, at.meter, &md, format, text("Main output")) {
        let _ = app.run("track.clear_clip_indicators", json!({}));
    }
    highest(ui, at.peak, &md);
    loudness_block(app, ui, block);
}

/// The block beside the Master strip's fader, down to `r`'s foot and as high as its bar reads well.
pub(crate) fn beside_master(app: &mut SoundApp, ui: &mut Ui, r: Rect, fader_top: f32) {
    let t = Tokens::current();
    let top = fader_top.min(r.max.y - 320.0).max(r.min.y).min(r.max.y - BLOCK_MIN_H);
    let r = r.with_min_y(top);
    inset(ui.painter(), r, t.strip_section);
    ui.push_id("master-loudness", |ui| loudness_block(app, ui, r.shrink(4.0)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_measure_reads_its_own_value_and_highest() {
        let l = Loudness { momentary_lufs: -20.0, max_momentary_lufs: -14.0, integrated_lufs: -23.0, range_lu: 7.5, ..Loudness::default() };
        assert_eq!(Measure::Momentary.read(&l), (Some(-20.0), Some(-14.0)));
        assert_eq!(Measure::ShortTerm.read(&l), (None, None));
        assert_eq!(Measure::Integrated.read(&l), (Some(-23.0), None));
        assert_eq!(Measure::Range.read(&l), (None, None), "no range before 3 s");
        assert_eq!(Measure::Range.read(&Loudness { max_short_term_lufs: -16.0, ..l }), (Some(7.5), None));
        assert_eq!((Measure::Integrated.on_bar(-30.0), Measure::Range.on_bar(15.0)), (0.5, 0.5));
    }
}
