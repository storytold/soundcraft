//! AudioSuite-style offline processing of selected clips.
use super::{CommandSpec, bad, clip_ids_param, has_selection, range_param, str_param, tracks_param};
use soundcraft_time::{Range, Samples};

use crate::io::{RENDER_BLOCK, Render, RenderOut};
use crate::{Engine, EngineError, Result, cmd};
use craft_audio::AudioBuffer;
use serde_json::{Value, json};
use soundcraft_dsp::Transport;
use soundcraft_dsp::follow::part;
use soundcraft_dsp::offline::{SpeedRampChange, SpeedRampMap, SpeedRampSelection};
#[cfg(test)]
use soundcraft_model::FileFormat;
use soundcraft_model::{Clip, ClipContent, ClipId, Insert, Mixer, Session, TrackId, TrackKind};

pub fn specs() -> Vec<CommandSpec> {
    vec![cmd!(
        "audiosuite.process",
        "AudioSuite Process",
        [],
        None,
        "{process: <plugin id: built-in (engine.plugins), or an installed `clap:`, `vst3:` or `au:` effect> | normalize | reverse | invert | gain | duplicate | time_stretch | pitch_shift | varispeed | speed_ramp | signal_generator, params?: {..}, state?: base64 (an installed plugin's settings, as mix.insert_state takes them; `params` go on top), clips?, tracks?, start?, end?} — an installed plugin takes params by id or name, as numbers, and runs alone, without the track's own inserts; signal_generator fills start..end (default: the selection) with a new clip on each audio track in `tracks` (default: the selected tracks); speed_ramp takes change (0 slow down, 1 speed up), selection (0 fit to, 1 extend) and fades (1 on, 0 off)",
        has_selection,
        process
    )]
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
    let mut params: Vec<(String, f32)> = p
        .get("params")
        .and_then(Value::as_object)
        .map(|o| o.iter().filter_map(|(k, v)| v.as_f64().filter(|x| x.is_finite()).map(|x| (k.clone(), x as f32))).collect())
        .unwrap_or_default();
    params.extend(soundcraft_dsp::linked_sides(&name, &params, |_| None));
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
    let hosted = if known { None } else { hosted_effect(&name, p)? };
    if !known && hosted.is_none() {
        return Err(bad("audiosuite.process", format!("unknown process `{name}`")));
    }
    if soundcraft_dsp::keeps_file(&name) {
        return Err(bad("audiosuite.process", format!("`{name}` plays a file, and AudioSuite has none to load into it: use it as an insert")));
    }
    if soundcraft_dsp::is_generator(&name) && p.get("clips").is_none() && p.get("clip").is_none() {
        let r = range_param(e, "audiosuite.process", p)?;
        if !r.is_empty() {
            return generate(e, p, &name, &params, r);
        }
    }
    let ids = clip_ids_param(e, "audiosuite.process", p)?;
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
    // Each clip is the part of the work its length makes it.
    let mut lengths = Vec::new();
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
        lengths.push((*id, clip.length.max(0) as f32));
        let frames = (clip.length.max(0) as f64 * grows).ceil() as usize;
        budget = budget
            .checked_sub(frames.saturating_mul(channels))
            .ok_or_else(|| bad("audiosuite.process", "too much audio to process in one command"))?;
    }
    // Invert and Duplicate are phase/copy operations. The clip's gain stays a clip gain, the same
    // way its fades stay editable. Other processes bake it into a new file at unity gain.
    let keeps_gain = matches!(name.as_str(), "invert" | "duplicate");
    let total = lengths.iter().map(|(_, len)| len).sum::<f32>().max(1.0);
    let (mut done, mut before) = (0, 0.0);
    // `None` when the clip gave no audio.
    let mut one = |id: ClipId| -> Result<Option<()>> {
        let Some((track, clip)) = e.session().find_clip(id).map(|(t, c)| (t, c.clone())) else { return Ok(None) };
        // Render a copy without the clip's fades so they stay editable, and not muted: a muted
        // clip stays muted, but its audio must not become silence.
        let mut tmp = e.session().clone();
        if let Some(c) = tmp.find_clip_mut(id) {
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
        let srf = sr.as_f64() as f32;
        let called = hosted.as_ref().map(|i| crate::cmd::hosted_plugin_name(&i.plugin));
        let new_name = format!("{}-{}", clip.name, short(called.as_deref().unwrap_or(&name)));
        let folder = crate::io::RenderFolder::for_session(e);
        // These need the whole clip before they can give its first sample.
        let whole = matches!(name.as_str(), "normalize" | "reverse" | "time_stretch" | "pitch_shift" | "varispeed" | "speed_ramp");
        let (src, frames) = if whole {
            // How much of the clip's time goes into reading it, and then into the process.
            let (read, made) = if matches!(name.as_str(), "normalize" | "reverse") { (0.45, 0.55) } else { (0.05, 0.95) };
            let mut audio = part(0.0, read, || crate::io::render_clips_whole(render_session, track, clip.range(), &clip.name))?;
            let out = part(read, made, || match name.as_str() {
                "normalize" => {
                    soundcraft_dsp::offline::normalize(&mut audio, get("target_db", -0.1), false);
                    audio
                }
                "reverse" => {
                    soundcraft_dsp::offline::reverse(&mut audio);
                    audio
                }
                "time_stretch" => soundcraft_dsp::offline::time_stretch(&audio, ratio, srf),
                "pitch_shift" => soundcraft_dsp::offline::pitch_shift(&audio, semitones, srf),
                "varispeed" => soundcraft_dsp::offline::resample(&audio, sr.hz(), to),
                _ => soundcraft_dsp::offline::speed_ramp(&audio, change, selection, fades),
            });
            // (a process that was stopped gives no error of its own)
            crate::io::go_on(0, 1)?;
            let frames = out.first().map_or(0, Vec::len);
            if frames == 0 {
                return Ok(None);
            }
            let buf = AudioBuffer { sample_rate: sr.hz(), channels: out };
            (part(made, 1.0, || crate::io::add_whole(e.session_mut(), folder.as_ref(), &new_name, buf)), frames)
        } else {
            let frames = usize::try_from(clip.range().len()).unwrap_or(0);
            if frames == 0 {
                return Ok(None);
            }
            let channels = render_session.track(track).map_or(1, |t| t.channels().max(1));
            let run = |out: &mut RenderOut| {
                if let Some(insert) = &hosted {
                    return through_hosted(render_session, track, &clip, insert, out);
                }
                let each = |f: &mut RenderOut| crate::io::render_clips_to(render_session, track, clip.range(), &clip.name, f);
                let change: &dyn Fn(&mut [Vec<f32>]) = match name.as_str() {
                    "duplicate" => return each(out),
                    "invert" => &soundcraft_dsp::offline::invert,
                    "gain" if soundcraft_dsp::plugin_info("gain").is_none() || params.iter().any(|(k, _)| k == "db") => {
                        &|audio| soundcraft_dsp::offline::gain(audio, get("db", 0.0))
                    }
                    plugin => {
                        return apply(
                            &PluginJob { id: plugin, params: &params, channels, frames, srf, transport: &tempo_at(e.session(), clip.start) },
                            each,
                            out,
                        );
                    }
                };
                let mut changed = Vec::new();
                each(&mut |block, n| {
                    changed.resize_with(block.len(), Vec::new);
                    changed.clone_from_slice(block);
                    change(&mut changed);
                    out(&changed, n)
                })
            };
            let audio = crate::io::render_audio(e.session(), folder.as_ref(), &Render { name: &new_name, channels, frames, run: &run })?;
            (crate::io::add_rendered(e.session_mut(), &new_name, audio), frames)
        };
        let s = e.session_mut();
        let mut nc: Clip = clip.clone();
        nc.name = new_name;
        nc.content = ClipContent::Audio { source: src, offset: 0 };
        nc.length = i64::try_from(frames).unwrap_or(nc.length);
        nc.clamp_fades();
        // The render already has the clip's stretch applied; keeping it would stretch the new file again.
        nc.stretch = 1.0;
        if soundcraft_mix::clip_gain_bypassed(s, id) {
            // It isn't in the new audio, so the clip keeps it, bypassed, moved with the audio.
            if name == "speed_ramp" {
                let len = usize::try_from(clip.length).unwrap_or(0);
                ramp_gain_line(&mut nc, &clip, &SpeedRampMap::new(len, change, selection));
            } else {
                fit_gain_line(&mut nc, &clip, name == "reverse");
            }
        } else if !keeps_gain {
            nc.gain_db = 0.0;
            nc.gain_env.clear();
        }
        // A ramp runs between normal speed and a stop, so its length says nothing about the tempo: Extend and Fit To
        // average the same speed. Only the stretch already in the audio comes out of the recorded tempo.
        let new_len = if name == "speed_ramp" { clip.length } else { nc.length };
        let same_time = nc.length == clip.length && !soundcraft_dsp::is_generator(&name) && name != "reverse";
        super::more_util::replace_clip(s, track, id, nc);
        super::more_util::audio_rendered(s, &clip, new_len);
        // A warped clip's points stay on its sound, which is now in the new file, as long as the process keeps its time.
        if same_time {
            super::clip::rendered_anew(s, &clip, 1.0);
        }
        Ok(Some(()))
    };
    for (id, len) in lengths {
        let after = before + len;
        if part(before / total, after / total, || one(id))?.is_some() {
            done += 1;
        }
        before = after;
    }
    Ok(json!({"processed": done, "process": name}))
}

