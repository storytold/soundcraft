//! Daft Mug's own files: a pad's preset (`.dmpad`) and a whole kit (`.dmkit`).

use super::xml::{Tag, escape, tags};
use super::{Pad, Pads, colour, file_name, held, held_mut, make_instrument, pad_required, put_param, read_source, track, write_wav};
use crate::cmd::{CommandSpec, bad, has_selection, str_param};
use crate::{Engine, EngineError, Result, cmd};
use serde_json::{Value, json};
use soundcraft_dsp::ParamInfo;
use soundcraft_dsp::plugins::daft_mug::{INFO, PADS, pad_param, pad_params};
use soundcraft_model::{Insert, SourceId, TrackId};
use std::collections::HashMap;
use std::fmt::Write;
use std::path::{Path, PathBuf};

const PAD_SAVE: &str = "mix.pad_save";
const PAD_OPEN: &str = "mix.pad_open";
const KIT_SAVE: &str = "mix.kit_save";
const KIT_OPEN: &str = "mix.kit_open";
const PAD_TAG: &str = "DAFTMUG_PAD_PRESET";
const KIT_TAG: &str = "DAFTMUG_KIT";
/// The newest files these are.
const VERSION: u64 = 1;

pub(super) fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(noundo "mix.pad_save",
            "Save Pad Preset",
            [],
            None,
            "{track?, pad: 1-16, path: .dmpad file, category?: text, sample?: false, replace?: false}: writes the pad's settings without its MIDI note; with `sample` its sample too, in a folder beside the file",
            has_selection,
            save_pad
        ),
        cmd!(
            "mix.pad_open",
            "Load Pad Preset",
            [],
            None,
            "{track?, pad: 1-16, path: .dmpad file}: gives the pad the settings in the file, and its sample if it has one → {track, pad, missing: [samples not found]}",
            has_selection,
            open_pad
        ),
        cmd!(noundo "mix.kit_save",
            "Save Kit",
            [],
            None,
            "{track?, path: .dmkit file, category?: text, replace?: false}: writes the 16 pads and the settings for all of them, with their samples in a folder beside the file",
            has_selection,
            save_kit
        ),
        cmd!(
            "mix.kit_open",
            "Load Kit",
            [],
            None,
            "{track?, path: .dmkit file}: the track's Daft Mug plays the kit in place of what it had (Daft Mug is made its instrument if it is not already) → {track, missing: [samples not found]}",
            has_selection,
            open_kit
        ),
    ]
}

/// The parameters for all pads.
fn shared() -> impl Iterator<Item = &'static ParamInfo> {
    INFO.params.iter().filter(|p| p.id.starts_with("global_"))
}

fn write_param(out: &mut String, ins: &Insert, p: &ParamInfo, prefix: &str) {
    let v = ins.params.get(p.id).copied().unwrap_or(p.default);
    // Writing to a string cannot fail.
    let _ = writeln!(out, "    <PARAM id=\"{}\" value=\"{v}\"/>", p.id.strip_prefix(prefix).unwrap_or(p.id));
}

/// The name of a file without its ending, for the preset's name.
fn stem(path: &str) -> String {
    Path::new(path).file_stem().and_then(std::ffi::OsStr::to_str).unwrap_or("Daft Mug").to_string()
}

/// How a file begins: its outer element, with the preset's name and the category it is listed under.
fn head(tag: &str, path: &str, p: &Value) -> String {
    let category = escape(str_param(p, "category").unwrap_or("").trim());
    let name = escape(&stem(path));
    format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\n<{tag} schema=\"{VERSION}\" name=\"{name}\" category=\"{category}\">\n")
}

/// Where to write, checked.
fn target(e: &Engine, id: &str, p: &Value) -> Result<String> {
    let path = str_param(p, "path").filter(|x| !x.trim().is_empty()).ok_or_else(|| bad(id, "`path` required"))?;
    let path = crate::io::written_file(id, path).to_string_lossy().into_owned();
    crate::cmd::file::refuse_replacing(e, id, Path::new(&path), p)?;
    Ok(path)
}

