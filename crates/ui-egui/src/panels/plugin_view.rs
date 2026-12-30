//! The view drawn above a built-in plugin's parameters, from the plugin's own description
//! (`soundcraft_dsp::PluginView`): an equalizer's response with a node per band.
//!
//! Every change goes through `mix.insert_params`, the command presets use (the parameter list's
//! sliders use its one-value form, `mix.insert_param`), so the control channel, the CLI and agents
//! reach the same values; a node's drag is one undo step.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;

use craft_audio::ui::response::{NodeOutput, PlotAxis, PlotCurve, PlotKind, PlotNode, ResponsePlot};
use craft_behavior::{CancelReason, EditEvent, Mixed};
use craft_ui::contract::{Bind, Show as _, Validity};
use serde_json::{Map, Value, json};
use soundcraft_dsp::{EqBand, EqView, PluginInfo, Unit};
use soundcraft_model::{Insert, TrackId};

use super::eq_graph::{Graph, Rim};
use super::{SoundApp, Tokens, Ui};

/// The gain axis of the response, in dB: the bands' gain range.
const GAIN_RANGE: f64 = 24.0;
/// The distance between the gain axis's labelled lines, in dB.
const GAIN_STEP: f64 = 6.0;
/// The grid a dragged node lands on: whole Hz and tenths of a dB.
const NODE_STEP: [f64; 2] = [1.0, 0.1];
/// The frequency range the curve is sampled over, in Hz: the plot's frequency axis.
const CURVE_HZ: (f32, f32) = (20.0, 20_000.0);
/// How many points the curve is sampled at, evenly spaced in octaves: about fifty an octave, close
/// enough for the narrowest band to draw its peak.
const CURVE_POINTS: usize = 512;
/// How far one wheel notch over a node turns its band's Q: a sixth of an octave's ratio.
const Q_PER_NOTCH: f32 = 1.122_462;

/// A node's value: its band's frequency across and its gain up.
type NodeValue = [Mixed<f64>; 2];

