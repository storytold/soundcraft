//! Preset files of hosted plugins (`mix.plugin_presets`, `mix.load_plugin_preset`): VST3's `.vstpreset` and Audio
//! Units' `.aupreset`, and the `.nam` files the Captured Amp plays. A preset file names its plugin, so a list goes by
//! what the files say, not by how folders are named. With `factory`, both go by the presets an Audio Unit carries itself.
//! `mix.set_plugin_settings` replaces a hosted plugin's settings with ones kept elsewhere: a user preset, or the other
//! side of A/B.
use super::mix::{PluginSlot, linked_plugin_tracks, plugin_mut, plugin_ref, plugin_slot_index, track_plugin_slot};
use super::plugin_params::pagination;
use super::{CommandSpec, bad, has_selection, str_param};
use crate::{Engine, EngineError, Result, cmd, file_access, io};
use serde_json::{Value, json};
use soundcraft_model::{Insert, TrackId, b64};
use std::path::{Path, PathBuf};

const LIST: &str = "mix.plugin_presets";
const LOAD: &str = "mix.load_plugin_preset";
const SET: &str = "mix.set_plugin_settings";
const MAX_PRESET_BYTES: usize = 64 << 20;
const MAX_ENTRIES: usize = 50_000;
const MAX_SKIPPED: usize = 100;
/// How much of all the files together one list reads.
const MAX_LIST_BYTES: usize = 256 << 20;

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(
            query "mix.plugin_presets",
            "List Plugin Presets",
            [],
            None,
            "{track?, slot: 0..9 | a..j | \"instrument\", folder?: look here instead of the standard preset folders, factory?: true for the presets an Audio Unit carries itself instead of files, filter?: part of the path (of the name with `factory`), offset?: 0, limit?: 200 (1..1000)} → {plugin, total, offset, limit, next_offset (null on the last page), presets: [{name, path}, or {name, factory: number} with `factory`], folders: [searched], skipped: [{path, reason}]: the first 100 folders and files not looked at, skipped_total, truncated: true when there was too much to look at all of it}. The preset files (.vstpreset for VST3, .aupreset for Audio Units) made for the plugin in the slot; for the Captured Amp, `.nam` files. Looks up to eight folders down and follows no links to folders. Under automation roots a standard folder outside the read roots is skipped, and such a `folder` is an error. With `factory` no folders are searched and the Audio Unit is loaded once to ask it, which can take seconds for a large one. CLAP and other built-in plugins have no preset files here.",
            has_selection,
            list
        ),
        cmd!(
            "mix.load_plugin_preset",
            "Load Plugin Preset",
            [],
            None,
            "{track?, slot: 0..9 | a..j | \"instrument\", path: a .vstpreset or .aupreset file, or a .nam file for the Captured Amp | factory: the number of a preset an Audio Unit carries itself (mix.plugin_presets with `factory`)} → {track, slot, plugin, preset, linked: [tracks whose linked insert took it too], skipped: linked tracks with another plugin there}. Replaces all the plugin's settings with the preset's; the Captured Amp plays the file and keeps its levels. The plugin is loaded once to try the preset, which can take seconds for a large one. A preset of another plugin, one the plugin refuses, or a plugin that can't be loaded is an error and changes nothing.",
            has_selection,
            load
        ),
        CommandSpec {
            id: SET,
            label: "Set Plugin Settings",
            menu: &[],
            shortcut: None,
            params: "{track?, slot: 0..9 | a..j | \"instrument\", plugin: id, state: base64 | null, params: {id: number}, held?: [ids], preset?: name} → {track, slot, plugin, preset, linked: [tracks whose linked insert took them too], skipped: linked tracks with another plugin there}. Replaces all of a hosted plugin's settings: `state` is what the plugin itself saved, null for the settings it starts with, and `params` are the values set over it; one left out is no longer set. `held` names those of `params` that `state` already holds: they are shown, and not sent to the plugin on top of it. The plugin in the slot has to be `plugin`. `params` keys are exact parameter ids, and values are clamped as mix.insert_params does. The plugin is not tried first: one that refuses the state says so once it is loaded. One undo step; not journaled (states can be large).",
            enabled: has_selection,
            run: super::CommandRun::Immediate(set),
            journal: false,
            undoable: true,
            view: false,
        },
    ]
}

