//! Mixer, insert, send and automation commands.
use super::{
    CommandSpec, always, bad, bool_or, f32_or, has_range, has_selection, has_tracks, i64_or, position_param, range_param, str_param, track_param,
    tracks_required, validate_automation_target,
};

use crate::{Engine, EngineError, Result, cmd};
use serde_json::{Value, json};
use soundcraft_model::{AutoParam, AutomationLane, AutomationMode, INSERT_SLOTS, Insert, SEND_SLOTS, SendSlot, Session, TrackId};

/// Commands for mixer controls, with live input toggles kept outside document history.
pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!("mix.volume", "Set Volume", [], None, "{tracks?, db: -144..12 | delta_db}", has_selection, volume),
        cmd!("mix.pan", "Set Pan", [], None, "{tracks?, pan: -1..1, index?: 0|1 (stereo: required, 0 = left, 1 = right)}", has_selection, pan),
        cmd!("mix.mute", "Mute", [], Some("Shift+M"), "{tracks?, value?: bool}", has_selection, |e, p| toggle(
            e,
            p,
            "mix.mute",
            |s, t, v| set_grouped(s, t, "mute", |tr| tr.mixer.mute = v),
            |tr| tr.mixer.mute
        )),
        cmd!("mix.solo", "Solo", [], Some("Shift+S"), "{tracks?, value?: bool, exclusive?: bool}", has_selection, solo),
        cmd!("mix.solo_safe", "Solo Safe", [], None, "{tracks?, value?: bool}", has_selection, |e, p| toggle(
            e,
            p,
            "mix.solo_safe",
            |s, t, v| {
                if let Some(tr) = s.track_mut(t) {
                    tr.mixer.solo_safe = v
                }
            },
            |tr| tr.mixer.solo_safe
        )),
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
        cmd!(noundo "mix.record_arm", "Record Enable", [], Some("Shift+R"), "{tracks?, value?: bool}", has_selection, |e, p| toggle_runtime(
            e,
            p,
            "mix.record_arm",
            |s, t, v| set_grouped(s, t, "record", |tr| if tr.kind.has_playlist() {
                tr.mixer.record_arm = v
            }),
            |tr| tr.mixer.record_arm
        )),
        cmd!(noundo "mix.input_monitor", "Input Monitoring", [], Some("Shift+I"), "{tracks?, value?: bool}", has_selection, |e, p| toggle_runtime(
            e,
            p,
            "mix.input_monitor",
            |s, t, v| set_grouped(s, t, "input_monitor", |tr| tr.mixer.input_monitor = v),
            |tr| tr.mixer.input_monitor
        )),
        cmd!("mix.phase_invert", "Phase Invert", [], None, "{tracks?, value?: bool}", has_selection, |e, p| toggle(
            e,
            p,
            "mix.phase_invert",
            |s, t, v| {
                if let Some(tr) = s.track_mut(t) {
                    tr.mixer.phase_invert = v
                }
            },
            |tr| tr.mixer.phase_invert
        )),
        cmd!("mix.trim", "Input Trim", [], None, "{tracks?, db}", has_selection, |e, p| {
            let tracks = tracks_required(e, "mix.trim", p)?;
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
            "{track? | tracks?: [ids] | \"selected\" | \"all\", slot?: index from 0 | letter from a, plugin: id, params?: {id: value}} → one track: {track, slot, plugin}; tracks: {plugin, slot, inserted: [{track, name, slot, format}], skipped: [{track, name, reason}]}",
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
        cmd!("mix.insert_param", "Set Plugin Parameter", [], None, "{track?, slot, param, value}", has_selection, insert_param),
        cmd!(
            "mix.insert_params",
            "Set Plugin Parameters",
            [],
            None,
            "{track?, slot, params: {id: value}, preset?: name} (unknown ids and non-numeric values are errors)",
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
            "mix.insert_transfer",
            "Move or Copy Insert",
            [],
            None,
            "{track?, slot, to_track?, to_slot, copy?: false}: moves (or copies) an insert with its settings, plugin state and automation, replacing whatever `to_slot` holds",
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
            "{track?, slot?: 0..9|a..j, bus: name, level_db?: -144..12, default -144 (silent; kept when re-targeting), pre_fader?: false}",
            has_selection,
            send
        ),
        cmd!("mix.send_remove", "Remove Send", [], None, "{track?, slot}", has_selection, |e, p| {
            let (t, slot) = track_slot(e, p, "mix.send_remove", SEND_SLOTS)?;
            if let Some(tr) = e.session_mut().track_mut(t)
                && let Some(s) = tr.mixer.sends.get_mut(slot)
            {
                *s = None
            }
            Ok(json!({}))
        }),
        cmd!("mix.send_level", "Send Level", [], None, "{track?, slot, db?, pan?, mute?, pre_fader?}", has_selection, send_level),
        cmd!(
            "mix.new_bus",
            "New Bus",
            [],
            None,
            "{name, format?: stereo} — name may not be one routing reads as a built-in route (none, no input, no output, main, out 1-2, master, any case)",
            always,
            |e, p| {
                let name = str_param(p, "name").filter(|n| !n.trim().is_empty()).ok_or_else(|| bad("mix.new_bus", "`name` required"))?.to_string();
                // Routing reads these as built-in routes, so a bus named so could never be picked.
                if super::track::built_in_route(name.trim()).is_some() {
                    return Err(super::track::built_in_route_name_error("mix.new_bus", name.trim()));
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
            "{track?, param: volume|pan|mute|send_a_level|plugin:a:<id>, at, value, from?}",
            has_selection,
            set_point
        ),
        cmd!("automation.write_range", "Write Automation", [], None, "{track?, param, start?, end?, value}", has_selection, write_range),
        cmd!("automation.clear", "Clear Automation", [], None, "{track?, param?, start?, end?}", has_selection, clear_lane),
        cmd!("automation.thin", "Thin", ["Edit", "Automation"], Some("Cmd+Alt+T"), "{tracks?, tolerance?: 0.1}", has_selection, |e, p| thin(
            e, p, false
        )),
        cmd!("automation.thin_all", "Thin All", ["Edit", "Automation"], None, "{tolerance?: 0.1}", has_tracks, |e, p| thin(e, p, true)),
        cmd!("automation.write_to_current", "Write to Current", ["Edit", "Automation"], Some("Cmd+/"), "{tracks?}", has_range, |e, p| write_current(
            e, p, false
        )),
        cmd!("automation.write_to_all", "Write to All Enabled", ["Edit", "Automation"], Some("Cmd+Alt+/"), "{tracks?}", has_range, |e, p| {
            write_current(e, p, true)
        }),
        cmd!(
            "automation.volume_to_clip_gain",
            "Convert Volume Automation to Clip Gain",
            ["Edit", "Automation"],
            None,
            "{tracks?}",
            has_range,
            vol_to_clip_gain
        ),
        cmd!(
            "automation.clip_gain_to_volume",
            "Convert Clip Gain to Volume Automation",
            ["Edit", "Automation"],
            None,
            "{tracks?}",
            has_range,
            clip_gain_to_vol
        ),
        cmd!(
            "automation.copy_to_send",
            "Copy to Send...",
            ["Edit", "Automation"],
            Some("Cmd+Alt+H"),
            "{tracks?, send: slot}",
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

/// `t` plus the members of its active mix groups that share `attr`.
fn grouped_ids(s: &Session, t: TrackId, attr: &str) -> Vec<TrackId> {
    let mut ids = vec![t];
    for g in &s.groups {
        if g.active && g.mix && g.members.contains(&t) && g.attributes.iter().any(|a| a == attr) {
            for m in &g.members {
                if !ids.contains(m) {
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
fn set_siblings(s: &mut Session, t: TrackId, attr: &str, f: impl Fn(&mut soundcraft_model::Track)) {
    for id in grouped_ids(s, t, attr) {
        if id != t
            && let Some(tr) = s.track_mut(id)
        {
            f(tr);
        }
    }
}

fn toggle(e: &mut Engine, p: &Value, cmd: &str, set: fn(&mut Session, TrackId, bool), get: fn(&soundcraft_model::Track) -> bool) -> Result<Value> {
    let tracks = tracks_required(e, cmd, p)?;
    let s = e.session_mut();
    let v = p.get("value").and_then(Value::as_bool).unwrap_or_else(|| !tracks.iter().all(|t| s.track(*t).is_some_and(get)));
    for t in &tracks {
        set(s, *t, v);
    }
    Ok(json!({"value": v}))
}

/// Toggle live input flags without marking the saved document as changed.
fn toggle_runtime(
    e: &mut Engine,
    p: &Value,
    cmd: &str,
    set: fn(&mut Session, TrackId, bool),
    get: fn(&soundcraft_model::Track) -> bool,
) -> Result<Value> {
    let tracks = tracks_required(e, cmd, p)?;
    let s = e.runtime_session_mut();
    let v = p.get("value").and_then(Value::as_bool).unwrap_or_else(|| !tracks.iter().all(|t| s.track(*t).is_some_and(get)));
    for t in &tracks {
        set(s, *t, v);
    }
    Ok(json!({"value": v}))
}

fn volume(e: &mut Engine, p: &Value) -> Result<Value> {
    let tracks = tracks_required(e, "mix.volume", p)?;
    let abs = p.get("db").and_then(Value::as_f64);
    let delta = p.get("delta_db").and_then(Value::as_f64);
    if abs.is_none() && delta.is_none() {
        return Err(bad("mix.volume", "`db` or `delta_db` required"));
    }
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
    // Each target moves its group siblings by its own move, so offsets inside a group are kept.
    // A track moves once: a target already moved as an earlier target's sibling keeps that move,
    // but its own siblings in other groups still follow it ({A, B} and {B, C}: targets A and B
    // move C too, in either order).
    let starts: Vec<(TrackId, f32)> = s.tracks.iter().map(|tr| (tr.id, tr.mixer.volume_db)).collect();
    let start = |id: TrackId| starts.iter().find(|(t, _)| *t == id).map(|(_, v)| *v);
    let mut done: Vec<TrackId> = Vec::new();
    for t in &tracks {
        let Some(cur) = start(*t) else { continue };
        let new = if done.contains(t) {
            s.track(*t).map_or(cur, |tr| tr.mixer.volume_db)
        } else {
            let new = match (abs, delta) {
                (Some(a), _) => a as f32,
                (None, Some(d)) => cur + d as f32,
                _ => cur,
            };
            let new = if new.is_finite() { fader(new) } else { cur };
            if let Some(tr) = s.track_mut(*t) {
                tr.mixer.volume_db = new;
            }
            done.push(*t);
            new
        };
        let d = new - cur;
        for id in grouped_ids(s, *t, "volume") {
            if done.contains(&id) {
                continue;
            }
            if let Some(tr) = s.track_mut(id) {
                tr.mixer.volume_db = fader(tr.mixer.volume_db + d);
            }
            done.push(id);
        }
    }
    // Every requested track at its final volume, also one that moved as a group sibling of an
    // earlier target and was skipped above.
    let volumes: Vec<Value> = tracks.iter().filter_map(|t| s.track(*t)).map(|tr| json!({"track": tr.id.0, "db": tr.mixer.volume_db})).collect();
    Ok(json!({"tracks": tracks.len(), "volumes": volumes, "clamped": clamped.get()}))
}

fn pan(e: &mut Engine, p: &Value) -> Result<Value> {
    let tracks = tracks_required(e, "mix.pan", p)?;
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
    let s = e.session_mut();
    for tr in tracks.iter().filter_map(|t| s.track(*t)) {
        match (idx, tr.mixer.pan.len()) {
            (None, 2) => return Err(bad("mix.pan", format!("`{}` is stereo: give `index` 0 (left channel) or 1 (right channel)", tr.name))),
            (Some(1), 1) => return Err(bad("mix.pan", format!("`{}` is mono: its only panner is `index` 0", tr.name))),
            _ => {}
        }
    }
    let idx = idx.unwrap_or(0);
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
                *slot = (*slot + d).clamp(-1.0, 1.0);
                done.push(id);
            }
        }
    }
    // Each requested track where it ended: one in the same group as an earlier target keeps its
    // offset, so it can end away from `pan`.
    let pans: Vec<Value> =
        tracks.iter().filter_map(|t| s.track(*t)).filter_map(|tr| tr.mixer.pan.get(idx).map(|p| json!({"track": tr.id.0, "pan": p}))).collect();
    Ok(json!({"pan": v, "pans": pans}))
}

fn solo(e: &mut Engine, p: &Value) -> Result<Value> {
    let tracks = tracks_required(e, "mix.solo", p)?;
    let exclusive = bool_or(p, "exclusive", e.session().edit.solo_mode.contains("xor"));
    let s = e.session_mut();
    let v = p.get("value").and_then(Value::as_bool).unwrap_or_else(|| !tracks.iter().all(|t| s.track(*t).is_some_and(|tr| tr.mixer.solo)));
    if exclusive && v {
        for tr in &mut s.tracks {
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

/// An optional `slot`: absent (or null) means "first free"; a present but invalid value is
/// an error, never silently treated as absent.
fn optional_slot(p: &Value, cmd: &str, max: usize) -> Result<Option<usize>> {
    match p.get("slot") {
        None | Some(Value::Null) => Ok(None),
        Some(_) => slot_of(p, "slot", max).map(Some).ok_or_else(|| slot_error(cmd, max)),
    }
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

/// The plugin with its default parameters and any `params` given, checked before anything changes.
fn new_insert(p: &Value, info: &soundcraft_dsp::PluginInfo) -> Result<Insert> {
    let mut ins = Insert::new(info.id);
    for pi in info.params {
        ins.params.insert(pi.id.to_string(), pi.default);
    }
    if let Some(obj) = p.get("params").and_then(Value::as_object) {
        for (k, v) in obj {
            let Some(pi) = info.params.iter().find(|x| x.id == k) else {
                return Err(bad("mix.insert", format!("`{}` has no parameter `{k}`", info.id)));
            };
            let val = v.as_f64().map_or(pi.default, |f| (f as f32).clamp(pi.min, pi.max));
            ins.params.insert(k.clone(), val);
        }
    }
    Ok(ins)
}

/// Inserts a plugin on one track, or on many at once (`tracks`: ids/names, `"selected"` or `"all"`).
/// Many tracks get the same slot: `slot`, or else the slot free on the most of those that can take
/// the plugin (the lowest of equals); the reply's `slot` is null when none has a free slot.
/// Tracks whose slot is in use or that can't take the plugin are skipped and listed with the
/// reason; the whole call is one undo step. Each reply entry gives the width its strip processes.
fn insert(e: &mut Engine, p: &Value) -> Result<Value> {
    let plugin = str_param(p, "plugin").ok_or_else(|| bad("mix.insert", "`plugin` required"))?.to_string();
    let info = super::clap::plugin_info(&plugin).ok_or_else(|| bad("mix.insert", format!("unknown plugin `{plugin}`")))?;
    let targets = insert_targets(e, p)?;
    let explicit = optional_slot(p, "mix.insert", INSERT_SLOTS)?;
    let ins = new_insert(p, info)?;
    let ids = match targets {
        InsertTargets::One(t) => {
            let s = e.session_mut();
            let tr = s.track_mut(t).ok_or_else(|| bad("mix.insert", "no track"))?;
            // As for many tracks: a track that can't take the plugin is refused, not given an insert that does nothing.
            if let Some(reason) = insert_unsuitable(tr, info) {
                return Err(bad("mix.insert", reason));
            }
            let slot = explicit
                .or_else(|| tr.mixer.inserts.iter().position(Option::is_none))
                .ok_or_else(|| bad("mix.insert", "all insert slots are in use"))?;
            if let Some(sl) = tr.mixer.inserts.get_mut(slot) {
                *sl = Some(ins);
            }
            // A new insert is a new instance, even of the plugin the slot held. An audition on the
            // slot was the old one's, and a view working on the old one must not take this one for it.
            e.replace_plugin_state(t, slot);
            e.set_audition(t, slot, None);
            e.retake_insert(t, slot);
            return Ok(with_recent(e, info.id, json!({"track": t, "slot": slot, "plugin": info.id})));
        }
        InsertTargets::Many(ids) => ids,
    };
    let s = e.session();
    let tracks: Vec<&soundcraft_model::Track> = ids.iter().filter_map(|t| s.track(*t)).collect();
    let slot = explicit.or_else(|| shared_free_slot(tracks.iter().copied().filter(|tr| insert_unsuitable(tr, info).is_none())));
    // Decide every track first, so a call that skips them all leaves the document (and undo) alone.
    let main = soundcraft_mix::main_channels(s);
    let (mut fill, mut inserted, mut skipped) = (Vec::new(), Vec::new(), Vec::new());
    for tr in tracks {
        let full = tr.mixer.inserts.iter().all(Option::is_some);
        let reason = insert_unsuitable(tr, info).or(match slot {
            Some(k) if tr.mixer.inserts.get(k).is_some_and(Option::is_none) => None,
            _ if full => Some("no free insert slot"),
            _ => Some("slot in use"),
        });
        // With no slot, every track has a reason (none of them has a free slot).
        match reason {
            Some(reason) => skipped.push(json!({"track": tr.id, "name": tr.name, "reason": reason})),
            None => {
                fill.push(tr.id);
                let format = soundcraft_mix::strip_processing_format(tr, main);
                inserted.push(json!({"track": tr.id, "name": tr.name, "slot": slot, "format": format.label()}));
            }
        }
    }
    if let (false, Some(slot)) = (fill.is_empty(), slot) {
        for t in fill {
            if let Some(sl) = e.session_mut().track_mut(t).and_then(|tr| tr.mixer.inserts.get_mut(slot)) {
                *sl = Some(ins.clone());
                // As on one track: each new insert is a new instance.
                e.replace_plugin_state(t, slot);
            }
        }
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
    if let Some(tr) = e.session_mut().track_mut(t)
        && let Some(s) = tr.mixer.inserts.get_mut(slot)
    {
        *s = None;
    }
    Ok(json!({}))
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

fn insert_param(e: &mut Engine, p: &Value) -> Result<Value> {
    let (t, slot) = track_slot(e, p, "mix.insert_param", INSERT_SLOTS)?;
    let param = str_param(p, "param").ok_or_else(|| bad("mix.insert_param", "`param` required"))?.to_string();
    let value =
        p.get("value").and_then(Value::as_f64).filter(|v| v.is_finite()).ok_or_else(|| bad("mix.insert_param", "`value` must be a number"))? as f32;
    let s = e.session_mut();
    let ins =
        s.track_mut(t).and_then(|tr| tr.mixer.inserts.get_mut(slot)).and_then(Option::as_mut).ok_or_else(|| bad("mix.insert_param", "empty slot"))?;
    let info = super::clap::plugin_info(&ins.plugin).ok_or_else(|| bad("mix.insert_param", "unknown plugin"))?;
    let pi =
        info.params.iter().find(|x| x.id == param).ok_or_else(|| bad("mix.insert_param", format!("`{}` has no parameter `{param}`", info.id)))?;
    let v = value.clamp(pi.min, pi.max);
    let changed = ins.params.get(&param) != Some(&v);
    ins.params.insert(param.clone(), v);
    let plugin = ins.plugin.clone();
    let mut edits = if changed { vec![(t, param.clone(), v)] } else { Vec::new() };
    let (linked, skipped) = link_plugin_controls(s, t, slot, &plugin, &[(param, v)], None, &mut edits);
    for (id, k, v) in edits {
        e.stage_insert_edit(id, slot, k, v);
    }
    Ok(json!({"value": v, "linked": linked, "skipped": skipped}))
}

/// Linked plugin controls: siblings holding the same plugin in the same slot take the same values,
/// by parameter id. An empty slot or a different plugin there is skipped. Returns how many
/// siblings were linked and how many skipped. The siblings' values are set here, in this one
/// command, so they share its undo step and nothing re-propagates from them. Each sibling value
/// that changes is pushed to `edits`, for the in-place edit log.
fn link_plugin_controls(
    s: &mut Session,
    t: TrackId,
    slot: usize,
    plugin: &str,
    values: &[(String, f32)],
    preset: Option<&str>,
    edits: &mut Vec<(TrackId, String, f32)>,
) -> (Vec<TrackId>, usize) {
    let (mut linked, mut skipped) = (Vec::new(), 0);
    for id in grouped_ids(s, t, &slot_attribute("insert", slot, "controls")) {
        if id == t {
            continue;
        }
        match s.track_mut(id).and_then(|tr| tr.mixer.inserts.get_mut(slot)).and_then(Option::as_mut) {
            Some(i) if i.plugin == plugin => {
                for (k, v) in values {
                    if i.params.get(k) != Some(v) {
                        edits.push((id, k.clone(), *v));
                    }
                    i.params.insert(k.clone(), *v);
                }
                if let Some(p) = preset {
                    i.preset = p.to_string();
                }
                linked.push(id);
            }
            _ => skipped += 1,
        }
    }
    (linked, skipped)
}

/// Apply many parameters at once (preset recall); values are clamped. Unknown ids and
/// non-numeric values are errors, not silent no-ops: a typo must not look like success.
fn insert_params(e: &mut Engine, p: &Value) -> Result<Value> {
    let (t, slot) = track_slot(e, p, "mix.insert_params", INSERT_SLOTS)?;
    let obj = p.get("params").and_then(Value::as_object).cloned().ok_or_else(|| bad("mix.insert_params", "`params` must be an object"))?;
    let preset = str_param(p, "preset").map(str::to_string);
    let s = e.session_mut();
    let ins = s
        .track_mut(t)
        .and_then(|tr| tr.mixer.inserts.get_mut(slot))
        .and_then(Option::as_mut)
        .ok_or_else(|| bad("mix.insert_params", "empty slot"))?;
    let info = super::clap::plugin_info(&ins.plugin).ok_or_else(|| bad("mix.insert_params", "unknown plugin"))?;
    let mut unknown: Vec<&str> = Vec::new();
    let mut non_numeric: Vec<&str> = Vec::new();
    for (k, v) in &obj {
        if !info.params.iter().any(|x| x.id == k.as_str()) {
            unknown.push(k.as_str());
        } else if v.as_f64().is_none_or(|f| !f.is_finite()) {
            non_numeric.push(k.as_str());
        }
    }
    if !unknown.is_empty() {
        unknown.sort_unstable();
        return Err(bad("mix.insert_params", format!("`{}` has no parameter(s): {}", info.id, unknown.join(", "))));
    }
    if !non_numeric.is_empty() {
        non_numeric.sort_unstable();
        return Err(bad("mix.insert_params", format!("parameter(s) need a numeric value: {}", non_numeric.join(", "))));
    }
    let mut set: Vec<(String, f32)> = Vec::new();
    let mut edits = Vec::new();
    for (k, v) in obj {
        if let (Some(pi), Some(f)) = (info.params.iter().find(|x| x.id == k), v.as_f64().filter(|f| f.is_finite())) {
            let v = (f as f32).clamp(pi.min, pi.max);
            if ins.params.get(&k) != Some(&v) {
                edits.push((t, k.clone(), v));
            }
            ins.params.insert(k.clone(), v);
            set.push((k, v));
        }
    }
    if let Some(name) = &preset {
        ins.preset = name.clone();
    }
    let plugin = ins.plugin.clone();
    // Naming a preset without setting values (a save) stays on this insert: a linked member may hold
    // other settings, and the name must not be put on them.
    let (linked, skipped) =
        if set.is_empty() { (Vec::new(), 0) } else { link_plugin_controls(s, t, slot, &plugin, &set, preset.as_deref(), &mut edits) };
    for (id, k, v) in edits {
        e.stage_insert_edit(id, slot, k, v);
    }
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
/// so it must be stored first too. A move the command would refuse names none.
pub(super) fn plugin_slots_moved(e: &Engine, id: &str, p: &Value) -> Vec<(TrackId, usize)> {
    let slots = match id {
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
    slots.into_iter().filter(used).collect()
}

fn insert_move(e: &mut Engine, p: &Value) -> Result<Value> {
    let t = tracks_required(e, "mix.insert_move", p)?.first().copied().ok_or_else(|| bad("mix.insert_move", "no track"))?;
    let from = slot_of(p, "from", INSERT_SLOTS).ok_or_else(|| bad("mix.insert_move", "`from` slot"))?;
    let to = slot_of(p, "to", INSERT_SLOTS).ok_or_else(|| bad("mix.insert_move", "`to` slot"))?;
    if from == to {
        return Ok(json!({}));
    }
    if let Some(tr) = e.session_mut().track_mut(t) {
        tr.mixer.inserts.swap(from, to);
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
    e.replace_plugin_state(to_t, to);
    e.retake_insert(to_t, to);
    Ok(json!({"track": to_t, "slot": to}))
}

/// Resolve the track and optional explicit slot used by `mix.send`. No slot means first free.
pub fn send_slot_target(e: &Engine, p: &Value) -> Result<(TrackId, Option<usize>)> {
    let t = tracks_required(e, "mix.send", p)?.first().copied().ok_or_else(|| bad("mix.send", "no track"))?;
    Ok((t, optional_slot(p, "mix.send", SEND_SLOTS)?))
}

fn send(e: &mut Engine, p: &Value) -> Result<Value> {
    let bus = str_param(p, "bus").ok_or_else(|| bad("mix.send", "`bus` required"))?.to_string();
    let (t, explicit) = send_slot_target(e, p)?;
    let s = e.session_mut();
    let bid = s.bus_by_name(&bus).map(|b| b.id).ok_or_else(|| bad("mix.send", format!("no bus named \"{bus}\"")))?;
    let tr = s.track_mut(t).ok_or_else(|| bad("mix.send", "no track"))?;
    let slot = explicit.or_else(|| tr.mixer.sends.iter().position(Option::is_none)).ok_or_else(|| bad("mix.send", "all send slots are in use"))?;
    // Re-targeting an existing send keeps its level, pan, mute and pre/post setting.
    let old_level = tr.mixer.sends.get(slot).and_then(Option::as_ref).map(|old| old.level_db);
    let mut sl = match tr.mixer.sends.get(slot).cloned().flatten() {
        Some(old) => SendSlot { target: soundcraft_model::Route::Bus(bid), ..old },
        None => SendSlot::new(soundcraft_model::Route::Bus(bid)),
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
    Ok(json!({"slot": slot, "bus": bid}))
}

/// Resolve the exact destination used by `mix.send_level`.
pub fn send_level_target(e: &Engine, p: &Value) -> Result<(TrackId, usize)> {
    track_slot(e, p, "mix.send_level", SEND_SLOTS)
}

fn send_level(e: &mut Engine, p: &Value) -> Result<Value> {
    let (t, slot) = send_level_target(e, p)?;
    let s = e.session_mut();
    let sl = s
        .track_mut(t)
        .and_then(|tr| tr.mixer.sends.get_mut(slot))
        .and_then(Option::as_mut)
        .ok_or_else(|| bad("mix.send_level", "empty send slot"))?;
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
    let (dl, dp) = (out.level_db - old_level, out.pan - old_pan);
    if dl != 0.0 {
        set_siblings(s, t, &slot_attribute("send", slot, "level"), |tr| {
            if let Some(Some(x)) = tr.mixer.sends.get_mut(slot) {
                x.level_db = (x.level_db + dl).clamp(-144.0, 12.0)
            }
        });
    }
    if dp != 0.0 {
        set_siblings(s, t, &slot_attribute("send", slot, "pan"), |tr| {
            if let Some(Some(x)) = tr.mixer.sends.get_mut(slot) {
                x.pan = (x.pan + dp).clamp(-1.0, 1.0)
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
    Ok(json!({"send": out}))
}

fn lane_param(p: &Value, cmd: &str) -> Result<AutoParam> {
    str_param(p, "param").map_or(Ok(AutoParam::Volume), |s| AutoParam::parse(s).ok_or_else(|| bad(cmd, format!("unknown automation param `{s}`"))))
}

/// Refuses a plug-in lane whose parameter the plug-in in that slot doesn't have, on any of
/// `tracks`: a typo must not look like success. An empty slot, and a plug-in whose parameters
/// aren't known here, can't be checked and pass.
fn check_plugin_lane(e: &Engine, cmd: &str, tracks: &[TrackId], param: &AutoParam) -> Result<()> {
    let AutoParam::Plugin { slot, param: name } = param else {
        return Ok(());
    };
    for t in tracks {
        let ins = e.session().track(*t).and_then(|tr| tr.mixer.inserts.get(usize::from(*slot))).and_then(Option::as_ref);
        if let Some(info) = ins.and_then(|i| super::clap::plugin_info(&i.plugin))
            && !info.params.iter().any(|x| x.id == name.as_str())
        {
            return Err(bad(cmd, format!("`{}` has no parameter `{name}`", info.id)));
        }
    }
    Ok(())
}

/// With `from` (a write pass's previous point), the points between `from` and `at` are removed first.
/// A plug-in parameter id the plug-in doesn't have is an error, and no track is written.
fn set_point(e: &mut Engine, p: &Value) -> Result<Value> {
    let tracks = tracks_required(e, "automation.set_point", p)?;
    let param = lane_param(p, "automation.set_point")?;
    check_plugin_lane(e, "automation.set_point", &tracks, &param)?;
    validate_automation_target(e, "automation.set_point", &tracks, &param)?;
    let at = position_param(e, "automation.set_point", p, "at")?.unwrap_or(e.session().edit.selection.start).max(0);
    let from = position_param(e, "automation.set_point", p, "from")?;
    let v = p.get("value").and_then(Value::as_f64).filter(|v| v.is_finite()).ok_or_else(|| bad("automation.set_point", "`value` required"))? as f32;
    let s = e.session_mut();
    for t in &tracks {
        if let Some(tr) = s.track_mut(*t) {
            let lane = tr.lane_mut(&param);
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
    let tracks = tracks_required(e, "automation.write_range", p)?;
    let param = lane_param(p, "automation.write_range")?;
    check_plugin_lane(e, "automation.write_range", &tracks, &param)?;
    validate_automation_target(e, "automation.write_range", &tracks, &param)?;
    let r = range_param(e, "automation.write_range", p)?;
    let v = p.get("value").and_then(Value::as_f64).filter(|v| v.is_finite()).ok_or_else(|| bad("automation.write_range", "`value` required"))? as f32;
    let s = e.session_mut();
    for t in &tracks {
        if let Some(tr) = s.track_mut(*t) {
            let def = current_value(tr, &param);
            tr.lane_mut(&param).write_range(r.start, r.end, v, def);
        }
    }
    Ok(json!({}))
}

/// The static (non-automated) value of a parameter on a track.
pub(crate) fn current_value(tr: &soundcraft_model::Track, param: &AutoParam) -> f32 {
    match param {
        AutoParam::Volume => tr.mixer.volume_db,
        AutoParam::Pan(i) => tr.mixer.pan.get(usize::from(*i)).copied().unwrap_or(0.0),
        AutoParam::Mute => f32::from(u8::from(tr.mixer.mute)),
        AutoParam::SendLevel(i) => tr.mixer.sends.get(usize::from(*i)).and_then(Option::as_ref).map_or(-144.0, |s| s.level_db),
        AutoParam::SendPan(i) => tr.mixer.sends.get(usize::from(*i)).and_then(Option::as_ref).map_or(0.0, |s| s.pan),
        AutoParam::SendMute(i) => tr.mixer.sends.get(usize::from(*i)).and_then(Option::as_ref).map_or(0.0, |s| f32::from(u8::from(s.mute))),
        AutoParam::Plugin { slot, param } => {
            tr.mixer.inserts.get(usize::from(*slot)).and_then(Option::as_ref).and_then(|i| i.params.get(param).copied()).unwrap_or(0.0)
        }
    }
}

fn clear_lane(e: &mut Engine, p: &Value) -> Result<Value> {
    let tracks = tracks_required(e, "automation.clear", p)?;
    let param = if str_param(p, "param").is_some() { Some(lane_param(p, "automation.clear")?) } else { None };
    let r = range_param(e, "automation.clear", p)?;
    let (a, b) = if r.is_empty() { (i64::MIN, i64::MAX) } else { (r.start, r.end) };
    let s = e.session_mut();
    let mut n = 0;
    for t in &tracks {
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

fn write_current(e: &mut Engine, p: &Value, all: bool) -> Result<Value> {
    let tracks = tracks_required(e, "automation.write_to_current", p)?;
    let r = range_param(e, "automation.write_to_current", p)?;
    if !all {
        // The lane written is the one in each track's view, which can name a parameter the plug-in
        // in that slot has since stopped offering for automation.
        for t in &tracks {
            let Some(tr) = e.session().track(*t) else { continue };
            let param = AutoParam::parse(&tr.view).unwrap_or(AutoParam::Volume);
            validate_automation_target(e, "automation.write_to_current", &[*t], &param)?;
        }
    }
    let s = e.session_mut();
    for t in &tracks {
        if let Some(tr) = s.track_mut(*t) {
            let params: Vec<AutoParam> = if all {
                let mut v = vec![AutoParam::Volume, AutoParam::Pan(0), AutoParam::Mute];
                v.extend(tr.automation.iter().map(|l| l.param.clone()));
                v.sort();
                v.dedup();
                v
            } else {
                vec![AutoParam::parse(&tr.view).unwrap_or(AutoParam::Volume)]
            };
            for param in params {
                let v = current_value(tr, &param);
                tr.lane_mut(&param).write_range(r.start, r.end, v, v);
            }
        }
    }
    Ok(json!({}))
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

/// Fold the volume `lane` into the gain envelope of clip `c` over the selection `r`.
fn bake_volume_into_clip(c: &mut soundcraft_model::Clip, lane: &soundcraft_model::AutomationLane, base: f32, r: soundcraft_time::Range) {
    let delta = |at: i64| lane.value_at(at, base) - base;
    let sel0 = r.start.max(c.start);
    let sel1 = r.end.min(c.end());
    if sel1 <= sel0 {
        return;
    }
    let rel = |at: i64| at - c.start;
    let old_env = std::mem::take(&mut c.gain_env);
    let env = EnvLookup::new(&old_env);
    let env_db = |at: i64| env.db(at);
    let rel0 = rel(sel0);
    let rel1 = rel(sel1);
    // Later writes win, so the selection anchors replace any point they land on.
    let mut pts: Vec<(i64, f32)> = old_env.iter().copied().filter(|&(at, _)| at < rel0.saturating_sub(1) || (sel1 < c.end() && at > rel1)).collect();
    if rel0 > 0 {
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
    if sel1 < c.end() {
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

/// Clear the volume lane over `r` when the clips all sit inside it, else hold the fader there.
fn reset_volume_lane(tr: &mut soundcraft_model::Track, lane: &soundcraft_model::AutomationLane, base: f32, r: soundcraft_time::Range) {
    // Clearing the lane is only safe when no audio plays outside the selection; otherwise the
    // held edge values outside would fall back to the fader level.
    let clips_inside = tr.clips().iter().all(|c| c.start >= r.start && c.end() <= r.end);
    let covers_all = clips_inside && lane.points.iter().all(|pt| pt.at >= r.start && pt.at < r.end);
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

fn vol_to_clip_gain(e: &mut Engine, p: &Value) -> Result<Value> {
    let tracks = tracks_required(e, "automation.volume_to_clip_gain", p)?;
    let r = range_param(e, "automation.volume_to_clip_gain", p)?;
    let s = e.session_mut();
    for t in &tracks {
        let Some(tr) = s.track_mut(*t) else { continue };
        let Some(lane) = tr.lane(&AutoParam::Volume).cloned().filter(|l| !l.points.is_empty()) else { continue };
        let base = tr.mixer.volume_db;
        if let Some(pl) = tr.playlist_mut() {
            for c in pl.clips.iter_mut().filter(|c| c.range().overlaps(&r)) {
                bake_volume_into_clip(c, &lane, base, r);
            }
        }
        reset_volume_lane(tr, &lane, base, r);
    }
    Ok(json!({}))
}

fn clip_gain_to_vol(e: &mut Engine, p: &Value) -> Result<Value> {
    let tracks = tracks_required(e, "automation.clip_gain_to_volume", p)?;
    let r = range_param(e, "automation.clip_gain_to_volume", p)?;
    let s = e.session_mut();
    for t in &tracks {
        let Some(tr) = s.track_mut(*t) else { continue };
        let base = tr.mixer.volume_db;
        // An existing lane overrides the fader, so the clip gain rides on top of the lane value.
        let old = tr.lane(&AutoParam::Volume).cloned();
        let level = |at: i64| old.as_ref().map_or(base, |l| l.value_at(at, base));
        let mut pins = Vec::new();
        let mut pts = Vec::new();
        if let Some(pl) = tr.playlist_mut() {
            for c in pl.clips.iter_mut().filter(|c| c.range().overlaps(&r)) {
                // Pin the unchanged level just outside the clip so the neighbouring segments keep their shape.
                if c.start > 0 {
                    pins.push((c.start - 1, level(c.start - 1)));
                }
                pins.push((c.end(), level(c.end())));
                // The clip edges always get a point, so the envelope's first and last values hold out to them.
                let mut ats = vec![c.start, c.end() - 1];
                ats.extend(c.gain_env.iter().map(|&(o, _)| c.start + o).filter(|&at| at > c.start && at < c.end() - 1));
                // The lane's own points inside the clip carry the clip gain too.
                if let Some(l) = &old {
                    ats.extend(l.points.iter().map(|pt| pt.at).filter(|&at| at > c.start && at < c.end() - 1));
                }
                let env = EnvLookup::new(&c.gain_env);
                for at in ats {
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
    }
    Ok(json!({}))
}

fn copy_to_send(e: &mut Engine, p: &Value) -> Result<Value> {
    let tracks = tracks_required(e, "automation.copy_to_send", p)?;
    // No `send` means Send A (the menu item passes none); a given one must be valid.
    let slot = match p.get("send") {
        None | Some(Value::Null) => 0,
        Some(_) => slot_of(p, "send", SEND_SLOTS).ok_or_else(|| {
            bad("automation.copy_to_send", format!("`send` must be 0..{} or a..{}", SEND_SLOTS - 1, (b'a' + SEND_SLOTS as u8 - 1) as char))
        })?,
    } as u8;
    let s = e.session_mut();
    for t in &tracks {
        if let Some(tr) = s.track_mut(*t) {
            let pts = tr.lane(&AutoParam::Volume).map(|l| l.points.clone()).unwrap_or_default();
            let v = tr.mixer.volume_db;
            let lane = tr.lane_mut(&AutoParam::SendLevel(slot));
            if pts.is_empty() {
                lane.set_point(0, v);
            }
            for pt in pts {
                lane.set_point(pt.at, pt.value);
            }
        }
    }
    Ok(json!({}))
}

mod send_transfer;

#[cfg(test)]
mod tests;
