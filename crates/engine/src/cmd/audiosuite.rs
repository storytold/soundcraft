//! AudioSuite-style offline processing of selected clips.
use super::{CommandSpec, bad, clip_ids_param, has_selection, range_param, str_param, tracks_param};
use soundcraft_time::Range;

use crate::{Engine, Result, cmd};
use craft_audio::AudioBuffer;
use serde_json::{Value, json};
use soundcraft_dsp::offline::{SpeedRampChange, SpeedRampSelection};
#[cfg(test)]
use soundcraft_model::FileFormat;
use soundcraft_model::{Clip, ClipContent, ClipId, TrackId, TrackKind};

mod insert;

pub fn specs() -> Vec<CommandSpec> {
    vec![
        insert::spec(),
        cmd!(
            "audiosuite.process",
            "AudioSuite Process",
            [],
            None,
            "{process: <built-in plugin id (engine.plugins)> | normalize | reverse | invert | gain | duplicate | time_stretch | pitch_shift | varispeed | speed_ramp | signal_generator, params?: {..}, clips?, tracks?, start?, end?} — signal_generator fills start..end (default: the selection) with a new clip on each audio track in `tracks` (default: the selected tracks); speed_ramp takes change (0 slow down, 1 speed up), selection (0 fit to, 1 extend) and fades (1 on, 0 off)",
            has_selection,
            process
        ),
    ]
}

/// How many times longer than its input a process's output can be.
fn growth(name: &str, ratio: f64, semitones: f32, sr: f64, to: u32, selection: SpeedRampSelection) -> f64 {
    match name {
        "time_stretch" => ratio,
        "pitch_shift" => 2f64.powf(f64::from(semitones) / 12.0),
        "varispeed" => f64::from(to) / sr,
        "speed_ramp" if selection == SpeedRampSelection::Extend => 1.5,
        _ => 1.0,
    }
}

/// The most frames a process can take in: these processes cut their output at MAX_OFFLINE_SAMPLES frames.
fn frame_limit(name: &str, ratio: f64, semitones: f32, sr: f64, to: u32, selection: SpeedRampSelection) -> usize {
    match name {
        "time_stretch" | "pitch_shift" | "varispeed" | "speed_ramp" => {
            (soundcraft_dsp::offline::MAX_OFFLINE_SAMPLES as f64 / growth(name, ratio, semitones, sr, to, selection)) as usize
        }
        _ => usize::MAX,
    }
}

