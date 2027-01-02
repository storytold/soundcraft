//! An instrument or MIDI track's instrument (`mix.instrument`): the plugin that turns the track's
//! MIDI into audio, built in or hosted (CLAP, VST3, Audio Units). The mixer plays `Track::instrument`
//! on both kinds; an instrument track is also given one when it is created (`track.new`), a MIDI
//! track starts without one. Its parameters (`mix.instrument_param`, or `mix.insert_param` with
//! `slot: "instrument"`) are applied on top of a hosted instrument's stored state, like an insert's.
use super::mix::{ParameterValueResolver, bind_param_values, lookup_param};
use super::{CommandSpec, bad, has_selection, param_id, str_param, track_param, tracks_required};

use crate::{Engine, Result, cmd};
use serde_json::{Value, json};
use soundcraft_dsp::PluginInfo;
use soundcraft_model::{AutoParam, INSTRUMENT_AUTO_SLOT, Insert, Track, TrackId, TrackKind, parse_auto_param};

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(
            "mix.instrument",
            "Set Instrument",
            [],
            None,
            "{track?, plugin: id, params?: {key: id (a numeric id as its decimal string, e.g. \"1575\": JSON keys are strings), or name (case-insensitive; ids win): value}} — an instrument or MIDI track's instrument: built-in, `clap:`, `vst3:` or `au:` id. value: number (the stored value, as `value` in mix.plugin_params), or text in the units `display` shows: a Toggle/Choice label, a hosted plugin's own text (e.g. \"29\" for 29 ms where the stored value is 0.028), or a built-in's display (e.g. \"-3 dB\", \"1.2 kHz\"); text that needs the plugin's own parsing uses the live instance when the app has that plugin loaded in the slot, and otherwise (CLI, MCP without the app) instantiates it temporarily; the desktop app, and an MCP connection to it (`soundcraft-cli mcp --connect`), never loads a plugin just to read text and refuses it until the plugin runs in the slot (right after an insert it does not yet; a number always works). Values are clamped; unknown keys, invalid values, two keys that resolve to the same id, and other fields are errors. Nothing is stored if any key fails.",
            has_selection,
            set_instrument
        ),
        cmd!(
            "mix.instrument_param",
            "Set Instrument Parameter",
            [],
            None,
            "{track?, param: id, number, or name (case-insensitive; ids win), value: number (the stored value, as `value` in mix.plugin_params), or text in the units `display` shows: a Toggle/Choice label, a hosted plugin's own text (e.g. \"29\" for 29 ms where the stored value is 0.028), or a built-in's display (e.g. \"-3 dB\", \"1.2 kHz\"); text that needs the plugin's own parsing uses the live instance when the app has that plugin loaded in the slot, and otherwise (CLI, MCP without the app) instantiates it temporarily; the desktop app, and an MCP connection to it (`soundcraft-cli mcp --connect`), never loads a plugin just to read text and refuses it until the plugin runs in the slot (right after an insert it does not yet; a number always works)}. One parameter of an instrument or MIDI track's instrument, built in or hosted (clamped into range). The session stores the id. The same as mix.insert_param with slot \"instrument\".",
            has_selection,
            set_instrument_param
        ),
        cmd!(
            "mix.instrument_transfer",
            "Move or Copy Instrument",
            [],
            None,
            "{track?, to_track, copy?: false}: moves (or copies) an instrument or MIDI track's instrument, with its settings, plugin state and automation, to another instrument or MIDI track, replacing the instrument there",
            has_selection,
            transfer
        ),
    ]
}

/// Fields `mix.instrument` reads. Anything else (a parameter written beside `plugin`, say) used to
/// be accepted and ignored, so a synth's settings looked set while the render never changed.
const FIELDS: [&str; 4] = ["track", "tracks", "plugin", "params"];

/// Whether track `t` has an instrument slot: an instrument or MIDI track.
pub(super) fn has_instrument_slot(e: &Engine, t: TrackId) -> bool {
    e.session().track(t).is_some_and(|tr| matches!(tr.kind, TrackKind::Instrument | TrackKind::Midi))
}

fn is_instruments(a: &AutoParam) -> bool {
    matches!(a, AutoParam::Plugin { slot: INSTRUMENT_AUTO_SLOT, .. })
}

/// Puts an instrument in a track's instrument slot, or empties it. The automation of another instrument that was there
/// goes with it, as an insert's does.
pub(super) fn fill_slot(tr: &mut Track, new: Option<Insert>) {
    if tr.instrument.as_ref().is_some_and(|old| new.as_ref().is_none_or(|new| new.plugin != old.plugin)) {
        super::mix::drop_lanes(tr, is_instruments);
    }
    tr.instrument = new;
}

