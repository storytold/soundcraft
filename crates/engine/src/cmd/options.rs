//! Options menu toggles and Setup › Session settings.
use super::{CommandSpec, always, bad, position_param, str_param};

use crate::{Engine, Result, cmd};
use serde_json::{Value, json};
use soundcraft_model::BitDepthSetting;
use soundcraft_time::FrameRate;

macro_rules! toggle {
    ($id:literal, $label:literal, [$($m:literal),*], $sc:expr, $field:ident) => {
        cmd!(noundo $id, $label, [$($m),*], $sc, "{value?: bool}", always, |e, p| {
            let s = e.session_mut();
            s.edit.$field = p.get("value").and_then(Value::as_bool).unwrap_or(!s.edit.$field);
            Ok(json!({"value": s.edit.$field}))
        })
    };
}

/// A switch that is on until its flag says off, for what sessions did before they had it.
macro_rules! inverse {
    ($id:literal, $label:literal, $sc:expr, $flag:expr) => {
        cmd!(noundo $id, $label, ["Options"], $sc, "{value?: bool}: on in a new session", always, |e, p| {
            let s = e.session_mut();
            let on = p.get("value").and_then(Value::as_bool).unwrap_or(s.edit.flag($flag));
            s.edit.set_flag($flag, !on);
            Ok(json!({"value": on}))
        })
    };
}

/// The flag that takes QuickPunch away: Record during playback then does not punch in.
pub const NO_QUICK_PUNCH: &str = "options.no_quick_punch";

/// What the `flags` and `values` keys of settings that `setup.reset_edit_state` resets start with. A
/// key not listed is kept: losing content has no undo, a setting left as it was can be changed.
const EDIT_SETTINGS: &[&str] = &[
    "edit.",
    "edit_view.",
    "view.",
    "expanded_send.",
    "options.",
    "waveform.",
    "click.",
    "midi.filter.",
    "midi.input_quantize",
    "midi.editor_",
    "midi_editor.reference.",
];

