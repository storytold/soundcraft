//! Daft Mug's pads: what each plays, and what is done with a whole pad or kit.
//!
//! A pad's settings are parameters of the instrument (`mix.instrument_param`, `pad01_gain` and so
//! on). What it plays is a source of the session, saved in `Audio Files/` like any other. Slices,
//! variants and another tempo leave the sample as it is: a slice is a start and an end, and a
//! sample at another tempo is a source of its own beside the one it came from.
//!
//! Presets and kits are the files of the Daft Mug plug-in (`.dmpad`, `.dmkit`), read and written.
//! A kit written here has its samples in a folder beside it, so it can be moved with them.

mod kit;
mod xml;

use super::{CommandSpec, bad, has_selection, str_param, tracks_required};
use crate::{Engine, EngineError, Result, cmd};
use serde_json::{Value, json};
use soundcraft_dsp::plugins::daft_mug::tools::{self, MutateValues, Mutation, Slicing};
use soundcraft_dsp::plugins::daft_mug::{INFO, PADS, pad_param};
use soundcraft_mix::pads::{Pad, Pads, has_pads};
use soundcraft_model::{ClipContent, ClipId, Insert, SourceAudio, SourceId, TrackId};
use std::path::Path;
use std::sync::Arc;

const LOAD: &str = "mix.pad_load";
const CLEAR: &str = "mix.pad_clear";
const SET: &str = "mix.pad_set";
const COPY: &str = "mix.pad_copy";
const SLICE: &str = "mix.pad_slice";
const MUTATE: &str = "mix.pad_mutate";
const TEMPO: &str = "mix.pad_tempo";
const RESPONSE: &str = "mix.pad_response";
const EXPORT: &str = "mix.pad_export";

/// Largest sample a pad takes (frames × channels): ten minutes of 192 kHz stereo.
const MAX_SAMPLE_VALUES: usize = 192_000 * 600 * 2;
/// The reverb that plays a response of one's own.
const CUSTOM_REVERB: f32 = 5.0;

pub fn specs() -> Vec<CommandSpec> {
    let mut all = vec![
        cmd!(
            "mix.pad_load",
            "Load Pad Sample",
            [],
            None,
            "{track?, pad: 1-16, path: audio file, or paths: [files for this pad and the next ones], or clip: clip id (the pad plays that part of its file), or source: audio file id}: a pad of the track's Daft Mug plays the sample (Daft Mug is made its instrument if it is not already) → {track, pads: [{pad, source, name}]}",
            has_selection,
            load
        ),
        cmd!("mix.pad_clear", "Clear Pad", [], None, "{track?, pad: 1-16}: the pad plays nothing; its settings stay", has_selection, clear),
        cmd!(
            "mix.pad_set",
            "Set Pad Name and Color",
            [],
            None,
            "{track?, pad: 1-16, name?: text (empty = the sample's name), color?: \"#rrggbb\" (empty = its own)}",
            has_selection,
            set
        ),
        cmd!(
            "mix.pad_copy",
            "Copy Pad",
            [],
            None,
            "{track?, pad: 1-16, to: 1-16, swap?: false}: the other pad gets the sample, name, color and settings of this one, and keeps its MIDI note; with swap this one gets the other's",
            has_selection,
            copy
        ),
        cmd!(
            "mix.pad_slice",
            "Slice to Pads",
            [],
            None,
            "{track?, pad: 1-16, to?: first pad, 1 by default, mode?: hits|even, sensitivity?: 0-1, min_ms?: 60, snap?: true (begin where the sound crosses zero), parts?: 8, points?: [starts, 0-1 of the sample]}: each slice of the pad's sample goes to a pad as a start and an end; the sample stays as it is → {pads}",
            has_selection,
            slice
        ),
        cmd!(
            "mix.pad_mutate",
            "Mutate Pad",
            [],
            None,
            "{track?, pad: 1-16, seed: number, variant: 0-15 (0 = as it is), amount?: 0-1, pitch?, pan?, gain?, attack?, eq?, reverb?: on or off}: gives the pad the settings of one of the variants of its sound",
            has_selection,
            mutate
        ),
        cmd!(
            "mix.pad_tempo",
            "Set Pad Tempo",
            [],
            None,
            "{track?, pad: 1-16, bpm?: the sample's own tempo, detect?: false (find it), target?: the tempo to play at, half to double its own; 0 = its own}: at another tempo the pitch stays → {bpm, target}",
            has_selection,
            tempo
        ),
        cmd!(
            "mix.pad_response",
            "Load Pad Reverb",
            [],
            None,
            "{track?, pad: 1-16, path?: audio file}: the pad's reverb plays the file as its impulse response (its first 4 s); without a path it plays none",
            has_selection,
            response
        ),
        cmd!(noundo "mix.pad_export",
            "Export Pads",
            [],
            None,
            "{track?, pad?: 1-16 (all that play something without it), folder, or path: a file for one pad, normalize?: false (its loudest sample at full scale)}: writes what each pad plays, with its settings and effects, as a 24-bit WAV → {files}",
            has_selection,
            export
        ),
    ];
    all.extend(kit::specs());
    all
}