fn set_instrument(e: &mut Engine, p: &Value) -> Result<Value> {
    if let Some(k) = p.as_object().and_then(|o| o.keys().find(|k| !FIELDS.contains(&k.as_str()))) {
        return Err(bad(
            "mix.instrument",
            format!("unknown field `{k}`: an instrument's parameters go in `params` ({{id: value}}), or one at a time in mix.instrument_param"),
        ));
    }
    let plugin = str_param(p, "plugin").ok_or_else(|| bad("mix.instrument", "`plugin` required"))?;
    let info = super::clap::plugin_info(plugin).ok_or_else(|| super::clap::unknown_plugin("mix.instrument", plugin))?;
    if !info.is_instrument {
        return Err(bad("mix.instrument", format!("`{plugin}` is not an instrument")));
    }
    let t = tracks_required(e, "mix.instrument", p)?.first().copied().ok_or_else(|| bad("mix.instrument", "no track"))?;
    if !has_instrument_slot(e, t) {
        return Err(bad("mix.instrument", "only instrument and MIDI tracks have an instrument"));
    }
    // A hosted instrument starts from its own state, as on a track made with one: the defaults it
    // reports need not be what it loads with (a plugin that reports 0 for every parameter would
    // be silenced), so only the values given are stored (#2681).
    let mut ins = new_instrument(info, Vec::new());
    // Validate and parse the parameters before touching the session. The resolver borrows the
    // live plugins, so it ends before the session is mutated.
    let bound = match p.get("params") {
        None => Vec::new(),
        Some(v) => {
            let obj = v.as_object().ok_or_else(|| bad("mix.instrument", "`params` must be an object"))?;
            bind_param_values("mix.instrument", info, obj)?
        }
    };
    let mut values = Vec::with_capacity(bound.len());
    let rate = e.session().sample_rate.as_f64() as f32;
    if !bound.is_empty() {
        let sources = e.plugin_sources();
        let mut resolver = ParameterValueResolver::new("mix.instrument", ins.clone(), rate, t, soundcraft_mix::INSTRUMENT_SLOT, sources);
        for (pi, v) in bound {
            values.push((pi.id.to_string(), resolver.resolve(pi, v)?));
        }
    }
    for (k, v) in values {
        ins.params.insert(k, v);
    }
    if let Some(tr) = e.session_mut().track_mut(t) {
        fill_slot(tr, Some(ins));
    }
    // A new instrument is a new instance, even of the plugin the track had.
    e.replace_plugin_state(t, soundcraft_mix::INSTRUMENT_SLOT);
    // The plugin windows' Recent list; a save that fails keeps it for this run and says so.
    let mut reply = json!({"track": t, "plugin": info.id});
    if let Some(warning) = super::plugins::note_recent(e, info.id) {
        reply["warnings"] = json!([warning]);
    }
    Ok(reply)
}

/// Drag (or Option-drag) of an instrument onto another track's instrument slot. Instrument and MIDI
/// tracks have one, as for `mix.instrument`, and an instrument goes nowhere else. The destination is
/// given its state on purpose, so its live instance is made from it even when it once held the same
/// bytes.
fn transfer(e: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "mix.instrument_transfer";
    let t = tracks_required(e, CMD, p)?.first().copied().ok_or_else(|| bad(CMD, "no track"))?;
    let to = track_param(e, CMD, p, "to_track")?.ok_or_else(|| bad(CMD, "`to_track` required"))?;
    let copy = cmd::flag_param(p, CMD, "copy")?;
    if t == to {
        return Err(bad(CMD, "the instrument is already on that track"));
    }
    if !has_instrument_slot(e, t) || !has_instrument_slot(e, to) {
        return Err(bad(CMD, "an instrument moves only between instrument and MIDI tracks"));
    }
    let ins = e.session().track(t).and_then(|tr| tr.instrument.clone()).ok_or_else(|| bad(CMD, "the track has no instrument"))?;
    let s = e.session_mut();
    // Its automation goes along, in place of the replaced instrument's, and so does the lane on show, as for an insert.
    let (mut lanes, mut shown) = (Vec::new(), None);
    if let Some(tr) = s.track_mut(t) {
        lanes.extend(tr.automation.iter().filter(|l| is_instruments(&l.param)).cloned());
        if !copy {
            shown = parse_auto_param(&tr.view).is_some_and(|a| is_instruments(&a)).then(|| tr.view.clone());
            fill_slot(tr, None);
        }
    }
    if let Some(tr) = s.track_mut(to) {
        fill_slot(tr, Some(ins));
        tr.automation.retain(|l| !is_instruments(&l.param));
        tr.automation.append(&mut lanes);
        if let Some(view) = shown {
            tr.view = view;
        }
    }
    e.replace_plugin_state(to, soundcraft_mix::INSTRUMENT_SLOT);
    e.note_lanes_moved(to, soundcraft_mix::INSTRUMENT_SLOT);
    Ok(json!({"track": to}))
}

/// The instrument `mix.instrument` stores: a built-in one with every parameter at its default or
/// the given value, a hosted one with the given values only. A hosted plugin starts from its own
/// defaults, and stored ones would be sent at its first block, over what its editor set before.
fn new_instrument(info: &PluginInfo, values: Vec<(String, f32)>) -> Insert {
    let mut ins = Insert::new(info.id);
    if !soundcraft_mix::is_third_party(info.id) {
        for pi in info.params {
            ins.params.insert(pi.id.to_string(), pi.default);
        }
    }
    for (k, v) in values {
        ins.params.insert(k, v);
    }
    ins
}