pub fn specs() -> Vec<CommandSpec> {
    vec![
        toggle!("options.loop_record", "Loop Record", ["Options"], Some("Alt+L"), loop_record),
        inverse!("options.quickpunch", "Punch Recording", Some("Cmd+Shift+P"), NO_QUICK_PUNCH),
        inverse!("options.midi_thru", "MIDI Thru", None, soundcraft_mix::NO_MIDI_THRU),
        toggle!("options.pre_post_roll", "Pre/Post-Roll", ["Options"], Some("Cmd+K"), pre_post_roll),
        toggle!("options.loop_playback", "Loop Playback", ["Options"], Some("Cmd+Shift+L"), loop_playback),
        toggle!("options.link_timeline_edit", "Link Timeline and Edit Selection", ["Options"], Some("Shift+/"), link_timeline_edit),
        toggle!("options.link_track_edit", "Link Track and Edit Selection", ["Options"], None, link_track_edit),
        toggle!("options.insertion_follows_playback", "Insertion Follows Playback", ["Options"], Some("Ctrl+N"), insertion_follows_playback),
        toggle!("options.tab_to_transient", "Tab to Transient", ["Options"], Some("Cmd+Alt+Tab"), tab_to_transient),
        toggle!("options.mirrored_midi", "Mirrored MIDI Editing", ["Options"], None, mirrored_midi),
        toggle!("options.automation_follows_edit", "Automation Follows Edit", ["Options"], None, automation_follows_edit),
        toggle!("options.markers_follow_edit", "Markers Follow Edit", ["Options"], None, markers_follow_edit),
        toggle!("options.layered_editing", "Layered Editing", ["Options"], None, layered_editing),
        toggle!("options.click", "Click", ["Options"], None, click),
        toggle!("options.countoff", "Count Off", [], None, countoff),
        toggle!("options.midi_merge", "MIDI Merge", [], None, midi_merge),
        toggle!("options.pre_fader_metering", "Pre-Fader Metering", ["Options"], None, pre_fader_metering),
        toggle!("options.delay_compensation", "Delay Compensation", ["Options"], None, delay_compensation),
        cmd!(noundo "options.trackpunch", "TrackPunch", ["Options"], None, "{value?: bool}", always, |e, p| record_mode(e, p, "trackpunch")),
        cmd!(noundo "options.scrolling", "Edit Window Scrolling", ["Options", "Edit Window Scrolling"], None, "{mode: none|after_playback|page|continuous|center}", always, |e, p| {
            let m = str_param(p, "mode").filter(|m| ["none", "after_playback", "page", "continuous", "center"].contains(m)).ok_or_else(|| bad("options.scrolling", "unknown mode"))?.to_string();
            e.session_mut().edit.scrolling = m.clone();
            Ok(json!({"mode": m}))
        }),
        cmd!(noundo "options.solo_mode", "Solo Mode", ["Options", "Solo Mode"], None, "{mode?: sip|afl|pfl, xor?: bool, momentary?: bool, level_db?: -60..12} — where a solo is heard: in place (sip: it mutes the others), or alone past the master faders, after the track's fader (afl) or before it (pfl); xor: a solo clears the others; momentary: a Solo button solos while held; level_db: how loud afl and pfl are. What is left out keeps its value", always, solo_mode),
        cmd!(noundo "options.keyboard_focus", "Keyboard Focus", [], None, "{focus?: commands|clips|groups|none} — toggles Commands Keyboard Focus when omitted", always, |e, p| {
            let s = e.session_mut();
            let f = match str_param(p, "focus") {
                Some(f @ ("commands" | "clips" | "groups" | "none")) => f.to_string(),
                Some(other) => return Err(bad("options.keyboard_focus", format!("unknown focus `{other}`"))),
                None => if s.edit.keyboard_focus == "commands" { "none".into() } else { "commands".into() },
            };
            s.edit.keyboard_focus = f.clone();
            Ok(json!({"focus": f}))
        }),
        cmd!(noundo "options.pre_roll", "Pre-Roll Amount", [], None, "{length: samples|{seconds}}", always, |e, p| {
            let v = position_param(e, "options.pre_roll", p, "length")?.unwrap_or(0).max(0);
            e.session_mut().edit.pre_roll = v;
            Ok(json!({"pre_roll": v}))
        }),
        cmd!(noundo "options.post_roll", "Post-Roll Amount", [], None, "{length}", always, |e, p| {
            let v = position_param(e, "options.post_roll", p, "length")?.unwrap_or(0).max(0);
            e.session_mut().edit.post_roll = v;
            Ok(json!({"post_roll": v}))
        }),
        cmd!(
            "setup.session",
            "Session",
            ["Setup"],
            Some("Cmd+2"),
            "{frame_rate?: '29.97 Drop'…, bit_depth?: 16|24|32f, timecode_start?: position, name?}",
            always,
            session_setup
        ),
        cmd!(noundo "setup.preferences", "Preferences...", ["Setup"], None, "{}", always, |e, _| Ok(json!({"edit": e.session().edit.clone()}))),
        cmd!(noundo "setup.reset_edit_state", "Reset Edit Settings", [], None, "{}", always, |e, _| {
            let s = e.session_mut();
            // `flags` and `values` also hold the session's content: clip effects, track offsets, the
            // song start, what "no input" means, a group suspension and the groups it will bring back.
            // Only the settings in them are reset.
            let setting = |key: &str| EDIT_SETTINGS.iter().any(|p| key.starts_with(p));
            let old = std::mem::take(&mut s.edit);
            s.edit.selection = old.selection;
            s.edit.selected_tracks = old.selected_tracks;
            s.edit.flags.extend(old.flags.into_iter().filter(|key| !setting(key)));
            s.edit.values.extend(old.values.into_iter().filter(|(key, _)| !setting(key)));
            Ok(json!({}))
        }),
    ]
}

