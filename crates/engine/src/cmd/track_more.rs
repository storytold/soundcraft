//! More Track menu commands: Convert Aux to Routing Folder, Extract MIDI, track presets, insert /
//! send bypass subsets, MIDI real-time properties, trim/VCA coalescing and target playlists.
use super::{CommandSpec, bad, has_selection, has_tracks, range_param, str_param, tracks_param, tracks_required};

use super::insert_sections::{FURTHER_SECTIONS, SECTION_SLOTS};
use super::more_util::{activate_playlist, target_playlist, track_key};
use crate::{Engine, EngineError, Result, cmd};
use serde_json::{Value, json};
use soundcraft_dsp::Category;
use soundcraft_midi::CtrlKind;
use soundcraft_model::{
    AutoParam, AutomationLane, AutomationMode, AutomationPoint, ChannelFormat, Clip, ClipContent, INSERT_SLOTS, Insert, Route, SEND_SLOTS, Session,
    SourceId, Track, TrackId, TrackKind,
};
use soundcraft_time::Samples;

/// Trim automation lives in a lane addressed past the last insert slot, so the mixer ignores it
/// until it is coalesced into the volume lane.
pub fn trim_param() -> AutoParam {
    AutoParam::Plugin { slot: u8::MAX, param: "trim".into() }
}

const PRESET_FORMAT: &str = "soundcraft-track-preset";

/// Bypass Inserts for the insert sections after F-J, as many as the insert slots fill.
fn further_bypass_sections() -> impl Iterator<Item = CommandSpec> {
    [
        cmd!("track.bypass_inserts_ko", "Inserts K-O", ["Track", "Bypass Inserts"], None, "{tracks?, bypass?: bool}", has_selection, |e, p| {
            bypass_where(e, p, |i, _| i / SECTION_SLOTS == 2)
        }),
        cmd!("track.bypass_inserts_pt", "Inserts P-T", ["Track", "Bypass Inserts"], None, "{tracks?, bypass?: bool}", has_selection, |e, p| {
            bypass_where(e, p, |i, _| i / SECTION_SLOTS == 3)
        }),
        cmd!("track.bypass_inserts_uy", "Inserts U-Y", ["Track", "Bypass Inserts"], None, "{tracks?, bypass?: bool}", has_selection, |e, p| {
            bypass_where(e, p, |i, _| i / SECTION_SLOTS == 4)
        }),
    ]
    .into_iter()
    .take(FURTHER_SECTIONS)
}

pub fn specs() -> Vec<CommandSpec> {
    let mut specs = vec![
        cmd!(
            "track.object",
            "Object / Bed",
            [],
            None,
            "{tracks?, object?: bool} — stores the tracks' object (true) or bed flag, kept with the session; toggles when `object` is omitted. Object routing isn't implemented yet: the flag doesn't change what plays or bounces",
            has_selection,
            |e, p| {
                let tracks = tracks_required(e, "track.object", p)?;
                let want = p.get("object").and_then(Value::as_bool);
                let s = e.session_mut();
                let mut out = Vec::new();
                for t in tracks {
                    let key = format!("object.{}", t.0);
                    let on = want.unwrap_or(!s.edit.flag(&key));
                    s.edit.set_flag(&key, on);
                    out.push(json!({"track": t.0, "object": on}));
                }
                Ok(
                    json!({"tracks": out, "implemented": false, "note": "object routing isn't implemented yet: the flag is stored but doesn't change what plays or bounces"}),
                )
            }
        ),
        cmd!(
            "track.convert_aux_to_folder",
            "Convert Aux to Routing Folder",
            ["Track"],
            None,
            "{tracks?} — aux inputs become routing folders; tracks feeding their input bus become members",
            has_selection,
            convert_aux
        ),
        cmd!(
            "track.extract_midi",
            "Extract MIDI to New Track",
            ["Track"],
            None,
            "{tracks?} — copies the MIDI clips of each MIDI/instrument track to a new MIDI track",
            has_selection,
            extract_midi
        ),
        cmd!(noundo "track.save_preset", "Save Track Preset...", ["Track"], None, "{path, track?, replace?: false} — writes the track's type, width, mixer, inserts, sends (with their buses' names) and instrument as JSON; a sampler sample or a Convolution Reverb's impulse response with no audio in this session is saved by name only, and `incomplete_samples` and `warning` say so", has_selection, save_preset),
        cmd!(
            "track.load_preset",
            "Recall Track Preset",
            [],
            None,
            "{path, tracks?, use_sources?: [source ids], only?: \"inserts\"|\"sends\"|null, from?: 0..9|a..j|null} — applies a saved track preset's mixer, inserts, sends and instrument; with `only`, just its inserts or sends, shifted to start at slot `from`: an empty preset slot leaves the track's slot alone, and what would land past the last slot is dropped; a sampler finds its sample's audio in this session and a Convolution Reverb its impulse response, else `missing_samples` and `warning` say to load it again (with `unverified_sample` for a preset saved before presets recorded that audio, which never binds by source id by itself: `session_sources` lists what this session holds under the preset's ids as {source, name}, and `use_sources` names the ones that are the preset's audio). A send finds its bus by name; a bus the session doesn't have is made (`created_buses`) unless an output path or a built-in route has that name (`refused_sends`); a bus send from a preset saved without bus names is left out (`skipped_sends`, its slots); a track keeps its own send in a slot left out, and a master or VCA track makes no bus",
            has_selection,
            load_preset
        ),
        cmd!(
            "track.bypass_inserts_ae",
            "Inserts A-E",
            ["Track", "Bypass Inserts"],
            Some("Shift+2"),
            "{tracks?, bypass?: bool}",
            has_selection,
            |e, p| bypass_where(e, p, |i, _| i < 5)
        ),
        cmd!(
            "track.bypass_inserts_fj",
            "Inserts F-J",
            ["Track", "Bypass Inserts"],
            Some("Shift+3"),
            "{tracks?, bypass?: bool}",
            has_selection,
            |e, p| bypass_where(e, p, |i, _| (5..10).contains(&i))
        ),
        cmd!(
            "track.bypass_eq",
            "EQ",
            ["Track", "Bypass Inserts"],
            Some("Shift+E"),
            "{tracks?, bypass?: bool} — EQ plug-ins only",
            has_selection,
            |e, p| bypass_where(e, p, |_, c| c == Some(Category::Eq))
        ),
        cmd!("track.bypass_dynamics", "Dynamics", ["Track", "Bypass Inserts"], Some("Shift+C"), "{tracks?, bypass?: bool}", has_selection, |e, p| {
            bypass_where(e, p, |_, c| c == Some(Category::Dynamics))
        }),
        cmd!("track.bypass_reverb", "Reverb", ["Track", "Bypass Inserts"], Some("Shift+V"), "{tracks?, bypass?: bool}", has_selection, |e, p| {
            bypass_where(e, p, |_, c| c == Some(Category::Reverb))
        }),
        cmd!("track.bypass_delay", "Delay", ["Track", "Bypass Inserts"], Some("Shift+D"), "{tracks?, bypass?: bool}", has_selection, |e, p| {
            bypass_where(e, p, |_, c| c == Some(Category::Delay))
        }),
        cmd!(
            "track.bypass_modulation",
            "Modulation",
            ["Track", "Bypass Inserts"],
            Some("Shift+W"),
            "{tracks?, bypass?: bool}",
            has_selection,
            |e, p| bypass_where(e, p, |_, c| c == Some(Category::Modulation))
        ),
        cmd!(
            "track.mute_sends_ae",
            "Sends A-E",
            ["Track", "Mute Sends"],
            Some("Shift+4"),
            "{tracks?, mute?: bool} (toggles when omitted)",
            has_selection,
            |e, p| mute_sends_where(e, p, 0, 5)
        ),
        cmd!(
            "track.mute_sends_fj",
            "Sends F-J",
            ["Track", "Mute Sends"],
            Some("Shift+5"),
            "{tracks?, mute?: bool} (toggles when omitted)",
            has_selection,
            |e, p| mute_sends_where(e, p, 5, 10)
        ),
        cmd!(
            "track.mute_send",
            "Mute Send",
            [],
            None,
            "{track?, slot, mute?: bool} — one send's mute (toggles when omitted)",
            has_selection,
            mute_send
        ),
        cmd!(
            "track.write_midi_rtp",
            "Write MIDI Real-Time Properties",
            ["Track"],
            None,
            "{tracks?} — writes the track's real-time properties (velocity, transpose, duration, delay) into its notes and resets them",
            has_selection,
            write_rtp
        ),
        cmd!(
            "track.trim_automation_write",
            "Write Trim Automation",
            [],
            None,
            "{tracks?, start?, end?, db} — writes a relative volume trim (dB) over a range",
            has_selection,
            trim_write
        ),
        cmd!(
            "track.coalesce_trim",
            "Coalesce Trim Automation",
            ["Track"],
            None,
            "{tracks?} — adds trim automation into the volume automation, or into the fader where that is what plays, and removes the trim; a trim that never moves goes into the fader of a track playing volume automation too, for when that is off; a VCA Master or Master keeps its trim, which the mixer does not play; refused when only those have trim, when a fader would have to follow a trim that moves, or the volume would go over 12 dB",
            has_selection,
            coalesce_trim
        ),
        cmd!(
            "track.coalesce_vca",
            "Coalesce VCA Controller Automation",
            ["Track"],
            None,
            "{tracks?} — for selected VCA masters: folds what plays on the VCA, its volume automation or its fader, into every member's volume, then resets the VCA fader; a member playing volume automation also gets the level of the VCA on its own fader, for when the automation is off, unless that level moves; automation that is off stays on the VCA; refused when a member in Off or Write would have to follow automation that moves, or a volume would go over 12 dB",
            has_tracks,
            coalesce_vca
        ),
        cmd!(
            "track.designate_target_playlist",
            "Designate as Target Playlist",
            ["Track"],
            Some("Cmd+Shift+Right"),
            "{tracks?, index?} — the active playlist (or `index`) becomes the target for Copy/Move Selection to",
            has_selection,
            designate_target
        ),
        cmd!(
            "track.show_target_playlist",
            "Show Target Playlist",
            ["Track"],
            Some("Shift+Right"),
            "{tracks?} — makes the target playlist the main playlist",
            has_selection,
            show_target
        ),
        cmd!(
            "track.toggle_recent_playlist",
            "Toggle Recent Playlist",
            ["Track"],
            Some("Ctrl+Alt+Shift+Left"),
            "{tracks?} — swaps to the previously shown playlist",
            has_selection,
            toggle_recent
        ),
    ];
    specs.extend(further_bypass_sections());
    specs
}

fn convert_aux(e: &mut Engine, p: &Value) -> Result<Value> {
    let tracks = tracks_required(e, "track.convert_aux_to_folder", p)?;
    let s = e.session_mut();
    let mut out = Vec::new();
    for t in &tracks {
        let Some(tr) = s.track(*t) else { continue };
        if tr.kind != TrackKind::Aux {
            continue;
        }
        let input = tr.mixer.input.clone();
        if let Some(tr) = s.track_mut(*t) {
            tr.kind = TrackKind::Folder;
            tr.folder_open = true;
            // Start like a new Folder: the Aux Solo Safe default does not carry over.
            tr.mixer.solo_safe = false;
        }
        let mut members = 0;
        if let Route::Bus(_) = input {
            for m in s.tracks.iter_mut().filter(|m| m.id != *t && m.mixer.output == input) {
                m.folder = Some(*t);
                members += 1;
            }
        }
        out.push(json!({"track": t, "members": members}));
    }
    if out.is_empty() {
        return Err(bad("track.convert_aux_to_folder", "select one or more aux input tracks"));
    }
    Ok(json!({"converted": out}))
}

fn extract_midi(e: &mut Engine, p: &Value) -> Result<Value> {
    let tracks = tracks_required(e, "track.extract_midi", p)?;
    let s = e.session_mut();
    let mut out = Vec::new();
    for t in &tracks {
        let Some(src) = s.track(*t).cloned() else { continue };
        if !src.kind.is_midi() {
            continue;
        }
        let midi: Vec<Clip> = src.clips().iter().filter(|c| matches!(c.content, ClipContent::Midi { .. })).cloned().collect();
        let nt = s.add_track(TrackKind::Midi, ChannelFormat::Mono, Some(&format!("{} MIDI", src.name)));
        let key_names = super::key_names::key_names_of_copy(&s.edit, *t, nt);
        s.edit.flags.extend(key_names);
        if let (Some(i), Some(ni)) = (s.track_index(*t), s.track_index(nt)) {
            let tr = s.tracks.remove(ni);
            s.tracks.insert((i + 1).min(s.tracks.len()), tr);
        }
        let mut clips = Vec::new();
        for mut c in midi {
            c.id = crate::clip_effects::id_for_copy(s, c.id);
            clips.push(c);
        }
        let n = clips.len();
        if let Some(pl) = s.track_mut(nt).and_then(Track::playlist_mut) {
            pl.clips = clips;
            pl.sort();
        }
        if let Some(tr) = s.track_mut(nt) {
            tr.color = src.color;
            tr.ticks_timebase = src.ticks_timebase;
        }
        out.push(json!({"from": t, "track": nt, "clips": n}));
    }
    if out.is_empty() {
        return Err(bad("track.extract_midi", "select a MIDI or instrument track"));
    }
    Ok(json!({"tracks": out}))
}