/// Process each target clip's audio and replace the clip with one backed by a new source.
fn process(e: &mut Engine, p: &Value) -> Result<Value> {
    let name = str_param(p, "process").or_else(|| str_param(p, "plugin")).ok_or_else(|| bad("audiosuite.process", "`process` required"))?.to_string();
    let params: Vec<(String, f32)> = p
        .get("params")
        .and_then(Value::as_object)
        .map(|o| o.iter().filter_map(|(k, v)| v.as_f64().filter(|x| x.is_finite()).map(|x| (k.clone(), x as f32))).collect())
        .unwrap_or_default();
    let get = |k: &str, d: f32| params.iter().find(|(n, _)| n == k).map_or(d, |(_, v)| *v);
    let known = soundcraft_dsp::plugin_info(&name).is_some()
        || matches!(
            name.as_str(),
            "normalize"
                | "reverse"
                | "invert"
                | "gain"
                | "duplicate"
                | "time_stretch"
                | "pitch_shift"
                | "varispeed"
                | "speed_ramp"
                | "dc_offset_removal"
        );
    if !known && soundcraft_mix::is_third_party(&name) {
        return Err(bad("audiosuite.process", format!("`{name}` is a hosted plugin: put it on an insert and run audiosuite.insert")));
    }
    if !known {
        return Err(bad("audiosuite.process", format!("unknown process `{name}`")));
    }
    if soundcraft_dsp::is_generator(&name) && p.get("clips").is_none() && p.get("clip").is_none() {
        let r = range_param(e, "audiosuite.process", p)?;
        if !r.is_empty() {
            return generate(e, p, &name, &params, r);
        }
    }
    let ids = clip_ids_param(e, p);
    if ids.is_empty() {
        return Err(bad("audiosuite.process", "select audio clips first"));
    }
    let sr = e.session().sample_rate;
    let ratio = f64::from(get("ratio", 1.0).clamp(0.25, 4.0));
    let semitones = get("semitones", 0.0).clamp(-24.0, 24.0);
    let to = (sr.as_f64() / f64::from(get("speed", 1.0).clamp(0.25, 4.0))).round().max(1.0) as u32;
    let change = if get("change", 0.0) >= 0.5 { SpeedRampChange::SpeedUp } else { SpeedRampChange::SlowDown };
    let selection = if get("selection", 0.0) >= 0.5 { SpeedRampSelection::Extend } else { SpeedRampSelection::FitTo };
    let fades = get("fades", 1.0) >= 0.5;
    let most = frame_limit(&name, ratio, semitones, sr.as_f64(), to, selection);
    // Each clip once: a clip listed again would otherwise process the result of its first pass
    // (an expanding process compounding its length every time).
    let mut seen = std::collections::HashSet::new();
    let ids: Vec<_> = ids.into_iter().filter(|id| seen.insert(*id)).collect();
    // Refuse before processing anything. Every result is kept as a new source for the life of
    // the command (and undo holds it), so cap the total output across clips, not just each one.
    // (pitch_shift resamples its stretched result back to the input length)
    let grows = if name == "pitch_shift" { 1.0 } else { growth(&name, ratio, semitones, sr.as_f64(), to, selection).max(1.0) };
    let mut budget = soundcraft_mix::MAX_RENDER_SAMPLES;
    for id in &ids {
        let Some((track, clip)) = e.session().find_clip(*id) else { continue };
        if !clip.is_audio() {
            continue;
        }
        // A generator doesn't use the clip's audio.
        if !soundcraft_dsp::is_generator(&name) {
            crate::io::refuse_missing_clip(e.session(), "audiosuite.process", clip)?;
        }
        let channels = e.session().track(track).map_or(1, |t| t.channels()).max(1);
        crate::io::refuse_longer(e.session(), "audiosuite.process", &clip.name, "process", clip.length, most.min(crate::io::render_limit(channels)))?;
        let [before, after] = handles(e, clip, &name);
        let frames = (clip.length.max(0) as f64 * grows).ceil() as usize + usize::try_from(before + after).unwrap_or(0);
        budget = budget
            .checked_sub(frames.saturating_mul(channels))
            .ok_or_else(|| bad("audiosuite.process", "too much audio to process in one command"))?;
    }
    // Invert and Duplicate are phase/copy operations. The clip's gain stays a clip gain, the same
    // way its fades stay editable. Other processes bake it into a new file at unity gain.
    let keeps_gain = matches!(name.as_str(), "invert" | "duplicate");
    let mut done = 0;
    for id in ids {
        let Some((track, clip)) = e.session().find_clip(id).map(|(t, c)| (t, c.clone())) else { continue };
        if !clip.is_audio() {
            continue;
        }
        // Render a copy without the clip's fades so they stay editable, and not muted: a muted
        // clip stays muted, but its audio must not become silence.
        let around = handles(e, &clip, &name);
        let mut tmp = e.session().clone();
        let mut rendered = clip.range();
        if let Some(c) = tmp.find_clip_mut(id) {
            lengthen(c, around);
            rendered = c.range();
            c.muted = false;
            c.fade_in = Default::default();
            c.fade_out = Default::default();
            if keeps_gain {
                c.gain_db = 0.0;
                c.gain_env.clear();
            }
        }
        // The clip keeps its effects as well, so they must not be in its new audio too.
        tmp.edit.set_flag(&format!("clip_fx.bypass.{}", id.0), true);
        let render_session = if let Some(pl) = tmp.track_mut(track).and_then(|t| t.playlist_mut()) {
            pl.clips.retain(|c| c.id == id);
            &tmp
        } else {
            e.session()
        };
        let mut audio = crate::io::render_track_checked(render_session, track, rendered, &clip.name, soundcraft_mix::render_clips)?;
        let srf = sr.as_f64() as f32;
        let out: Vec<Vec<f32>> = match name.as_str() {
            "normalize" => {
                normalize_clip(&mut audio, get("target_db", -0.1), around);
                audio
            }
            "reverse" => {
                soundcraft_dsp::offline::reverse(&mut audio);
                audio
            }
            "invert" => {
                soundcraft_dsp::offline::invert(&mut audio);
                audio
            }
            "gain" if soundcraft_dsp::plugin_info("gain").is_none() || params.iter().any(|(k, _)| k == "db") => {
                soundcraft_dsp::offline::gain(&mut audio, get("db", 0.0));
                audio
            }
            "duplicate" => audio,
            "time_stretch" => soundcraft_dsp::offline::time_stretch(&audio, ratio, srf),
            "pitch_shift" => soundcraft_dsp::offline::pitch_shift(&audio, semitones, srf),
            "varispeed" => soundcraft_dsp::offline::resample(&audio, sr.hz(), to),
            "speed_ramp" => soundcraft_dsp::offline::speed_ramp(&audio, change, selection, fades),
            plugin => {
                apply(plugin, &params, &mut audio, srf)?;
                audio
            }
        };
        let frames = out.first().map_or(0, Vec::len);
        if frames == 0 {
            continue;
        }
        replace_with_handles(e, (track, id), &clip, &short(&name), out, keeps_gain, around);
        done += 1;
    }
    Ok(json!({"processed": done, "process": name}))
}

