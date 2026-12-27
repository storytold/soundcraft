//! Editing the sound inside an audio clip, as the Audio Editor does: cutting, copying and pasting parts of it, silence,
//! gain, fades and the like on a part. Each edit gives the clip a new file and is one undo step; the clip keeps its gain,
//! fades and effects. Joins are crossfaded for two milliseconds, so none clicks.

use super::{CommandSpec, always, bad, spectral::source_sound, str_param};
use crate::{Engine, Result, cmd};
use craft_audio::AudioBuffer;
use serde_json::{Value, json};
use soundcraft_model::{Clip, ClipContent, ClipId, Fade, FadeShape, Session, TrackId};
use soundcraft_time::Samples;

/// The longest clip that can be edited, in seconds.
const LONGEST: f64 = 3600.0;
/// The crossfade at a join, in seconds.
const JOIN: f64 = 0.002;

type Channels = Vec<Vec<f32>>;

/// Sound copied in the Audio Editor.
#[derive(Debug, Clone)]
pub struct CopiedSound {
    pub rate: u32,
    pub channels: Channels,
}

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(
            noundo "clip.audio_copy",
            "Copy Sound",
            [],
            None,
            "{clip, start, end} — copies the sound between two session positions inside an audio clip, without its gain, fades and effects → {copied: samples}",
            always,
            copy
        ),
        cmd!(
            "clip.audio_cut",
            "Cut Sound",
            [],
            None,
            "{clip, start, end, copy?: true} — takes the sound between two session positions out of an audio clip; what follows moves up and the clip gets shorter → {clip, start, end}",
            always,
            cut
        ),
        cmd!(
            "clip.audio_paste",
            "Paste Sound",
            [],
            None,
            "{clip, at, end?, mix?: false} — puts the copied sound into an audio clip at a session position, in place of what is there up to `end`; with `mix` on top of what is there. What follows moves on and the clip gets longer, up to the next clip: `hidden` samples then stay in its file → {clip, start, end, hidden}",
            |e| if e.copied_sound.is_some() { Ok(()) } else { Err("no sound was copied in the Audio Editor".into()) },
            paste
        ),
        cmd!(
            "clip.audio_insert_silence",
            "Insert Silence in the Clip",
            [],
            None,
            "{clip, at, length: samples} — makes room for silence inside an audio clip → {clip, start, end, hidden}",
            always,
            insert_silence
        ),
        cmd!("clip.fade_remove", "Remove the Fade", [], None, "{clip, side: in|out} — takes one fade off a clip", always, remove_fade),
        cmd!(
            "clip.audio_process",
            "Process Sound",
            [],
            None,
            "{clip, start?, end?, process: silence|gain|normalize|reverse|invert|fade_in|fade_out|remove_dc, db?, target_db?: -0.1, shape?: linear|equal power|s-curve|exponential|logarithmic} — changes the sound of an audio clip between two session positions (default: all of it) → {clip, start, end}",
            always,
            process
        ),
    ]
}

/// A clip being edited: its bare sound and the part meant, counted from its start.
struct Edited {
    track: TrackId,
    clip: Clip,
    sound: Channels,
    from: usize,
    to: usize,
    join: usize,
}

fn position(p: &Value, key: &str) -> Option<Samples> {
    p.get(key).and_then(Value::as_i64)
}

fn open(e: &Engine, p: &Value, id: &str) -> Result<Edited> {
    let clip = p.get("clip").and_then(Value::as_u64).map(ClipId).ok_or_else(|| bad(id, "`clip` required"))?;
    let s = e.session();
    let c = s.find_clip(clip).map(|(_, c)| c.clone()).ok_or_else(|| bad(id, "clip not found"))?;
    if c.edit_locked {
        return Err(bad(id, "the clip is locked"));
    }
    let sound = source_sound(s, clip, LONGEST).map_err(|why| bad(id, bare(&why.to_string())))?;
    let inside = |at: Samples| usize::try_from((at - c.start).clamp(0, c.length)).unwrap_or(0);
    let (from, to) = (position(p, "start").map_or(0, inside), position(p, "end").map_or(inside(c.end()), inside));
    let join = s.sample_rate.samples(JOIN) as usize;
    Ok(Edited { track: sound.track, clip: c, sound: sound.channels, from: from.min(to), to: from.max(to), join })
}

