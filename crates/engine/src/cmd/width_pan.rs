//! What becomes of a track's pan, and of its automation, when the track changes between mono and stereo.
//!
//! In the middle, a mono track becomes a stereo one that is panned hard left and right. Panned to a side, the panner of
//! the far channel comes along to that side. The middle between the two panners is where the mono one was, so changing
//! back restores it.

use soundcraft_model::{AutoParam, AutomationLane, AutomationPoint, Track};

/// The left and the right panner of a stereo track for the pan of a mono one.
fn spread(pan: f32) -> [f32; 2] {
    [2.0 * pan.max(0.0) - 1.0, 1.0 + 2.0 * pan.min(0.0)]
}

fn middle(left: f32, right: f32) -> f32 {
    f32::midpoint(left, right)
}

/// Takes the lane of panner `index` off the track; an empty lane doesn't move the pan, so it isn't kept.
fn take_lane(tr: &mut Track, index: u8) -> Option<AutomationLane> {
    let at = tr.automation.iter().position(|lane| lane.param == AutoParam::Pan(index))?;
    Some(tr.automation.remove(at)).filter(|lane| !lane.points.is_empty())
}

/// Spreads the pan automation of a mono track over two panners. Returns their static pan.
pub(super) fn to_stereo(tr: &mut Track) -> Vec<f32> {
    let pan = tr.mixer.pan.first().copied().unwrap_or(0.0);
    let lane = take_lane(tr, 0);
    // A lane that another width left behind.
    take_lane(tr, 1);
    if let Some(lane) = lane {
        let points = with_center_crossings(&lane.points);
        for (index, side) in [(0, 0), (1, 1)] {
            let points = points.iter().map(|p| AutomationPoint { at: p.at, value: spread(p.value)[side] }).collect();
            tr.automation.push(AutomationLane { param: AutoParam::Pan(index), points, enabled: lane.enabled });
        }
    }
    spread(pan).to_vec()
}

/// `points` with one more wherever the line between two of them passes the middle: [`spread`] bends there.
fn with_center_crossings(points: &[AutomationPoint]) -> Vec<AutomationPoint> {
    let mut out: Vec<AutomationPoint> = Vec::with_capacity(points.len());
    for p in points {
        if let Some(last) = out.last().filter(|last| last.value * p.value < 0.0) {
            let part = f64::from(last.value) / (f64::from(last.value) - f64::from(p.value));
            let at = last.at.saturating_add((p.at.saturating_sub(last.at) as f64 * part).round() as i64);
            if at > last.at && at < p.at {
                out.push(AutomationPoint { at, value: 0.0 });
            }
        }
        out.push(*p);
    }
    out
}

/// Joins the pan automation of a stereo track's two panners into that of a mono one. Returns its static pan.
pub(super) fn to_mono(tr: &mut Track) -> Vec<f32> {
    let still = |index: usize, side: f32| tr.mixer.pan.get(index).copied().unwrap_or(side);
    let still = [still(0, -1.0), still(1, 1.0)];
    let lanes = [take_lane(tr, 0), take_lane(tr, 1)];
    let enabled = lanes.iter().flatten().any(|lane| lane.enabled);
    let mut times: Vec<_> = lanes.iter().flatten().flat_map(|lane| lane.points.iter().map(|p| p.at)).collect();
    times.sort_unstable();
    times.dedup();
    let mut points = Vec::with_capacity(times.len());
    for (n, &at) in times.iter().enumerate() {
        // Two points at one time are a jump: the values on both sides of it stay.
        let ends = [0, 1].map(|i| match &lanes[i] {
            Some(lane) => {
                let first = lane.points.get(lane.points.partition_point(|p| p.at < at)).filter(|p| p.at == at);
                // `value_at` gives the first point's value at or before the lane's first time, so the value after
                // a jump is that of the last point at `at`.
                let end = lane.points.partition_point(|p| p.at <= at);
                let last =
                    lane.points.get(..end).and_then(<[_]>::last).filter(|p| p.at == at).map_or_else(|| lane.value_at(at, still[i]), |p| p.value);
                (first.map_or(last, |p| p.value), last)
            }
            None => (still[i], still[i]),
        });
        let [(left, left_after), (right, right_after)] = ends;
        let (before, after) = (middle(left, right), middle(left_after, right_after));
        // What the two panners are read at `at` itself: a lane whose first time holds a jump gives the value before it.
        let read = middle(
            lanes[0].as_ref().map_or(still[0], |lane| lane.value_at(at, still[0])),
            lanes[1].as_ref().map_or(still[1], |lane| lane.value_at(at, still[1])),
        );
        if n > 0 && read.to_bits() != after.to_bits() {
            // The joined lane starts earlier, so it gives the value after a jump at `at`. The jump moves to the next
            // sample instead, which keeps `read` at `at`. A point already at the next sample carries on from there.
            if before.to_bits() != read.to_bits() {
                points.push(AutomationPoint { at, value: before });
            }
            points.push(AutomationPoint { at, value: read });
            let next = at.saturating_add(1);
            if next > at && times.get(n + 1) != Some(&next) {
                points.push(AutomationPoint { at: next, value: after });
            }
            continue;
        }
        if before.to_bits() != after.to_bits() {
            points.push(AutomationPoint { at, value: before });
        }
        points.push(AutomationPoint { at, value: after });
    }
    if !points.is_empty() {
        tr.automation.push(AutomationLane { param: AutoParam::Pan(0), points, enabled });
    }
    // The right panner is gone: a view of its lane would show a lane the track no longer has.
    if soundcraft_model::parse_auto_param(&tr.view) == Some(AutoParam::Pan(1)) {
        tr.view = "pan".into();
    }
    vec![middle(still[0], still[1])]
}