/// Whether `p` asks for an installed plugin, which only the thread with its windows may run.
pub(crate) fn runs_hosted_plugin(p: &Value) -> bool {
    str_param(p, "process").or_else(|| str_param(p, "plugin")).is_some_and(soundcraft_mix::is_third_party)
}

/// The installed effect `id` with the settings `p` gives it, or `None` when `id` isn't an installed plugin's.
fn hosted_effect(id: &str, p: &Value) -> Result<Option<Insert>> {
    const CMD: &str = "audiosuite.process";
    if !soundcraft_mix::is_third_party(id) {
        return Ok(None);
    }
    let info = super::clap::plugin_info(id).ok_or_else(|| super::clap::unknown_plugin(CMD, id))?;
    if info.is_instrument {
        return Err(bad(CMD, format!("`{}` is an instrument: AudioSuite runs effects", info.name)));
    }
    let mut insert = Insert::new(info.id);
    if let Some(state) = p.get("state").filter(|v| !v.is_null()) {
        insert.state = Some(state.as_str().ok_or_else(|| bad(CMD, "`state` must be base64 text"))?.to_owned());
        if insert.state_bytes().is_none_or(|b| b.is_empty()) {
            return Err(bad(CMD, "`state` is not base64"));
        }
    }
    if let Some(params) = p.get("params").filter(|v| !v.is_null()) {
        let params = params.as_object().ok_or_else(|| bad(CMD, "`params` must be an object"))?;
        for (param, value) in super::mix::bind_param_values(CMD, info, params)? {
            // (a text only the plugin itself can read)
            let value = value.as_f64().filter(|v| v.is_finite()).ok_or_else(|| bad(CMD, format!("`{}` must be a number", param.name)))?;
            insert.params.insert(param.id.to_string(), value as f32);
        }
    }
    Ok(Some(insert))
}

