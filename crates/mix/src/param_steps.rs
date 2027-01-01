//! Plugin parameters under automation, read inside the block. Built-in plugins take a parameter
//! for a whole `process` call, so where a lane moves the mixer runs them in short calls. A hosted
//! plugin always gets the whole block, and the values in it if its format has a way. The steps
//! lie on the timeline, not in the block: every block size, playback and a bounce read the same
//! values at the same samples.

use super::send_automation::Clock;
use super::strip::{PluginSlot, apply_params_at};
use soundcraft_model::{AutomationLane, Insert, Track};
use soundcraft_time::Samples;

/// Longest stretch of the timeline that shares one value of a moving lane.
pub(crate) const PARAM_STEP: usize = 64;
const STEP: Samples = PARAM_STEP as Samples;

/// The room [`run_plugin`] needs for one step on a strip of `ch` channels. An instrument plays in stereo on a mono track too.
pub(crate) fn room(ch: usize) -> Vec<Vec<f32>> {
    vec![vec![0.0; PARAM_STEP]; ch.max(2)]
}

/// The step that `pos` lies in: where the lanes are read for it, and where the next one starts. A
/// step is a [`PARAM_STEP`] cell of the timeline, cut once at the last breakpoint inside it: a
/// jump lands on its own sample unless another breakpoint follows it in the cell, and crowded
/// breakpoints can't make more than two steps of one.
pub(crate) fn step_at<'a>(lanes: impl Iterator<Item = &'a AutomationLane>, pos: Samples) -> (Samples, Samples) {
    let start = pos.div_euclid(STEP).saturating_mul(STEP);
    let end = start.saturating_add(STEP);
    let last = |l: &AutomationLane| l.points.partition_point(|p| p.at < end).checked_sub(1).and_then(|i| l.points.get(i)).map(|p| p.at);
    match lanes.filter_map(last).max().filter(|&at| at > start) {
        Some(cut) if pos >= cut => (cut, end),
        Some(cut) => (start, cut),
        None => (start, end),
    }
}

/// Whether a lane has more than one value from the step `pos` lies in to `end`.
fn moves<'a>(lanes: impl Iterator<Item = &'a AutomationLane> + Clone, pos: Samples, end: Samples) -> bool {
    let (from, _) = step_at(lanes.clone(), pos);
    lanes.into_iter().any(|l| {
        let first = l.points.partition_point(|p| p.at <= from).saturating_sub(1);
        let mut values = l.points.iter().skip(first).scan(false, |past, p| {
            let taken = !*past;
            *past = p.at >= end;
            taken.then_some(p.value.to_bits())
        });
        values.next().is_some_and(|a| values.any(|b| b != a))
    })
}

/// What a plugin said about itself in a block.
pub(crate) struct Ran {
    pub(crate) latency: usize,
    pub(crate) gain_reduction_db: f32,
    pub(crate) least_reduction_db: f32,
}

/// Runs the plugin of slot `i` over a block of `buf`, whose sound `clock` places on the timeline;
/// `apply_params` has set its parameters for the first sample. `steps` holds [`PARAM_STEP`] frames of at
/// least as many channels.
pub(crate) fn run_plugin(
    slot: &mut PluginSlot,
    ins: &Insert,
    t: &Track,
    i: usize,
    (clock, frames, playing): (Clock, usize, bool),
    buf: &mut [Vec<f32>],
    steps: &mut [Vec<f32>],
) -> Ran {
    let (pos, end) = (clock.at(0), clock.at(frames));
    // While stopped the position stands still, and so do the lanes.
    let moving = playing && frames > 0 && moves(slot.driving(t), pos, end);
    let stepped = moving && !super::is_third_party(&ins.plugin);
    if moving && !stepped && slot.plugin.takes_points() {
        let mut at = step_at(slot.driving(t), pos).1;
        while at < end {
            apply_params_at(slot, ins, t, i, (pos, clock.frame(at)), at);
            at = step_at(slot.driving(t), at).1;
        }
    }
    let (Some(steps), true) = (steps.get_mut(..buf.len()), stepped) else {
        slot.plugin.process(buf, frames);
        return Ran {
            latency: slot.plugin.latency(),
            gain_reduction_db: slot.plugin.gain_reduction_db(),
            least_reduction_db: slot.plugin.least_gain_reduction_db(),
        };
    };
    // The block was lined up with the latency at its start (`note_insert_latency`).
    let latency = slot.plugin.latency();
    let (mut gain_reduction_db, mut least) = (0.0f32, f32::INFINITY);
    let mut done = 0;
    while done < frames {
        let at = clock.at(done);
        if done > 0 {
            apply_params_at(slot, ins, t, i, (pos, done), at);
        }
        let (_, next) = step_at(slot.driving(t), at);
        let n = clock.frame(next).saturating_sub(done).clamp(1, PARAM_STEP).min(frames - done);
        for (step, c) in steps.iter_mut().zip(buf.iter()) {
            if let (Some(d), Some(s)) = (step.get_mut(..n), c.get(done..done + n)) {
                d.copy_from_slice(s);
            }
        }
        slot.plugin.process(steps, n);
        gain_reduction_db = gain_reduction_db.max(slot.plugin.gain_reduction_db());
        least = least.min(slot.plugin.least_gain_reduction_db());
        for (step, c) in steps.iter().zip(buf.iter_mut()) {
            if let (Some(d), Some(s)) = (c.get_mut(done..done + n), step.get(..n)) {
                d.copy_from_slice(s);
            }
        }
        done += n;
    }
    Ran { latency, gain_reduction_db, least_reduction_db: least.min(gain_reduction_db) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use soundcraft_model::{AutoParam, AutomationPoint};

    fn lane(points: &[(Samples, f32)]) -> AutomationLane {
        let mut l = AutomationLane::new(AutoParam::Volume);
        l.points = points.iter().map(|&(at, value)| AutomationPoint { at, value }).collect();
        l
    }

    /// Every sample belongs to the step that the previous one says comes next, also before zero, at
    /// the ends of the timeline and with breakpoints on every sample.
    #[test]
    fn steps_cover_the_timeline_and_always_move_on() {
        let crowded: Vec<_> = (0..200).map(|i| (i, i as f32)).collect();
        for points in [&[][..], &[(-10, 0.0), (70, 1.0), (71, 0.0)], &crowded, &[(Samples::MIN, 0.0), (Samples::MAX, 1.0)]] {
            let l = lane(points);
            for from in [-200, Samples::MIN, Samples::MAX - 300] {
                let mut pos = from;
                for _ in 0..8 {
                    let (at, next) = step_at(std::iter::once(&l), pos);
                    assert!(at <= pos && next >= pos && next.saturating_sub(at) <= STEP, "{at} {pos} {next}");
                    if next == Samples::MAX {
                        break;
                    }
                    assert!(next > pos);
                    pos = next;
                }
            }
        }
    }

    #[test]
    fn only_a_lane_that_changes_in_the_block_moves() {
        let l = lane(&[(100, 1.0), (500, 1.0), (900, 2.0), (1_000, 2.0)]);
        let moving = |from, to| moves(std::iter::once(&l), from, to);
        assert!(!moving(0, 100) && !moving(128, 448) && !moving(960, 5_000));
        assert!(moving(448, 520) && moving(600, 700) && moving(0, 5_000));
    }
}