/// The instrument or MIDI track a pad command acts on.
fn track(e: &Engine, id: &str, p: &Value) -> Result<TrackId> {
    let t = tracks_required(e, id, p)?.first().copied().ok_or_else(|| bad(id, "no track"))?;
    if !super::instrument::has_instrument_slot(e, t) {
        return Err(bad(id, "only instrument and MIDI tracks have pads"));
    }
    Ok(t)
}

/// The Daft Mug on a track.
fn held<'a>(e: &'a Engine, id: &str, t: TrackId) -> Result<&'a Insert> {
    e.session()
        .track(t)
        .and_then(|tr| tr.instrument.as_ref())
        .filter(|i| has_pads(i))
        .ok_or_else(|| bad(id, "the track's instrument is not Daft Mug"))
}

fn held_mut<'a>(e: &'a mut Engine, id: &str, t: TrackId) -> Result<&'a mut Insert> {
    let ins = e.session_mut().track_mut(t).and_then(|tr| tr.instrument.as_mut()).filter(|i| has_pads(i));
    ins.ok_or_else(|| bad(id, "the track's instrument is not Daft Mug"))
}

/// A pad a command names by its number, from 0.
fn pad_number(id: &str, p: &Value, key: &str) -> Result<Option<usize>> {
    match p.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => match v.as_u64().and_then(|n| usize::try_from(n).ok()).filter(|n| (1..=PADS).contains(n)) {
            Some(n) => Ok(Some(n - 1)),
            None => Err(bad(id, format!("`{key}` must be a pad from 1 to {PADS}"))),
        },
    }
}

fn pad_required(id: &str, p: &Value) -> Result<usize> {
    pad_number(id, p, "pad")?.ok_or_else(|| bad(id, format!("`pad` must be a pad from 1 to {PADS}")))
}

fn number(id: &str, p: &Value, key: &str) -> Result<Option<f64>> {
    match p.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v.as_f64().filter(|x| x.is_finite()).map(Some).ok_or_else(|| bad(id, format!("`{key}` must be a number"))),
    }
}

/// The track gets a Daft Mug if its instrument is another. Returns whether it did.
fn make_instrument(e: &mut Engine, id: &str, t: TrackId) -> Result<bool> {
    if held(e, id, t).is_ok() {
        return Ok(false);
    }
    let tr = e.session_mut().track_mut(t).ok_or_else(|| bad(id, "no track"))?;
    super::instrument::fill_slot(tr, Some(Insert::new(INFO.id)));
    Ok(true)
}

/// A pad's parameter as the instrument has it.
fn value(ins: &Insert, pad: usize, what: &str) -> f32 {
    pad_param(pad, what).map_or(0.0, |p| ins.params.get(p.id).copied().unwrap_or(p.default))
}

/// Sets a pad's parameter. One at its default is not kept: there are more than a thousand.
fn put(ins: &mut Insert, pad: usize, what: &str, v: f32) {
    if let Some(p) = pad_param(pad, what) {
        put_param(ins, p, v);
    }
}

fn put_param(ins: &mut Insert, p: &soundcraft_dsp::ParamInfo, v: f32) {
    let v = p.clamp(v);
    if v == p.default {
        ins.params.remove(p.id);
    } else {
        ins.params.insert(p.id.to_string(), v);
    }
}