#[derive(Clone, Copy)]
enum Format {
    Vst3,
    Au,
    /// An amp for the Captured Amp.
    Nam,
}

impl Format {
    fn of(plugin: &str) -> std::result::Result<Self, String> {
        if soundcraft_dsp::keeps_file(plugin) {
            Ok(Self::Nam)
        } else if plugin.starts_with(soundcraft_vst3_host::ID_PREFIX) {
            Ok(Self::Vst3)
        } else if plugin.starts_with(soundcraft_au_host::ID_PREFIX) {
            if cfg!(target_os = "macos") { Ok(Self::Au) } else { Err(format!("Audio Units need macOS (`{plugin}`)")) }
        } else if plugin.starts_with(soundcraft_clap_host::ID_PREFIX) {
            Err(format!("presets of CLAP plugins aren't supported yet (`{plugin}`)"))
        } else {
            Err(format!("`{plugin}` is built in and has no preset files: set its values with mix.insert_params"))
        }
    }

    fn extension(self) -> &'static str {
        match self {
            Self::Vst3 => "vstpreset",
            Self::Au => "aupreset",
            Self::Nam => "nam",
        }
    }

    /// How much of a file [`Format::is_for`] needs.
    fn head(self) -> usize {
        match self {
            Self::Vst3 => soundcraft_vst3_host::PRESET_HEAD,
            Self::Au => MAX_PRESET_BYTES,
            Self::Nam => 1,
        }
    }

    /// `None` when `data` isn't a preset file of this format.
    fn is_for(self, data: &[u8], plugin: &str) -> Option<bool> {
        match self {
            Self::Vst3 => soundcraft_vst3_host::preset_is_for(data, plugin),
            Self::Au => soundcraft_au_host::preset_id(data).map(|id| id == plugin),
            // Only the whole file shows whether it can be played, which loading it says.
            Self::Nam => Some(true),
        }
    }
}

/// Which preset [`LOAD`] is asked for.
enum Wanted<'a> {
    File(&'a str),
    /// The number of one the Audio Unit carries itself.
    Factory(i32),
}

impl<'a> Wanted<'a> {
    fn of(p: &'a Value, format: Format, plugin: &str) -> std::result::Result<Self, String> {
        if !given(p, "factory") {
            return str_param(p, "path").map(Self::File).ok_or_else(|| "`path` or `factory` required".into());
        }
        only_audio_units(format, plugin)?;
        if given(p, "path") {
            return Err("give `path` or `factory`, not both".into());
        }
        let number = p["factory"].as_i64().and_then(|n| i32::try_from(n).ok());
        number.map(Self::Factory).ok_or_else(|| "`factory` must be a preset's number, from mix.plugin_presets with `factory`".into())
    }
}

/// Whether `id`, [`LOAD`] or [`SET`], can get as far with `p` as replacing the settings of `plugin`.
pub(super) fn can_replace(id: &str, plugin: &str, p: &Value) -> bool {
    if id == SET { new_settings(plugin, p).is_ok() } else { Format::of(plugin).is_ok_and(|format| Wanted::of(p, format, plugin).is_ok()) }
}

fn given(p: &Value, key: &str) -> bool {
    p.get(key).is_some_and(|v| !v.is_null())
}

fn name(path: &Path) -> String {
    path.file_stem().unwrap_or_default().to_string_lossy().into_owned()
}