/// The response plot of the equalizer in `slot` of track `tid`, with a node per band. A drag moves a
/// band's frequency and gain, the wheel turns its Q, and a double click flips a band's switch.
pub(super) fn eq_view(
    app: &mut SoundApp,
    ui: &mut Ui,
    (tid, slot): (TrackId, usize),
    info: &'static PluginInfo,
    view: &'static EqView,
    ins: &Insert,
    skin: Option<&crate::skin::Skin>,
) {
    let params: Vec<(&str, f32)> = ins.params.iter().map(|(k, v)| (k.as_str(), *v)).collect();
    let sample_rate = app.engine.session().sample_rate.as_f64() as f32;
    let value = |id: &str| params.iter().find(|(k, _)| *k == id).map(|(_, v)| *v).or_else(|| info.param(id).map(|p| p.default)).unwrap_or(0.0);
    // Several bands are told apart by colour, on the graph as on their knobs, and by their short names.
    let several = view.bands.len() > 1;
    let nodes = view
        .bands
        .iter()
        .map(|band| {
            let has_gain = band.has_gain(info, &params);
            let gain = band.gain.filter(|_| has_gain).map_or(0.0, |g| f64::from(value(g)));
            let at: NodeValue = [Mixed::Same(f64::from(value(band.freq))), Mixed::Same(gain)];
            let name = crate::localization::text(band.label);
            let on = band.is_on(info, &params);
            let label = if on || several { name.to_string() } else { off(name) };
            let node =
                PlotNode::new(band.freq, label, Bind::given(at).check_with(limits(info, band), keep_inside)).on(on).step(NODE_STEP[0], NODE_STEP[1]);
            if has_gain { node } else { node.fixed_y() }
        })
        .collect();
    let revision = revision(&params, sample_rate);
    let respond = |params: &[(&str, f32)]| {
        let freqs: Vec<f32> = (0..CURVE_POINTS).map(|i| curve_hz(i as f32 / (CURVE_POINTS - 1) as f32)).collect();
        (view.response)(params, &freqs, sample_rate)
    };
    let table = curve_table(ui, (tid, slot, None), revision, || respond(&params));
    let plot = ResponsePlot::new(crate::localization::text("Frequency response"), PlotAxis::LogFrequency, -GAIN_RANGE..=GAIN_RANGE)
        .y_step(GAIN_STEP)
        .kind(PlotKind::Editor)
        .nodes(nodes);
    // With its controls in panels below, the graph takes the height the window has left.
    let mut by_rim = vec![false; view.bands.len()];
    let shown = if several {
        let size = egui::vec2(ui.available_width(), super::eq_panel::graph_height(ui, ui.available_height()));
        let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
        let rims: Vec<Rim> = view.bands.iter().map(|band| Rim::under(ui, egui::Id::unique(("eq_rim", tid.0, slot, band.freq)))).collect();
        if let Some(skin) = skin {
            skin.frame(ui.painter(), rect);
        }
        let glass = rect.shrink(if super::has_skins(info.id) { app.ui.plugin_skins.of(info.id).frame() } else { 0.0 });
        let graph = |ui: &mut Ui| {
            // The surface and the scales are drawn here, with the numbers beside the plot; the plot itself takes the hand, the
            // keyboard and the screen reader.
            let mut unseen = ui.new_child(egui::UiBuilder::new().max_rect(glass));
            unseen.set_opacity(0.0);
            let mut shown = plot.show_at(&mut unseen, Graph::place(glass));
            let colors = Tokens::current().eq_bands;
            let painter = ui.painter_at(glass);
            if let Some(graph) = Graph::new(Graph::place(glass), &shown.nodes, CURVE_HZ, GAIN_RANGE as f32) {
                graph.scales(&painter, glass, skin);
                if let Some(skin) = skin {
                    skin.glare(&painter, glass, false);
                }
                // What each band does by itself, under the curve of them all.
                for (n, color) in colors.into_iter().enumerate().filter(|(n, _)| view.bands.get(*n).is_some_and(|band| band.is_on(info, &params))) {
                    let alone = alone(info, view, n, &params);
                    let table = curve_table(ui, (tid, slot, Some(n)), self::revision(&alone, sample_rate), || respond(&alone));
                    graph.band(&painter, color, |share| level_at(&table, share));
                }
                graph.curve(&painter, |share| level_at(&table, share));
                for (n, (((band, node), rim), color)) in view.bands.iter().zip(&mut shown.nodes).zip(&rims).zip(colors).enumerate() {
                    let has_gain = band.has_gain(info, &params);
                    let now = [f64::from(value(band.freq)), band.gain.filter(|_| has_gain).map_or(0.0, |gain| f64::from(value(gain)))];
                    by_rim[n] =
                        rim.hand_on(ui, &graph, node, now, |[freq, gain]| inside(&limits(info, band), [freq, if has_gain { gain } else { 0.0 }]));
                    let name = crate::localization::text(band.label);
                    let on = band.is_on(info, &params);
                    // Only where it shows: past the graph's edge it would lie over the buttons above.
                    rim.drawn(ui, graph.node(&painter, node, name, on.then_some(color)).intersect(glass));
                    // The disc has room for the short name alone; the hint and screen readers also say when the band is off.
                    let says = if on { name.to_string() } else { off(name) };
                    ui.ctx().accesskit_node_builder(node.edit.response.id, |node| node.set_label(says.as_str()));
                    node.edit.response.clone().on_hover_text(says);
                }
            }
            shown
        };
        match skin {
            Some(skin) => {
                let shown = skin.display(|| graph(ui));
                skin.glare(ui.painter(), glass, true);
                shown
            }
            None => graph(ui),
        }
    } else {
        let curve = PlotCurve::new(move |f| curve_at(&table, f), revision);
        plot.curve(curve).show(ui)
    };
    let wheeled = wheel_run(ui, (tid, slot), view, &shown.nodes);
    // Which insert is in the slot: a drag that began on another one, put in its place since, writes nothing to this one.
    let instance = app.engine.state_generation(tid, slot);
    for (band, out) in view.bands.iter().zip(&shown.nodes) {
        let id = egui::Id::unique(("eq_move_written", tid.0, slot, band.freq));
        if out.edit.events.began() {
            ui.data_mut(|d| d.insert_temp(id, MoveState { instance: Some(instance), ..MoveState::default() }));
        } else if out.edit.events.ended().is_some() && out.edit.events.landed().is_none() {
            ui.data_mut(|d| d.remove::<MoveState>(id));
        }
    }
    let changes: Vec<(&EqBand, &NodeOutput, bool, Change)> = view
        .bands
        .iter()
        .zip(&shown.nodes)
        .zip(&by_rim)
        .filter_map(|((band, out), by_rim)| change(info, band, &params, out).map(|change| (band, out, *by_rim, change)))
        .collect();
    for (band, out, by_rim, change) in changes {
        // A change that sets nothing (a drag held at a band's end) is no edit: it only closes this node's
        // own step. A step held by something else (an automation pass) goes on.
        // Escape cancels only this node's move gesture, and so does letting go where the drag began.
        // Check both even when this pass sets nothing, since the still-open gesture can own a no-op Undo step.
        let run = if change.what == "q" { wheeled } else { 0 };
        let merge = format!("eq_node:{}:{slot}:{}:{}:{run}", tid.0, band.freq, change.what);
        let escaped = change.what == "move" && matches!(out.edit.events.ended(), Some(EditEvent::Cancel { reason: CancelReason::Escape, .. }));
        let move_id = egui::Id::unique(("eq_move_written", tid.0, slot, band.freq));
        let mut moving = ui.data(|d| d.get_temp::<MoveState>(move_id)).unwrap_or_default();
        if change.what == "move" && moving.instance.is_some_and(|began_on| began_on != instance) {
            if escaped || change.ends {
                ui.data_mut(|d| d.remove::<MoveState>(move_id));
            }
            continue;
        }
        moving.split |= change.what == "move" && moving.start.is_some() && app.engine.merge_key() != Some(merge.as_str());
        let stored = [Some(band.freq), band.gain].map(|id| id.map_or(0.0, value));
        let returned = change.what == "move" && change.ends && moving.start.is_some_and(|start| change.lands_at(band, stored, start, by_rim));
        if (escaped || returned) && !moving.split {
            let edit = &app.engine.session().edit;
            let (selections, zoom) = ((edit.selection, edit.timeline_selection), edit.zoom);
            if app.engine.cancel_merge(&merge) {
                // A live playback stop can move the insertion point during this gesture, and with it where
                // Play starts. The merge restores its starting document, so retain independent selection
                // and view changes.
                let edit = &app.engine.session().edit;
                if (edit.selection, edit.timeline_selection) != selections {
                    let edit = &mut app.engine.session_mut().edit;
                    (edit.selection, edit.timeline_selection) = selections;
                }
                if app.engine.session().edit.zoom != zoom {
                    *app.engine.zoom_mut() = zoom;
                }
                ui.data_mut(|d| d.remove::<MoveState>(move_id));
                continue;
            }
        }
        if !change.params.is_empty() {
            for (id, value) in &change.params {
                if let Some(value) = value.as_f64() {
                    app.touch_panel_param(tid, slot, id, value as f32);
                }
            }
            // If the engine no longer owns the merge, keep the plotted restoration as an ordinary change.
            match app.engine.execute_merged("mix.insert_params", &json!({"track": tid.0, "slot": slot, "params": change.params}), &merge) {
                Ok(_) if change.what == "move" => moving.start = moving.start.or(Some(stored)),
                Err(e) => app.ui.status = format!("{}: {}", info.name, crate::localization::error_text(&e.to_string())),
                _ => {}
            }
        }
        if change.what == "move" {
            if escaped || change.ends {
                ui.data_mut(|d| d.remove::<MoveState>(move_id));
            } else if moving.start.is_some() || moving.instance.is_some() {
                ui.data_mut(|d| d.insert_temp(move_id, moving));
            }
        }
        if change.ends && app.engine.merge_key() == Some(merge.as_str()) {
            app.engine.end_merge();
        }
    }
}