/// Decodes a file into a new source of the session, at its rate.
fn read_source(e: &mut Engine, path: &str) -> Result<(SourceId, String)> {
    let bytes = crate::io::read_file(path)?;
    let name = Path::new(path).file_name().and_then(std::ffi::OsStr::to_str).unwrap_or("Sample").to_string();
    let ext = Path::new(path).extension().and_then(std::ffi::OsStr::to_str).map(str::to_ascii_lowercase);
    let (file, buf) = craft_audio::decode(&bytes, ext.as_deref()).map_err(|err| EngineError::Io(format!("{name}: {err}")))?;
    if buf.frames() == 0 || buf.num_channels() == 0 {
        return Err(EngineError::Io(format!("{name}: no audio")));
    }
    let own = super::track_more::file_identity(&buf.channels, buf.sample_rate);
    let buf = crate::io::at_rate(buf, e.session().sample_rate.hz(), MAX_SAMPLE_VALUES)
        .map_err(|r| EngineError::Io(format!("{name}: {}", r.message("too long for a sample (ten minutes of 192 kHz stereo at most)"))))?;
    let s = e.session_mut();
    let source = crate::io::add_source(s, &name, buf, Some(path), soundcraft_model::FileFormat::of(&file));
    let stem = s.source(source).map_or(name, |x| x.name.clone());
    super::track_more::remember_file_audio(e, source, own);
    Ok((source, stem))
}

/// A source's audio, in memory whole.
fn whole_audio(e: &Engine, id: &str, source: SourceId) -> Result<Arc<SourceAudio>> {
    let name = e.session().source(source).map(|x| x.name.as_str()).ok_or_else(|| bad(id, format!("no audio file with id {}", source.0)))?;
    let audio = e.session().pool.get(source).ok_or_else(|| bad(id, format!("`{name}` has no audio in this session")))?;
    soundcraft_mix::whole(audio).map_err(|err| EngineError::Io(format!("{name}: {err}")))
}

/// [`whole_audio`], which the session holds from here on: a pad plays from memory.
fn audio_of(e: &mut Engine, id: &str, source: SourceId) -> Result<Arc<SourceAudio>> {
    let whole = whole_audio(e, id, source)?;
    if e.session().pool.get(source).is_some_and(|a| soundcraft_mix::streamed(a).is_some()) {
        e.session_mut().pool.insert(source, Arc::clone(&whole));
    }
    Ok(whole)
}

fn sides(a: &SourceAudio) -> (&[f32], &[f32]) {
    let l = a.channel(0).unwrap_or_default();
    (l, a.channel(1).unwrap_or(l))
}

/// What a pad gets: a source and the part of it to play, from 0 to 1.
struct Given {
    source: SourceId,
    name: String,
    span: (f32, f32),
}

/// The part of its file that a clip plays.
fn clip_given(e: &mut Engine, clip: ClipId) -> Result<Given> {
    let s = e.session();
    let c = s.tracks.iter().flat_map(|t| &t.playlists).flat_map(|p| &p.clips).find(|c| c.id == clip);
    let c = c.ok_or_else(|| bad(LOAD, format!("no clip with id {}", clip.0)))?;
    let ClipContent::Audio { source, offset } = c.content else { return Err(bad(LOAD, "only audio clips go to a pad")) };
    let (name, from, to) = (c.name.clone(), offset, offset.saturating_add(c.length));
    let frames = audio_of(e, LOAD, source)?.frames().max(1) as f64;
    let part = |at: i64| (at as f64 / frames).clamp(0.0, 1.0) as f32;
    Ok(Given { source, name, span: (part(from), part(to)) })
}