fn list(e: &mut Engine, p: &Value) -> Result<Value> {
    let (t, slot) = track_plugin_slot(e, p, LIST)?;
    let plugin = &plugin_ref(e.session(), t, slot, LIST)?.plugin;
    let format = Format::of(plugin).map_err(|why| bad(LIST, why))?;
    let (offset, limit) = pagination(LIST, p)?;
    let text = |key: &str| match p.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v.as_str().map(Some).ok_or_else(|| bad(LIST, format!("`{key}` must be a string"))),
    };
    let filter = text("filter")?.map(str::to_lowercase);
    match p.get("factory") {
        None | Some(Value::Null | Value::Bool(false)) => {}
        Some(Value::Bool(true)) if given(p, "folder") => return Err(bad(LIST, "give `folder` or `factory`, not both")),
        Some(Value::Bool(true)) => {
            only_audio_units(format, plugin).map_err(|why| bad(LIST, why))?;
            let mut presets = soundcraft_au_host::factory_presets(plugin).map_err(|why| bad(LIST, why.to_string()))?;
            presets.retain(|(_, name)| filter.as_ref().is_none_or(|part| name.to_lowercase().contains(part)));
            let page: Vec<Value> = presets.iter().skip(offset).take(limit).map(|(n, name)| json!({"name": name, "factory": n})).collect();
            let end = offset.saturating_add(page.len());
            return Ok(json!({
                "plugin": plugin,
                "total": presets.len(),
                "offset": offset,
                "limit": limit,
                "next_offset": (end < presets.len()).then_some(end),
                "presets": page,
                "folders": [],
                "skipped": [],
                "skipped_total": 0,
                "truncated": false,
            }));
        }
        Some(_) => return Err(bad(LIST, "`factory` must be true or false")),
    }
    let folders = match text("folder")? {
        Some(folder) => {
            file_access::check_read(folder).map_err(EngineError::Io)?;
            if !io::folder_found(folder) {
                return Err(bad(LIST, format!("`{folder}` is not a folder")));
            }
            vec![PathBuf::from(folder)]
        }
        // On macOS both formats keep presets in the same folders.
        None => soundcraft_vst3_host::preset_dirs(),
    };
    let mut walk = io::FolderWalk { left: MAX_ENTRIES, truncated: false, skipped: Vec::new() };
    let (mut searched, mut files) = (Vec::new(), Vec::new());
    for folder in folders {
        if let Err(why) = file_access::check_read(&folder) {
            walk.skipped.push((folder, why));
        } else if io::folder_found(&folder) {
            files.extend(walk.files_below(&folder, format.extension()));
            searched.push(folder.display().to_string());
        } else {
            walk.skipped.push((folder, "no such folder".into()));
        }
    }
    files.sort();
    let mut budget = MAX_LIST_BYTES;
    files.retain(|file| {
        if filter.as_ref().is_some_and(|part| !file.to_string_lossy().to_lowercase().contains(part)) {
            return false;
        }
        if budget == 0 {
            walk.truncated = true;
            return false;
        }
        match io::read_file_capped(file, format.head() as u64 - 1) {
            Ok(data) => {
                budget = budget.saturating_sub(data.len());
                format.is_for(&data, plugin) == Some(true)
            }
            Err(why) => {
                walk.skipped.push((file.clone(), why.to_string()));
                false
            }
        }
    });
    let presets: Vec<Value> = files.iter().skip(offset).take(limit).map(|f| json!({"name": name(f), "path": f.display().to_string()})).collect();
    let end = offset.saturating_add(presets.len());
    let skipped: Vec<Value> =
        walk.skipped.iter().take(MAX_SKIPPED).map(|(path, why)| json!({"path": path.display().to_string(), "reason": why})).collect();
    Ok(json!({
        "plugin": plugin,
        "total": files.len(),
        "offset": offset,
        "limit": limit,
        "next_offset": (end < files.len()).then_some(end),
        "presets": presets,
        "folders": searched,
        "skipped": skipped,
        "skipped_total": walk.skipped.len(),
        "truncated": walk.truncated,
    }))
}