pub(super) fn bare(why: &str) -> String {
    why.strip_prefix("bad parameters for `ui.spectral`: ").unwrap_or(why).to_owned()
}

/// Where what was at `at` in the old sound is in the new one; `None` for what is gone.
type Moves<'a> = &'a dyn Fn(Samples) -> Option<Samples>;

/// Gives the clip its new sound. Returns how much of it the next clip leaves no room for.
fn close(e: &mut Engine, edited: Edited, moves: Moves<'_>) -> Samples {
    let Edited { track, clip, sound, .. } = edited;
    let frames = sound.first().map_or(0, Vec::len) as Samples;
    let folder = crate::io::RenderFolder::for_session(e);
    let s = e.session_mut();
    let room = if frames > clip.length { room_after(s, track, &clip) } else { Samples::MAX };
    let buffer = AudioBuffer { sample_rate: s.sample_rate.hz(), channels: sound };
    let source = crate::io::add_rendered(s, folder.as_ref(), &clip.name, buffer);
    let mut new = Clip { content: ClipContent::Audio { source, offset: 0 }, stretch: 1.0, length: frames.min(room).max(1), ..clip.clone() };
    new.gain_env = clip.gain_env.iter().filter_map(|(at, db)| moves(*at).map(|at| (at, *db))).collect();
    if clip.sync_point != 0 {
        new.sync_point = moves(clip.sync_point).filter(|at| *at < new.length).unwrap_or(0);
    }
    new.clamp_fades();
    let id = clip.id;
    super::more_util::replace_clip(s, track, id, new);
    // What Remove Warp would bring back is the sound before the edit.
    let warped = format!("elastic.{}.", id.0);
    s.edit.values.retain(|k, _| !k.starts_with(&warped));
    (frames - frames.min(room)).max(0)
}

/// How long the clip may get before the next one, never less than it is.
fn room_after(s: &Session, track: TrackId, clip: &Clip) -> Samples {
    let next = s.track(track).and_then(|t| t.clips().iter().filter(|c| c.id != clip.id && c.start > clip.start).map(|c| c.start).min());
    next.map_or(Samples::MAX, |at| (at - clip.start).max(clip.length))
}

fn reply(id: ClipId, start: Samples, from: usize, to: usize) -> Value {
    json!({"clip": id.0, "start": start + from as Samples, "end": start + to as Samples})
}

fn keep(e: &mut Engine, ed: &Edited) {
    let channels = ed.sound.iter().map(|c| c.get(ed.from..ed.to).unwrap_or_default().to_vec()).collect();
    e.copied_sound = Some(CopiedSound { rate: e.session().sample_rate.hz(), channels });
}

const NOTHING: &str = "select a part of the clip first";

fn copy(e: &mut Engine, p: &Value) -> Result<Value> {
    let ed = open(e, p, "clip.audio_copy")?;
    if ed.from == ed.to {
        return Err(bad("clip.audio_copy", NOTHING));
    }
    keep(e, &ed);
    Ok(json!({"copied": ed.to - ed.from}))
}

fn cut(e: &mut Engine, p: &Value) -> Result<Value> {
    const ID: &str = "clip.audio_cut";
    let mut ed = open(e, p, ID)?;
    let (from, to) = (ed.from, ed.to);
    if from == to {
        return Err(bad(ID, NOTHING));
    }
    if to - from >= ed.sound.first().map_or(0, Vec::len) {
        return Err(bad(ID, "all of the clip is selected; delete the clip instead"));
    }
    if p.get("copy").and_then(Value::as_bool).unwrap_or(true) {
        keep(e, &ed);
    }
    for c in &mut ed.sound {
        // The end of what goes leads into what follows it.
        let join = ed.join.min(from).min(to - from);
        for i in 0..join {
            let part = (i + 1) as f32 / (join + 1) as f32;
            c[from - join + i] = c[from - join + i] * (1.0 - part) + c[to - join + i] * part;
        }
        c.drain(from..to);
    }
    let (id, start, gone) = (ed.clip.id, ed.clip.start, (to - from) as Samples);
    let (first, last) = (from as Samples, to as Samples);
    close(e, ed, &|at| match at {
        at if at <= first => Some(at),
        at if at < last => None,
        at => Some(at - gone),
    });
    Ok(reply(id, start, from, from))
}

