//! Mixer, insert, send and automation commands.
use super::{
    CommandSpec, always, bad, bool_or, f32_or, has_range, has_selection, has_tracks, i64_or, param_id, position_param, range_param,
    sample_time_param_raw, str_param, track_param, tracks_required, validate_automation_target,
};

use super::track::output_path_route;
use crate::{Engine, EngineError, Result, cmd, record_safe as safe};
use serde_json::{Value, json};
use soundcraft_model::{
    AutoParam, AutomationKind, AutomationLane, AutomationMode, INSERT_SLOTS, Insert, Route, SEND_SLOTS, SendSlot, Session, TrackId, TrackKind,
    TrackPlugins,
};

/// Commands for mixer controls, with live input toggles kept outside document history.
pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(
            "mix.volume",
            "Set Volume",
            [],
            None,
            "{tracks?, db: -144..12 | delta_db, level?: fader|play|record (default fader: the record level of a record-enabled audio track unless Link Record and Play Faders is on; record on a MIDI, instrument, aux or other non-audio track, or with Link on, moves its play level), group_from_db?: displayed level for one absolute target, group_levels?: [{track, db: the level a member of its group moves from}] (one target only)}",
            has_selection,
            volume
        ),
        cmd!("mix.pan", "Set Pan", [], None, "{tracks?, pan: -1..1, index?: 0|1 (stereo: required, 0 = left, 1 = right)}", has_selection, pan),
        cmd!("mix.mute", "Mute", [], Some("Shift+M"), "{tracks?, value?: bool}", has_selection, mute),
        cmd!("mix.solo", "Solo", [], Some("Shift+S"), "{tracks?, value?: bool, exclusive?: bool}", has_selection, solo),
        cmd!("mix.solo_safe", "Solo Safe", [], None, "{tracks?, value?: bool} — refused for a track soloed in AFL or PFL", has_selection, solo_safe),
        cmd!("mix.clear_solos", "Clear All Solos", [], None, "{}", always, |e, _| {
            // With nothing soloed there's nothing to undo: leave the document, and so Redo, alone.
            if !e.session().tracks.iter().any(|t| t.mixer.solo) {
                return Ok(json!({}));
            }
            for t in &mut e.session_mut().tracks {
                t.mixer.solo = false
            }
            Ok(json!({}))
        }),
        cmd!("mix.clear_mutes", "Clear All Mutes", [], None, "{}", always, |e, _| {
            for t in &mut e.session_mut().tracks {
                t.mixer.mute = false
            }
            Ok(json!({}))
        }),
        cmd!(
            noundo "mix.record_arm",
            "Record Enable",
            [],
            Some("Shift+R"),
            "{tracks?, value?: bool, follow_groups?: true} — follow_groups: false changes only the listed tracks. Tracks in Record Safe are left out and listed as `record_safe`; when all of `tracks` that can record are, the call is refused, unless `value` is false. While recording, an audio track keeps its record enable and is listed as `unchanged`; a call that would change only audio tracks is refused",
            has_selection,
            record_arm
        ),
        cmd!(
            "mix.record_safe",
            "Record Safe",
            [],
            None,
            "{tracks?, value?: bool} — a track in Record Safe can't be record-enabled; one that is leaves record, but a take it is recording goes on to the end of the pass",
            has_selection,
            record_safe
        ),
        cmd!(
            noundo "mix.input_monitor",
            "Input Monitoring",
            [],
            Some("Shift+I"),
            "{tracks?, value?: bool, follow_groups?: true} — follow_groups: false changes only the listed tracks",
            has_selection,
            |e, p| toggle_runtime(e, p, "mix.input_monitor", "input_monitor", |tr, v| tr.mixer.input_monitor = v, |tr| tr.mixer.input_monitor)
        ),
        cmd!(
            "mix.phase_invert",
            "Phase Invert",
            [],
            None,
            "{tracks?, value?: bool} — not for Master, VCA or video tracks",
            has_selection,
            |e, p| {
                let tracks = tracks_with_input_trim(e, "mix.phase_invert", p)?;
                let set = |s: &mut Session, t, v| {
                    if let Some(tr) = s.track_mut(t) {
                        tr.mixer.phase_invert = v
                    }
                };
                toggle_tracks(e, p, &tracks, set, |tr| tr.mixer.phase_invert)
            }
        ),
        cmd!("mix.trim", "Input Trim", [], None, "{tracks?, db} — not for Master, VCA or video tracks", has_selection, |e, p| {
            let tracks = tracks_with_input_trim(e, "mix.trim", p)?;
            let db = (p.get("db").and_then(Value::as_f64).filter(|v| v.is_finite()).ok_or_else(|| bad("mix.trim", "`db` (number) required"))? as f32)
                .clamp(-144.0, 24.0);
            let s = e.session_mut();
            for t in tracks {
                if let Some(tr) = s.track_mut(t) {
                    tr.mixer.trim_db = db
                }
            }
            Ok(json!({"db": db}))
        }),
        cmd!(
            "mix.automation_mode",
            "Automation Mode",
            [],
            None,
            "{tracks?, mode: off|read|touch|latch|touch/latch|write|trim}",
            has_selection,
            automation_mode
        ),
        cmd!(
            "mix.insert",
            "Insert Plugin",
            [],
            None,
            "{track? | tracks?: [ids] | \"selected\" | \"all\", slot?: index from 0 | letter from a, plugin: id, params?: {key: id (a numeric id as its decimal string, e.g. \"1575\": JSON keys are strings), or name (case-insensitive; ids win): value}} → one track: {track, slot, plugin, widened}; tracks: {plugin, slot, inserted: [{track, name, slot, format}], skipped: [{track, name, reason}]}. A mono aux becomes stereo (`widened`) with a mono-in, stereo-out plugin. value: number (the stored value, as `value` in mix.plugin_params), or text in the units `display` shows: a Toggle/Choice label, a hosted plugin's own text (e.g. \"29\" for 29 ms where the stored value is 0.028), or a built-in's display (e.g. \"-3 dB\", \"1.2 kHz\"); text that needs the plugin's own parsing uses the live instance when the app has that plugin loaded in the slot (one track only), and otherwise (CLI, MCP without the app) instantiates it temporarily; the desktop app, and an MCP connection to it (`soundcraft-cli mcp --connect`), never loads a plugin just to read text and refuses it until the plugin runs in the slot (right after an insert it does not yet; a number always works). Unknown keys and invalid values are errors; two keys that resolve to the same id are an error and nothing is stored.",
            has_selection,
            insert
        ),
        cmd!("mix.insert_remove", "Remove Insert", [], None, "{track?, slot}", has_selection, insert_remove),
        cmd!(
            "mix.insert_bypass",
            "Bypass Insert",
            [],
            None,
            "{track? (absent: the first selected track) | tracks?: [ids] | \"selected\" | \"all\", slot | slots: [index from 0 | letter from a], value?: bool (set all; absent flips each)} (empty slots are skipped)",
            has_selection,
            insert_bypass
        ),
        cmd!(
            "mix.insert_active",
            "Make Insert Active or Inactive",
            [],
            None,
            "{track? | tracks?: [one track] (absent: the first selected track), slot, value?: bool (absent: the other state)}. One track at a time. An inactive plugin keeps its place, settings and automation, but isn't run and adds no latency. Its bypass state is kept beside it",
            has_selection,
            insert_active
        ),
        cmd!(
            "mix.insert_param",
            "Set Plugin Parameter",
            [],
            None,
            "{track?, slot: 0..9 | a..j | \"instrument\", param: id, number, or name (case-insensitive; ids win), value: number (the stored value, as `value` in mix.plugin_params), or text in the units `display` shows: a Toggle/Choice label, a hosted plugin's own text (e.g. \"29\" for 29 ms where the stored value is 0.028), or a built-in's display (e.g. \"-3 dB\", \"1.2 kHz\"); text that needs the plugin's own parsing uses the live instance when the app has that plugin loaded in the slot, and otherwise (CLI, MCP without the app) instantiates it temporarily; the desktop app, and an MCP connection to it (`soundcraft-cli mcp --connect`), never loads a plugin just to read text and refuses it until the plugin runs in the slot (right after an insert it does not yet; a number always works)}. The session stores the id.",
            has_selection,
            insert_param
        ),
        cmd!(
            "mix.insert_params",
            "Set Plugin Parameters",
            [],
            None,
            "{track?, slot: 0..9 | a..j | \"instrument\", params: {key: id (a numeric id as its decimal string, e.g. \"1575\": JSON keys are strings), or name (case-insensitive; ids win): value}, preset?: name}. value: number (the stored value, as `value` in mix.plugin_params), or text in the units `display` shows: a Toggle/Choice label, a hosted plugin's own text (e.g. \"29\" for 29 ms where the stored value is 0.028), or a built-in's display (e.g. \"-3 dB\", \"1.2 kHz\"); text that needs the plugin's own parsing uses the live instance when the app has that plugin loaded in the slot, and otherwise (CLI, MCP without the app) instantiates it temporarily; the desktop app, and an MCP connection to it (`soundcraft-cli mcp --connect`), never loads a plugin just to read text and refuses it until the plugin runs in the slot (right after an insert it does not yet; a number always works). Every key is resolved before anything is stored. Unknown keys, invalid values and two keys that resolve to the same id are errors; nothing is stored if any key fails. `preset` names the settings in the insert; a Captured Amp that plays a file keeps the file's name.",
            has_selection,
            insert_params
        ),
        cmd!(
            live "mix.insert_audition",
            "Audition Plugin Band",
            [],
            None,
            "{track?, insert: slot, band?: 1..} — solo a band for listening, over the stored solo: no Undo step, not saved; moves with Move Insert, ends if the insert is removed or replaced. Without `band`, stops. Returns its `id`",
            has_selection,
            insert_audition
        ),
        cmd!("mix.insert_move", "Move Insert", [], None, "{track?, from, to}", has_selection, insert_move),
        cmd!(
            "mix.insert_copy",
            "Copy Insert",
            [],
            None,
            "{track?, from, to_track? (default: track), to? (default: first free slot)} copies the insert with its settings (parameters, bypass, preset and a hosted plugin's stored state); a plugin already in the target slot is replaced",
            has_selection,
            insert_copy
        ),
        cmd!(
            "mix.send_copy",
            "Copy Send",
            [],
            None,
            "{track?, from, to_track? (default: track), to? (default: first free slot)} copies the send with its destination, level, pan, mute and pre/post setting; a send already in the target slot is replaced",
            has_selection,
            send_copy
        ),
        cmd!(
            "mix.insert_transfer",
            "Move or Copy Insert",
            [],
            None,
            "{track?, slot, to_track?, to_slot, copy?: false}: moves (or copies) an insert with its settings, plugin state and automation, replacing whatever `to_slot` holds → {track, slot, widened: a mono aux became stereo}",
            has_selection,
            insert_transfer
        ),
        cmd!(
            "mix.send_transfer",
            "Move or Copy Send",
            [],
            None,
            "{track?, slot, to_track?, to_slot, copy?: false}: moves (or copies) a send with its bus, level, pan, pre/post, mute and automation, replacing whatever `to_slot` holds; refused when the receiving track would feed itself",
            has_selection,
            send_transfer::send_transfer
        ),
        cmd!(
            "mix.send",
            "Assign Send",
            [],
            None,
            "{track?, slot?: 0..9|a..j, bus: name | output: main|output path, level_db?: -144..12, default -144 (silent; kept when re-targeting), pre_fader?: false}",
            has_selection,
            send
        ),
        cmd!(
            "mix.headphone_mix",
            "Headphone Mix",
            [],
            None,
            "{tracks?, output: output path, reset?: false}: a mix of its own on that output, for a performer's headphones. Each track gets a pre-fader send there at the level, pan and mute it has in the main mix at the playhead, so the main faders don't change it afterwards. A record-enabled audio track starts at its record level, without its volume automation, unless Link Record and Play Faders is on. A solo isn't counted, a mono instrument track starts in the middle, a track that plays only on other outputs starts as it is on the one where it is loudest, and a track that plays nowhere starts at its own fader and mute. A submix's pan and inserts aren't copied. A send that is already there keeps its level unless `reset` → {output, sends: [{track, slot, kept}], left_out: [{track, name, why}]}, and with the window open `available`: whether the audio device in use has that output",
            has_selection,
            headphone_mix::headphone_mix
        ),
        cmd!(
            "track.route_to_track",
            "Route to Track",
            [],
            None,
            "{track?, tracks?: [track] (each goes there), destination: track, slot?: 0..9|a..j (a send; the output when omitted), level_db?: new send level} (through the destination's input bus, or a new bus named after it)",
            has_selection,
            route_to_track::route_to_track
        ),
        cmd!("mix.send_remove", "Remove Send", [], None, "{track?, slot}", has_selection, |e, p| {
            let (t, slot) = track_slot(e, p, "mix.send_remove", SEND_SLOTS)?;
            if e.session_mut().track_mut(t).is_some_and(|tr| empty_send_slot(tr, slot)) {
                e.replace_send(t, slot);
            }
            Ok(json!({}))
        }),
        cmd!(
            "mix.send_level",
            "Send Level",
            [],
            None,
            "{track?, slot, db?, pan?, mute?, pre_fader?, group_from_db?: the displayed level that `db` moves from, for the linked sends, group_levels?: [{track, db: the level a linked send moves from}]}",
            has_selection,
            send_level
        ),
        cmd!(
            "mix.new_bus",
            "New Bus",
            [],
            None,
            "{name, format?: stereo} — name may not be one routing reads as a built-in route (none, no input, no output, main, out 1-2, master, any case) or an output path's name",
            always,
            |e, p| {
                let name = str_param(p, "name").filter(|n| !n.trim().is_empty()).ok_or_else(|| bad("mix.new_bus", "`name` required"))?.to_string();
                // Routing reads these as built-in routes, so a bus named so could never be picked.
                if super::track::built_in_route(name.trim()).is_some() {
                    return Err(super::track::built_in_route_name_error("mix.new_bus", name.trim()));
                }
                // A route names a bus or an output path (`track.output`), so one name cannot be both.
                if e.session().outputs.iter().any(|path| path.name.eq_ignore_ascii_case(name.trim())) {
                    return Err(bad("mix.new_bus", format!("an output path named `{name}` exists")));
                }
                let fmt =
                    str_param(p, "format").and_then(soundcraft_model::ChannelFormat::from_id).unwrap_or(soundcraft_model::ChannelFormat::Stereo);
                let id = e.session_mut().add_bus(&name, fmt);
                Ok(json!({"bus": id}))
            }
        ),
        cmd!(
            "automation.set_point",
            "Add Automation Breakpoint",
            [],
            None,
            "{track?, param: volume|pan|pan2 (a stereo track's right panner)|mute|send_a_level|plugin:a:<id or name>|plugin:instrument:<id or name>, at, value, from?}. Plugin keys: id, number, or name (case-insensitive; ids win), at most 200 characters. A known plugin stores the id. An empty slot, or a plugin whose parameters aren't known here (not installed), keeps the key as given (case and inner spacing kept).",
            has_selection,
            set_point
        ),
        cmd!("automation.remove_point", "Remove Automation Breakpoint", [], None, "{track?, param, at}", has_selection, remove_point),
        cmd!(
            "automation.write_range",
            "Write Automation",
            [],
            None,
            "{track?, param: volume|pan|mute|send_a_level|plugin:a:<id or name>|plugin:instrument:<id or name>, start?, end?, value}. Plugin keys: id, number, or name (case-insensitive; ids win), at most 200 characters. A known plugin stores the id. An empty slot, or a plugin whose parameters aren't known here (not installed), keeps the key as given (case and inner spacing kept).",
            has_selection,
            write_range
        ),
        cmd!(
            "automation.clear",
            "Clear Automation",
            [],
            None,
            "{track?, param?: volume|pan|mute|send_a_level|plugin:a:<id or name>|plugin:instrument:<id or name>, start?, end?, length?}. Plugin keys: id, number, or name (case-insensitive; ids win), at most 200 characters. A known plugin stores the id. An empty slot, or a plugin whose parameters aren't known here (not installed), keeps the key as given (case and inner spacing kept). Without start, end or length, a track the edit selection is on is cleared within the selected time, if there is any; otherwise the whole lane is cleared.",
            has_selection,
            clear_lane
        ),
        cmd!(
            "automation.trim",
            "Trim Automation",
            [],
            None,
            "{track?, param: as for automation.write_range, not mute, delta, start?, end?} — moves the values up or down by delta (dB, or the parameter's own unit), within the parameter's range. With start and end only between them, with breakpoints at both ends so that the rest stays; without, the whole lane, whatever is selected",
            has_selection,
            trim_lane
        ),
        cmd!("automation.thin", "Thin", ["Edit", "Automation"], Some("Cmd+Alt+T"), "{tracks?, tolerance?: 0.1}", has_selection, |e, p| thin(
            e, p, false
        )),
        cmd!("automation.thin_all", "Thin All", ["Edit", "Automation"], None, "{tolerance?: 0.1}", has_tracks, |e, p| thin(e, p, true)),
        cmd!("automation.write_to_current", "Write to Current", ["Edit", "Automation"], Some("Cmd+/"), "{tracks?}", has_range, |e, p| write_current(
            e, p, false
        )),
        cmd!(
            "automation.write_to_all",
            "Write to All Enabled",
            ["Edit", "Automation"],
            Some("Cmd+Alt+/"),
            "{tracks?} (skips the parameters automation.enable switched off) → {left_out?: [name] of plugins switched off after a crash (plugins.load_again loads them), whose lanes stay as they are}",
            has_range,
            |e, p| { write_current(e, p, true) }
        ),
        cmd!(
            noundo "automation.enable",
            "Enable Automation Parameter",
            [],
            None,
            "{param: volume|pan|mute|send level|send pan|send mute|plugin, value?: bool} (toggles when omitted) — whether automation.write_to_all, edit.automation_trim_to_all and edit.automation_glide_to_all change the parameter's lanes, and for volume and send level whether a Write, Touch or Latch pass does; saved with the session",
            always,
            enable
        ),
        cmd!(
            "automation.volume_to_clip_gain",
            "Convert Volume Automation to Clip Gain",
            ["Edit", "Automation"],
            None,
            "{tracks?} — only audio tracks, as other clips don't play clip gain",
            has_range,
            vol_to_clip_gain
        ),
        cmd!(
            "automation.clip_gain_to_volume",
            "Convert Clip Gain to Volume Automation",
            ["Edit", "Automation"],
            None,
            "{tracks?} — what the volume can't play, over 12 dB, stays as clip gain; only audio tracks, as other clips don't play clip gain; refused for a track in Off or Write, which doesn't play its volume automation",
            has_range,
            clip_gain_to_vol
        ),
        cmd!(
            "automation.copy_to_send",
            "Copy to Send...",
            ["Edit", "Automation"],
            Some("Cmd+Alt+H"),
            "{tracks?, send?: 0..9|a..j (absent: Send A)} — gives the level of that send the volume automation of its track, or a flat line at the volume without any, always for the whole track, also with a time selection; tracks without that send are left alone → {tracks, slot, skipped}",
            has_selection,
            copy_to_send
        ),
    ]
}

/// A control a mix group can link: its id in a group's `attributes`, the section of the group
/// dialog it is shown in, and its label there, which names the section and the control
/// ("Main volume", "Send C level"). A per-slot control has its `slot`, and its label
/// has a `{}` for the slot's letter.
pub struct GroupAttribute {
    pub id: &'static str,
    pub section: &'static str,
    pub label: &'static str,
    pub slot: Option<usize>,
}

const fn attr(id: &'static str, section: &'static str, label: &'static str, slot: Option<usize>) -> GroupAttribute {
    GroupAttribute { id, section, label, slot }
}

/// Every control a mix group can link, in dialog order. Insert and send controls are linked per
/// slot: with `insert_c_controls`, a change in insert C moves insert C on the other members.
pub const GROUP_ATTRIBUTES: &[GroupAttribute] = &[
    attr("volume", "Main", "Main volume", None),
    attr("mute", "Main", "Main mute", None),
    attr("pan", "Main", "Main pan", None),
    attr("insert_a_controls", "Inserts A–J", "Insert {} controls", Some(0)),
    attr("insert_a_bypass", "Inserts A–J", "Insert {} bypass", Some(0)),
    attr("insert_b_controls", "Inserts A–J", "Insert {} controls", Some(1)),
    attr("insert_b_bypass", "Inserts A–J", "Insert {} bypass", Some(1)),
    attr("insert_c_controls", "Inserts A–J", "Insert {} controls", Some(2)),
    attr("insert_c_bypass", "Inserts A–J", "Insert {} bypass", Some(2)),
    attr("insert_d_controls", "Inserts A–J", "Insert {} controls", Some(3)),
    attr("insert_d_bypass", "Inserts A–J", "Insert {} bypass", Some(3)),
    attr("insert_e_controls", "Inserts A–J", "Insert {} controls", Some(4)),
    attr("insert_e_bypass", "Inserts A–J", "Insert {} bypass", Some(4)),
    attr("insert_f_controls", "Inserts A–J", "Insert {} controls", Some(5)),
    attr("insert_f_bypass", "Inserts A–J", "Insert {} bypass", Some(5)),
    attr("insert_g_controls", "Inserts A–J", "Insert {} controls", Some(6)),
    attr("insert_g_bypass", "Inserts A–J", "Insert {} bypass", Some(6)),
    attr("insert_h_controls", "Inserts A–J", "Insert {} controls", Some(7)),
    attr("insert_h_bypass", "Inserts A–J", "Insert {} bypass", Some(7)),
    attr("insert_i_controls", "Inserts A–J", "Insert {} controls", Some(8)),
    attr("insert_i_bypass", "Inserts A–J", "Insert {} bypass", Some(8)),
    attr("insert_j_controls", "Inserts A–J", "Insert {} controls", Some(9)),
    attr("insert_j_bypass", "Inserts A–J", "Insert {} bypass", Some(9)),
    attr("send_a_level", "Sends A–J", "Send {} level", Some(0)),
    attr("send_a_mute", "Sends A–J", "Send {} mute", Some(0)),
    attr("send_a_pan", "Sends A–J", "Send {} pan", Some(0)),
    attr("send_b_level", "Sends A–J", "Send {} level", Some(1)),
    attr("send_b_mute", "Sends A–J", "Send {} mute", Some(1)),
    attr("send_b_pan", "Sends A–J", "Send {} pan", Some(1)),
    attr("send_c_level", "Sends A–J", "Send {} level", Some(2)),
    attr("send_c_mute", "Sends A–J", "Send {} mute", Some(2)),
    attr("send_c_pan", "Sends A–J", "Send {} pan", Some(2)),
    attr("send_d_level", "Sends A–J", "Send {} level", Some(3)),
    attr("send_d_mute", "Sends A–J", "Send {} mute", Some(3)),
    attr("send_d_pan", "Sends A–J", "Send {} pan", Some(3)),
    attr("send_e_level", "Sends A–J", "Send {} level", Some(4)),
    attr("send_e_mute", "Sends A–J", "Send {} mute", Some(4)),
    attr("send_e_pan", "Sends A–J", "Send {} pan", Some(4)),
    attr("send_f_level", "Sends A–J", "Send {} level", Some(5)),
    attr("send_f_mute", "Sends A–J", "Send {} mute", Some(5)),
    attr("send_f_pan", "Sends A–J", "Send {} pan", Some(5)),
    attr("send_g_level", "Sends A–J", "Send {} level", Some(6)),
    attr("send_g_mute", "Sends A–J", "Send {} mute", Some(6)),
    attr("send_g_pan", "Sends A–J", "Send {} pan", Some(6)),
    attr("send_h_level", "Sends A–J", "Send {} level", Some(7)),
    attr("send_h_mute", "Sends A–J", "Send {} mute", Some(7)),
    attr("send_h_pan", "Sends A–J", "Send {} pan", Some(7)),
    attr("send_i_level", "Sends A–J", "Send {} level", Some(8)),
    attr("send_i_mute", "Sends A–J", "Send {} mute", Some(8)),
    attr("send_i_pan", "Sends A–J", "Send {} pan", Some(8)),
    attr("send_j_level", "Sends A–J", "Send {} level", Some(9)),
    attr("send_j_mute", "Sends A–J", "Send {} mute", Some(9)),
    attr("send_j_pan", "Sends A–J", "Send {} pan", Some(9)),
    attr("record", "Mix", "Mix record enable", None),
    attr("input_monitor", "Mix", "Mix input monitoring", None),
    attr("solo", "Mix", "Mix solo", None),
    attr("automation_mode", "Mix", "Mix automation mode", None),
];