/// Everything a load names, read before the instrument changes.
fn givens(e: &mut Engine, p: &Value) -> Result<Vec<Given>> {
    let whole = |(source, name)| Given { source, name, span: (0.0, 1.0) };
    if let Some(path) = str_param(p, "path") {
        return Ok(vec![whole(read_source(e, path)?)]);
    }
    if let Some(paths) = p.get("paths").and_then(Value::as_array) {
        let paths: Option<Vec<&str>> = paths.iter().map(Value::as_str).collect();
        let paths = paths.filter(|p| !p.is_empty()).ok_or_else(|| bad(LOAD, "`paths` must be a list of files"))?;
        return paths.into_iter().map(|path| read_source(e, path).map(whole)).collect();
    }
    if let Some(clip) = p.get("clip").and_then(Value::as_u64) {
        return Ok(vec![clip_given(e, ClipId(clip))?]);
    }
    if let Some(source) = p.get("source").and_then(Value::as_u64).map(SourceId) {
        audio_of(e, LOAD, source)?;
        let name = e.session().source(source).map(|x| x.name.clone()).unwrap_or_default();
        return Ok(vec![whole((source, name))]);
    }
    Err(bad(LOAD, "`path`, `paths`, `clip` or `source` required"))
}

fn load(e: &mut Engine, p: &Value) -> Result<Value> {
    let t = track(e, LOAD, p)?;
    let first = pad_required(LOAD, p)?;
    let given = givens(e, p)?;
    let made = make_instrument(e, LOAD, t)?;
    let mut out = Vec::new();
    for (pad, g) in (first..PADS).zip(given) {
        let audio = audio_of(e, LOAD, g.source)?;
        let bpm = tempo_of(&audio);
        let ins = held_mut(e, LOAD, t)?;
        let mut pads = Pads::read(ins);
        let slot = &mut pads.0[pad];
        let name = if slot.renamed { slot.name.clone() } else { tools::pad_name(&g.name) };
        *slot = Pad { source: Some(g.source), original: None, name, bpm, target_bpm: 0.0, ..slot.clone() };
        out.push(json!({"pad": pad + 1, "source": g.source, "name": slot.name}));
        pads.write(ins);
        put(ins, pad, "start", g.span.0);
        put(ins, pad, "end", g.span.1);
    }
    if made {
        // What the plugin it replaced still has to say about its state isn't Daft Mug's.
        e.replace_plugin_state(t, soundcraft_mix::INSTRUMENT_SLOT);
    }
    Ok(json!({"track": t, "pads": out}))
}

/// The tempo of a sample that is a loop, else 0.
fn tempo_of(audio: &SourceAudio) -> f64 {
    let (l, r) = sides(audio);
    tools::tempo(l, r, f64::from(audio.buffer.sample_rate)).map_or(0.0, |(bpm, _)| bpm)
}

/// Changes what one pad holds.
fn change(e: &mut Engine, id: &str, t: TrackId, pad: usize, f: impl FnOnce(&mut Pad)) -> Result<()> {
    let ins = held_mut(e, id, t)?;
    let mut pads = Pads::read(ins);
    f(&mut pads.0[pad]);
    pads.write(ins);
    Ok(())
}

fn clear(e: &mut Engine, p: &Value) -> Result<Value> {
    let (t, pad) = (track(e, CLEAR, p)?, pad_required(CLEAR, p)?);
    change(e, CLEAR, t, pad, |p| *p = Pad { response: p.response, colour: p.colour, ..Pad::default() })?;
    let ins = held_mut(e, CLEAR, t)?;
    put(ins, pad, "start", 0.0);
    put(ins, pad, "end", 1.0);
    Ok(json!({"track": t, "pad": pad + 1}))
}

/// A colour written `#rrggbb`, or `None` for an empty one.
fn colour(id: &str, text: &str) -> Result<Option<u32>> {
    let hex = text.trim().trim_start_matches('#');
    if hex.is_empty() {
        return Ok(None);
    }
    match u32::from_str_radix(hex, 16) {
        Ok(c) if hex.len() == 6 => Ok(Some(c)),
        _ => Err(bad(id, "`color` must be written #rrggbb")),
    }
}

fn set(e: &mut Engine, p: &Value) -> Result<Value> {
    let (t, pad) = (track(e, SET, p)?, pad_required(SET, p)?);
    let tint = str_param(p, "color").map(|c| colour(SET, c)).transpose()?;
    let name = str_param(p, "name").map(str::trim);
    let own = Pads::read(held(e, SET, t)?).0[pad].source.and_then(|s| e.session().source(s)).map(|s| tools::pad_name(&s.name));
    change(e, SET, t, pad, |p| {
        if let Some(c) = tint {
            p.colour = c;
        }
        if let Some(n) = name {
            p.renamed = !n.is_empty();
            p.name = if n.is_empty() { own.unwrap_or_default() } else { n.to_string() };
        }
    })?;
    Ok(json!({"track": t, "pad": pad + 1}))
}