fn set_instrument_param(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "mix.instrument_param";
    let param = param_id(id, p, "param")?;
    let value = p.get("value").ok_or_else(|| bad(id, "`value` must be a finite number or string"))?;
    let t = tracks_required(e, id, p)?.first().copied().ok_or_else(|| bad(id, "no track"))?;
    fn instrument<'e>(e: &'e Engine, t: soundcraft_model::TrackId, id: &str) -> Result<&'e Insert> {
        e.session().track(t).and_then(|tr| tr.instrument.as_ref()).ok_or_else(|| bad(id, "the track has no instrument"))
    }
    let plugin_name = instrument(e, t, id)?.plugin.clone();
    let Some(info) = super::clap::plugin_info(&plugin_name) else {
        return Err(super::clap::unknown_plugin(id, &plugin_name));
    };
    let pi = lookup_param(id, info, &param)?;
    // A number (every editor drag tick) is stored without copying the instrument and its state.
    let v = if let Some(number) = super::mix::finite_number(value) {
        pi.clamp(number)
    } else {
        let ins = instrument(e, t, id)?.clone();
        let rate = e.session().sample_rate.as_f64() as f32;
        let sources = e.plugin_sources();
        let mut resolver = ParameterValueResolver::new(id, ins, rate, t, soundcraft_mix::INSTRUMENT_SLOT, sources);
        resolver.resolve(pi, value)?
    };
    let ins = e.session_mut().track_mut(t).and_then(|tr| tr.instrument.as_mut()).ok_or_else(|| bad(id, "the track has no instrument"))?;
    ins.params.insert(pi.id.to_string(), v);
    Ok(json!({"track": t, "param": pi.id, "id": pi.id, "name": pi.name, "value": v}))
}

#[cfg(test)]
mod tests {
    use crate::Engine;
    use serde_json::json;
    use soundcraft_midi::{Note, Sequence};
    use soundcraft_model::{Clip, Insert, TrackId};
    use soundcraft_time::{Range, TICKS_PER_QUARTER};

    fn track(e: &mut Engine, kind: &str) -> TrackId {
        e.execute("track.new", &json!({"kind": kind})).unwrap();
        e.session().tracks.last().unwrap().id
    }

    fn instrument_of(e: &Engine, t: TrackId) -> Option<String> {
        e.session().track(t).and_then(|tr| tr.instrument.as_ref()).map(|i| i.plugin.clone())
    }

    #[test]
    fn sets_an_instrument_tracks_instrument_with_defaults_and_undoes() {
        let mut e = Engine::default();
        let t = track(&mut e, "instrument");
        assert_eq!(instrument_of(&e, t).as_deref(), Some("subtractive_synth"));
        let r = e.execute("mix.instrument", &json!({"track": t.0, "plugin": "drum_synth"})).unwrap();
        assert_eq!(r["plugin"], "drum_synth");
        assert_eq!(instrument_of(&e, t).as_deref(), Some("drum_synth"));
        let params = e.session().track(t).and_then(|tr| tr.instrument.as_ref()).map(|i| i.params.len());
        assert_eq!(params, soundcraft_dsp::plugin_info("drum_synth").map(|p| p.params.len()), "every parameter at its default");
        e.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(instrument_of(&e, t).as_deref(), Some("subtractive_synth"));
    }

    /// Stored defaults would replace what the plugin's editor set before its first block.
    #[test]
    fn a_hosted_instrument_stores_only_the_values_given() {
        let built_in = soundcraft_dsp::plugin_info("subtractive_synth").unwrap();
        let hosted = soundcraft_dsp::PluginInfo { id: "clap:test.synth", ..*built_in };
        assert!(super::new_instrument(&hosted, Vec::new()).params.is_empty());
        let given = super::new_instrument(&hosted, vec![("cutoff".into(), 200.0)]);
        assert_eq!(given.params.keys().collect::<Vec<_>>(), ["cutoff"]);
    }

    #[test]
    fn sets_a_built_in_instruments_parameters() {
        let mut e = Engine::default();
        let t = track(&mut e, "instrument");
        let r = e.execute("mix.instrument_param", &json!({"track": t.0, "param": "cutoff", "value": 5000})).unwrap();
        assert_eq!(r["value"], 5000.0);
        let r = e.execute("mix.instrument_param", &json!({"track": t.0, "param": "cutoff", "value": 1.0e9})).unwrap();
        assert_eq!(r["value"], 20000.0, "clamped");
        let v = e.session().track(t).and_then(|tr| tr.instrument.as_ref()).and_then(|i| i.params.get("cutoff").copied());
        assert_eq!(v, Some(20000.0));
        assert!(e.execute("mix.instrument_param", &json!({"track": t.0, "param": "nope", "value": 1})).is_err());
        assert!(e.execute("mix.instrument_param", &json!({"track": t.0, "param": "cutoff"})).is_err());
        assert!(e.execute("mix.instrument_param", &json!({"track": t.0, "param": "cutoff", "value": "loud"})).is_err());
        let audio = track(&mut e, "audio");
        assert!(e.execute("mix.instrument_param", &json!({"track": audio.0, "param": "cutoff", "value": 1})).is_err());
        e.execute("edit.undo", &json!({})).unwrap();
    }