fn save_preset(e: &mut Engine, p: &Value) -> Result<Value> {
    let path = str_param(p, "path").filter(|x| !x.trim().is_empty()).ok_or_else(|| bad("track.save_preset", "`path` required"))?.to_string();
    super::file::refuse_replacing(e, "track.save_preset", std::path::Path::new(&path), p)?;
    let t = tracks_required(e, "track.save_preset", p)?;
    let first = *t.first().ok_or_else(|| bad("track.save_preset", "no track"))?;
    let tr = e.session().track(first).ok_or_else(|| bad("track.save_preset", "no track"))?;
    let mut incomplete = Vec::new();
    let sample = tr.instrument.as_ref().and_then(|i| i.sample).map_or(Value::Null, |id| describe_source(e, id, SAMPLE, &mut incomplete));
    // One per insert slot, null where the slot plays no source.
    let mut responses = Vec::new();
    let insert_samples: Vec<Value> = tr
        .mixer
        .inserts
        .iter()
        .map(|i| i.as_ref().and_then(|i| i.sample).map_or(Value::Null, |id| describe_source(e, id, RESPONSE, &mut responses)))
        .collect();
    let preset = json!({
        "format": PRESET_FORMAT,
        "version": 1,
        "name": tr.name,
        "kind": tr.kind.id(),
        "width": tr.format.label(),
        "color": tr.color,
        "mixer": tr.mixer,
        // Bus ids are per session, so recall finds a send's bus by its name (or makes it).
        "send_buses": tr.mixer.sends.iter().map(|send| match send.as_ref().map(|x| &x.target) {
            Some(Route::Bus(b)) => e.session().bus(*b).map(|bus| json!({"name": bus.name, "format": bus.format.label()})),
            _ => None,
        }).collect::<Vec<_>>(),
        "instrument": tr.instrument,
        "sample": sample,
        "insert_samples": insert_samples,
        "settled": soundcraft_mix::settled_flags(e.session(), first),
        "elastic": tr.elastic,
        "comments": tr.comments,
    });
    let text = serde_json::to_string_pretty(&preset).map_err(|err| EngineError::Io(err.to_string()))?;
    crate::io::write_file(&path, text.as_bytes())?;
    e.wrote_other_session(std::path::Path::new(&path));
    // The preset finds a Convolution Reverb's response only while a session has its audio, so that stays in this
    // one when a step replaces it.
    let plays: Vec<_> = e.session().track(first).into_iter().flat_map(crate::plugin_sources).collect();
    e.impulses_tried.retain(|id, _| !plays.contains(id));
    let mut notes = Vec::new();
    if !incomplete.is_empty() {
        notes.push(format!("saved without the sampler's sample, which has no audio in this session: load {} again", incomplete.join(", ")));
    }
    if !responses.is_empty() {
        notes.push(format!(
            "saved without the Convolution Reverb's impulse response, which has no audio in this session: load {} again",
            responses.join(", ")
        ));
    }
    if notes.is_empty() {
        return Ok(json!({"path": path, "track": first}));
    }
    incomplete.append(&mut responses);
    Ok(json!({"path": path, "track": first, "incomplete_samples": incomplete, "warning": notes.join("; ")}))
}

/// What a sample and an impulse response are called where a preset or the session has no name for them.
const SAMPLE: &str = "sample";
const RESPONSE: &str = "impulse response";

/// How a preset describes source `id`, which a plugin of its track plays: the sampler's sample, or the
/// impulse response of a Convolution Reverb. It is a source of this session, so the preset keeps its name and a
/// fingerprint of its audio, which another session (or this one, after a save renames the file) can
/// look up. The audio the session plays was resampled to its rate, so the preset also keeps a
/// fingerprint of the file as decoded at the file's own rate, which a session at another rate finds
/// in the same file.
/// A source whose audio this session couldn't read (its file missing when the session opened) has no
/// fingerprint: the preset keeps its name, and `incomplete` gets it too (`unnamed` where it has none).
fn describe_source(e: &Engine, id: SourceId, unnamed: &str, incomplete: &mut Vec<String>) -> Value {
    let s = e.session();
    let name = s.source(id).map(|x| x.name.clone());
    let Some(audio) = s.pool.get(id) else {
        push_new(incomplete, name.as_deref().unwrap_or(unnamed));
        return name.map_or(Value::Null, |n| json!({"name": n}));
    };
    let b = &audio.buffer;
    let mut v = json!({"name": name, "frames": b.frames(), "channels": b.channels.len(), "audio": audio_fingerprint(&b.channels, b.sample_rate)});
    if let Some((file, frames, rate)) = file_fingerprint(e, id) {
        v["file"] = json!({"audio": file, "frames": frames, "sample_rate": rate});
    }
    v
}

/// Adds `name` to `names` unless it is there: two reverbs that lack the same response name it once.
fn push_new(names: &mut Vec<String>, name: &str) {
    if !names.iter().any(|n| n == name) {
        names.push(name.to_string());
    }
}

/// The part of a preset a slot recall takes (Recall Inserts, Recall Sends).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Only {
    Inserts,
    Sends,
}

/// The `only` and `from` of `track.load_preset`: without `only`, the whole preset. A selector that
/// isn't one of the two strings is an error, never a whole-preset recall; `null` is the same as
/// leaving it out.
pub(super) fn slot_recall(p: &Value) -> Result<(Option<Only>, usize)> {
    let id = "track.load_preset";
    let only = match p.get("only") {
        None | Some(Value::Null) => None,
        Some(v) if v == "inserts" => Some(Only::Inserts),
        Some(v) if v == "sends" => Some(Only::Sends),
        Some(_) => return Err(bad(id, "`only` must be \"inserts\" or \"sends\"")),
    };
    let from = match (p.get("from").filter(|v| !v.is_null()), only) {
        (None, _) => 0,
        (Some(_), None) => return Err(bad(id, "`from` needs `only`")),
        (Some(_), Some(only)) => {
            let slots = if only == Only::Sends { SEND_SLOTS } else { INSERT_SLOTS };
            super::mix::slot_of(p, "from", slots).ok_or_else(|| bad(id, "`from` must be 0..9 or a..j"))?
        }
    };
    Ok((only, from))
}

/// Refuses a slot recall onto a track that can't have those slots.
fn takes_slots(e: &Engine, id: &str, tracks: &[TrackId], only: Option<Only>) -> Result<()> {
    for tr in tracks.iter().filter_map(|t| e.session().track(*t)) {
        match only {
            Some(Only::Inserts) if !tr.kind.is_audio_path() => return Err(bad(id, super::mix::NO_INSERTS)),
            Some(Only::Sends) if !soundcraft_mix::has_pan_and_sends(tr.kind) => return Err(bad(id, super::mix::NO_SENDS)),
            _ => {}
        }
    }
    Ok(())
}

/// Gives `tr` the preset's `mixer`, apart from the sends at `left_out`, which stay its own.
fn take_mixer(tr: &mut Track, mixer: &soundcraft_model::Mixer, left_out: &[usize]) {
    // Routing and live input state are track-specific: a preset must not replace them.
    let keep = (tr.mixer.input.clone(), tr.mixer.output.clone(), tr.mixer.vca, tr.mixer.record_arm, tr.mixer.input_monitor, tr.mixer.pan.clone());
    let own_sends = std::mem::take(&mut tr.mixer.sends);
    tr.mixer = mixer.clone();
    for &i in left_out {
        if let Some(own) = own_sends.get(i).cloned().flatten() {
            if tr.mixer.sends.len() <= i {
                tr.mixer.sends.resize(i + 1, None);
            }
            tr.mixer.sends[i] = Some(own);
        }
    }
    tr.mixer.input = keep.0;
    tr.mixer.output = keep.1;
    tr.mixer.vca = keep.2;
    tr.mixer.record_arm = keep.3;
    tr.mixer.input_monitor = keep.4;
    if tr.mixer.pan.len() != keep.5.len() {
        tr.mixer.pan = keep.5;
    }
}

/// Load persistent mixer settings while retaining destination routing and live input flags.
fn load_preset(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "track.load_preset";
    let path = str_param(p, "path").ok_or_else(|| bad(id, "`path` required"))?.to_string();
    // A basic folder has no audio path: a preset's sends, inserts and levels would do nothing there.
    let tracks = super::mix::audible_tracks(e, id, p)?;
    let (only, from) = slot_recall(p)?;
    takes_slots(e, id, &tracks, only)?;
    let text = crate::io::read_text(&path)?;
    let v: Value = serde_json::from_str(&text).map_err(|err| EngineError::Io(format!("{path}: {err}")))?;
    if v.get("format").and_then(Value::as_str) != Some(PRESET_FORMAT) {
        return Err(EngineError::Io(format!("{path}: not a SoundCraft track preset")));
    }
    let mut mixer: soundcraft_model::Mixer =
        serde_json::from_value(v.get("mixer").cloned().unwrap_or(Value::Null)).map_err(|err| EngineError::Io(format!("{path}: {err}")))?;
    mixer.sanitize();
    // An explicit null is a track with no instrument; anything else must read as one, or nothing changes.
    let mut instrument: Option<Insert> = match v.get("instrument") {
        None | Some(Value::Null) => None,
        Some(x) => Some(serde_json::from_value(x.clone()).map_err(|err| EngineError::Io(format!("{path}: instrument: {err}")))?),
    };
    // A preset from a track that hosts an instrument gives its instrument. Its lack of one clears
    // only a MIDI track's, from a MIDI track's preset: every MIDI preset saved before MIDI tracks
    // could hold an instrument has none, and an instrument track keeps its own unless the preset
    // gives another (as before), so loading such a preset for its mix doesn't silence it.
    let kind = v.get("kind").and_then(Value::as_str);
    let gives = instrument.is_some();
    let clears = !gives && kind == Some("midi");
    let takes_from = move |k: TrackKind| match k {
        TrackKind::Instrument => gives,
        TrackKind::Midi => gives || clears,
        _ => false,
    };
    // The sampler's sample was a source of the session that saved the preset: find the same audio
    // here, or play nothing and say so, rather than whatever source holds that id or file name here.
    // Only a destination that takes the instrument (an instrument or MIDI track) can be missing it.
    // Recall Inserts and Recall Sends leave the instrument alone.
    let taken = only.is_none() && tracks.iter().any(|t| e.session().track(*t).is_some_and(|tr| takes_from(tr.kind)));
    let mut missing = Vec::new();
    // A preset saved before presets described their sample (no `sample` key) has only the source
    // id the saving session gave it. That id says nothing about the audio: another session, or
    // this one after its sources changed, can hold other audio under it. So such a preset's
    // sampler loads empty and the result says why, and the sample is loaded again on purpose
    // rather than guessed from the id. `session_sources` offers what this session has under the
    // preset's ids by name, and only an id the caller confirms in `use_sources` is bound.
    let confirmed: Vec<SourceId> = match p.get("use_sources") {
        None | Some(Value::Null) => Vec::new(),
        Some(ids) => serde_json::from_value(ids.clone()).map_err(|_| bad(id, "`use_sources` is a list of source ids"))?,
    };
    let mut offered = Vec::new();
    let mut unverified = false;
    if let Some(ins) = instrument.as_mut().filter(|i| taken && i.sample.is_some()) {
        if v.get("sample").is_some() {
            rebind(e, ins, v.get("sample"), SAMPLE, &mut missing);
        } else {
            unverified = rebind_confirmed(e, ins, &confirmed, SAMPLE, &mut missing, &mut offered);
        }
    }
    // The same for the impulse response of each reverb in the insert slots, which every destination takes, except
    // Recall Sends; Recall Inserts takes only those that land on a slot.
    let landing = if only == Some(Only::Sends) { 0 } else { INSERT_SLOTS.saturating_sub(from) };
    let described = v.get("insert_samples");
    let mut responses = Vec::new();
    let mut unverified_response = false;
    for (slot, ins) in mixer.inserts.iter_mut().enumerate().take(landing) {
        if let Some(ins) = ins.as_mut().filter(|i| i.sample.is_some()) {
            if described.is_some() {
                rebind(e, ins, described.and_then(|x| x.get(slot)), RESPONSE, &mut responses);
            } else {
                unverified_response |= rebind_confirmed(e, ins, &confirmed, RESPONSE, &mut responses, &mut offered);
            }
        }
    }
    // Each plugin slot the preset gives other contents (another plugin, settings or state): its
    // live instance must take them, as for any plugin given to a slot on purpose.
    let mut replaced = Vec::new();
    // The send slots the preset empties or gives a send to another destination: that is another send.
    let mut emptied_sends = Vec::new();
    let s = e.session_mut();
    // What the plugins' states hold, as the session that saved the preset noted it: no other flag comes from a file.
    let settled = v.get("settled").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str);
    s.edit.flags.extend(settled.filter(|f| f.starts_with(soundcraft_mix::SETTLED_FLAG)).map(str::to_string));
    // Buses are for the destinations that have sends: a master fader or a VCA has none, so a preset
    // recalled onto only those drops its bus sends without making a bus. Recall Inserts leaves the sends, and their
    // buses, alone.
    let sends = tracks.iter().any(|t| s.track(*t).is_some_and(|tr| soundcraft_mix::has_pan_and_sends(tr.kind)));
    let matched = if only == Some(Only::Inserts) {
        SendBuses::default()
    } else if sends {
        match_send_buses(&mut mixer, v.get("send_buses"), s, from)
    } else {
        for slot in mixer.sends.iter_mut().filter(|x| x.as_ref().is_some_and(|x| matches!(x.target, Route::Bus(_)))) {
            *slot = None;
        }
        SendBuses::default()
    };
    for t in &tracks {
        if let Some(tr) = s.track_mut(*t) {
            // Recall Inserts / Recall Sends, as in Pro Tools: the preset's slot A lands on `from`, B
            // on the next, and so on. An empty preset slot leaves the track's slot alone; whatever
            // would land past slot J is dropped.
            match only {
                Some(Only::Inserts) => {
                    replaced.extend(recall_inserts(tr, &mixer.inserts, from).into_iter().map(|i| (*t, i)));
                    continue;
                }
                Some(Only::Sends) => {
                    emptied_sends.extend(recall_sends(tr, &mixer.sends, from).into_iter().map(|i| (*t, i)));
                    continue;
                }
                None => {}
            }
            let slots = tr.mixer.inserts.len().max(mixer.inserts.len());
            let at = |m: &soundcraft_model::Mixer, i: usize| m.inserts.get(i).cloned().flatten();
            replaced.extend((0..slots).filter(|&i| at(&tr.mixer, i) != at(&mixer, i)).map(|i| (*t, i)));
            // What the preset takes out of a slot takes its automation along, as when it is removed or replaced there.
            for i in 0..slots {
                if at(&tr.mixer, i).is_some_and(|old| at(&mixer, i).is_none_or(|new| new.plugin != old.plugin)) {
                    super::mix::empty_insert_slot(tr, i);
                }
            }
            // A send the preset left out (`SendBuses::left_out`) is not one it empties: the track keeps its own.
            for i in (0..tr.mixer.sends.len()).filter(|i| !matched.left_out.contains(i)) {
                if !same_send(tr, i, mixer.sends.get(i).and_then(Option::as_ref)) && super::mix::empty_send_slot(tr, i) {
                    emptied_sends.push((*t, i));
                }
            }
            take_mixer(tr, &mixer, &matched.left_out);
            // Instrument and MIDI tracks both play `Track::instrument` from their notes.
            if takes_from(tr.kind) {
                if tr.instrument != instrument {
                    replaced.push((*t, soundcraft_mix::INSTRUMENT_SLOT));
                }
                super::instrument::fill_slot(tr, instrument.clone());
            }
        }
    }
    for (t, slot) in replaced {
        e.replace_plugin_state(t, slot);
    }
    for (t, slot) in emptied_sends {
        e.replace_send(t, slot);
    }
    let mut notes = Vec::new();
    if unverified {
        notes.push("this preset was saved before presets recorded their sample, so the Sampler loads without it: load the sample again".to_string());
    } else if !missing.is_empty() {
        notes.push(format!("the sampler's sample isn't in this session: load {} again", missing.join(", ")));
    }
    if unverified_response {
        notes.push(
            "this preset was saved before presets recorded impulse responses, so the Convolution Reverb loads without one: load the response again"
                .to_string(),
        );
    } else if !responses.is_empty() {
        notes.push(format!("the Convolution Reverb's impulse response isn't in this session: load {} again", responses.join(", ")));
    }
    let mut out = json!({"tracks": tracks, "created_buses": matched.created, "skipped_sends": matched.skipped, "refused_sends": matched.refused});
    if notes.is_empty() {
        return Ok(out);
    }
    missing.append(&mut responses);
    out["missing_samples"] = json!(missing);
    out["warning"] = json!(notes.join("; "));
    if unverified || unverified_response {
        out["unverified_sample"] = json!(true);
    }
    if !offered.is_empty() {
        let name = |id: SourceId| e.session().source(id).map(|x| x.name.clone());
        out["session_sources"] = offered.iter().map(|id| json!({"source": id.0, "name": name(*id)})).collect();
    }
    Ok(out)
}

