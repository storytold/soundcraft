use super::gain_line::SLIDE;
use super::layout::{sample_at, x_of};
use super::{Align2, AutoParam, Pos2, Rect, Samples, Session, Shape, Stroke, Tokens, Track, TrackKind, pos2, regular};
use soundcraft_model::TrackPlugins;

pub(super) fn draw_automation(
    painter: &egui::Painter,
    s: &Session,
    track: &Track,
    p: &AutoParam,
    rects: (Rect, Rect),
    stroke: Option<&[(Samples, f32)]>,
    writing_trim: bool,
) {
    let (tl, lane) = rects;
    let t = Tokens::current();
    let range = lane_range(track, p);
    let def = set_value(track, p);
    let yv = |v: f32| auto_y(lane, range, v);
    // Render the same replacement curve that will be written on release, without
    // changing the document, audio automation or Undo history during the drag.
    let preview = stroke.filter(|points| !points.is_empty()).map(|points| preview_stroke(track, p, points));
    let lanes = preview.as_ref().or_else(|| track.lane(p));
    let pts: Vec<(f32, f32)> = match lanes {
        Some(l) if !l.points.is_empty() => {
            let mut v: Vec<(f32, f32)> = Vec::new();
            v.push((lane.min.x, yv(l.value_at(sample_at(s, tl, lane.min.x), def))));
            for pt in &l.points {
                let x = x_of(s, tl, pt.at);
                if x > lane.min.x && x < lane.max.x {
                    v.push((x, yv(pt.value)));
                }
            }
            v.push((lane.max.x, yv(l.value_at(sample_at(s, tl, lane.max.x), def))));
            v
        }
        _ => vec![(lane.min.x, yv(def)), (lane.max.x, yv(def))],
    };
    let line: Vec<Pos2> = pts.iter().map(|(x, y)| pos2(*x, *y)).collect();
    let trim_param = crate::app::volume_trim_param();
    let offset_ink = t.cleanq.warn;
    let overlay = track.lane(&trim_param).filter(|l| *p == AutoParam::Volume && !l.points.is_empty());
    let ink = if *p == trim_param { offset_ink } else { t.automation_line };
    if let Some(trim) = overlay {
        // Sample both curves at the same times. Bound drawing work by the visible width.
        let width = lane.width().ceil().clamp(1.0, 8192.0) as usize;
        let mut offsets = Vec::with_capacity(width + 1);
        let mut result = Vec::with_capacity(width + 1);
        for i in 0..=width {
            let x = lane.left() + lane.width() * i as f32 / width as f32;
            let at = sample_at(s, tl, x);
            let delta = trim.value_at(at, 0.0);
            let base = lanes.map_or(def, |l| l.value_at(at, def));
            offsets.push(pos2(x, yv(delta)));
            result.push(pos2(x, yv(base + delta)));
        }
        painter.add(Shape::line(result, Stroke::new(1.5, t.cleanq.accent)));
        painter.add(Shape::line(offsets, Stroke::new(1.5, if writing_trim { t.cleanq.danger } else { offset_ink })));
    }
    painter.add(Shape::line(line, Stroke::new(1.5, ink)));
    if let Some(l) = lanes {
        for pt in &l.points {
            let x = x_of(s, tl, pt.at);
            if x > lane.min.x - 4.0 && x < lane.max.x + 4.0 {
                painter.circle(pos2(x, yv(pt.value)), 3.0, t.playlist_lane, Stroke::new(1.5, ink));
            }
        }
    }
    painter.text(pos2(lane.min.x + 6.0, lane.min.y + 9.0), Align2::LEFT_CENTER, super::tracks::param_label(track, p), regular(10.0), t.text_dim);
}

/// Apply the same sorted, retrace-aware stroke and range clearing as the commit path.
pub(super) fn preview_stroke(track: &Track, param: &AutoParam, points: &[(Samples, f32)]) -> soundcraft_model::AutomationLane {
    let mut lane = track.lane(param).cloned().unwrap_or_else(|| soundcraft_model::AutomationLane::new(param.clone()));
    // Once normalized, a stroke covers a single interval, including its endpoints.
    // Build its points separately, retaining the same value bounds as the engine's
    // set_point, then replace that interval once instead of scanning the whole
    // existing lane for each new sample, on every frame of the drag.
    let mut stroke = soundcraft_model::AutomationLane::new(param.clone());
    for (at, value) in super::drag::stroke_curve(points) {
        stroke.set_point(at, value);
    }
    if let Some((first, last)) = stroke.points.first().zip(stroke.points.last()) {
        let from = lane.points.partition_point(|p| p.at < first.at);
        let to = lane.points.partition_point(|p| p.at <= last.at);
        drop(lane.points.splice(from..to, stroke.points));
    }
    lane
}

/// What a control is set to: a lane without automation runs there.
fn set_value(track: &Track, p: &AutoParam) -> f32 {
    if *p == crate::app::volume_trim_param() {
        return 0.0;
    }
    let m = &track.mixer;
    let send = |i: u8| m.sends.get(usize::from(i)).and_then(Option::as_ref);
    let switch = |on: bool| f32::from(u8::from(on));
    match p {
        AutoParam::Volume => m.volume_db,
        AutoParam::Pan(i) => m.pan.get(usize::from(*i)).copied().unwrap_or(0.0),
        AutoParam::Mute => switch(m.mute),
        AutoParam::SendLevel(i) => send(*i).map_or(-144.0, |s| s.level_db),
        AutoParam::SendPan(i) => send(*i).map_or(0.0, |s| s.pan),
        AutoParam::SendMute(i) => switch(send(*i).is_some_and(|s| s.mute)),
        AutoParam::Plugin { slot, param } => {
            let Some(ins) = track.plugin_at(*slot) else { return 0.0 };
            let default = || crate::mix_window::plugin_info(&ins.plugin).and_then(|i| i.param(param)).map_or(0.0, |x| x.default);
            ins.params.get(param).copied().unwrap_or_else(default)
        }
    }
}