/// Hands `clip`, the only one on `track` in `s`, to `out` as it sounds through `insert` alone: as long as it is
/// and in time with it.
fn through_hosted(s: &Session, track: TrackId, clip: &Clip, insert: &Insert, out: &mut RenderOut) -> Result<()> {
    let mut s = s.clone();
    // The plugin's delay comes out whatever the session does about delay.
    s.edit.delay_compensation = true;
    if let Some(t) = s.track_mut(track) {
        t.inactive = false;
        t.instrument = None;
        t.automation.clear();
        t.mixer = Mixer::new(t.format);
        if let Some(slot) = t.mixer.inserts.first_mut() {
            *slot = Some(insert.clone());
        }
    }
    let played = crate::io::render_track_through(&s, track, clip.range(), &clip.name, out)?;
    if !played.missing.is_empty() {
        return Err(super::clap::unknown_plugin("audiosuite.process", &insert.plugin));
    }
    if !played.failed.is_empty() {
        let name = crate::cmd::hosted_plugin_name(&insert.plugin);
        return Err(EngineError::Io(format!("{name} put out invalid sound, so `{}` was left as it was", clip.name)));
    }
    Ok(())
}

/// Stretch the gain line `c` has from `old` to the length of `c`, turned around with `reverse`.
fn fit_gain_line(c: &mut Clip, old: &Clip, reverse: bool) {
    if old.gain_env.is_empty() {
        return;
    }
    if reverse {
        let last = old.length.saturating_sub(1);
        c.gain_env = old.gain_env.iter().rev().map(|&(at, db)| (last.saturating_sub(at), db)).filter(|p| p.0 >= 0).collect();
        // The points at or past the old end are gone: the level there starts the line.
        if c.gain_env.first().is_none_or(|p| p.0 > 0) {
            c.gain_env.insert(0, (0, old.env_db_at(last)));
        }
    }
    let scale = c.length as f64 / old.length.max(1) as f64;
    for (at, _) in &mut c.gain_env {
        *at = soundcraft_time::to_samples(*at as f64 * scale);
    }
    c.gain_env.dedup_by_key(|p| p.0);
}