/// What [`match_send_buses`] did with a preset's bus sends.
#[derive(Default)]
struct SendBuses {
    /// The buses it made, by name.
    created: Vec<String>,
    /// The slots (a, b, ...) it left out because the preset names no bus for the send.
    skipped: Vec<String>,
    /// The sends it left out because their bus can't be made here: `{slot, bus, reason}` each.
    refused: Vec<Value>,
    /// The indexes of the slots in both lists: a track keeps its own send there.
    left_out: Vec<usize>,
}

/// Points the preset's bus sends at this session's buses of the names it saved (`send_buses`, one
/// `{name, format}` per send slot): the bus of exactly that name, else one that differs only in case
/// or in the spaces around it. As in Pro Tools, a bus the session doesn't have is made, in the saved
/// format (stereo if unknown), unless routing couldn't tell it from a built-in route or an output
/// path of that name. A bus send without a name (older presets, or a send whose bus was gone when
/// saved) and one whose bus can't be made is dropped from `mixer` and its slot listed as left out.
/// Preset slot `i` lands on the track's slot `i + from` (Recall Sends), which is the letter it is
/// listed by; a send that would land past the last slot is dropped by the recall, so its bus isn't made.
fn match_send_buses(mixer: &mut soundcraft_model::Mixer, saved: Option<&Value>, s: &mut Session, from: usize) -> SendBuses {
    let mut out = SendBuses::default();
    // `Mixer::sanitize` has capped the sends at 10 slots, a..j.
    let landing = SEND_SLOTS.saturating_sub(from);
    for ((i, slot), letter) in mixer.sends.iter_mut().enumerate().take(landing).zip(('a'..).skip(from)) {
        let Some(send) = slot.as_mut().filter(|x| matches!(x.target, Route::Bus(_))) else { continue };
        let bus = saved.and_then(|b| b.get(i));
        let Some(name) = bus.and_then(|b| b.get("name")).and_then(Value::as_str).filter(|n| !n.trim().is_empty()) else {
            *slot = None;
            out.skipped.push(letter.to_string());
            out.left_out.push(i);
            continue;
        };
        // The exact name first: a bus name keeps its spaces, and a loaded session can hold buses that differ only in case.
        let found = s.busses.iter().find(|b| b.name == name).or_else(|| s.bus_by_name(name)).or_else(|| s.bus_by_name(name.trim())).map(|b| b.id);
        let id = match found {
            Some(id) => id,
            None => {
                let name = name.trim();
                // One name can't be a bus and a built-in route or an output path (`mix.new_bus`).
                let reason = if super::track::built_in_route(name).is_some() {
                    Some("the name is reserved for a built-in route")
                } else if s.outputs.iter().any(|path| path.name.eq_ignore_ascii_case(name)) {
                    Some("an output path has that name")
                } else {
                    None
                };
                if let Some(reason) = reason {
                    *slot = None;
                    out.refused.push(json!({"slot": letter.to_string(), "bus": name, "reason": reason}));
                    out.left_out.push(i);
                    continue;
                }
                out.created.push(name.to_string());
                let format =
                    bus.and_then(|b| b.get("format")).and_then(Value::as_str).and_then(ChannelFormat::from_id).unwrap_or(ChannelFormat::Stereo);
                s.add_bus(name, format)
            }
        };
        send.target = Route::Bus(id);
    }
    out
}

/// Points `ins`, a preset's plugin that plays a source of the session it was saved in, at the source
/// here with the audio `saved` describes ([`describe_source`]). Without one it plays nothing, and
/// `missing` gets the name (`unnamed` where the preset has none). A plugin plays from memory: audio
/// the session streams from its file is loaded whole, as opening a session does for its plugins.
fn rebind(e: &mut Engine, ins: &mut Insert, saved: Option<&Value>, unnamed: &str, missing: &mut Vec<String>) {
    let found = saved.and_then(|x| find_source(e, x));
    if found.is_none() {
        push_new(missing, saved.and_then(|x| x.get("name")).and_then(Value::as_str).unwrap_or(unnamed));
    }
    bind(e, ins, found);
}

/// [`rebind`] for a preset that has only the source id of the session it was saved in. `ins` plays the
/// source this session has under that id when `confirmed` has it; if its audio can't be read, it plays
/// nothing and `missing` gets the source's name. Otherwise it plays nothing, `missing` gets `unnamed`,
/// `offered` gets the id if this session has audio under it, and `true` is returned: still unverified.
fn rebind_confirmed(
    e: &mut Engine,
    ins: &mut Insert,
    confirmed: &[SourceId],
    unnamed: &str,
    missing: &mut Vec<String>,
    offered: &mut Vec<SourceId>,
) -> bool {
    let here = ins.sample.filter(|id| e.session().source(*id).is_some() && e.session().pool.get(*id).is_some());
    let chosen = here.filter(|id| confirmed.contains(id));
    let found = chosen.and_then(|id| Some((id, soundcraft_mix::whole(e.session().pool.get(id)?).ok()?)));
    if found.is_none() {
        let name = chosen.and_then(|id| e.session().source(id)).map_or(unnamed, |x| x.name.as_str());
        push_new(missing, name);
    }
    if chosen.is_none() {
        offered.extend(here.filter(|id| !offered.contains(id)));
    }
    bind(e, ins, found);
    chosen.is_none()
}

/// Has `ins` play `found`, a source with its audio in memory, or nothing.
fn bind(e: &mut Engine, ins: &mut Insert, found: Option<FoundAudio>) {
    ins.sample = found.as_ref().map(|(id, _)| *id);
    if let Some((id, audio)) = found {
        // What is known of the file goes with the audio, so the next preset doesn't read it again.
        // Streamed audio is at its file's own rate, so what was just read says it.
        let streamed = e.session().pool.get(id).is_some_and(|a| soundcraft_mix::streamed(a).is_some());
        let file = if streamed { Some(file_identity(&audio.buffer.channels, audio.buffer.sample_rate)) } else { known_file_audio(e, id) };
        e.session_mut().pool.insert(id, audio);
        if let Some(file) = file {
            remember_file_audio(e, id, file);
        }
    }
}

/// A source of the session, with its audio in memory.
type FoundAudio = (SourceId, std::sync::Arc<soundcraft_model::SourceAudio>);

/// The source in `e`'s session with the audio `saved` describes ([`describe_source`]).
fn find_source(e: &Engine, saved: &Value) -> Option<FoundAudio> {
    let size = |v: &Value, k: &str| v.get(k).and_then(Value::as_u64);
    let channels = usize::try_from(size(saved, "channels")?).ok()?;
    let frames = usize::try_from(size(saved, "frames")?).ok()?;
    let want = saved.get("audio").and_then(Value::as_str)?;
    // Not the same samples at this session's rate: the same file, decoded at its own rate.
    find_audio(e, want, frames, channels).or_else(|| {
        let file = saved.get("file")?;
        let rate = u32::try_from(size(file, "sample_rate")?).ok()?;
        find_file_audio(e, file.get("audio").and_then(Value::as_str)?, size(file, "frames")?, rate, channels)
    })
}

/// A fingerprint of decoded audio, the same in any session that holds the same samples: its rate,
/// channel count, length and every sample (FNV-1a, 64-bit, as hex).
fn audio_fingerprint(channels: &[Vec<f32>], sample_rate: u32) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut eat = |bytes: &[u8]| {
        for b in bytes {
            h = (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3);
        }
    };
    eat(&sample_rate.to_le_bytes());
    eat(&(channels.len() as u64).to_le_bytes());
    for ch in channels {
        eat(&(ch.len() as u64).to_le_bytes());
        for x in ch {
            eat(&x.to_bits().to_le_bytes());
        }
    }
    format!("{h:016x}")
}

/// The sources in `s` with audio of `channels` channels and a length in frames that `fits`: those in
/// memory first, then those the session streams, whose file has to be read to know their samples.
fn sources_of_size(s: &Session, channels: usize, fits: impl Fn(usize) -> bool) -> Vec<(SourceId, &std::sync::Arc<soundcraft_model::SourceAudio>)> {
    let audio = s.sources.iter().filter_map(|x| Some((x.id, s.pool.get(x.id)?)));
    let mut found: Vec<_> = audio.filter(|(_, a)| a.buffer.channels.len() == channels && fits(soundcraft_mix::source_frames(a))).collect();
    found.sort_by_key(|(_, a)| soundcraft_mix::streamed(a).is_some());
    found
}

/// The source in `e`'s session whose audio, as the session plays it, has fingerprint `want`. Only audio of
/// the same length and channel count is fingerprinted, so a long session isn't read through.
fn find_audio(e: &Engine, want: &str, frames: usize, channels: usize) -> Option<FoundAudio> {
    sources_of_size(e.session(), channels, |n| n == frames).into_iter().find_map(|(id, a)| whole_if(e, id, a, want))
}

/// `a`, source `id`'s audio, in memory if it has fingerprint `want`. Audio the session streams is read for it, and
/// read again only when it is the one: its fingerprint is kept (`Engine::streamed_audio`).
fn whole_if(e: &Engine, id: SourceId, a: &std::sync::Arc<soundcraft_model::SourceAudio>, want: &str) -> Option<FoundAudio> {
    let streamed = soundcraft_mix::streamed(a).is_some();
    if streamed && e.streamed_audio.borrow().get(&id).and_then(|k| k.of(a)).is_some_and(|k| k != want) {
        return None;
    }
    let all = soundcraft_mix::whole(a).ok()?;
    let got = audio_fingerprint(&all.buffer.channels, all.buffer.sample_rate);
    let found = got == want;
    if streamed {
        e.streamed_audio.borrow_mut().insert(id, Known::new(a, got));
    }
    found.then_some((id, all))
}

/// Something found out about a source's audio, which stands only while the pool still holds that
/// same audio. The weak reference keeps the audio from being changed in place or its memory reused,
/// and doesn't keep the samples alive.
pub(crate) struct Known<T> {
    played: std::sync::Weak<soundcraft_model::SourceAudio>,
    what: T,
}