    #[test]
    fn the_synth_takes_the_noise_waves_and_keeps_older_wave_values() {
        // #1312: 4 = White Noise and 5 = Pink Noise are stored as given; 0..=3 are unchanged.
        let mut e = Engine::default();
        let t = track(&mut e, "instrument");
        e.execute("mix.instrument", &json!({"track": t.0, "plugin": "subtractive_synth", "params": {"osc1_wave": 4, "osc2_wave": 3}})).unwrap();
        let ins = e.session().track(t).and_then(|tr| tr.instrument.clone()).unwrap();
        assert_eq!((ins.params.get("osc1_wave"), ins.params.get("osc2_wave")), (Some(&4.0), Some(&3.0)));
        let r = e.execute("mix.instrument_param", &json!({"track": t.0, "param": "osc2_wave", "value": 5})).unwrap();
        assert_eq!(r["value"], 5.0);
        let r = e.execute("mix.instrument_param", &json!({"track": t.0, "param": "osc2_wave", "value": 99})).unwrap();
        assert_eq!(r["value"], 5.0, "clamped to the last choice");
        assert!(rms_of_a_note(&mut e, t, 2) > 0.001, "the noise synth plays");
    }

    /// One note of 440 Hz (A4) on the track, `secs` of render, and the RMS of the result.
    fn rms_of_a_note(e: &mut Engine, t: TrackId, secs: i64) -> f32 {
        let q = TICKS_PER_QUARTER;
        let mut seq = Sequence::default();
        seq.notes.push(Note { pitch: 93, velocity: 100, release_velocity: 64, channel: 0, start: 0, length: 2 * q });
        let s = e.session_mut();
        let cid = s.new_clip_id();
        crate::edit::place_clip(s, t, Clip::midi(cid, "note", 0, 48_000 * 4, seq));
        let out = soundcraft_mix::render_range(e.session(), Range::new(0, 48_000 * secs), 512);
        let n = out[0].len().max(1) as f32;
        (out[0].iter().map(|x| x * x).sum::<f32>() / n).sqrt()
    }

    #[test]
    fn parameters_given_with_the_instrument_reach_the_render_and_unknown_fields_are_refused() {
        // A high note through a closed and an open filter: the cutoff has to change the render.
        let mut closed = Engine::default();
        let t = track(&mut closed, "instrument");
        let r = closed.execute("mix.instrument", &json!({"track": t.0, "plugin": "subtractive_synth", "params": {"cutoff": 200}})).unwrap();
        assert_eq!(r["plugin"], "subtractive_synth");
        let stored = closed.session().track(t).and_then(|tr| tr.instrument.as_ref()).and_then(|i| i.params.get("cutoff").copied());
        assert_eq!(stored, Some(200.0));
        let mut open = Engine::default();
        let o = track(&mut open, "instrument");
        open.execute("mix.instrument", &json!({"track": o.0, "plugin": "subtractive_synth", "params": {"cutoff": 12_000}})).unwrap();
        let (quiet, loud) = (rms_of_a_note(&mut closed, t, 2), rms_of_a_note(&mut open, o, 2));
        assert!(loud > quiet * 3.0, "cutoff 12000 plays a high note much louder than 200: {loud} vs {quiet}");
        // Values are clamped into range; the instrument starts from its defaults for the rest.
        let mut e = Engine::default();
        let t = track(&mut e, "instrument");
        e.execute("mix.instrument", &json!({"track": t.0, "plugin": "subtractive_synth", "params": {"cutoff": 1.0e9}})).unwrap();
        let ins = e.session().track(t).and_then(|tr| tr.instrument.clone()).unwrap();
        assert_eq!(ins.params.get("cutoff"), Some(&20_000.0));
        assert_eq!(ins.params.len(), soundcraft_dsp::plugin_info("subtractive_synth").map(|p| p.params.len()).unwrap());

        // Nothing is accepted and then ignored: a parameter beside `plugin`, an unknown id, a value
        // that is not a number and a `params` that is not an object are errors, and change nothing.
        let mut e = Engine::default();
        let t = track(&mut e, "instrument");
        e.execute("mix.instrument_param", &json!({"track": t.0, "param": "cutoff", "value": 777})).unwrap();
        let before = e.session().track(t).and_then(|tr| tr.instrument.clone());
        let depth = e.revision;
        for bad in [
            json!({"track": t.0, "plugin": "drum_synth", "cutoff": 200}),
            json!({"track": t.0, "plugin": "drum_synth", "params": {"nope": 1}}),
            json!({"track": t.0, "plugin": "drum_synth", "params": {"decay": "long"}}),
            json!({"track": t.0, "plugin": "drum_synth", "params": 3}),
        ] {
            let err = e.execute("mix.instrument", &bad).unwrap_err().to_string();
            assert!(!err.is_empty(), "{bad}");
            assert_eq!(e.session().track(t).and_then(|tr| tr.instrument.clone()), before, "{bad}: the instrument is untouched");
            assert_eq!(e.revision, depth, "{bad}: nothing was recorded");
        }
        let err = e.execute("mix.instrument", &json!({"track": t.0, "plugin": "drum_synth", "cutoff": 200})).unwrap_err().to_string();
        assert!(err.contains("cutoff") && err.contains("params"), "{err}");
    }