/// The attribute id of a per-slot control: `slot_attribute("send", 2, "level")` is `send_c_level`.
fn slot_attribute(kind: &str, slot: usize, control: &str) -> String {
    format!("{kind}_{}_{control}", char::from(b'a' + slot as u8))
}

/// What a new group links when `attributes` is not given.
pub const DEFAULT_GROUP_ATTRIBUTES: &[&str] = &["volume", "mute", "solo", "record"];

/// The optional `attributes` parameter of `track.group` and `track.group_modify`: absent means
/// "not given"; present, it must be an array of known attribute ids. Unknown names are an error
/// that names them, never dropped. The result is deduplicated, in `GROUP_ATTRIBUTES` order.
pub(crate) fn attributes_param(p: &Value, cmd: &str) -> Result<Option<Vec<String>>> {
    let list = match p.get("attributes") {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::Array(a)) => a,
        Some(_) => return Err(bad(cmd, "`attributes` must be an array of attribute names")),
    };
    let mut names = Vec::with_capacity(list.len());
    for v in list {
        names.push(v.as_str().ok_or_else(|| bad(cmd, "`attributes` must be an array of attribute names"))?);
    }
    let mut unknown: Vec<&str> = names.iter().copied().filter(|n| !GROUP_ATTRIBUTES.iter().any(|a| a.id == *n)).collect();
    if !unknown.is_empty() {
        unknown.sort_unstable();
        unknown.dedup();
        let known: Vec<&str> = GROUP_ATTRIBUTES.iter().map(|a| a.id).collect();
        return Err(bad(cmd, format!("unknown group attribute(s): {}; a group can link: {}", unknown.join(", "), known.join(", "))));
    }
    Ok(Some(GROUP_ATTRIBUTES.iter().filter(|a| names.contains(&a.id)).map(|a| a.id.to_string()).collect()))
}

/// The other tracks that follow `t`'s volume (`send: None`) or the level of its send in a slot through a mix group.
pub fn group_members(s: &Session, t: TrackId, send: Option<usize>) -> Vec<TrackId> {
    let attr = send.map_or_else(|| "volume".to_string(), |slot| slot_attribute("send", slot, "level"));
    let mut ids = grouped_ids(s, t, &attr);
    ids.retain(|id| *id != t);
    ids
}

/// `t` plus the members of its active mix groups that share `attr`.
/// `t` and its active mix-group siblings that share `attr`. A basic folder has no audio path, so
/// it neither leads a group change nor follows one.
fn grouped_ids(s: &Session, t: TrackId, attr: &str) -> Vec<TrackId> {
    let audible = |id: &TrackId| s.track(*id).is_none_or(|tr| tr.kind != TrackKind::BasicFolder);
    if !audible(&t) {
        return Vec::new();
    }
    let mut ids = vec![t];
    for g in &s.groups {
        if g.active && g.mix && g.members.contains(&t) && g.attributes.iter().any(|a| a == attr) {
            for m in &g.members {
                if !ids.contains(m) && audible(m) {
                    ids.push(*m);
                }
            }
        }
    }
    ids
}

/// Apply a change to `t` and its active mix-group siblings.
fn set_grouped(s: &mut Session, t: TrackId, attr: &str, f: impl Fn(&mut soundcraft_model::Track)) {
    for id in grouped_ids(s, t, attr) {
        if let Some(tr) = s.track_mut(id) {
            f(tr);
        }
    }
}

/// Apply a change to `t`'s active mix-group siblings only, for a change `t` already took.
fn set_siblings(s: &mut Session, t: TrackId, attr: &str, mut f: impl FnMut(&mut soundcraft_model::Track)) {
    for id in grouped_ids(s, t, attr) {
        if id != t
            && let Some(tr) = s.track_mut(id)
        {
            f(tr);
        }
    }
}

/// The targets of a mixer control without the basic folders, which have no audio path: an error
/// when they were all basic folders, so the command never reports a change it did not make.
pub(super) fn audible_tracks(e: &Engine, cmd: &str, p: &Value) -> Result<Vec<TrackId>> {
    let tracks = tracks_required(e, cmd, p)?;
    let s = e.session();
    let kept: Vec<TrackId> = tracks.iter().copied().filter(|t| s.track(*t).is_none_or(|tr| tr.kind != TrackKind::BasicFolder)).collect();
    if kept.is_empty() && !tracks.is_empty() {
        return Err(bad(cmd, NO_AUDIO_PATH));
    }
    Ok(kept)
}

/// Why a basic folder takes no mixer control, send or preset.
const NO_AUDIO_PATH: &str = "a Basic Folder Track has no audio path";

fn mute(e: &mut Engine, p: &Value) -> Result<Value> {
    let tracks = audible_tracks(e, "mix.mute", p)?;
    let s = e.session_mut();
    let v = p.get("value").and_then(Value::as_bool).unwrap_or_else(|| !tracks.iter().all(|t| s.track(*t).is_some_and(|tr| tr.mixer.mute)));
    for t in &tracks {
        set_grouped(s, *t, "mute", |tr| tr.mixer.mute = v);
    }
    Ok(json!({"value": v}))
}

fn toggle(e: &mut Engine, p: &Value, cmd: &str, set: fn(&mut Session, TrackId, bool), get: fn(&soundcraft_model::Track) -> bool) -> Result<Value> {
    let tracks = audible_tracks(e, cmd, p)?;
    toggle_tracks(e, p, &tracks, set, get)
}

/// The tracks a command that sets the trim or the polarity changes. A Master, VCA or
/// video track has no input they act on, so those are passed over among others, and refused when there is no other.
fn tracks_with_input_trim(e: &Engine, cmd: &str, p: &Value) -> Result<Vec<TrackId>> {
    let mut tracks = audible_tracks(e, cmd, p)?;
    tracks.retain(|t| {
        e.session().track(*t).is_some_and(|tr| {
            use soundcraft_model::TrackKind::{Master, Vca, Video};
            !matches!(tr.kind, Master | Vca | Video)
        })
    });
    if tracks.is_empty() {
        return Err(bad(cmd, "no input trim or phase invert on this kind of track"));
    }
    Ok(tracks)
}

fn toggle_tracks(
    e: &mut Engine,
    p: &Value,
    tracks: &[TrackId],
    set: fn(&mut Session, TrackId, bool),
    get: fn(&soundcraft_model::Track) -> bool,
) -> Result<Value> {
    let s = e.session_mut();
    let v = p.get("value").and_then(Value::as_bool).unwrap_or_else(|| !tracks.iter().all(|t| s.track(*t).is_some_and(get)));
    for t in tracks {
        set(s, *t, v);
    }
    Ok(json!({"value": v}))
}

/// `reply`, which names the record-enabled tracks that can't be recorded in its `warnings`, if there are any.
pub(super) fn with_refused_takes(e: &Engine, mut reply: Value) -> Value {
    let refused = crate::io::refused_takes(e.session());
    if !refused.is_empty() {
        reply["warnings"] = json!(refused);
    }
    reply
}

/// Record-enable tracks and their group siblings, except those in Record Safe. During a record
/// pass an audio track keeps its record enable: its take was settled when the pass started. A MIDI
/// or instrument track follows the change, and so does its take: put in record, it records from
/// that moment; taken out, its take ends there. A call that would change only audio tracks during
/// a pass is refused; one that also names MIDI tracks changes those and lists the audio tracks it
/// left (`unchanged`, each once), and is not refused when the MIDI tracks it names already are as
/// asked. Without a `value`, such a call toggles by the tracks it can change: the MIDI tracks it
/// names, or else those their record groups reach; the audio tracks it leaves do not count, and
/// every audio track it names is listed as left.
fn record_arm(e: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "mix.record_arm";
    let recording = e.transport.recording;
    let named = audible_tracks(e, CMD, p)?;
    let mut tracks = named.clone();
    // `"false"` read as the default would change tracks the caller meant to leave out.
    let follow_groups = p.get("follow_groups").is_none() || super::flag_param(p, CMD, "follow_groups")?;
    let s = e.session();
    let value = match p.get("value") {
        None => None,
        Some(_) => Some(super::flag_param(p, CMD, "value")?),
    };
    let recordable: Vec<_> = tracks.iter().filter_map(|t| s.track(*t)).filter(|tr| tr.kind.has_playlist()).collect();
    if value != Some(false) && !recordable.is_empty() && recordable.iter().all(|tr| safe::is_on(s, tr.id)) {
        return Err(EngineError::Disabled(CMD.into(), safe::REFUSAL.into()));
    }
    let midi = |t: &TrackId| s.track(*t).is_some_and(|tr| tr.kind.is_midi());
    let names_midi = named.iter().any(midi);
    // The tracks that decide which way a toggle goes: during a pass those that can change.
    let mut deciding: Vec<TrackId> = recordable.iter().map(|tr| tr.id).collect();
    if recording {
        let mut changeable: Vec<TrackId> = named.iter().copied().filter(midi).collect();
        if changeable.is_empty() && follow_groups {
            changeable = named.iter().flat_map(|t| grouped_ids(s, *t, "record")).filter(midi).collect();
        }
        if !changeable.is_empty() {
            deciding = changeable;
        }
    }
    // A track that can't be armed (a safe one, a bus) has no say in which way the others switch.
    let v = value.unwrap_or_else(|| {
        deciding.is_empty() || deciding.iter().filter_map(|t| s.track(*t)).any(|tr| !tr.mixer.record_arm && !safe::is_on(s, tr.id))
    });
    if follow_groups {
        for t in tracks.clone() {
            // A safe track that is not armed doesn't arm its group either.
            if !v || !safe::is_on(s, t) {
                tracks.extend(grouped_ids(s, t, "record"));
            }
        }
    }
    let mut seen = std::collections::HashSet::new();
    tracks.retain(|t| seen.insert(*t) && s.track(*t).is_some_and(|tr| tr.kind.has_playlist()));
    let (kept_out, change): (Vec<_>, Vec<_>) = tracks.into_iter().partition(|t| v && safe::is_on(s, *t));
    let s = e.runtime_session_mut();
    let mut unchanged = Vec::new();
    let mut switched = Vec::new();
    for t in change {
        let Some(tr) = s.track_mut(t) else { continue };
        if recording && !tr.kind.is_midi() {
            // Left as it is: worth telling when it is not as asked, or when it was named to be
            // toggled (the value then comes from the MIDI tracks, not from this one).
            if tr.mixer.record_arm != v || (value.is_none() && named.contains(&t)) {
                unchanged.push(t.0);
            }
        } else if tr.mixer.record_arm != v {
            tr.mixer.record_arm = v;
            switched.push(t);
        }
    }
    let changed = !switched.is_empty();
    // A track Record Safe took out of record, armed again, records as its record enable says from here.
    e.forget_safe_takes(&switched);
    let mut reply = json!({"value": v, "record_safe": kept_out});
    if !unchanged.is_empty() {
        if !changed && !names_midi {
            return Err(EngineError::audio_record_arm_locked());
        }
        reply["unchanged"] = json!(unchanged);
    }
    Ok(if v { with_refused_takes(e, reply) } else { reply })
}

/// Put tracks in Record Safe or release them. A take being recorded goes on: what a pass records
/// is settled when it starts. A track put in Record Safe leaves record, but one that was recording
/// goes on to the end of the pass ([`Engine::safe_takes`]), also once it is released, and an audio
/// track keeps its input until then. A MIDI or instrument track that is armed again follows its
/// record enable from there, as [`record_arm`] says.
fn record_safe(e: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "mix.record_safe";
    let mut tracks = tracks_required(e, CMD, p)?;
    let value = match p.get("value") {
        None => None,
        Some(_) => Some(super::flag_param(p, CMD, "value")?),
    };
    let s = e.session();
    tracks.retain(|t| s.track(*t).is_some_and(|tr| tr.kind.has_playlist()));
    if tracks.is_empty() {
        return Err(bad(CMD, "only tracks that record can be in Record Safe"));
    }
    let v = value.unwrap_or_else(|| !tracks.iter().all(|t| safe::is_on(s, *t)));
    tracks.retain(|t| safe::is_on(s, *t) != v);
    // Those it takes out of record: their takes go on.
    let recording: Vec<TrackId> =
        if v { tracks.iter().copied().filter(|t| s.track(*t).is_some_and(|tr| tr.mixer.record_arm)).collect() } else { Vec::new() };
    e.note_safe_takes(recording);
    if !tracks.is_empty() {
        let s = e.session_mut();
        for t in &tracks {
            safe::set(s, *t, v);
        }
    }
    Ok(json!({"value": v}))
}

/// Toggle live input flags without marking the saved document as changed.
fn toggle_runtime(
    e: &mut Engine,
    p: &Value,
    cmd: &str,
    attr: &str,
    set: fn(&mut soundcraft_model::Track, bool),
    get: fn(&soundcraft_model::Track) -> bool,
) -> Result<Value> {
    let tracks = audible_tracks(e, cmd, p)?;
    // `"false"` read as the default would change tracks the caller meant to leave out.
    let follow_groups = p.get("follow_groups").is_none() || super::flag_param(p, cmd, "follow_groups")?;
    let s = e.runtime_session_mut();
    let v = p.get("value").and_then(Value::as_bool).unwrap_or_else(|| !tracks.iter().all(|t| s.track(*t).is_some_and(get)));
    for t in &tracks {
        if follow_groups {
            set_grouped(s, *t, attr, |tr| set(tr, v));
        } else if let Some(tr) = s.track_mut(*t) {
            set(tr, v);
        }
    }
    Ok(json!({"value": v}))
}

// A control following Read can start at a different level from the stored fader. Its
// absolute target still sets that fader, but only the visible move belongs to the group.
fn group_origin(p: &Value, cmd: &str, count: usize, absolute: bool) -> Result<Option<f32>> {
    let Some(value) = p.get("group_from_db") else { return Ok(None) };
    if count != 1 || !absolute {
        return Err(bad(cmd, "`group_from_db` requires one target and `db`"));
    }
    let db = value.as_f64().filter(|v| (-144.0..=12.0).contains(v)).ok_or_else(|| bad(cmd, "`group_from_db` must be in -144..12"))?;
    Ok(Some(db as f32))
}

// A member that plays its automation can stand at a different level from its stored fader too: a move that is
// going to be written starts from the level that plays.
fn group_levels(e: &Engine, p: &Value, cmd: &str) -> Result<Vec<(TrackId, f32)>> {
    let list = match p.get("group_levels") {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(list)) => list,
        Some(_) => return Err(bad(cmd, "`group_levels` must be an array of {track, db}")),
    };
    let mut levels = Vec::with_capacity(list.len());
    for level in list {
        let track = super::track_param(e, cmd, level, "track")?;
        let db = level.get("db").and_then(Value::as_f64).filter(|v| (-144.0..=12.0).contains(v));
        let (Some(track), Some(db)) = (track, db) else {
            return Err(bad(cmd, "`group_levels` takes {track, db}, with `db` in -144..12"));
        };
        levels.push((track, db as f32));
    }
    Ok(levels)
}

fn volume(e: &mut Engine, p: &Value) -> Result<Value> {
    let tracks = audible_tracks(e, "mix.volume", p)?;
    let abs = p.get("db").and_then(Value::as_f64);
    let delta = p.get("delta_db").and_then(Value::as_f64);
    if abs.is_none() && delta.is_none() {
        return Err(bad("mix.volume", "`db` or `delta_db` required"));
    }
    let levels = group_levels(e, p, "mix.volume")?;
    if !levels.is_empty() && tracks.len() != 1 {
        return Err(bad("mix.volume", "`group_levels` requires one target"));
    }
    let from = group_origin(p, "mix.volume", tracks.len(), abs.is_some())?;
    // Which of an audio track's two levels moves: by default the one its fader shows, the record
    // level while it is record-enabled. Linked faders have one level.
    let link_faders = e.link_record_play_faders();
    let level = match p.get("level") {
        None | Some(Value::Null) => None,
        Some(Value::String(l)) if l == "fader" => None,
        Some(Value::String(l)) if l == "play" => Some(false),
        Some(Value::String(l)) if l == "record" => Some(true),
        Some(other) => return Err(bad("mix.volume", format!("`level` must be \"fader\", \"play\" or \"record\", not {other}"))),
    };
    let on_record = |tr: &soundcraft_model::Track| match level {
        None => crate::record_level::uses_record_level(tr, link_faders),
        Some(record) => record && !link_faders && tr.kind == soundcraft_model::TrackKind::Audio,
    };
    // A track's level in this move and whether it is the record level. Every read and write below,
    // of a target or of a group sibling, goes through these two.
    let get = |s: &Session, t: TrackId| {
        s.track(t).map(|tr| if on_record(tr) { (crate::record_level::record_volume_db(s, tr), true) } else { (tr.mixer.volume_db, false) })
    };
    let set = |s: &mut Session, t: TrackId, db: f32| match get(s, t) {
        Some((_, true)) => crate::record_level::set_record_volume_db(s, t, db),
        Some((_, false)) => {
            if let Some(tr) = s.track_mut(t) {
                tr.mixer.volume_db = db;
            }
        }
        None => {}
    };
    let mut linked = e.linked_moves();
    let s = e.session_mut();
    // The fader stops at -144 and +12 dB. The reply says when a value was held there: +15 dB used
    // to play at +12 with nothing to show it.
    let clamped = std::cell::Cell::new(false);
    let fader = |db: f32| {
        if !(-144.0..=12.0).contains(&db) {
            clamped.set(true);
        }
        db.clamp(-144.0, 12.0)
    };
    if let [target] = tracks.as_slice() {
        let members = grouped_ids(s, *target, "volume");
        for (id, db) in levels.into_iter().filter(|(id, _)| id != target && members.contains(id)) {
            set(s, id, db);
        }
    }
    // Each target moves its group siblings by its own move, so offsets inside a group are kept.
    // A track moves once: a target already moved as an earlier target's sibling keeps that move,
    // but its own siblings in other groups still follow it ({A, B} and {B, C}: targets A and B
    // move C too, in either order). Each sibling moves the level its own fader shows.
    let starts: Vec<(TrackId, f32)> = s.tracks.iter().filter_map(|tr| get(s, tr.id).map(|(db, _)| (tr.id, db))).collect();
    let start = |id: TrackId| starts.iter().find(|(t, _)| *t == id).map(|(_, v)| *v);
    let mut done: Vec<TrackId> = Vec::new();
    for t in &tracks {
        let Some(cur) = start(*t) else { continue };
        let new = if done.contains(t) {
            get(s, *t).map_or(cur, |(db, _)| db)
        } else {
            let new = match (abs, delta) {
                (Some(a), _) => a as f32,
                (None, Some(d)) => cur + d as f32,
                _ => cur,
            };
            let new = if new.is_finite() { fader(new) } else { cur };
            set(s, *t, new);
            done.push(*t);
            new
        };
        let d = new - from.unwrap_or(cur);
        for id in grouped_ids(s, *t, "volume") {
            if done.contains(&id) {
                continue;
            }
            if let Some((mut db, record)) = get(s, id) {
                let control = if record { Control::RecordVolume } else { Control::Volume };
                if linked.shift(id, control, &mut db, d, (-144.0, 12.0)) {
                    clamped.set(true);
                }
                set(s, id, db);
            }
            done.push(id);
        }
    }
    // Every requested track at its final volume, also one that moved as a group sibling of an
    // earlier target and was skipped above.
    let s = e.keep_linked_moves(linked);
    let volumes: Vec<Value> = tracks
        .iter()
        .filter_map(|t| get(s, *t).map(|(db, record)| json!({"track": t.0, "db": db, "level": if record { "record" } else { "play" }})))
        .collect();
    Ok(json!({"tracks": tracks.len(), "volumes": volumes, "clamped": clamped.get()}))
}

fn pan(e: &mut Engine, p: &Value) -> Result<Value> {
    let mut tracks = audible_tracks(e, "mix.pan", p)?;
    // A track without a pan is passed over among others.
    tracks.retain(|t| e.session().track(*t).is_some_and(|tr| soundcraft_mix::has_pan_and_sends(tr.kind)));
    if tracks.is_empty() {
        return Err(bad("mix.pan", "no pan on this kind of track"));
    }
    let v = (p.get("pan").and_then(Value::as_f64).filter(|v| v.is_finite()).ok_or_else(|| bad("mix.pan", "`pan` (number) required"))? as f32)
        .clamp(-1.0, 1.0);
    // A stereo track has one panner per channel, so it must say which: moving only the left one
    // by default folded the left channel into the right. An index the track lacks is an error too.
    // `null` means no index, as with `slot`. `i64_or` rounds, so the number has to be whole already.
    let idx = match p.get("index") {
        None | Some(Value::Null) => None,
        Some(i) => {
            let whole = i.as_f64().is_some_and(|f| f.fract() == 0.0);
            Some(usize::try_from(i64_or(p, "index", -1)).ok().filter(|n| whole && *n <= 1).ok_or_else(|| bad("mix.pan", "`index` must be 0 or 1"))?)
        }
    };
    for tr in tracks.iter().filter_map(|t| e.session().track(*t)) {
        match (idx, tr.mixer.pan.len()) {
            (None, 2) => return Err(bad("mix.pan", format!("`{}` is stereo: give `index` 0 (left channel) or 1 (right channel)", tr.name))),
            (Some(1), 1) => return Err(bad("mix.pan", format!("`{}` is mono: its only panner is `index` 0", tr.name))),
            _ => {}
        }
    }
    let idx = idx.unwrap_or(0);
    // Only once nothing can be refused any more: a refused tick leaves the drag as it was.
    let mut linked = e.linked_moves();
    let s = e.session_mut();
    // A linked pan moves each sibling by the same amount, as linked faders do, and only siblings
    // with as many panners as the moved track: a mono pan says nothing about a stereo pair.
    // As for volume, a track moves once, and a target already moved as an earlier target's
    // sibling keeps that move while its own siblings in other groups follow it.
    let starts: Vec<(TrackId, Option<f32>)> = s.tracks.iter().map(|tr| (tr.id, tr.mixer.pan.get(idx).copied())).collect();
    let start = |id: TrackId| starts.iter().find(|(t, _)| *t == id).and_then(|(_, v)| *v);
    let mut done: Vec<TrackId> = Vec::new();
    for t in &tracks {
        let (Some(cur), Some(width)) = (start(*t), s.track(*t).map(|tr| tr.mixer.pan.len())) else { continue };
        let new = if done.contains(t) {
            s.track(*t).and_then(|tr| tr.mixer.pan.get(idx).copied()).unwrap_or(cur)
        } else {
            if let Some(slot) = s.track_mut(*t).and_then(|tr| tr.mixer.pan.get_mut(idx)) {
                *slot = v;
            }
            done.push(*t);
            v
        };
        let d = new - cur;
        for id in grouped_ids(s, *t, "pan") {
            if done.contains(&id) {
                continue;
            }
            if let Some(tr) = s.track_mut(id)
                && tr.mixer.pan.len() == width
                && let Some(slot) = tr.mixer.pan.get_mut(idx)
            {
                linked.shift(id, Control::Pan(idx), slot, d, (-1.0, 1.0));
                done.push(id);
            }
        }
    }
    let s = e.keep_linked_moves(linked);
    // Each requested track where it ended: one in the same group as an earlier target keeps its
    // offset, so it can end away from `pan`.
    let pans: Vec<Value> =
        tracks.iter().filter_map(|t| s.track(*t)).filter_map(|tr| tr.mixer.pan.get(idx).map(|p| json!({"track": tr.id.0, "pan": p}))).collect();
    Ok(json!({"pan": v, "pans": pans}))
}