/// A point of a gain line that a speed ramp is moving: where it is in the new audio, the position
/// in the old audio played there, and its level.
#[derive(Clone, Copy)]
struct Ramped {
    at: usize,
    source: f64,
    db: f32,
}

/// How far, in dB, a straight piece of a ramped gain line may be from the curve it stands for.
const RAMP_TOLERANCE_DB: f32 = 0.1;

/// Bend the gain line `c` has from `old` along with the audio `ramp` moves. The breakpoints follow
/// their audio, those on audio that is no longer played give way to the level at that end, and
/// where the ramp curves a sloped piece it gets more breakpoints.
fn ramp_gain_line(c: &mut Clip, old: &Clip, ramp: &SpeedRampMap) {
    if old.gain_env.is_empty() {
        return;
    }
    let end = ramp.out_len();
    let (first, last) = (ramp.source(0), ramp.source(end));
    let end_point = |at: usize, source: f64| Ramped { at, source, db: old.env_db_at(soundcraft_time::to_samples(source)) };
    let mut points = Vec::new();
    if old.gain_env.iter().any(|p| (p.0 as f64) < first) {
        points.push(end_point(0, first));
    }
    for &(at, db) in &old.gain_env {
        let source = at as f64;
        if source < first || source > last {
            continue;
        }
        // The first output position that has reached this one.
        let (mut low, mut high) = (0, end);
        while low < high {
            let mid = low + (high - low) / 2;
            if ramp.source(mid) < source {
                low = mid + 1;
            } else {
                high = mid;
            }
        }
        // The end of the played audio is the end of the new one, however flat the ramp is there.
        points.push(Ramped { at: if source >= last { end } else { low }, source, db });
    }
    if old.gain_env.iter().any(|p| p.0 as f64 > last) {
        points.push(end_point(end, last));
    }
    let mut line = Vec::with_capacity(points.len());
    let mut from: Option<Ramped> = None;
    for to in points {
        if let Some(from) = from {
            follow_ramp(&mut line, ramp, from, to);
        }
        line.push((i64::try_from(to.at).unwrap_or(c.length), to.db));
        from = Some(to);
    }
    line.dedup_by_key(|p| p.0);
    c.gain_env = line;
}