/// `copied` with as many channels as the clip, at its rate.
fn fitting(copied: CopiedSound, channels: usize, rate: u32) -> Channels {
    let sound = if copied.rate == rate { copied.channels } else { soundcraft_dsp::offline::resample(&copied.channels, copied.rate, rate) };
    let had = sound.len().max(1);
    if channels == 1 && had > 1 {
        let len = sound.iter().map(Vec::len).min().unwrap_or(0);
        return vec![(0..len).map(|i| sound.iter().map(|c| c[i]).sum::<f32>() / had as f32).collect()];
    }
    (0..channels).filter_map(|c| sound.get(c % had).cloned()).collect()
}

fn paste(e: &mut Engine, p: &Value) -> Result<Value> {
    const ID: &str = "clip.audio_paste";
    let copied = e.copied_sound.clone().ok_or_else(|| bad(ID, "no sound was copied in the Audio Editor"))?;
    let at = position(p, "at").ok_or_else(|| bad(ID, "`at` required"))?;
    let end = position(p, "end").unwrap_or(at);
    let ed = open(e, &json!({"clip": p.get("clip"), "start": at, "end": end}), ID)?;
    let new = fitting(copied, ed.sound.len(), e.session().sample_rate.hz());
    let mix = p.get("mix").and_then(Value::as_bool).unwrap_or(false);
    Ok(if mix { lay_over(e, ed, &new) } else { insert(e, ed, new) })
}

/// Adds `new` to the sound from the start of the part on, as far as the clip goes.
fn lay_over(e: &mut Engine, mut ed: Edited, new: &Channels) -> Value {
    let from = ed.from;
    let len = new.first().map_or(0, Vec::len).min(ed.sound.first().map_or(0, Vec::len) - from);
    let edge = |i: usize| ((i.min(len - 1 - i) + 1) as f32 / (ed.join + 1) as f32).min(1.0);
    for (c, new) in ed.sound.iter_mut().zip(new) {
        for (i, (x, n)) in c[from..].iter_mut().zip(new).enumerate().take(len) {
            *x += n * edge(i);
        }
    }
    let (id, start) = (ed.clip.id, ed.clip.start);
    close(e, ed, &Some);
    reply(id, start, from, from + len)
}

/// Puts `new` in the place of the part.
fn insert(e: &mut Engine, mut ed: Edited, new: Channels) -> Value {
    let (from, to, len) = (ed.from, ed.to, new.first().map_or(0, Vec::len));
    for (c, mut new) in ed.sound.iter_mut().zip(new) {
        let join = ed.join.min(len / 2);
        for i in 0..join {
            let part = (i + 1) as f32 / (join + 1) as f32;
            // What was there goes on under the start, and what comes next leads in under the end.
            let (was, next) = (c.get(from + i).copied().unwrap_or(0.0), (to + i).checked_sub(join).map_or(0.0, |k| c[k]));
            new[i] = new[i] * part + was * (1.0 - part);
            let k = len - join + i;
            new[k] = new[k] * (1.0 - part) + next * part;
        }
        c.splice(from..to, new);
    }
    let (id, start) = (ed.clip.id, ed.clip.start);
    let (first, last, by) = (from as Samples, to as Samples, len as Samples - (to - from) as Samples);
    let hidden = close(e, ed, &|at| match at {
        at if at <= first => Some(at),
        at if at < last => None,
        at => Some(at + by),
    });
    let mut done = reply(id, start, from, from + len);
    done["hidden"] = json!(hidden);
    done
}