impl<T> Known<T> {
    fn new(audio: &std::sync::Arc<soundcraft_model::SourceAudio>, what: T) -> Known<T> {
        Known { played: std::sync::Arc::downgrade(audio), what }
    }

    /// What is known, if it is about `audio`.
    fn of(&self, audio: &std::sync::Arc<soundcraft_model::SourceAudio>) -> Option<&T> {
        std::ptr::eq(self.played.as_ptr(), std::sync::Arc::as_ptr(audio)).then_some(&self.what)
    }
}

/// A source's file as decoded at the file's own rate ([`file_fingerprint`]), kept in
/// `Engine::file_audio` for the audio the session plays from it: the fingerprint, length in frames
/// and rate.
pub(crate) type FileAudio = Known<(String, u64, u32)>;

/// The identity [`file_fingerprint`] gives a file that decodes, at its own rate `rate`, to `channels`.
pub(crate) fn file_identity(channels: &[Vec<f32>], rate: u32) -> (String, u64, u32) {
    (audio_fingerprint(channels, rate), channels.first().map_or(0, Vec::len) as u64, rate)
}

/// Keeps `identity` ([`file_identity`]) for source `id`'s file: that of the audio a sampler decoded
/// from it before resampling it to the session's rate into the pool, as the pool holds it now. A
/// preset saved later needs no second decode of the file. What was kept for audio that Undo can
/// still bring back stays.
pub(crate) fn remember_file_audio(e: &Engine, id: soundcraft_model::SourceId, identity: (String, u64, u32)) {
    let Some(played) = e.session().pool.get(id) else { return };
    let mut kept = e.file_audio.borrow_mut();
    let kept = kept.entry(id).or_default();
    kept.retain(|k| k.played.strong_count() > 0 && k.of(played).is_none());
    kept.push(Known::new(played, identity));
}

/// The identity kept for source `id`'s file, if it is about the audio the pool holds now.
fn known_file_audio(e: &Engine, id: soundcraft_model::SourceId) -> Option<(String, u64, u32)> {
    let played = e.session().pool.get(id)?;
    e.file_audio.borrow().get(&id)?.iter().find_map(|k| k.of(played)).cloned()
}

/// A fingerprint of the audio in source `id`'s file, decoded at the file's own rate and not
/// resampled, so the same file gives the same one in a session at any rate; with that audio's
/// length in frames and its rate. None where the file can't be read or decoded, or no longer holds
/// the audio the session plays from it: the file may have been edited outside SoundCraft since the
/// session loaded it, so it counts only while it still decodes, at the session's rate, to exactly
/// the samples in the pool. Found once for the audio in the pool (or kept when a sampler loaded
/// it, [`remember_file_audio`]) and kept for that audio, so saving and loading presets doesn't
/// decode the file each time, and the file edited later doesn't change what that audio was.
fn file_fingerprint(e: &Engine, id: soundcraft_model::SourceId) -> Option<(String, u64, u32)> {
    if let Some(known) = known_file_audio(e, id) {
        return Some(known);
    }
    let found = read_file_fingerprint(e, id)?;
    remember_file_audio(e, id, found.clone());
    Some(found)
}

/// [`file_fingerprint`], reading and decoding the file.
fn read_file_fingerprint(e: &Engine, id: soundcraft_model::SourceId) -> Option<(String, u64, u32)> {
    let s = e.session();
    let src = s.sources.iter().find(|x| x.id == id)?;
    let audio = s.pool.get(id)?;
    let path = match e.path.as_deref() {
        Some(session) => crate::io::stored_path(&src.path, std::path::Path::new(session)).ok()?,
        // (a backup has no file to save to, but its audio is in the original's folder)
        None => match &s.folder {
            Some(folder) => crate::io::stored_path(&src.path, &folder.join("Session.scraft")).ok()?,
            None => Some(std::path::PathBuf::from(&src.path)).filter(|p| p.is_absolute())?,
        },
    };
    let bytes = crate::io::read_file(&path).ok()?;
    let ext = path.extension().and_then(std::ffi::OsStr::to_str).map(str::to_ascii_lowercase);
    let (_, buf) = craft_audio::decode(&bytes, ext.as_deref()).ok()?;
    let frames = buf.frames() as u64;
    let at = s.sample_rate.hz();
    if buf.channels.len() != audio.buffer.channels.len() || !same_length(frames, buf.sample_rate, soundcraft_mix::source_frames(audio) as u64, at) {
        return None;
    }
    let audio = soundcraft_mix::whole(audio).ok()?;
    let played = &audio.buffer.channels;
    // Converted to the session's rate the way loading it was: `io::at_rate` at any quality (the setting may
    // have changed since), or for a Convolution Reverb's impulse response `io::response_at_rate`.
    let still = if buf.sample_rate != at && buf.sample_rate > 0 {
        crate::SrcQuality::ALL
            .into_iter()
            .any(|q| same_samples(&soundcraft_dsp::offline::resample_with(&buf.channels, buf.sample_rate, at, q), played))
            || same_samples(&soundcraft_dsp::offline::resample_response(&buf.channels, buf.sample_rate, at), played)
    } else {
        same_samples(&buf.channels, played)
    };
    still.then(|| file_identity(&buf.channels, buf.sample_rate))
}

/// Whether `a` and `b` hold the same samples, bit for bit.
fn same_samples(a: &[Vec<f32>], b: &[Vec<f32>]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.len() == y.len() && x.iter().zip(y).all(|(p, q)| p.to_bits() == q.to_bits()))
}

/// Whether `frames` at `rate` last as long as `at` frames at `at_rate`, to within the two frames
/// resampling may add or drop.
fn same_length(frames: u64, rate: u32, at: u64, at_rate: u32) -> bool {
    rate > 0 && (u128::from(frames) * u128::from(at_rate)).abs_diff(u128::from(at) * u128::from(rate)) <= 2 * u128::from(rate)
}

/// The source in `e`'s session whose file holds audio with fingerprint `want` at its own rate
/// ([`file_fingerprint`]). Only sources as long as that audio and with its channel count have their
/// file read. One the session streams, which it does only at the file's own rate, is read here, once:
/// its file may have been written again since it was last read, and what is compared is what will play.
fn find_file_audio(e: &Engine, want: &str, frames: u64, rate: u32, channels: usize) -> Option<FoundAudio> {
    let s = e.session();
    let at_rate = s.sample_rate.hz();
    sources_of_size(s, channels, |n| same_length(frames, rate, n as u64, at_rate)).into_iter().find_map(|(id, a)| {
        if soundcraft_mix::streamed(a).is_some() {
            return whole_if(e, id, a, want);
        }
        (file_fingerprint(e, id)?.0 == want).then_some(())?;
        Some((id, soundcraft_mix::whole(a).ok()?))
    })
}

/// Whether `new` is the send already in the slot: one to the same destination, whatever its level.
fn same_send(tr: &Track, slot: usize, new: Option<&soundcraft_model::SendSlot>) -> bool {
    tr.mixer.sends.get(slot).and_then(Option::as_ref).map(|s| &s.target) == new.map(|s| &s.target)
}

/// Puts a preset's inserts on `tr` from slot `from` on, and returns the slots that got other contents. What
/// another plugin replaces takes its automation along, as when it is replaced there by hand.
fn recall_inserts(tr: &mut Track, preset: &[Option<Insert>], from: usize) -> Vec<usize> {
    let mut changed = Vec::new();
    for (slot, new) in (from..tr.mixer.inserts.len()).zip(preset) {
        let Some(new) = new else { continue };
        let old = tr.mixer.inserts.get(slot).and_then(Option::as_ref);
        if old == Some(new) {
            continue;
        }
        if old.is_some_and(|old| old.plugin != new.plugin) {
            super::mix::empty_insert_slot(tr, slot);
        }
        if let Some(x) = tr.mixer.inserts.get_mut(slot) {
            *x = Some(new.clone());
            changed.push(slot);
        }
    }
    changed
}

/// Puts a preset's sends on `tr` from slot `from` on, and returns the slots whose send went, with its automation,
/// for one to another destination.
fn recall_sends(tr: &mut Track, preset: &[Option<soundcraft_model::SendSlot>], from: usize) -> Vec<usize> {
    let mut changed = Vec::new();
    for (slot, new) in (from..tr.mixer.sends.len()).zip(preset) {
        let Some(new) = new else { continue };
        if !same_send(tr, slot, Some(new)) && super::mix::empty_send_slot(tr, slot) {
            changed.push(slot);
        }
        if let Some(x) = tr.mixer.sends.get_mut(slot) {
            *x = Some(new.clone());
        }
    }
    changed
}

fn bypass_where(e: &mut Engine, p: &Value, pick: fn(usize, Option<Category>) -> bool) -> Result<Value> {
    let tracks = tracks_required(e, "track.bypass_inserts", p)?;
    let s = e.session_mut();
    let hits = |tr: &Track| -> Vec<usize> {
        tr.mixer
            .inserts
            .iter()
            .enumerate()
            .filter_map(|(i, x)| x.as_ref().map(|ins| (i, ins)))
            .filter(|(i, ins)| pick(*i, soundcraft_dsp::plugin_info(&ins.plugin).map(|info| info.category)))
            .map(|(i, _)| i)
            .collect()
    };
    let all_bypassed = tracks
        .iter()
        .filter_map(|t| s.track(*t))
        .all(|tr| hits(tr).iter().all(|i| tr.mixer.inserts.get(*i).and_then(Option::as_ref).is_some_and(|x| x.bypass)));
    let target = p.get("bypass").and_then(Value::as_bool).unwrap_or(!all_bypassed);
    let mut n = 0;
    for t in &tracks {
        let Some(tr) = s.track_mut(*t) else { continue };
        for i in hits(tr) {
            if let Some(Some(ins)) = tr.mixer.inserts.get_mut(i) {
                ins.bypass = target;
                n += 1;
            }
        }
    }
    Ok(json!({"bypass": target, "inserts": n}))
}

pub(super) fn mute_sends_where(e: &mut Engine, p: &Value, from: usize, to: usize) -> Result<Value> {
    let tracks = tracks_required(e, "track.mute_sends", p)?;
    let s = e.session_mut();
    let all_muted = tracks.iter().filter_map(|t| s.track(*t)).all(|tr| tr.mixer.sends.iter().skip(from).take(to - from).flatten().all(|x| x.mute));
    let target = p.get("mute").and_then(Value::as_bool).unwrap_or(!all_muted);
    let mut n = 0;
    for t in &tracks {
        if let Some(tr) = s.track_mut(*t) {
            for snd in tr.mixer.sends.iter_mut().skip(from).take(to - from).flatten() {
                snd.mute = target;
                n += 1;
            }
        }
    }
    Ok(json!({"mute": target, "sends": n}))
}

fn mute_send(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "track.mute_send";
    let slot = super::mix::slot_of(p, "slot", SEND_SLOTS).ok_or_else(|| super::mix::slot_error(id, SEND_SLOTS))?;
    // A present `mute` must be a bool: a malformed one is an error, never a silent toggle. Absent
    // (or null) toggles, like the sibling send commands.
    let mute = match p.get("mute") {
        None | Some(Value::Null) => None,
        Some(Value::Bool(b)) => Some(*b),
        Some(_) => return Err(bad(id, "`mute` must be a bool")),
    };
    let t = tracks_required(e, id, p)?.first().copied().ok_or_else(|| bad(id, "no track"))?;
    let s = e.session_mut();
    let snd = s.track_mut(t).and_then(|tr| tr.mixer.sends.get_mut(slot)).and_then(Option::as_mut).ok_or_else(|| bad(id, "empty send slot"))?;
    snd.mute = mute.unwrap_or(!snd.mute);
    Ok(json!({"track": t, "slot": slot, "mute": snd.mute}))
}

/// Real-time properties for a track (stored by Event › MIDI Real-Time Properties).
pub struct Rtp {
    pub velocity: i64,
    pub transpose: i64,
    pub duration_pct: f64,
    pub delay_ticks: i64,
}

pub fn rtp_of(s: &Session, t: TrackId) -> Rtp {
    let v = |name: &str, d: f64| s.edit.value(&track_key("rtp", t, name), d);
    Rtp {
        velocity: v("velocity", 0.0).clamp(-127.0, 127.0) as i64,
        transpose: v("transpose", 0.0).clamp(-127.0, 127.0) as i64,
        duration_pct: v("duration", 100.0).clamp(1.0, 1000.0),
        delay_ticks: v("delay", 0.0).clamp(-1e7, 1e7) as i64,
    }
}

fn write_rtp(e: &mut Engine, p: &Value) -> Result<Value> {
    let tracks = tracks_required(e, "track.write_midi_rtp", p)?;
    let s = e.session_mut();
    let mut notes = 0;
    // The clips as they were and as they are written, for what Step Swing remembers of their notes.
    let mut written = Vec::new();
    for t in &tracks {
        let r = rtp_of(s, *t);
        let Some(tr) = s.track_mut(*t) else { continue };
        let transposed = |key: u8| (i64::from(key) + r.transpose).clamp(0, 127) as u8;
        // The settings are the track's: they go away for all its playlists, so all get them written.
        for c in tr.playlists.iter_mut().flat_map(|pl| &mut pl.clips) {
            let ClipContent::Midi { sequence } = &mut c.content else { continue };
            let was = (sequence.notes.clone(), sequence.ctrls.clone());
            for n in &mut sequence.notes {
                n.velocity = (i64::from(n.velocity) + r.velocity).clamp(1, 127) as u8;
                n.pitch = transposed(n.pitch);
                // Cut off, not rounded, as the note was played.
                n.length = ((n.length as f64 * (r.duration_pct / 100.0)) as i64).max(1);
                n.start = n.start.saturating_add(r.delay_ticks).max(0);
                notes += 1;
            }
            for c in &mut sequence.ctrls {
                if let CtrlKind::PolyPressure(key) = &mut c.kind {
                    *key = transposed(*key);
                }
                // Playback delays controller events too, but ignores those before tick 0 (hidden by a start trim).
                if c.tick >= 0 {
                    c.tick = c.tick.saturating_add(r.delay_ticks).max(0);
                }
            }
            written.push((c.id, was, (sequence.notes.clone(), sequence.ctrls.clone())));
            super::midi::sort_tracked(sequence);
        }
        let pre = format!("rtp.{}.", t.0);
        s.edit.values.retain(|k, _| !k.starts_with(&pre));
    }
    for (id, was, now) in written {
        crate::clip_effects::follow_swing(s, id, (&was.0, &now.0), (&was.1, &now.1));
    }
    Ok(json!({"notes": notes}))
}