/// Solo Safe keeps a track from the mute of other tracks' solos. A track listened in AFL or PFL
/// can't be made Solo Safe; any other track can, for when the mode is SIP again.
fn solo_safe(e: &mut Engine, p: &Value) -> Result<Value> {
    let s = e.session();
    // The tracks it acts on: a basic folder has no audio path, so neither a solo nor Solo Safe.
    let tracks = audible_tracks(e, "mix.solo_safe", p)?;
    let safe = |t: &TrackId| s.track(*t).is_some_and(|t| t.mixer.solo_safe);
    let on = p.get("value").and_then(Value::as_bool).unwrap_or_else(|| !tracks.iter().all(safe));
    let soloed = |t: &TrackId| s.track(*t).is_some_and(|t| t.mixer.solo);
    // Taking Solo Safe off stays allowed.
    if on && soundcraft_mix::listen_mode(s).is_some() && tracks.iter().any(soloed) {
        return Err(bad("mix.solo_safe", "a track soloed in AFL or PFL can't be Solo Safe"));
    }
    toggle(
        e,
        p,
        "mix.solo_safe",
        |s, t, v| {
            if let Some(tr) = s.track_mut(t) {
                tr.mixer.solo_safe = v
            }
        },
        |tr| tr.mixer.solo_safe,
    )
}

fn solo(e: &mut Engine, p: &Value) -> Result<Value> {
    let tracks = audible_tracks(e, "mix.solo", p)?;
    let exclusive = bool_or(p, "exclusive", e.session().edit.solo_mode.contains("xor"));
    let s = e.session_mut();
    let v = p.get("value").and_then(Value::as_bool).unwrap_or_else(|| !tracks.iter().all(|t| s.track(*t).is_some_and(|tr| tr.mixer.solo)));
    if exclusive && v {
        // A basic folder's stored flag plays no part in the solo, so it is left as it is.
        for tr in s.tracks.iter_mut().filter(|tr| tr.kind != TrackKind::BasicFolder) {
            tr.mixer.solo = false;
        }
    }
    for t in &tracks {
        set_grouped(s, *t, "solo", |tr| tr.mixer.solo = v);
    }
    Ok(json!({"value": v}))
}

fn automation_mode(e: &mut Engine, p: &Value) -> Result<Value> {
    let tracks = tracks_required(e, "mix.automation_mode", p)?;
    // A basic folder has no audio path, so nothing to automate: refuse when it is all there is,
    // rather than report a mode nothing took. Beside other tracks it is skipped (`grouped_ids`).
    let s = e.session();
    if !tracks.is_empty() && tracks.iter().all(|t| s.track(*t).is_some_and(|tr| tr.kind == TrackKind::BasicFolder)) {
        return Err(bad("mix.automation_mode", "a Basic Folder Track has no audio path to automate"));
    }
    let m = str_param(p, "mode").and_then(AutomationMode::from_id).ok_or_else(|| bad("mix.automation_mode", "unknown mode"))?;
    let s = e.session_mut();
    for t in &tracks {
        set_grouped(s, *t, "automation_mode", |tr| tr.mixer.automation_mode = m);
    }
    Ok(json!({"mode": m}))
}

pub(super) fn slot_of(p: &Value, key: &str, max: usize) -> Option<usize> {
    slot_value(p.get(key)?, max)
}

/// A slot given as an index or a letter.
fn slot_value(v: &Value, max: usize) -> Option<usize> {
    let i = if let Some(n) = v.as_u64() {
        // Refused, not wrapped, where `usize` is 32 bits (wasm).
        usize::try_from(n).ok()?
    } else {
        let s = v.as_str()?.trim().to_ascii_lowercase();
        let c = s.chars().next()?;
        if s.len() == 1 && c.is_ascii_lowercase() { (c as u8 - b'a') as usize } else { s.parse().ok()? }
    };
    (i < max).then_some(i)
}

/// The slots a command takes, as its errors name them: `0..9 or a..j` for ten.
fn slot_range(max: usize) -> String {
    format!("0..{} or a..{}", max - 1, (b'a' + max as u8 - 1) as char)
}

pub(super) fn slot_error(cmd: &str, max: usize) -> EngineError {
    bad(cmd, format!("`slot` must be {}", slot_range(max)))
}

pub(super) fn track_slot(e: &Engine, p: &Value, cmd: &str, max: usize) -> Result<(TrackId, usize)> {
    let t = tracks_required(e, cmd, p)?.first().copied().ok_or_else(|| bad(cmd, "no track"))?;
    let slot = slot_of(p, "slot", max).ok_or_else(|| slot_error(cmd, max))?;
    Ok((t, slot))
}

/// The plugin a parameter command addresses: an insert slot, or the instrument of an
/// instrument or MIDI track (`slot: "instrument"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PluginSlot {
    Insert(usize),
    Instrument,
}

pub(super) fn track_plugin_slot(e: &Engine, p: &Value, cmd: &str) -> Result<(TrackId, PluginSlot)> {
    if p.get("slot").and_then(Value::as_str).is_some_and(|s| s.trim().eq_ignore_ascii_case("instrument")) {
        let t = tracks_required(e, cmd, p)?.first().copied().ok_or_else(|| bad(cmd, "no track"))?;
        return Ok((t, PluginSlot::Instrument));
    }
    track_slot(e, p, cmd, INSERT_SLOTS).map(|(t, i)| (t, PluginSlot::Insert(i)))
}

pub(super) fn plugin_mut<'a>(s: &'a mut Session, t: TrackId, slot: PluginSlot, cmd: &str) -> Result<&'a mut Insert> {
    let tr = s.track_mut(t).ok_or_else(|| bad(cmd, "no track"))?;
    match slot {
        PluginSlot::Insert(i) => tr.mixer.inserts.get_mut(i).and_then(Option::as_mut).ok_or_else(|| bad(cmd, "empty slot")),
        PluginSlot::Instrument => tr.instrument.as_mut().ok_or_else(|| bad(cmd, "the track has no instrument")),
    }
}

pub(super) fn plugin_ref<'a>(s: &'a Session, t: TrackId, slot: PluginSlot, cmd: &str) -> Result<&'a Insert> {
    let tr = s.track(t).ok_or_else(|| bad(cmd, "no track"))?;
    match slot {
        PluginSlot::Insert(i) => tr.mixer.inserts.get(i).and_then(Option::as_ref).ok_or_else(|| bad(cmd, "empty slot")),
        PluginSlot::Instrument => tr.instrument.as_ref().ok_or_else(|| bad(cmd, "the track has no instrument")),
    }
}

/// An optional `slot`: absent (or null) means "first free"; a present but invalid value is
/// an error, never silently treated as absent.
pub(super) fn optional_slot(p: &Value, cmd: &str, max: usize) -> Result<Option<usize>> {
    match p.get("slot") {
        None | Some(Value::Null) => Ok(None),
        Some(_) => slot_of(p, "slot", max).map(Some).ok_or_else(|| slot_error(cmd, max)),
    }
}

/// Text longer than this never reaches plugin FFI. The cap is in Unicode scalar values.
const MAX_PARAM_TEXT_CHARS: usize = 256;

pub(super) fn plugin_slot_index(slot: PluginSlot) -> usize {
    match slot {
        PluginSlot::Insert(index) => index,
        PluginSlot::Instrument => soundcraft_mix::INSTRUMENT_SLOT,
    }
}

/// What the live instance made of parameter text.
enum LiveParse {
    Parsed(f32),
    /// The live instance read the text and refused it.
    Rejected,
    /// No matching live instance, or it could not be asked.
    Unavailable,
}

pub(super) struct ParameterValueResolver<'a> {
    cmd: &'static str,
    insert: Insert,
    sample_rate: f32,
    instance: Option<Box<dyn soundcraft_dsp::Plugin>>,
    tried_instance: bool,
    track: TrackId,
    slot: usize,
    live: Option<&'a mut dyn crate::LivePlugins>,
    /// Whether a temporary instance may be loaded (off in the desktop app).
    may_load: bool,
}

impl<'a> ParameterValueResolver<'a> {
    /// Takes the caller's copy of the plugin's `Insert` (its state blob can be large): the session
    /// cannot stay borrowed while the live plugins are, so a copy is needed, but only one.
    pub(super) fn new(cmd: &'static str, insert: Insert, sample_rate: f32, track: TrackId, slot: usize, sources: crate::PluginSources<'a>) -> Self {
        let crate::PluginSources { live, temporary: may_load } = sources;
        Self { cmd, insert, sample_rate, instance: None, tried_instance: false, track, slot, live, may_load }
    }

    /// The live instance in this slot when it is the same plugin. A mismatch (the slot still holds
    /// the previous plugin) is not a live source.
    fn live_matches(&mut self) -> bool {
        let Some(live) = self.live.as_mut() else { return false };
        live.plugin_id(self.track, self.slot).as_deref() == Some(self.insert.plugin.as_str())
    }

    fn live_value_from_text(&mut self, param: &soundcraft_dsp::ParamInfo, text: &str) -> LiveParse {
        if !self.live_matches() {
            return LiveParse::Unavailable;
        }
        let at = crate::LiveSlot { track: self.track, slot: self.slot, plugin: &self.insert.plugin };
        let Some(live) = self.live.as_mut() else { return LiveParse::Unavailable };
        if let Some(parsed) = live.value_from_text(at, param.id, text).filter(|parsed| parsed.is_finite()) {
            return LiveParse::Parsed(parsed);
        }
        // The hosts answer `None` both for text they refuse and when they cannot be asked (not on
        // the main thread). An instance that still renders this parameter's text was asked.
        if live.value_text(at, param.id, param.default).is_some() { LiveParse::Rejected } else { LiveParse::Unavailable }
    }

    fn live_display(&mut self, param: &soundcraft_dsp::ParamInfo, value: f32) -> String {
        let at = crate::LiveSlot { track: self.track, slot: self.slot, plugin: &self.insert.plugin };
        self.live.as_mut().and_then(|live| live.value_text(at, param.id, value)).map_or_else(|| param.format(value), |text| shown_text(&text))
    }

    /// One temporary instance per resolver. Created only when a string needs the plugin's parser,
    /// then reused for every later string in the same command. Stored parameters are applied first.
    fn instance(&mut self) -> Result<&mut (dyn soundcraft_dsp::Plugin + 'static)> {
        if !self.may_load && self.instance.is_none() {
            let plugin = &self.insert.plugin;
            return Err(bad(
                self.cmd,
                format!(
                    "`{plugin}` is not running in this slot yet, and the app does not load a plugin just to read text; pass a number, or send the text again once it runs"
                ),
            ));
        }
        if !self.tried_instance {
            self.tried_instance = true;
            let state = self.insert.state_bytes();
            if let Some(mut created) = soundcraft_mix::create_instance(&self.insert.plugin, state.as_deref(), self.sample_rate, 512, 2) {
                for (id, value) in &self.insert.params {
                    created.plugin.set_param(id, *value);
                }
                self.instance = Some(created.plugin);
            }
        }
        let cmd = self.cmd;
        let plugin = self.insert.plugin.clone();
        self.instance.as_deref_mut().ok_or_else(move || bad(cmd, format!("could not instantiate plugin `{plugin}` to parse parameter text")))
    }

    /// Built-in processors have no text of their own (they keep the trait's `None`), so a
    /// temporary instance of one would only cost time: their strings go to the plain-number
    /// fallback. Hosted plugins, and an instance already at hand, are asked.
    fn uses_plugin_text(&self) -> bool {
        self.instance.is_some() || soundcraft_mix::is_third_party(&self.insert.plugin)
    }

    /// Every command stores values the same way: clamped, toggles and choices rounded.
    fn store(&self, param: &soundcraft_dsp::ParamInfo, value: f32) -> f32 {
        param.clamp(value)
    }

    pub(super) fn resolve(&mut self, param: &soundcraft_dsp::ParamInfo, value: &Value) -> Result<f32> {
        if let Some(number) = value.as_f64().filter(|number| number.is_finite()) {
            return Ok(self.store(param, number as f32));
        }
        let text = value.as_str().ok_or_else(|| bad(self.cmd, format!("{} must be a finite number or string", param_label(param))))?;
        let trimmed = text.trim();
        if let Some(labelled) = labelled_value(param, trimmed) {
            return Ok(self.store(param, labelled));
        }
        // Cap before any FFI. Label matching above does not call the plugin.
        if text_too_long(text) {
            return Err(self.invalid_text(param, text, false));
        }
        // The plugin's parser is not a guarantee: some units report success and return 0 for
        // any string. Keep the value only when the plugin's own text for it agrees with what
        // was typed, and refuse a number outside the displayed range instead of clamping it.
        // The live instance is asked first; its display text is the round trip.
        // A live refusal is final: a temporary instance of the same plugin would refuse it too, and
        // loading one for bad text is slow (or fails with an unrelated error).
        match self.live_value_from_text(param, text) {
            LiveParse::Parsed(parsed) => return self.accept_plugin_text(param, text, parsed),
            LiveParse::Rejected => {}
            LiveParse::Unavailable => {
                // A temporary CLAP or VST3 instance parses text on the main thread only. Anywhere
                // else it can only say "no value", which would read as a typo in the user's text
                // (rule 15). Only reached when no live instance answered.
                if soundcraft_mix::is_third_party(&self.insert.plugin) && !soundcraft_mix::param_text_on_this_thread(&self.insert.plugin) {
                    let (shown, id, plugin) = (shown_text(text), param.id, &self.insert.plugin);
                    return Err(bad(
                        self.cmd,
                        format!("`{shown}` for `{id}` needs `{plugin}` to parse it, which it does only on the main thread; pass a number instead"),
                    ));
                }
                if self.uses_plugin_text()
                    && let Some(parsed) = self.instance()?.value_from_text(param.id, text).filter(|parsed| parsed.is_finite())
                {
                    return self.accept_plugin_text(param, text, parsed);
                }
            }
        }
        if !soundcraft_mix::is_third_party(&self.insert.plugin)
            && let Some(parsed) = built_in_display_value(param, trimmed)
        {
            return Ok(self.store(param, parsed));
        }
        Err(self.invalid_text(param, text, true))
    }

    fn invalid_text(&mut self, param: &soundcraft_dsp::ParamInfo, text: &str, allow_instance: bool) -> EngineError {
        let examples = self.examples(param, allow_instance);
        let shown = shown_text(text);
        bad(self.cmd, format!("`{shown}` is not a value of {}; examples: {examples}", param_label(param)))
    }

    /// `value_from_text` succeeded. Accept `parsed` only when `text` round-trips through the
    /// plugin's display, or report a range error when `text` is a number outside that display.
    /// A live instance supplies that display; otherwise the temporary instance does.
    fn accept_plugin_text(&mut self, param: &soundcraft_dsp::ParamInfo, text: &str, parsed: f32) -> Result<f32> {
        let rendered = self.rendered_text(param, parsed)?;
        let min_text = self.rendered_text(param, param.min)?;
        let max_text = self.rendered_text(param, param.max)?;
        if text_outside_display_range(text, &min_text, &max_text) {
            let shown = shown_text(text);
            let (min_text, max_text) = (shown_text(&min_text), shown_text(&max_text));
            return Err(bad(self.cmd, format!("`{shown}` is out of range for {} ({min_text} … {max_text})", param_label(param))));
        }
        if !plugin_text_matches(text, &rendered) && !text_matches_across_units(text, &rendered, &min_text, &max_text) {
            return Err(self.invalid_text(param, text, true));
        }
        Ok(self.store(param, parsed))
    }

    /// Plugin display for `value`: the live instance when it is this plugin, otherwise the
    /// temporary instance, or [`soundcraft_dsp::ParamInfo::format`] when neither has text.
    fn rendered_text(&mut self, param: &soundcraft_dsp::ParamInfo, value: f32) -> Result<String> {
        if self.live_matches() {
            return Ok(self.live_display(param, value));
        }
        Ok(match self.instance()?.value_text(param.id, value) {
            Some(text) => text,
            None => param.format(value),
        })
    }

    /// Display text at min, default and max: the live instance when it is this plugin, otherwise
    /// the plugin's own text when a temporary instance already exists or this failure is allowed
    /// to create one, otherwise SoundCraft's formatting.
    fn examples(&mut self, param: &soundcraft_dsp::ParamInfo, allow_instance: bool) -> String {
        let min = param.min;
        let default = param.default;
        let max = param.max;
        if self.live_matches() {
            let min = self.live_display(param, min);
            let default = self.live_display(param, default);
            let max = self.live_display(param, max);
            return format!("{min}, {default}, {max}");
        }
        if ((allow_instance && self.uses_plugin_text()) || self.instance.is_some())
            && let Ok(plugin) = self.instance()
        {
            let min = plugin.value_text(param.id, min).map_or_else(|| param.format(min), |text| shown_text(&text));
            let default = plugin.value_text(param.id, default).map_or_else(|| param.format(default), |text| shown_text(&text));
            let max = plugin.value_text(param.id, max).map_or_else(|| param.format(max), |text| shown_text(&text));
            return format!("{min}, {default}, {max}");
        }
        format!("{}, {}, {}", param.format(min), param.format(default), param.format(max))
    }

    /// Test seam: the next string parse uses `instance` instead of loading the insert's plugin.
    #[cfg(test)]
    fn with_instance(cmd: &'static str, insert: &Insert, sample_rate: f32, instance: Box<dyn soundcraft_dsp::Plugin>) -> Self {
        Self {
            cmd,
            insert: insert.clone(),
            sample_rate,
            instance: Some(instance),
            tried_instance: true,
            track: TrackId(0),
            slot: 0,
            live: None,
            may_load: true,
        }
    }
}

/// `Name (id)` for errors and results that echo a parameter.
fn param_label(param: &soundcraft_dsp::ParamInfo) -> String {
    format!("{} ({})", param.name, param.id)
}

/// Toggle labels are Off/On (and true/false). Choice labels are the parameter's `choices`.
fn labelled_value(param: &soundcraft_dsp::ParamInfo, text: &str) -> Option<f32> {
    match param.unit {
        soundcraft_dsp::Unit::Toggle => {
            if text.eq_ignore_ascii_case("off") || text.eq_ignore_ascii_case("false") {
                Some(0.0)
            } else if text.eq_ignore_ascii_case("on") || text.eq_ignore_ascii_case("true") {
                Some(1.0)
            } else {
                None
            }
        }
        soundcraft_dsp::Unit::Choice => param.choices.iter().position(|choice| text.eq_ignore_ascii_case(choice)).map(|index| index as f32),
        _ => None,
    }
}

/// A built-in's value read from the text its `display` shows ([`soundcraft_dsp::ParamInfo::format`]):
/// a number, optionally followed by that unit's suffix (`-3 dB`, `1.2 kHz`, `50%`, `2.0:1`).
/// So a string means the same thing for every plugin: the value in the units `display` shows.
/// A built-in's display units are its stored units, except kHz.
fn built_in_display_value(param: &soundcraft_dsp::ParamInfo, text: &str) -> Option<f32> {
    use soundcraft_dsp::Unit;
    let lower = text.to_lowercase();
    if param.unit == Unit::Db && matches!(lower.as_str(), "-inf" | "-inf db" | "\u{2212}inf db") {
        return Some(param.min);
    }
    let lead = leading_float(text)?;
    let suffix = text.get(lead.end..)?.trim().to_lowercase();
    let scale = match (param.unit, suffix.as_str()) {
        (_, "") => 1.0,
        (Unit::Db, "db") | (Unit::Hz, "hz") | (Unit::Ms, "ms") | (Unit::Percent, "%") | (Unit::Ratio, ":1") => 1.0,
        (Unit::Semitones, "st") | (Unit::Cents, "ct") | (Unit::Seconds, "s") => 1.0,
        (Unit::Hz, "khz") => 1000.0,
        _ => return None,
    };
    Some((lead.value * scale) as f32).filter(|value| value.is_finite())
}

fn text_too_long(text: &str) -> bool {
    text.chars().nth(MAX_PARAM_TEXT_CHARS).is_some()
}

/// Text as it may appear in an error or a response: typed input or a plugin's own display.
/// At most [`MAX_PARAM_TEXT_CHARS`] characters (then `...`), and control characters such as
/// newlines and escapes become U+FFFD so one string cannot fake extra log lines or terminal output.
pub(super) fn shown_text(text: &str) -> String {
    let mut shown = String::new();
    let mut truncated = false;
    for (i, ch) in text.chars().enumerate() {
        if i >= MAX_PARAM_TEXT_CHARS {
            truncated = true;
            break;
        }
        shown.push(if ch.is_control() { char::REPLACEMENT_CHARACTER } else { ch });
    }
    if truncated {
        shown.push_str("...");
    }
    shown
}

/// A number written at the start of `text`: optional sign (`+`, `-` or Unicode minus U+2212),
/// digits and one decimal point. `step` is the place of the last written digit (1, 0.1, …).
struct LeadingNumber {
    value: f64,
    step: f64,
    /// Bytes consumed in the trimmed input.
    end: usize,
}

impl LeadingNumber {
    fn scaled(self, ratio: f64) -> Self {
        Self { value: self.value * ratio, step: self.step * ratio, end: self.end }
    }
}

fn split_first(text: &str) -> Option<(char, &str)> {
    let mut chars = text.chars();
    Some((chars.next()?, chars.as_str()))
}

fn decimal_step(frac_digits: u32) -> f64 {
    let mut step = 1.0_f64;
    for _ in 0..frac_digits.min(12) {
        step /= 10.0;
    }
    step
}