fn insert_silence(e: &mut Engine, p: &Value) -> Result<Value> {
    const ID: &str = "clip.audio_insert_silence";
    let at = position(p, "at").ok_or_else(|| bad(ID, "`at` required"))?;
    let length = position(p, "length").filter(|n| *n > 0).ok_or_else(|| bad(ID, "`length` must be a number of samples above 0"))?;
    let longest = e.session().sample_rate.samples(LONGEST);
    let ed = open(e, &json!({"clip": p.get("clip"), "start": at, "end": at}), ID)?;
    if length > longest - ed.clip.length {
        return Err(bad(ID, "the clip would be too long to edit"));
    }
    let silence = vec![vec![0.0; length as usize]; ed.sound.len()];
    Ok(insert(e, ed, silence))
}

fn process(e: &mut Engine, p: &Value) -> Result<Value> {
    const ID: &str = "clip.audio_process";
    let name = str_param(p, "process").ok_or_else(|| bad(ID, "`process` required"))?;
    let number = |key: &str, default: f64| p.get(key).and_then(Value::as_f64).filter(|x| x.is_finite()).unwrap_or(default) as f32;
    let mut ed = open(e, p, ID)?;
    let (from, to) = (ed.from, ed.to);
    if from == to {
        return Err(bad(ID, NOTHING));
    }
    let mut part: Channels = ed.sound.iter().map(|c| c[from..to].to_vec()).collect();
    let gain = |part: &mut Channels, g: f32| part.iter_mut().flatten().for_each(|x| *x *= g);
    let mut joined = true;
    match name {
        "silence" => gain(&mut part, 0.0),
        "gain" => gain(&mut part, soundcraft_dsp::db_to_gain(number("db", 0.0).clamp(-144.0, 48.0))),
        "normalize" => {
            let peak = part.iter().flatten().fold(0.0_f32, |m, x| m.max(x.abs()));
            if peak <= 1e-7 {
                return Err(bad(ID, "there is only silence there"));
            }
            gain(&mut part, soundcraft_dsp::db_to_gain(number("target_db", -0.1).clamp(-60.0, 0.0)) / peak);
        }
        "reverse" => part.iter_mut().for_each(|c| c.reverse()),
        "invert" => gain(&mut part, -1.0),
        "remove_dc" => part.iter_mut().for_each(|c| {
            let middle = (c.iter().map(|x| f64::from(*x)).sum::<f64>() / c.len() as f64) as f32;
            c.iter_mut().for_each(|x| *x -= middle);
        }),
        "fade_in" | "fade_out" => {
            let shape = str_param(p, "shape").map_or(Some(FadeShape::Linear), FadeShape::from_id).ok_or_else(|| bad(ID, "unknown fade shape"))?;
            let len = to - from;
            let fade = Fade { len: len as Samples, shape, curvature: 0.0 };
            for c in &mut part {
                for (i, x) in c.iter_mut().enumerate() {
                    let at = (i as f32 + 0.5) / len as f32;
                    *x *= fade.gain(if name == "fade_in" { at } else { 1.0 - at });
                }
            }
            joined = false;
        }
        _ => return Err(bad(ID, format!("unknown process `{name}`"))),
    }
    let len = to - from;
    let whole = len == ed.sound.first().map_or(0, Vec::len);
    let join = if joined && !whole { ed.join.min(len / 2) } else { 0 };
    for (c, part) in ed.sound.iter_mut().zip(part) {
        for (i, (x, new)) in c[from..to].iter_mut().zip(part).enumerate() {
            let inside = if join == 0 { 1.0 } else { ((i.min(len - 1 - i) + 1) as f32 / (join + 1) as f32).min(1.0) };
            *x = *x * (1.0 - inside) + new * inside;
        }
    }
    let (id, start) = (ed.clip.id, ed.clip.start);
    close(e, ed, &Some);
    Ok(reply(id, start, from, to))
}

fn remove_fade(e: &mut Engine, p: &Value) -> Result<Value> {
    const ID: &str = "clip.fade_remove";
    let clip = p.get("clip").and_then(Value::as_u64).map(ClipId).ok_or_else(|| bad(ID, "`clip` required"))?;
    let c = e.session_mut().find_clip_mut(clip).ok_or_else(|| bad(ID, "clip not found"))?;
    match str_param(p, "side") {
        Some("in") => c.fade_in = Fade::default(),
        Some("out") => c.fade_out = Fade::default(),
        _ => return Err(bad(ID, "side must be in or out")),
    }
    Ok(json!({"clip": clip.0}))
}