/// How much of the audio past each edge of `clip` a process renders too, for the clip to be lengthened later (Preferences ›
/// Default Handle Length): not where the process moves the sound in time, nor for a clip that is stretched.
fn handles(e: &Engine, clip: &Clip, process: &str) -> [i64; 2] {
    let ClipContent::Audio { source, offset } = clip.content else { return [0; 2] };
    let moves = matches!(process, "reverse" | "time_stretch" | "varispeed" | "speed_ramp") || soundcraft_dsp::is_generator(process);
    if moves || clip.stretch != 1.0 {
        return [0; 2];
    }
    let most = match e.prefs.choice("handles") {
        1 => e.session().sample_rate.samples(e.prefs.number("handle_seconds")),
        2 => i64::MAX,
        _ => return [0; 2],
    };
    let Some(audio) = e.session().pool.get(source) else { return [0; 2] };
    let after = i64::try_from(soundcraft_mix::source_frames(audio)).unwrap_or(i64::MAX).saturating_sub(offset.saturating_add(clip.length));
    // The clip can't start before the session does while it is rendered.
    [most.min(offset).min(clip.start).max(0), most.min(after).max(0)]
}

/// Brings the clip's own peak to `target_db`; the handles at the ends of `audio` follow, whatever their peaks are.
fn normalize_clip(audio: &mut [Vec<f32>], target_db: f32, [before, after]: [i64; 2]) {
    if [before, after] == [0; 2] {
        soundcraft_dsp::offline::normalize(audio, target_db, false);
        return;
    }
    let [before, after] = [before, after].map(|n| usize::try_from(n).unwrap_or(0));
    let own = audio.iter().flat_map(|c| c.get(before..c.len().saturating_sub(after)).unwrap_or_default());
    let peak = own.fold(0.0f32, |p, v| p.max(v.abs()));
    if peak > 0.0 {
        soundcraft_dsp::offline::gain(audio, target_db - 20.0 * peak.log10());
    }
}

/// Lengthens `clip` by its handles. What it has at times of its own stays where it was.
fn lengthen(clip: &mut Clip, [before, after]: [i64; 2]) {
    if let ClipContent::Audio { offset, .. } = &mut clip.content {
        *offset -= before;
    }
    clip.start -= before;
    clip.length += before + after;
    clip.gain_env.iter_mut().for_each(|p| p.0 += before);
}

/// Puts `out` in the place of `clip` as a new source, its fades and its effects kept. `keeps_gain` keeps its gain too:
/// it is not in `out` then.
pub(super) fn replace(e: &mut Engine, at: (TrackId, ClipId), clip: &Clip, by: &str, out: Vec<Vec<f32>>, keeps_gain: bool) {
    replace_with_handles(e, at, clip, by, out, keeps_gain, [0; 2]);
}

