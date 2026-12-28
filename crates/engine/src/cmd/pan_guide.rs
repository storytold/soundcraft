//! Pan guides: a track whose pan follows another track's, added to its own, and folding what the guide does into the pan
//! automation of the tracks that follow it.

use super::{CommandSpec, bad, has_selection, track_param, tracks_param, tracks_required};
use crate::{Engine, Result, cmd};
use serde_json::{Value, json};
use soundcraft_mix::{guide_shift, has_pan_and_sends, pan_guide, pan_guide_key};
use soundcraft_model::{AutoParam, AutomationLane, AutomationPoint, Session, Track, TrackId};
use soundcraft_time::Samples;

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(
            "track.pan_guide",
            "Pan Guide",
            [],
            None,
            "{tracks?, guide: track id|name | null} — the tracks' pan follows the guide's, automation included, added to their own",
            has_selection,
            set
        ),
        cmd!(
            "edit.automation_coalesce_pan_guide",
            "Coalesce Pan Guide Automation",
            ["Edit", "Automation"],
            None,
            "{tracks?} — folds the pan of their pan guide into the tracks' own pan and pan automation, and ends the link; a selected guide stands for the tracks that follow it",
            has_selection,
            coalesce
        ),
    ]
}

fn set(e: &mut Engine, p: &Value) -> Result<Value> {
    const ID: &str = "track.pan_guide";
    let tracks = tracks_required(e, ID, p)?;
    let guide = match p.get("guide") {
        None | Some(Value::Null) => None,
        _ => track_param(e, ID, p, "guide")?,
    };
    let s = e.session();
    if let Some(g) = guide {
        if s.track(g).is_none_or(|t| !has_pan_and_sends(t.kind)) {
            return Err(bad(ID, "the guide must be a track with a pan"));
        }
        if s.track(g).is_some_and(|t| pan_guide(s, t).is_some()) {
            return Err(bad(ID, "that track follows a pan guide itself"));
        }
        if tracks.contains(&g) {
            return Err(bad(ID, "a track can't be its own pan guide"));
        }
        if s.tracks.iter().any(|t| tracks.contains(&t.id) && followers(s, t.id).next().is_some()) {
            return Err(bad(ID, "a track that others follow can't follow a pan guide"));
        }
    }
    let takes: Vec<TrackId> = tracks.into_iter().filter(|t| s.track(*t).is_some_and(|t| has_pan_and_sends(t.kind))).collect();
    let s = e.session_mut();
    for t in &takes {
        match guide {
            Some(g) => s.edit.values.insert(pan_guide_key(*t), g.0 as f64),
            None => s.edit.values.remove(&pan_guide_key(*t)),
        };
    }
    Ok(json!({"guide": guide, "tracks": takes}))
}

fn followers(s: &Session, guide: TrackId) -> impl Iterator<Item = TrackId> + '_ {
    s.tracks.iter().filter(move |t| pan_guide(s, t).is_some_and(|g| g.id == guide)).map(|t| t.id)
}

fn moving(t: &Track) -> impl Iterator<Item = &AutomationLane> {
    t.automation.iter().filter(|l| matches!(l.param, AutoParam::Pan(_)) && !l.points.is_empty())
}

fn coalesce(e: &mut Engine, p: &Value) -> Result<Value> {
    const ID: &str = "edit.automation_coalesce_pan_guide";
    let picked = tracks_param(e, ID, p)?;
    let s = e.session();
    let mut tracks: Vec<TrackId> =
        picked.iter().flat_map(|t| followers(s, *t).chain([*t])).filter(|t| s.track(*t).is_some_and(|t| pan_guide(s, t).is_some())).collect();
    tracks.sort_unstable_by_key(|t| t.0);
    tracks.dedup();
    if tracks.is_empty() {
        return Err(bad(ID, "none of the selected tracks follows a pan guide"));
    }
    let mut made = Vec::new();
    for t in tracks.iter().filter_map(|t| s.track(*t)) {
        let Some(guide) = pan_guide(s, t) else { continue };
        let guide_moves = guide.mixer.automation_mode.reads() && guide.mixer.surround.is_none() && moving(guide).next().is_some();
        if t.mixer.surround.is_some() && guide_moves {
            return Err(bad(
                ID,
                format!("the surround panner of `{}` can't be automated, so it can't take in the moves of `{}`", t.name, guide.name),
            ));
        }
        if !t.mixer.automation_mode.reads() && (guide_moves || moving(t).next().is_some()) {
            return Err(bad(ID, format!("the pan automation of `{}` is not playing: set the track to Read first", t.name)));
        }
        made.push(folded(t, guide, guide_moves));
    }
    let s = e.session_mut();
    for new in made {
        s.edit.values.remove(&pan_guide_key(new.id));
        if let Some(t) = s.track_mut(new.id) {
            *t = new;
        }
    }
    Ok(json!({"tracks": tracks}))
}