/// The values an automation lane spans, bottom to top.
pub(super) fn lane_range(track: &Track, p: &AutoParam) -> (f32, f32) {
    if matches!(p, AutoParam::Volume | AutoParam::SendLevel(_)) {
        (-60.0, 12.0)
    } else if matches!(p, AutoParam::Plugin { .. }) {
        plugin_range(track, p)
    } else {
        let (lo, hi, _) = p.range();
        (lo, hi)
    }
}

fn auto_y(lane: Rect, (lo, hi): (f32, f32), v: f32) -> f32 {
    let k = ((v.clamp(lo, hi) - lo) / (hi - lo).max(1e-6)).clamp(0.0, 1.0);
    lane.max.y - 4.0 - k * (lane.height() - 8.0)
}

/// The value a breakpoint gets that was `start` and is dragged up by `up` points. One that lies outside the range the
/// lane shows is drawn at the lane's edge: it keeps its value until it is clearly dragged into the range, and then
/// follows the pointer from that edge.
pub(super) fn dragged_value(lane: Rect, (lo, hi): (f32, f32), start: f32, up: f32) -> f32 {
    let drawn = start.clamp(lo, hi);
    if drawn != start && up * (drawn - start).signum() < SLIDE {
        return start;
    }
    (drawn + up * (hi - lo) / (lane.height() - 8.0)).clamp(lo, hi)
}

/// The automation view a track's lane shows and edits. A basic folder has no audio path, so none,
/// whatever view a session file stored on it.
pub(super) fn lane_automation(track: &Track) -> Option<AutoParam> {
    soundcraft_model::parse_auto_param(&track.view).filter(|_| track.kind != TrackKind::BasicFolder)
}

/// Map a Pencil position to the displayed lane range.
pub(super) fn auto_value(lane: Rect, (lo, hi): (f32, f32), y: f32) -> f32 {
    let k = ((lane.max.y - 4.0 - y) / (lane.height() - 8.0)).clamp(0.0, 1.0);
    lo + (hi - lo) * k
}

/// The automation a track's lane draws: its view's, or volume on the tracks that always show it.
pub(super) fn shown_automation(track: &Track) -> Option<AutoParam> {
    lane_automation(track).or_else(|| matches!(track.kind, TrackKind::Master | TrackKind::Aux | TrackKind::Vca).then_some(AutoParam::Volume))
}

/// The drawn breakpoint nearest `pos`, within grabbing distance.
pub(super) fn breakpoint_at(s: &Session, tl: Rect, lane: Rect, track: &Track, p: &AutoParam, pos: Pos2) -> Option<Samples> {
    let range = lane_range(track, p);
    let dist = |at: Samples, v: f32| pos2(x_of(s, tl, at), auto_y(lane, range, v)).distance(pos);
    track
        .lane(p)?
        .points
        .iter()
        .map(|pt| (pt.at, dist(pt.at, pt.value)))
        .filter(|(_, d)| *d <= 6.0)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(at, _)| at)
}

pub(super) fn plugin_range(track: &Track, p: &AutoParam) -> (f32, f32) {
    if *p == crate::app::volume_trim_param() {
        return (-60.0, 12.0);
    }
    if let AutoParam::Plugin { slot, param } = p
        && let Some(ins) = track.plugin_at(*slot)
        && let Some(info) = crate::mix_window::plugin_info(&ins.plugin)
        && let Some(pi) = info.param(param)
    {
        return (pi.min, pi.max);
    }
    (0.0, 1.0)
}

pub(super) fn automation_id(p: &AutoParam) -> String {
    match p {
        AutoParam::Volume => "volume".into(),
        AutoParam::Pan(0) => "pan".into(),
        AutoParam::Pan(_) => "pan2".into(),
        AutoParam::Mute => "mute".into(),
        AutoParam::SendLevel(i) => format!("send_{}_level", slot_id(*i)),
        AutoParam::SendPan(i) => format!("send_{}_pan", slot_id(*i)),
        AutoParam::SendMute(i) => format!("send_{}_mute", slot_id(*i)),
        AutoParam::Plugin { slot, param } => format!("plugin:{}:{param}", slot_id(*slot)),
    }
}

/// A slot as `soundcraft_model::parse_auto_param` reads it: a letter for 0..=25, the number beyond that.
fn slot_id(i: u8) -> String {
    if i == soundcraft_model::INSTRUMENT_AUTO_SLOT {
        return "instrument".into();
    }
    if i < 26 { char::from(b'a' + i).to_string() } else { i.to_string() }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A lane without points runs at what its control is set to, for the instrument as for inserts.
    #[test]
    fn an_empty_instrument_lane_runs_at_the_stored_value_or_the_default() {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Instrument, soundcraft_model::ChannelFormat::Stereo, None);
        let lane = soundcraft_model::parse_auto_param("plugin:instrument:cutoff").unwrap();
        let track = s.track_mut(t).unwrap();
        track.instrument = None;
        assert!(set_value(track, &lane).abs() < f32::EPSILON, "no instrument");
        track.instrument = Some(soundcraft_model::Insert::new("subtractive_synth"));
        let default = soundcraft_dsp::plugin_info("subtractive_synth").and_then(|i| i.param("cutoff")).unwrap().default;
        assert!(default > 0.0);
        assert!((set_value(track, &lane) - default).abs() < f32::EPSILON);
        track.instrument.as_mut().unwrap().params.insert("cutoff".into(), 800.0);
        assert!((set_value(track, &lane) - 800.0).abs() < f32::EPSILON);
    }
}