/// The count of the wheel's runs over this equalizer's nodes: a run lasts while the pointer stays on
/// the node the wheel last turned, so turns after the pointer left are an undo step of their own.
fn wheel_run(ui: &Ui, key: (TrackId, usize), view: &EqView, nodes: &[NodeOutput]) -> u64 {
    let id = egui::Id::unique(("eq_wheel", key.0.0, key.1));
    let (mut on, mut run) = ui.data(|d| d.get_temp::<(Option<&'static str>, u64)>(id)).unwrap_or_default();
    for (band, out) in view.bands.iter().zip(nodes) {
        if on == Some(band.freq) && !out.edit.response.contains_pointer() {
            on = None;
            run += 1;
        }
        if out.wheel != 0 {
            on = Some(band.freq);
        }
    }
    ui.data_mut(|d| d.insert_temp(id, (on, run)));
    run
}

/// A node's move while it goes on.
#[derive(Clone, Copy, Default)]
struct MoveState {
    /// The band's stored frequency and gain before the move's first edit; `None` until it makes one.
    start: Option<[f32; 2]>,
    /// Another edit came between the move's own, so it no longer owns one undo step.
    split: bool,
    /// Which insert the move began on (`Engine::state_generation`); `None` for a key step, which is one edit.
    instance: Option<u64>,
}

/// The parameters one node changes in one pass, and whether that ends its undo step.
struct Change {
    params: Map<String, Value>,
    /// What the change edits ("move", "q", "on"): steps of different kinds stay apart.
    what: &'static str,
    ends: bool,
}

impl Change {
    /// Whether this change leaves `band`, whose frequency and gain are `stored`, at `start`. A rim's drag (`exact`) is
    /// not on the node's grid, so a value it leaves a little off `start` is an edit, not the way back.
    fn lands_at(&self, band: &EqBand, stored: [f32; 2], start: [f32; 2], exact: bool) -> bool {
        let set = |id: Option<&str>| id.and_then(|id| self.params.get(id)).and_then(Value::as_f64).map(|v| v as f32);
        let to = [set(Some(band.freq)).unwrap_or(stored[0]), set(band.gain).unwrap_or(stored[1])];
        // A node's drag lands on its grid, so a start between two grid points comes back up to half a step off.
        // Reading a frequency back off the plot can round its last digit.
        to.into_iter().zip(start).zip(NODE_STEP).all(|((to, start), step)| {
            let rounding = (f64::from(start.abs()) * 1e-6).max(f64::from(f32::EPSILON));
            let room = if exact { 0.0 } else { step / 2.0 };
            (f64::from(to) - f64::from(start)).abs() <= room + rounding
        })
    }
}

/// What `band`'s node did this pass, as the band's parameters: a drag or key move sets its frequency
/// (and gain, when the band has one), the wheel its Q, a double click its switch.
fn change(info: &PluginInfo, band: &EqBand, params: &[(&str, f32)], out: &NodeOutput) -> Option<Change> {
    let value = |id: &str| params.iter().find(|(k, _)| *k == id).map(|(_, v)| *v).or_else(|| info.param(id).map(|p| p.default));
    let mut set = Map::new();
    if let Some([Mixed::Same(freq), gain]) = out.edit.events.landed() {
        put(&mut set, info, band.freq, *freq as f32, value(band.freq));
        if let (Some(id), Mixed::Same(gain), true) = (band.gain, gain, band.has_gain(info, params)) {
            put(&mut set, info, id, *gain as f32, value(id));
        }
        // A key step is a step of its own; a drag is one step until it ends.
        let ends = out.edit.events.ended().is_some();
        return Some(Change { params: set, what: "move", ends });
    }
    if out.wheel != 0
        && let Some(q) = band.width(info, params)
        && let Some(now) = value(q.id)
    {
        // From the width that counts: a shelf's is limited lower than the bell's it may still hold.
        let to = q.clamp(q.clamp(now) * Q_PER_NOTCH.powi(out.wheel));
        put(&mut set, info, q.id, to, Some(now));
        return (!set.is_empty()).then_some(Change { params: set, what: "q", ends: false });
    }
    if out.toggled
        && let Some(on) = band.on
    {
        let now = value(on).unwrap_or(0.0);
        put(&mut set, info, on, if now >= 0.5 { 0.0 } else { 1.0 }, Some(now));
        return Some(Change { params: set, what: "on", ends: true });
    }
    None
}

/// Puts `id` at `to`, clamped to its range, into `set` when that differs from `now`.
fn put(set: &mut Map<String, Value>, info: &PluginInfo, id: &'static str, to: f32, now: Option<f32>) {
    let Some(param) = info.param(id) else { return };
    let to = param.clamp(to);
    if now.is_none_or(|now| (now - to).abs() > f32::EPSILON) {
        set.insert(id.to_string(), json!(to));
    }
}

/// The ranges a band's node keeps inside: its frequency's and its gain's (`[low, high]` of each).
fn limits(info: &PluginInfo, band: &EqBand) -> [f64; 4] {
    let range = |id: Option<&str>| id.and_then(|id| info.param(id)).map_or([f64::MIN, f64::MAX], |p| [f64::from(p.min), f64::from(p.max)]);
    let [f_lo, f_hi] = range(Some(band.freq));
    let [g_lo, g_hi] = range(band.gain);
    [f_lo, f_hi, g_lo, g_hi]
}

/// A node's value kept inside its band's ranges, so a drag past a band's end holds the node there
/// instead of ending the drag.
fn keep_inside(limits: &[f64; 4], value: &NodeValue) -> Validity<NodeValue> {
    let clamp = |v: Mixed<f64>, lo: f64, hi: f64| match v {
        Mixed::Same(v) => Mixed::Same(v.clamp(lo, hi)),
        mixed => mixed,
    };
    let kept = [clamp(value[0], limits[0], limits[1]), clamp(value[1], limits[2], limits[3])];
    if kept == *value { Validity::Ok } else { Validity::Fix(kept) }
}

/// A frequency and a gain kept inside `limits`.
fn inside(limits: &[f64; 4], [freq, gain]: [f64; 2]) -> [f64; 2] {
    [freq.clamp(limits[0], limits[1]), gain.clamp(limits[2], limits[3])]
}

/// What the band `name` is called while it is off.
fn off(name: &str) -> String {
    format!("{name}, {}", crate::localization::text("Off"))
}

/// The equalizer's values with every band but `n` doing nothing, and its levels in and out at 0 dB.
fn alone<'a>(info: &'a PluginInfo, view: &EqView, n: usize, params: &[(&'a str, f32)]) -> Vec<(&'a str, f32)> {
    let own = view.bands.get(n).map_or([None, None], |band| [band.gain, band.on]);
    let switches: Vec<&str> = view.bands.iter().filter_map(|band| band.on).collect();
    info.params
        .iter()
        .map(|p| {
            let quiet = (p.unit == Unit::Db || switches.contains(&p.id)) && !own.contains(&Some(p.id));
            let held = params.iter().find(|(id, _)| *id == p.id).map_or(p.default, |(_, v)| *v);
            (p.id, if quiet { 0.0 } else { held })
        })
        .collect()
}

/// The frequency a share `t` (0 to 1) of the way along the curve's range, in octaves.
fn curve_hz(t: f32) -> f32 {
    CURVE_HZ.0 * (CURVE_HZ.1 / CURVE_HZ.0).powf(t)
}

/// The response sampled over the curve's range, kept while `revision` stays the same, so a plot
/// drawn at every pixel column computes the equalizer once per change, not once per column.
fn curve_table(ui: &Ui, key: (TrackId, usize, Option<usize>), revision: u64, sample: impl FnOnce() -> Vec<f32>) -> Arc<Vec<f32>> {
    let id = egui::Id::unique(("eq_curve", key.0.0, key.1, key.2));
    if let Some((kept, table)) = ui.data(|d| d.get_temp::<(u64, Arc<Vec<f32>>)>(id))
        && kept == revision
    {
        return table;
    }
    let table = Arc::new(sample());
    ui.data_mut(|d| d.insert_temp(id, (revision, Arc::clone(&table))));
    table
}

/// The curve at `hz` (the plot asks only inside the sampled range; a frequency a rounding past an end takes that end's
/// sample).
fn curve_at(table: &[f32], hz: f64) -> Option<f64> {
    let (lo, hi) = (f64::from(CURVE_HZ.0), f64::from(CURVE_HZ.1));
    (table.len() >= 2 && hz.is_finite()).then(|| f64::from(level_at(table, ((hz.clamp(lo, hi) / lo).ln() / (hi / lo).ln()) as f32)))
}

/// The curve at a share `t` (0 to 1) of the way along its range, between the two samples around it.
fn level_at(table: &[f32], t: f32) -> f32 {
    let at = t.clamp(0.0, 1.0) * table.len().saturating_sub(1) as f32;
    let i = at as usize;
    let from = table.get(i).copied().unwrap_or(0.0);
    let to = table.get(i + 1).copied().unwrap_or(from);
    from + (to - from) * at.fract()
}

/// The curve's revision: it changes whenever a value the curve is drawn from does.
fn revision(params: &[(&str, f32)], sample_rate: f32) -> u64 {
    let mut hasher = DefaultHasher::new();
    for (id, value) in params {
        id.hash(&mut hasher);
        value.to_bits().hash(&mut hasher);
    }
    sample_rate.to_bits().hash(&mut hasher);
    hasher.finish()
}
