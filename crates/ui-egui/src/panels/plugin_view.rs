//! The view drawn above a built-in plugin's parameters, from the plugin's own description
//! (`soundcraft_dsp::PluginView`): an equalizer's response with a node per band.
//!
//! Every change goes through `mix.insert_params`, the command the parameter list and presets use, so
//! the control channel, the CLI and agents reach the same values; a node's drag is one undo step.

use std::hash::{DefaultHasher, Hash, Hasher};

use craft_audio::ui::response::{NodeOutput, PlotAxis, PlotCurve, PlotKind, PlotNode, ResponsePlot};
use craft_behavior::Mixed;
use craft_ui::contract::{Bind, Show as _, Validity};
use serde_json::{Map, Value, json};
use soundcraft_dsp::{EqBand, EqView, PluginInfo};
use soundcraft_model::{Insert, TrackId};

use super::{SoundApp, Ui};

/// The gain axis of the response, in dB: the bands' gain range.
const GAIN_RANGE: f64 = 24.0;
/// The distance between the gain axis's labelled lines, in dB.
const GAIN_STEP: f64 = 6.0;
/// How far one wheel notch over a node turns its band's Q: a sixth of an octave's ratio.
const Q_PER_NOTCH: f32 = 1.122_462;

/// A node's value: its band's frequency across and its gain up.
type NodeValue = [Mixed<f64>; 2];

/// The response plot of the equalizer in `slot` of track `tid`, with a node per band. A drag moves a
/// band's frequency and gain, the wheel turns its Q, and a double click flips a band's switch.
pub(super) fn eq_view(app: &mut SoundApp, ui: &mut Ui, tid: TrackId, slot: usize, info: &'static PluginInfo, view: &'static EqView, ins: &Insert) {
    let params: Vec<(&str, f32)> = ins.params.iter().map(|(k, v)| (k.as_str(), *v)).collect();
    let sample_rate = app.engine.session().sample_rate.as_f64() as f32;
    let value = |id: &str| params.iter().find(|(k, _)| *k == id).map(|(_, v)| *v).or_else(|| info.param(id).map(|p| p.default)).unwrap_or(0.0);
    let nodes = view
        .bands
        .iter()
        .map(|band| {
            let has_gain = band.has_gain(info, &params);
            let gain = band.gain.filter(|_| has_gain).map_or(0.0, |g| f64::from(value(g)));
            let at: NodeValue = [Mixed::Same(f64::from(value(band.freq))), Mixed::Same(gain)];
            let node = PlotNode::new(band.freq, crate::localization::text(band.label), Bind::given(at).check_with(limits(info, band), keep_inside))
                .on(band.is_on(info, &params))
                .step(1.0, 0.1);
            if has_gain { node } else { node.fixed_y() }
        })
        .collect();
    let curve =
        PlotCurve::new(|f| (view.response)(&params, &[f as f32], sample_rate).first().map(|db| f64::from(*db)), revision(&params, sample_rate));
    let shown = ResponsePlot::new(crate::localization::text("Frequency response"), PlotAxis::LogFrequency, -GAIN_RANGE..=GAIN_RANGE)
        .y_step(GAIN_STEP)
        .kind(PlotKind::Editor)
        .curve(curve)
        .nodes(nodes)
        .show(ui);
    let changes: Vec<(&EqBand, Change)> =
        view.bands.iter().zip(&shown.nodes).filter_map(|(band, out)| change(info, band, &params, out).map(|c| (band, c))).collect();
    for (band, change) in changes {
        let merge = format!("eq_node:{}:{slot}:{}:{}", tid.0, band.freq, change.what);
        let _ = app.engine.execute_merged("mix.insert_params", &json!({"track": tid.0, "slot": slot, "params": change.params}), &merge);
        if change.ends {
            app.engine.end_merge();
        }
    }
}

/// The parameters one node changes in one pass, and whether that ends its undo step.
struct Change {
    params: Map<String, Value>,
    /// What the change edits ("move", "q", "on"): steps of different kinds stay apart.
    what: &'static str,
    ends: bool,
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
        return (!set.is_empty() || ends).then_some(Change { params: set, what: "move", ends });
    }
    if out.wheel != 0
        && let Some(q) = band.q
        && let Some(now) = value(q)
    {
        put(&mut set, info, q, now * Q_PER_NOTCH.powi(out.wheel), Some(now));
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
