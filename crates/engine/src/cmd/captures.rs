//! A folder of captures: `.nam` files for the Captured Amp and impulse responses for the IR Reverb, as they were
//! downloaded. `mix.capture_list` says what is in it and of what type each is, `mix.capture_type` sets a type by hand,
//! `mix.capture_color` the colour it is drawn in, `mix.capture_speakers` which speakers it has,
//! and `mix.capture_add` puts a pack (a `.zip`) or a single file into the folder.
//!
//! A `.nam` file may say that it is a pedal, but not which kind, and an audio file says nothing. So a type is read from
//! the file and from the names of its folders, and what a person set goes before both. That is kept in [`TYPES_FILE`]
//! in the folder itself, so it moves with it.

use super::impulse::check_channels;
use super::impulse_library::{hidden, is_audio, stereo_part};
use super::mix::optional_slot;
use super::{CommandSpec, always, bad, has_selection, str_param, tracks_required};
use crate::{Engine, EngineError, Result, cmd, file_access, io};
use serde::de::IgnoredAny;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use soundcraft_dsp::plugins::captured_amp::MAX_FILE_BYTES;
use soundcraft_model::INSERT_SLOTS;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read as _;
use std::path::{Path, PathBuf};

const LIST: &str = "mix.capture_list";
const TYPE: &str = "mix.capture_type";
const INFO: &str = "mix.capture_info";
const COLOR: &str = "mix.capture_color";
const SPEAKER_SET: &str = "mix.capture_speakers";
const ADD: &str = "mix.capture_add";
const INSERT: &str = "mix.capture_insert";

/// The plugins that play captures.
const AMP: &str = soundcraft_dsp::plugins::captured_amp::INFO.id;
const RESPONSE: &str = soundcraft_dsp::plugins::convolution::INFO.id;

/// The file in a folder of captures that holds the types set by hand.
pub const TYPES_FILE: &str = "soundcraft-captures.json";
const MAX_TYPES_BYTES: usize = 4 << 20;
/// The longest type a person can name, in characters.
pub const MAX_TYPE_CHARS: usize = 40;

/// Most files and folders looked at: a folder with more is a disk, not a library.
const MAX_LOOKED_AT: usize = 20_000;
/// The most a pack may hold and unpack to: a pack is somebody else's file.
const MAX_PACK_ENTRIES: usize = 10_000;
const MAX_PACK_BYTES: u64 = 1 << 30;
const MAX_AUDIO_BYTES: u64 = 256 << 20;

/// An impulse response shorter than this is taken for a speaker cabinet: a room or an echo lasts longer.
const CABINET_SECONDS: f64 = 0.6;

/// The types that are known, in the order they are listed. A person may name others.
pub const TYPES: [&str; 16] = [
    "Boost",
    "Overdrive",
    "Distortion",
    "Fuzz",
    "Compressor",
    "EQ",
    "Modulation",
    "Pedal",
    "Preamp",
    "Amp",
    "Amp with Speaker",
    "Speaker Cabinet",
    "Delay",
    "Reverb",
    "Reverb or Delay",
    "Other",
];

/// The colours that go by a name. They are drawn as any other is.
pub const COLORS: [(&str, [u8; 3]); 12] = [
    ("Green", [62, 142, 78]),
    ("Yellow", [222, 184, 54]),
    ("Orange", [214, 122, 40]),
    ("Red", [178, 48, 46]),
    ("Pink", [212, 112, 150]),
    ("Purple", [118, 80, 158]),
    ("Blue", [44, 92, 168]),
    ("Light Blue", [104, 168, 206]),
    ("Cream", [226, 214, 184]),
    ("White", [236, 236, 232]),
    ("Gray", [128, 132, 138]),
    ("Black", [38, 38, 42]),
];

/// The speakers a cabinet can have: how many, and their size in inches.
pub const SPEAKERS: [&str; 9] = ["1x8", "1x10", "1x12", "1x15", "2x10", "2x12", "4x10", "4x12", "8x10"];

/// The words in a pack's name that tell which kind of pedal it holds.
const PEDAL_WORDS: [(&str, &str); 11] = [
    ("overdrive", "Overdrive"),
    ("distortion", "Distortion"),
    ("fuzz", "Fuzz"),
    ("boost", "Boost"),
    ("compressor", "Compressor"),
    ("equalizer", "EQ"),
    ("chorus", "Modulation"),
    ("phaser", "Modulation"),
    ("flanger", "Modulation"),
    ("tremolo", "Modulation"),
    ("vibrato", "Modulation"),
];

/// The words in the name of a response or its pack that tell what it is of.
const RESPONSE_WORDS: [(&str, &str); 6] = [
    ("delay", "Delay"),
    ("echo", "Delay"),
    ("reverb", "Reverb"),
    ("cabinet", "Speaker Cabinet"),
    ("speaker", "Speaker Cabinet"),
    ("cab", "Speaker Cabinet"),
];

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(query "mix.capture_list", "List Captures", [], None, "{folder, filter?: part of the name, pack, gear or type} → {captures: [{name, path, pack (the folders it is in, \"\" at the top), plugin: \"captured_amp\" | \"ir_reverb\" (what plays it), type, type_from: \"file\" | \"name\" | \"set\", gear?, color?: \"#rrggbb\" when one was set, speakers?: such as \"4x12\", when one was set or its names say so, error?: why it can't be played}], skipped: [{path, reason}] (folders that can't be read), types_error?: why what was set by hand can't be read, so none of it is used}: the .nam files and impulse responses in the folder and the folders in it, by type, pack and name. Load one with mix.load_plugin_preset or mix.impulse_load, or try one response after another with mix.impulse_step", always, list),
        cmd!(query "mix.capture_info", "Show Capture Details", [], None, "{path: a .nam file or an impulse response} → {gear?, made_by?, tone?, sample_rate, rings_seconds?, echo_ms?, repeats?}: what is fixed in a capture, as far as the file tells. `rings_seconds` is how long a response is heard, `echo_ms` the time between its echoes and `repeats` how many are heard, both measured in its sound and only there when the echoes come evenly", always, info),
        cmd!(
            noundo
            "mix.capture_type",
            "Set Capture Type",
            [],
            None,
            "{folder, path: a capture in it, or a folder in it for all captures there, type: one of Boost, Overdrive, Distortion, Fuzz, Compressor, EQ, Modulation, Pedal, Preamp, Amp, Amp with Speaker, Speaker Cabinet, Delay, Reverb, Other, or a name of your own up to 40 characters; null: go by the file again} → {path, type}. A type set for a capture goes before one set for its folder, until the folder's is set again. Kept in soundcraft-captures.json in the folder. Can't be undone: set it again",
            always,
            set_type
        ),
        cmd!(
            noundo
            "mix.capture_color",
            "Set Capture Color",
            [],
            None,
            "{folder, path: a capture in it, or a folder in it for all captures there, color: Green, Yellow, Orange, Red, Pink, Purple, Blue, Light Blue, Cream, White, Gray, Black or \"#rrggbb\"; null: the one of its type} → {path, color: \"#rrggbb\" or null}. The colour the Pedalboard draws it in, kept beside its type. Can't be undone: set it again",
            always,
            set_color
        ),
        cmd!(
            noundo
            "mix.capture_speakers",
            "Set Capture Speakers",
            [],
            None,
            "{folder, path: a capture in it, or a folder in it for all captures there, speakers: 1x8, 1x10, 1x12, 1x15, 2x10, 2x12, 4x10, 4x12 or 8x10; null: go by its names again} → {path, speakers}. How many speakers a cabinet or a combo has and their size in inches, as the Pedalboard draws them. It changes no sound. Kept beside its type. Can't be undone: set it again",
            always,
            set_speakers
        ),
        cmd!(
            noundo
            "mix.capture_add",
            "Add Captures",
            [],
            None,
            "{folder, path: a .zip pack, a .nam file or an audio file} → {pack: the new folder, null for a single file, added: [paths], skipped: [{name, reason}]}. A pack is unpacked into a new folder with its name. Only captures are taken out of it. A pack or file that is there already is an error, and nothing is replaced. Can't be undone",
            always,
            add
        ),
        cmd!(
            "mix.capture_insert",
            "Insert Capture",
            [],
            None,
            "{track?, path: a .nam file or an impulse response, slot?: the slot to use, whatever it holds (absent: the one after the last insert), type?: as mix.capture_list gives it} → {track, slot, plugin}. Puts in the plugin that plays the file, the Captured Amp or the IR Reverb, and loads the file. A slot that holds that plugin already keeps it and its settings. A Speaker Cabinet starts at Mix 100 %",
            has_selection,
            insert
        ),
    ]
}

