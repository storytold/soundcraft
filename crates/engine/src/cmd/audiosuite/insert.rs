//! `audiosuite.insert`: the selected clips processed by the plugin in one of a track's inserts, a hosted one or one of
//! our own. The plugin is set, and heard, where it sits; then its sound goes into the clips and it leaves the insert.
use super::super::{CommandSpec, bad, clip_ids_param, has_selection, mix::track_slot};
use crate::{Engine, Result, cmd};
use serde_json::{Value, json};
use soundcraft_model::{Clip, ClipId, INSERT_SLOTS, Insert, Session, TrackId};

const ID: &str = "audiosuite.insert";

pub(super) fn spec() -> CommandSpec {
    cmd!(
        "audiosuite.insert",
        "AudioSuite with an Insert",
        [],
        None,
        "{track?, slot, clips?, keep?: <leave the plugin in the insert>} — renders each audio clip (default: the selected ones, on any track) through the plugin in that insert alone and replaces it; the clip keeps its length and fades",
        has_selection,
        process
    )
}

/// `s` with nothing in it but the clip `id`, without its fades and effects, playing through `insert` alone.
fn alone(s: &Session, track: TrackId, id: ClipId, insert: &Insert, slot: usize) -> Session {
    let mut tmp = s.clone();
    tmp.edit.delay_compensation = true;
    // The clip keeps its effects, so they must not be in its new audio too.
    tmp.edit.set_flag(&format!("clip_fx.bypass.{}", id.0), true);
    if let Some(c) = tmp.find_clip_mut(id) {
        c.muted = false;
        c.fade_in = Default::default();
        c.fade_out = Default::default();
    }
    if let Some(t) = tmp.track_mut(track) {
        t.automation.clear();
        t.inactive = false;
        t.frozen = false;
        t.mixer.inserts.iter_mut().for_each(|i| *i = None);
        if let Some(place) = t.mixer.inserts.get_mut(slot) {
            *place = Some(Insert { bypass: false, active: true, ..insert.clone() });
        }
        if let Some(pl) = t.playlist_mut() {
            pl.clips.retain(|c| c.id == id);
        }
    }
    tmp
}