fn save_pad(e: &mut Engine, p: &Value) -> Result<Value> {
    let (t, pad) = (track(e, PAD_SAVE, p)?, pad_required(PAD_SAVE, p)?);
    let ins = held(e, PAD_SAVE, t)?.clone();
    let path = target(e, PAD_SAVE, p)?;
    let held = Pads::read(&ins).0[pad].clone();
    let sample = held.original.or(held.source).filter(|_| p.get("sample").and_then(Value::as_bool).unwrap_or(false));
    let sources: Vec<SourceId> = [sample, held.response].into_iter().flatten().collect();
    let files = write_samples(e, &path, &sources)?;
    let mut out = head(PAD_TAG, &path, p);
    let prefix = format!("pad{:02}_", pad + 1);
    for param in pad_params(pad).iter().filter(|p| !p.id.ends_with("_note")) {
        write_param(&mut out, &ins, param, &prefix);
    }
    if let Some(f) = held.response.and_then(|s| files.get(&s)) {
        let _ = writeln!(out, "    <IR file=\"{}\"/>", escape(f));
    }
    if let Some(f) = sample.and_then(|s| files.get(&s)) {
        let _ = writeln!(out, "    <SAMPLE file=\"{}\" name=\"{}\" renamed=\"{}\"/>", escape(f), escape(&held.name), u8::from(held.renamed));
    }
    let _ = writeln!(out, "</{PAD_TAG}>");
    crate::io::write_file(&path, out.as_bytes())?;
    Ok(json!({"track": t, "pad": pad + 1, "path": path}))
}

/// What a file says of one pad, or of all of them.
#[derive(Default)]
struct Read {
    values: Vec<(String, f32)>,
    attributes: HashMap<String, String>,
}

impl Read {
    fn attribute(&self, key: &str) -> &str {
        self.attributes.get(key).map_or("", String::as_str)
    }
}

/// Reads a file whose outer element is `root`: what stands in it, then each pad by its place.
fn read(id: &str, path: &str, root: &str) -> Result<(Read, Vec<(usize, Read)>)> {
    let not_one = || EngineError::Io(format!("{path}: not a Daft Mug file of this kind"));
    let text = crate::io::read_text(path)?;
    let mut tags = tags(&text).ok_or_else(not_one)?.into_iter();
    let Some(Tag::Open { name, attributes, .. }) = tags.next().filter(|t| matches!(t, Tag::Open { name, .. } if name == root)) else {
        return Err(not_one());
    };
    let _ = name;
    let mut whole = Read { attributes: attributes.into_iter().collect(), ..Read::default() };
    if whole.attribute("schema").parse::<u64>().is_ok_and(|v| v > VERSION) {
        return Err(bad(id, format!("{path}: written by a newer Daft Mug")));
    }
    let mut pads: Vec<(usize, Read)> = Vec::new();
    let mut inside = false;
    for tag in tags {
        match tag {
            Tag::Open { name, attributes, empty } if name == "PAD" => {
                let of = Read { attributes: attributes.into_iter().collect(), ..Read::default() };
                if let Some(k) = of.attribute("index").parse::<usize>().ok().filter(|k| *k < PADS) {
                    pads.push((k, of));
                    inside = !empty;
                }
            }
            Tag::Open { name, attributes, .. } if name == "PARAM" => {
                let get = |k: &str| attributes.iter().find(|(key, _)| key == k).map(|(_, v)| v.as_str());
                if let (Some(what), Some(v)) = (get("id"), get("value").and_then(|v| v.parse::<f32>().ok()).filter(|v| v.is_finite())) {
                    let to = if inside { pads.last_mut().map_or(&mut whole, |(_, r)| r) } else { &mut whole };
                    to.values.push((what.to_string(), v));
                }
            }
            Tag::Open { name, attributes, .. } if name == "IR" && !inside => {
                whole.attributes.extend(attributes.into_iter().filter(|(k, _)| k == "file").map(|(_, v)| ("ir".to_string(), v)));
            }
            Tag::Open { name, attributes, .. } if name == "SAMPLE" && !inside => {
                whole.attributes.extend(attributes.into_iter().map(|(k, v)| (format!("sample_{k}"), v)));
            }
            Tag::Close => inside = false,
            Tag::Open { .. } => {}
        }
    }
    Ok((whole, pads))
}

/// Gives a pad the values of a file. What the file does not have stays.
fn apply(ins: &mut Insert, pad: usize, values: &[(String, f32)], note: bool) {
    for (what, v) in values.iter().filter(|(what, _)| note || what != "note") {
        if let Some(p) = pad_param(pad, what) {
            put_param(ins, p, *v);
        }
    }
}