fn leading_float(text: &str) -> Option<LeadingNumber> {
    let s = text.trim();
    let mut rest = s;
    let mut buf = String::new();
    if let Some((c, next)) = split_first(rest)
        && (c == '+' || c == '-' || c == '\u{2212}')
    {
        rest = next;
        buf.push(if c == '\u{2212}' { '-' } else { c });
    }
    let mut saw_digit = false;
    let mut saw_dot = false;
    let mut frac: u32 = 0;
    while let Some((c, next)) = split_first(rest) {
        if c.is_ascii_digit() {
            rest = next;
            buf.push(c);
            saw_digit = true;
            if saw_dot {
                frac = frac.saturating_add(1);
            }
        } else if c == '.' && !saw_dot {
            rest = next;
            buf.push('.');
            saw_dot = true;
        } else {
            break;
        }
    }
    if !saw_digit {
        return None;
    }
    if buf.ends_with('.') {
        buf.pop();
    }
    let value = buf.parse::<f64>().ok().filter(|value| value.is_finite())?;
    let step = if frac == 0 { 1.0 } else { decimal_step(frac) };
    Some(LeadingNumber { value, step, end: s.len().saturating_sub(rest.len()) })
}

/// The whole trimmed string is one number, not a number plus a unit.
fn entire_number(text: &str) -> Option<f64> {
    let trimmed = text.trim();
    let lead = leading_float(trimmed)?;
    (lead.end == trimmed.len()).then_some(lead.value)
}

/// Trim, Unicode-lowercase and collapse inner whitespace.
fn normalize_param_text(text: &str) -> String {
    super::param_key::normalize_key(text)
}

/// `rendered` is `text` plus one trailing unit or label (`29` vs `29 ms`, `50` vs `50%`).
fn display_has_one_extra_suffix(text: &str, rendered: &str) -> bool {
    if text.is_empty() {
        return false;
    }
    let Some(rest) = rendered.strip_prefix(text) else {
        return false;
    };
    let suffix = rest.trim_start();
    if suffix.is_empty() || suffix.chars().any(char::is_whitespace) {
        return false;
    }
    let sep = rest.len().saturating_sub(suffix.len());
    if sep > 1 {
        return false;
    }
    match suffix.chars().next() {
        Some(c) if c.is_ascii_digit() || c == '.' => false,
        Some(_) => true,
        None => false,
    }
}

fn numbers_agree(input: f64, display: f64, display_step: f64) -> bool {
    let diff = (input - display).abs();
    // Half the last displayed digit, a 0.5% relative slack, and a floor for tiny values.
    let tolerance = 1e-6_f64.max(0.5 * display_step.max(0.0)).max(0.005 * display.abs());
    diff <= tolerance
}

/// True when the plugin's display `rendered` is a faithful reading of `text`.
fn plugin_text_matches(text: &str, rendered: &str) -> bool {
    let normalized = normalize_param_text(text);
    let shown = normalize_param_text(rendered);
    if normalized == shown || display_has_one_extra_suffix(&normalized, &shown) {
        return true;
    }
    match (leading_float(text), leading_float(rendered)) {
        (Some(input), Some(display)) => numbers_agree(input.value, display.value, display.step),
        _ => false,
    }
}

/// The unit after the number at the start of `text`, normalized: `khz` for `20.00 kHz`, empty for a
/// bare number.
fn unit_after(text: &str, number: &LeadingNumber) -> String {
    normalize_param_text(text.trim().get(number.end..).unwrap_or_default())
}

/// How many of `to` one `from` is, for units a display switches between as the value grows:
/// `Hz` and `kHz`, `ms` and `s`, or a bare number and `k`. `None` when they aren't related so.
fn unit_ratio(from: &str, to: &str) -> Option<f64> {
    let thousand = |small: &str, large: &str| large.strip_prefix('k') == Some(small) || (!large.is_empty() && small.strip_prefix('m') == Some(large));
    if from == to {
        Some(1.0)
    } else if thousand(to, from) {
        Some(1000.0)
    } else if thousand(from, to) {
        Some(0.001)
    } else {
        None
    }
}

/// The smaller of the units at the parameter's endpoints, which a bare number is taken to be in
/// (`500` between `20.0 Hz` and `20.00 kHz` is 500 Hz).
fn smaller_unit(a: String, b: String) -> String {
    if unit_ratio(&a, &b).is_some_and(|r| r > 1.0) { b } else { a }
}

/// As [`plugin_text_matches`], for a display that shows the value in another unit than `text`:
/// `5000` or `5000 Hz`, shown as `5.00 kHz`.
fn text_matches_across_units(text: &str, rendered: &str, min_text: &str, max_text: &str) -> bool {
    let (Some(input), Some(display)) = (leading_float(text), leading_float(rendered)) else {
        return false;
    };
    let mut unit = unit_after(text, &input);
    if unit.is_empty() {
        let (Some(min_n), Some(max_n)) = (leading_float(min_text), leading_float(max_text)) else {
            return false;
        };
        unit = smaller_unit(unit_after(min_text, &min_n), unit_after(max_text, &max_n));
    }
    unit_ratio(&unit, &unit_after(rendered, &display))
        .is_some_and(|ratio| ratio != 1.0 && numbers_agree(input.value * ratio, display.value, display.step))
}

/// `text` is a bare number outside the numeric display at the parameter's endpoints. Endpoints in
/// related units (`20.0 Hz` and `20.00 kHz`) are compared in the smaller one; in unrelated units
/// they say nothing about a bare number, so there is no range error.
/// The slack is half the endpoint's last digit (so `30.4` is still inside a `30` that has no
/// decimals) and not the round-trip's relative tolerance, which would widen the legal range.
fn text_outside_display_range(text: &str, min_text: &str, max_text: &str) -> bool {
    let Some(number) = entire_number(text) else {
        return false;
    };
    let (Some(mut min_n), Some(mut max_n)) = (leading_float(min_text), leading_float(max_text)) else {
        return false;
    };
    let (min_unit, max_unit) = (unit_after(min_text, &min_n), unit_after(max_text, &max_n));
    match unit_ratio(&min_unit, &max_unit) {
        Some(ratio) if ratio > 1.0 => min_n = min_n.scaled(ratio),
        Some(ratio) if ratio < 1.0 => max_n = max_n.scaled(1000.0),
        Some(_) => {}
        // `0` and `100 %`: one end without its unit is still the same scale.
        None if min_unit.is_empty() || max_unit.is_empty() => {}
        None => return false,
    }
    let (lo, lo_step, hi, hi_step) = if min_n.value <= max_n.value {
        (min_n.value, min_n.step, max_n.value, max_n.step)
    } else {
        (max_n.value, max_n.step, min_n.value, min_n.step)
    };
    let lo_tol = 1e-6_f64.max(0.5 * lo_step.max(0.0));
    let hi_tol = 1e-6_f64.max(0.5 * hi_step.max(0.0));
    number < lo - lo_tol || number > hi + hi_tol
}

/// One parameter key: an id, a whole number, or a name. The result is the parameter to store.
pub(super) fn lookup_param<'a>(cmd: &str, info: &'a soundcraft_dsp::PluginInfo, key: &str) -> Result<&'a soundcraft_dsp::ParamInfo> {
    super::param_key::resolve_param(info, key).map_err(|err| bad(cmd, err.to_string()))
}

/// Every key of a `params` object, resolved before any value is parsed or stored.
pub(super) fn bind_param_values<'a>(
    cmd: &str,
    info: &'a soundcraft_dsp::PluginInfo,
    obj: &'a serde_json::Map<String, Value>,
) -> Result<Vec<(&'a soundcraft_dsp::ParamInfo, &'a Value)>> {
    let bound = super::param_key::resolve_unique_params(info, obj.keys().map(String::as_str)).map_err(|err| bad(cmd, err.to_string()))?;
    let mut out = Vec::with_capacity(bound.len());
    for (key, param) in bound {
        let Some(value) = obj.get(key) else {
            return Err(bad(cmd, format!("`{key}` has no value")));
        };
        out.push((param, value));
    }
    Ok(out)
}

/// Which tracks `mix.insert` fills: one (`track`, or the first selected track, as before), or
/// many when `tracks` is given as ids/names, `"selected"` or `"all"`.
enum InsertTargets {
    One(TrackId),
    Many(Vec<TrackId>),
}

fn insert_targets(e: &Engine, p: &Value) -> Result<InsertTargets> {
    const CMD: &str = "mix.insert";
    let s = e.session();
    let given = |k: &str| p.get(k).is_some_and(|v| !v.is_null());
    if given("track") && given("tracks") {
        return Err(bad(CMD, "give `track` or `tracks`, not both"));
    }
    match p.get("tracks") {
        None | Some(Value::Null) => tracks_required(e, CMD, p)?.first().copied().map(InsertTargets::One).ok_or_else(|| bad(CMD, "no track")),
        Some(Value::String(w)) => {
            let ids: Vec<TrackId> = match w.trim().to_ascii_lowercase().as_str() {
                "selected" => e.target_tracks(),
                "all" => s.tracks.iter().map(|t| t.id).collect(),
                _ => return Err(bad(CMD, "`tracks` must be a list of track ids or names, \"selected\" or \"all\"")),
            };
            if ids.is_empty() {
                return Err(bad(CMD, if w.trim().eq_ignore_ascii_case("all") { "the session has no tracks" } else { "no tracks are selected" }));
            }
            Ok(InsertTargets::Many(ids))
        }
        Some(Value::Array(_)) => Ok(InsertTargets::Many(tracks_required(e, CMD, p)?)),
        Some(_) => Err(bad(CMD, "`tracks` must be a list of track ids or names, \"selected\" or \"all\"")),
    }
}

/// Why a track can't take `info` in an insert slot, or `None` when it can.
fn insert_unsuitable(tr: &soundcraft_model::Track, info: &soundcraft_dsp::PluginInfo) -> Option<&'static str> {
    if !tr.kind.is_audio_path() {
        Some("no inserts on this kind of track")
    } else if info.is_instrument {
        // Inserts get audio only, no MIDI: an instrument there would play nothing over the track.
        Some("an instrument goes in the instrument slot, not an insert")
    } else {
        None
    }
}

fn is_mono_aux(tr: &soundcraft_model::Track) -> bool {
    tr.kind == soundcraft_model::TrackKind::Aux && tr.format == soundcraft_model::ChannelFormat::Mono
}

/// The insert slots of the mono aux tracks that `mix.insert` or `mix.insert_transfer` would make stereo: every plugin
/// there gets a new instance of the new width, made from its stored state.
fn slots_widened(e: &Engine, id: &str, p: &Value) -> Vec<(TrackId, usize)> {
    let (plugin, tracks) = match id {
        "mix.insert" => {
            let Some(info) = str_param(p, "plugin").and_then(super::clap::plugin_info) else { return Vec::new() };
            // Parameters the insert is sure to refuse ask no plugin for its state either. Only the plugin can say
            // whether it reads a text value, so that is left to the insert.
            let readable = |v: &Value| v.is_string() || v.as_f64().is_some_and(f64::is_finite);
            let valid = |obj: &serde_json::Map<String, Value>| {
                bind_param_values("mix.insert", info, obj).is_ok_and(|bound| bound.into_iter().all(|(_, v)| readable(v)))
            };
            if p.get("params").is_some_and(|v| !v.as_object().is_some_and(valid)) {
                return Vec::new();
            }
            let (Ok(targets), Ok(explicit)) = (insert_targets(e, p), optional_slot(p, "mix.insert", INSERT_SLOTS)) else { return Vec::new() };
            let s = e.session();
            // Only the tracks that take the plugin: one the insert skips or refuses keeps its instances.
            let tracks = match targets {
                InsertTargets::One(t) => {
                    let takes = |tr: &soundcraft_model::Track| {
                        insert_unsuitable(tr, info).is_none() && (explicit.is_some() || tr.mixer.inserts.iter().any(Option::is_none))
                    };
                    s.track(t).filter(|tr| takes(tr)).map(|tr| tr.id).into_iter().collect()
                }
                InsertTargets::Many(ids) => {
                    plan_many(s, &ids, info, explicit).1.into_iter().filter(|(_, why)| why.is_none()).map(|(tr, _)| tr.id).collect()
                }
            };
            (info.id.to_string(), tracks)
        }
        "mix.insert_transfer" => {
            let Ok(((from, slot), (to, _), _)) = insert_transfer_checked(e, p) else { return Vec::new() };
            let plugin = e.session().track(from).and_then(|tr| tr.mixer.inserts.get(slot)?.as_ref()).map(|i| i.plugin.clone());
            (plugin.unwrap_or_default(), vec![to])
        }
        _ => return Vec::new(),
    };
    let mono = |t: &TrackId| e.session().track(*t).is_some_and(is_mono_aux);
    // The plugin is asked only for a mono aux: a hosted one may have to be loaded to answer.
    if !tracks.iter().any(mono) || !super::clap::mono_to_stereo(&plugin) {
        return Vec::new();
    }
    tracks.into_iter().filter(mono).flat_map(|t| (0..INSERT_SLOTS).map(move |k| (t, k))).collect()
}

/// A mono aux that takes a mono-in, stereo-out plugin (a reverb) becomes stereo, or the plugin's
/// stereo would be folded back to mono. Says whether it did.
fn widen_mono_aux(tr: &mut soundcraft_model::Track, mono_to_stereo: bool) -> bool {
    let widen = mono_to_stereo && is_mono_aux(tr);
    if widen {
        super::track::set_width(tr, soundcraft_model::ChannelFormat::Stereo);
    }
    widen
}

/// With no `slot` given, the slot free on the most of `tracks` (the lowest such one), so every
/// track that can take the plugin counts; `None` when none of them has a free slot.
fn shared_free_slot<'a>(tracks: impl Iterator<Item = &'a soundcraft_model::Track>) -> Option<usize> {
    let mut free = [0usize; INSERT_SLOTS];
    for tr in tracks {
        for (n, ins) in free.iter_mut().zip(&tr.mixer.inserts) {
            *n += usize::from(ins.is_none());
        }
    }
    // The lowest slot among those free on the most tracks.
    let best = free.iter().copied().max().filter(|n| *n > 0)?;
    free.iter().position(|n| *n == best)
}

/// The plugin with any `params` given, checked before anything changes, on top of its starting
/// parameters for a built-in one. A hosted plugin keeps its own initial state for the rest: the
/// defaults it reports need not be what it loads with (#2681).
/// `at` is the one track and slot it goes to; parameter text is then parsed by the live instance
/// there when the app has the same plugin loaded. Many tracks have no single instance to ask.
fn new_insert(e: &mut Engine, p: &Value, info: &soundcraft_dsp::PluginInfo, rate: f32, at: Option<(TrackId, usize)>) -> Result<Insert> {
    let mut ins = Insert::new(info.id);
    if !soundcraft_mix::is_third_party(info.id) {
        for pi in info.params {
            ins.params.insert(pi.id.to_string(), info.start(pi));
        }
    }
    if let Some(params) = p.get("params") {
        let obj = params.as_object().ok_or_else(|| bad("mix.insert", "`params` must be an object"))?;
        // Every key resolves before a value is parsed or the slot is written.
        let bound = bind_param_values("mix.insert", info, obj)?;
        let (t, slot) = at.unwrap_or((TrackId(0), 0));
        let mut sources = e.plugin_sources();
        if at.is_none() {
            sources.live = None;
        }
        let mut resolver = ParameterValueResolver::new("mix.insert", ins.clone(), rate, t, slot, sources);
        let mut set = Vec::with_capacity(bound.len());
        for (pi, v) in bound {
            set.push((pi.id.to_string(), resolver.resolve(pi, v)?));
        }
        ins.params.extend(with_linked_sides(&ins, set));
    }
    Ok(ins)
}

/// For an insert on many tracks: the slot it uses, and each track with why it is skipped (`None`: it takes the plugin).
/// With no slot, every track has a reason (none of them has a free slot).
fn plan_many<'a>(
    s: &'a Session,
    ids: &[TrackId],
    info: &soundcraft_dsp::PluginInfo,
    explicit: Option<usize>,
) -> (Option<usize>, Vec<(&'a soundcraft_model::Track, Option<&'static str>)>) {
    let tracks: Vec<&soundcraft_model::Track> = ids.iter().filter_map(|t| s.track(*t)).collect();
    let slot = explicit.or_else(|| shared_free_slot(tracks.iter().copied().filter(|tr| insert_unsuitable(tr, info).is_none())));
    let skipped = |tr: &soundcraft_model::Track| {
        let full = tr.mixer.inserts.iter().all(Option::is_some);
        insert_unsuitable(tr, info).or(match slot {
            Some(k) if tr.mixer.inserts.get(k).is_some_and(Option::is_none) => None,
            _ if full => Some("no free insert slot"),
            _ => Some("slot in use"),
        })
    };
    (slot, tracks.into_iter().map(|tr| (tr, skipped(tr))).collect())
}

/// Inserts a plugin on one track, or on many at once (`tracks`: ids/names, `"selected"` or `"all"`).
/// Many tracks get the same slot: `slot`, or else the slot free on the most of those that can take
/// the plugin (the lowest of equals); the reply's `slot` is null when none has a free slot.
/// Tracks whose slot is in use or that can't take the plugin are skipped and listed with the
/// reason; the whole call is one undo step. Each reply entry gives the width its strip processes.
fn insert(e: &mut Engine, p: &Value) -> Result<Value> {
    let plugin = str_param(p, "plugin").ok_or_else(|| bad("mix.insert", "`plugin` required"))?.to_string();
    let info = super::clap::plugin_info(&plugin).ok_or_else(|| super::clap::unknown_plugin("mix.insert", &plugin))?;
    let targets = insert_targets(e, p)?;
    let explicit = optional_slot(p, "mix.insert", INSERT_SLOTS)?;
    let wide = super::clap::mono_to_stereo(info.id);
    let rate = e.session().sample_rate.as_f64() as f32;
    let ids = match targets {
        InsertTargets::One(t) => {
            let slot = {
                let tr = e.session().track(t).ok_or_else(|| bad("mix.insert", "no track"))?;
                // As for many tracks: a track that can't take the plugin is refused, not given an insert that does nothing.
                if let Some(reason) = insert_unsuitable(tr, info) {
                    return Err(bad("mix.insert", reason));
                }
                explicit
                    .or_else(|| tr.mixer.inserts.iter().position(Option::is_none))
                    .ok_or_else(|| bad("mix.insert", "all insert slots are in use"))?
            };
            let ins = new_insert(e, p, info, rate, Some((t, slot)))?;
            let before = e.session_arc();
            let tr = e.session_mut().track_mut(t).ok_or_else(|| bad("mix.insert", "no track"))?;
            if let Some(sl) = tr.mixer.inserts.get_mut(slot) {
                let other = sl.as_ref().is_some_and(|old| old.plugin != ins.plugin);
                *sl = Some(ins);
                if other {
                    drop_insert_lanes(tr, slot);
                }
            }
            let widened = widen_mono_aux(tr, wide);
            e.replace_rewidened_states(&before);
            // A new insert is a new instance, even of the plugin the slot held. An audition on the
            // slot was the old one's, and a view working on the old one must not take this one for it.
            e.replace_plugin_state(t, slot);
            e.set_audition(t, slot, None);
            e.retake_insert(t, slot);
            return Ok(with_recent(e, info.id, json!({"track": t, "slot": slot, "plugin": info.id, "widened": widened})));
        }
        InsertTargets::Many(ids) => ids,
    };
    let ins = new_insert(e, p, info, rate, None)?;
    let s = e.session();
    let (slot, tracks) = plan_many(s, &ids, info, explicit);
    // Decide every track first, so a call that skips them all leaves the document (and undo) alone.
    let main = soundcraft_mix::main_channels(s);
    let (mut fill, mut inserted, mut skipped) = (Vec::new(), Vec::new(), Vec::new());
    for (tr, reason) in tracks {
        match reason {
            Some(reason) => skipped.push(json!({"track": tr.id, "name": tr.name, "reason": reason})),
            None => {
                fill.push(tr.id);
                let mut after = (*tr).clone();
                widen_mono_aux(&mut after, wide);
                let format = soundcraft_mix::strip_processing_format(&after, main);
                inserted.push(json!({"track": tr.id, "name": tr.name, "slot": slot, "format": format.label()}));
            }
        }
    }
    if let (false, Some(slot)) = (fill.is_empty(), slot) {
        let before = e.session_arc();
        for t in fill {
            if let Some(tr) = e.session_mut().track_mut(t)
                && let Some(sl) = tr.mixer.inserts.get_mut(slot)
            {
                *sl = Some(ins.clone());
                widen_mono_aux(tr, wide);
                // As on one track: each new insert is a new instance.
                e.replace_plugin_state(t, slot);
            }
        }
        e.replace_rewidened_states(&before);
    }
    let took = !inserted.is_empty();
    let reply = json!({"plugin": info.id, "slot": slot, "inserted": inserted, "skipped": skipped});
    // Recent only when a track took it.
    Ok(if took { with_recent(e, info.id, reply) } else { reply })
}

/// Notes an inserted plugin in the plugin windows' Recent list; a save that fails keeps it for this run and says so
/// in the reply's `warnings`.
fn with_recent(e: &mut Engine, plugin: &str, mut reply: Value) -> Value {
    if let Some(warning) = super::plugins::note_recent(e, plugin) {
        reply["warnings"] = json!([warning]);
    }
    reply
}

fn insert_remove(e: &mut Engine, p: &Value) -> Result<Value> {
    let (t, slot) = track_slot(e, p, "mix.insert_remove", INSERT_SLOTS)?;
    if let Some(tr) = e.session_mut().track_mut(t) {
        empty_insert_slot(tr, slot);
    }
    Ok(json!({}))
}

/// Takes the plugin out of an insert slot, and its automation with it. A slot that is empty already has nothing taken
/// out: a curve a script wrote for it stays.
pub(super) fn empty_insert_slot(tr: &mut soundcraft_model::Track, slot: usize) {
    if tr.mixer.inserts.get_mut(slot).is_some_and(|s| s.take().is_some()) {
        drop_insert_lanes(tr, slot);
    }
}

/// Takes the send out of a send slot, and its automation with it. A slot that is empty already has nothing taken out:
/// a curve a script wrote for it stays. Returns whether a send was taken out: the caller then marks the slot with
/// [`Engine::replace_send`], so a send that comes into it is not taken for this one.
pub(super) fn empty_send_slot(tr: &mut soundcraft_model::Track, slot: usize) -> bool {
    let emptied = tr.mixer.sends.get_mut(slot).is_some_and(|s| s.take().is_some());
    if emptied {
        drop_lanes(tr, |a| send_transfer::send_of(a).map(usize::from) == Some(slot));
    }
    emptied
}

/// Takes a slot's automation away with what it drove, or whatever comes into the slot next would follow a curve that
/// was drawn for something else. A lane on show gives way to the volume's, as in a transfer.
pub(super) fn drop_lanes(tr: &mut soundcraft_model::Track, of_slot: impl Fn(&AutoParam) -> bool) {
    tr.automation.retain(|l| !of_slot(&l.param));
    if soundcraft_model::parse_auto_param(&tr.view).is_some_and(|a| of_slot(&a)) {
        tr.view = "volume".into();
    }
}

fn drop_insert_lanes(tr: &mut soundcraft_model::Track, slot: usize) {
    drop_lanes(tr, |a| matches!(a, AutoParam::Plugin { slot: s, .. } if usize::from(*s) == slot));
}

const BYPASS: &str = "mix.insert_bypass";