    #[test]
    fn instrument_param_and_instrument_accept_cutoff_as_text() {
        let mut e = Engine::default();
        let t = track(&mut e, "instrument");
        let r = e.execute("mix.instrument_param", &json!({"track": t.0, "param": "cutoff", "value": "5000"})).unwrap();
        assert_eq!(r["value"], 5000.0);
        let stored = e.session().track(t).and_then(|tr| tr.instrument.as_ref()).and_then(|i| i.params.get("cutoff").copied());
        assert_eq!(stored, Some(5000.0));

        e.execute("mix.instrument", &json!({"track": t.0, "plugin": "subtractive_synth", "params": {"cutoff": "5000"}})).unwrap();
        let stored = e.session().track(t).and_then(|tr| tr.instrument.as_ref()).and_then(|i| i.params.get("cutoff").copied());
        assert_eq!(stored, Some(5000.0));
    }

    #[test]
    fn refuses_effects_unknown_plugins_and_other_track_kinds() {
        crate::cmd::clap::leave_out_system_plugin_folders();
        let mut e = Engine::default();
        let inst = track(&mut e, "instrument");
        let audio = track(&mut e, "audio");
        assert!(e.execute("mix.instrument", &json!({"track": inst.0, "plugin": "eq_7band"})).is_err(), "an effect");
        assert!(e.execute("mix.instrument", &json!({"track": inst.0, "plugin": "vst3:00000000000000000000000000000000"})).is_err());
        assert!(e.execute("mix.instrument", &json!({"track": inst.0})).is_err(), "no plugin");
        assert!(e.execute("mix.instrument", &json!({"track": audio.0, "plugin": "drum_synth"})).is_err(), "an audio track");
        assert_eq!(instrument_of(&e, inst).as_deref(), Some("subtractive_synth"));
        assert_eq!(instrument_of(&e, audio), None);
    }

    fn stored_param(e: &Engine, t: TrackId, id: &str) -> Option<f32> {
        e.session().track(t).and_then(|tr| tr.instrument.as_ref()).and_then(|ins| ins.params.get(id).copied())
    }

    /// "Cutoff" is the name; the id is "cutoff". The session stores the id.
    #[test]
    fn instrument_parameters_are_set_by_name() {
        let mut e = Engine::default();
        let t = track(&mut e, "instrument");
        let r = e.execute("mix.instrument_param", &json!({"track": t.0, "param": "Cutoff", "value": 4000})).unwrap();
        assert_eq!(r["param"], "cutoff");
        assert_eq!(r["id"], "cutoff");
        assert_eq!(r["name"], "Cutoff");
        assert_eq!(r["value"], 4000.0);
        assert_eq!(stored_param(&e, t, "cutoff"), Some(4000.0));
        assert!(!e.session().track(t).unwrap().instrument.as_ref().unwrap().params.contains_key("Cutoff"));

        e.execute("mix.instrument", &json!({"track": t.0, "plugin": "subtractive_synth", "params": {"Cutoff": 1800, "Filter Env": -20}})).unwrap();
        assert_eq!(stored_param(&e, t, "cutoff"), Some(1800.0));
        assert_eq!(stored_param(&e, t, "filter_env_amount"), Some(-20.0));

        e.execute("mix.instrument_param", &json!({"track": t.0, "param": "cutoff", "value": 777})).unwrap();
        let before = e.session().track(t).and_then(|tr| tr.instrument.clone());
        let depth = e.revision;
        let dup =
            e.execute("mix.instrument", &json!({"track": t.0, "plugin": "subtractive_synth", "params": {"cutoff": 100, "Cutoff": 200}})).unwrap_err();
        assert!(dup.to_string().contains("both set") && dup.to_string().contains("Cutoff (cutoff)"), "{dup}");
        assert_eq!(e.session().track(t).and_then(|tr| tr.instrument.clone()), before);
        assert_eq!(e.revision, depth);

        let err = e
            .execute("mix.instrument", &json!({"track": t.0, "plugin": "subtractive_synth", "params": {"Cutoff": 100, "not-a-param": 1}}))
            .unwrap_err();
        assert!(err.to_string().contains("not-a-param is not a parameter of"), "{err}");
        assert_eq!(e.session().track(t).and_then(|tr| tr.instrument.clone()), before);
        assert_eq!(stored_param(&e, t, "cutoff"), Some(777.0));
        assert_eq!(e.revision, depth);
    }

