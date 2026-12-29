//! The Track Meter and Main Meter tabs of the end dock. The main mix has its loudness beside its level, on a bar like the
//! level's and as tall: one measure at a time from a drop-down (M, S, I or LRA, as in EBU R 128), the true peak always with
//! it, and RESET for the highest values, the integrated loudness and the range.

use crate::SoundApp;
use crate::localization::text;
use crate::theme::{Tokens, bold, regular, rgb};
use crate::widgets::{SelectorLabels, clip_light, inset, meter, meter_scale, multi_meter, selector_box_named};
use egui::{Align2, Color32, Rect, Sense, Stroke, Ui, pos2, vec2};
use serde_json::{Value, json};
use soundcraft_mix::Loudness;
use soundcraft_model::{ChannelFormat, TrackKind};

/// The least and the most room of the loudness's bar and its scale.
const LOUDNESS_W: (f32, f32) = (56.0, 86.0);
/// Between the level and the loudness.
const GAP: f32 = 10.0;
/// The least width with the loudness to show, the true peak and RESET in one row.
const ONE_ROW: f32 = 290.0;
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

/// The drop-down in `r` with the loudness to show.
fn measure_list(app: &mut SoundApp, ui: &mut Ui, r: Rect) {
    let t = Tokens::current();
    let m = app.ui.loudness_measure;
    let mut c = ui.new_child(egui::UiBuilder::new().max_rect(r));
    let full = |m: Measure| format!("{} · {}", m.code(), text(m.name()));
    let (value, name) = (full(m), text("Loudness measure"));
    // Its letter alone where the name doesn't fit.
    let wide = c.painter().layout_no_wrap(value.clone(), regular(11.5), t.text).size().x;
    let shown = if wide < r.width() - 22.0 { &value } else { m.code() };
    let labels = SelectorLabels { name, value: &value, tooltip: &value };
    let choice = selector_box_named(&mut c, r.width(), r.height(), shown, t.text, labels);
    egui::Popup::menu(&choice).show(|ui| {
        for one in Measure::ALL {
            if ui.selectable_label(one == m, full(one)).clicked() {
                app.ui.loudness_measure = one;
            }
        }
    });
}

/// The highest true peak since the last reset, in `r`.
fn true_peak(ui: &Ui, r: Rect, db: Option<f32>) {
    let t = Tokens::current();
    let over = db.is_some_and(|v| v > PEAK_LIMIT);
    let said = format!("{} dBTP", tenths(db));
    inset(ui.painter(), r, t.counter_bg);
    let p = ui.painter().with_clip_rect(r);
    p.text(r.left_center() + vec2(6.0, 0.0), Align2::LEFT_CENTER, "True Peak", regular(9.0), t.counter_label);
    p.text(r.right_center() - vec2(6.0, 0.0), Align2::RIGHT_CENTER, &said, bold(10.5), if over { t.meter_red } else { t.counter_text });
    say(ui, r, "true-peak", "True Peak", &said);
}

/// The measure of the main mix's loudness on a bar as tall as the level's in `r`, on the same scale, and its value in
/// `value`. The light at its top is lit while the true peak is over what EBU R 128 allows.
fn loudness(ui: &Ui, r: Rect, value: Rect, m: Measure, l: &Loudness, over: bool) {
    let t = Tokens::current();
    let (now, most) = m.read(l);
    inset(ui.painter(), value, t.counter_bg);
    let shown = format!("{} {}", tenths(now), m.unit());
    ui.painter().with_clip_rect(value).text(value.center(), Align2::CENTER_CENTER, &shown, bold(11.0), t.counter_text);
    say(ui, value, "loudness-value", text(m.name()), &shown);
    if r.height() <= 30.0 {
        return;
    }
    let bar = Rect::from_min_max(pos2(r.min.x + SCALE_W, r.min.y), pos2(r.max.x, r.max.y - 16.0));
    let foot = pos2(bar.center().x, r.max.y - 1.0);
    let foot = |what: &str| ui.painter().text(foot, Align2::CENTER_BOTTOM, what, regular(8.5), t.text_dim);
    if matches!(m, Measure::Momentary | Measure::ShortTerm) {
        let shown = format!("Max {}", tenths(most));
        let at = foot(&shown);
        say(ui, at, "loudness-max", text(m.name()), &shown);
    } else {
        foot(m.code());
    }
    if m == Measure::Range {
        range_bar(ui, bar, now);
        return;
    }
    let gain = |v: Option<f32>| v.map_or(0.0, |v| 10f32.powf(v / 20.0));
    meter(ui, bar, gain(now), gain(most), over);
    meter_scale(ui.painter(), bar, bar.min.x - 1.0, t.text_dim);
}