fn trim_write(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "track.trim_automation_write";
    let tracks = tracks_required(e, id, p)?;
    let r = range_param(e, id, p)?;
    if r.is_empty() {
        return Err(bad(id, "the selection is empty"));
    }
    let db = p.get("db").and_then(Value::as_f64).filter(|v| v.is_finite()).ok_or_else(|| bad(id, "`db` required"))?.clamp(-144.0, 24.0) as f32;
    let s = e.session_mut();
    for t in &tracks {
        if let Some(tr) = s.track_mut(*t) {
            tr.lane_mut(&trim_param()).write_range(r.start, r.end, db, 0.0);
        }
    }
    Ok(json!({"db": db}))
}

/// Whether playback follows the track's volume automation. In Off and Write it plays the fader.
fn reads_volume(t: &Track) -> bool {
    !matches!(t.mixer.automation_mode, AutomationMode::Off | AutomationMode::Write)
}

/// Whether `offset` can be added to the track's volume with nothing changing in what is heard: a fader that plays can't
/// follow one that moves.
fn can_take(tr: &Track, offset: &AutomationLane) -> bool {
    reads_volume(tr) || is_flat(offset)
}

/// Whether the lane stays at one level.
fn is_flat(lane: &AutomationLane) -> bool {
    lane.points.windows(2).all(|p| p[0].value == p[1].value)
}

/// The part of a trim or a VCA's automation that a fader that isn't playing takes: all of one that never moves, none of
/// one that does.
fn flat_level(lane: &AutomationLane) -> f32 {
    lane.points.first().filter(|_| is_flat(lane)).map_or(0.0, |p| p.value)
}

/// What [`add_to_volume`] adds to the fader. A fader that plays takes what is heard now. One that volume automation
/// overrides takes `standing`, for when the automation is off: the level of a VCA's fader that plays,
/// or of a trim or VCA automation that never moves.
fn fader_gain(tr: &Track, offset: &AutomationLane, standing: f32) -> f32 {
    let automated = !offset.points.is_empty() || tr.lane(&AutoParam::Volume).is_some_and(|l| !l.points.is_empty());
    let heard = offset.points.first().map_or(standing, |p| p.value);
    if reads_volume(tr) && automated { standing } else { heard }
}

/// The most a fader or a point of volume automation holds, in dB. The mixer adds the fader, the trim and the VCA before it
/// stops at this level, so one that would go higher can't hold what is heard.
fn volume_top() -> f32 {
    AutoParam::Volume.range().1
}

/// Whether the track's volume with `offset` added stays within what its fader and automation can hold, also the ones
/// that don't play now. `lowered`: something else turns the track down, so a fader over the top is heard.
fn has_room(tr: &Track, offset: &AutomationLane, standing: f32, lowered: bool) -> bool {
    let fader = tr.mixer.volume_db;
    let vol = tr.lane(&AutoParam::Volume).filter(|l| !l.points.is_empty());
    let points = offset.points.iter().chain(vol.iter().flat_map(|l| &l.points));
    !(lowered && fader + fader_gain(tr, offset, standing) > volume_top())
        && points.map(|p| vol.map_or(fader, |l| l.value_at(p.at, fader)) + offset.value_at(p.at, standing)).all(|level| level <= volume_top())
}

/// Whether the lane turns anything down.
fn lowers(lane: &AutomationLane) -> bool {
    lane.points.iter().any(|p| p.value < 0.0)
}

fn no_room(t: &Track, what: &str) -> String {
    format!("with {what} `{}` would go over {} dB, the most its volume can hold: turn it down first", t.name, volume_top())
}

/// Whether the mixer plays the track's trim automation. On a VCA Master or a Master it doesn't, so there it would be
/// heard for the first time in the fader or the volume automation.
fn plays_trim(t: &Track) -> bool {
    !matches!(t.kind, TrackKind::Vca | TrackKind::Master)
}

/// The breakpoints of a volume curve, as volume automation holds them. Where the curve goes below the lowest level, a
/// breakpoint is added at the crossing, so that the part above it keeps its level.
fn volume_points(curve: &[(Samples, f32)]) -> Vec<AutomationPoint> {
    let (floor, top, _) = AutoParam::Volume.range();
    let mut out = Vec::with_capacity(curve.len());
    let mut last: Option<(Samples, f32)> = None;
    for &(at, value) in curve {
        if let Some((from, was)) = last
            && (was - floor) * (value - floor) < 0.0
        {
            let span = (i128::from(at) - i128::from(from)) as f64;
            let (was, rise) = (f64::from(was), f64::from(value) - f64::from(was));
            let cross = (f64::from(floor) - was) / rise * span;
            // The first sample above the floor on the way up, the last one on the way down.
            let off = if rise > 0.0 { cross.ceil() } else { cross.floor() };
            if off > 0.0
                && off < span
                && let Ok(at) = Samples::try_from(i128::from(from) + off as i128)
            {
                out.push(AutomationPoint { at, value: ((was + rise * off / span) as f32).clamp(floor, top) });
            }
        }
        out.push(AutomationPoint { at, value: value.max(floor).min(top) });
        last = Some((at, value));
    }
    out
}

/// Add an offset curve (dB) to a track's volume automation (creating it from the fader level) and to its fader, see
/// [`fader_gain`]. `standing` is also the offset where the curve has no points. See [`can_take`].
fn add_to_volume(tr: &mut Track, offset: &AutomationLane, standing: f32) {
    let fader = tr.mixer.volume_db;
    let vol = tr.lane(&AutoParam::Volume).filter(|l| !l.points.is_empty()).cloned();
    let mut times: Vec<Samples> = offset.points.iter().map(|p| p.at).collect();
    if let Some(v) = &vol {
        times.extend(v.points.iter().map(|p| p.at));
    }
    tr.mixer.volume_db = (fader + fader_gain(tr, offset, standing)).clamp(-144.0, 12.0);
    if times.is_empty() {
        return;
    }
    times.sort_unstable();
    times.dedup();
    let base = |at: Samples| vol.as_ref().map_or(fader, |l| l.value_at(at, fader));
    let pts: Vec<(Samples, f32)> = times.iter().map(|&at| (at, base(at) + offset.value_at(at, standing))).collect();
    tr.lane_mut(&AutoParam::Volume).points = volume_points(&pts);
}

fn coalesce_trim(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "track.coalesce_trim";
    let tracks = tracks_required(e, id, p)?;
    let s = e.session();
    let (heard, unheard): (Vec<&Track>, Vec<&Track>) = tracks
        .iter()
        .filter_map(|t| s.track(*t))
        .filter(|t| t.lane(&trim_param()).is_some_and(|trim| !trim.points.is_empty()))
        .partition(|t| plays_trim(t));
    if heard.is_empty()
        && let Some(t) = unheard.first()
    {
        return Err(bad(id, format!("the mixer does not play the trim on `{}`, so it cannot go into the volume", t.name)));
    }
    let stuck = |t: &Track| t.lane(&trim_param()).is_some_and(|trim| !can_take(t, trim));
    if let Some(t) = heard.iter().find(|t| stuck(t)) {
        return Err(bad(
            id,
            format!("the volume automation of `{}` is not playing, so it cannot take in the trim: set the track to Read first", t.name),
        ));
    }
    for t in &heard {
        let vca = s.tracks.iter().find(|v| t.mixer.vca == Some(v.id.0) && v.kind == TrackKind::Vca && !v.inactive);
        let lowered = vca.is_some_and(|v| v.mixer.volume_db < 0.0 || v.lane(&AutoParam::Volume).is_some_and(lowers));
        if t.lane(&trim_param()).is_some_and(|trim| !has_room(t, trim, flat_level(trim), lowered)) {
            return Err(bad(id, no_room(t, "the trim")));
        }
    }
    let s = e.session_mut();
    let mut n = 0;
    for t in &tracks {
        let Some(tr) = s.track_mut(*t).filter(|t| plays_trim(t)) else { continue };
        let Some(trim) = tr.lane(&trim_param()).cloned() else { continue };
        if !trim.points.is_empty() {
            add_to_volume(tr, &trim, flat_level(&trim));
            n += 1;
        }
        tr.automation.retain(|l| l.param != trim_param());
    }
    Ok(json!({"tracks": n}))
}

pub(super) fn clear_trim(e: &mut Engine, p: &Value) -> Result<Value> {
    let tracks = tracks_required(e, "track.clear_trim_automation", p)?;
    let s = e.session_mut();
    let mut n = 0;
    for t in &tracks {
        let Some(tr) = s.track_mut(*t) else { continue };
        let before = tr.automation.len();
        tr.automation.retain(|l| l.param != trim_param());
        if tr.automation.len() < before {
            n += 1;
        }
    }
    Ok(json!({"tracks": n}))
}

fn coalesce_vca(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "track.coalesce_vca";
    let picked = tracks_param(e, id, p)?;
    // An inactive one leaves its members' level alone, so there is nothing to fold into it.
    let acts = |t: &Track| t.kind == TrackKind::Vca && !t.inactive;
    // Chosen before the document is opened for writing: a refusal then leaves an ongoing gesture alone.
    let vcas: Vec<TrackId> = {
        let s = e.session();
        if picked.is_empty() {
            s.tracks.iter().filter(|t| acts(t)).map(|t| t.id).collect()
        } else {
            picked.into_iter().filter(|t| s.track(*t).is_some_and(acts)).collect()
        }
    };
    if vcas.is_empty() {
        return Err(bad(id, "select an active VCA master"));
    }
    // What moves the members: the automation where it plays, else nothing but the fader.
    let playing = |vca: &Track| vca.lane(&AutoParam::Volume).filter(|l| reads_volume(vca) && !l.points.is_empty()).cloned();
    // The mixer moves neither a VCA Master nor a Master with the VCA it is on.
    let member_of = |t: &Track, v: TrackId| t.mixer.vca == Some(v.0) && !matches!(t.kind, TrackKind::Vca | TrackKind::Master);
    // For the members' faders that automation overrides: the VCA's fader where it is heard, else what its automation holds.
    let standing = |vca: &Track| playing(vca).map_or(vca.mixer.volume_db, |lane| flat_level(&lane));
    let s = e.session();
    for vca in vcas.iter().filter_map(|v| s.track(*v)) {
        if let Some(lane) = playing(vca)
            && let Some(t) = s.tracks.iter().find(|t| member_of(t, vca.id) && !can_take(t, &lane))
        {
            return Err(bad(
                id,
                format!("the volume automation of `{}` is not playing, so it cannot take in `{}`'s: set the track to Read first", t.name, vca.name),
            ));
        }
        let level = vca.mixer.volume_db;
        // Automation that is off goes on without the fader's level, which can take it over the top.
        if playing(vca).is_none() && vca.lane(&AutoParam::Volume).is_some_and(|l| l.points.iter().any(|p| p.value - level > volume_top())) {
            return Err(bad(
                id,
                format!(
                    "the volume automation of `{}` is not playing, and without its fader's level it would go over {} dB: set it to Read first",
                    vca.name,
                    volume_top()
                ),
            ));
        }
        let lane = playing(vca).unwrap_or_else(|| AutomationLane::new(AutoParam::Volume));
        // The VCA's automation that is off turns the track down too, once it is on again.
        let later = playing(vca).is_none() && vca.lane(&AutoParam::Volume).is_some_and(|l| l.points.iter().any(|p| p.value < level));
        let lowered = |t: &Track| later || t.lane(&trim_param()).is_some_and(lowers);
        if let Some(t) = s.tracks.iter().find(|t| member_of(t, vca.id) && !has_room(t, &lane, standing(vca), lowered(t))) {
            return Err(bad(id, no_room(t, &format!("the level of `{}`", vca.name))));
        }
    }
    let s = e.session_mut();
    let mut out = Vec::new();
    for v in vcas {
        let Some(vca) = s.track(v).cloned() else { continue };
        let standing = standing(&vca);
        let playing = playing(&vca);
        let plays = playing.is_some();
        let lane = playing.unwrap_or_else(|| AutomationLane::new(AutoParam::Volume));
        let level = vca.mixer.volume_db;
        let members: Vec<TrackId> = s.tracks.iter().filter(|t| member_of(t, v)).map(|t| t.id).collect();
        for m in &members {
            if let Some(tr) = s.track_mut(*m) {
                add_to_volume(tr, &lane, standing);
            }
        }
        if let Some(tr) = s.track_mut(v) {
            if plays {
                tr.automation.retain(|l| l.param != AutoParam::Volume);
            } else if let Some(kept) = tr.automation.iter_mut().find(|l| l.param == AutoParam::Volume) {
                // Automation that is off stays. The members have the fader's level now, so it goes without it.
                let curve: Vec<(Samples, f32)> = kept.points.iter().map(|p| (p.at, p.value - level)).collect();
                kept.points = volume_points(&curve);
            }
            tr.mixer.volume_db = 0.0;
        }
        out.push(json!({"vca": v, "members": members}));
    }
    Ok(json!({"coalesced": out}))
}