    /// A MIDI track takes an instrument as an instrument track does, undoably, and the mixer plays it.
    #[test]
    fn a_midi_tracks_instrument_plays_and_undoes() {
        let mut e = Engine::default();
        let t = track(&mut e, "midi");
        assert_eq!(instrument_of(&e, t), None, "a MIDI track starts without an instrument");
        e.execute("mix.instrument", &json!({"track": t.0, "plugin": "subtractive_synth"})).unwrap();
        assert_eq!(instrument_of(&e, t).as_deref(), Some("subtractive_synth"));
        e.execute("edit.undo", &json!({})).unwrap();
        assert!(e.session().track(t).is_some() && instrument_of(&e, t).is_none(), "undo takes the instrument away again");
        let silent = rms_of_a_note(&mut e, t, 1);
        e.execute("mix.instrument", &json!({"track": t.0, "plugin": "subtractive_synth"})).unwrap();
        let played = rms_of_a_note(&mut e, t, 1);
        assert!(played > silent + 1e-3, "the MIDI track's instrument sounds: {silent} -> {played}");
    }

    /// *Track › Commit* did nothing for a MIDI track, whose instrument sounds as that of an instrument track does.
    #[test]
    fn committing_a_midi_track_keeps_the_sound_of_its_instrument() {
        let mut e = Engine::default();
        let t = track(&mut e, "midi");
        let commit = |e: &mut Engine| e.execute("track.commit", &json!({"tracks": [t.0]})).unwrap()["tracks"].clone();
        rms_of_a_note(&mut e, t, 1);
        assert_eq!(commit(&mut e), json!([]), "without an instrument there is no sound to commit");
        e.execute("mix.instrument", &json!({"track": t.0, "plugin": "subtractive_synth"})).unwrap();
        let sound = |e: &Engine| soundcraft_mix::render_range(e.session(), Range::new(0, 96_000), 1024);
        let before = sound(&e);
        let committed = commit(&mut e);
        assert_eq!(committed.as_array().map(Vec::len), Some(1), "{committed}");
        assert!(e.session().track(t).unwrap().inactive, "the audio track plays instead of the MIDI track");
        let after = sound(&e);
        let loudest = before.iter().flatten().fold(0.0f32, |max, x| max.max(x.abs()));
        assert!(loudest > 0.01, "the note sounds: {loudest}");
        let apart = before.iter().flatten().zip(after.iter().flatten()).fold(0.0f32, |max, (a, b)| max.max((a - b).abs()));
        assert!(apart < loudest * 0.005, "{apart} of {loudest}");
    }

    /// The committed track has the instrument's main output only, so tracks on the other outputs fall silent: Commit names
    /// them (#1549).
    #[test]
    fn committing_an_instrument_names_the_tracks_on_its_other_outputs() {
        let mut e = Engine::default();
        let kit = track(&mut e, "instrument");
        let bell = track(&mut e, "audio");
        rms_of_a_note(&mut e, kit, 1);
        e.execute("track.input", &json!({"tracks": [bell.0], "input": format!("inst:{}:1", kit.0)})).unwrap();
        let name = e.session().track(bell).unwrap().name.clone();
        let reply = e.execute("track.commit", &json!({"tracks": [kit.0]})).unwrap();
        assert_eq!(reply["silent_inputs"], json!([name]), "{reply}");
        assert!(reply["warning"].as_str().is_some_and(|w| w.contains(&name)));
    }

    /// Instrument and MIDI tracks both have an instrument slot, so an instrument goes between any
    /// two of them (#2886).
    #[test]
    fn an_instrument_moves_or_copies_to_another_instrument_or_midi_track_in_one_undo_step() {
        for (from, to) in [("instrument", "instrument"), ("instrument", "midi"), ("midi", "instrument"), ("midi", "midi")] {
            let mut e = Engine::default();
            let (a, b) = (track(&mut e, from), track(&mut e, to));
            e.execute("mix.instrument", &json!({"track": a.0, "plugin": "subtractive_synth", "params": {"cutoff": 300}})).unwrap();
            e.execute("mix.instrument", &json!({"track": b.0, "plugin": "drum_synth"})).unwrap();
            e.session_mut().track_mut(a).unwrap().instrument.as_mut().unwrap().set_state_bytes(b"a plugin's own state");
            let on = |e: &Engine, t: TrackId| e.session().track(t).and_then(|t| t.instrument.clone());
            let (synth, drums) = (on(&e, a), on(&e, b));
            let steps = e.undo_history().len();
            e.execute("mix.instrument_transfer", &json!({"track": a.0, "to_track": b.0})).unwrap();
            assert_eq!(e.undo_history().len(), steps + 1, "{from} to {to}");
            assert_eq!((on(&e, a), on(&e, b)), (None, synth.clone()), "{from} to {to}: moved with its settings and state");
            e.execute("edit.undo", &json!({})).unwrap();
            assert_eq!((on(&e, a), on(&e, b)), (synth.clone(), drums), "{from} to {to}: Undo restores both tracks");
            e.execute("mix.instrument_transfer", &json!({"track": a.0, "to_track": b.0, "copy": true})).unwrap();
            assert_eq!((on(&e, a), on(&e, b)), (synth.clone(), synth), "{from} to {to}: a copy keeps the original");
        }
    }