fn only_audio_units(format: Format, plugin: &str) -> std::result::Result<(), String> {
    match format {
        Format::Au => Ok(()),
        Format::Vst3 | Format::Nam => Err(format!("`factory` is only for Audio Units, and `{plugin}` is not one")),
    }
}

/// The name and the state of the preset that `p` asks for.
fn preset(p: &Value, format: Format, plugin: &str) -> Result<(String, Vec<u8>)> {
    let path = match Wanted::of(p, format, plugin).map_err(|why| bad(LOAD, why))? {
        Wanted::File(path) => path,
        Wanted::Factory(number) => {
            let made = soundcraft_au_host::factory_preset_state(plugin, number).map_err(|why| bad(LOAD, why.to_string()))?;
            return made.ok_or_else(|| bad(LOAD, format!("`{plugin}` has no factory preset {number}, or can't use it")));
        }
    };
    let refuse = |why: &str| EngineError::Io(format!("{path}: {why}"));
    let data = io::read_file_capped(path, MAX_PRESET_BYTES as u64)?;
    if data.len() > MAX_PRESET_BYTES {
        return Err(refuse("too large for a preset"));
    }
    match format.is_for(&data, plugin) {
        None => return Err(refuse(&format!("not a .{} file", format.extension()))),
        Some(false) => return Err(refuse(&format!("a preset of another plugin, not of `{plugin}`"))),
        Some(true) => {}
    }
    let state = match format {
        Format::Vst3 => soundcraft_vst3_host::preset_state(&data).ok_or_else(|| refuse("damaged, or holds no plugin state"))?,
        Format::Au => data,
        Format::Nam => {
            soundcraft_dsp::plugins::captured_amp::Capture::read(&data).map_err(|why| refuse(&format!("can't be played: {why}")))?;
            data
        }
    };
    Ok((name(Path::new(path)), state))
}

fn load(e: &mut Engine, p: &Value) -> Result<Value> {
    let (t, slot) = track_plugin_slot(e, p, LOAD)?;
    let plugin = plugin_ref(e.session(), t, slot, LOAD)?.plugin.clone();
    let format = Format::of(&plugin).map_err(|why| bad(LOAD, why))?;
    let (preset, state) = preset(p, format, &plugin)?;
    let refuse = |why: &str| EngineError::Io(format!("{}: {why}", str_param(p, "path").unwrap_or(&preset)));
    if state.len() > MAX_PRESET_BYTES {
        return Err(refuse("too large for a preset"));
    }
    let rate = e.session().sample_rate.as_f64() as f32;
    let tried = soundcraft_mix::create_instance(&plugin, Some(&state), rate, 512, 2)
        .ok_or_else(|| bad(LOAD, format!("`{plugin}` can't be loaded, so the preset can't be tried")))?;
    if tried.refused_state {
        return Err(refuse("the plugin refused this preset"));
    }
    // The preset holds the new ones: they are not to be sent on top of it.
    replace(
        e,
        LOAD,
        (t, slot),
        &plugin,
        &preset,
        |id| tried.plugin.param(id),
        |ins| {
            // Stored values are sent to the plugin after its state: the old ones would undo the preset.
            // A `.nam` file has none.
            if !matches!(format, Format::Nam) {
                ins.params.retain(|id, value| tried.plugin.param(id).filter(|v| v.is_finite()).map(|v| *value = v).is_some());
            }
            ins.set_state_bytes(&state);
        },
    )
}