/// The tracks `mix.insert_bypass` reaches: `tracks` as a list, `"selected"` or `"all"`; without
/// `tracks`, one track as before, `track` or the first selected track.
fn bypass_tracks(e: &Engine, p: &Value) -> Result<Vec<TrackId>> {
    if p.get("track").is_some() && p.get("tracks").is_some() {
        return Err(bad(BYPASS, "pass `track` or `tracks`, not both"));
    }
    match p.get("tracks") {
        Some(Value::String(s)) if s == "all" => Ok(e.session().tracks.iter().map(|t| t.id).collect()),
        Some(Value::String(s)) if s == "selected" => {
            let t = e.target_tracks();
            if t.is_empty() { Err(bad(BYPASS, "no tracks are selected")) } else { Ok(t) }
        }
        Some(Value::Array(_)) => tracks_required(e, BYPASS, p),
        None => single_track(e, p),
        Some(_) => Err(bad(BYPASS, "`tracks` must be a list of tracks, \"selected\" or \"all\"")),
    }
}

/// The single track a call without `tracks` reaches: `track`, or the first selected track.
fn single_track(e: &Engine, p: &Value) -> Result<Vec<TrackId>> {
    tracks_required(e, BYPASS, p)?.first().map(|&t| vec![t]).ok_or_else(|| bad(BYPASS, "no track"))
}

/// The slots `mix.insert_bypass` reaches: `slots` (a list) or `slot`, in order, without repeats.
fn bypass_slots(p: &Value) -> Result<Vec<usize>> {
    let list = match (p.get("slot"), p.get("slots")) {
        (Some(_), Some(_)) => return Err(bad(BYPASS, "pass `slot` or `slots`, not both")),
        (Some(_), None) => return slot_of(p, "slot", INSERT_SLOTS).map(|s| vec![s]).ok_or_else(|| slot_error(BYPASS, INSERT_SLOTS)),
        (None, Some(Value::Array(a))) if !a.is_empty() => a,
        _ => return Err(bad(BYPASS, format!("`slot` or `slots` (a non-empty list of {}) required", slot_range(INSERT_SLOTS)))),
    };
    let mut out = Vec::with_capacity(list.len());
    for v in list {
        let s = slot_value(v, INSERT_SLOTS).ok_or_else(|| bad(BYPASS, format!("`slots` entries must be {}, not {v}", slot_range(INSERT_SLOTS))))?;
        if !out.contains(&s) {
            out.push(s);
        }
    }
    Ok(out)
}

/// The bypass state of the plugin in `slot` on `t`, or `None` for an empty slot.
fn bypass_state(s: &Session, t: TrackId, slot: usize) -> Option<bool> {
    s.track(t)?.mixer.inserts.get(slot)?.as_ref().map(|i| i.bypass)
}

/// Whether `plan` already holds the plugin in `slot` on `t`.
fn planned(plan: &[(TrackId, usize, bool)], t: TrackId, slot: usize) -> bool {
    plan.iter().any(|&(pt, ps, _)| pt == t && ps == slot)
}

/// Union, then set: every requested plugin flips on its own (or takes `value`), then each linked
/// group partner holding a plugin in the same slot takes the state of the first requested plugin
/// that reaches it. Each plugin is worked out once, so two grouped tracks in one call never undo
/// each other. Returns the plan and how many of its entries were requested (they come first).
fn bypass_plan(s: &Session, tracks: &[TrackId], slots: &[usize], value: Option<bool>) -> (Vec<(TrackId, usize, bool)>, usize) {
    let mut plan: Vec<(TrackId, usize, bool)> = Vec::new();
    for &t in tracks {
        for &slot in slots {
            if let Some(b) = bypass_state(s, t, slot)
                && !planned(&plan, t, slot)
            {
                plan.push((t, slot, value.unwrap_or(!b)));
            }
        }
    }
    let requested = plan.len();
    for i in 0..requested {
        let (t, slot, bypass) = plan[i];
        for id in grouped_ids(s, t, &slot_attribute("insert", slot, "bypass")) {
            if bypass_state(s, id, slot).is_some() && !planned(&plan, id, slot) {
                plan.push((id, slot, bypass));
            }
        }
    }
    (plan, requested)
}

/// Makes the plugin in one slot of one track inactive, or active again.
fn insert_active(e: &mut Engine, p: &Value) -> Result<Value> {
    let cmd = "mix.insert_active";
    if p.get("track").is_some() && p.get("tracks").is_some() {
        return Err(bad(cmd, "pass `track` or `tracks`, not both"));
    }
    if p.get("tracks").is_some_and(|t| !t.is_array()) {
        return Err(bad(cmd, "`tracks` must be a list of one track"));
    }
    let tracks = tracks_required(e, cmd, p)?;
    if p.get("tracks").is_some() && tracks.len() > 1 {
        return Err(bad(cmd, "takes one track at a time"));
    }
    let track = *tracks.first().ok_or_else(|| bad(cmd, "no track"))?;
    let slot = slot_of(p, "slot", INSERT_SLOTS).ok_or_else(|| slot_error(cmd, INSERT_SLOTS))?;
    let value = match p.get("value") {
        None | Some(Value::Null) => None,
        Some(Value::Bool(b)) => Some(*b),
        Some(_) => return Err(bad(cmd, "`value` must be true or false")),
    };
    let ins = e.session_mut().track_mut(track).and_then(|t| t.mixer.inserts.get_mut(slot)).and_then(Option::as_mut);
    let ins = ins.ok_or_else(|| bad(cmd, "empty slot"))?;
    ins.active = value.unwrap_or(!ins.active);
    Ok(json!({"track": track, "slot": slot, "active": ins.active}))
}

/// Bypass the plugins in `slots` on `tracks` as one change: `value` sets them all alike, and no
/// `value` flips each on its own, so a chain of mixed states swaps them. Empty slots are skipped.
/// Linked group partners follow, and every plugin changes once (see the body).
fn insert_bypass(e: &mut Engine, p: &Value) -> Result<Value> {
    let tracks = bypass_tracks(e, p)?;
    let slots = bypass_slots(p)?;
    let value = match p.get("value") {
        None | Some(Value::Null) => None,
        Some(Value::Bool(b)) => Some(*b),
        Some(_) => return Err(bad(BYPASS, "`value` must be true or false")),
    };
    let single = tracks.len() == 1 && slots.len() == 1;
    let s = e.session_mut();
    let (plan, requested) = bypass_plan(s, &tracks, &slots, value);
    if plan.is_empty() {
        return Err(bad(BYPASS, if single { "empty slot" } else { "no plugins in those slots" }));
    }
    let mut changed = Vec::with_capacity(plan.len());
    for &(t, slot, bypass) in &plan {
        if let Some(ins) = s.track_mut(t).and_then(|tr| tr.mixer.inserts.get_mut(slot)).and_then(Option::as_mut) {
            ins.bypass = bypass;
            changed.push(json!({"track": t, "slot": slot, "bypass": bypass}));
        }
    }
    let bypassed = changed.iter().filter(|c| c["bypass"] == true).count();
    let mut r = json!({"bypassed": bypassed, "active": changed.len() - bypassed});
    // One requested plugin reports its state, whatever its group partners took along with it.
    if requested == 1 {
        r["bypass"] = json!(plan[0].2);
    }
    r["changed"] = Value::Array(changed);
    Ok(r)
}

/// A finite JSON number as a stored value; `None` for text (or anything else) the resolver reads.
pub(super) fn finite_number(value: &Value) -> Option<f32> {
    value.as_f64().filter(|number| number.is_finite()).map(|number| number as f32)
}

fn insert_param(e: &mut Engine, p: &Value) -> Result<Value> {
    let (t, slot) = track_plugin_slot(e, p, "mix.insert_param")?;
    let param = param_id("mix.insert_param", p, "param")?;
    let value = p.get("value").ok_or_else(|| bad("mix.insert_param", "`value` must be a finite number or string"))?;
    let plugin = plugin_ref(e.session(), t, slot, "mix.insert_param")?.plugin.clone();
    let index = plugin_slot_index(slot);
    let Some(info) = super::clap::plugin_info(&plugin) else {
        return Err(super::clap::unknown_plugin("mix.insert_param", &plugin));
    };
    let pi = lookup_param("mix.insert_param", info, &param)?;
    // A knob drag sends a number on every tick: store it without copying the insert (and its
    // state blob). Only text needs the resolver, and with it one copy.
    let v = if let Some(number) = finite_number(value) {
        pi.clamp(number)
    } else {
        let ins = plugin_ref(e.session(), t, slot, "mix.insert_param")?.clone();
        let rate = e.session().sample_rate.as_f64() as f32;
        let sources = e.plugin_sources();
        let mut resolver = ParameterValueResolver::new("mix.insert_param", ins, rate, t, index, sources);
        resolver.resolve(pi, value)?
    };
    let ins = plugin_mut(e.session_mut(), t, slot, "mix.insert_param")?;
    let given = vec![(pi.id.to_string(), v)];
    let mut edits = Vec::new();
    store_params(ins, t, &given, &mut edits);
    let plugin = ins.plugin.clone();
    // Linked controls belong to an insert slot; an instrument has none.
    let (linked, skipped) = match slot {
        PluginSlot::Insert(i) => {
            let (linked, skipped) = linked_inserts(e.session(), t, i, &plugin, e.keeps_freeze_of(t, i));
            link_plugin_controls(e.session_mut(), &linked, i, &given, None, &mut edits);
            for (id, k, v) in edits {
                e.stage_insert_edit(id, i, k, v);
            }
            (linked, skipped)
        }
        PluginSlot::Instrument => (Vec::new(), 0),
    };
    Ok(json!({"value": v, "param": pi.id, "id": pi.id, "name": pi.name, "linked": linked, "skipped": skipped}))
}

/// `set`, and after it the settings of `ins` that move along with those (Mod Delay's linked sides, the knobs a
/// Reverb's type starts with).
fn with_linked_sides(ins: &Insert, mut set: Vec<(String, f32)>) -> Vec<(String, f32)> {
    let also = soundcraft_dsp::linked_sides(&ins.plugin, &set, |id| ins.params.get(id).copied());
    set.extend(also);
    set
}

/// Stores `values` in `ins` on track `t`, with what moves along there. Each value that changes goes to `edits`.
fn store_params(ins: &mut Insert, t: TrackId, values: &[(String, f32)], edits: &mut Vec<(TrackId, String, f32)>) {
    for (k, v) in with_linked_sides(ins, values.to_vec()) {
        if ins.params.insert(k.clone(), v) != Some(v) {
            edits.push((t, k, v));
        }
    }
}

/// Linked plugin controls: the siblings in `linked` ([`linked_plugin_tracks`]) take the same values,
/// by parameter id. Their values are set here, in this one command, so they share its undo step and
/// nothing re-propagates from them. Each sibling value that changes is pushed to `edits`, for the
/// in-place edit log.
fn link_plugin_controls(
    s: &mut Session,
    linked: &[TrackId],
    slot: usize,
    values: &[(String, f32)],
    preset: Option<&str>,
    edits: &mut Vec<(TrackId, String, f32)>,
) {
    for &id in linked {
        if let Some(i) = s.track_mut(id).and_then(|tr| tr.mixer.inserts.get_mut(slot)).and_then(Option::as_mut) {
            store_params(i, id, values, edits);
            if let Some(p) = preset {
                name_settings(i, p);
            }
        }
    }
}

/// Names the values an insert's knobs have. One that plays a file goes by the file's name: the knobs don't change what
/// it plays.
fn name_settings(ins: &mut Insert, preset: &str) {
    if ins.state.is_none() || !soundcraft_dsp::keeps_file(&ins.plugin) {
        ins.preset = preset.to_string();
    }
}

/// The tracks whose insert follows the controls of `plugin` in `slot` of `t`, and how many linked ones hold another.
pub(super) fn linked_plugin_tracks(s: &Session, t: TrackId, slot: usize, plugin: &str) -> (Vec<TrackId>, usize) {
    let mut others = grouped_ids(s, t, &slot_attribute("insert", slot, "controls"));
    others.retain(|&id| id != t);
    let all = others.len();
    others.retain(|&id| s.track(id).and_then(|tr| tr.mixer.inserts.get(slot)?.as_ref()).is_some_and(|i| i.plugin == plugin));
    let skipped = all - others.len();
    (others, skipped)
}

/// As [`linked_plugin_tracks`], for one value. With `same_sound` the plugin reported it by itself: it must not reach a
/// track a freeze holds the sound of, which it would unfreeze.
pub(crate) fn linked_inserts(s: &Session, t: TrackId, slot: usize, plugin: &str, same_sound: bool) -> (Vec<TrackId>, usize) {
    let (mut linked, skipped) = linked_plugin_tracks(s, t, slot, plugin);
    if same_sound {
        let held = crate::freeze::held(s, |t| t.frozen);
        linked.retain(|t| !held.contains(t));
    }
    (linked, skipped)
}

/// Apply many parameters at once (preset recall); values are clamped. Unknown keys and
/// invalid values are errors, not silent no-ops: a typo must not look like success.
fn insert_params(e: &mut Engine, p: &Value) -> Result<Value> {
    let (t, slot) = track_plugin_slot(e, p, "mix.insert_params")?;
    let obj = p.get("params").and_then(Value::as_object).cloned().ok_or_else(|| bad("mix.insert_params", "`params` must be an object"))?;
    let ins = plugin_ref(e.session(), t, slot, "mix.insert_params")?.clone();
    let preset = str_param(p, "preset").map(str::to_string);
    let info = super::clap::plugin_info(&ins.plugin).ok_or_else(|| super::clap::unknown_plugin("mix.insert_params", &ins.plugin))?;
    // Keys first, including duplicates, so a later failure cannot store an earlier value.
    let bound = bind_param_values("mix.insert_params", info, &obj)?;
    let index = plugin_slot_index(slot);
    let rate = e.session().sample_rate.as_f64() as f32;
    let mut values = Vec::with_capacity(bound.len());
    {
        let sources = e.plugin_sources();
        let mut resolver = ParameterValueResolver::new("mix.insert_params", ins, rate, t, index, sources);
        for (pi, value) in bound {
            values.push((pi.id.to_string(), resolver.resolve(pi, value)?));
        }
    }
    let set = values;
    let ins = plugin_mut(e.session_mut(), t, slot, "mix.insert_params")?;
    let mut edits = Vec::new();
    store_params(ins, t, &set, &mut edits);
    if let Some(name) = &preset {
        name_settings(ins, name);
    }
    let plugin = ins.plugin.clone();
    // Naming a preset without setting values (a save) stays on this insert: a linked member may hold
    // other settings, and the name must not be put on them.
    let (linked, skipped) = match slot {
        PluginSlot::Insert(i) => {
            let linked = if set.is_empty() {
                (Vec::new(), 0)
            } else {
                let (linked, skipped) = linked_plugin_tracks(e.session(), t, i, &plugin);
                link_plugin_controls(e.session_mut(), &linked, i, &set, preset.as_deref(), &mut edits);
                (linked, skipped)
            };
            for (id, k, v) in edits {
                e.stage_insert_edit(id, i, k, v);
            }
            linked
        }
        PluginSlot::Instrument => (Vec::new(), 0),
    };
    Ok(json!({"set": set.len(), "linked": linked, "skipped": skipped}))
}

/// Solo a band of an insert for listening, beside the session (see `Engine::set_audition`).
fn insert_audition(e: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "mix.insert_audition";
    let t = tracks_required(e, CMD, p)?.first().copied().ok_or_else(|| bad(CMD, "no track"))?;
    let slot = slot_of(p, "insert", INSERT_SLOTS).ok_or_else(|| slot_error(CMD, INSERT_SLOTS))?;
    let band = match p.get("band") {
        None | Some(Value::Null) => None,
        Some(v) => {
            let ins =
                e.session().track(t).and_then(|tr| tr.mixer.inserts.get(slot)).and_then(Option::as_ref).ok_or_else(|| bad(CMD, "empty slot"))?;
            let info = super::clap::plugin_info(&ins.plugin).ok_or_else(|| bad(CMD, "unknown plugin"))?;
            let solo = info
                .params
                .iter()
                .find(|x| x.id == soundcraft_mix::AUDITION_PARAM)
                .ok_or_else(|| bad(CMD, format!("`{}` has no bands to audition", info.id)))?;
            let b = v
                .as_f64()
                .filter(|b| b.fract() == 0.0 && *b >= 1.0 && *b <= f64::from(solo.max))
                .ok_or_else(|| bad(CMD, format!("`band` is 1..{}", solo.max)))?;
            Some(b as f32)
        }
    };
    let id = e.set_audition(t, slot, band);
    Ok(json!({"auditioning": band, "id": id}))
}

/// The used plugin slots `mix.insert_transfer` or `mix.insert_move` (both insert slots of either)
/// or `mix.instrument_transfer` (both tracks' instrument slots) would take plugins from or replace
/// (see [`Engine::plugin_slots_moved`]). A replaced plugin's live state is what Undo brings back,
/// so it must be stored first too. A command that makes a mono aux stereo (`mix.insert` too) names all of that
/// track's plugins. A move the command would refuse names none.
pub(super) fn plugin_slots_moved(e: &Engine, id: &str, p: &Value) -> Vec<(TrackId, usize)> {
    let mut slots = match id {
        "mix.load_plugin_preset" | "mix.set_plugin_settings" => match track_plugin_slot(e, p, id) {
            Ok((t, slot)) => match (plugin_ref(e.session(), t, slot, id), slot) {
                (Ok(ins), _) if !super::plugin_presets::can_replace(id, &ins.plugin, p) => Vec::new(),
                (Ok(ins), PluginSlot::Insert(slot)) => {
                    std::iter::once(t).chain(linked_plugin_tracks(e.session(), t, slot, &ins.plugin).0).map(|t| (t, slot)).collect()
                }
                (Ok(_), PluginSlot::Instrument) => vec![(t, soundcraft_mix::INSTRUMENT_SLOT)],
                (Err(_), _) => Vec::new(),
            },
            Err(_) => Vec::new(),
        },
        "mix.insert_transfer" => insert_transfer_checked(e, p).map(|(src, dst, _)| vec![src, dst]).unwrap_or_default(),
        "mix.insert_move" => {
            match (tracks_required(e, id, p).ok().and_then(|t| t.first().copied()), slot_of(p, "from", INSERT_SLOTS), slot_of(p, "to", INSERT_SLOTS))
            {
                (Some(t), Some(from), Some(to)) if from != to => vec![(t, from), (t, to)],
                _ => Vec::new(),
            }
        }
        "mix.instrument_transfer" => {
            let from = tracks_required(e, id, p).ok().and_then(|t| t.first().copied());
            let to = track_param(e, id, p, "to_track").ok().flatten();
            let has_slot = |t| super::instrument::has_instrument_slot(e, t);
            let has_instrument = |t| e.session().track(t).is_some_and(|tr| tr.instrument.is_some());
            match (from, to) {
                // The instrument it replaces is named too: Undo brings that one back with the state
                // it last stored, so a host must store its live state first or refuse.
                (Some(from), Some(to))
                    if from != to && has_slot(from) && has_slot(to) && has_instrument(from) && super::flag_param(p, id, "copy").is_ok() =>
                {
                    vec![(from, soundcraft_mix::INSTRUMENT_SLOT), (to, soundcraft_mix::INSTRUMENT_SLOT)]
                }
                _ => Vec::new(),
            }
        }
        _ => Vec::new(),
    };
    let used = |&(t, k): &(TrackId, usize)| {
        e.session().track(t).is_some_and(|tr| {
            if k == soundcraft_mix::INSTRUMENT_SLOT { tr.instrument.is_some() } else { tr.mixer.inserts.get(k).is_some_and(Option::is_some) }
        })
    };
    for slot in slots_widened(e, id, p) {
        if !slots.contains(&slot) {
            slots.push(slot);
        }
    }
    slots.into_iter().filter(used).collect()
}

/// The used plugin slots other commands copy, replace, remove or give another width (see [`Engine::plugin_slots_taken`]).
pub(super) fn plugin_slots_taken(e: &Engine, id: &str, p: &Value) -> Vec<(TrackId, usize)> {
    let slots = match id {
        // Without a slot, or on many tracks, it only fills empty slots.
        "mix.insert" => match (insert_targets(e, p), slot_of(p, "slot", INSERT_SLOTS)) {
            (Ok(InsertTargets::One(t)), Some(slot)) => vec![(t, slot)],
            _ => Vec::new(),
        },
        "mix.insert_remove" => track_slot(e, p, id, INSERT_SLOTS).map(|slot| vec![slot]).unwrap_or_default(),
        "mix.instrument" | "mix.sampler_load" => {
            tracks_required(e, id, p).ok().and_then(|t| t.first().map(|t| vec![(*t, soundcraft_mix::INSTRUMENT_SLOT)])).unwrap_or_default()
        }
        "track.duplicate" | "track.delete" | "track.load_preset" => {
            // A copy without its inserts still has its instrument.
            let inserts = if id == "track.duplicate" && !bool_or(p, "inserts", true) { 0 } else { INSERT_SLOTS };
            let slots = |t| (0..inserts).chain([soundcraft_mix::INSTRUMENT_SLOT]).map(move |slot| (t, slot));
            tracks_required(e, id, p).unwrap_or_default().into_iter().flat_map(slots).collect()
        }
        // Only those made for another width: an instrument that plays on isn't asked for its state.
        "track.change_width" => {
            let format = str_param(p, "format").and_then(soundcraft_model::ChannelFormat::from_id);
            let main = soundcraft_mix::main_channels(e.session());
            let slots = |t: TrackId| {
                let (now, format) = (e.session().track(t)?, format?);
                let then = soundcraft_model::Track { format, ..now.clone() };
                let made_again =
                    move |slot: &usize| soundcraft_mix::instance_channels(now, main, *slot) != soundcraft_mix::instance_channels(&then, main, *slot);
                Some((0..INSERT_SLOTS).chain([soundcraft_mix::INSTRUMENT_SLOT]).filter(made_again).map(move |slot| (t, slot)))
            };
            tracks_required(e, id, p).unwrap_or_default().into_iter().filter_map(slots).flatten().collect()
        }
        "setup.main_format" => {
            let masters = e.session().tracks.iter().filter(|t| t.kind == soundcraft_model::TrackKind::Master).map(|t| t.id);
            masters.flat_map(|t| (0..INSERT_SLOTS).map(move |slot| (t, slot))).collect()
        }
        "edit.undo" => e.plugin_slots_undone(),
        _ => Vec::new(),
    };
    slots.into_iter().filter(|slot| slot_used(e, *slot)).collect()
}

fn slot_used(e: &Engine, (t, k): (TrackId, usize)) -> bool {
    e.session().track(t).is_some_and(|tr| {
        if k == soundcraft_mix::INSTRUMENT_SLOT { tr.instrument.is_some() } else { tr.mixer.inserts.get(k).is_some_and(Option::is_some) }
    })
}