/// [`replace`] where `out` also has the audio of the clip's handles at its ends.
fn replace_with_handles(
    e: &mut Engine,
    (track, id): (TrackId, ClipId),
    clip: &Clip,
    by: &str,
    out: Vec<Vec<f32>>,
    keeps_gain: bool,
    [before, after]: [i64; 2],
) {
    let frames = out.first().map_or(0, Vec::len);
    let suffix = format!("-{by}");
    // Once is enough, however often the clip is processed that way.
    let new_name = if by == "Spectral" && clip.name.ends_with(&suffix) { clip.name.clone() } else { format!("{}{suffix}", clip.name) };
    let folder = crate::io::RenderFolder::for_session(e);
    let s = e.session_mut();
    let buf = AudioBuffer { sample_rate: s.sample_rate.hz(), channels: out };
    let src = crate::io::add_rendered(s, folder.as_ref(), &new_name, buf);
    let mut nc: Clip = clip.clone();
    nc.name = new_name;
    nc.content = ClipContent::Audio { source: src, offset: before };
    nc.length = i64::try_from(frames).map_or(nc.length, |n| n - before - after);
    nc.clamp_fades();
    // The render already has the clip's stretch applied; keeping it would stretch the new file again.
    nc.stretch = 1.0;
    if !keeps_gain {
        nc.gain_db = 0.0;
        nc.gain_env.clear();
    }
    super::more_util::replace_clip(s, track, id, nc);
}

/// Fill `r` on each selected audio track with a new clip from the generator `name`, over
/// whatever was there, like Pro Tools' Signal Generator.
fn generate(e: &mut Engine, p: &Value, name: &str, params: &[(String, f32)], r: Range) -> Result<Value> {
    let sr = e.session().sample_rate;
    let tracks = tracks_param(e, "audiosuite.process", p)?;
    let mut budget = soundcraft_mix::MAX_RENDER_SAMPLES;
    // Refuse before generating anything, rather than cut the clip short.
    for t in tracks.iter().filter_map(|t| e.session().track(*t)).filter(|t| t.kind == TrackKind::Audio) {
        let channels = t.channels().max(1);
        crate::io::refuse_longer(e.session(), "audiosuite.process", &t.name, "generate on", r.len(), crate::io::render_limit(channels))?;
        // Each track keeps its generated buffer for the life of the command (and undo holds it), so
        // cap the total samples generated across tracks, not just each one.
        let frames = usize::try_from(r.len()).unwrap_or(0).min(crate::io::render_limit(channels));
        budget = budget
            .checked_sub(frames.saturating_mul(channels))
            .ok_or_else(|| bad("audiosuite.process", "too much audio to generate in one command"))?;
    }
    let mut clips = Vec::new();
    for track in tracks {
        let Some(t) = e.session().track(track).filter(|t| t.kind == TrackKind::Audio) else { continue };
        let channels = t.channels().max(1);
        let frames = usize::try_from(r.len()).unwrap_or(0).min(crate::io::render_limit(channels));
        let clip_name = format!("{}-{}", t.name, short(name));
        let mut audio = vec![vec![0.0; frames]; channels];
        apply(name, params, &mut audio, sr.as_f64() as f32)?;
        let folder = crate::io::RenderFolder::for_session(e);
        let s = e.session_mut();
        let src = crate::io::add_rendered(s, folder.as_ref(), &clip_name, AudioBuffer { sample_rate: sr.hz(), channels: audio });
        let id = s.new_clip_id();
        crate::edit::place_clip(s, track, Clip::audio(id, &clip_name, src, 0, r.start, i64::try_from(frames).unwrap_or(0)));
        clips.push(id.0);
    }
    if clips.is_empty() {
        return Err(bad("audiosuite.process", "select an audio track to generate on"));
    }
    Ok(json!({"processed": clips.len(), "process": name, "clips": clips}))
}

/// Run plugin `id` with `params` over `audio`, in place.
fn apply(id: &str, params: &[(String, f32)], audio: &mut [Vec<f32>], srf: f32) -> Result<()> {
    let Some(mut pl) = soundcraft_dsp::create(id) else { return Err(bad("audiosuite.process", format!("cannot create `{id}`"))) };
    pl.prepare(srf, 1024, audio.len().max(1));
    for (k, v) in params {
        pl.set_param(k, *v);
    }
    soundcraft_dsp::offline::apply_plugin(audio, pl.as_mut(), srf);
    Ok(())
}