    /// The track's automation, and what it shows.
    fn automation(e: &Engine, t: TrackId) -> (Vec<(String, Vec<f32>)>, String) {
        let tr = e.session().track(t).unwrap();
        let lane = |l: &soundcraft_model::AutomationLane| (soundcraft_model::auto_param_label(&l.param), l.points.iter().map(|p| p.value).collect());
        (tr.automation.iter().map(lane).collect(), tr.view.clone())
    }

    fn automate(e: &mut Engine, t: TrackId, param: &str, value: f32) {
        e.execute("automation.set_point", &json!({"track": t.0, "param": param, "at": 100, "value": value})).unwrap();
    }

    #[test]
    fn another_instrument_does_not_follow_the_automation_of_the_one_it_replaces() {
        let mut e = Engine::default();
        let t = track(&mut e, "instrument");
        e.execute("mix.instrument", &json!({"track": t.0, "plugin": "subtractive_synth"})).unwrap();
        automate(&mut e, t, "volume", -3.0);
        automate(&mut e, t, "plugin:instrument:level", -30.0);
        e.execute("track.view", &json!({"tracks": [t.0], "view": "plugin:instrument:level"})).unwrap();
        let before = automation(&e, t);
        e.execute("mix.instrument", &json!({"track": t.0, "plugin": "subtractive_synth"})).unwrap();
        assert_eq!(automation(&e, t), before, "the same instrument again has the same parameters");
        e.execute("mix.instrument", &json!({"track": t.0, "plugin": "drum_synth"})).unwrap();
        assert_eq!(automation(&e, t), (vec![("volume".into(), vec![-3.0])], "volume".into()), "the drums have a level too, but not this one");
        assert!(e.undo());
        assert_eq!(automation(&e, t), before);
    }

    #[test]
    fn a_moved_or_copied_instrument_takes_its_automation_along() {
        for copy in [false, true] {
            let mut e = Engine::default();
            let (a, b) = (track(&mut e, "instrument"), track(&mut e, "midi"));
            // The same instrument on both, with automation of its own on each.
            for (t, cutoff) in [(a, 300.0), (b, 5000.0)] {
                e.execute("mix.instrument", &json!({"track": t.0, "plugin": "subtractive_synth"})).unwrap();
                automate(&mut e, t, "plugin:instrument:cutoff", cutoff);
            }
            automate(&mut e, b, "plugin:instrument:resonance", 90.0);
            e.execute("track.view", &json!({"tracks": [a.0], "view": "plugin:instrument:cutoff"})).unwrap();
            let (on_a, on_b) = (automation(&e, a), automation(&e, b));
            e.execute("mix.instrument_transfer", &json!({"track": a.0, "to_track": b.0, "copy": copy})).unwrap();
            if copy {
                assert_eq!((automation(&e, a), automation(&e, b)), (on_a.clone(), (on_a.0.clone(), on_b.1.clone())));
            } else {
                assert_eq!((automation(&e, a), automation(&e, b)), ((Vec::new(), "volume".into()), on_a.clone()), "the lane on show goes along");
            }
            assert!(e.undo());
            assert_eq!((automation(&e, a), automation(&e, b)), (on_a, on_b), "copy: {copy}");
        }
    }

    /// FredApps' case on #659 for instruments: a copied instrument is a state given on purpose, so
    /// the destination's state generation changes (its live instance is replaced), and Undo
    /// restores the generation that went with the document. Picking an instrument does the same.
    #[test]
    fn a_copied_instrument_gets_a_new_state_generation_that_undo_restores() {
        let slot = soundcraft_mix::INSTRUMENT_SLOT;
        let mut e = Engine::default();
        let (a, b) = (track(&mut e, "instrument"), track(&mut e, "instrument"));
        for t in [a, b] {
            e.execute("mix.instrument", &json!({"track": t.0, "plugin": "subtractive_synth"})).unwrap();
        }
        let before = e.state_generation(b, slot);
        e.execute("mix.instrument_transfer", &json!({"track": a.0, "to_track": b.0, "copy": true})).unwrap();
        let after = e.state_generation(b, slot);
        assert_ne!(after, before);
        e.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(e.state_generation(b, slot), before);
        e.execute("edit.redo", &json!({})).unwrap();
        assert_eq!(e.state_generation(b, slot), after);
        e.execute("mix.instrument", &json!({"track": b.0, "plugin": "subtractive_synth"})).unwrap();
        assert_ne!(e.state_generation(b, slot), after, "re-picking the instrument starts a new instance");
    }