fn process(e: &mut Engine, p: &Value) -> Result<Value> {
    let (on, slot) = track_slot(e, p, ID, INSERT_SLOTS)?;
    let insert = e.session().track(on).and_then(|t| t.mixer.inserts.get(slot)).and_then(Option::clone);
    let insert = insert.ok_or_else(|| bad(ID, "that insert is empty"))?;
    if soundcraft_mix::hardware_inserts(e.session()).any(|(t, s, ..)| t == on && s == slot) {
        return Err(bad(ID, "outboard hardware is recorded, not rendered"));
    }
    let name = crate::cmd::clap::plugin_info(&insert.plugin).map_or_else(|| insert.plugin.clone(), |i| i.name.to_string());
    let mut seen = std::collections::HashSet::new();
    let clips: Vec<(TrackId, Clip)> = clip_ids_param(e, p)
        .into_iter()
        .filter(|id| seen.insert(*id))
        .filter_map(|id| e.session().find_clip(id).map(|(t, c)| (t, c.clone())))
        .filter(|(_, c)| c.is_audio())
        .collect();
    if clips.is_empty() {
        return Err(bad(ID, "select audio clips first"));
    }
    // Refuse before rendering anything: every result is kept for undo, so their total counts.
    let mut budget = soundcraft_mix::MAX_RENDER_SAMPLES;
    for (track, clip) in &clips {
        crate::io::refuse_missing_clip(e.session(), ID, clip)?;
        // The renderer works in stereo on a mono track, too.
        let channels = e.session().track(*track).map_or(1, |t| t.channels()).max(2);
        crate::io::refuse_longer(e.session(), ID, &clip.name, "process", clip.length, crate::io::render_limit(channels))?;
        let frames = usize::try_from(clip.length).unwrap_or(0);
        budget = budget.checked_sub(frames.saturating_mul(channels)).ok_or_else(|| bad(ID, "too much audio to process in one command"))?;
    }
    // All of them before any is replaced, so a plugin that fails changes nothing.
    let mut rendered = Vec::with_capacity(clips.len());
    for (track, clip) in clips {
        let session = alone(e.session(), track, clip.id, &insert, slot);
        let mut failed = false;
        let audio = crate::io::render_track_checked(&session, track, clip.range(), &clip.name, |s, t, range| {
            let render = soundcraft_mix::render_track_pre_fader(s, t, range);
            failed = !render.failed.is_empty();
            render.audio
        })?;
        if failed || audio.first().map_or(0, Vec::len) != usize::try_from(clip.length).unwrap_or(0) {
            return Err(bad(ID, format!("`{name}` failed while it processed `{}`", clip.name)));
        }
        rendered.push((track, clip, audio));
    }
    let done = rendered.len();
    for (track, clip, audio) in rendered {
        super::replace(e, (track, clip.id), &clip, &name, audio, false);
    }
    if p.get("keep").and_then(Value::as_bool) != Some(true)
        && let Some(t) = e.session_mut().track_mut(on)
    {
        super::super::mix::empty_insert_slot(t, slot);
    }
    Ok(json!({"processed": done, "plugin": insert.plugin}))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn peak(e: &Engine, clip: u64) -> f32 {
        let (track, c) = e.session().find_clip(ClipId(clip)).unwrap();
        let audio = soundcraft_mix::render_clips(e.session(), track, c.range());
        audio.iter().flatten().fold(0.0, |m, x| m.max(x.abs()))
    }

    /// Two tracks (mono and stereo) with a generated clip each; `(track, clip)` of both.
    fn two(e: &mut Engine) -> [(u64, u64); 2] {
        ["mono", "stereo"].map(|format| {
            let t = e.execute("track.new", &json!({"kind": "audio", "format": format})).unwrap()["tracks"][0].as_u64().unwrap();
            let v = e
                .execute(
                    "audiosuite.process",
                    &json!({"process": "signal_generator", "params": {"level_db": -20.0}, "tracks": [t], "start": 48_000, "end": 96_000}),
                )
                .unwrap();
            (t, v["clips"][0].as_u64().unwrap())
        })
    }

    fn clip_on(e: &Engine, track: u64) -> Clip {
        e.session().track(TrackId(track)).unwrap().clips()[0].clone()
    }

    #[test]
    fn the_insert_goes_into_the_clips_and_is_gone() {
        let mut e = Engine::default();
        let [(a, ca), (b, cb)] = two(&mut e);
        let before = [peak(&e, ca), peak(&e, cb)];
        e.execute("mix.insert", &json!({"track": a, "slot": 3, "plugin": "gain", "params": {"gain": 6.0}})).unwrap();
        // Another insert, the fader and a mute aren't part of it.
        e.execute("mix.insert", &json!({"track": a, "slot": 0, "plugin": "gain", "params": {"gain": -40.0}})).unwrap();
        e.execute("mix.volume", &json!({"track": a, "db": -30.0})).unwrap();
        e.execute("mix.mute", &json!({"track": b, "value": true})).unwrap();
        let v = e.execute(ID, &json!({"track": a, "slot": 3, "clips": [ca, cb]})).unwrap();
        assert_eq!(v["processed"], 2);
        for (track, was) in [(a, before[0]), (b, before[1])] {
            let c = clip_on(&e, track);
            assert_eq!((c.start, c.length), (48_000, 48_000));
            let gain = 20.0 * (peak(&e, c.id.0) / was).log10();
            assert!((gain - 6.0).abs() < 0.1, "track {track}: {gain} dB");
        }
        let inserts = &e.session().track(TrackId(a)).unwrap().mixer.inserts;
        assert!(inserts[3].is_none() && inserts[0].is_some());
        e.execute("edit.undo", &json!({})).unwrap();
        assert!((peak(&e, ca) - before[0]).abs() < 1e-6);
        assert!(e.session().track(TrackId(a)).unwrap().mixer.inserts[3].is_some(), "one undo brings the plugin back as well");
    }

    #[test]
    fn an_empty_insert_or_no_clip_is_refused() {
        let mut e = Engine::default();
        let [(a, ca), _] = two(&mut e);
        assert!(e.execute(ID, &json!({"track": a, "slot": 2, "clips": [ca]})).unwrap_err().to_string().contains("that insert is empty"));
        e.execute("mix.insert", &json!({"track": a, "slot": 2, "plugin": "gain"})).unwrap();
        assert!(e.execute(ID, &json!({"track": a, "slot": 2, "clips": []})).is_err());
        assert!(e.session().track(TrackId(a)).unwrap().mixer.inserts[2].is_some());
    }
}