/// Add to `line` the breakpoints between `from` and `to` that keep it on the curve `ramp` makes of
/// the straight piece between their positions in the old audio.
fn follow_ramp(line: &mut Vec<(i64, f32)>, ramp: &SpeedRampMap, from: Ramped, to: Ramped) {
    let span = to.source - from.source;
    if to.at.saturating_sub(from.at) < 2 || span <= 0.0 {
        return;
    }
    let at = from.at + (to.at - from.at) / 2;
    let source = ramp.source(at);
    let db = from.db + (to.db - from.db) * ((source - from.source) / span).clamp(0.0, 1.0) as f32;
    let straight = from.db + (to.db - from.db) * ((at - from.at) as f32 / (to.at - from.at) as f32);
    if (db - straight).abs() <= RAMP_TOLERANCE_DB {
        return;
    }
    let mid = Ramped { at, source, db };
    follow_ramp(line, ramp, from, mid);
    line.push((i64::try_from(at).unwrap_or(i64::MAX), db));
    follow_ramp(line, ramp, mid, to);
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
    let all = tracks.len() as f32;
    for (i, track) in tracks.into_iter().enumerate() {
        let Some(t) = e.session().track(track).filter(|t| t.kind == TrackKind::Audio) else { continue };
        let channels = t.channels().max(1);
        let frames = usize::try_from(r.len()).unwrap_or(0).min(crate::io::render_limit(channels));
        let clip_name = format!("{}-{}", t.name, short(name));
        let folder = crate::io::RenderFolder::for_session(e);
        let silence = |f: &mut RenderOut| {
            let block = vec![vec![0.0; RENDER_BLOCK]; channels];
            (0..frames).step_by(RENDER_BLOCK).try_for_each(|at| f(&block, RENDER_BLOCK.min(frames - at)))
        };
        let run = |out: &mut RenderOut| {
            apply(
                &PluginJob { id: name, params, channels, frames, srf: sr.as_f64() as f32, transport: &tempo_at(e.session(), r.start) },
                silence,
                out,
            )
        };
        let render = Render { name: &clip_name, channels, frames, run: &run };
        let audio = part(i as f32 / all, (i + 1) as f32 / all, || crate::io::render_audio(e.session(), folder.as_ref(), &render))?;
        let s = e.session_mut();
        let src = crate::io::add_rendered(s, &clip_name, audio);
        let id = s.new_clip_id();
        crate::edit::place_clip(s, track, Clip::audio(id, &clip_name, src, 0, r.start, i64::try_from(frames).unwrap_or(0)));
        clips.push(id.0);
    }
    if clips.is_empty() {
        return Err(bad("audiosuite.process", "select an audio track to generate on"));
    }
    Ok(json!({"processed": clips.len(), "process": name, "clips": clips}))
}

/// The song's tempo and meter at `at`, for a process that follows them. A tempo change inside the
/// clip isn't followed.
fn tempo_at(s: &Session, at: Samples) -> Transport {
    // To the nearest tick: a clip on the bar of a change starts on a whole sample, which can be just before the bar.
    let tick = s.tempo.samples_to_ticks(at, s.sample_rate);
    let meter = s.tempo.meter_at_tick(tick);
    Transport { tempo: s.tempo.tempo_at_tick(tick), numerator: meter.numerator, denominator: meter.denominator, ..Transport::default() }
}

/// What [`apply`] runs on the audio it is handed.
struct PluginJob<'a> {
    id: &'a str,
    params: &'a [(String, f32)],
    channels: usize,
    frames: usize,
    srf: f32,
    transport: &'a Transport,
}

/// Runs plugin `job` over the audio `input` hands over, and hands the result to `out`.
fn apply(job: &PluginJob<'_>, input: impl FnOnce(&mut RenderOut) -> Result<()>, out: &mut RenderOut) -> Result<()> {
    let Some(mut pl) = soundcraft_dsp::create(job.id) else { return Err(bad("audiosuite.process", format!("cannot create `{}`", job.id))) };
    pl.prepare(job.srf, 1024, job.channels);
    let info = pl.info();
    for p in info.params {
        pl.set_param(p.id, info.start(p));
    }
    for (k, v) in job.params {
        pl.set_param(k, *v);
    }
    pl.set_transport(job.transport);
    let mut run = soundcraft_dsp::offline::PluginRun::new(pl.as_mut(), job.channels, job.srf, job.frames);
    let mut done = vec![Vec::new(); job.channels];
    input(&mut |block, n| {
        run.push(block, n, &mut done);
        out(&done, done.first().map_or(0, Vec::len))?;
        done.iter_mut().for_each(Vec::clear);
        Ok(())
    })?;
    run.finish(&mut done);
    out(&done, done.first().map_or(0, Vec::len))
}