/// Gives the plugin in `slot` of `t`, and those linked to it, other settings with `give`, and their instances with it.
/// `held` tells the value of a parameter in the state given: a stored one that is the same isn't sent on top of it.
fn replace(
    e: &mut Engine,
    cmd: &str,
    (t, slot): (TrackId, PluginSlot),
    plugin: &str,
    preset: &str,
    held: impl Fn(&str) -> Option<f32>,
    give: impl Fn(&mut Insert),
) -> Result<Value> {
    let index = plugin_slot_index(slot);
    let (linked, skipped) = match slot {
        PluginSlot::Insert(i) => linked_plugin_tracks(e.session(), t, i, plugin),
        PluginSlot::Instrument => (Vec::new(), 0),
    };
    for &track in std::iter::once(&t).chain(&linked) {
        let ins = plugin_mut(e.session_mut(), track, slot, cmd)?;
        give(ins);
        preset.clone_into(&mut ins.preset);
        let s = e.session_mut();
        if let Some(flag) = soundcraft_mix::settled_flag(s, track, index, &held) {
            soundcraft_mix::note_settled(s, &flag);
        }
        e.replace_plugin_state(track, index);
    }
    let slot = if index == soundcraft_mix::INSTRUMENT_SLOT { json!("instrument") } else { json!(index) };
    let linked: Vec<u64> = linked.iter().map(|t| t.0).collect();
    Ok(json!({"track": t.0, "slot": slot, "plugin": plugin, "preset": preset, "linked": linked, "skipped": skipped}))
}

type Settings = (Option<Vec<u8>>, Vec<(String, f32)>);

/// The state and the values `p` has for `plugin`.
fn new_settings(plugin: &str, p: &Value) -> Result<Settings> {
    if !soundcraft_mix::is_third_party(plugin) {
        return Err(bad(SET, format!("`{plugin}` is built in and has no state: set its values with mix.insert_params")));
    }
    let of = str_param(p, "plugin").ok_or_else(|| bad(SET, "`plugin` required"))?;
    if of != plugin {
        return Err(bad(SET, format!("these are settings of `{of}`, and the slot has `{plugin}`")));
    }
    let state = match p.get("state") {
        Some(Value::Null) => None,
        Some(Value::String(s)) => Some(b64::decode(s).ok_or_else(|| bad(SET, "`state` is not valid base64 (or is too large)"))?),
        _ => return Err(bad(SET, "`state` must be a base64 string or null")),
    };
    let given = p.get("params").and_then(Value::as_object).ok_or_else(|| bad(SET, "`params` must be an object"))?;
    if given.is_empty() {
        return Ok((state, Vec::new()));
    }
    let info = super::clap::plugin_info(plugin).ok_or_else(|| bad(SET, super::clap::no_plugin(plugin)))?;
    let values = given.iter().map(|(id, value)| {
        let param = info.params.iter().find(|x| x.id == id.as_str()).ok_or_else(|| bad(SET, format!("`{plugin}` has no parameter `{id}`")))?;
        let value = value.as_f64().filter(|v| v.is_finite()).ok_or_else(|| bad(SET, format!("`{id}` needs a number")))?;
        Ok((id.clone(), param.clamp(value as f32)))
    });
    Ok((state, values.collect::<Result<_>>()?))
}

fn set(e: &mut Engine, p: &Value) -> Result<Value> {
    let (t, slot) = track_plugin_slot(e, p, SET)?;
    let plugin = plugin_ref(e.session(), t, slot, SET)?.plugin.clone();
    let (state, values) = new_settings(&plugin, p)?;
    let in_state: Vec<&str> = match p.get("held") {
        None | Some(Value::Null) => Vec::new(),
        Some(held) => {
            let ids = held.as_array().and_then(|ids| ids.iter().map(Value::as_str).collect());
            ids.ok_or_else(|| bad(SET, "`held` must be a list of parameter ids"))?
        }
    };
    let held = |id: &str| values.iter().find(|(k, _)| k == id && in_state.contains(&id)).map(|(_, v)| *v);
    let preset = str_param(p, "preset").unwrap_or_default();
    replace(e, SET, (t, slot), &plugin, preset, held, |ins| {
        ins.params = values.iter().cloned().collect();
        ins.state = None;
        if let Some(state) = &state {
            ins.set_state_bytes(state);
        }
    })
}