/// The file a preset names: where it says, or beside the preset when it came from another computer.
fn find(preset: &str, named: &str) -> Option<PathBuf> {
    if named.is_empty() {
        return None;
    }
    let folder = Path::new(preset).parent()?;
    // A path from Windows is read as one here too.
    let named = named.replace('\\', "/");
    let last = named.rsplit('/').next()?;
    let whole = Path::new(&named);
    let places = [if whole.is_absolute() { whole.to_path_buf() } else { folder.join(whole) }]
        .into_iter()
        .chain(["Samples", "IR", ""].map(|sub| folder.join(sub).join(last)));
    let mut places = places.filter(|p| crate::io::file_found(p));
    places.next()
}

fn open_pad(e: &mut Engine, p: &Value) -> Result<Value> {
    let (t, pad) = (track(e, PAD_OPEN, p)?, pad_required(PAD_OPEN, p)?);
    let path = str_param(p, "path").ok_or_else(|| bad(PAD_OPEN, "`path` required"))?.to_string();
    held(e, PAD_OPEN, t)?;
    let (whole, _) = read(PAD_OPEN, &path, PAD_TAG)?;
    let room = find(&path, whole.attribute("ir")).map(|f| read_source(e, &f.to_string_lossy())).transpose()?;
    let named = whole.attribute("sample_file");
    let sample = find(&path, named).map(|f| read_source(e, &f.to_string_lossy())).transpose()?;
    let missing: Vec<&str> = (sample.is_none() && !named.is_empty()).then_some(named).into_iter().collect();
    let bpm = match &sample {
        Some((source, _)) => {
            let audio = super::audio_of(e, PAD_OPEN, *source)?;
            super::tempo_of(&audio)
        }
        None => 0.0,
    };
    let ins = held_mut(e, PAD_OPEN, t)?;
    apply(ins, pad, &whole.values, false);
    let mut pads = Pads::read(ins);
    if let Some((source, _)) = room {
        pads.0[pad].response = Some(source);
    }
    if let Some((source, file)) = sample {
        let renamed = matches!(whole.attribute("sample_renamed"), "1" | "true");
        let name = if renamed { whole.attribute("sample_name").to_string() } else { soundcraft_dsp::plugins::daft_mug::tools::pad_name(&file) };
        let was = pads.0[pad].clone();
        pads.0[pad] = Pad { source: Some(source), original: None, name, renamed, bpm, target_bpm: 0.0, ..was };
    }
    pads.write(ins);
    Ok(json!({"track": t, "pad": pad + 1, "missing": missing}))
}

/// Writes the sources of a kit in the folder beside it, and gives the name of each from the kit.
fn write_samples(e: &Engine, path: &str, sources: &[SourceId]) -> Result<HashMap<SourceId, String>> {
    let mut named = HashMap::new();
    if sources.is_empty() {
        return Ok(named);
    }
    let beside = format!("{} Samples", file_name(&stem(path)));
    let folder = Path::new(path).parent().unwrap_or(Path::new("")).join(&beside);
    crate::io::make_dir(&folder)?;
    let s = e.session();
    for source in sources {
        let name = s.source(*source).map(|x| x.name.clone()).unwrap_or_default();
        let audio = s.pool.get(*source).ok_or_else(|| bad(KIT_SAVE, format!("`{name}` has no audio in this session")))?;
        let audio = soundcraft_mix::whole(audio).map_err(|err| EngineError::Io(format!("{name}: {err}")))?;
        let clean = file_name(&name);
        let taken = |f: &str| named.values().any(|v: &String| v.eq_ignore_ascii_case(&format!("{beside}/{f}")));
        let file = std::iter::once(format!("{clean}.wav")).chain((2..).map(|n| format!("{clean} {n}.wav"))).find(|f| !taken(f)).unwrap_or_default();
        write_wav(&folder.join(&file), &audio.buffer, craft_audio::BitDepth::Float32)?;
        named.insert(*source, format!("{beside}/{file}"));
    }
    Ok(named)
}