/// `t` with the pan its guide gives it, as its own.
fn folded(t: &Track, guide: &Track, guide_moves: bool) -> Track {
    let mut new = t.clone();
    // What stands without automation: the guide's knob, where automation doesn't move it.
    let still = {
        let mut g = guide.clone();
        if guide_moves {
            g.automation.clear();
        }
        guide_shift(&g, 0)
    };
    if let Some(sp) = &mut new.mixer.surround {
        sp.x = (sp.x + still[0]).clamp(-1.0, 1.0);
        sp.y = (sp.y + still[1]).clamp(-1.0, 1.0);
        sp.z = (sp.z + still[2]).clamp(0.0, 1.0);
        return new;
    }
    for (i, pan) in new.mixer.pan.iter_mut().enumerate() {
        let own = *pan;
        *pan = (own + still[0]).clamp(-1.0, 1.0);
        let param = AutoParam::Pan(u8::try_from(i).unwrap_or(0));
        let lane = t.lane(&param).filter(|l| !l.points.is_empty());
        let mut times: Vec<Samples> = lane.into_iter().chain(moving(guide).filter(|_| guide_moves)).flat_map(|l| &l.points).map(|p| p.at).collect();
        if times.is_empty() {
            continue;
        }
        times.sort_unstable();
        times.dedup();
        let sum = |at: Samples| lane.map_or(own, |l| l.value_at(at, own)) + guide_shift(guide, at)[0];
        let points = held_in(&times, &sum);
        if let Some(lane) = new.automation.iter_mut().find(|l| l.param == param) {
            lane.points = points;
        } else {
            new.automation.push(AutomationLane { points, ..AutomationLane::new(param) });
        }
    }
    new
}

/// The points of `sum`, straight between `times`, kept between -1 and 1: with one more where it passes either.
fn held_in(times: &[Samples], sum: &impl Fn(Samples) -> f32) -> Vec<AutomationPoint> {
    let mut points: Vec<AutomationPoint> = Vec::new();
    let mut push = |at: Samples| {
        if points.last().is_none_or(|p| p.at < at) {
            points.push(AutomationPoint { at, value: sum(at).clamp(-1.0, 1.0) });
        }
    };
    for (i, &at) in times.iter().enumerate() {
        push(at);
        let Some(&next) = times.get(i + 1) else { continue };
        let (a, b) = (sum(at), sum(next));
        let mut passed: Vec<Samples> = [-1.0f32, 1.0]
            .into_iter()
            .filter(|edge| (a - edge) * (b - edge) < 0.0)
            .map(|edge| at + (f64::from((edge - a) / (b - a)) * (next - at) as f64).round() as Samples)
            .collect();
        passed.sort_unstable();
        passed.into_iter().filter(|x| *x < next).for_each(&mut push);
    }
    points
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::Engine;
    use soundcraft_time::Range;

    /// A tone on two tracks; the second follows the first, which pans from left to right.
    fn session() -> (Engine, u64, u64) {
        let mut e = Engine::default();
        let mut made = Vec::new();
        for (name, level) in [("Guide", 0.0f32), ("Follows", 0.5)] {
            let id = e.execute("track.new", &json!({"name": name, "kind": "audio", "format": "mono"})).unwrap()["tracks"][0].as_u64().unwrap();
            let s = e.session_mut();
            let source = soundcraft_model::SourceId(s.alloc());
            let sound = craft_audio::AudioBuffer { sample_rate: s.sample_rate.hz(), channels: vec![vec![level; 96_000]] };
            s.pool.insert(source, std::sync::Arc::new(soundcraft_model::SourceAudio::new(sound)));
            let clip = s.new_clip_id();
            s.track_mut(TrackId(id)).unwrap().playlist_mut().unwrap().clips.push(soundcraft_model::Clip::audio(clip, "c", source, 0, 0, 96_000));
            made.push(id);
        }
        for (at, value) in [(0, -1.0), (96_000, 1.0)] {
            e.execute("automation.set_point", &json!({"track": made[0], "param": "pan", "at": at, "value": value})).unwrap();
        }
        e.execute("mix.pan", &json!({"track": made[1], "pan": 0.5})).unwrap();
        (e, made[0], made[1])
    }

    fn heard(e: &Engine) -> Vec<Vec<f32>> {
        soundcraft_mix::render_range(e.session(), Range::new(0, 90_000), 1024)
    }

    /// A track follows its guide, and sounds the same once the guide is folded into it.
    #[test]
    fn a_follower_moves_with_its_guide_and_sounds_the_same_folded() {
        let (mut e, guide, follows) = session();
        let alone = heard(&e);
        e.execute("track.pan_guide", &json!({"tracks": [follows], "guide": guide})).unwrap();
        let led = heard(&e);
        assert!(led[0][100] > alone[0][100] + 0.05, "to the left at the start: {} {}", led[0][100], alone[0][100]);
        assert!(led[0][80_000] < 0.001 && led[1][80_000] > 0.49, "held at the right: {} {}", led[0][80_000], led[1][80_000]);
        e.execute("edit.automation_coalesce_pan_guide", &json!({"tracks": [guide]})).unwrap();
        let s = e.session();
        assert!(pan_guide(s, s.track(TrackId(follows)).unwrap()).is_none());
        let lane = s.track(TrackId(follows)).unwrap().lane(&AutoParam::Pan(0)).unwrap();
        assert_eq!(lane.points.iter().map(|p| p.at).collect::<Vec<_>>(), [0, 72_000, 96_000], "with a point where it reaches the edge");
        let own = heard(&e);
        let most = led.iter().flatten().zip(own.iter().flatten()).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
        assert!(most < 1e-3, "{most}");
        e.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(heard(&e), led);
    }

    #[test]
    fn links_that_make_no_sense_are_refused() {
        let (mut e, guide, follows) = session();
        e.execute("track.pan_guide", &json!({"tracks": [follows], "guide": guide})).unwrap();
        for p in [json!({"tracks": [guide], "guide": guide}), json!({"tracks": [guide], "guide": follows})] {
            assert!(e.execute("track.pan_guide", &p).is_err(), "{p}");
        }
        e.execute("track.pan_guide", &json!({"tracks": [follows], "guide": null})).unwrap();
        assert!(e.execute("edit.automation_coalesce_pan_guide", &json!({"tracks": [follows]})).is_err());
    }
}