fn short(n: &str) -> String {
    let s: String = n.split('_').map(|w| w.chars().take(4).collect::<String>()).collect::<Vec<_>>().join("");
    s.chars().take(8).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_audio::AudioBuffer;
    use soundcraft_model::{ChannelFormat, TrackKind};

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
    fn a_clip_on_the_bar_of_a_change_takes_the_new_tempo_and_meter() {
        let mut s = Session::default();
        let bar = 4 * soundcraft_time::TICKS_PER_QUARTER;
        s.tempo.set_tempo(0, 130.0).unwrap();
        s.tempo.set_tempo(bar, 95.0).unwrap();
        s.tempo.set_meter(bar, 3, 4).unwrap();
        let at = s.tempo.tick_to_samples(bar, s.sample_rate);
        let now = tempo_at(&s, at);
        assert_eq!((now.tempo, now.numerator, now.denominator), (95.0, 3, 4));
        let before = tempo_at(&s, at - 480);
        assert_eq!((before.tempo, before.numerator, before.denominator), (130.0, 4, 4));
    }

    #[test]
    fn a_plugin_that_is_not_installed_is_named_and_leaves_the_clip() {
        crate::cmd::clap::leave_out_system_plugin_folders();
        let (mut e, id) = gained_clip();
        let before = e.session_arc();
        for plugin in ["clap:com.example.reverb", "vst3:00112233445566778899AABBCCDDEEFF", "au:aufx:zzzz:zzzz"] {
            let err = e.execute("audiosuite.process", &json!({"process": plugin, "clips": [id.0]})).unwrap_err().to_string();
            assert!(err.contains(plugin), "{plugin}: {err}");
            assert!(std::sync::Arc::ptr_eq(&before, &e.session_arc()), "{plugin} changed the session");
        }
        let spec = specs().into_iter().find(|s| s.id == "audiosuite.process").unwrap();
        assert!(spec.params.contains("<plugin id: built-in (engine.plugins), or an installed"), "the help says which ids it takes: {}", spec.params);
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
    fn a_process_that_follows_the_song_renders_what_the_insert_plays() {
        for (link, tempo, beats) in [(1, 90.0, 4), (1, 150.0, 3), (0, 90.0, 3)] {
            let mut s = Session::default();
            s.tempo.set_tempo(0, tempo).unwrap();
            s.tempo.set_meter(0, beats, 4).unwrap();
            let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("Pad"));
            let audio = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.5; 96_000]; 2] };
            let src = crate::io::add_source(&mut s, "pad", audio, None, FileFormat::Wav);
            let id = s.new_clip_id();
            crate::edit::place_clip(&mut s, t, Clip::audio(id, "pad", src, 0, 0, 96_000));
            let mut e = Engine::new(s);
            let play = |e: &Engine| soundcraft_mix::render_range(e.session(), Range::new(0, 96_000), 512);
            let params = json!({"link_tempo": link});
            e.execute("mix.insert", &json!({"track": t.0, "slot": 0, "plugin": "auto_pan", "params": params})).unwrap();
            let inserted = play(&e);
            e.execute("edit.undo", &json!({})).unwrap();
            e.execute("audiosuite.process", &json!({"process": "auto_pan", "params": params, "clips": [id.0]})).unwrap();
            let apart = play(&e).iter().zip(&inserted).flat_map(|(a, b)| a.iter().zip(b)).fold(0.0f32, |m, (a, b)| m.max((a - b).abs()));
            assert!(apart < 1e-3, "link {link}, {tempo} bpm, {beats}/4: {apart}");
        }
    }

    #[test]
    fn a_delay_follows_the_songs_tempo_and_its_own_link() {
        let echo = |bpm: f64, params: Value| {
            let mut s = Session::default();
            s.tempo.set_tempo(0, bpm).unwrap();
            let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Click"));
            let mut click = vec![0.0; 48_000];
            click[0] = 0.5;
            let src = crate::io::add_source(&mut s, "click", AudioBuffer { sample_rate: 48_000, channels: vec![click] }, None, FileFormat::Wav);
            let id = s.new_clip_id();
            crate::edit::place_clip(&mut s, t, Clip::audio(id, "click", src, 0, 0, 48_000));
            let mut e = Engine::new(s);
            e.execute("audiosuite.process", &json!({"process": "mod_delay", "params": params, "clips": [id.0]})).unwrap();
            let clip = e.session().tracks[0].clips()[0].clone();
            let out = soundcraft_mix::render_clips(e.session(), t, clip.range());
            out[0].iter().enumerate().max_by(|a, b| a.1.abs().total_cmp(&b.1.abs())).unwrap().0
        };
        let eighth = json!({"note": 4, "sync": 1, "mix": 100, "lpf": 20_000});
        let (slow, fast) = (echo(90.0, eighth.clone()), echo(180.0, eighth));
        assert!(fast > 0 && slow.abs_diff(2 * fast) <= 4, "an eighth at 90 bpm {slow}, at 180 bpm {fast}");
        let right = echo(120.0, json!({"right_time": 500, "right_mix": 100}));
        assert!(right.abs_diff(24_000) <= 4, "the right side's time counts for both while linked: {right}");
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