/// Where a capture's type comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TypeFrom {
    /// What the file says or how long it is.
    File,
    /// A word in its name or its pack's.
    Name,
    /// A person.
    Set,
}

/// One file of a library.
#[derive(Clone, Debug, PartialEq)]
pub struct Capture {
    pub path: PathBuf,
    pub name: String,
    /// The folders it is in, with `/` between them; empty at the top of the library.
    pub pack: String,
    /// The plugin that plays it.
    pub plugin: &'static str,
    /// One of [`TYPES`], or what a person called it.
    pub kind: String,
    pub kind_from: TypeFrom,
    /// The make and model the file names.
    pub gear: Option<String>,
    /// The colour a person gave it.
    pub color: Option<[u8; 3]>,
    /// One of [`SPEAKERS`], when a person or its names say so.
    pub speakers: Option<&'static str>,
    /// Why it can't be played, when that is known without loading it.
    pub error: Option<String>,
}

impl Capture {
    /// Whether `words`, in lower case, are in its name, pack, gear or type.
    pub fn matches(&self, words: &str) -> bool {
        [&self.name, &self.pack, &self.kind].into_iter().chain(&self.gear).any(|text| text.to_lowercase().contains(words))
    }

    fn json(&self) -> Value {
        let from = match self.kind_from {
            TypeFrom::File => "file",
            TypeFrom::Name => "name",
            TypeFrom::Set => "set",
        };
        let mut v = json!({
            "name": self.name,
            "path": self.path.to_string_lossy(),
            "pack": self.pack,
            "plugin": self.plugin,
            "type": self.kind,
            "type_from": from,
        });
        if let Some(gear) = &self.gear {
            v["gear"] = json!(gear);
        }
        if let Some(color) = self.color {
            v["color"] = json!(hex(color));
        }
        if let Some(speakers) = self.speakers {
            v["speakers"] = json!(speakers);
        }
        if let Some(error) = &self.error {
            v["error"] = json!(error);
        }
        v
    }
}

fn folder_param<'a>(cmd: &str, p: &'a Value) -> Result<&'a Path> {
    str_param(p, "folder").filter(|f| !f.trim().is_empty()).map(Path::new).ok_or_else(|| bad(cmd, "`folder` required"))
}

fn check_folder(library: &Path) -> Result<()> {
    file_access::check_read(library).map_err(EngineError::Io)?;
    if io::folder_found(library) { Ok(()) } else { Err(EngineError::Io(format!("{}: no such folder", library.display()))) }
}

fn list(_: &mut Engine, p: &Value) -> Result<Value> {
    let filter = str_param(p, "filter").unwrap_or_default().trim().to_lowercase();
    let found = library(folder_param(LIST, p)?)?;
    let skipped: Vec<_> = found.skipped.iter().map(|(folder, why)| json!({"path": folder.to_string_lossy(), "reason": why})).collect();
    let captures: Vec<_> = found.captures.iter().filter(|c| c.matches(&filter)).map(Capture::json).collect();
    let mut listed = json!({"captures": captures, "skipped": skipped});
    if let Some(why) = found.types_error {
        listed["types_error"] = json!(why);
    }
    Ok(listed)
}

/// What is in a folder of captures.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Library {
    pub captures: Vec<Capture>,
    /// The folders in it that could not be read, and why.
    pub skipped: Vec<(PathBuf, String)>,
    /// Why the types set by hand can't be read. Then each capture has the type that is read from it.
    pub types_error: Option<String>,
}

/// The captures in `library`: by type in the order of [`TYPES`], a person's own types after them, then by pack and name.
/// Reads every `.nam` file, so a large library is best listed off the window's thread.
pub fn library(library: &Path) -> Result<Library> {
    check_folder(library)?;
    let (set, types_error) = match notes(library) {
        Ok(set) => (set, None),
        Err(e) => (Notes::default(), Some(e.to_string())),
    };
    let (mut found, mut skipped, mut folders, mut looked_at) = (Vec::new(), Vec::new(), vec![library.to_path_buf()], 0);
    while let Some(folder) = folders.pop() {
        let (files, inner) = match io::folder_contents(&folder) {
            Ok(contents) => contents,
            // The rest of the library is still of use.
            Err(e) if folder != library => {
                skipped.push((folder, e.to_string()));
                continue;
            }
            Err(e) => return Err(e),
        };
        looked_at += files.len() + inner.len();
        if looked_at > MAX_LOOKED_AT {
            return Err(EngineError::Io(format!("{}: more than {MAX_LOOKED_AT} files; choose the folder with the captures", library.display())));
        }
        folders.extend(inner.into_iter().filter(|f| !hidden(f)));
        found.extend(files.into_iter().filter(|f| !hidden(f)).filter_map(|f| capture(library, f, &set)));
    }
    refuse_stereo_sets(&mut found);
    found.sort_by_cached_key(|c| {
        let place = TYPES.iter().position(|t| *t == c.kind).unwrap_or(TYPES.len());
        (place, c.kind.to_lowercase(), c.pack.to_lowercase(), c.name.to_lowercase(), c.path.clone())
    });
    Ok(Library { captures: found, skipped, types_error })
}

/// Four mono files can be the parts of one true-stereo response, as [`super::impulse_library`] finds them. One of them
/// alone is not what the pack holds, so none can be played.
fn refuse_stereo_sets(found: &mut [Capture]) {
    let mut sets: BTreeMap<(PathBuf, String), BTreeMap<[char; 2], Vec<usize>>> = BTreeMap::new();
    for (i, c) in found.iter().enumerate().filter(|(_, c)| c.plugin == RESPONSE) {
        if let Some((name, part)) = stereo_part(&c.name) {
            let folder = c.path.parent().unwrap_or(&c.path).to_path_buf();
            sets.entry((folder, name.to_string())).or_default().entry(part).or_default().push(i);
        }
    }
    for mut parts in sets.into_values().filter(|parts| parts.len() == 4) {
        // (a part may be there twice, as a WAV and as a FLAC)
        for files in parts.values_mut() {
            files.retain(|i| found.get(*i).is_some_and(|c| io::probe_file(&c.path).is_ok_and(|info| info.channels == 1)));
        }
        if parts.values().all(|files| !files.is_empty()) {
            for i in parts.into_values().flatten() {
                if let Some(c) = found.get_mut(i) {
                    c.error =
                        Some(format!("{}: one of four mono files that make one true-stereo response, which the IR Reverb doesn't play yet", c.name));
                }
            }
        }
    }
}