fn insert_move(e: &mut Engine, p: &Value) -> Result<Value> {
    let t = tracks_required(e, "mix.insert_move", p)?.first().copied().ok_or_else(|| bad("mix.insert_move", "no track"))?;
    let from = slot_of(p, "from", INSERT_SLOTS).ok_or_else(|| bad("mix.insert_move", "`from` slot"))?;
    let to = slot_of(p, "to", INSERT_SLOTS).ok_or_else(|| bad("mix.insert_move", "`to` slot"))?;
    if from == to {
        return Ok(json!({}));
    }
    let slot8 = |k: usize| u8::try_from(k).map_err(|_| bad("mix.insert_move", "slot"));
    let (from8, to8) = (slot8(from)?, slot8(to)?);
    let mut moved_lanes = false;
    if let Some(tr) = e.session_mut().track_mut(t) {
        let used = |k: usize| tr.mixer.inserts.get(k).is_some_and(Option::is_some);
        let (from_used, to_used) = (used(from), used(to));
        moved_lanes = from_used || to_used;
        tr.mixer.inserts.swap(from, to);
        // Automation is keyed by slot: each plugin's goes with it, the lane on show too. A slot with no plugin has
        // nothing to hand over: moving a plugin into it replaces the curves there, as a drag does, and when both are
        // empty the curves stay where they are.
        if from_used != to_used {
            drop_insert_lanes(tr, if from_used { to } else { from });
        }
        if from_used || to_used {
            let moved = |k: u8| match k {
                k if k == from8 => to8,
                k if k == to8 => from8,
                k => k,
            };
            for l in &mut tr.automation {
                if let AutoParam::Plugin { slot, .. } = &mut l.param {
                    *slot = moved(*slot);
                }
            }
            if let Some(AutoParam::Plugin { slot, param }) = AutoParam::parse(&tr.view)
                && moved(slot) != slot
            {
                tr.view = format!("plugin:{}:{param}", char::from(b'a' + moved(slot)));
            }
        }
    }
    if moved_lanes {
        e.note_lanes_moved(t, from);
        e.note_lanes_moved(t, to);
    }
    e.swap_auditions(t, from, to);
    // Two instances of one plugin swapped must swap their live settings too.
    e.replace_plugin_state(t, from);
    e.replace_plugin_state(t, to);
    // Alike or not, each slot holds the other's insert now: a view of the old one must not take it for its own.
    e.retake_insert(t, from);
    e.retake_insert(t, to);
    Ok(json!({}))
}

/// Where `mix.insert_copy` and `mix.send_copy` put the copy: the track (`to_track`, else the source
/// track), and the slot (`to`, else the first free one). Copying a slot onto itself is an error.
fn copy_target(
    e: &Engine,
    p: &Value,
    cmd: &str,
    max: usize,
    from_track: TrackId,
    from: usize,
    free: impl Fn(&soundcraft_model::Track) -> Option<usize>,
) -> Result<(TrackId, usize)> {
    let to_track = cmd::track_param(e, cmd, p, "to_track")?.unwrap_or(from_track);
    let tr = e.session().track(to_track).ok_or_else(|| bad(cmd, "no track"))?;
    let to = match p.get("to") {
        None | Some(Value::Null) => free(tr).ok_or_else(|| bad(cmd, "all slots on the target track are in use"))?,
        Some(_) => slot_of(p, "to", max).ok_or_else(|| bad(cmd, format!("`to` must be 0..{} or a..{}", max - 1, (b'a' + max as u8 - 1) as char)))?,
    };
    if (to_track, to) == (from_track, from) {
        return Err(bad(cmd, "the copy would land on the slot it is copied from"));
    }
    Ok((to_track, to))
}

fn insert_copy(e: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "mix.insert_copy";
    let from_track = tracks_required(e, CMD, p)?.first().copied().ok_or_else(|| bad(CMD, "no track"))?;
    let from = slot_of(p, "from", INSERT_SLOTS).ok_or_else(|| bad(CMD, "`from` must be an insert slot"))?;
    let source = e
        .session()
        .track(from_track)
        .and_then(|t| t.mixer.inserts.get(from).cloned().flatten())
        .ok_or_else(|| bad(CMD, "the slot to copy from is empty"))?;
    let (to_track, to) = copy_target(e, p, CMD, INSERT_SLOTS, from_track, from, |t| t.mixer.inserts.iter().position(Option::is_none))?;
    let slot = e.session_mut().track_mut(to_track).and_then(|t| t.mixer.inserts.get_mut(to)).ok_or_else(|| bad(CMD, "no such slot"))?;
    let plugin = source.plugin.clone();
    *slot = Some(source);
    e.replace_plugin_state(to_track, to);
    e.retake_insert(to_track, to);
    Ok(json!({"track": to_track, "slot": to, "plugin": plugin}))
}

fn send_copy(e: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "mix.send_copy";
    let from_track = tracks_required(e, CMD, p)?.first().copied().ok_or_else(|| bad(CMD, "no track"))?;
    let from = slot_of(p, "from", SEND_SLOTS).ok_or_else(|| bad(CMD, "`from` must be a send slot"))?;
    let source = e
        .session()
        .track(from_track)
        .and_then(|t| t.mixer.sends.get(from).cloned().flatten())
        .ok_or_else(|| bad(CMD, "the slot to copy from is empty"))?;
    let (to_track, to) = copy_target(e, p, CMD, SEND_SLOTS, from_track, from, |t| t.mixer.sends.iter().position(Option::is_none))?;
    let slot = e.session_mut().track_mut(to_track).and_then(|t| t.mixer.sends.get_mut(to)).ok_or_else(|| bad(CMD, "no such slot"))?;
    *slot = Some(source);
    e.replace_send(to_track, to);
    Ok(json!({"track": to_track, "slot": to}))
}

/// Drag (or Option-drag) of an insert onto another slot. Plugin automation lanes are keyed by
/// slot, so they go with the insert, and the replaced plugin's lanes go with it. The destination's
/// state is replaced on purpose, so its live instance takes the stored one even when the plugin
/// there once held the same bytes.
/// Every refusal of `mix.insert_transfer`, checked before anything changes: its source and
/// destination slots and whether it copies. [`plugin_slots_moved`] names slots only when this
/// passes, so a host never reads a plugin's state for a transfer the command would refuse.
fn insert_transfer_checked(e: &Engine, p: &Value) -> Result<((TrackId, usize), (TrackId, usize), bool)> {
    const CMD: &str = "mix.insert_transfer";
    let (t, from) = track_slot(e, p, CMD, INSERT_SLOTS)?;
    let to_t = track_param(e, CMD, p, "to_track")?.unwrap_or(t);
    let to = slot_of(p, "to_slot", INSERT_SLOTS).ok_or_else(|| bad(CMD, format!("`to_slot` must be {}", slot_range(INSERT_SLOTS))))?;
    let copy = super::flag_param(p, CMD, "copy")?;
    if (t, from) == (to_t, to) {
        return Err(bad(CMD, "the insert is already in that slot"));
    }
    let s = e.session();
    let ins = s.track(t).ok_or_else(|| bad(CMD, "no track"))?.mixer.inserts.get(from).cloned().flatten().ok_or_else(|| bad(CMD, "empty slot"))?;
    let to_track = s.track(to_t).ok_or_else(|| bad(CMD, "no track"))?;
    // Until its try ends it isn't known whether it is an instrument, or makes stereo of a mono track.
    if super::clap::plugin_info(&ins.plugin).is_none() && soundcraft_mix::plugin_trying(&ins.plugin) {
        return Err(bad(CMD, super::clap::no_plugin(&ins.plugin)));
    }
    // The same rule as `mix.insert`: only audio-path tracks have inserts, and those get audio only,
    // so an instrument plugin there would play nothing.
    let reason = match super::clap::plugin_info(&ins.plugin) {
        Some(info) => insert_unsuitable(to_track, info),
        None => (!to_track.kind.is_audio_path()).then_some("no inserts on this kind of track"),
    };
    if let Some(reason) = reason {
        return Err(bad(CMD, reason));
    }
    Ok(((t, from), (to_t, to), copy))
}

fn insert_transfer(e: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "mix.insert_transfer";
    let ((t, from), (to_t, to), copy) = insert_transfer_checked(e, p)?;
    let (from8, to8) = (u8::try_from(from).map_err(|_| bad(CMD, "slot"))?, u8::try_from(to).map_err(|_| bad(CMD, "slot"))?);
    let is_slot = |l: &AutomationLane, k: u8| matches!(&l.param, AutoParam::Plugin { slot, .. } if *slot == k);
    let s = e.session();
    let src = s.track(t).ok_or_else(|| bad(CMD, "no track"))?;
    let ins = src.mixer.inserts.get(from).cloned().flatten().ok_or_else(|| bad(CMD, "empty slot"))?;
    let lanes: Vec<AutomationLane> = src.automation.iter().filter(|l| is_slot(l, from8)).cloned().collect();
    // A lane left on show for the emptied slot would take Pencil points for whatever goes there next.
    let shown = match AutoParam::parse(&src.view) {
        Some(AutoParam::Plugin { slot, param }) if slot == from8 && !copy => Some(param),
        _ => None,
    };
    // Whether the plugin moved in has a parameter (a hosted plugin's are known only while it runs).
    let info = super::clap::plugin_info(&ins.plugin);
    let new_has = |param: &str| info.is_some_and(|i| i.param(param).is_some());
    let wide = super::clap::mono_to_stereo(&ins.plugin);
    let before = e.session_arc();
    let s = e.session_mut();
    if !copy && let Some(tr) = s.track_mut(t) {
        if let Some(sl) = tr.mixer.inserts.get_mut(from) {
            *sl = None;
        }
        tr.automation.retain(|l| !is_slot(l, from8));
        if shown.is_some() {
            tr.view = "volume".into();
        }
    }
    let tr = s.track_mut(to_t).ok_or_else(|| bad(CMD, "no track"))?;
    if let Some(sl) = tr.mixer.inserts.get_mut(to) {
        *sl = Some(ins);
    }
    let widened = widen_mono_aux(tr, wide);
    tr.automation.retain(|l| !is_slot(l, to8));
    for mut l in lanes {
        if let AutoParam::Plugin { slot, .. } = &mut l.param {
            *slot = to8;
        }
        tr.automation.push(l);
    }
    if let Some(param) = shown {
        tr.view = format!("plugin:{}:{param}", char::from(b'a' + to8));
    } else if let Some(AutoParam::Plugin { slot, param }) = AutoParam::parse(&tr.view)
        && slot == to8
        && !new_has(&param)
    {
        // The replaced plugin's lane was on show: the plugin now there may not have it.
        tr.view = "volume".into();
    }
    e.replace_rewidened_states(&before);
    e.replace_plugin_state(to_t, to);
    e.note_lanes_moved(to_t, to);
    e.retake_insert(to_t, to);
    Ok(json!({"track": to_t, "slot": to, "widened": widened}))
}

/// Resolve the track and optional explicit slot used by `mix.send`. No slot means first free.
pub fn send_slot_target(e: &Engine, p: &Value) -> Result<(TrackId, Option<usize>)> {
    let t = tracks_required(e, "mix.send", p)?.first().copied().ok_or_else(|| bad("mix.send", "no track"))?;
    Ok((t, optional_slot(p, "mix.send", SEND_SLOTS)?))
}

const NO_SENDS: &str = "no sends on this kind of track";

/// Assign a send to a bus (`bus`) or to an output path (`output`: the main
/// path or a path in I/O Setup, see [`output_path_route`]). Giving both is refused.
pub(super) fn send(e: &mut Engine, p: &Value) -> Result<Value> {
    let bus = str_param(p, "bus").map(str::to_string);
    let output = str_param(p, "output").map(str::to_string);
    let (t, explicit) = send_slot_target(e, p)?;
    if e.session().track(t).is_some_and(|tr| tr.kind == TrackKind::BasicFolder) {
        return Err(bad("mix.send", NO_AUDIO_PATH));
    }
    let s = e.session_mut();
    let slot = {
        let tr = s.track(t).ok_or_else(|| bad("mix.send", "no track"))?;
        if !soundcraft_mix::has_pan_and_sends(tr.kind) {
            return Err(bad("mix.send", NO_SENDS));
        }
        explicit.or_else(|| tr.mixer.sends.iter().position(Option::is_none)).ok_or_else(|| bad("mix.send", "all send slots are in use"))?
    };
    let target = match (&bus, &output) {
        (Some(_), Some(_)) => return Err(bad("mix.send", "give `bus` or `output`, not both")),
        (Some(bus), None) => Route::Bus(s.bus_by_name(bus).map(|b| b.id).ok_or_else(|| bad("mix.send", format!("no bus named \"{bus}\"")))?),
        (None, Some(output)) => output_path_route(s, output).ok_or_else(|| bad("mix.send", format!("no output path named \"{output}\"")))?,
        (None, None) => return Err(bad("mix.send", "`bus` or `output` required")),
    };
    let tr = s.track_mut(t).ok_or_else(|| bad("mix.send", "no track"))?;
    // Re-targeting an existing send keeps its level, pan, mute and pre/post setting.
    let old_level = tr.mixer.sends.get(slot).and_then(Option::as_ref).map(|old| old.level_db);
    let mut sl = match tr.mixer.sends.get(slot).cloned().flatten() {
        Some(old) => SendSlot { target: target.clone(), ..old },
        None => SendSlot::new(target.clone()),
    };
    sl.level_db = f32_or(p, "level_db", sl.level_db).clamp(-144.0, 12.0);
    sl.pre_fader = bool_or(p, "pre_fader", sl.pre_fader);
    let level = sl.level_db;
    if let Some(x) = tr.mixer.sends.get_mut(slot) {
        *x = Some(sl);
    }
    // A level set on an existing send moves linked sends in the same slot by the same amount, as `mix.send_level` does.
    if let Some(dl) = old_level.map(|old| level - old).filter(|dl| *dl != 0.0) {
        set_siblings(s, t, &slot_attribute("send", slot, "level"), |tr| {
            if let Some(Some(x)) = tr.mixer.sends.get_mut(slot) {
                x.level_db = (x.level_db + dl).clamp(-144.0, 12.0)
            }
        });
    }
    Ok(match target {
        Route::Bus(bid) => json!({"slot": slot, "bus": bid}),
        other => json!({"slot": slot, "output": other}),
    })
}

/// Resolve the exact destination used by `mix.send_level`.
pub fn send_level_target(e: &Engine, p: &Value) -> Result<(TrackId, usize)> {
    track_slot(e, p, "mix.send_level", SEND_SLOTS)
}

fn send_level(e: &mut Engine, p: &Value) -> Result<Value> {
    let (t, slot) = send_level_target(e, p)?;
    let levels = group_levels(e, p, "mix.send_level")?;
    let from = group_origin(p, "mix.send_level", 1, p.get("db").and_then(Value::as_f64).is_some())?;
    let empty = || bad("mix.send_level", "empty send slot");
    if e.session().track(t).and_then(|tr| tr.mixer.sends.get(slot)).is_none_or(Option::is_none) {
        return Err(empty());
    }
    let mut linked = e.linked_moves();
    let s = e.session_mut();
    let sl = s.track_mut(t).and_then(|tr| tr.mixer.sends.get_mut(slot)).and_then(Option::as_mut).ok_or_else(empty)?;
    let (old_level, old_pan) = (sl.level_db, sl.pan);
    if let Some(db) = p.get("db").and_then(Value::as_f64) {
        sl.level_db = (db as f32).clamp(-144.0, 12.0);
    }
    if let Some(v) = p.get("pan").and_then(Value::as_f64) {
        sl.pan = (v as f32).clamp(-1.0, 1.0);
    }
    let mute = p.get("mute").and_then(Value::as_bool);
    if let Some(m) = mute {
        sl.mute = m;
    }
    if let Some(m) = p.get("pre_fader").and_then(Value::as_bool) {
        sl.pre_fader = m;
    }
    let out = sl.clone();
    // Linked send level and pan move the siblings' sends in the same slot by the same amount, as
    // linked faders do; linked send mute takes the same state. Empty sibling slots stay empty.
    let (dl, dp) = (out.level_db - from.unwrap_or(old_level), out.pan - old_pan);
    let members = group_members(s, t, Some(slot));
    // Without a level of its own the call moves none of the others either.
    let moves = p.get("db").and_then(Value::as_f64).is_some();
    for (id, db) in levels.into_iter().filter(|(id, _)| moves && members.contains(id)) {
        if let Some(Some(x)) = s.track_mut(id).and_then(|tr| tr.mixer.sends.get_mut(slot)) {
            x.level_db = db;
        }
    }
    if dl != 0.0 {
        set_siblings(s, t, &slot_attribute("send", slot, "level"), |tr| {
            if let Some(Some(x)) = tr.mixer.sends.get_mut(slot) {
                linked.shift(tr.id, Control::SendLevel(slot), &mut x.level_db, dl, (-144.0, 12.0));
            }
        });
    }
    if dp != 0.0 {
        set_siblings(s, t, &slot_attribute("send", slot, "pan"), |tr| {
            if let Some(Some(x)) = tr.mixer.sends.get_mut(slot) {
                linked.shift(tr.id, Control::SendPan(slot), &mut x.pan, dp, (-1.0, 1.0));
            }
        });
    }
    if let Some(m) = mute {
        set_siblings(s, t, &slot_attribute("send", slot, "mute"), |tr| {
            if let Some(Some(x)) = tr.mixer.sends.get_mut(slot) {
                x.mute = m
            }
        });
    }
    e.keep_linked_moves(linked);
    Ok(json!({"send": out}))
}

fn parsed_lane(p: &Value, cmd: &str) -> Result<AutoParam> {
    str_param(p, "param")
        .map_or(Ok(AutoParam::Volume), |s| soundcraft_model::parse_auto_param(s).ok_or_else(|| bad(cmd, format!("unknown automation param `{s}`"))))
}

/// A `plugin:<slot>:<key>` lane against the plugin in that slot: the lane of the parameter whose
/// id or name (case-insensitive) is `key`, stored under the parameter's id. A key the plugin
/// doesn't have is an error.
///
/// An empty slot, and a plugin whose parameters aren't known here (not installed, say), have
/// nothing to resolve against: the key is kept as given, so a session's lanes on a missing plugin
/// can still be edited by their id. Every key is capped at
/// [`super::param_key::MAX_PARAM_KEY_CHARS`]. AU and VST3 have no group separate from the name;
/// CLAP names already include `Module/Name`.
pub(super) fn resolve_automation_lane(tr: &soundcraft_model::Track, param: &AutoParam, cmd: &str) -> Result<AutoParam> {
    let AutoParam::Plugin { slot, param: key } = param else {
        return Ok(param.clone());
    };
    // Before the early return: a slot with nothing to resolve against must not store a key the resolver would reject.
    if key.chars().nth(super::param_key::MAX_PARAM_KEY_CHARS).is_some() {
        return Err(bad(cmd, super::param_key::ResolveError::TooLong.to_string()));
    }
    let Some(insert) = tr.plugin_at(*slot) else { return Ok(param.clone()) };
    let Some(info) = super::clap::plugin_info(&insert.plugin) else {
        // It is installed and comes back: values written without its parameter ids and ranges would be wrong then.
        if let Some(held) = super::clap::held_error(cmd, &insert.plugin) {
            return Err(held);
        }
        // Still being tried: a lane it has goes on, a new one waits until its parameters are known.
        if tr.lane(param).is_none() && soundcraft_mix::plugin_trying(&insert.plugin) {
            return Err(bad(cmd, super::clap::no_plugin(&insert.plugin)));
        }
        return Ok(param.clone());
    };
    let resolved = super::param_key::resolve_automation_param(info, key).map_err(|err| bad(cmd, err.to_string()))?;
    Ok(AutoParam::Plugin { slot: *slot, param: resolved.id.to_string() })
}

/// The view string `tr` stores for `view`. A plugin parameter given by name is stored by its id, the
/// key its lane has, so the lane on show is the one that gets written.
pub(super) fn stored_view(tr: &soundcraft_model::Track, view: &str, cmd: &str) -> Result<String> {
    let Some(param @ AutoParam::Plugin { .. }) = soundcraft_model::parse_auto_param(view) else {
        return Ok(view.to_string());
    };
    let lane = match resolve_automation_lane(tr, &param, cmd) {
        // A lane left behind by a plugin since replaced goes by its exact stored id.
        Err(_) if tr.lane(&param).is_some() => param,
        resolved => resolved?,
    };
    Ok(match lane {
        AutoParam::Plugin { slot: soundcraft_model::INSTRUMENT_AUTO_SLOT, param } => format!("plugin:instrument:{param}"),
        AutoParam::Plugin { slot, param } => format!("plugin:{}:{param}", char::from(b'a'.saturating_add(slot))),
        _ => view.to_string(),
    })
}

/// A resolved lane the plug-in doesn't offer for automation is refused, before any track is written.
fn validate_automation_lanes(e: &Engine, cmd: &str, lanes: &[(TrackId, AutoParam)]) -> Result<()> {
    for (t, lane) in lanes {
        validate_automation_target(e, cmd, &[*t], lane)?;
    }
    Ok(())
}

fn resolve_automation_lanes(session: &Session, tracks: &[TrackId], param: &AutoParam, cmd: &str) -> Result<Vec<(TrackId, AutoParam)>> {
    let mut out = Vec::with_capacity(tracks.len());
    for id in tracks {
        let tr = session.track(*id).ok_or_else(|| bad(cmd, "no track"))?;
        out.push((*id, resolve_automation_lane(tr, param, cmd)?));
    }
    Ok(out)
}

/// An instrument lane (`plugin:instrument:<id>`) needs an instrument on every track. The resolver
/// lets an empty slot through, so without this the lane would be written and silently drive
/// nothing (rule 15). An unknown parameter is refused by [`resolve_automation_lanes`].
fn check_instrument_lane(e: &Engine, cmd: &str, tracks: &[TrackId], param: &AutoParam) -> Result<()> {
    if !matches!(param, AutoParam::Plugin { slot: soundcraft_model::INSTRUMENT_AUTO_SLOT, .. }) {
        return Ok(());
    }
    for t in tracks {
        if e.session().track(*t).is_none_or(|tr| tr.instrument.is_none()) {
            return Err(bad(cmd, format!("track {} has no instrument", t.0)));
        }
    }
    Ok(())
}

/// With `from` (a write pass's previous point), the points between `from` and `at` are removed first.
/// A plug-in parameter id the plug-in doesn't have is an error, and no track is written.
fn set_point(e: &mut Engine, p: &Value) -> Result<Value> {
    let cmd = "automation.set_point";
    let tracks = tracks_required(e, cmd, p)?;
    let parsed = parsed_lane(p, cmd)?;
    let at = position_param(e, cmd, p, "at")?.unwrap_or(e.session().edit.selection.start).max(0);
    let from = position_param(e, cmd, p, "from")?;
    let v = p.get("value").and_then(Value::as_f64).filter(|v| v.is_finite()).ok_or_else(|| bad(cmd, "`value` required"))? as f32;
    // Resolve every track before writing, so one unknown name leaves the others untouched.
    check_instrument_lane(e, cmd, &tracks, &parsed)?;
    let lanes = resolve_automation_lanes(e.session(), &tracks, &parsed, cmd)?;
    validate_automation_lanes(e, cmd, &lanes)?;
    let s = e.session_mut();
    for (t, param) in &lanes {
        if let Some(tr) = s.track_mut(*t) {
            let lane = tr.lane_mut(param);
            if let Some(from) = from {
                lane.clear_range(from.saturating_add(1), at);
            }
            lane.set_point(at, v);
        }
    }
    Ok(json!({"at": at, "value": v}))
}