/// Every parameter of a pad but its MIDI note, by its name without the pad.
fn sound(ins: &Insert, pad: usize) -> Vec<(&'static str, f32)> {
    let all = soundcraft_dsp::plugins::daft_mug::pad_params(pad);
    let named = all.iter().filter_map(|p| Some((p.id.get(6..)?, ins.params.get(p.id).copied().unwrap_or(p.default))));
    named.filter(|(what, _)| *what != "note").collect()
}

fn copy(e: &mut Engine, p: &Value) -> Result<Value> {
    let (t, from) = (track(e, COPY, p)?, pad_required(COPY, p)?);
    let to = pad_number(COPY, p, "to")?.ok_or_else(|| bad(COPY, format!("`to` must be a pad from 1 to {PADS}")))?;
    let swap = super::flag_param(p, COPY, "swap")?;
    let ins = held_mut(e, COPY, t)?;
    let mut pads = Pads::read(ins);
    let (a, b) = (sound(ins, from), sound(ins, to));
    let (pad_a, pad_b) = (pads.0[from].clone(), pads.0[to].clone());
    a.iter().for_each(|(what, v)| put(ins, to, what, *v));
    pads.0[to] = pad_a;
    if swap {
        b.iter().for_each(|(what, v)| put(ins, from, what, *v));
        pads.0[from] = pad_b;
    }
    pads.write(ins);
    Ok(json!({"track": t, "pad": from + 1, "to": to + 1}))
}

/// The source a pad plays, which a tool needs.
fn playing(e: &Engine, id: &str, t: TrackId, pad: usize) -> Result<SourceId> {
    Pads::read(held(e, id, t)?).0[pad].source.ok_or_else(|| bad(id, format!("pad {} has no sample", pad + 1)))
}

/// Where the slices begin, as parts of the sample.
fn slice_points(p: &Value, audio: &SourceAudio, most: usize) -> Result<Vec<f64>> {
    let frames = audio.frames().max(1);
    let (l, r) = sides(audio);
    let rate = f64::from(audio.buffer.sample_rate);
    let starts = if let Some(points) = p.get("points") {
        let points: Option<Vec<f64>> = points.as_array().and_then(|a| a.iter().map(Value::as_f64).collect());
        let points = points.filter(|p| p.iter().all(|x| (0.0..1.0).contains(x))).ok_or_else(|| bad(SLICE, "`points` must be numbers from 0 to 1"))?;
        tools::tidy_slices(points.iter().map(|x| (x * frames as f64) as usize).collect(), frames, 1, most)
    } else {
        let how = match str_param(p, "mode").unwrap_or("hits") {
            "hits" => Slicing::Hits {
                sensitivity: number(SLICE, p, "sensitivity")?.unwrap_or(0.5) as f32,
                min_ms: number(SLICE, p, "min_ms")?.unwrap_or(60.0) as f32,
                snap: p.get("snap").is_none_or(Value::is_null) || super::flag_param(p, SLICE, "snap")?,
            },
            "even" => Slicing::Even(number(SLICE, p, "parts")?.unwrap_or(8.0).clamp(1.0, PADS as f64) as usize),
            _ => return Err(bad(SLICE, "`mode` must be hits or even")),
        };
        tools::slices(l, r, rate, how, most)
    };
    Ok(starts.into_iter().map(|s| s as f64 / frames as f64).collect())
}