fn is_nam(path: &Path) -> bool {
    path.extension().is_some_and(|x| x.eq_ignore_ascii_case("nam"))
}

/// `path` as it is named in [`TYPES_FILE`]: from the library, with `/` between folders on every system.
fn key(library: &Path, path: &Path) -> Option<String> {
    let inside = path.strip_prefix(library).ok()?;
    let names = inside.components().map(|c| match c {
        std::path::Component::Normal(name) => name.to_str(),
        _ => None,
    });
    names.collect::<Option<Vec<_>>>().filter(|names| !names.is_empty()).map(|names| names.join("/"))
}

fn capture(library: &Path, path: PathBuf, set: &Notes) -> Option<Capture> {
    let nam = is_nam(&path);
    if !nam && !is_audio(&path) {
        return None;
    }
    let key = key(library, &path);
    let pack = key.as_deref().and_then(|k| k.rsplit_once('/')).map_or(String::new(), |(pack, _)| pack.to_string());
    let name = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let (mut kind, mut kind_from, gear, mut error) = if nam { amp_type(&path, &pack) } else { response_type(&path, &pack, &name) };
    let mut color = None;
    let mut speakers = [Some(name.as_str()), Some(pack.as_str()), gear.as_deref()].into_iter().flatten().find_map(speakers_in);
    if let Some(key) = &key {
        if let Some(chosen) = nearest(&set.types, key) {
            (kind, kind_from) = (chosen.clone(), TypeFrom::Set);
        }
        color = nearest(&set.colors, key).and_then(|text| named_color(text));
        speakers = nearest(&set.speakers, key).and_then(|text| named_speakers(text)).or(speakers);
    } else {
        // Commands and sessions keep a path as text.
        error = Some(format!("{name}: its path isn't valid Unicode"));
    }
    let plugin = if nam { AMP } else { RESPONSE };
    Some(Capture { path, name, pack, plugin, kind, kind_from, gear, color, speakers, error })
}

/// What is set for `key` itself, else for the nearest folder it is in.
fn nearest<'a>(set: &'a BTreeMap<String, String>, key: &str) -> Option<&'a String> {
    let mut place = Some(key);
    while let Some(at) = place {
        if let Some(found) = set.get(at) {
            return Some(found);
        }
        place = at.rsplit_once('/').map(|(folder, _)| folder);
    }
    None
}

/// What a `.nam` file says about itself. Every value may be of any type: other programs write them.
#[derive(Deserialize)]
struct Head {
    #[serde(default)]
    metadata: Option<Value>,
    #[serde(default)]
    sample_rate: Option<Value>,
    #[serde(rename = "weights")]
    _weights: IgnoredAny,
}

impl Head {
    /// Reads the file at `path`, or says why it is none.
    fn read(path: &Path) -> std::result::Result<Self, String> {
        let data = io::read_file_capped(path, MAX_FILE_BYTES as u64).map_err(|e| e.to_string())?;
        if data.len() > MAX_FILE_BYTES {
            return Err(format!("larger than {} MB", MAX_FILE_BYTES >> 20));
        }
        serde_json::from_slice(&data).map_err(|_| "not a .nam file, or damaged".to_string())
    }

    fn said(&self, name: &str) -> Option<String> {
        let text = self.metadata.as_ref()?.get(name)?.as_str()?.trim();
        (!text.is_empty()).then(|| text.to_string())
    }

    /// The make and model.
    fn gear(&self) -> Option<String> {
        match (self.said("gear_make"), self.said("gear_model")) {
            (Some(make), Some(model)) if make != model => Some(format!("{make} {model}")),
            (make, model) => make.or(model),
        }
    }
}

/// What is fixed in a capture: how it was recorded, which no knob changes.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Details {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gear: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub made_by: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tone: Option<String>,
    pub sample_rate: u32,
    /// How long an impulse response is heard.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rings_seconds: Option<f64>,
    /// The time between the echoes of a response that has them, and how many are heard.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub echo_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repeats: Option<usize>,
}

/// What the file at `path` tells of how it was recorded. Reads a response whole.
pub fn details(path: &Path) -> Result<Details> {
    let refuse = |why: String| EngineError::Io(format!("{}: {why}", path.display()));
    if is_nam(path) {
        let head = Head::read(path).map_err(refuse)?;
        // The format's own rate, for a file that names none.
        let rate = head.sample_rate.as_ref().and_then(Value::as_f64).unwrap_or(48_000.0);
        let gear = head.gear();
        return Ok(Details { gear, made_by: head.said("modeled_by"), tone: head.said("tone_type"), sample_rate: rate as u32, ..Details::default() });
    }
    if !is_audio(path) {
        return Err(refuse("not a .nam file or an audio file".to_string()));
    }
    let data = io::read_file_capped(path, MAX_AUDIO_BYTES)?;
    if data.len() as u64 > MAX_AUDIO_BYTES {
        return Err(refuse("too large for a capture".to_string()));
    }
    let ext = path.extension().and_then(std::ffi::OsStr::to_str).map(str::to_ascii_lowercase);
    let (_, audio) = craft_audio::decode(&data, ext.as_deref()).map_err(|e| refuse(e.to_string()))?;
    let peaks = Peaks::of(&audio.channels, audio.sample_rate);
    let echo = peaks.echo();
    Ok(Details {
        sample_rate: audio.sample_rate,
        rings_seconds: peaks.rings(),
        echo_ms: echo.map(|(ms, _)| ms),
        repeats: echo.map(|(_, repeats)| repeats),
        ..Details::default()
    })
}

fn info(_: &mut Engine, p: &Value) -> Result<Value> {
    let path = str_param(p, "path").ok_or_else(|| bad(INFO, "`path` required"))?;
    serde_json::to_value(details(Path::new(path))?).map_err(|e| EngineError::Io(e.to_string()))
}

/// The loudest sample in each step of a response, as a share of the loudest of all, from where the sound starts.
struct Peaks {
    steps: Vec<f32>,
    /// The length of a step in milliseconds.
    step_ms: f64,
}

impl Peaks {
    fn of(channels: &[Vec<f32>], rate: u32) -> Self {
        let step = (rate as usize / 400).max(1);
        let long = channels.iter().map(Vec::len).max().unwrap_or(0).div_ceil(step);
        let mut steps = vec![0.0_f32; long];
        for channel in channels {
            for (peak, part) in steps.iter_mut().zip(channel.chunks(step)) {
                *peak = part.iter().filter(|x| x.is_finite()).fold(*peak, |most, x| most.max(x.abs()));
            }
        }
        let most = steps.iter().copied().fold(0.0, f32::max);
        if most > 0.0 {
            steps.iter_mut().for_each(|x| *x /= most);
        }
        // Some responses have silence before the sound.
        let start = steps.iter().position(|x| *x > 0.1).unwrap_or(0);
        steps.drain(..start);
        Self { steps, step_ms: step as f64 * 1000.0 / f64::from(rate.max(1)) }
    }

    /// How many seconds it takes until all that is left is 60 dB below the loudest.
    fn rings(&self) -> Option<f64> {
        let last = self.steps.iter().rposition(|x| *x > 0.001)?;
        Some((last + 1) as f64 * self.step_ms / 1000.0)
    }