/// The bar of a loudness range, which has no level: from 0 LU up, in the meter's green.
fn range_bar(ui: &Ui, r: Rect, now: Option<f32>) {
    let t = Tokens::current();
    let p = ui.painter();
    let bar = r.with_min_y(r.min.y + 4.0);
    let y = |lu: f32| bar.max.y - bar.height() * (lu / TOP_LU).clamp(0.0, 1.0);
    p.rect_filled(bar, 0.0, t.meter_bg);
    p.rect_filled(bar, 0.0, t.meter_green.gamma_multiply(0.18));
    p.rect_filled(bar.with_min_y(y(now.unwrap_or(0.0))), 0.0, t.meter_green);
    for lu in [0.0, 5.0, 10.0, 15.0, 20.0, 25.0, 30.0] {
        let at = p.round_to_pixel_center(y(lu));
        p.hline(bar.x_range(), at, Stroke::new(1.0, Color32::from_black_alpha(90)));
        p.hline(bar.min.x - 3.0..=bar.min.x - 1.0, at, Stroke::new(1.0, t.text_dim.gamma_multiply(0.7)));
        p.text(pos2(bar.min.x - 4.0, at), Align2::RIGHT_CENTER, format!("{lu:.0}"), regular(8.0), t.text_dim);
    }
}

/// The room of a meter's scale beside its bars, and the most a bar takes: a lone one more than those of a group.
const SCALE_W: f32 = 18.0;

fn channels(format: ChannelFormat) -> usize {
    format.channels().clamp(1, soundcraft_mix::MAX_CHANNELS)
}

/// The most a meter of `n` bars takes with its scale: beyond it bars look like blocks rather than a meter.
fn meter_width(n: usize) -> f32 {
    SCALE_W + if n == 1 { 44.0 } else { n as f32 * 34.0 }
}

/// The level meters of `format`'s channels in `r`, with their scale at its start. True when a lit clip light was pressed.
fn levels(ui: &mut Ui, r: Rect, md: &crate::MeterDisplay, format: ChannelFormat, name: &str) -> bool {
    let t = Tokens::current();
    let n = channels(format);
    let labels: Vec<String> = (0..n).map(|c| if n == 1 { String::new() } else { format.channel_label(c) }).collect();
    let bars = r.with_min_x(r.min.x + SCALE_W);
    multi_meter(ui, bars, md.level.get(..n).unwrap_or_default(), md.hold.get(..n).unwrap_or_default(), &labels, md.clip);
    meter_scale(ui.painter(), bars.with_max_y(bars.max.y - 16.0), bars.min.x - 1.0, t.text_dim);
    clip_light(ui, bars, ui.scope_id().with("clip"), md.clip, name)
}

/// The widest a fader is beside a meter.
const FADER_W: f32 = 84.0;

/// Where a fader, its level, the meter and its highest peak go in `r`: the first two on the left, the others right beside
/// them, so that the two read as one control.
struct Beside {
    fader: Rect,
    level: Rect,
    meter: Rect,
    peak: Rect,
}

impl Beside {
    /// The most that a fader and a meter of `n` bars take together.
    fn width(n: usize) -> f32 {
        FADER_W + 4.0 + meter_width(n)
    }