/// The place nearest to `at`, up to 10 ms away, where the clip's sound crosses zero; `at` when there is none.
pub fn zero_crossing(s: &Session, clip: ClipId, at: Samples) -> Samples {
    let Some((track, c)) = s.find_clip(clip) else { return at };
    let near = s.sample_rate.samples(0.01);
    let range = soundcraft_time::Range::new((at - near).max(c.start), (at + near).min(c.end()));
    if range.len() < 2 {
        return at;
    }
    let sound = soundcraft_mix::render_clips(s, track, range);
    let level = |i: usize| sound.iter().filter_map(|c| c.get(i)).sum::<f32>();
    let crossings = (1..range.len() as usize).filter(|i| level(*i) == 0.0 || (level(i - 1) < 0.0) != (level(*i) < 0.0));
    crossings.map(|i| range.start + i as Samples).min_by_key(|x| (x - at).abs()).unwrap_or(at)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use soundcraft_model::{ChannelFormat, FileFormat, TrackKind};
    use soundcraft_time::Range;

    /// A clip of 12,000 samples at 1000 whose sound rises from 0 to 1, and one after it at 20,000.
    fn ramp() -> (Engine, TrackId, u64) {
        let mut e = Engine::default();
        let s = e.session_mut();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("T"));
        let sound = (0..12_000).map(|i| i as f32 / 12_000.0).collect();
        let source = crate::io::add_source(s, "a.wav", AudioBuffer { sample_rate: 48_000, channels: vec![sound] }, None, FileFormat::Wav);
        let ids = [s.new_clip_id(), s.new_clip_id()];
        let mut clip = Clip::audio(ids[0], "A", source, 0, 1000, 12_000);
        clip.gain_env = vec![(2000, 0.0), (10_000, 0.0)];
        crate::edit::place_clip(s, t, clip);
        crate::edit::place_clip(s, t, Clip::audio(ids[1], "B", source, 0, 20_000, 4000));
        (e, t, ids[0].0)
    }

    fn sound(e: &Engine, t: TrackId) -> Vec<f32> {
        soundcraft_mix::render_clips(e.session(), t, Range::new(1000, 20_000)).swap_remove(0)
    }

    fn clip(e: &Engine, id: u64) -> Clip {
        e.session().find_clip(ClipId(id)).unwrap().1.clone()
    }

    #[test]
    fn a_part_is_cut_out_and_pasted_elsewhere() {
        let (mut e, t, id) = ramp();
        let before = sound(&e, t);
        assert!(e.execute("clip.audio_paste", &json!({"clip": id, "at": 1000})).is_err());
        e.execute("clip.audio_cut", &json!({"clip": id, "start": 4000, "end": 7000})).unwrap();
        let c = clip(&e, id);
        assert_eq!((c.start, c.length, c.gain_env.clone()), (1000, 9000, vec![(2000, 0.0), (7000, 0.0)]));
        let now = sound(&e, t);
        assert_eq!(now[..2900], before[..2900]);
        assert_eq!(now[3000..9000], before[6000..12_000]);
        // Pasted back where it was, it is the sound it was but for the joins.
        let done = e.execute("clip.audio_paste", &json!({"clip": id, "at": 4000})).unwrap();
        assert_eq!((done["start"].as_i64(), done["end"].as_i64(), done["hidden"].as_i64()), (Some(4000), Some(7000), Some(0)));
        let back = sound(&e, t);
        assert_eq!((clip(&e, id).length, clip(&e, id).gain_env.len()), (12_000, 2));
        for (i, (a, b)) in before.iter().zip(&back).enumerate() {
            let join = (2900..3100).contains(&i) || (5900..6000).contains(&i);
            assert!((a - b).abs() < if join { 0.3 } else { 1e-6 }, "{i}: {a} {b}");
        }
        e.execute("edit.undo", &json!({})).unwrap();
        e.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(sound(&e, t), before);
        assert!(e.execute("clip.audio_cut", &json!({"clip": id})).unwrap_err().to_string().contains("delete the clip"));
    }

    #[test]
    fn a_longer_clip_stops_at_the_next_one_and_keeps_the_rest_in_its_file() {
        let (mut e, t, id) = ramp();
        let done = e.execute("clip.audio_insert_silence", &json!({"clip": id, "at": 3000, "length": 10_000})).unwrap();
        assert_eq!((clip(&e, id).length, done["hidden"].as_i64()), (19_000, Some(3000)));
        let next = e.session().track(t).unwrap().clips()[1].clone();
        assert_eq!((next.start, next.length), (20_000, 4000));
        assert!(sound(&e, t)[2200..11_800].iter().all(|x| *x == 0.0));
        let source = clip(&e, id).source().and_then(|s| e.session().source(s)).unwrap().frames;
        assert_eq!(source, 22_000);
    }

    #[test]
    fn processes_change_the_part_only() {
        for (what, p, at_middle) in [
            ("silence", json!({}), 0.0),
            ("gain", json!({"db": -6.0206}), 0.25),
            ("normalize", json!({"target_db": 0.0}), 0.5 / (7000.0 / 12_000.0)),
            ("reverse", json!({}), 0.5),
            ("invert", json!({}), -0.5),
            ("fade_in", json!({}), 0.25),
            ("fade_out", json!({}), 0.25),
            ("remove_dc", json!({}), 0.0),
        ] {
            let (mut e, t, id) = ramp();
            let before = sound(&e, t);
            let mut params = json!({"clip": id, "start": 6000, "end": 8000, "process": what});
            params.as_object_mut().unwrap().extend(p.as_object().unwrap().clone());
            e.execute("clip.audio_process", &params).unwrap();
            let now = sound(&e, t);
            assert_eq!((&now[..5000], &now[7000..]), (&before[..5000], &before[7000..]), "{what}");
            assert!((now[6000] - at_middle).abs() < 2e-3, "{what}: {}", now[6000]);
        }
        let (mut e, _, id) = ramp();
        assert!(e.execute("clip.audio_process", &json!({"clip": id, "process": "nonsense"})).is_err());
        e.session_mut().find_clip_mut(ClipId(id)).unwrap().edit_locked = true;
        assert!(e.execute("clip.audio_process", &json!({"clip": id, "process": "silence"})).unwrap_err().to_string().contains("locked"));
    }

    #[test]
    fn a_mono_part_goes_into_both_sides_of_a_stereo_clip_and_can_be_laid_over() {
        let (mut e, _, id) = ramp();
        e.execute("clip.audio_copy", &json!({"clip": id, "start": 6000, "end": 8000})).unwrap();
        let s = e.session_mut();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("S"));
        let buffer = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 9000], vec![-0.25; 9000]] };
        let source = crate::io::add_source(s, "s.wav", buffer, None, FileFormat::Wav);
        let stereo = s.new_clip_id();
        crate::edit::place_clip(s, t, Clip::audio(stereo, "S", source, 0, 0, 9000));
        e.execute("clip.audio_paste", &json!({"clip": stereo.0, "at": 3000, "mix": true})).unwrap();
        let now = soundcraft_mix::render_clips(e.session(), t, Range::new(0, 9000));
        assert!((now[0][4000] - 0.75).abs() < 1e-3 && (now[1][4000] - 0.25).abs() < 1e-3, "{} {}", now[0][4000], now[1][4000]);
        assert_eq!((now[0].len(), now[0][8000]), (9000, 0.25));
    }

    #[test]
    fn a_place_goes_to_the_nearest_zero_crossing() {
        let (mut e, t, _) = ramp();
        let s = e.session_mut();
        let sound = (0..48_000).map(|i| (i as f32 * std::f32::consts::TAU / 480.0 + 0.1).sin()).collect();
        let source = crate::io::add_source(s, "z.wav", AudioBuffer { sample_rate: 48_000, channels: vec![sound] }, None, FileFormat::Wav);
        let id = s.new_clip_id();
        crate::edit::place_clip(s, t, Clip::audio(id, "Z", source, 0, 100_000, 48_000));
        let at = zero_crossing(s, id, 101_000);
        assert!((at - 100_953).abs() <= 1, "{at}");
        assert_eq!(zero_crossing(s, ClipId(9999), 5), 5);
    }
}