    /// The loudest step around `at`, when it stands out from what comes before it and is no less than `least`.
    fn stands_out(&self, at: usize, around: usize, least: f32) -> Option<usize> {
        let from = at.saturating_sub(around);
        let near = self.steps.get(from..(at + around + 1).min(self.steps.len()))?;
        let (i, peak) = near.iter().copied().enumerate().max_by(|a, b| a.1.total_cmp(&b.1))?;
        let at = from + i;
        let mut before: Vec<f32> = self.steps.get(at.saturating_sub(24)..at.saturating_sub(4))?.to_vec();
        before.sort_by(f32::total_cmp);
        let usual = before.get(before.len() / 2).copied().unwrap_or(0.0);
        (peak >= least && peak > 4.0 * usual).then_some(at)
    }

    /// The milliseconds between even echoes, and how many there are. A reverb has none: its reflections come at all
    /// times, so an echo counts only when the next one comes as long after it.
    fn echo(&self) -> Option<(f64, usize)> {
        let nearest = (50.0 / self.step_ms) as usize;
        // (the loudest first, since a room's early reflections may come before the first echo)
        let mut places: Vec<usize> = (nearest..self.steps.len()).filter(|at| self.steps[*at] > 0.05).collect();
        places.sort_by(|a, b| self.steps[*b].total_cmp(&self.steps[*a]));
        let first = places.into_iter().take(200).find(|at| {
            let around = (at / 25).max(2);
            self.stands_out(*at, 2, 0.05) == Some(*at) && self.stands_out(at * 2, around, 0.01).is_some()
        })?;
        let (mut last, mut repeats) = (first, 1);
        while let Some(next) = self.stands_out(first * (repeats + 1), (first / 25).max(2) * (repeats + 1).min(4), 0.01).filter(|next| *next > last) {
            last = next;
            repeats += 1;
        }
        // The last one tells the time between them best.
        Some((last as f64 * self.step_ms / repeats as f64, repeats))
    }
}

type Typed = (String, TypeFrom, Option<String>, Option<String>);

fn amp_type(path: &Path, pack: &str) -> Typed {
    let head = match Head::read(path) {
        Ok(head) => head,
        Err(why) => return ("Other".to_string(), TypeFrom::File, None, Some(why)),
    };
    let gear = head.gear();
    let kind = match head.said("gear_type").as_deref() {
        // Which kind of pedal it is, only names tell.
        Some("pedal") => match word_in(&PEDAL_WORDS, [pack, gear.as_deref().unwrap_or_default()]) {
            Some(kind) => return (kind.to_string(), TypeFrom::Name, gear, None),
            None => "Pedal",
        },
        Some("preamp") => "Preamp",
        Some("amp" | "pedal_amp") => "Amp",
        Some("amp_cab" | "amp_pedal_cab") => "Amp with Speaker",
        _ => "Other",
    };
    (kind.to_string(), TypeFrom::File, gear, None)
}

fn response_type(path: &Path, pack: &str, name: &str) -> Typed {
    let (kind, error) = match io::probe_file(path) {
        Ok(info) => {
            let kind = if info.duration_secs() < CABINET_SECONDS { "Speaker Cabinet" } else { "Reverb or Delay" };
            (kind, check_channels(name, info.channels).err().map(|e| e.to_string()))
        }
        Err(e) => ("Other", Some(e.to_string())),
    };
    match word_in(&RESPONSE_WORDS, [name, pack]) {
        Some(kind) => (kind.to_string(), TypeFrom::Name, None, error),
        None => (kind.to_string(), TypeFrom::File, None, error),
    }
}