fn slice(e: &mut Engine, p: &Value) -> Result<Value> {
    let (t, pad) = (track(e, SLICE, p)?, pad_required(SLICE, p)?);
    let first = pad_number(SLICE, p, "to")?.unwrap_or(0);
    let source = playing(e, SLICE, t, pad)?;
    let audio = audio_of(e, SLICE, source)?;
    let points = slice_points(p, &audio, PADS - first)?;
    let ins = held_mut(e, SLICE, t)?;
    let mut pads = Pads::read(ins);
    let from = pads.0[pad].clone();
    for (i, start) in points.iter().enumerate() {
        let (k, end) = (first + i, points.get(i + 1).copied().unwrap_or(1.0));
        let Some(slot) = pads.0.get_mut(k) else { break };
        // Its reverb and its colour are the pad's own.
        *slot = Pad {
            source: Some(source),
            name: format!("{} {}", from.name, i + 1),
            renamed: true,
            response: slot.response,
            colour: slot.colour,
            ..Pad::default()
        };
        put(ins, k, "start", *start as f32);
        put(ins, k, "end", end as f32);
    }
    pads.write(ins);
    Ok(json!({"track": t, "pads": (first..first + points.len()).map(|p| p + 1).collect::<Vec<_>>()}))
}

/// What a pad's variants begin from.
pub fn mutate_values(ins: &Insert, pad: usize) -> MutateValues {
    let v = |what: &str| value(ins, pad, what);
    MutateValues {
        pitch: v("pitch"),
        pan: v("pan"),
        gain_db: v("gain"),
        attack_ms: v("attack"),
        reverb: v("rv_wet") / 100.0,
        eq_db: std::array::from_fn(|b| v(&format!("eq{}_gain", b + 1))),
    }
}

fn mutate(e: &mut Engine, p: &Value) -> Result<Value> {
    let (t, pad) = (track(e, MUTATE, p)?, pad_required(MUTATE, p)?);
    let whole = |key: &str| p.get(key).and_then(Value::as_u64);
    let seed = whole("seed").and_then(|s| u32::try_from(s).ok()).ok_or_else(|| bad(MUTATE, "`seed` must be a whole number"))?;
    let variant = whole("variant").and_then(|v| usize::try_from(v).ok()).filter(|v| *v < PADS);
    let variant = variant.ok_or_else(|| bad(MUTATE, "`variant` must be a number from 0 to 15"))?;
    let usual = Mutation::default();
    let on =
        |key: &str, usual: bool| p.get(key).map_or(Ok(usual), |v| v.as_bool().ok_or_else(|| bad(MUTATE, format!("`{key}` must be true or false"))));
    let how = Mutation {
        pitch: on("pitch", usual.pitch)?,
        pan: on("pan", usual.pan)?,
        gain: on("gain", usual.gain)?,
        attack: on("attack", usual.attack)?,
        eq: on("eq", usual.eq)?,
        reverb: on("reverb", usual.reverb)?,
        amount: number(MUTATE, p, "amount")?.map_or(usual.amount, |a| a as f32),
    };
    let ins = held_mut(e, MUTATE, t)?;
    let Some(v) = tools::variants(&mutate_values(ins, pad), &how, PADS, seed).get(variant).copied() else { return Ok(Value::Null) };
    put(ins, pad, "pitch", v.pitch);
    put(ins, pad, "pan", v.pan);
    put(ins, pad, "gain", v.gain_db);
    put(ins, pad, "attack", v.attack_ms);
    if value(ins, pad, "rv_type") > 0.0 {
        put(ins, pad, "rv_wet", v.reverb * 100.0);
    }
    for (b, gain) in v.eq_db.into_iter().enumerate() {
        put(ins, pad, &format!("eq{}_gain", b + 1), gain);
    }
    Ok(json!({"track": t, "pad": pad + 1, "variant": variant}))
}