fn save_kit(e: &mut Engine, p: &Value) -> Result<Value> {
    let t = track(e, KIT_SAVE, p)?;
    let ins = held(e, KIT_SAVE, t)?.clone();
    let path = target(e, KIT_SAVE, p)?;
    let pads = Pads::read(&ins);
    let mut sources: Vec<SourceId> = pads.0.iter().flat_map(|p| [p.original.or(p.source), p.response]).flatten().collect();
    sources.sort_unstable_by_key(|s| s.0);
    sources.dedup();
    let files = write_samples(e, &path, &sources)?;
    let file = |s: Option<SourceId>| s.and_then(|s| files.get(&s)).map(|f| escape(f)).unwrap_or_default();
    let mut out = head(KIT_TAG, &path, p);
    for param in shared() {
        write_param(&mut out, &ins, param, "global_");
    }
    for (i, pad) in pads.0.iter().enumerate() {
        let _ = writeln!(
            out,
            "  <PAD index=\"{i}\" name=\"{}\" renamed=\"{}\" colour=\"ff{:06x}\" file=\"{}\" ir=\"{}\" bpmOrig=\"{}\" bpmTarget=\"{}\">",
            escape(&pad.name),
            u8::from(pad.renamed),
            pads.colour(i),
            file(pad.original.or(pad.source)),
            file(pad.response),
            pad.bpm,
            pad.target_bpm,
        );
        for param in pad_params(i) {
            write_param(&mut out, &ins, param, &format!("pad{:02}_", i + 1));
        }
        out.push_str("  </PAD>\n");
    }
    let _ = writeln!(out, "</{KIT_TAG}>");
    crate::io::write_file(&path, out.as_bytes())?;
    Ok(json!({"track": t, "path": path, "samples": files.len()}))
}

/// The audio files a kit names, each read once.
struct Files {
    kit: String,
    read: HashMap<PathBuf, (SourceId, String)>,
    missing: Vec<String>,
}

impl Files {
    fn source(&mut self, e: &mut Engine, named: &str) -> Option<(SourceId, String)> {
        if named.is_empty() {
            return None;
        }
        let found = find(&self.kit, named);
        let known = found.as_ref().and_then(|f| self.read.get(f)).cloned();
        let read = known.or_else(|| {
            let file = found?;
            let read = read_source(e, &file.to_string_lossy()).ok()?;
            self.read.insert(file, read.clone());
            Some(read)
        });
        if read.is_none() {
            self.missing.push(named.replace('\\', "/").rsplit('/').next().unwrap_or(named).to_string());
        }
        read
    }
}

fn open_kit(e: &mut Engine, p: &Value) -> Result<Value> {
    let t = track(e, KIT_OPEN, p)?;
    let path = str_param(p, "path").ok_or_else(|| bad(KIT_OPEN, "`path` required"))?.to_string();
    let (whole, read) = read(KIT_OPEN, &path, KIT_TAG)?;
    let mut files = Files { kit: path, read: HashMap::new(), missing: Vec::new() };
    let mut pads = Pads::default();
    let mut tempos = Vec::new();
    for (k, r) in &read {
        let sample = files.source(e, r.attribute("file"));
        let renamed = matches!(r.attribute("renamed"), "1" | "true");
        let own = sample.as_ref().map(|(_, n)| super::tools::pad_name(n)).unwrap_or_default();
        let name = if renamed || sample.is_none() { r.attribute("name").to_string() } else { own };
        let hex = r.attribute("colour");
        let tint = colour(KIT_OPEN, hex.get(hex.len().saturating_sub(6)..).unwrap_or_default()).unwrap_or(None);
        let tempo = |key: &str| r.attribute(key).parse::<f64>().ok().filter(|b| (0.0..=400.0).contains(b)).unwrap_or(0.0);
        if tempo("bpmTarget") > 0.0 && sample.is_some() {
            tempos.push((*k, tempo("bpmTarget")));
        }
        let response = files.source(e, r.attribute("ir")).map(|(s, _)| s);
        pads.0[*k] =
            Pad { source: sample.map(|(s, _)| s), original: None, response, name, renamed, colour: None, bpm: tempo("bpmOrig"), target_bpm: 0.0 };
        pads.0[*k].colour = tint.filter(|c| *c != Pads::default().colour(*k));
    }
    make_instrument(e, KIT_OPEN, t)?;
    let ins = held_mut(e, KIT_OPEN, t)?;
    ins.params.clear();
    for (what, v) in &whole.values {
        if let Some(p) = shared().find(|p| p.id.strip_prefix("global_") == Some(what)) {
            put_param(ins, p, *v);
        }
    }
    for (k, r) in &read {
        apply(ins, *k, &r.values, true);
    }
    pads.write(ins);
    for (pad, target) in tempos {
        retune(e, t, pad, target);
    }
    // Another kit is another start for what plays.
    e.replace_plugin_state(t, soundcraft_mix::INSTRUMENT_SLOT);
    Ok(json!({"track": t, "missing": files.missing}))
}

/// Has a pad play at the tempo its kit asks for. One that cannot plays at its own.
fn retune(e: &mut Engine, t: TrackId, pad: usize, target: f64) {
    if let Err(err) = super::tempo(e, &json!({"track": t, "pad": pad + 1, "target": target})) {
        log::warn!("{err}");
    }
}
