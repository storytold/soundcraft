//! Drawing a clip's controllers: `midi.ctrl_set` puts points of one controller in the place of what was in a range.

use super::{CommandSpec, always, bad, clip_id};
use crate::{Engine, Result, cmd};
use serde_json::{Value, json};
use soundcraft_midi::{CtrlEvent, CtrlKind};
use soundcraft_model::ClipContent;

const ID: &str = "midi.ctrl_set";
/// The most points one drawing may make.
const MAX_POINTS: usize = 20_000;

pub fn specs() -> Vec<CommandSpec> {
    vec![cmd!(
        "midi.ctrl_set",
        "Draw MIDI Controller",
        [],
        None,
        "{clip, controller: 0-127 | \"pitch_bend\" | \"pressure\", channel?: 0-15 (default 0), start_ticks, end_ticks, points?: [[tick, value]]} — replaces that controller's events from start_ticks up to, not including, end_ticks; values are 0-127, or -8192-8191 for the pitch bend; without points the range is cleared → {events}",
        always,
        ctrl_set
    )]
}

fn kind_of(p: &Value) -> Result<CtrlKind> {
    let v = p.get("controller").ok_or_else(|| bad(ID, "`controller` required"))?;
    match (v.as_u64().and_then(|n| u8::try_from(n).ok()).filter(|n| *n <= 127), v.as_str()) {
        (Some(n), _) => Ok(CtrlKind::Cc(n)),
        (_, Some("pitch_bend")) => Ok(CtrlKind::PitchBend),
        (_, Some("pressure")) => Ok(CtrlKind::ChannelPressure),
        _ => Err(bad(ID, "`controller` must be 0-127, `pitch_bend` or `pressure`")),
    }
}

fn ctrl_set(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = clip_id(p, ID)?;
    let kind = kind_of(p)?;
    let channel = match p.get("channel") {
        None => 0,
        Some(v) => v.as_u64().and_then(|n| u8::try_from(n).ok()).filter(|n| *n <= 15).ok_or_else(|| bad(ID, "`channel` must be 0-15"))?,
    };
    let tick = |key| p.get(key).and_then(Value::as_i64).filter(|t| *t >= 0);
    let (Some(start), Some(end)) = (tick("start_ticks"), tick("end_ticks")) else {
        return Err(bad(ID, "`start_ticks` and `end_ticks` must be ticks of 0 or more, in that order"));
    };
    if start >= end {
        return Err(bad(ID, "`start_ticks` and `end_ticks` must be ticks of 0 or more, in that order"));
    }
    let limits = if kind == CtrlKind::PitchBend { -8192..=8191 } else { 0..=127 };
    let given = p.get("points").and_then(Value::as_array).map_or(&[][..], Vec::as_slice);
    if given.len() > MAX_POINTS {
        return Err(bad(ID, "too many points in one drawing"));
    }
    let mut points = Vec::with_capacity(given.len());
    for point in given {
        let tick = point.get(0).and_then(Value::as_i64).filter(|t| (start..end).contains(t));
        let value = point.get(1).and_then(Value::as_i64).and_then(|v| i32::try_from(v).ok()).filter(|v| limits.contains(v));
        let (Some(tick), Some(value)) = (tick, value) else {
            return Err(bad(ID, "each point must be [tick, value], inside the range and the controller's limits"));
        };
        points.push(CtrlEvent { tick, channel, kind, value });
    }
    points.sort_by_key(|c| c.tick);
    points.dedup_by_key(|c| c.tick);
    // A repeated value says nothing new.
    points.dedup_by(|later, kept| later.value == kept.value);
    let mut ctrls = match e.session().find_clip(id).map(|(_, c)| &c.content) {
        Some(ClipContent::Midi { sequence }) => sequence.ctrls.clone(),
        Some(_) => return Err(bad(ID, "not a MIDI clip")),
        None => return Err(bad(ID, "no such clip")),
    };
    let before = ctrls.clone();
    ctrls.retain(|c| c.kind != kind || c.channel != channel || !(start..end).contains(&c.tick));
    let events = points.len();
    ctrls.append(&mut points);
    ctrls.sort_by_key(|c| c.tick);
    if ctrls != before
        && let Some(ClipContent::Midi { sequence }) = e.session_mut().find_clip_mut(id).map(|c| &mut c.content)
    {
        sequence.ctrls = ctrls;
    }
    Ok(json!({"events": events}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use soundcraft_model::{ClipId, TrackKind};

    fn clip() -> (Engine, u64) {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(TrackKind::Instrument, soundcraft_model::ChannelFormat::Stereo, Some("Keys"));
        let clip = e.execute("midi.new_clip", &json!({"track": t.0, "start": 0, "end": 96_000})).unwrap()["clip"].as_u64().unwrap();
        (e, clip)
    }

    fn events(e: &Engine, clip: u64) -> Vec<(i64, CtrlKind, i32)> {
        let Some(ClipContent::Midi { sequence }) = e.session().find_clip(ClipId(clip)).map(|(_, c)| &c.content) else { return Vec::new() };
        sequence.ctrls.iter().map(|c| (c.tick, c.kind, c.value)).collect()
    }

    #[test]
    fn a_drawing_replaces_its_range_only_and_undoes_in_one_step() {
        let (mut e, clip) = clip();
        e.execute(ID, &json!({"clip": clip, "controller": 1, "start_ticks": 0, "end_ticks": 1000, "points": [[0, 10], [500, 50], [900, 90]]}))
            .unwrap();
        e.execute(ID, &json!({"clip": clip, "controller": 11, "start_ticks": 0, "end_ticks": 1000, "points": [[500, 7]]})).unwrap();
        e.execute(ID, &json!({"clip": clip, "controller": 1, "start_ticks": 400, "end_ticks": 900, "points": [[600, 20], [400, 30], [700, 20]]}))
            .unwrap();
        let (m, x) = (CtrlKind::Cc(1), CtrlKind::Cc(11));
        assert_eq!(events(&e, clip), [(0, m, 10), (400, m, 30), (500, x, 7), (600, m, 20), (900, m, 90)]);
        e.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(events(&e, clip), [(0, m, 10), (500, m, 50), (500, x, 7), (900, m, 90)]);
    }

    #[test]
    fn a_point_outside_the_range_or_the_limits_is_refused() {
        let (mut e, clip) = clip();
        for (controller, point) in [(json!(1), [0, 128]), (json!(1), [1000, 5]), (json!("pitch_bend"), [0, 8192]), (json!("volume"), [0, 1])] {
            let p = json!({"clip": clip, "controller": controller, "start_ticks": 0, "end_ticks": 1000, "points": [point]});
            assert!(e.execute(ID, &p).is_err(), "{p}");
        }
        e.execute(ID, &json!({"clip": clip, "controller": "pitch_bend", "start_ticks": 0, "end_ticks": 9, "points": [[0, -8192]]})).unwrap();
        assert_eq!(events(&e, clip), [(0, CtrlKind::PitchBend, -8192)]);
    }

    #[test]
    fn quantize_can_leave_the_other_notes() {
        let (mut e, clip) = clip();
        for start in [30, 1000] {
            e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": start, "length_ticks": 200})).unwrap();
        }
        e.execute("event.quantize", &json!({"clips": [clip], "indices": [1], "grid": 240})).unwrap();
        let Some(ClipContent::Midi { sequence }) = e.session().find_clip(ClipId(clip)).map(|(_, c)| &c.content) else { panic!("a clip") };
        assert_eq!(sequence.notes.iter().map(|n| n.start).collect::<Vec<_>>(), [30, 960]);
    }
}
