use super::gain_line::SLIDE;
use super::layout::{sample_at, x_of};
use super::{Align2, AutoParam, Color32, Pos2, Rect, Samples, Session, Shape, Stroke, Tokens, Track, TrackKind, pos2, regular};
use soundcraft_model::TrackPlugins;

/// What the lane's line and breakpoints are: its view's, or the volume's trim while View › Automation › Trim Playlist is on.
pub(super) fn viewed(s: &Session, track: &Track) -> Option<AutoParam> {
    soundcraft_model::parse_auto_param(&track.view).map(|p| or_trim(s, p))
}

fn or_trim(s: &Session, p: AutoParam) -> AutoParam {
    if p == AutoParam::Volume && s.edit.flag("view.automation.trim_playlist") { soundcraft_engine::cmd::trim_param() } else { p }
}

fn is_trim(p: &AutoParam) -> bool {
    matches!(p, AutoParam::Plugin { slot: u8::MAX, param } if param == "trim")
}

/// The lane's automation: the line that is edited over those that explain it, the volume it trims and what both come to (View ›
/// Automation › Composite Playlist).
pub(super) fn draw_automation(painter: &egui::Painter, s: &Session, track: &Track, p: &AutoParam, tl: Rect, lane: Rect) {
    let t = Tokens::current();
    if is_trim(p) {
        let volume = line_of(s, track, &AutoParam::Volume, tl, lane);
        painter.add(Shape::line(volume, Stroke::new(1.0, t.automation_line.gamma_multiply(0.45))));
        painter.hline(lane.x_range(), auto_y(lane, TRIM_RANGE, 0.0), Stroke::new(1.0, TRIM_COLOR.gamma_multiply(0.3)));
    }
    if (is_trim(p) || *p == AutoParam::Volume) && s.edit.flag("view.automation.composite_playlist") {
        composite(painter, s, track, tl, lane);
    }
    draw_line(painter, s, track, p, tl, lane, if is_trim(p) { TRIM_COLOR } else { t.automation_line });
}

/// dB a trim lane shows either way.
const TRIM_RANGE: (f32, f32) = (-24.0, 24.0);
const TRIM_COLOR: Color32 = Color32::from_rgb(255, 214, 64);
const COMPOSITE_COLOR: Color32 = Color32::from_rgb(110, 220, 255);

/// The volume with its trim, as it is played.
fn composite(painter: &egui::Painter, s: &Session, track: &Track, tl: Rect, lane: Rect) {
    let trim = soundcraft_engine::cmd::trim_param();
    let at = |p: &AutoParam, at: Samples| {
        let set = set_value(track, p);
        track.lane(p).filter(|l| !l.points.is_empty()).map_or(set, |l| l.value_at(at, set))
    };
    let both = |x: Samples| at(&AutoParam::Volume, x) + at(&trim, x);
    let (from, to) = (sample_at(s, tl, lane.min.x), sample_at(s, tl, lane.max.x));
    let points = [&AutoParam::Volume, &trim].into_iter().filter_map(|p| track.lane(p)).flat_map(|l| &l.points).map(|p| p.at);
    // A step holds up to the sample before it.
    let mut times: Vec<Samples> = points.flat_map(|x| [x - 1, x]).filter(|x| *x > from && *x < to).chain([from, to]).collect();
    times.sort_unstable();
    times.dedup();
    let line = times.into_iter().map(|x| pos2(x_of(s, tl, x), auto_y(lane, lane_range(track, &AutoParam::Volume), both(x)))).collect();
    painter.add(Shape::line(line, Stroke::new(2.5, COMPOSITE_COLOR)));
    painter.text(
        lane.right_top() + egui::vec2(-6.0, 9.0),
        Align2::RIGHT_CENTER,
        crate::localization::text("Composite"),
        regular(10.0),
        COMPOSITE_COLOR,
    );
}

fn line_of(s: &Session, track: &Track, p: &AutoParam, tl: Rect, lane: Rect) -> Vec<Pos2> {
    let range = lane_range(track, p);
    let def = set_value(track, p);
    let yv = |v: f32| auto_y(lane, range, v);
    let lanes = track.lane(p);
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
    pts.iter().map(|(x, y)| pos2(*x, *y)).collect()
}

fn draw_line(painter: &egui::Painter, s: &Session, track: &Track, p: &AutoParam, tl: Rect, lane: Rect, color: Color32) {
    let t = Tokens::current();
    painter.add(Shape::line(line_of(s, track, p, tl, lane), Stroke::new(1.5, color)));
    if let Some(l) = track.lane(p) {
        let range = lane_range(track, p);
        let yv = |v: f32| auto_y(lane, range, v);
        for pt in &l.points {
            let x = x_of(s, tl, pt.at);
            if x > lane.min.x - 4.0 && x < lane.max.x + 4.0 {
                painter.circle(pos2(x, yv(pt.value)), 3.0, Color32::from_rgb(40, 40, 40), Stroke::new(1.5, color));
            }
        }
    }
    painter.text(pos2(lane.min.x + 6.0, lane.min.y + 9.0), Align2::LEFT_CENTER, super::tracks::param_label(track, p), regular(10.0), t.text_dim);
}

/// What a control is set to: a lane without automation runs there.
fn set_value(track: &Track, p: &AutoParam) -> f32 {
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
    } else if is_trim(p) {
        TRIM_RANGE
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

/// The automation a track's lane draws: its view's, or volume on the tracks that always show it.
pub(super) fn shown_automation(s: &Session, track: &Track) -> Option<AutoParam> {
    viewed(s, track).or_else(|| matches!(track.kind, TrackKind::Master | TrackKind::Aux | TrackKind::Vca).then(|| or_trim(s, AutoParam::Volume)))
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