fn tempo(e: &mut Engine, p: &Value) -> Result<Value> {
    let (t, pad) = (track(e, TEMPO, p)?, pad_required(TEMPO, p)?);
    let now = Pads::read(held(e, TEMPO, t)?).0[pad].clone();
    let own = now.original.or(now.source).ok_or_else(|| bad(TEMPO, format!("pad {} has no sample", pad + 1)))?;
    let audio = audio_of(e, TEMPO, own)?;
    let given = number(TEMPO, p, "bpm")?;
    if given.is_some_and(|b| !(0.0..=400.0).contains(&b)) {
        return Err(bad(TEMPO, "`bpm` must be from 0 to 400"));
    }
    let bpm = if super::flag_param(p, TEMPO, "detect")? { tempo_of(&audio) } else { given.unwrap_or(now.bpm) };
    let target = number(TEMPO, p, "target")?.unwrap_or(now.target_bpm);
    let ratio = if bpm > 0.0 && target > 0.0 { bpm / target } else { 1.0 };
    if !(0.5..=2.0).contains(&ratio) {
        return Err(bad(TEMPO, "the tempo to play at must be from half to double the sample's own"));
    }
    if target > 0.0 && bpm <= 0.0 {
        return Err(bad(TEMPO, "the sample's own tempo is not known: give it as `bpm`"));
    }
    let (source, original) = if (ratio - 1.0).abs() < 0.002 {
        (own, None)
    } else if now.original == Some(own) && (now.bpm, now.target_bpm) == (bpm, target) {
        (now.source.unwrap_or(own), now.original)
    } else {
        let rate = audio.buffer.sample_rate;
        let channels =
            tools::stretch(&audio.buffer.channels, f64::from(rate), ratio).ok_or_else(|| bad(TEMPO, "the sample is too short for another tempo"))?;
        let s = e.session_mut();
        let name = format!("{} {target:.0} BPM", s.source(own).map(|x| x.name.clone()).unwrap_or_default());
        let buf = craft_audio::AudioBuffer { sample_rate: rate, channels };
        (crate::io::add_source(s, &name, buf, None, soundcraft_model::FileFormat::Wav), Some(own))
    };
    change(e, TEMPO, t, pad, |p| *p = Pad { source: Some(source), original, bpm, target_bpm: target, ..p.clone() })?;
    Ok(json!({"track": t, "pad": pad + 1, "bpm": bpm, "target": target}))
}

fn response(e: &mut Engine, p: &Value) -> Result<Value> {
    let (t, pad) = (track(e, RESPONSE, p)?, pad_required(RESPONSE, p)?);
    held(e, RESPONSE, t)?;
    let source = str_param(p, "path").map(str::to_string).map(|path| read_source(e, &path)).transpose()?;
    let name = source.as_ref().map(|(_, n)| n.clone());
    change(e, RESPONSE, t, pad, |p| p.response = source.as_ref().map(|(s, _)| *s))?;
    let kind = if source.is_some() { CUSTOM_REVERB } else { 0.0 };
    put(held_mut(e, RESPONSE, t)?, pad, "rv_type", kind);
    Ok(json!({"track": t, "pad": pad + 1, "name": name}))
}

struct Played(Arc<SourceAudio>);

impl soundcraft_dsp::SampleSource for Played {
    fn sample_rate(&self) -> f32 {
        self.0.buffer.sample_rate as f32
    }
    fn num_channels(&self) -> usize {
        self.0.buffer.channels.len()
    }
    fn channel(&self, ch: usize) -> Option<&[f32]> {
        self.0.channel(ch)
    }
}

/// One hit of a pad with everything it goes through but the limiter, until nothing is heard.
fn render(e: &Engine, t: TrackId, pad: usize) -> Result<craft_audio::AudioBuffer> {
    const BLOCK: usize = 1024;
    let ins = held(e, EXPORT, t)?.clone();
    let held = Pads::read(&ins).0[pad].clone();
    let source = held.source.ok_or_else(|| bad(EXPORT, format!("pad {} has no sample", pad + 1)))?;
    let audio = whole_audio(e, EXPORT, source)?;
    let room = held.response.map(|r| whole_audio(e, EXPORT, r)).transpose()?;
    let rate = e.session().sample_rate.hz();
    let mut plugin = soundcraft_dsp::create(INFO.id).ok_or_else(|| bad(EXPORT, "Daft Mug is not available"))?;
    plugin.set_offline(true);
    plugin.prepare(rate as f32, BLOCK, 2);
    for (what, v) in sound(&ins, pad) {
        if let Some(p) = pad_param(pad, what) {
            plugin.set_param(p.id, v);
        }
    }
    // A loop has no end: it is written once through.
    for (what, v) in [("mode", 0.0), ("note", 60.0), ("choke", 0.0)] {
        if let Some(p) = pad_param(pad, what) {
            plugin.set_param(p.id, v);
        }
    }
    plugin.set_param("global_limiter", 0.0);
    plugin.set_pad(pad, Some(Arc::new(Played(audio))));
    plugin.set_pad_response(pad, room.map(|r| Arc::new(Played(r)) as Arc<dyn soundcraft_dsp::SampleSource>));
    plugin.reset();
    plugin.note_on(0, 60, 127);
    let total = plugin.tail_samples().min(rate as usize * 600);
    let mut out = [Vec::with_capacity(total + BLOCK), Vec::with_capacity(total + BLOCK)];
    let mut io = vec![vec![0f32; BLOCK]; 2];
    while out[0].len() < total {
        plugin.process(&mut io, BLOCK);
        out.iter_mut().zip(&io).for_each(|(o, b)| o.extend_from_slice(b));
    }
    let late = plugin.latency();
    let heard = |c: &Vec<f32>| c.iter().rposition(|x| x.abs() > 1.0e-5).map_or(0, |i| i + 1);
    let end = out.iter().map(heard).max().unwrap_or(0).max(late + 1);
    out.iter_mut().for_each(|c| {
        c.truncate(end);
        c.drain(..late);
    });
    Ok(craft_audio::AudioBuffer { sample_rate: rate, channels: out.into() })
}