/// A plug-in parameter id the plug-in doesn't have is an error, and no track is written.
fn write_range(e: &mut Engine, p: &Value) -> Result<Value> {
    let cmd = "automation.write_range";
    let tracks = tracks_required(e, cmd, p)?;
    let parsed = parsed_lane(p, cmd)?;
    let r = range_param(e, cmd, p)?;
    let v = p.get("value").and_then(Value::as_f64).filter(|v| v.is_finite()).ok_or_else(|| bad(cmd, "`value` required"))? as f32;
    check_instrument_lane(e, cmd, &tracks, &parsed)?;
    let lanes = resolve_automation_lanes(e.session(), &tracks, &parsed, cmd)?;
    validate_automation_lanes(e, cmd, &lanes)?;
    // A lane without points gets the current value around the range.
    for (t, param) in &lanes {
        if let Some(tr) = e.session().track(*t).filter(|tr| tr.lane(param).is_none_or(|l| l.points.is_empty())) {
            current_value_known(tr, param, cmd)?;
        }
    }
    let s = e.session_mut();
    for (t, param) in &lanes {
        if let Some(tr) = s.track_mut(*t) {
            let def = current_value(tr, param);
            tr.lane_mut(param).write_range(r.start, r.end, v, def);
        }
    }
    Ok(json!({}))
}

/// The automation `param` of `tr` has once its values move by `delta`, between `range`'s ends or everywhere. A lane
/// without breakpoints gets them from what its control is set to. None for a switch, which has no levels to move, and
/// where a hosted plugin has not told what that control is set to.
pub fn trimmed_automation(
    tr: &soundcraft_model::Track,
    param: &AutoParam,
    range: Option<soundcraft_time::Range>,
    delta: f32,
) -> Option<soundcraft_model::AutomationLane> {
    if matches!(param, AutoParam::Mute | AutoParam::SendMute(_)) {
        return None;
    }
    let (mut lo, mut hi, _) = param.range();
    if let AutoParam::Plugin { slot, param } = param
        && let Some(info) = tr.plugin_at(*slot).and_then(|i| super::clap::plugin_info(&i.plugin)?.param(param).map(|p| (p.min, p.max)))
    {
        (lo, hi) = info;
    }
    let mut lane = tr.lane(param).cloned().unwrap_or_else(|| soundcraft_model::AutomationLane::new(param.clone()));
    let default = if lane.points.is_empty() { stored_current(tr, param)? } else { current_value(tr, param) };
    // A value that is outside the range already doesn't jump into it on the way.
    let moved = |v: f32| (v + delta).clamp(lo.min(v), hi.max(v));
    let Some(r) = range else {
        if lane.points.is_empty() {
            lane.set_point(0, default);
        }
        for p in &mut lane.points {
            p.value = moved(p.value);
        }
        return Some(lane);
    };
    let past = r.end.saturating_add(1);
    let edge = |at| lane.value_at(at, default);
    let (before, start, end, after) = (edge(r.start.saturating_sub(1)), edge(r.start), edge(r.end), edge(past));
    if r.start > 0 {
        lane.set_point(r.start - 1, before);
    }
    lane.set_point(past, after);
    lane.set_point(r.start, start);
    lane.set_point(r.end, end);
    for p in lane.points.iter_mut().filter(|p| (r.start..=r.end).contains(&p.at)) {
        p.value = moved(p.value);
    }
    Some(lane)
}

/// Whether `automation.trim` writes the lane `param` of `track` under that very name. It doesn't for a switch, for a
/// parameter the plugin there doesn't have or doesn't offer for automation, for an instrument's lane on a track
/// without one, or for a hosted plugin's parameter that has no breakpoints and whose value the session doesn't know. A host asks before it shows a trim.
pub fn trimmable(e: &Engine, track: TrackId, param: &AutoParam) -> bool {
    let cmd = "automation.trim";
    let Some(tr) = e.session().track(track) else { return false };
    !matches!(param, AutoParam::Mute | AutoParam::SendMute(_))
        && check_instrument_lane(e, cmd, &[track], param).is_ok()
        && resolve_automation_lane(tr, param, cmd).is_ok_and(|lane| lane == *param)
        && validate_automation_target(e, cmd, &[track], param).is_ok()
        && (tr.lane(param).is_some_and(|lane| !lane.points.is_empty()) || stored_current(tr, param).is_some())
}

fn trim_lane(e: &mut Engine, p: &Value) -> Result<Value> {
    let cmd = "automation.trim";
    let tracks = tracks_required(e, cmd, p)?;
    let parsed = parsed_lane(p, cmd)?;
    let delta = p.get("delta").and_then(Value::as_f64).filter(|v| v.is_finite()).ok_or_else(|| bad(cmd, "`delta` required"))? as f32;
    let range = match (position_param(e, cmd, p, "start")?, position_param(e, cmd, p, "end")?) {
        (None, None) => None,
        (Some(a), Some(b)) if a.max(0) < b => Some(soundcraft_time::Range::new(a.max(0), b)),
        _ => return Err(bad(cmd, "pass both `start` and `end`, start first and the end after the song's start, or neither")),
    };
    check_instrument_lane(e, cmd, &tracks, &parsed)?;
    let lanes = resolve_automation_lanes(e.session(), &tracks, &parsed, cmd)?;
    validate_automation_lanes(e, cmd, &lanes)?;
    let mut trimmed = Vec::with_capacity(lanes.len());
    for (t, param) in &lanes {
        let tr = e.session().track(*t).ok_or_else(|| bad(cmd, "no track"))?;
        let why = match param {
            AutoParam::Mute | AutoParam::SendMute(_) => "mute automation has no levels to trim",
            _ => "the plugin has not told what this parameter is set to: write automation for it first",
        };
        trimmed.push(trimmed_automation(tr, param, range, delta).ok_or_else(|| bad(cmd, why))?);
    }
    let s = e.session_mut();
    for ((t, param), lane) in lanes.iter().zip(trimmed) {
        if let Some(tr) = s.track_mut(*t) {
            *tr.lane_mut(param) = lane;
        }
    }
    Ok(json!({"tracks": lanes.len()}))
}

/// An error while [`current_value`] would only guess: the session doesn't hold the value, so it is the plugin's default,
/// and that isn't known before the plugin has been tried.
fn current_value_known(tr: &soundcraft_model::Track, param: &AutoParam, cmd: &str) -> Result<()> {
    let AutoParam::Plugin { slot, param: id } = param else { return Ok(()) };
    let Some(i) = tr.plugin_at(*slot).filter(|i| !i.params.contains_key(id)) else { return Ok(()) };
    if super::clap::plugin_info(&i.plugin).is_none() && soundcraft_mix::plugin_trying(&i.plugin) {
        return Err(bad(cmd, super::clap::no_plugin(&i.plugin)));
    }
    Ok(())
}

/// The static (non-automated) value of a parameter on a track. A plugin parameter the insert
/// does not store uses the default the plugin reports. That default is not written onto the plugin. Not to be written for
/// a plugin that is switched off after a crash, whose value isn't known ([`super::clap::held_lane`]).
pub fn current_value(tr: &soundcraft_model::Track, param: &AutoParam) -> f32 {
    match param {
        AutoParam::Volume => tr.mixer.volume_db,
        AutoParam::Pan(i) => tr.mixer.pan.get(usize::from(*i)).copied().unwrap_or(0.0),
        AutoParam::Mute => f32::from(u8::from(tr.mixer.mute)),
        AutoParam::SendLevel(i) => tr.mixer.sends.get(usize::from(*i)).and_then(Option::as_ref).map_or(-144.0, |s| s.level_db),
        AutoParam::SendPan(i) => tr.mixer.sends.get(usize::from(*i)).and_then(Option::as_ref).map_or(0.0, |s| s.pan),
        AutoParam::SendMute(i) => tr.mixer.sends.get(usize::from(*i)).and_then(Option::as_ref).map_or(0.0, |s| f32::from(u8::from(s.mute))),
        // A parameter the session holds no value for (a hosted instrument made by `track.new`)
        // starts from the plugin's default, not 0.
        AutoParam::Plugin { slot, param } => tr.plugin_at(*slot).map_or(0.0, |i| {
            i.params
                .get(param)
                .copied()
                .or_else(|| super::clap::plugin_info(&i.plugin).and_then(|info| info.param(param)).map(|pi| pi.default))
                .unwrap_or(0.0)
        }),
    }
}

/// The value Write, Trim and Glide to Current take for `param` on `tr`. `None` for a lane on an
/// empty slot, and for a hosted plugin's parameter the session doesn't store: its current value is
/// the plugin's own setting, and the default the plugin reports needn't be it, so those commands
/// leave such a lane alone rather than fill it with a value the user never had (#2917). A built-in
/// plugin does start from its default. The track trim lane has a slot address of its own (past
/// the insert slots) and no plugin behind it: it goes to its neutral 0 dB, as it always did.
pub(crate) fn stored_current(tr: &soundcraft_model::Track, param: &AutoParam) -> Option<f32> {
    if let AutoParam::Plugin { slot, param: key } = param
        && *slot != u8::MAX
    {
        let ins = tr.plugin_at(*slot)?;
        if soundcraft_mix::is_third_party(&ins.plugin) && !ins.params.contains_key(key) {
            return None;
        }
    }
    Some(current_value(tr, param))
}

fn clear_lane(e: &mut Engine, p: &Value) -> Result<Value> {
    let cmd = "automation.clear";
    let tracks = tracks_required(e, cmd, p)?;
    let parsed = if str_param(p, "param").is_some() { Some(parsed_lane(p, cmd)?) } else { None };
    let r = range_param(e, cmd, p)?;
    // The edit selection says nothing about a track it isn't on: that one is cleared whole.
    let ranged = ["start", "end", "length"].iter().any(|k| p.get(k).is_some_and(|v| !v.is_null()));
    let selected = e.session().edit.selected_tracks.clone();
    let lanes: Vec<(TrackId, Option<AutoParam>)> = match &parsed {
        Some(param) => {
            let mut out = Vec::with_capacity(tracks.len());
            for id in &tracks {
                let tr = e.session().track(*id).ok_or_else(|| bad(cmd, "no track"))?;
                let lane = match resolve_automation_lane(tr, param, cmd) {
                    // A lane left behind by a plugin since replaced goes by its exact stored id.
                    Err(_) if tr.lane(param).is_some() => param.clone(),
                    resolved => resolved?,
                };
                out.push((*id, Some(lane)));
            }
            out
        }
        None => tracks.iter().copied().map(|t| (t, None)).collect(),
    };
    let s = e.session_mut();
    let mut n = 0;
    for (t, param) in &lanes {
        let (a, b) = if r.is_empty() || !(ranged || selected.contains(t)) { (i64::MIN, i64::MAX) } else { (r.start, r.end) };
        if let Some(tr) = s.track_mut(*t) {
            for l in &mut tr.automation {
                if param.as_ref().is_none_or(|x| x == &l.param) {
                    n += l.clear_range(a, b);
                }
            }
        }
    }
    Ok(json!({"removed": n}))
}

fn remove_point(e: &mut Engine, p: &Value) -> Result<Value> {
    let tracks = tracks_required(e, "automation.remove_point", p)?;
    let cmd = "automation.remove_point";
    let parsed = parsed_lane(p, cmd)?;
    let at = sample_time_param_raw(e, cmd, p, "at")?.ok_or_else(|| bad(cmd, "`at` required"))?;
    let mut matching_lanes = Vec::new();
    for id in tracks {
        let tr = e.session().track(id).ok_or_else(|| bad(cmd, "no track"))?;
        let param = match resolve_automation_lane(tr, &parsed, cmd) {
            Err(_) if tr.lane(&parsed).is_some() => parsed.clone(),
            resolved => resolved?,
        };
        if tr.lane(&param).is_some_and(|lane| lane.points.iter().any(|point| point.at == at)) {
            matching_lanes.push((id, param));
        }
    }
    if matching_lanes.is_empty() {
        return Ok(json!({"removed": 0, "at": at}));
    }
    let mut removed = 0;
    let s = e.session_mut();
    for (id, param) in matching_lanes {
        if let Some(track) = s.track_mut(id)
            && let Some(lane) = track.automation.iter_mut().find(|lane| lane.param == param)
        {
            let before = lane.points.len();
            lane.points.retain(|point| point.at != at);
            removed += before - lane.points.len();
        }
    }
    Ok(json!({"removed": removed, "at": at}))
}

fn thin(e: &mut Engine, p: &Value, all: bool) -> Result<Value> {
    let tracks = if all { e.session().tracks.iter().map(|t| t.id).collect() } else { tracks_required(e, "automation.thin", p)? };
    let tol = f32_or(p, "tolerance", 0.1).clamp(0.0, 100.0);
    let s = e.session_mut();
    let mut n = 0;
    for t in &tracks {
        if let Some(tr) = s.track_mut(*t) {
            for l in &mut tr.automation {
                n += l.thin(tol);
            }
        }
    }
    Ok(json!({"removed": n}))
}

/// Switches a parameter under "Enabled parameters" in the Automation window.
fn enable(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "automation.enable";
    let kind = str_param(p, "param")
        .and_then(|s| AutomationKind::ALL.into_iter().find(|k| k.label() == s))
        .ok_or_else(|| bad(id, format!("`param` must be one of: {}", AutomationKind::ALL.map(AutomationKind::label).join(", "))))?;
    let on = match p.get("value") {
        None => !kind.enabled(&e.session().edit),
        Some(v) => v.as_bool().ok_or_else(|| bad(id, "`value` must be true or false, or left out to toggle"))?,
    };
    e.session_mut().edit.set_flag(kind.off_flag(), !on);
    Ok(json!({"param": kind.label(), "value": on}))
}

/// What a "to All Enabled" command answers when the switches leave it nothing to change.
pub(super) const ALL_SWITCHED_OFF: &str = "every parameter it could change is switched off in the Automation window (automation.enable)";

/// The parameters a "to All Enabled" command may change.
pub(super) fn enabled_kinds(s: &Session) -> Vec<AutomationKind> {
    AutomationKind::ALL.into_iter().filter(|k| k.enabled(&s.edit)).collect()
}

fn write_current(e: &mut Engine, p: &Value, all: bool) -> Result<Value> {
    let cmd = "automation.write_to_current";
    let tracks = tracks_required(e, cmd, p)?;
    let r = range_param(e, cmd, p)?;
    let enabled = enabled_kinds(e.session());
    // What to write is settled first: only a real change may touch the session, so a call that
    // skips every lane leaves no undo step and keeps Redo.
    let (mut writes, mut skipped) = (Vec::new(), 0);
    // The shown lane may name a plugin parameter. Existing lanes are already stored keys.
    let mut left_out = std::collections::BTreeSet::new();
    for t in &tracks {
        let tr = e.session().track(*t).ok_or_else(|| bad(cmd, "no track"))?;
        let params = if all {
            let mut v = vec![AutoParam::Volume, AutoParam::Pan(0), AutoParam::Mute];
            // A stereo track's right panner. A master fader and a VCA aren't panned, so they get no new lane.
            if tr.mixer.pan.len() > 1 && soundcraft_mix::has_pan_and_sends(tr.kind) {
                v.push(AutoParam::Pan(1));
            }
            v.extend(tr.automation.iter().map(|l| l.param.clone()));
            v.retain(|param| {
                if !enabled.contains(&AutomationKind::of(param)) {
                    return false;
                }
                let off = super::clap::held_lane(tr, param);
                let known = off.is_none();
                left_out.extend(off);
                known
            });
            v.sort();
            v.dedup();
            v
        } else {
            let parsed = soundcraft_model::parse_auto_param(&tr.view).unwrap_or(AutoParam::Volume);
            // The lane written is the one in the track's view, which can name a parameter the plug-in
            // in that slot has since stopped offering for automation.
            let lane = resolve_automation_lane(tr, &parsed, cmd)?;
            validate_automation_target(e, cmd, &[*t], &lane)?;
            vec![lane]
        };
        for param in params {
            current_value_known(tr, &param, cmd)?;
            match stored_current(tr, &param) {
                Some(v) => writes.push((*t, v, param)),
                None => skipped += 1,
            }
        }
    }
    let lanes = writes.len();
    if all && lanes == 0 && skipped == 0 {
        return Err(bad("automation.write_to_all", ALL_SWITCHED_OFF));
    }
    if lanes > 0 {
        let s = e.session_mut();
        for (t, v, param) in writes {
            if let Some(tr) = s.track_mut(t) {
                tr.lane_mut(&param).write_range(r.start, r.end, v, v);
            }
        }
    }
    let mut reply = json!({"lanes": lanes, "skipped": skipped});
    if !left_out.is_empty() {
        reply["left_out"] = json!(left_out);
    }
    Ok(reply)
}

/// Clip-gain envelope value in dB. An empty envelope contributes nothing, and the last point holds.
#[cfg(test)]
fn env_db(env: &[(i64, f32)], at: i64) -> f32 {
    let mut prev: Option<(i64, f32)> = None;
    for &(t, v) in env {
        if t >= at {
            return match prev {
                Some((pt, pv)) if t > pt => pv + (v - pv) * ((at - pt) as f32 / (t - pt) as f32),
                _ => v,
            };
        }
        prev = Some((t, v));
    }
    prev.map_or(0.0, |(_, v)| v)
}

/// Repeated lookups in one clip-gain envelope, each O(log n) instead of a walk from its start.
/// Gives exactly what walking the points in stored order gives, sorted or not: the first point
/// at or after `at` is the first whose running maximum position reaches `at`.
struct EnvLookup<'a> {
    env: &'a [(i64, f32)],
    /// Largest position among `env[..=i]`.
    reach: Vec<i64>,
}

impl<'a> EnvLookup<'a> {
    fn new(env: &'a [(i64, f32)]) -> Self {
        let reach = env
            .iter()
            .scan(i64::MIN, |m, &(t, _)| {
                *m = (*m).max(t);
                Some(*m)
            })
            .collect();
        EnvLookup { env, reach }
    }

    /// Value in dB at `at` (see `env_db`).
    fn db(&self, at: i64) -> f32 {
        let i = self.reach.partition_point(|&m| m < at);
        let Some(&(t, v)) = self.env.get(i) else { return self.env.last().map_or(0.0, |&(_, v)| v) };
        match i.checked_sub(1).and_then(|p| self.env.get(p)) {
            Some(&(pt, pv)) if t > pt => pv + (v - pv) * ((at - pt) as f32 / (t - pt) as f32),
            _ => v,
        }
    }
}

/// Fold the volume `lane` into the gain envelope of clip `c` over the selection `r`. `lane_cleared` says the lane is
/// cleared over the whole selection (see `volume_lane_cleared`), so no volume is kept outside it.
fn bake_volume_into_clip(
    c: &mut soundcraft_model::Clip,
    lane: &soundcraft_model::AutomationLane,
    base: f32,
    r: soundcraft_time::Range,
    lane_cleared: bool,
) {
    let delta = |at: i64| lane.value_at(at, base) - base;
    if !c.range().overlaps(&r) {
        return;
    }
    let rel = |at: i64| at - c.start;
    let old_env = std::mem::take(&mut c.gain_env);
    // The points a trim has hidden beyond an edge take the volume they lie under too, as far as the selection goes: the
    // lane is reset there, and an edge pulled out again must play what it did. On a side with hidden points the
    // selection's own edge counts, so the baked level reaches as far as the lane is reset.
    let first = c.start + old_env.first().map_or(0, |p| p.0.min(0));
    let last = c.start + old_env.last().map_or(c.length, |p| p.0.max(c.length));
    let (hidden_before, hidden_after) = (first < c.start, last > c.end());
    let sel0 = if hidden_before { r.start } else { r.start.max(c.start) };
    let sel1 = if hidden_after { r.end } else { r.end.min(c.end()) };
    // The old level returns just outside the selection when the selection ends inside the clip or the points it hides,
    // and when a side with hidden points has the volume lane left outside the selection: that volume must not count
    // twice where the edge is pulled out again.
    let anchor_before = sel0 > first || (hidden_before && !lane_cleared);
    let anchor_after = sel1 < last || (hidden_after && !lane_cleared);
    let env = EnvLookup::new(&old_env);
    let env_db = |at: i64| env.db(at);
    let rel0 = rel(sel0);
    let rel1 = rel(sel1);
    // Later writes win, so the selection anchors replace any point they land on.
    let mut pts: Vec<(i64, f32)> = old_env.iter().copied().filter(|&(at, _)| at < rel0.saturating_sub(1) || (anchor_after && at > rel1)).collect();
    if anchor_before {
        pts.push((rel0 - 1, env_db(rel0 - 1)));
    }
    pts.push((rel0, env_db(rel0) + delta(sel0)));
    for pt in lane.points.iter().filter(|pt| pt.at > sel0 && pt.at < sel1) {
        let at = rel(pt.at);
        pts.push((at, env_db(at) + delta(pt.at)));
    }
    // The clip's own gain points inside the selection keep their shape, offset by the lane.
    for &(at, _) in old_env.iter().filter(|&&(at, _)| at > rel0 && at < rel1) {
        pts.push((at, env_db(at) + delta(c.start.saturating_add(at))));
    }
    if sel1 - 1 > sel0 {
        let at = rel(sel1 - 1);
        pts.push((at, env_db(at) + delta(sel1 - 1)));
    }
    if anchor_after {
        pts.push((rel1, env_db(rel1)));
    }
    pts.sort_by_key(|p| p.0);
    let mut baked = Vec::new();
    for p in pts {
        if baked.last().is_some_and(|q: &(i64, f32)| q.0 == p.0) {
            baked.pop();
        }
        baked.push(p);
    }
    c.gain_env = baked;
}

/// Whether `reset_volume_lane` clears the lane over `r` and leaves no volume outside it. Clearing the lane is only safe
/// when no audio plays outside the selection; otherwise the held edge values outside would fall back to the fader level.
fn volume_lane_cleared(tr: &soundcraft_model::Track, lane: &soundcraft_model::AutomationLane, r: soundcraft_time::Range) -> bool {
    let clips_inside = tr.clips().iter().all(|c| c.start >= r.start && c.end() <= r.end);
    clips_inside && lane.points.iter().all(|pt| pt.at >= r.start && pt.at < r.end)
}

/// Clear the volume lane over `r` when the clips all sit inside it, else hold the fader there.
fn reset_volume_lane(tr: &mut soundcraft_model::Track, lane: &soundcraft_model::AutomationLane, base: f32, r: soundcraft_time::Range) {
    let covers_all = volume_lane_cleared(tr, lane, r);
    let lane_m = tr.lane_mut(&AutoParam::Volume);
    if covers_all {
        lane_m.clear_range(r.start, r.end);
    } else {
        // Hold the fader across the selection and anchor the samples on either side, so the
        // curve outside does not interpolate through the gap or keep the old level inside.
        let before = (r.start > 0).then(|| lane.value_at(r.start - 1, base));
        let after = lane.value_at(r.end, base);
        lane_m.clear_range(r.start, r.end);
        if let Some(v) = before {
            lane_m.set_point(r.start - 1, v);
        }
        lane_m.set_point(r.start, base);
        if r.end - 1 > r.start {
            lane_m.set_point(r.end - 1, base);
        }
        lane_m.set_point(r.end, after);
    }
}