/// The type of the first of `words` that starts a word in one of `names`, the first name first.
fn word_in(words: &[(&str, &'static str)], names: [&str; 2]) -> Option<&'static str> {
    names.iter().find_map(|name| {
        let name = name.to_lowercase();
        let parts: Vec<&str> = name.split(|c: char| !c.is_alphanumeric()).collect();
        words.iter().find(|(word, _)| parts.iter().any(|part| part == word || part.strip_suffix('s') == Some(*word))).map(|(_, kind)| *kind)
    })
}

/// What a person set in a library, by [`key`].
#[derive(Default, Deserialize, Serialize)]
struct Notes {
    #[serde(default)]
    types: BTreeMap<String, String>,
    #[serde(default)]
    colors: BTreeMap<String, String>,
    #[serde(default)]
    speakers: BTreeMap<String, String>,
    /// What a later version keeps beside them.
    #[serde(flatten)]
    other: BTreeMap<String, Value>,
}

fn notes(library: &Path) -> Result<Notes> {
    let path = library.join(TYPES_FILE);
    if !io::is_there(&path)? {
        return Ok(Notes::default());
    }
    let refuse = |why: &str| EngineError::Io(format!("{}: {why}", path.display()));
    // What a link leads to is another's file, which a new type would write over.
    if path.is_symlink() {
        return Err(refuse("a link, not the folder's own list of capture types"));
    }
    let data = io::read_file_capped(&path, MAX_TYPES_BYTES as u64)?;
    if data.len() > MAX_TYPES_BYTES {
        return Err(refuse("too large for a list of capture types"));
    }
    serde_json::from_slice(&data).map_err(|e| refuse(&format!("the list of capture types can't be read: {e}")))
}

/// Sets or takes away a note on what `p` names: `of` picks which of the kinds.
fn note(cmd: &str, p: &Value, of: fn(&mut Notes) -> &mut BTreeMap<String, String>, value: Option<&str>) -> Result<String> {
    let library = folder_param(cmd, p)?;
    let path = str_param(p, "path").ok_or_else(|| bad(cmd, "`path` required"))?;
    check_folder(library)?;
    let key = key(library, Path::new(path)).ok_or_else(|| bad(cmd, format!("`{path}` is not in `{}`", library.display())))?;
    if !io::is_there(Path::new(path))? {
        return Err(EngineError::Io(format!("{path}: no such file or folder")));
    }
    let mut notes = notes(library)?;
    // A whole folder means every capture in it.
    let inside = format!("{key}/");
    of(&mut notes).retain(|at, _| !at.starts_with(&inside));
    match value {
        Some(value) => of(&mut notes).insert(key, value.to_string()),
        None => of(&mut notes).remove(&key),
    };
    let text = serde_json::to_vec_pretty(&notes).map_err(|e| EngineError::Io(e.to_string()))?;
    if text.len() > MAX_TYPES_BYTES {
        return Err(EngineError::Io("too many capture types".into()));
    }
    io::replace_own_file(&library.join(TYPES_FILE), &text)?;
    Ok(path.to_string())
}

fn hex([r, g, b]: [u8; 3]) -> String {
    format!("#{r:02x}{g:02x}{b:02x}")
}

/// The colour `text` names, or writes as `#rrggbb`.
fn named_color(text: &str) -> Option<[u8; 3]> {
    let text = text.trim();
    if let Some((_, color)) = COLORS.iter().find(|(name, _)| name.eq_ignore_ascii_case(text)) {
        return Some(*color);
    }
    let digits = text.strip_prefix('#').filter(|d| d.len() == 6 && d.bytes().all(|b| b.is_ascii_hexdigit()))?;
    let [_, r, g, b] = u32::from_str_radix(digits, 16).ok()?.to_be_bytes();
    Some([r, g, b])
}

fn set_color(_: &mut Engine, p: &Value) -> Result<Value> {
    let refuse = || bad(COLOR, "`color` must be the name of a colour, \"#rrggbb\", or null for the one of its type");
    let color = match p.get("color") {
        Some(Value::Null) => None,
        Some(Value::String(text)) => Some(hex(named_color(text).ok_or_else(refuse)?)),
        _ => return Err(refuse()),
    };
    let path = note(COLOR, p, |notes| &mut notes.colors, color.as_deref())?;
    Ok(json!({"path": path, "color": color}))
}

/// The one of [`SPEAKERS`] that `text` is.
fn named_speakers(text: &str) -> Option<&'static str> {
    SPEAKERS.iter().find(|s| s.eq_ignore_ascii_case(text.trim())).copied()
}

/// The first of [`SPEAKERS`] in `text`: "Mesa 4x12 V30", "2X12", "1x12C".
fn speakers_in(text: &str) -> Option<&'static str> {
    let text = text.to_lowercase();
    text.match_indices('x').find_map(|(at, _)| {
        let (before, after) = (text.get(..at)?, text.get(at + 1..)?);
        let count = before.len() - before.trim_end_matches(|c: char| c.is_ascii_digit()).len();
        let inches = after.len() - after.trim_start_matches(|c: char| c.is_ascii_digit()).len();
        named_speakers(text.get(at - count..=at + inches)?)
    })
}

fn set_speakers(_: &mut Engine, p: &Value) -> Result<Value> {
    let refuse = || bad(SPEAKER_SET, format!("`speakers` must be one of {}, or null to go by the names", SPEAKERS.join(", ")));
    let speakers = match p.get("speakers") {
        Some(Value::Null) => None,
        Some(Value::String(text)) => Some(named_speakers(text).ok_or_else(refuse)?),
        _ => return Err(refuse()),
    };
    let path = note(SPEAKER_SET, p, |notes| &mut notes.speakers, speakers)?;
    Ok(json!({"path": path, "speakers": speakers}))
}

/// `text` as a type: a known one in its own spelling, else as it is written.
fn named_type(text: &str) -> Result<String> {
    let text = text.trim();
    if text.is_empty() || text.chars().count() > MAX_TYPE_CHARS || text.chars().any(char::is_control) {
        return Err(bad(TYPE, format!("`type` must be a name of 1 to {MAX_TYPE_CHARS} characters, or null")));
    }
    Ok(TYPES.iter().find(|t| t.eq_ignore_ascii_case(text)).map_or(text, |t| *t).to_string())
}

fn set_type(_: &mut Engine, p: &Value) -> Result<Value> {
    let kind = match p.get("type") {
        Some(Value::Null) => None,
        Some(Value::String(text)) => Some(named_type(text)?),
        _ => return Err(bad(TYPE, "`type` must be text, or null to go by the file")),
    };
    let path = note(TYPE, p, |notes| &mut notes.types, kind.as_deref())?;
    Ok(json!({"path": path, "type": kind}))
}

fn add(_: &mut Engine, p: &Value) -> Result<Value> {
    add_file(folder_param(ADD, p)?, Path::new(str_param(p, "path").ok_or_else(|| bad(ADD, "`path` required"))?))
}

/// `mix.capture_add` without an engine, for a thread of its own: a large pack takes a while.
pub fn add_file(library: &Path, path: &Path) -> Result<Value> {
    check_folder(library)?;
    if path.extension().is_some_and(|x| x.eq_ignore_ascii_case("zip")) {
        return add_pack(library, path);
    }
    if !is_nam(path) && !is_audio(path) {
        return Err(EngineError::Io(format!("{}: not a .zip pack, a .nam file or an audio file", path.display())));
    }
    let name = path.file_name().ok_or_else(|| bad(ADD, "`path` names no file"))?;
    if hidden(Path::new(name)) {
        return Err(EngineError::Io(format!("{}: a hidden file, which the list leaves out: rename it first", path.display())));
    }
    let to = library.join(name);
    let limit = most(path);
    let data = io::read_file_capped(path, limit)?;
    if data.len() as u64 > limit {
        return Err(EngineError::Io(format!("{}: too large for a capture", path.display())));
    }
    io::publish_new_file(&to, &data)?;
    Ok(json!({"pack": null, "added": [to.to_string_lossy()], "skipped": []}))
}

/// The most bytes a capture at `path` may have.
fn most(path: &Path) -> u64 {
    if is_nam(path) { MAX_FILE_BYTES as u64 } else { MAX_AUDIO_BYTES }
}

/// The pack's own name where a folder can have it.
fn pack_name(path: &Path) -> std::ffi::OsString {
    let name = path.file_stem().unwrap_or_default();
    if file_access::names_no_file(name) { io::sanitize_name(&name.to_string_lossy()).into() } else { name.to_owned() }
}

/// Unpacks the captures in the pack at `path` into a new folder of `library`, or changes nothing.
fn add_pack(library: &Path, path: &Path) -> Result<Value> {
    let refuse = |why: &str| EngineError::Io(format!("{}: {why}", path.display()));
    let mut zip = zip::ZipArchive::new(std::io::BufReader::new(io::open_to_read(path)?)).map_err(|e| refuse(&format!("can't be unpacked: {e}")))?;
    if zip.len() > MAX_PACK_ENTRIES {
        return Err(refuse("holds too many files for a pack of captures"));
    }
    let (mut wanted, mut skipped) = (Vec::new(), Vec::new());
    for i in 0..zip.len() {
        let entry = zip.by_index_raw(i).map_err(|e| refuse(&format!("can't be unpacked: {e}")))?;
        if entry.name_raw().ends_with(b"/") {
            continue;
        }
        // A name that leads out of the pack's folder is no name.
        let inside = entry.enclosed_name().filter(|name| !name.iter().any(file_access::names_no_file));
        match inside {
            None => skipped.push(json!({"name": String::from_utf8_lossy(entry.name_raw()), "reason": "a name that can't be used"})),
            // Notes and pictures stay in the pack, and so does what macOS adds to one.
            Some(name) if name.iter().any(|part| hidden(Path::new(part))) || name.starts_with("__MACOSX") || !(is_nam(&name) || is_audio(&name)) => {}
            Some(name) => wanted.push((i, name)),
        }
    }
    if wanted.is_empty() {
        return Err(refuse("holds no .nam files or impulse responses"));
    }
    // A pack that is all in one folder needs no folder in its folder.
    let top: BTreeSet<_> = wanted.iter().map(|(_, name)| (name.iter().count() > 1).then(|| name.iter().next().map(ToOwned::to_owned))).collect();
    let shared = usize::from(top.len() == 1 && !top.contains(&None));
    let name = pack_name(path);
    if name.eq_ignore_ascii_case(TYPES_FILE) {
        return Err(refuse("has the name of the list of capture types: rename it first"));
    }
    if hidden(Path::new(&name)) {
        return Err(refuse("a hidden pack, which the list leaves out: rename it first"));
    }
    let pack = library.join(name);
    let added = io::in_new_folder(&pack, |making| {
        let (mut added, mut left) = (Vec::new(), MAX_PACK_BYTES);
        for (i, name) in &wanted {
            let inside: PathBuf = name.iter().skip(shared).collect();
            let shown = name.display();
            let limit = most(name).min(left);
            let entry = zip.by_index(*i).map_err(|e| refuse(&format!("{shown} can't be unpacked: {e}")))?;
            let mut data = Vec::new();
            // The size a pack states is not to be trusted: what comes out is counted.
            entry.take(limit + 1).read_to_end(&mut data).map_err(|e| refuse(&format!("{shown} can't be unpacked: {e}")))?;
            if data.len() as u64 > limit {
                return Err(refuse(&if limit < most(name) {
                    format!("the captures in it are more than {} GB in all; unpack it and add the ones you want", MAX_PACK_BYTES >> 30)
                } else {
                    format!("{shown} is too large for a capture")
                }));
            }
            left -= data.len() as u64;
            // (where it ends up may be out of bounds when the pack's folder is not)
            file_access::check_write(pack.join(&inside)).map_err(EngineError::Io)?;
            let to = making.join(&inside);
            // (names that differ only in case, or in how an accent is written, are one name on some drives)
            if to.symlink_metadata().is_ok() {
                return Err(refuse(&format!("holds another file whose name is the same as {shown} on this drive; unpack it and rename one of them")));
            }
            io::write_new_file(&to, &data)?;
            added.push(pack.join(inside).to_string_lossy().into_owned());
        }
        Ok(added)
    })?;
    Ok(json!({"pack": pack.to_string_lossy(), "added": added, "skipped": skipped}))
}

/// Puts the plugin that plays a capture into a slot and loads the capture, as one undo step.
fn insert(e: &mut Engine, p: &Value) -> Result<Value> {
    let path = str_param(p, "path").ok_or_else(|| bad(INSERT, "`path` required"))?;
    let file = Path::new(path);
    let nam = is_nam(file);
    if !nam && !is_audio(file) {
        return Err(EngineError::Io(format!("{path}: not a .nam file or an audio file")));
    }
    let plugin = if nam { AMP } else { RESPONSE };
    let t = tracks_required(e, INSERT, p)?.first().copied().ok_or_else(|| bad(INSERT, "no track"))?;
    let slots = e.session().track(t).map(|t| t.mixer.inserts.as_slice()).unwrap_or_default();
    let slot = match optional_slot(p, INSERT, INSERT_SLOTS)? {
        Some(slot) => slot,
        // After the last one: the first free slot may be in the middle of the sound.
        None => slots.iter().rposition(Option::is_some).map_or(0, |last| last + 1),
    };
    if slot >= INSERT_SLOTS {
        return Err(bad(INSERT, "no free slot after the last insert: give `slot` to replace one"));
    }
    let plays = slots.get(slot).is_some_and(|ins| ins.as_ref().is_some_and(|ins| ins.plugin == plugin));
    let at = json!({"track": t.0, "slot": slot});
    if !plays {
        // A file that is refused must leave the effect in the slot as it runs, not only as the session has it.
        if nam {
            super::plugin_presets::read_capture(path)?;
        } else {
            super::impulse::read_response(e, path)?;
        }
        let kind = match str_param(p, "type") {
            Some(kind) => kind.to_string(),
            None if nam => String::new(),
            None => response_type(file, "", &file.file_stem().unwrap_or_default().to_string_lossy()).0,
        };
        let mut new = at.clone();
        new["plugin"] = json!(plugin);
        // The sound goes through a cabinet: none of it passes beside.
        if kind == "Speaker Cabinet" {
            new["params"] = json!({"mix": 100.0});
        }
        super::mix::insert(e, &new)?;
    }
    let mut load = at;
    load["path"] = json!(path);
    if nam {
        super::plugin_presets::load(e, &load)?
    } else {
        super::impulse::load(e, &load)?
    };
    Ok(json!({"track": t.0, "slot": slot, "plugin": plugin}))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::{Capture, TYPES_FILE};
    use crate::Engine;
    use craft_audio::{AudioBuffer, EncodeOptions};
    use serde_json::{Value, json};
    use std::io::Write as _;
    use std::path::Path;

    fn nam(gear: &str) -> Vec<u8> {
        json!({"version": "0.5.4", "weights": [0.1, 0.2], "metadata": {"gear_type": gear, "gear_make": 7}}).to_string().into_bytes()
    }

    fn wav(seconds: f64) -> Vec<u8> {
        let audio = AudioBuffer { sample_rate: 8_000, channels: vec![vec![0.1; (8_000.0 * seconds) as usize]] };
        craft_audio::encode(&audio, &EncodeOptions::new(craft_audio::EncodeFormat::Wav)).unwrap()
    }

    fn put(library: &Path, name: &str, data: &[u8]) {
        let path = library.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, data).unwrap();
    }

    fn pack(path: &Path, method: zip::CompressionMethod, files: &[(&str, &[u8])]) {
        let mut zip = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
        for (name, data) in files {
            zip.start_file(*name, zip::write::SimpleFileOptions::default().compression_method(method)).unwrap();
            zip.write_all(data).unwrap();
        }
        zip.finish().unwrap();
    }

    fn run(cmd: &str, p: Value) -> Result<Value, String> {
        Engine::default().execute(cmd, &p).map_err(|e| e.to_string())
    }

    fn captures(library: &Path) -> crate::Result<Vec<Capture>> {
        super::library(library).map(|found| found.captures)
    }

    fn kind(library: &Path, name: &str) -> String {
        captures(library).unwrap().into_iter().find(|c| c.name == name).unwrap().kind
    }

    #[test]
    fn a_type_comes_from_the_file_or_its_pack() {
        let d = tempfile::tempdir().unwrap();
        put(d.path(), "Twin Reverb/Twin.nam", &nam("amp_cab"));
        put(d.path(), "Big Fuzz/Loud.nam", &nam("pedal"));
        put(d.path(), "Screamer/Mild.nam", &nam("pedal"));
        put(d.path(), "Chorus/Slow.nam", &nam("pedal"));
        put(d.path(), "Two Overdrives/Warm.nam", &nam("pedal"));
        put(d.path(), "Box Delay/Slap.wav", &wav(0.1));
        put(d.path(), "Loose/Short.wav", &wav(0.1));
        put(d.path(), "Loose/Long.wav", &wav(2.0));
        put(d.path(), "Loose/Broken.nam", b"nothing");
        for (name, expected) in [
            // (a Reverb in an amp's name is part of its name)
            ("Twin", "Amp with Speaker"),
            ("Loud", "Fuzz"),
            ("Mild", "Pedal"),
            ("Slow", "Modulation"),
            ("Warm", "Overdrive"),
            ("Slap", "Delay"),
            ("Short", "Speaker Cabinet"),
            ("Long", "Reverb or Delay"),
        ] {
            assert_eq!(kind(d.path(), name), expected, "{name}");
        }
        assert!(captures(d.path()).unwrap().iter().all(|c| c.error.is_some() == (c.name == "Broken")));
    }

    #[test]
    fn a_type_set_by_hand_goes_before_the_guess_and_its_own_before_its_packs() {
        let d = tempfile::tempdir().unwrap();
        put(d.path(), "Screamer/A.nam", &nam("pedal"));
        put(d.path(), "Screamer/B.nam", &nam("pedal"));
        let set = |path: &str, kind: Value| run("mix.capture_type", json!({"folder": d.path(), "path": d.path().join(path), "type": kind}));
        set("Screamer", json!("overdrive")).unwrap();
        set("Screamer/B.nam", json!("Øving")).unwrap();
        assert_eq!((kind(d.path(), "A"), kind(d.path(), "B")), ("Overdrive".to_string(), "Øving".to_string()));
        set("Screamer/B.nam", Value::Null).unwrap();
        assert_eq!(kind(d.path(), "B"), "Overdrive");
        assert!(set("../elsewhere.nam", json!("Fuzz")).is_err());
        // A colour is kept beside the type, and neither takes the other away.
        let paint = |path: &str, color: &str| run("mix.capture_color", json!({"folder": d.path(), "path": d.path().join(path), "color": color}));
        paint("Screamer", "green").unwrap();
        paint("Screamer/B.nam", "#102030").unwrap();
        assert!(paint("Screamer", "#12é45").is_err());
        set("Screamer/A.nam", json!("Boost")).unwrap();
        let colors: Vec<_> = captures(d.path()).unwrap().into_iter().map(|c| (c.name, c.kind, c.color)).collect();
        assert_eq!(colors[0], ("A".to_string(), "Boost".to_string(), super::named_color("Green")));
        assert_eq!(colors[1], ("B".to_string(), "Overdrive".to_string(), Some([0x10, 0x20, 0x30])));
        // Speakers go by the names until they are set.
        assert_eq!(
            ["Mesa 4X12 V30", "Øx 12x120 cab 2x10", "x", "4x120", "14x12"].map(super::speakers_in),
            [Some("4x12"), Some("2x10"), None, None, None]
        );
        put(d.path(), "Cab 1x12/C.nam", &nam("amp_cab"));
        let speakers = || captures(d.path()).unwrap().into_iter().find(|c| c.name == "C").unwrap().speakers;
        assert_eq!(speakers(), Some("1x12"));
        run("mix.capture_speakers", json!({"folder": d.path(), "path": d.path().join("Cab 1x12"), "speakers": "2X12"})).unwrap();
        assert_eq!(speakers(), Some("2x12"));
        assert!(run("mix.capture_speakers", json!({"folder": d.path(), "path": d.path().join("Cab 1x12"), "speakers": "3x12"})).is_err());
        // The whole pack is every capture in it.
        set("Screamer/B.nam", json!("Boost")).unwrap();
        set("Screamer", json!("Fuzz")).unwrap();
        assert_eq!((kind(d.path(), "A"), kind(d.path(), "B")), ("Fuzz".to_string(), "Fuzz".to_string()));
        // The whole pack is painted too.
        paint("Screamer", "red").unwrap();
        assert!(captures(d.path()).unwrap().iter().filter(|c| c.pack == "Screamer").all(|c| c.color == super::named_color("Red")));
        // What else the list holds stays.
        put(d.path(), TYPES_FILE, br#"{"types": {}, "later": [1]}"#);
        set("Screamer", json!("Fuzz")).unwrap();
        let kept: Value = serde_json::from_slice(&std::fs::read(d.path().join(TYPES_FILE)).unwrap()).unwrap();
        assert_eq!(kept, json!({"types": {"Screamer": "Fuzz"}, "colors": {}, "speakers": {}, "later": [1]}));
        // One that can't be read hides no capture, and is not written over.
        put(d.path(), TYPES_FILE, b"{");
        let listed = run("mix.capture_list", json!({"folder": d.path()})).unwrap();
        assert_eq!(listed["captures"].as_array().unwrap().len(), 3);
        assert!(listed["types_error"].as_str().unwrap().contains(TYPES_FILE), "{listed}");
        assert!(set("Screamer", json!("Fuzz")).is_err());
        assert_eq!(std::fs::read(d.path().join(TYPES_FILE)).unwrap(), b"{");
    }

    /// Setting a type writes the list, and a link in its place leads to a file that is not the folder's.
    #[cfg(unix)]
    #[test]
    fn a_type_is_not_written_through_a_link() {
        let (d, other) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        put(d.path(), "A.nam", &nam("amp"));
        put(other.path(), "notes.json", b"{\"mine\": 1}");
        std::os::unix::fs::symlink(other.path().join("notes.json"), d.path().join(TYPES_FILE)).unwrap();
        run("mix.capture_type", json!({"folder": d.path(), "path": d.path().join("A.nam"), "type": "Boost"})).unwrap_err();
        assert_eq!(std::fs::read(other.path().join("notes.json")).unwrap(), b"{\"mine\": 1}");
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_that_cant_be_read_is_named_beside_the_captures_that_can() {
        use std::os::unix::fs::PermissionsExt as _;
        let d = tempfile::tempdir().unwrap();
        put(d.path(), "Open/A.nam", &nam("amp"));
        put(d.path(), "Closed/B.nam", &nam("amp"));
        let closed = d.path().join("Closed");
        let allow = |mode| std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(mode)).unwrap();
        allow(0o000);
        // (an administrator may read it all the same)
        let shut = std::fs::read_dir(&closed).is_err();
        let listed = run("mix.capture_list", json!({"folder": d.path()}));
        allow(0o755);
        let listed = listed.unwrap();
        assert_eq!(listed["skipped"].as_array().unwrap().len(), usize::from(shut), "{listed}");
        assert_eq!(listed["captures"].as_array().unwrap().len(), if shut { 1 } else { 2 });
    }

    /// Each of the four alone would play as if it were the whole response.
    #[test]
    fn the_parts_of_a_true_stereo_response_cant_be_played_one_by_one() {
        let d = tempfile::tempdir().unwrap();
        let stereo = AudioBuffer { sample_rate: 8_000, channels: vec![vec![0.1; 800]; 2] };
        let stereo = craft_audio::encode(&stereo, &EncodeOptions::new(craft_audio::EncodeFormat::Wav)).unwrap();
        for part in ["LL", "LR", "RL", "RR"] {
            put(d.path(), &format!("Mono/Hall {part}.wav"), &wav(0.1));
            put(d.path(), &format!("Stereo/Room {part}.wav"), &stereo);
        }
        // A part that is there twice is still a part.
        put(d.path(), "Mono/Hall-LL.wav", &wav(0.1));
        put(d.path(), "Mono/Hall_LL.wav", &stereo);
        let found = captures(d.path()).unwrap();
        assert_eq!(found.len(), 10);
        assert!(found.iter().all(|c| c.error.is_some() == (c.pack == "Mono" && c.name != "Hall_LL")), "{found:?}");
    }

    #[test]
    fn a_pack_is_unpacked_into_a_folder_of_its_own_once() {
        let (d, from) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let long = "L".repeat(250);
        for (name, method) in [(long.as_str(), zip::CompressionMethod::Stored), ("Deflated", zip::CompressionMethod::Deflated)] {
            let zip = from.path().join(format!("{name}.zip"));
            let amp = nam("amp");
            pack(&zip, method, &[("Top/One.nam", &amp), ("Top/In/Two.nam", &amp), ("Top/Read me.txt", b"hello"), ("__MACOSX/Top/._One.nam", b"x")]);
            let add = || run("mix.capture_add", json!({"folder": d.path(), "path": zip}));
            assert_eq!(add().unwrap()["added"].as_array().unwrap().len(), 2);
            assert_eq!(std::fs::read(d.path().join(name).join("One.nam")).unwrap(), amp);
            assert!(d.path().join(name).join("In/Two.nam").is_file());
            assert!(!d.path().join(name).join("Read me.txt").exists());
            assert!(add().is_err(), "the same pack again");
        }
        // A folder with the list's name would keep the types from being read.
        for name in [format!("{TYPES_FILE}.zip"), ".Hidden.zip".into()] {
            let zip = from.path().join(&name);
            pack(&zip, zip::CompressionMethod::Stored, &[("One.nam", &nam("amp"))]);
            assert!(run("mix.capture_add", json!({"folder": d.path(), "path": zip})).is_err(), "{name}");
        }
    }

    #[test]
    fn a_single_file_is_added_once_and_nothing_else_is_left_in_the_folder() {
        let (d, from) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        put(from.path(), "One.nam", &nam("amp"));
        let add = || run("mix.capture_add", json!({"folder": d.path(), "path": from.path().join("One.nam")}));
        add().unwrap();
        put(from.path(), "One.nam", &nam("pedal"));
        assert!(add().unwrap_err().contains("there already"));
        assert_eq!(std::fs::read(d.path().join("One.nam")).unwrap(), nam("amp"));
        put(from.path(), ".Two.nam", &nam("amp"));
        assert!(run("mix.capture_add", json!({"folder": d.path(), "path": from.path().join(".Two.nam")})).is_err(), "never listed");
        let set = |kind: &str| run("mix.capture_type", json!({"folder": d.path(), "path": d.path().join("One.nam"), "type": kind})).unwrap();
        set("Boost");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let types = d.path().join(TYPES_FILE);
            std::fs::set_permissions(&types, std::fs::Permissions::from_mode(0o600)).unwrap();
            set("Fuzz");
            assert_eq!(std::fs::metadata(&types).unwrap().permissions().mode() & 0o777, 0o600, "a private list stays private");
        }
        let left: Vec<_> = std::fs::read_dir(d.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(left.len(), 2, "the file and the list of types: {left:?}");
    }

    #[test]
    fn even_echoes_are_measured_and_a_reverb_has_none() {
        let d = tempfile::tempdir().unwrap();
        let rate = 48_000.0;
        // A burst every 440 ms, each quieter, after a little silence as some packs have.
        let echoes: Vec<f32> = (0..96_000)
            .map(|i| {
                let t = (f64::from(i) / rate - 0.03).max(-1.0);
                let n = (t / 0.44).floor().max(0.0);
                let since = t - n * 0.44;
                if t >= 0.0 && since < 0.01 && n < 4.0 { (0.8 * 0.4_f64.powf(n) * (since * 6_000.0).cos()) as f32 } else { 0.0 }
            })
            .collect();
        // Noise that dies away.
        let mut seed = 7_u32;
        let mut noise = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (f64::from(seed >> 8) / f64::from(1 << 23) - 1.0) as f32
        };
        let hall: Vec<f32> = (0..96_000).map(|i| noise() * (-3.0 * i as f32 / 48_000.0).exp()).collect();
        for (name, one) in [("Echo.wav", echoes), ("Hall.wav", hall)] {
            let audio = AudioBuffer { sample_rate: 48_000, channels: vec![one] };
            put(d.path(), name, &craft_audio::encode(&audio, &EncodeOptions::new(craft_audio::EncodeFormat::Wav)).unwrap());
        }
        let echo = super::details(&d.path().join("Echo.wav")).unwrap();
        assert!((echo.echo_ms.unwrap() - 440.0).abs() < 8.0, "{echo:?}");
        assert_eq!(echo.repeats, Some(3));
        let hall = super::details(&d.path().join("Hall.wav")).unwrap();
        assert_eq!(hall.echo_ms, None);
        assert!(hall.rings_seconds.unwrap() > echo.rings_seconds.unwrap());
    }

    #[test]
    fn a_capture_goes_in_after_the_last_insert_with_the_plugin_that_plays_it_as_one_undo_step() {
        let d = tempfile::tempdir().unwrap();
        put(
            d.path(),
            "Amp.nam",
            br#"{"version":"0.5.4","architecture":"Linear","config":{"receptive_field":1,"bias":false},"weights":[0.5],"sample_rate":48000}"#,
        );
        put(d.path(), "Box.wav", &wav(0.1));
        put(d.path(), "Bad.nam", b"nothing");
        let mut e = Engine::default();
        e.execute("track.new", &json!({"name": "Guitar"})).unwrap();
        e.execute("mix.insert", &json!({"track": "Guitar", "slot": 2, "plugin": "gain"})).unwrap();
        let held = |e: &Engine| -> Vec<Option<String>> {
            e.session().track_by_name("Guitar").unwrap().mixer.inserts.iter().map(|i| i.as_ref().map(|i| i.plugin.clone())).collect()
        };
        let before = held(&e);
        let add = |e: &mut Engine, name: &str| e.execute("mix.capture_insert", &json!({"track": "Guitar", "path": d.path().join(name)}));
        assert_eq!(add(&mut e, "Amp.nam").unwrap()["slot"], 3);
        assert_eq!(add(&mut e, "Box.wav").unwrap()["plugin"], "ir_reverb");
        assert_eq!(e.session().track_by_name("Guitar").unwrap().mixer.inserts[4].as_ref().unwrap().params["mix"], 100.0);
        let two = held(&e);
        // One that can't be played leaves no plugin behind.
        add(&mut e, "Bad.nam").unwrap_err();
        assert_eq!(held(&e), two);
        // Nor does it disturb the effect that it was to replace, which a window may be trying out.
        put(d.path(), "Bad.wav", b"nothing");
        let guitar = e.session().track_by_name("Guitar").unwrap().id;
        let seen = e.inserts_retaken(guitar, 2);
        for name in ["Bad.nam", "Bad.wav"] {
            e.execute("mix.capture_insert", &json!({"track": "Guitar", "slot": 2, "path": d.path().join(name)})).unwrap_err();
        }
        assert_eq!(e.inserts_retaken(guitar, 2), seen);
        for _ in 0..2 {
            e.execute("edit.undo", &json!({})).unwrap();
        }
        assert_eq!(held(&e), before);
        // A host stores the settings of what is replaced first, so Undo brings them back.
        let taken = |p: Value| e.plugin_slots_taken("mix.capture_insert", &p).len();
        assert_eq!((taken(json!({"track": "Guitar", "path": "A.nam", "slot": 2})), taken(json!({"track": "Guitar", "path": "A.nam"}))), (1, 0));
    }

    #[test]
    fn a_hostile_pack_writes_nothing_outside_its_folder_and_a_failed_one_nothing_at_all() {
        let (d, from) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let library = d.path().join("Captures");
        std::fs::create_dir(&library).unwrap();
        let zip = from.path().join("Bad.zip");
        let add = || run("mix.capture_add", json!({"folder": library, "path": zip}));
        let amp = nam("amp");
        pack(&zip, zip::CompressionMethod::Stored, &[("../out.nam", &amp), ("a/../../../out.nam", &amp), ("Good.nam", &amp)]);
        let done = add().unwrap();
        assert_eq!((done["added"].as_array().unwrap().len(), done["skipped"].as_array().unwrap().len()), (1, 2));
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 1);
        std::fs::remove_dir_all(library.join("Bad")).unwrap();
        // Inside the folder that the whole pack is in, but not once that is left out.
        pack(&zip, zip::CompressionMethod::Stored, &[("Pack/../Next/out.nam", &amp), ("Pack/Good.nam", &amp)]);
        let done = add();
        assert!(!library.join("Next").exists() && !d.path().join("Next").exists(), "{done:?}");
        std::fs::remove_dir_all(library.join("Bad")).unwrap();
        // Small in the pack, but larger than any capture once it is out.
        pack(&zip, zip::CompressionMethod::Deflated, &[("Good.nam", &amp), ("Huge.nam", &vec![b' '; super::MAX_FILE_BYTES + 1])]);
        assert!(add().unwrap_err().contains("too large"));
        // Two that come out as one file: the message names it, not the folder that is being made.
        pack(&zip, zip::CompressionMethod::Stored, &[("One.nam", &amp), ("a/../One.nam", &amp)]);
        let refused = add().unwrap_err();
        assert!(refused.contains("One.nam") && !refused.contains(".partial"), "{refused}");
        std::fs::write(&zip, b"PK\x03\x04 nothing more").unwrap();
        add().unwrap_err();
        assert_eq!(std::fs::read_dir(&library).unwrap().count(), 0);
    }
}