/// A name any system can give a file.
fn file_name(name: &str) -> String {
    let clean: String = name.chars().map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { ' ' } else { c }).take(80).collect();
    let clean = clean.trim().trim_matches('.').trim();
    if clean.is_empty() { "Pad".to_string() } else { clean.to_string() }
}

/// A file in `folder` that is not there yet.
fn free_path(folder: &Path, stem: &str, ext: &str) -> std::path::PathBuf {
    let first = folder.join(format!("{stem}.{ext}"));
    if !crate::io::file_found(&first) {
        return first;
    }
    (2..10_000).map(|n| folder.join(format!("{stem} {n}.{ext}"))).find(|p| !crate::io::file_found(p)).unwrap_or(first)
}

fn export(e: &mut Engine, p: &Value) -> Result<Value> {
    let t = track(e, EXPORT, p)?;
    let given = |key: &str| str_param(p, key).filter(|f| !f.trim().is_empty()).map(str::to_string);
    let normalize = super::flag_param(p, EXPORT, "normalize")?;
    let pads = Pads::read(held(e, EXPORT, t)?);
    let pad = pad_number(EXPORT, p, "pad")?;
    let which: Vec<usize> = match pad {
        Some(pad) => vec![pad],
        None => (0..PADS).filter(|i| pads.0[*i].source.is_some()).collect(),
    };
    if which.is_empty() {
        return Err(bad(EXPORT, "no pad has a sample"));
    }
    let (folder, file) = match (given("path"), given("folder")) {
        (Some(path), _) if pad.is_some() => {
            let path = Path::new(&path).with_extension("wav");
            (path.parent().unwrap_or(Path::new("")).to_string_lossy().into_owned(), Some(path))
        }
        (_, Some(folder)) => (folder, None),
        _ => return Err(bad(EXPORT, "`folder` required")),
    };
    crate::file_access::check_write(Path::new(&folder)).map_err(EngineError::Io)?;
    crate::io::make_dir(&folder)?;
    let mut files = Vec::new();
    for pad in which {
        let mut audio = render(e, t, pad)?;
        if normalize {
            let loudest = audio.channels.iter().flatten().fold(0f32, |m, x| m.max(x.abs()));
            if loudest > 1.0e-6 {
                audio.channels.iter_mut().flatten().for_each(|x| *x /= loudest);
            }
        }
        let stem = format!("{:02} {}", pad + 1, file_name(&pads.0[pad].name));
        let path = file.clone().unwrap_or_else(|| free_path(Path::new(&folder), &stem, "wav"));
        write_wav(&path, &audio, craft_audio::BitDepth::Int24)?;
        files.push(path.to_string_lossy().into_owned());
    }
    Ok(json!({"track": t, "files": files}))
}

fn write_wav(path: &Path, audio: &craft_audio::AudioBuffer, depth: craft_audio::BitDepth) -> Result<()> {
    let options = craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(depth);
    let bytes = craft_audio::encode(audio, &options).map_err(|err| EngineError::Io(err.to_string()))?;
    crate::io::write_file(&path.to_string_lossy(), &bytes)
}

#[cfg(test)]
mod tests;