fn short(n: &str) -> String {
    let s: String = n.split('_').map(|w| w.chars().take(4).collect::<String>()).collect::<Vec<_>>().join("");
    s.chars().take(8).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_audio::AudioBuffer;
    use soundcraft_model::{ChannelFormat, Session, TrackKind};

    fn gained_clip() -> (crate::Engine, soundcraft_model::ClipId) {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Tone"));
        let buf = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.5; 64]] };
        let src = crate::io::add_source(&mut s, "tone", buf, None, FileFormat::Wav);
        let id = s.new_clip_id();
        let mut c = Clip::audio(id, "tone", src, 0, 0, 64);
        c.gain_db = -6.0;
        c.gain_env = vec![(0, 0.0), (32, -12.0)];
        crate::edit::place_clip(&mut s, t, c);
        s.edit.selected_clips = vec![id];
        (crate::Engine::new(s), id)
    }

    #[test]
    fn hosted_plugin_ids_are_refused_with_the_reason() {
        crate::cmd::clap::leave_out_system_plugin_folders();
        let (mut e, id) = gained_clip();
        for plugin in ["clap:com.example.reverb", "vst3:00112233445566778899AABBCCDDEEFF", "au:aufx:dely:appl"] {
            let err = e.execute("audiosuite.process", &json!({"process": plugin, "clips": [id.0]})).unwrap_err().to_string();
            assert!(err.contains("audiosuite.insert"), "{plugin}: {err}");
        }
        let spec = specs().into_iter().find(|s| s.id == "audiosuite.process").unwrap();
        assert!(spec.params.contains("<built-in plugin id"), "the help says which ids it takes: {}", spec.params);
    }

    #[test]
    fn invert_and_duplicate_keep_clip_gain() {
        let (mut e, id) = gained_clip();
        e.execute("audiosuite.process", &json!({"process": "invert", "clips": [id.0]})).unwrap();
        let c = e.session().tracks[0].clips()[0].clone();
        assert!((c.gain_db + 6.0).abs() < 1e-6, "{}", c.gain_db);
        assert_eq!(c.gain_env, vec![(0, 0.0), (32, -12.0)]);
        let sample = e.session().pool.get(c.source().unwrap()).unwrap().buffer.channels[0][0];
        assert!((sample + 0.5).abs() < 1e-3, "invert flips the file and leaves the gain on the clip, got {sample}");

        let (mut e, id) = gained_clip();
        e.execute("audiosuite.process", &json!({"process": "duplicate", "clips": [id.0]})).unwrap();
        let c = e.session().tracks[0].clips()[0].clone();
        assert!((c.gain_db + 6.0).abs() < 1e-6, "{}", c.gain_db);
        assert_eq!(c.gain_env, vec![(0, 0.0), (32, -12.0)]);
        let sample = e.session().pool.get(c.source().unwrap()).unwrap().buffer.channels[0][0];
        assert!((sample - 0.5).abs() < 1e-3, "duplicate keeps the file level and the clip gain, got {sample}");
    }

    /// Each of these leaves a constant signal as it is, so the clip must sound as before.
    #[test]
    fn other_processes_put_the_clip_gain_into_the_audio() {
        for (process, params) in
            [("gain", json!({"db": 0.0})), ("time_stretch", json!({"ratio": 1.0})), ("varispeed", json!({"speed": 1.0})), ("eq_7band", json!({}))]
        {
            let (mut e, id) = gained_clip();
            let heard = |e: &crate::Engine| soundcraft_mix::render_clips(e.session(), e.session().tracks[0].id, Range::new(0, 64)).remove(0);
            let before = heard(&e);
            assert!(before[0] < 0.3 && before[40] < 0.1, "the gain and its envelope are heard: {} {}", before[0], before[40]);
            e.execute("audiosuite.process", &json!({"process": process, "params": params, "clips": [id.0]})).unwrap();
            let c = &e.session().tracks[0].clips()[0];
            assert_eq!((c.gain_db, c.gain_env.len()), (0.0, 0), "{process}: it is in the audio, not in the clip too");
            let diff = heard(&e).iter().zip(&before).fold(0.0f32, |m, (a, b)| m.max((a - b).abs()));
            assert!(diff < 1e-3, "{process} changed the level by {diff}");
        }
    }

    #[test]
    fn shortening_process_clamps_fades_to_the_new_length() {
        let (mut e, id) = gained_clip();
        {
            let c = e.session_mut().find_clip_mut(id).unwrap();
            c.fade_in.len = 60;
            c.fade_out.len = 40;
        }
        e.execute("audiosuite.process", &json!({"process": "time_stretch", "params": {"ratio": 0.25}, "clips": [id.0]})).unwrap();
        let c = e.session().tracks[0].clips()[0].clone();
        assert!(c.length < 64, "{}", c.length);
        assert!(c.fade_in.len <= c.length, "fade in {} > length {}", c.fade_in.len, c.length);
        assert_eq!(c.fade_out.len, 40.min(c.length));
    }

    #[test]
    fn processed_clip_does_not_keep_the_stretch_it_baked() {
        for stretch in [0.5, 2.0] {
            for process in ["invert", "duplicate"] {
                let (mut e, id) = gained_clip();
                e.session_mut().find_clip_mut(id).unwrap().stretch = stretch;
                e.execute("audiosuite.process", &json!({"process": process, "clips": [id.0]})).unwrap();
                let c = e.session().tracks[0].clips()[0].clone();
                let frames = e.session().pool.get(c.source().unwrap()).unwrap().buffer.channels[0].len();
                assert_eq!(c.stretch, 1.0, "{process} at {stretch}");
                assert_eq!(c.length, i64::try_from(frames).unwrap(), "{process} at {stretch}");
            }
        }
    }

    #[test]
    fn speed_ramp_ramps_the_speed_and_extend_lengthens_the_clip() {
        // A mono clip at 480 whose samples rise from 0 to 1, so each output sample shows where it was read.
        let run = |params: Value| {
            let mut s = Session::default();
            let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Ramp"));
            let buf = AudioBuffer { sample_rate: 48_000, channels: vec![(0..4800).map(|i| i as f32 / 4800.0).collect()] };
            let src = crate::io::add_source(&mut s, "ramp", buf, None, FileFormat::Wav);
            let id = s.new_clip_id();
            crate::edit::place_clip(&mut s, t, Clip::audio(id, "ramp", src, 0, 480, 4800));
            let mut e = crate::Engine::new(s);
            e.execute("audiosuite.process", &json!({"process": "speed_ramp", "params": params, "clips": [id.0]})).unwrap();
            let c = e.session().tracks[0].clips()[0].clone();
            let audio = e.session().pool.get(c.source().unwrap()).unwrap().buffer.channels[0].clone();
            (c.start, c.length, c.name, audio)
        };
        // The defaults: Slow Down, Fit To, Fades On. Halfway through, the read position is 11/16 of the
        // way through the first two thirds, and the gain is the speed there, 3/4.
        let (start, length, name, audio) = run(json!({}));
        assert_eq!((start, length, name.as_str()), (480, 4800, "ramp-speeramp"));
        let want = (2.0 / 3.0 * 11.0 / 16.0) * 0.75;
        assert!((audio[2400] - want).abs() < 2e-3, "slow down halfway: got {}, want {want}", audio[2400]);
        assert!(audio[4790].abs() < 0.01, "the fade-out ends near silence, got {}", audio[4790]);
        // Speed Up with Extend and no fades: all of the clip is played over 150 % of its length, and the
        // clip still starts at 480.
        let (start, length, _, audio) = run(json!({"change": 1, "selection": 1, "fades": 0}));
        assert_eq!((start, length), (480, 7200));
        assert!((audio[3600] - 5.0 / 16.0).abs() < 2e-3, "speed up halfway: got {}", audio[3600]);
        let r = 1.0 - 7100.0 / 7200.0;
        let want = 1.0 - (3.0 * r - r * r * r) / 2.0;
        assert!((audio[7100] - want).abs() < 2e-3, "speed up near the end: got {}, want {want}", audio[7100]);
    }

    #[test]
    fn signal_generator_fills_the_selection_with_a_clip() {
        let (mut e, _) = gained_clip();
        let tone = e.session().tracks[0].id;
        let t = e.session_mut().add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("Empty"));
        e.execute("edit.select", &json!({"tracks": [t.0], "start": 48_000, "end": 96_000})).unwrap();
        assert!(matches!(e.execute("audiosuite.process", &json!({"process": "normalize"})), Err(crate::EngineError::BadParams(..))));

        let generator = json!({"process": "signal_generator", "params": {"freq": 440.0, "level": -6.0}});
        assert_eq!(e.execute("audiosuite.process", &generator).unwrap()["processed"], 1);
        let c = e.session().tracks[1].clips()[0].clone();
        assert_eq!((c.start, c.length), (48_000, 48_000));
        let buf = &e.session().pool.get(c.source().unwrap()).unwrap().buffer;
        assert_eq!(buf.channels.len(), 2);
        let peak = buf.channels[1].iter().fold(0.0f32, |m, x| m.max(x.abs()));
        assert!((peak - 0.5).abs() < 0.01, "-6 dB sine peaks near 0.5, got {peak}");

        // Over existing audio it replaces just the selection.
        e.execute("edit.select", &json!({"tracks": [tone.0], "start": 32, "end": 96})).unwrap();
        e.execute("audiosuite.process", &generator).unwrap();
        let ranges: Vec<_> = e.session().tracks[0].clips().iter().map(|c| (c.start, c.length)).collect();
        assert_eq!(ranges, vec![(0, 32), (32, 64)]);
    }

    #[test]
    fn duplicate_track_ids_generate_once_not_per_listing() {
        let mut e = Engine::new(Session::default());
        let t = e.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Tone"));
        e.execute("edit.select", &json!({"tracks": [t.0], "start": 0, "end": 4800})).unwrap();
        // The same track eight times over: it must generate once, not eight times (#896).
        let out = e
            .execute(
                "audiosuite.process",
                &json!({"process": "signal_generator", "tracks": [t.0, t.0, t.0, t.0, t.0, t.0, t.0, t.0], "params": {"freq": 440.0}}),
            )
            .unwrap();
        assert_eq!(out["processed"], 1);
        assert_eq!(e.session().tracks[0].clips().len(), 1, "one clip, not one per duplicate listing");
    }

    #[test]
    fn a_clip_listed_twice_is_processed_once() {
        let (mut e, id) = gained_clip();
        let out =
            e.execute("audiosuite.process", &json!({"process": "time_stretch", "params": {"ratio": 4.0}, "clips": [id.0, id.0, id.0]})).unwrap();
        assert_eq!(out["processed"], 1);
        let c = e.session().tracks[0].clips()[0].clone();
        assert!(c.length <= 64 * 4 + 64, "stretched once, not compounded: {}", c.length);
        assert_eq!(e.session().sources.len(), 2, "one new source, not one per listing");
    }

    #[test]
    fn process_refuses_a_total_budget_across_clips() {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Tone"));
        let buf = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.5; 64]] };
        let src = crate::io::add_source(&mut s, "tone", buf, None, FileFormat::Wav);
        // Three clips each within the per-clip limit whose results together exceed the budget.
        let len = (soundcraft_mix::MAX_RENDER_SAMPLES / 3 + 1) as i64;
        let ids: Vec<u64> = (0..3)
            .map(|k| {
                let id = s.new_clip_id();
                crate::edit::place_clip(&mut s, t, Clip::audio(id, "tone", src, 0, k * len, len));
                id.0
            })
            .collect();
        let mut e = crate::Engine::new(s);
        let before = serde_json::to_value(e.session()).unwrap();
        let out = e.execute("audiosuite.process", &json!({"process": "reverse", "clips": ids}));
        let ok = matches!(out, Err(crate::EngineError::BadParams(_, ref m)) if m.contains("too much audio"));
        assert!(ok, "three clips over budget, but got: {out:?}");
        assert_eq!(serde_json::to_value(e.session()).unwrap(), before, "refused before processing anything");
    }

    #[test]
    fn generate_refuses_a_total_budget_across_tracks() {
        let mut e = Engine::new(Session::default());
        // Two tracks each near the per-track limit: the second would push the total past the budget.
        for n in 0..2 {
            e.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, Some(&format!("T{n}")));
        }
        let t: Vec<_> = e.session().tracks.iter().map(|t| t.id.0).collect();
        // Select both tracks so signal_generator targets them.
        e.execute("edit.select", &json!({"tracks": [t[0], t[1]], "start": 0, "end": 4800})).unwrap();
        e.execute("audiosuite.process", &serde_json::json!({"process": "signal_generator", "track": t[0], "params": {"freq": 440.0}})).unwrap();
        assert_eq!(e.session().tracks[0].clips().len(), 1, "one track generates one clip");
        // Two distinct tracks over the total budget are refused (MAX_RENDER_SAMPLES is f32 samples
        // across all channels; a single track over the limit is already refused per-track).
        let len = (soundcraft_mix::MAX_RENDER_SAMPLES as i64) / 3 * 2;
        let out = e.execute(
            "audiosuite.process",
            &serde_json::json!({"process": "signal_generator", "tracks": [t[0], t[1]], "params": {"freq": 440.0}, "start": 0, "end": len}),
        );
        let ok = matches!(out, Err(crate::EngineError::BadParams(_, ref m)) if m.contains("too much audio"));
        assert!(ok, "two tracks over budget, but got: {out:?}");
    }
}