/// Solo Mode: where a solo is heard (in place, or alone after or before the fader) and what a click on a Solo button does to
/// the other solos: Latch keeps them, X-OR clears them, Momentary solos only while the button is held. Each call changes only
/// what it names.
fn solo_mode(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "options.solo_mode";
    let now = e.session().edit.solo_mode.clone();
    let mode = match str_param(p, "mode") {
        Some(m @ ("sip" | "afl" | "pfl")) => m.to_owned(),
        Some(m) => return Err(bad(id, format!("unknown solo mode `{m}`"))),
        None => now.split('+').next().filter(|m| matches!(*m, "afl" | "pfl")).unwrap_or("sip").to_owned(),
    };
    let level = match p.get("level_db").filter(|v| !v.is_null()) {
        Some(v) => Some(v.as_f64().filter(|v| (-60.0..=12.0).contains(v)).ok_or_else(|| bad(id, "`level_db` goes from -60 to 12"))?),
        None => None,
    };
    let given = |key: &str| p.get(key).and_then(Value::as_bool);
    let click = match (given("xor"), given("momentary")) {
        (_, Some(true)) => "+momentary",
        (Some(true), _) => "+xor",
        (None, None) if now.contains("+momentary") => "+momentary",
        (None, None) if now.contains("+xor") => "+xor",
        _ => "",
    };
    let s = e.session_mut();
    s.edit.solo_mode = format!("{mode}{click}");
    if let Some(level) = level {
        s.edit.values.insert(soundcraft_mix::LISTEN_LEVEL.into(), level);
    }
    Ok(json!({"mode": s.edit.solo_mode, "level_db": s.edit.value(soundcraft_mix::LISTEN_LEVEL, 0.0)}))
}

fn record_mode(e: &mut Engine, p: &Value, mode: &str) -> Result<Value> {
    let s = e.session_mut();
    let on = p.get("value").and_then(Value::as_bool).unwrap_or(s.edit.record_mode != mode);
    s.edit.record_mode = if on { mode.to_string() } else { "normal".into() };
    Ok(json!({"record_mode": s.edit.record_mode}))
}

fn session_setup(e: &mut Engine, p: &Value) -> Result<Value> {
    let fr = match str_param(p, "frame_rate") {
        Some(f) => {
            Some(FrameRate::ALL.into_iter().find(|r| r.label().eq_ignore_ascii_case(f)).ok_or_else(|| bad("setup.session", "unknown frame rate"))?)
        }
        None => None,
    };
    let bd = match p.get("bit_depth").map(|v| v.to_string().trim_matches('"').to_ascii_lowercase()) {
        Some(b) if b == "16" => Some(BitDepthSetting::Int16),
        Some(b) if b == "24" => Some(BitDepthSetting::Int24),
        Some(b) if b.starts_with("32") => Some(BitDepthSetting::Float32),
        Some(_) => return Err(bad("setup.session", "bit_depth must be 16, 24 or 32f")),
        None => None,
    };
    let tc = position_param(e, "setup.session", p, "timecode_start")?;
    let s = e.session_mut();
    if let Some(f) = fr {
        s.frame_rate = f;
    }
    if let Some(b) = bd {
        s.bit_depth = b;
    }
    if let Some(t) = tc {
        s.timecode_start = t;
    }
    if let Some(n) = p.get("name").and_then(Value::as_str) {
        s.name = n.to_string();
    }
    Ok(json!({"frame_rate": s.frame_rate.label(), "bit_depth": s.bit_depth, "sample_rate": s.sample_rate.hz()}))
}

#[cfg(test)]
mod tests {
    use crate::Engine;
    use serde_json::json;

    /// Solo Mode holds two choices: where a solo is heard, and Latch, X-OR or Momentary. Each call changes what it names.
    #[test]
    fn solo_mode_keeps_the_other_choice() {
        let mut e = Engine::default();
        for (params, mode) in [
            (json!({"xor": true}), "sip+xor"),
            (json!({"mode": "pfl"}), "pfl+xor"),
            (json!({"momentary": true}), "pfl+momentary"),
            (json!({"mode": "afl"}), "afl+momentary"),
            (json!({"xor": true}), "afl+xor"),
            (json!({"xor": false}), "afl"),
            (json!({"mode": "sip"}), "sip"),
        ] {
            assert_eq!(e.execute("options.solo_mode", &params).unwrap()["mode"], mode, "{params}");
        }
        assert!(e.execute("options.solo_mode", &json!({"mode": "nonsense"})).is_err());
        assert!(e.execute("options.solo_mode", &json!({"mode": "pfl", "level_db": 40})).is_err());
        assert_eq!(e.session().edit.solo_mode, "sip", "a refused call changes nothing");
        assert_eq!(e.execute("options.solo_mode", &json!({"level_db": -12})).unwrap()["level_db"], -12.0);
    }
}