    fn new(r: Rect) -> Self {
        let split = r.min.x + (r.width() * 0.46).min(FADER_W);
        let foot = r.max.y - 18.0;
        let part = |x0: f32, x1: f32, y0: f32, y1: f32| Rect::from_min_max(pos2(x0, y0), pos2(x1, y1.max(y0)));
        Self {
            fader: part(r.min.x, split, r.min.y, foot - 4.0),
            level: part(r.min.x, split, foot, r.max.y),
            meter: part(split + 4.0, r.max.x, r.min.y, foot - 4.0),
            peak: part(split + 4.0, r.max.x, foot, r.max.y),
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

/// `width` in the middle of `r`, or all of it where that is less.
fn middle(r: Rect, width: f32) -> Rect {
    Rect::from_center_size(r.center(), vec2(width.min(r.width()), r.height()))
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
    let room = ui.available_rect_before_wrap().shrink(8.0);
    ui.painter().rect_filled(ui.available_rect_before_wrap(), 0.0, t.panel_bg);
    let session = app.engine.session_arc();
    let track = session.edit.selected_tracks.iter().find_map(|id| session.track(*id).filter(|t| t.kind.is_audio_path()));
    let Some(track) = track else {
        ui.painter().text(room.center(), Align2::CENTER_CENTER, text("Select an audio track"), regular(11.0), t.text_dim);
        return;
    };
    let format = if track.kind == TrackKind::Master { session.main_format() } else { track.format };
    // The fader, the meter and what goes with them are one group in the middle of the tab.
    let all = middle(room, Beside::width(channels(format)));
    let name = Rect::from_min_size(all.min, vec2(all.width(), 18.0));
    ui.painter().rect_filled(name.with_max_x(name.min.x + 5.0), 1.0, rgb(track.color));
    let mut c = ui.new_child(egui::UiBuilder::new().max_rect(name.with_min_x(name.min.x + 10.0)));
    c.add(egui::Label::new(egui::RichText::new(&track.name).font(bold(12.0)).color(t.text)).truncate());
    let md = app.meters.get(&track.id).copied().unwrap_or_default();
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

/// The Main Meter tab: the fader and the level of the main mix, and its loudness beside them, their bars level.
pub(crate) fn main_meter(app: &mut SoundApp, ui: &mut Ui) {
    crate::meter_look::drawing(true, || main_meters(app, ui));
}

fn main_meters(app: &mut SoundApp, ui: &mut Ui) {
    let t = Tokens::current();
    let room = ui.available_rect_before_wrap().shrink(8.0);
    ui.painter().rect_filled(ui.available_rect_before_wrap(), 0.0, t.panel_bg);
    let format = app.engine.session().main_format();
    let all = middle(room, (Beside::width(channels(format)) + GAP + LOUDNESS_W.1).max(ONE_ROW));
    // At the foot the loudness to show, the true peak and RESET: in one row, or in two where they don't fit.
    let row = |k: f32| Rect::from_min_max(pos2(all.min.x, all.max.y - 18.0 - 22.0 * k), pos2(all.max.x, all.max.y - 22.0 * k));
    let one_row = all.width() >= ONE_ROW;
    let last = row(0.0);
    let reset = last.with_min_x(last.max.x - 58.0);
    let (list, peak) = if one_row {
        let peak = last.with_max_x(reset.min.x - 4.0).with_min_x(reset.min.x - 4.0 - 124.0);
        (last.with_max_x(peak.min.x - 4.0), peak)
    } else {
        (last.with_max_x(reset.min.x - 4.0), row(1.0))
    };
    let bars = all.with_max_y(peak.min.y - 4.0);
    let width = (all.width() * 0.28).clamp(LOUDNESS_W.0, LOUDNESS_W.1);
    let at = Beside::new(bars.with_max_x(bars.max.x - width - GAP));

    let md = app.main_meter;
    if at.roomy() {
        main_fader(app, ui, &at);
    }
    if at.meter.height() > 30.0 && levels(ui, at.meter, &md, format, text("Main output")) {
        let _ = app.run("track.clear_clip_indicators", json!({}));
    }
    highest(ui, at.peak, &md);

    let l = if app.player.is_some() { app.meter_snapshot.loudness } else { Loudness::default() };
    let db = (l.true_peak_db.is_finite() && l.true_peak_db > soundcraft_dsp::MIN_DB).then_some(l.true_peak_db);
    let column = |of: Rect| Rect::from_x_y_ranges(bars.max.x - width..=bars.max.x, of.y_range());
    loudness(ui, column(at.meter), column(at.peak), app.ui.loudness_measure, &l, db.is_some_and(|v| v > PEAK_LIMIT));
    true_peak(ui, peak, db);
    measure_list(app, ui, list);
    if reset_key(ui, reset).on_hover_text(text("Starts a new analysis: clears the highest values, the integrated loudness and the range")).clicked() {
        let _ = app.run("meters.loudness_reset", json!({}));
    }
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
    }
}