/// The ones of `tracks` whose clips play their gain: the audio tracks. MIDI clips don't, and a bus has none, so there the
/// level would change if it moved between the clips and the volume line. Refused when none is left.
fn tracks_with_clip_gain(s: &Session, cmd: &str, mut tracks: Vec<TrackId>) -> Result<Vec<TrackId>> {
    tracks.retain(|t| s.track(*t).is_some_and(|t| t.kind == soundcraft_model::TrackKind::Audio));
    if tracks.is_empty() { Err(bad(cmd, "only audio clips play clip gain: select an audio track")) } else { Ok(tracks) }
}

/// Whether the volume over `range`, that of the `lane` or else the `fader`, is anywhere another level than `at_rest`.
pub(super) fn moves_volume(range: Option<soundcraft_time::Range>, lane: Option<&soundcraft_model::AutomationLane>, fader: f32, at_rest: f32) -> bool {
    let Some(r) = range else { return false };
    let Some(lane) = lane.filter(|l| !l.points.is_empty()) else { return fader != at_rest };
    let inside = lane.points.iter().filter(|p| r.contains(p.at)).map(|p| p.value);
    [r.start, r.end - 1].into_iter().map(|at| lane.value_at(at, fader)).chain(inside).any(|v| v != at_rest)
}

/// Refuses to move the volume line of a track that doesn't play it into a clip with a bypassed gain in `range`: that
/// would throw the gain away for a volume nobody heard. `at_rest` gives the volume that leaves a clip as it is.
pub(super) fn refuse_unheard_volume(
    s: &Session,
    cmd: &str,
    tracks: &[TrackId],
    range: soundcraft_time::Range,
    at_rest: impl Fn(&soundcraft_model::Track) -> f32,
) -> Result<()> {
    let replaces = |t: &&soundcraft_model::Track| {
        let lane = t.lane(&AutoParam::Volume).filter(|l| !l.points.is_empty());
        let moves = |c: &soundcraft_model::Clip| moves_volume(c.range().intersect(&range), lane, t.mixer.volume_db, at_rest(t));
        lane.is_some() && t.clips().iter().any(|c| c.is_audio() && soundcraft_mix::clip_gain_bypassed(s, c.id) && moves(c))
    };
    match tracks.iter().filter_map(|t| s.track(*t)).filter(|t| !plays_volume_line(t)).find(replaces) {
        Some(t) => Err(bad(
            cmd,
            format!(
                "the volume automation of `{}` is not playing, and it would replace a bypassed clip gain: set the track to Read or end the bypass first",
                t.name
            ),
        )),
        None => Ok(()),
    }
}

/// Whether the mode of `t` lets its volume line play.
fn plays_volume_line(t: &soundcraft_model::Track) -> bool {
    !matches!(t.mixer.automation_mode, AutomationMode::Off | AutomationMode::Write)
}

fn vol_to_clip_gain(e: &mut Engine, p: &Value) -> Result<Value> {
    let tracks = tracks_required(e, "automation.volume_to_clip_gain", p)?;
    let r = range_param(e, "automation.volume_to_clip_gain", p)?;
    let tracks = tracks_with_clip_gain(e.session(), "automation.volume_to_clip_gain", tracks)?;
    refuse_unheard_volume(e.session(), "automation.volume_to_clip_gain", &tracks, r, |t| t.mixer.volume_db)?;
    let s = e.session_mut();
    let bypassed = crate::clip_effects::bypassed_gains(s);
    let mut heard = Vec::new();
    for t in &tracks {
        let Some(tr) = s.track_mut(*t) else { continue };
        let Some(lane) = tr.lane(&AutoParam::Volume).cloned().filter(|l| !l.points.is_empty()) else { continue };
        let base = tr.mixer.volume_db;
        let lane_cleared = volume_lane_cleared(tr, &lane, r);
        if let Some(pl) = tr.playlist_mut() {
            for c in pl.clips.iter_mut().filter(|c| c.range().overlaps(&r)) {
                // The volume has to be heard, so a gain that wasn't makes way for it. With none to move, it stays.
                if bypassed.contains(&c.id) {
                    if !moves_volume(c.range().intersect(&r), Some(&lane), base, base) {
                        continue;
                    }
                    c.gain_db = 0.0;
                    c.gain_env.clear();
                    heard.push(c.id);
                }
                bake_volume_into_clip(c, &lane, base, r, lane_cleared);
            }
        }
        reset_volume_lane(tr, &lane, base, r);
    }
    for clip in heard {
        crate::clip_effects::bypass_gain(s, clip, false);
    }
    Ok(json!({}))
}

/// What playback adds up on a track's fader and stops at [`soundcraft_mix::FADER_MAX_DB`]: the volume line (else the
/// fader), the trim line and the VCA master's volume.
pub(super) struct FaderStage {
    /// Each one's line, and its level without one.
    terms: Vec<(Option<soundcraft_model::AutomationLane>, f32)>,
}

impl FaderStage {
    pub(super) fn new(s: &Session, t: &soundcraft_model::Track) -> Self {
        let trim = AutoParam::Plugin { slot: u8::MAX, param: "trim".into() };
        let mut terms = vec![(t.lane(&AutoParam::Volume).cloned(), t.mixer.volume_db), (t.lane(&trim).cloned(), 0.0)];
        let vca = t.mixer.vca.and_then(|id| s.tracks.iter().find(|x| x.id.0 == id && x.kind == soundcraft_model::TrackKind::Vca && !x.inactive));
        if let Some(v) = vca {
            let mode = v.mixer.automation_mode;
            let lane = v.lane(&AutoParam::Volume).filter(|_| mode.reads() && mode != AutomationMode::Write);
            terms.push((lane.cloned(), v.mixer.volume_db));
        }
        FaderStage { terms }
    }

    /// Where its lines have points from `from` to `to`.
    fn points(&self, from: i64, to: i64) -> impl Iterator<Item = i64> {
        self.terms
            .iter()
            .filter_map(|(l, _)| l.as_ref())
            .flat_map(move |l| l.points.iter().skip(l.points.partition_point(|p| p.at < from)).map(|p| p.at).take_while(move |&at| at <= to))
    }

    /// The levels in dB that play at `at`, one of each line.
    fn levels(&self, at: i64) -> impl Iterator<Item = f32> {
        self.terms.iter().map(move |(l, d)| l.as_ref().map_or(*d, |l| l.value_at(at, *d)))
    }

    /// What is left at `at` before the stage stops.
    fn room(&self, at: i64) -> f32 {
        soundcraft_mix::FADER_MAX_DB - self.levels(at).sum::<f32>()
    }

    /// As much of `db` of clip gain as the volume line can take over at `at` and still play: none where the stage is
    /// already past its stop, and no more than a point of the line can hold.
    fn hold(&self, db: f32, at: i64) -> f32 {
        let room = self.room(at);
        let top = AutoParam::Volume.range().1 - self.levels(at).next().unwrap_or(0.0);
        if room < 0.0 { 0.0 } else { db.min(room).min(top) }
    }
}

/// The samples on both sides of each place between the sorted `ats` where `past` changes: a level that stops at a limit
/// bends there.
fn bends(ats: &[i64], past: impl Fn(i64) -> bool) -> Vec<i64> {
    let mut out = Vec::new();
    for w in ats.windows(2) {
        let &[mut lo, mut hi] = w else { continue };
        let before = past(lo);
        if before == past(hi) {
            continue;
        }
        while hi - lo > 1 {
            let mid = lo + (hi - lo) / 2;
            if past(mid) == before { lo = mid } else { hi = mid }
        }
        out.extend([lo, hi]);
    }
    out
}

/// Playback stops a clip's gain here, in dB.
const CLIP_GAIN_MAX_DB: f32 = 48.0;

/// The most `clip.gain` sets, in dB.
pub(super) const CLIP_GAIN_SET_MAX_DB: f32 = 36.0;

/// Refuses to move the clip gain in `range` to the volume line of a track that doesn't play that line: the gain would
/// be gone until the track reads its automation.
pub(super) fn require_volume_line_plays(s: &Session, cmd: &str, tracks: &[TrackId], range: soundcraft_time::Range) -> Result<()> {
    let has_gain = |c: &soundcraft_model::Clip| (c.gain_db != 0.0 || !c.gain_env.is_empty()) && !soundcraft_mix::clip_gain_bypassed(s, c.id);
    let gains = |c: &soundcraft_model::Clip| c.is_audio() && c.range().overlaps(&range) && has_gain(c);
    match tracks.iter().filter_map(|t| s.track(*t)).filter(|t| !plays_volume_line(t)).find(|t| t.clips().iter().any(gains)) {
        Some(t) => Err(bad(
            cmd,
            format!("the volume automation of `{}` is not playing, so it cannot take in the clip gain: set the track to Read first", t.name),
        )),
        None => Ok(()),
    }
}

/// Gives audio clips one level in dB where they overlap, for their gain to go to the volume line, which has one value at
/// a time. Returns what each clip must keep as its own gain line to sound as before, such as the two sides of a
/// crossfade, or what `fader` has no room for, so that the volume line plays all it gets; none for clips that agree and
/// fit. Only the clips that `moves` picks change: where one of them overlaps a clip that keeps its gain, or whose gain is
/// bypassed, the shared level is 0 dB. A muted clip doesn't count for the others, and keeps only what doesn't fit.
pub(super) fn share_gain_in_overlaps(
    clips: &mut [&mut soundcraft_model::Clip],
    moves: impl Fn(&soundcraft_model::Clip) -> bool,
    fader: &FaderStage,
) -> Vec<(soundcraft_model::ClipId, Vec<(i64, f32)>)> {
    let (muted, plays): (Vec<usize>, Vec<usize>) =
        (0..clips.len()).filter(|&i| clips.get(i).is_some_and(|c| c.is_audio())).partition(|&i| clips.get(i).is_some_and(|c| c.muted));
    let mut kept = share_gain_among(clips, plays, &moves, fader);
    for i in muted {
        kept.extend(share_gain_among(clips, vec![i], &moves, fader));
    }
    kept
}

/// [`share_gain_in_overlaps`] for the clips at `order`, as if there were no others.
fn share_gain_among(
    clips: &mut [&mut soundcraft_model::Clip],
    mut order: Vec<usize>,
    moves: &impl Fn(&soundcraft_model::Clip) -> bool,
    fader: &FaderStage,
) -> Vec<(soundcraft_model::ClipId, Vec<(i64, f32)>)> {
    /// The shared level stays this near the loudest clip where the fader has room, so that it never follows one into
    /// silence.
    const BELOW_LOUDEST: f32 = 24.0;
    order.sort_by_key(|&i| clips.get(i).map(|c| c.start));
    let mut edges: Vec<i64> = order.iter().filter_map(|&i| clips.get(i)).flat_map(|c| [c.start, c.end()]).collect();
    edges.sort_unstable();
    edges.dedup();
    // The points of the shared level in each overlap, from its first to its last sample, and in each stretch where the
    // clips agree but the fader has no room for all of their gain.
    let mut overlaps: Vec<(i64, i64, Vec<(i64, f32)>)> = Vec::new();
    {
        let lines: Vec<(&soundcraft_model::Clip, EnvLookup)> =
            order.iter().filter_map(|&i| clips.get(i)).map(|c| (&**c, EnvLookup::new(&c.gain_env))).collect();
        let (mut playing, mut next): (Vec<&(&soundcraft_model::Clip, EnvLookup)>, _) = (Vec::new(), lines.iter().peekable());
        for w in edges.windows(2) {
            let &[from, end] = w else { continue };
            let to = end - 1;
            playing.retain(|(c, _)| c.end() > from);
            while let Some(line) = next.next_if(|(c, _)| c.start <= from) {
                playing.push(line);
            }
            let set = |(c, env): &(&soundcraft_model::Clip, EnvLookup), at: i64| c.gain_db + env.db(at - c.start);
            let db = |line: &(&soundcraft_model::Clip, EnvLookup), at: i64| set(line, at).min(CLIP_GAIN_MAX_DB);
            let differs = |at: i64| playing.windows(2).any(|w| matches!(w, [a, b] if (db(a, at) - db(b, at)).abs() > 1e-3));
            let stays = playing.iter().any(|(c, _)| !moves(c));
            if stays && playing.iter().any(|(c, _)| moves(c)) {
                overlaps.push((from, to, vec![(from, 0.0), (to, 0.0)]));
                continue;
            }
            let inside = || playing.iter().flat_map(|(c, _)| c.gain_env.iter().map(|p| c.start + p.0)).filter(|at| (from..=to).contains(at));
            let mut ats: Vec<i64> = [from, to].into_iter().chain(inside()).chain(fader.points(from, to)).collect();
            ats.sort_unstable();
            ats.dedup();
            // What a clip keeps bends where its gain stops, also where the shared level goes on straight.
            let stops: Vec<i64> = playing.iter().flat_map(|line| bends(&ats, |at| set(line, at) > CLIP_GAIN_MAX_DB)).collect();
            ats.extend(bends(&ats, |at| fader.room(at) < 0.0));
            ats.extend(&stops);
            ats.sort_unstable();
            ats.dedup();
            if playing.len() < 2 || !([from, to].into_iter().chain(inside()).any(differs)) {
                let Some(one) = playing.first().filter(|_| !stays) else { continue };
                let points: Vec<(i64, f32)> = ats.into_iter().map(|at| (at, fader.hold(db(one, at), at))).collect();
                // Clips that play the same can be set apart: one at 48 dB, and one past it that stops there.
                if points.iter().any(|&(at, held)| playing.iter().any(|line| (held - set(line, at)).abs() > 1e-3)) {
                    overlaps.push((from, to, points));
                }
                continue;
            }
            // From the level of the clip that was there first to that of the one that goes on.
            let level = |of: Option<i64>, key: &dyn Fn(&soundcraft_model::Clip) -> i64, at: i64| {
                playing.iter().filter(|(c, _)| Some(key(c)) == of).map(|l| db(l, at)).fold(f32::NEG_INFINITY, f32::max)
            };
            let first = level(playing.iter().map(|(c, _)| c.start).min(), &|c| c.start, from);
            let last = level(playing.iter().map(|(c, _)| c.end()).max(), &|c| c.end(), to);
            let line = |at: i64| if to > from { first + (last - first) * ((at - from) as f32 / (to - from) as f32) } else { first };
            // A clip that comes up between the two lifts the line there, or it would keep all of that as its own gain.
            let lifted = |at: i64| playing.iter().map(|l| db(l, at) - BELOW_LOUDEST).fold(line(at), f32::max);
            // Where the fader holds the level down, every point counts, or the line between two could pass over it.
            let held = ats.iter().any(|&at| (fader.hold(lifted(at), at) - lifted(at)).abs() > 1e-3);
            let points: Vec<(i64, f32)> = ats
                .into_iter()
                .map(|at| (at, fader.hold(lifted(at), at)))
                .filter(|&(at, db)| at == from || at == to || held || db > line(at) || stops.contains(&at))
                .collect();
            overlaps.push((from, to, points));
        }
    }
    let mut kept = Vec::new();
    for i in order {
        let Some(c) = clips.get_mut(i).filter(|c| moves(c)) else { continue };
        let own = std::mem::take(&mut c.gain_env);
        let env = EnvLookup::new(&own);
        let (mut line, mut rest) = (Vec::new(), Vec::new());
        let first = overlaps.partition_point(|&(from, ..)| from < c.start);
        let mut done = i64::MIN;
        for (from, to, shared) in overlaps.iter().skip(first).take_while(|(from, ..)| *from < c.end()) {
            let (from, to) = (from - c.start, to - c.start);
            let shared: Vec<(i64, f32)> = shared.iter().map(|&(at, db)| (at - c.start, db)).collect();
            let level = EnvLookup::new(&shared);
            // The clip's own line up to the overlap, the shared one in it, and its own again from the sample after.
            line.extend(own.iter().copied().filter(|p| p.0 >= done && p.0 < from));
            if from > 0 && from > done {
                line.push((from - 1, env.db(from - 1)));
                rest.push((from - 1, 0.0));
            }
            line.extend(shared.iter().map(|&(at, db)| (at, db - c.gain_db)));
            let points = own.iter().filter(|p| p.0 > from && p.0 < to).chain(&shared);
            rest.extend(points.map(|&(at, _)| (at, (c.gain_db + env.db(at)).min(CLIP_GAIN_MAX_DB) - level.db(at))));
            done = to + 1;
            if done < c.length {
                line.push((done, env.db(done)));
                rest.push((done, 0.0));
            }
        }
        if rest.is_empty() {
            c.gain_env = own;
            continue;
        }
        line.extend(own.iter().copied().filter(|p| p.0 > done));
        for points in [&mut line, &mut rest] {
            // The sorting is stable: where two overlaps meet, the later one's point counts.
            points.sort_by_key(|p| p.0);
            points.reverse();
            points.dedup_by_key(|p| p.0);
            points.reverse();
        }
        c.gain_env = line;
        kept.push((c.id, rest));
    }
    kept
}

/// Puts back what [`share_gain_in_overlaps`] kept for the clips themselves.
pub(super) fn keep_gain_in_overlaps(tr: &mut soundcraft_model::Track, kept: Vec<(soundcraft_model::ClipId, Vec<(i64, f32)>)>) {
    let mut kept: std::collections::HashMap<_, _> = kept.into_iter().collect();
    for c in tr.playlist_mut().map(|pl| pl.clips.iter_mut()).into_iter().flatten() {
        let Some(line) = kept.remove(&c.id) else { continue };
        match line.first() {
            // The same all through: that is the clip's gain, no line. More than a clip's gain can be set to stays on the line.
            Some(&(_, db)) if (-144.0..=CLIP_GAIN_SET_MAX_DB).contains(&db) && line.iter().all(|p| (p.1 - db).abs() < 1e-3) => c.gain_db = db,
            _ => c.gain_env = line,
        }
    }
}

fn clip_gain_to_vol(e: &mut Engine, p: &Value) -> Result<Value> {
    let tracks = tracks_required(e, "automation.clip_gain_to_volume", p)?;
    let r = range_param(e, "automation.clip_gain_to_volume", p)?;
    let tracks = tracks_with_clip_gain(e.session(), "automation.clip_gain_to_volume", tracks)?;
    require_volume_line_plays(e.session(), "automation.clip_gain_to_volume", &tracks, r)?;
    let s = e.session_mut();
    // A bypassed gain isn't heard, so it stays with its clip.
    let bypassed = crate::clip_effects::bypassed_gains(s);
    for t in &tracks {
        let Some(fader) = s.track(*t).map(|tr| FaderStage::new(s, tr)) else { continue };
        let Some(tr) = s.track_mut(*t) else { continue };
        let lifted = crate::clip_effects::lift_bypassed_gains(tr, &bypassed);
        let base = tr.mixer.volume_db;
        // An existing lane overrides the fader, so the clip gain rides on top of the lane value.
        let old = tr.lane(&AutoParam::Volume).cloned();
        let level = |at: i64| old.as_ref().map_or(base, |l| l.value_at(at, base));
        let mut pins = Vec::new();
        let mut pts = Vec::new();
        let mut kept = Vec::new();
        if let Some(pl) = tr.playlist_mut() {
            kept =
                share_gain_in_overlaps(&mut pl.clips.iter_mut().collect::<Vec<_>>(), |c| c.range().overlaps(&r) && !bypassed.contains(&c.id), &fader);
            // Where the clips that play lie: the start of each, and the furthest end up to that one.
            let mut spans: Vec<(i64, i64)> =
                pl.clips.iter().filter(|c| c.is_audio() && !c.muted && c.range().overlaps(&r)).map(|c| (c.start, c.end())).collect();
            spans.sort_unstable();
            let mut reach = i64::MIN;
            for span in &mut spans {
                reach = reach.max(span.1);
                span.1 = reach;
            }
            let plays = |at: i64| spans.partition_point(|s| s.0 <= at).checked_sub(1).and_then(|i| spans.get(i)).is_some_and(|s| s.1 > at);
            for c in pl.clips.iter_mut().filter(|c| c.range().overlaps(&r)) {
                // Pin the unchanged level just outside the clip so the neighbouring segments keep their shape, but not
                // inside another one that plays there, whose gain goes on the line too.
                if c.start > 0 && !plays(c.start - 1) {
                    pins.push((c.start - 1, level(c.start - 1)));
                }
                if !plays(c.end()) {
                    pins.push((c.end(), level(c.end())));
                }
                // The clip edges always get a point, so the envelope's first and last values hold out to them.
                let mut ats = vec![c.start, c.end() - 1];
                ats.extend(c.gain_env.iter().map(|&(o, _)| c.start + o).filter(|&at| at > c.start && at < c.end() - 1));
                // The lane's own points inside the clip carry the clip gain too.
                if let Some(l) = &old {
                    ats.extend(l.points.iter().map(|pt| pt.at).filter(|&at| at > c.start && at < c.end() - 1));
                }
                let env = EnvLookup::new(&c.gain_env);
                // Where another clip plays, the line is that one's, not a muted clip's.
                for at in ats.into_iter().filter(|&at| !c.muted || !plays(at)) {
                    pts.push((at, level(at) + c.gain_db + env.db(at - c.start)));
                }
                c.gain_db = 0.0;
                c.gain_env.clear();
            }
        }
        let lane = tr.lane_mut(&AutoParam::Volume);
        // Pins first, so a neighbouring clip's converted points win where they meet.
        for (at, v) in pins.into_iter().chain(pts) {
            lane.set_point(at, v);
        }
        keep_gain_in_overlaps(tr, kept);
        crate::clip_effects::put_back_gains(tr, lifted);
    }
    Ok(json!({}))
}

fn copy_to_send(e: &mut Engine, p: &Value) -> Result<Value> {
    let tracks = audible_tracks(e, "automation.copy_to_send", p)?;
    // No `send` means Send A (the menu item passes none); a given one must be valid.
    let slot = match p.get("send") {
        None | Some(Value::Null) => 0,
        Some(_) => slot_of(p, "send", SEND_SLOTS).ok_or_else(|| {
            bad("automation.copy_to_send", format!("`send` must be 0..{} or a..{}", SEND_SLOTS - 1, (b'a' + SEND_SLOTS as u8 - 1) as char))
        })?,
    } as u8;
    let has_send = |t: &TrackId| e.session().track(*t).is_some_and(|tr| tr.mixer.sends.get(usize::from(slot)).is_some_and(Option::is_some));
    let (tracks, skipped): (Vec<TrackId>, Vec<TrackId>) = tracks.into_iter().partition(has_send);
    if tracks.is_empty() {
        return Err(bad("automation.copy_to_send", format!("none of the tracks has a send in slot {}", (b'A' + slot) as char)));
    }
    let s = e.session_mut();
    for t in &tracks {
        if let Some(tr) = s.track_mut(*t) {
            let pts = tr.lane(&AutoParam::Volume).map(|l| l.points.clone()).unwrap_or_default();
            let v = tr.mixer.volume_db;
            let lane = tr.lane_mut(&AutoParam::SendLevel(slot));
            lane.points.clear();
            if pts.is_empty() {
                lane.set_point(0, v);
            }
            for pt in pts {
                lane.set_point(pt.at, pt.value);
            }
        }
    }
    Ok(json!({"tracks": tracks, "slot": slot, "skipped": skipped}))
}

mod headphone_mix;
mod linked_moves;
use linked_moves::Control;
pub(crate) use linked_moves::LinkedMoves;
mod send_transfer;

mod route_to_track;
pub use route_to_track::{output_routes_to_track, route_to_track_destinations, route_to_track_refusal};

#[cfg(test)]
mod tests;