    #[test]
    fn an_instrument_goes_only_to_another_instrument_or_midi_track() {
        let mut e = Engine::default();
        let (a, empty, midi) = (track(&mut e, "instrument"), track(&mut e, "instrument"), track(&mut e, "midi"));
        e.execute("mix.instrument", &json!({"track": a.0, "plugin": "drum_synth"})).unwrap();
        // A new instrument track has an instrument; this one has had it taken away.
        e.session_mut().track_mut(empty).unwrap().instrument = None;
        let mut refused = vec![json!({"track": a.0, "to_track": a.0}), json!({"track": a.0})];
        for kind in ["audio", "aux", "master", "folder"] {
            let other = track(&mut e, kind);
            // Even a track of another kind that holds an instrument (a file can say so) gives none away.
            e.session_mut().track_mut(other).unwrap().instrument = Some(Insert::new("drum_synth"));
            refused.push(json!({"track": a.0, "to_track": other.0}));
            refused.push(json!({"track": other.0, "to_track": a.0}));
        }
        let state = |e: &Engine| (e.session().tracks.iter().map(|t| t.instrument.clone()).collect::<Vec<_>>(), e.undo_history());
        let before = state(&e);
        for bad in refused {
            assert!(e.execute("mix.instrument_transfer", &bad).is_err(), "{bad}");
            assert_eq!(state(&e), before, "{bad}: a refusal changes nothing");
        }
        // An empty slot has the same refusal on both kinds of track.
        let [none, midi_none] =
            [empty, midi].map(|t| e.execute("mix.instrument_transfer", &json!({"track": t.0, "to_track": a.0})).unwrap_err().to_string());
        assert_eq!(none, midi_none);
        assert!(none.contains("has no instrument"), "{none}");
        assert_eq!(state(&e), before, "an empty slot changes nothing");
    }

    /// An instrument transfer names the instrument it would move and the one it would replace, so
    /// a host stores their live state (and refuses when it can't) first: Undo brings the replaced
    /// one back with the state it last stored (FredApps on #2519). A transfer the command would
    /// refuse names none.
    #[test]
    fn an_instrument_transfer_names_the_instruments_it_moves_and_replaces() {
        let slot = soundcraft_mix::INSTRUMENT_SLOT;
        let mut e = Engine::default();
        let (keys, bass, audio) = (track(&mut e, "instrument"), track(&mut e, "instrument"), track(&mut e, "audio"));
        let named =
            |e: &Engine, from: TrackId, to: TrackId| e.plugin_slots_moved("mix.instrument_transfer", &json!({"track": from.0, "to_track": to.0}));
        let moved = |e: &Engine, to: TrackId| named(e, keys, to);
        assert_eq!(moved(&e, bass), vec![(keys, slot), (bass, slot)], "both instruments");
        assert!(moved(&e, keys).is_empty(), "the track it is already on");
        assert!(moved(&e, audio).is_empty(), "not an instrument or MIDI track");
        let seq = track(&mut e, "midi");
        assert!(named(&e, seq, bass).is_empty(), "a MIDI track without an instrument has nothing to move");
        e.execute("mix.instrument", &json!({"track": seq.0, "plugin": "drum_synth"})).unwrap();
        assert_eq!(moved(&e, seq), vec![(keys, slot), (seq, slot)], "onto a MIDI track's instrument (#2886)");
        assert_eq!(named(&e, seq, bass), vec![(seq, slot), (bass, slot)], "from a MIDI track");
        let held = e.session_mut().track_mut(bass).unwrap().instrument.take();
        assert_eq!(moved(&e, bass), vec![(keys, slot)], "an empty destination replaces nothing");
        e.session_mut().track_mut(bass).unwrap().instrument = held;
        e.session_mut().track_mut(keys).unwrap().instrument = None;
        assert!(moved(&e, bass).is_empty(), "nothing to move, so nothing is replaced");
    }

    /// A copy flag that isn't true or false is refused before either instrument or the undo
    /// history changes, and the instrument isn't named as moving.
    #[test]
    fn a_malformed_copy_flag_moves_no_instrument() {
        let mut e = Engine::default();
        let (a, b) = (track(&mut e, "instrument"), track(&mut e, "instrument"));
        e.execute("mix.instrument", &json!({"track": a.0, "plugin": "subtractive_synth", "params": {"cutoff": 300}})).unwrap();
        e.execute("mix.instrument", &json!({"track": b.0, "plugin": "drum_synth"})).unwrap();
        let state = |e: &Engine| {
            let on = |t: TrackId| e.session().track(t).and_then(|t| t.instrument.clone());
            (on(a), on(b), e.undo_history())
        };
        let before = state(&e);
        for flag in [json!("true"), json!("false"), json!(1), serde_json::Value::Null] {
            let p = json!({"track": a.0, "to_track": b.0, "copy": flag});
            assert!(e.plugin_slots_moved("mix.instrument_transfer", &p).is_empty(), "{flag} names nothing");
            assert!(e.execute("mix.instrument_transfer", &p).is_err(), "{flag} is refused");
            assert_eq!(state(&e), before, "{flag} changes nothing");
        }
    }
}