fn designate_target(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "track.designate_target_playlist";
    let tracks = tracks_required(e, id, p)?;
    let index = match p.get("index") {
        None | Some(Value::Null) => None,
        Some(value) => {
            let index = value.as_u64().ok_or_else(|| bad(id, "`index` must be a nonnegative integer"))?;
            Some(usize::try_from(index).map_err(|_| bad(id, "no such playlist"))?)
        }
    };
    let s = e.session_mut();
    let mut out = Vec::new();
    for t in &tracks {
        let Some(tr) = s.track(*t) else { continue };
        let i = index.unwrap_or(tr.active_playlist);
        if i >= tr.playlists.len() {
            return Err(bad(id, "no such playlist"));
        }
        s.edit.values.insert(format!("playlist.target.{}", t.0), i as f64);
        out.push(json!({"track": t, "target": i}));
    }
    Ok(json!({"tracks": out}))
}

fn show_target(e: &mut Engine, p: &Value) -> Result<Value> {
    let tracks = tracks_required(e, "track.show_target_playlist", p)?;
    let s = e.session_mut();
    let mut n = 0;
    for t in &tracks {
        if let Some(i) = target_playlist(s, *t)
            && activate_playlist(s, *t, i)
        {
            n += 1;
        }
    }
    Ok(json!({"shown": n}))
}

fn toggle_recent(e: &mut Engine, p: &Value) -> Result<Value> {
    let tracks = tracks_required(e, "track.toggle_recent_playlist", p)?;
    let s = e.session_mut();
    let mut n = 0;
    for t in &tracks {
        let recent = s.edit.values.get(&format!("playlist.recent.{}", t.0)).copied().filter(|v| v.is_finite() && *v >= 0.0);
        if let Some(i) = recent
            && activate_playlist(s, *t, i as usize)
        {
            n += 1;
        }
    }
    Ok(json!({"toggled": n}))
}

#[cfg(test)]
mod tests {
    use super::*;
    /// What a plugin's state holds goes along with its track, by a track preset or Import Session Data:
    /// without it, every stored value would be sent on top of the state in the session it comes to.
    #[test]
    fn a_track_brought_to_another_session_keeps_what_its_plugins_states_hold() {
        let dir = tempfile::tempdir().unwrap();
        let path = |name: &str| dir.path().join(name).to_string_lossy().into_owned();
        let (song, preset) = (path("song.scraft"), path("strip.json"));
        let mut e = Engine::default();
        e.execute("track.new", &json!({"name": "Keys", "kind": "instrument"})).unwrap();
        let t = e.session().tracks.iter().find(|t| t.name == "Keys").unwrap().id;
        let plugin = |id: &str, state: &[u8]| {
            let mut ins = Insert::new(id);
            ins.params.insert("7".into(), 0.5);
            ins.set_state_bytes(state);
            Some(ins)
        };
        let s = e.session_mut();
        let track = s.track_mut(t).unwrap();
        (track.mixer.inserts[1], track.instrument) = (plugin("clap:test.effect", b"one"), plugin("clap:test.synth", b"two"));
        let slots = [1, soundcraft_mix::INSTRUMENT_SLOT];
        for slot in slots {
            let flag = soundcraft_mix::settled_flag(s, t, slot, |_| Some(0.5)).unwrap();
            soundcraft_mix::note_settled(s, &flag);
        }
        e.execute("session.save_as", &json!({"path": song})).unwrap();
        e.execute("track.save_preset", &json!({"path": preset, "track": "Keys"})).unwrap();
        let held = |e: &Engine, t: TrackId| slots.map(|slot| soundcraft_mix::settled_values(e.session(), t, slot));
        let holds = held(&e, t);
        assert_eq!(holds[0], [("7".to_string(), 0.5)]);

        let mut other = Engine::default();
        let r = other.execute("file.import_session_data", &json!({"path": song, "tracks": ["Keys"]})).unwrap();
        assert_eq!(held(&other, TrackId(r["tracks"][0].as_u64().unwrap())), holds, "imported");

        // Only such notes come from a preset, no other setting of the session.
        let mut file: Value = serde_json::from_str(&std::fs::read_to_string(&preset).unwrap()).unwrap();
        file["settled"].as_array_mut().unwrap().push(json!("options.midi_thru"));
        std::fs::write(&preset, file.to_string()).unwrap();
        let mut other = Engine::default();
        other.execute("track.new", &json!({"name": "New", "kind": "instrument"})).unwrap();
        other.execute("track.load_preset", &json!({"path": preset, "tracks": ["New"]})).unwrap();
        let t = other.session().tracks.iter().find(|t| t.name == "New").unwrap().id;
        assert_eq!(held(&other, t), holds, "from a preset");
        assert!(!other.session().edit.flag("options.midi_thru"));
    }

    #[test]
    fn bypass_by_category_and_range() {
        let mut e = crate::demo::demo_engine();
        let kick = e.session().track_by_name("Kick").unwrap().id;
        e.execute("edit.select", &json!({"tracks": [kick.0]})).unwrap();
        e.execute("track.bypass_dynamics", &json!({})).unwrap();
        let tr = e.session().track(kick).unwrap();
        assert!(tr.mixer.inserts[1].as_ref().unwrap().bypass, "compressor bypassed");
        assert!(!tr.mixer.inserts[0].as_ref().unwrap().bypass, "EQ untouched");
        e.execute("track.bypass_eq", &json!({})).unwrap();
        assert!(e.session().track(kick).unwrap().mixer.inserts[0].as_ref().unwrap().bypass);
        e.execute("track.bypass_inserts_ae", &json!({})).unwrap();
        let tr = e.session().track(kick).unwrap();
        assert!(tr.mixer.inserts.iter().flatten().all(|i| !i.bypass), "A-E toggles back off when all are bypassed");
    }

    #[test]
    fn mute_sends_subset() {
        let mut e = crate::demo::demo_engine();
        e.execute("edit.select", &json!({"tracks": ["Snare"]})).unwrap();
        e.execute("track.mute_sends_fj", &json!({})).unwrap();
        assert!(!e.session().track_by_name("Snare").unwrap().mixer.sends[0].as_ref().unwrap().mute);
        e.execute("track.mute_sends_ae", &json!({})).unwrap();
        assert!(e.session().track_by_name("Snare").unwrap().mixer.sends[0].as_ref().unwrap().mute);
        e.execute("track.mute_sends", &json!({})).unwrap();
        assert!(!e.session().track_by_name("Snare").unwrap().mixer.sends[0].as_ref().unwrap().mute);
    }

    #[test]
    fn mute_send_toggles_one_slot() {
        let mut e = crate::demo::demo_engine();
        e.execute("edit.select", &json!({"tracks": ["Snare"]})).unwrap();
        let muted = |e: &Engine| e.session().track_by_name("Snare").unwrap().mixer.sends[0].as_ref().unwrap().mute;
        assert!(!muted(&e));
        e.execute("track.mute_send", &json!({"slot": 0})).unwrap();
        assert!(muted(&e));
        e.execute("track.mute_send", &json!({"slot": "a"})).unwrap();
        assert!(!muted(&e), "the slot letter names the same send and toggles it back");
        e.execute("track.mute_send", &json!({"slot": 0, "mute": true})).unwrap();
        assert!(muted(&e));
        assert!(e.execute("track.mute_send", &json!({"slot": 1})).is_err(), "empty slot");
        assert!(e.execute("track.mute_send", &json!({"slot": 10})).is_err(), "slot out of range");
        assert!(muted(&e), "a rejected call leaves the mute alone");
        e.execute("edit.select", &json!({"tracks": ["Kick"]})).unwrap();
        e.execute("track.mute_send", &json!({"track": "Snare", "slot": 0})).unwrap();
        assert!(!muted(&e), "an explicit track wins over the selection");
        assert!(e.undo());
        assert!(muted(&e));
    }

    #[test]
    fn mute_send_rejects_a_non_bool_mute() {
        let mut e = crate::demo::demo_engine();
        e.execute("edit.select", &json!({"tracks": ["Snare"]})).unwrap();
        let muted = |e: &Engine| e.session().track_by_name("Snare").unwrap().mixer.sends[0].as_ref().unwrap().mute;
        assert!(!muted(&e));
        for value in [json!("false"), json!("true"), json!(0), json!(1), json!([]), json!({})] {
            assert!(e.execute("track.mute_send", &json!({"slot": 0, "mute": value})).is_err(), "{value}");
            assert!(!muted(&e), "a rejected `mute` leaves the send alone");
        }
        e.execute("track.mute_send", &json!({"slot": 0, "mute": null})).unwrap();
        assert!(muted(&e), "null toggles like an omitted `mute`");
    }

    #[test]
    fn extract_midi_copies_clips() {
        let mut e = crate::demo::demo_engine();
        e.execute("edit.select", &json!({"tracks": ["Keys"]})).unwrap();
        let r = e.execute("track.extract_midi", &json!({})).unwrap();
        let nt = TrackId(r["tracks"][0]["track"].as_u64().unwrap());
        let tr = e.session().track(nt).unwrap();
        assert_eq!(tr.kind, TrackKind::Midi);
        assert_eq!(tr.clips().len(), e.session().track_by_name("Keys").unwrap().clips().len());
        assert_ne!(tr.clips()[0].id, e.session().track_by_name("Keys").unwrap().clips()[0].id);
    }

    #[test]
    fn convert_aux_adopts_members() {
        let mut e = crate::demo::demo_engine();
        let s = e.session_mut();
        let verb = s.track_by_name("Verb").unwrap().id;
        let bus = match s.track(verb).unwrap().mixer.input.clone() {
            Route::Bus(b) => b,
            _ => panic!("demo verb is fed by a bus"),
        };
        let pad = s.track_by_name("Pad").unwrap().id;
        s.track_mut(pad).unwrap().mixer.output = Route::Bus(bus);
        e.execute("edit.select", &json!({"tracks": [verb.0]})).unwrap();
        e.execute("track.convert_aux_to_folder", &json!({})).unwrap();
        assert_eq!(e.session().track(verb).unwrap().kind, TrackKind::Folder);
        assert_eq!(e.session().track(pad).unwrap().folder, Some(verb));
    }

    /// A converted Aux starts as a Folder does: Solo Safe off, even when the Aux was Solo Safe.
    #[test]
    fn convert_aux_clears_solo_safe() {
        let mut e = Engine::default();
        let aux = e.execute("track.new", &json!({"kind": "aux"})).unwrap()["tracks"][0].as_u64().unwrap();
        assert!(e.session().track(TrackId(aux)).unwrap().mixer.solo_safe, "a new Aux starts Solo Safe");
        e.execute("edit.select", &json!({"tracks": [aux]})).unwrap();
        e.execute("track.convert_aux_to_folder", &json!({})).unwrap();
        let folder = e.session().track(TrackId(aux)).unwrap();
        assert_eq!(folder.kind, TrackKind::Folder);
        assert!(!folder.mixer.solo_safe);
    }

    /// A preset gives another track the same plugins with their settings, the same sends and the same mixer
    /// settings, in one undo step. A track that plays no notes gets the mix without the instrument.
    #[test]
    fn a_preset_gives_another_track_its_plugin_settings_and_sends() {
        let dir = std::env::temp_dir().join(format!("sc-preset-settings-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("keys.json").to_string_lossy().into_owned();
        let mut e = crate::demo::demo_engine();
        e.execute("edit.select", &json!({"tracks": ["Keys"]})).unwrap();
        e.execute("mix.insert", &json!({"slot": 2, "plugin": "eq_7band"})).unwrap();
        {
            let keys = e.session().track_by_name("Keys").unwrap().id;
            let bus = e.session_mut().add_bus("Keys", ChannelFormat::Stereo);
            let mixer = &mut e.session_mut().track_mut(keys).unwrap().mixer;
            mixer.output = Route::Bus(bus);
            let eq = mixer.inserts.iter_mut().flatten().find(|i| i.plugin == "eq_7band").unwrap();
            for value in eq.params.values_mut() {
                *value += 1.0;
            }
            mixer.sends[0].as_mut().unwrap().pre_fader = true;
            for value in e.session_mut().track_mut(keys).unwrap().instrument.as_mut().unwrap().params.values_mut() {
                *value += 1.0;
            }
        }
        e.execute("track.save_preset", &json!({"path": path})).unwrap();
        e.execute("edit.select", &json!({"tracks": ["Lead", "Pad"]})).unwrap();
        let before = e.session().clone();
        e.execute("track.load_preset", &json!({"path": path})).unwrap();
        let s = e.session();
        let keys = s.track_by_name("Keys").unwrap();
        for name in ["Lead", "Pad"] {
            let (to, was) = (s.track_by_name(name).unwrap(), before.track_by_name(name).unwrap());
            assert_eq!(to.mixer.inserts, keys.mixer.inserts, "{name}: plugins and their settings");
            assert_eq!(to.mixer.sends, keys.mixer.sends, "{name}: sends");
            assert_eq!(to.mixer.volume_db, keys.mixer.volume_db, "{name}: level");
            assert_eq!(to.mixer.output, was.mixer.output, "{name}: keeps its own output");
        }
        assert!(before.track_by_name("Lead").unwrap().mixer.inserts != keys.mixer.inserts, "the preset had something to change");
        assert_ne!(before.track_by_name("Lead").unwrap().instrument, keys.instrument, "the preset had an instrument to change");
        assert_eq!(s.track_by_name("Lead").unwrap().instrument, keys.instrument);
        assert_eq!(s.track_by_name("Pad").unwrap().instrument, None, "an audio track takes the mix, not the instrument");
        e.execute("edit.undo", &json!({})).unwrap();
        assert!(e.session().tracks == before.tracks, "one Undo takes the preset back from both tracks");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A preset transfers persistent mix settings without replacing live destination states.
    #[test]
    fn preset_round_trip() {
        let dir = std::env::temp_dir().join(format!("sc-preset-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("bass.json").to_string_lossy().into_owned();
        let mut e = crate::demo::demo_engine();
        e.execute("edit.select", &json!({"tracks": ["Bass"]})).unwrap();
        e.execute("track.save_preset", &json!({"path": path})).unwrap();
        e.execute("edit.select", &json!({"tracks": ["Hats"]})).unwrap();
        e.execute("mix.record_arm", &json!({"value": true})).unwrap();
        e.execute("mix.input_monitor", &json!({"value": true})).unwrap();
        e.execute("track.load_preset", &json!({"path": path})).unwrap();
        let hats = e.session().track_by_name("Hats").unwrap();
        assert_eq!(hats.mixer.inserts[0].as_ref().map(|i| i.plugin.as_str()), Some("compressor"));
        assert_eq!(hats.mixer.volume_db, -5.0);
        assert!(hats.mixer.record_arm && hats.mixer.input_monitor, "loading a preset keeps live input state");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A preset's plugins and sends play as the preset sets them, not along the curves of those that were there before.
    #[test]
    fn a_preset_takes_away_the_automation_of_the_plugins_and_sends_it_takes_out() {
        let dir = std::env::temp_dir().join(format!("sc-preset-lanes-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("strip.json").to_string_lossy().into_owned();
        let mut e = Engine::default();
        e.execute("mix.new_bus", &json!({"name": "Verb"})).unwrap();
        let strip = |e: &mut Engine, name: &str, plugins: &[&str], sends: &[&str]| {
            e.execute("track.new", &json!({"name": name})).unwrap();
            for (slot, plugin) in ["a", "b", "c"].iter().zip(plugins) {
                e.execute("mix.insert", &json!({"track": name, "slot": slot, "plugin": plugin})).unwrap();
            }
            for slot in sends {
                e.execute("mix.send", &json!({"track": name, "slot": slot, "bus": "Verb"})).unwrap();
            }
        };
        strip(&mut e, "Vox", &["compressor", "compressor"], &["b"]);
        strip(&mut e, "Gtr", &["compressor", "expander_gate", "gain"], &["a", "b"]);
        for param in ["plugin:a:threshold", "plugin:b:threshold", "plugin:c:gain", "send_a_level", "send_b_level", "volume"] {
            e.execute("automation.set_point", &json!({"track": "Gtr", "param": param, "at": 100, "value": -3.0})).unwrap();
        }
        e.execute("track.save_preset", &json!({"path": path, "track": "Vox"})).unwrap();
        let gtr = e.session().track_by_name("Gtr").unwrap().id;
        e.execute("track.load_preset", &json!({"path": path, "tracks": [gtr.0]})).unwrap();
        let lanes: Vec<_> = e.session().track(gtr).unwrap().automation.iter().map(|l| l.param.label()).collect();
        assert_eq!(lanes, ["insert A threshold", "send B level", "volume"], "the same plugin, the send that stays, and the fader");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A MIDI track's instrument travels in its preset, as an instrument track's does.
    #[test]
    fn preset_carries_a_midi_tracks_instrument() {
        let dir = std::env::temp_dir().join(format!("sc-preset-midi-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("seq.json").to_string_lossy().into_owned();
        let mut e = Engine::default();
        for name in ["Seq", "Fresh"] {
            e.execute("track.new", &json!({"name": name, "kind": "midi"})).unwrap();
        }
        let id = |e: &Engine, n: &str| e.session().track_by_name(n).unwrap().id;
        let (seq, fresh) = (id(&e, "Seq"), id(&e, "Fresh"));
        e.execute("mix.instrument", &json!({"track": seq.0, "plugin": "subtractive_synth"})).unwrap();
        e.execute("track.save_preset", &json!({"path": path, "track": seq.0})).unwrap();
        assert!(e.session().track(fresh).unwrap().instrument.is_none());
        e.execute("track.load_preset", &json!({"path": path, "tracks": [fresh.0]})).unwrap();
        let got = e.session().track(fresh).unwrap().instrument.as_ref().map(|i| i.plugin.clone());
        assert_eq!(got.as_deref(), Some("subtractive_synth"), "the fresh MIDI track gets the preset's instrument");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A preset's instrument plays as the preset sets it, not along the curves of the one that was there before.
    #[test]
    fn a_preset_takes_away_the_automation_of_the_instrument_it_takes_out() {
        let dir = std::env::temp_dir().join(format!("sc-preset-instrument-lanes-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut e = Engine::default();
        for (name, plugin) in
            [("Empty", None), ("Drums", Some("drum_synth")), ("Synth", Some("subtractive_synth")), ("Seq", Some("subtractive_synth"))]
        {
            e.execute("track.new", &json!({"name": name, "kind": "midi"})).unwrap();
            if let Some(plugin) = plugin {
                e.execute("mix.instrument", &json!({"track": name, "plugin": plugin})).unwrap();
            }
        }
        e.execute("automation.set_point", &json!({"track": "Seq", "param": "plugin:instrument:level", "at": 100, "value": -30.0})).unwrap();
        let seq = e.session().track_by_name("Seq").unwrap().id;
        for (from, left) in [("Synth", 1), ("Drums", 0), ("Empty", 0)] {
            let path = dir.join(format!("{from}.json")).to_string_lossy().into_owned();
            e.execute("track.save_preset", &json!({"path": path, "track": from})).unwrap();
            e.execute("track.load_preset", &json!({"path": path, "tracks": [seq.0]})).unwrap();
            assert_eq!(e.session().track(seq).unwrap().automation.len(), left, "the preset of {from}");
            assert!(e.undo());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A preset saved from a MIDI track without an instrument leaves the destination without one.
    #[test]
    fn preset_from_an_empty_midi_track_clears_the_instrument() {
        let dir = std::env::temp_dir().join(format!("sc-preset-empty-midi-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("empty.json").to_string_lossy().into_owned();
        let mut e = Engine::default();
        for (name, kind) in [("Empty", "midi"), ("Seq", "midi"), ("Vox", "audio")] {
            e.execute("track.new", &json!({"name": name, "kind": kind})).unwrap();
        }
        let id = |e: &Engine, n: &str| e.session().track_by_name(n).unwrap().id;
        let (empty, seq, vox) = (id(&e, "Empty"), id(&e, "Seq"), id(&e, "Vox"));
        let audio = dir.join("vox.json").to_string_lossy().into_owned();
        e.execute("track.save_preset", &json!({"path": audio, "track": vox.0})).unwrap();
        e.execute("mix.instrument", &json!({"track": seq.0, "plugin": "subtractive_synth"})).unwrap();
        e.execute("track.load_preset", &json!({"path": audio, "tracks": [seq.0]})).unwrap();
        assert!(e.session().track(seq).unwrap().instrument.is_some(), "an audio track's preset has no instrument to give");
        e.execute("track.save_preset", &json!({"path": path, "track": empty.0})).unwrap();
        e.execute("track.load_preset", &json!({"path": path, "tracks": [seq.0]})).unwrap();
        assert!(e.session().track(seq).unwrap().instrument.is_none(), "the empty MIDI preset clears the instrument");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A MIDI track's preset without an instrument (as every MIDI preset was before MIDI tracks
    /// could hold one) leaves an instrument track's instrument alone, and still gives it the mix.
    #[test]
    fn an_empty_midi_preset_keeps_an_instrument_tracks_instrument() {
        let dir = std::env::temp_dir().join(format!("sc-preset-empty-midi-to-keys-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("seq.json").to_string_lossy().into_owned();
        let mut e = Engine::default();
        for (name, kind) in [("Seq", "midi"), ("Keys", "instrument")] {
            e.execute("track.new", &json!({"name": name, "kind": kind})).unwrap();
        }
        let id = |e: &Engine, n: &str| e.session().track_by_name(n).unwrap().id;
        let (seq, keys) = (id(&e, "Seq"), id(&e, "Keys"));
        e.execute("mix.volume", &json!({"track": seq.0, "db": -9.0})).unwrap();
        e.execute("track.save_preset", &json!({"path": path, "track": seq.0})).unwrap();
        e.execute("mix.instrument", &json!({"track": keys.0, "plugin": "subtractive_synth"})).unwrap();
        let before = e.session().track(keys).unwrap().mixer.volume_db;
        e.execute("track.load_preset", &json!({"path": path, "tracks": [keys.0]})).unwrap();
        let after = e.session().track(keys).unwrap();
        assert_ne!(after.mixer.volume_db, before, "the preset's mix still applies");
        let got = after.instrument.as_ref().map(|i| i.plugin.clone());
        assert_eq!(got.as_deref(), Some("subtractive_synth"), "the instrument track keeps its synth");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An instrument that doesn't read is refused before anything changes; an explicit null still clears.
    #[test]
    fn preset_with_an_unreadable_instrument_changes_nothing() {
        let dir = std::env::temp_dir().join(format!("sc-preset-bad-instrument-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("seq.json").to_string_lossy().into_owned();
        let mut e = Engine::default();
        for name in ["Seq", "Dest"] {
            e.execute("track.new", &json!({"name": name, "kind": "midi"})).unwrap();
        }
        let id = |e: &Engine, n: &str| e.session().track_by_name(n).unwrap().id;
        let (seq, dest) = (id(&e, "Seq"), id(&e, "Dest"));
        e.execute("mix.volume", &json!({"track": seq.0, "db": -9.0})).unwrap();
        e.execute("track.save_preset", &json!({"path": path, "track": seq.0})).unwrap();
        e.execute("mix.instrument", &json!({"track": dest.0, "plugin": "subtractive_synth"})).unwrap();
        let before = e.session().track(dest).unwrap().clone();
        let write = |instrument: Value| {
            let mut v: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            v["instrument"] = instrument;
            std::fs::write(&path, v.to_string()).unwrap();
        };
        write(json!(42));
        assert!(e.execute("track.load_preset", &json!({"path": path, "tracks": [dest.0]})).is_err());
        let after = e.session().track(dest).unwrap();
        assert_eq!(after.instrument, before.instrument, "a refused preset keeps the instrument");
        assert_eq!(after.mixer, before.mixer, "a refused preset keeps the mixer");
        write(Value::Null);
        e.execute("track.load_preset", &json!({"path": path, "tracks": [dest.0]})).unwrap();
        assert!(e.session().track(dest).unwrap().instrument.is_none(), "an explicit null clears the instrument");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Only a destination that takes the preset's instrument can be missing its sample: loading
    /// it onto an audio track alone says nothing about one.
    #[test]
    fn a_missing_sample_is_reported_only_for_tracks_that_take_the_instrument() {
        let dir = std::env::temp_dir().join(format!("sc-preset-missing-to-audio-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("seq.json").to_string_lossy().into_owned();
        let mut e = Engine::default();
        for (name, kind) in [("Seq", "midi"), ("Vox", "audio"), ("Dest", "midi")] {
            e.execute("track.new", &json!({"name": name, "kind": kind})).unwrap();
        }
        let id = |e: &Engine, n: &str| e.session().track_by_name(n).unwrap().id;
        let (seq, vox, dest) = (id(&e, "Seq"), id(&e, "Vox"), id(&e, "Dest"));
        e.execute("mix.instrument", &json!({"track": seq.0, "plugin": "sampler"})).unwrap();
        // A sample this session doesn't hold, so no destination here can find it.
        e.session_mut().track_mut(seq).unwrap().instrument.as_mut().unwrap().sample = Some(soundcraft_model::SourceId(9_999));
        e.execute("track.save_preset", &json!({"path": path, "track": seq.0})).unwrap();
        let r = e.execute("track.load_preset", &json!({"path": path, "tracks": [vox.0]})).unwrap();
        assert!(r.get("missing_samples").is_none() && r.get("warning").is_none(), "an audio track takes no instrument: {r}");
        let r = e.execute("track.load_preset", &json!({"path": path, "tracks": [vox.0, dest.0]})).unwrap();
        assert!(r["missing_samples"].as_array().is_some_and(|m| !m.is_empty()), "a MIDI track takes it, sample missing: {r}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A preset gives the slots it changes their plugin as on purpose, so their live instances
    /// take it (and anything waiting on the old one lets go); a slot it leaves as it was keeps its
    /// instance.
    #[test]
    fn a_preset_marks_the_plugin_slots_it_replaces() {
        let dir = std::env::temp_dir().join(format!("sc-preset-gen-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("p.json").to_string_lossy().into_owned();
        let mut e = Engine::default();
        e.execute("track.new", &json!({"count": 1, "name": "Vox"})).unwrap();
        for (slot, plugin) in [("a", "compressor"), ("b", "chorus")] {
            e.execute("mix.insert", &json!({"track": "Vox", "slot": slot, "plugin": plugin})).unwrap();
        }
        e.execute("edit.select", &json!({"tracks": ["Vox"]})).unwrap();
        e.execute("track.save_preset", &json!({"path": path})).unwrap();
        e.execute("mix.insert", &json!({"track": "Vox", "slot": "b", "plugin": "gain"})).unwrap();
        let vox = e.session().track_by_name("Vox").unwrap().id;
        let before = (e.state_generation(vox, 0), e.state_generation(vox, 1));
        e.execute("track.load_preset", &json!({"path": path})).unwrap();
        assert_eq!(e.state_generation(vox, 0), before.0, "the slot the preset leaves as it was");
        assert_ne!(e.state_generation(vox, 1), before.1, "the slot it gives another plugin");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rtp_written_into_notes() {
        let mut e = crate::demo::demo_engine();
        let keys = e.session().track_by_name("Keys").unwrap().id;
        let first = |e: &Engine| match &e.session().track(keys).unwrap().clips()[0].content {
            ClipContent::Midi { sequence } => sequence.notes[0],
            _ => panic!(),
        };
        let before = first(&e);
        let s = e.session_mut();
        s.edit.values.insert(track_key("rtp", keys, "transpose"), 12.0);
        s.edit.values.insert(track_key("rtp", keys, "velocity"), -10.0);
        e.execute("edit.select", &json!({"tracks": [keys.0]})).unwrap();
        e.execute("track.write_midi_rtp", &json!({})).unwrap();
        let after = first(&e);
        assert_eq!(after.pitch, before.pitch + 12);
        assert_eq!(after.velocity, before.velocity - 10);
        assert!(!e.session().edit.values.keys().any(|k| k.starts_with(&format!("rtp.{}.", keys.0))));
    }

    /// Playback applies them to whichever playlist is shown. The notes last 920 ticks, at 38 % that is 349.6: it plays 349.
    #[test]
    fn written_real_time_properties_leave_every_playlist_sounding_as_before() {
        let mut e = crate::demo::demo_engine();
        let keys = e.session().track_by_name("Keys").unwrap().id;
        let start = e.session().track(keys).unwrap().clips()[0].start;
        e.execute("edit.select", &json!({"tracks": [keys.0]})).unwrap();
        e.execute("track.playlist_duplicate", &json!({})).unwrap();
        let sound = |e: &Engine, playlist: usize| {
            let mut s = e.session().clone();
            s.track_mut(keys).unwrap().active_playlist = playlist;
            soundcraft_mix::render_range(&s, soundcraft_time::Range::new(start, start + 96_000), 512)
        };
        let plain = sound(&e, 0);
        e.execute("event.midi_rtp", &json!({"transpose": 7, "velocity": -20, "duration": 38, "delay": 100})).unwrap();
        let before = [sound(&e, 0), sound(&e, 1)];
        assert!(before[0] != plain && before[0] == before[1], "the properties are heard, in both playlists");
        e.execute("track.write_midi_rtp", &json!({})).unwrap();
        assert!([sound(&e, 0), sound(&e, 1)] == before);
    }

    /// Playback transposes the pressure of a key along with the note.
    #[test]
    fn a_written_transposition_moves_the_pressure_of_a_key_with_its_note() {
        let mut e = crate::demo::demo_engine();
        let keys = e.session().track_by_name("Keys").unwrap().id;
        let pressure = |tick, key| soundcraft_midi::CtrlEvent { tick, channel: 0, kind: CtrlKind::PolyPressure(key), value: 90 };
        let clip = &mut e.session_mut().track_mut(keys).unwrap().playlist_mut().unwrap().clips[0];
        let ClipContent::Midi { sequence } = &mut clip.content else { panic!() };
        // One that a start trim has hidden is there too: its note may come back.
        sequence.ctrls = vec![pressure(-30, 64), pressure(100, 60), pressure(200, 126)];
        // A copy of the playlist keeps its own pressure events: the other playlists are written too.
        e.execute("track.playlist_duplicate", &json!({"track": keys})).unwrap();
        e.execute("event.midi_rtp", &json!({"tracks": [keys], "transpose": 7})).unwrap();
        e.execute("track.write_midi_rtp", &json!({"tracks": [keys]})).unwrap();
        let playlists = &e.session().track(keys).unwrap().playlists;
        assert_eq!(playlists.len(), 2);
        for playlist in playlists {
            let ClipContent::Midi { sequence } = &playlist.clips[0].content else { panic!() };
            assert_eq!(sequence.ctrls, [pressure(-30, 71), pressure(100, 67), pressure(200, 127)]);
        }
    }

    #[test]
    fn rtp_delay_shifts_controller_events() {
        use soundcraft_midi::CtrlEvent;
        let mut e = crate::demo::demo_engine();
        let keys = e.session().track_by_name("Keys").unwrap().id;
        let s = e.session_mut();
        if let Some(pl) = s.track_mut(keys).and_then(Track::playlist_mut)
            && let ClipContent::Midi { sequence } = &mut pl.clips[0].content
        {
            sequence.ctrls.clear();
            sequence.ctrls.push(CtrlEvent { tick: 100, channel: 0, kind: CtrlKind::Cc(7), value: 90 });
            sequence.ctrls.push(CtrlEvent { tick: 200, channel: 0, kind: CtrlKind::PitchBend, value: 10 });
            sequence.ctrls.push(CtrlEvent { tick: -30, channel: 0, kind: CtrlKind::Cc(1), value: 5 });
        }
        s.edit.values.insert(track_key("rtp", keys, "delay"), 50.0);
        e.execute("edit.select", &json!({"tracks": [keys.0]})).unwrap();
        e.execute("track.write_midi_rtp", &json!({})).unwrap();
        let ClipContent::Midi { sequence } = &e.session().track(keys).unwrap().clips()[0].content else { panic!() };
        let tick_of = |k: CtrlKind| sequence.ctrls.iter().find(|c| c.kind == k).map(|c| c.tick);
        assert_eq!(tick_of(CtrlKind::Cc(7)), Some(150), "playback delayed the CC by 50 ticks; baked result must match");
        assert_eq!(tick_of(CtrlKind::PitchBend), Some(250));
        // Hidden by a start trim: playback ignores it, so baking leaves it alone.
        assert_eq!(tick_of(CtrlKind::Cc(1)), Some(-30));
    }

    #[test]
    fn trim_and_vca_coalesce() {
        let mut e = Engine::default();
        e.execute("track.new", &json!({"count": 2})).unwrap();
        e.execute("track.new", &json!({"kind": "vca"})).unwrap();
        let ids: Vec<TrackId> = e.session().tracks.iter().map(|t| t.id).collect();
        let (a, b, v) = (ids[0], ids[1], ids[2]);
        let s = e.session_mut();
        s.track_mut(a).unwrap().mixer.vca = Some(v.0);
        s.track_mut(b).unwrap().mixer.vca = Some(v.0);
        s.track_mut(b).unwrap().mixer.volume_db = -3.0;
        let l = s.track_mut(v).unwrap().lane_mut(&AutoParam::Volume);
        l.set_point(0, 0.0);
        l.set_point(1000, -6.0);
        e.execute("edit.select", &json!({"tracks": [v.0]})).unwrap();
        e.execute("track.coalesce_vca", &json!({})).unwrap();
        let s = e.session();
        assert!((s.track(a).unwrap().lane(&AutoParam::Volume).unwrap().value_at(1000, 0.0) + 6.0).abs() < 1e-4);
        assert!((s.track(b).unwrap().lane(&AutoParam::Volume).unwrap().value_at(500, 0.0) + 6.0).abs() < 1e-4);
        assert!(s.track(v).unwrap().lane(&AutoParam::Volume).is_none());
        // Trim.
        e.execute("edit.select", &json!({"tracks": [a.0]})).unwrap();
        e.execute("track.trim_automation_write", &json!({"start": 2000, "end": 3000, "db": -4.0})).unwrap();
        e.execute("track.coalesce_trim", &json!({})).unwrap();
        let tr = e.session().track(a).unwrap();
        assert!((tr.lane(&AutoParam::Volume).unwrap().value_at(2500, 0.0) + 10.0).abs() < 1e-4);
        assert!(tr.lane(&trim_param()).is_none());
    }

    #[test]
    fn coalescing_an_inactive_vca_is_refused() {
        let mut e = Engine::default();
        e.execute("track.new", &json!({})).unwrap();
        e.execute("track.new", &json!({"kind": "vca"})).unwrap();
        let ids: Vec<TrackId> = e.session().tracks.iter().map(|t| t.id).collect();
        e.execute("track.vca", &json!({"tracks": [ids[0].0], "vca": ids[1].0})).unwrap();
        e.execute("mix.volume", &json!({"tracks": [ids[1].0], "db": -6.0})).unwrap();
        e.execute("track.make_inactive", &json!({"tracks": [ids[1].0], "inactive": true})).unwrap();
        for tracks in [json!([ids[1].0]), json!([])] {
            let err = e.execute("track.coalesce_vca", &json!({"tracks": tracks})).unwrap_err().to_string();
            assert!(err.contains("select an active VCA master"), "{err}");
        }
        let levels: Vec<f32> = e.session().tracks.iter().map(|t| t.mixer.volume_db).collect();
        assert_eq!(levels, [0.0, -6.0]);
    }

    #[test]
    fn clear_trim_automation_removes_only_trim() {
        let mut e = Engine::default();
        e.execute("track.new", &json!({"count": 2})).unwrap();
        let ids: Vec<TrackId> = e.session().tracks.iter().map(|t| t.id).collect();
        let (a, b) = (ids[0], ids[1]);
        e.execute("automation.set_point", &json!({"track": a.0, "param": "volume", "at": 0, "value": -3.0})).unwrap();
        e.execute("track.trim_automation_write", &json!({"tracks": [a.0, b.0], "start": 0, "end": 4800, "db": -12.0})).unwrap();
        let has_trim = |e: &Engine, t: TrackId| e.session().track(t).unwrap().lane(&trim_param()).is_some_and(|l| !l.points.is_empty());
        e.execute("edit.select", &json!({"tracks": [a.0]})).unwrap();
        e.execute("track.clear_trim_automation", &json!({})).unwrap();
        assert!(!has_trim(&e, a), "the selected track loses its trim");
        assert!(has_trim(&e, b), "other tracks keep theirs");
        assert_eq!(e.session().track(a).unwrap().lane(&AutoParam::Volume).unwrap().points.len(), 1);
        e.execute("track.clear_trim_automation", &json!({"tracks": [b.0]})).unwrap();
        assert!(!has_trim(&e, b), "an explicit track is cleared too");
        assert!(e.undo());
        assert!(has_trim(&e, b), "undo brings the trim back");
    }

    #[test]
    fn target_and_recent_playlists() {
        let mut e = crate::demo::demo_engine();
        e.execute("edit.select", &json!({"tracks": ["Kick"]})).unwrap();
        e.execute("track.playlist_new", &json!({})).unwrap();
        e.execute("track.designate_target_playlist", &json!({})).unwrap();
        e.execute("track.playlist_select", &json!({"index": 0})).unwrap();
        let kick = e.session().track_by_name("Kick").unwrap().id;
        for index in [json!(-1), json!("1"), json!(1.5), json!(u64::MAX)] {
            assert!(e.execute("track.designate_target_playlist", &json!({"index": index})).is_err(), "{index}");
            assert_eq!(target_playlist(e.session(), kick), Some(1), "{index} must leave the target unchanged");
        }
        e.execute("track.show_target_playlist", &json!({})).unwrap();
        assert_eq!(e.session().track_by_name("Kick").unwrap().active_playlist, 1);
        e.execute("track.toggle_recent_playlist", &json!({})).unwrap();
        assert_eq!(e.session().track_by_name("Kick").unwrap().active_playlist, 0);
        e.execute("track.toggle_recent_playlist", &json!({})).unwrap();
        assert_eq!(e.session().track_by_name("Kick").unwrap().active_playlist, 1);
        e.execute("track.playlist_select", &json!({"index": 0})).unwrap();
        e.execute("track.designate_target_playlist", &json!({"index": null})).unwrap();
        assert_eq!(target_playlist(e.session(), kick), Some(0));
    }

    #[test]
    fn toggle_recent_playlist_goes_back_however_the_shown_playlist_was_chosen() {
        let shown = |e: &Engine| e.session().track_by_name("Kick").unwrap().active_playlist;
        for (id, params) in [
            ("track.playlist_select", json!({"index": 0})),
            ("track.playlist_new", json!({})),
            ("track.playlist_duplicate", json!({})),
            ("edit.copy_to_new_playlist", json!({"start": 0, "end": 48_000})),
        ] {
            let mut e = crate::demo::demo_engine();
            e.execute("edit.select", &json!({"tracks": ["Kick"]})).unwrap();
            for _ in 0..2 {
                e.execute("track.playlist_new", &json!({})).unwrap();
            }
            let before = shown(&e);
            e.execute(id, &params).unwrap();
            let chosen = shown(&e);
            assert_ne!(chosen, before, "{id}");
            for want in [before, chosen] {
                e.execute("track.toggle_recent_playlist", &json!({})).unwrap();
                assert_eq!(shown(&e), want, "{id}");
            }
        }
    }

    #[test]
    fn a_look_at_another_playlist_leaves_nothing_to_save() {
        let mut e = crate::demo::demo_engine();
        e.execute("track.playlist_new", &json!({"tracks": ["Kick"]})).unwrap();
        e.mark_clean();
        for (index, changed) in [(0, true), (1, false)] {
            e.execute("track.playlist_select", &json!({"tracks": ["Kick"], "index": index})).unwrap();
            assert_eq!(e.is_dirty(), changed, "playlist {index}");
        }
    }
}
