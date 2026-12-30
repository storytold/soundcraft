//! Options menu toggles and Setup › Session settings.
use super::{CommandSpec, always, bad, sample_amount_param, str_param};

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
        toggle!("options.quickpunch", "Punch Recording", ["Options"], Some("Cmd+Shift+P"), quickpunch),
        toggle!("options.pre_post_roll", "Pre/Post-Roll", ["Options"], Some("Cmd+K"), pre_post_roll),
        toggle!("options.loop_playback", "Loop Playback", ["Options"], Some("Cmd+Shift+L"), loop_playback),
        toggle!("options.link_timeline_edit", "Link Timeline and Edit Selection", ["Options"], Some("Shift+/"), link_timeline_edit),
        toggle!("options.link_track_edit", "Link Track and Edit Selection", ["Options"], None, link_track_edit),
        toggle!("options.insertion_follows_playback", "Insertion Follows Playback", ["Options"], Some("Ctrl+N"), insertion_follows_playback),
        toggle!("options.tab_to_transient", "Tab to Transient", ["Options"], Some("Cmd+Alt+Tab"), tab_to_transient),
        toggle!("options.mirrored_midi", "Mirrored MIDI Editing", ["Options"], None, mirrored_midi),
        toggle!("options.automation_follows_edit", "Automation Follows Edit", ["Options"], None, automation_follows_edit),
        cmd!(
            noundo "options.markers_follow_edit",
            "Markers Follow Edit",
            ["Options"],
            None,
            "{value?: bool} — stores the option, kept with the session. Edits don't move markers yet: it changes nothing else",
            always,
            |e, p| {
                let s = e.session_mut();
                let on = p.get("value").and_then(Value::as_bool).unwrap_or(!s.edit.markers_follow_edit);
                s.edit.markers_follow_edit = on;
                Ok(json!({"value": on, "implemented": false, "note": "edits don't move markers yet: the option is stored but changes nothing else"}))
            }
        ),
        toggle!("options.layered_editing", "Layered Editing", ["Options"], None, layered_editing),
        toggle!("options.click", "Click", ["Options"], None, click),
        cmd!(noundo "options.countoff", "Count Off", [], None, "{value?: bool} — turning it on turns Wait for Note off", always, countoff),
        cmd!(noundo "options.wait_for_note", "Wait for Note", [], None, "{value?: bool} — a record pass from stop starts with the first MIDI event; turning it on turns Count Off off", always, wait_for_note),
        toggle!("options.midi_merge", "MIDI Merge", [], None, midi_merge),
        toggle!("options.pre_fader_metering", "Pre-Fader Metering", ["Options"], None, pre_fader_metering),
        toggle!("options.delay_compensation", "Delay Compensation", ["Options"], None, delay_compensation),
        cmd!(noundo "options.destructive_record", "Destructive Record", ["Options"], None, "{value?: bool}", always, |e, p| record_mode(e, p, "destructive")),
        cmd!(noundo "options.trackpunch", "TrackPunch", ["Options"], Some("Cmd+Shift+T"), "{value?: bool}", always, |e, p| record_mode(e, p, "trackpunch")),
        cmd!(noundo "options.scrolling", "Edit Window Scrolling", ["Options", "Edit Window Scrolling"], None, "{mode: none|after_playback|page|continuous|center}", always, |e, p| {
            let m = str_param(p, "mode").filter(|m| ["none", "after_playback", "page", "continuous", "center"].contains(m)).ok_or_else(|| bad("options.scrolling", "unknown mode"))?.to_string();
            e.session_mut().edit.scrolling = m.clone();
            Ok(json!({"mode": m}))
        }),
        cmd!(noundo "options.solo_mode", "Solo Mode", ["Options", "Solo Mode"], None, "{mode?: sip, xor?: bool} — what is left out keeps its value; AFL, PFL and Momentary are not available", always, solo_mode),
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
            let v = sample_amount_param(e, "options.pre_roll", p, "length")?.unwrap_or(0).max(0);
            e.session_mut().edit.pre_roll = v;
            Ok(json!({"pre_roll": v}))
        }),
        cmd!(noundo "options.post_roll", "Post-Roll Amount", [], None, "{length}", always, |e, p| {
            let v = sample_amount_param(e, "options.post_roll", p, "length")?.unwrap_or(0).max(0);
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
        cmd!(noundo "setup.preferences", "Settings...", ["Setup"], if cfg!(target_os = "macos") { Some("Cmd+,") } else { None }, "{}", always, |e, _| Ok(json!({"edit": e.session().edit.clone()}))),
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

/// The session flag of Wait for Note: a record pass from stop waits for the first MIDI event a
/// record-enabled MIDI or instrument track listens to, and starts with it at the start point.
pub const WAIT_FOR_NOTE: &str = "options.wait_for_note";

/// Count Off and Wait for Note cannot both be on: turning one on turns the other off, since a
/// pass that starts with the player's first note has no count-in to wait for.
fn countoff(e: &mut Engine, p: &Value) -> Result<Value> {
    let s = e.session_mut();
    s.edit.countoff = p.get("value").and_then(Value::as_bool).unwrap_or(!s.edit.countoff);
    if s.edit.countoff {
        s.edit.set_flag(WAIT_FOR_NOTE, false);
    }
    Ok(json!({"value": s.edit.countoff}))
}

fn wait_for_note(e: &mut Engine, p: &Value) -> Result<Value> {
    let s = e.session_mut();
    let on = p.get("value").and_then(Value::as_bool).unwrap_or(!s.edit.flag(WAIT_FOR_NOTE));
    s.edit.set_flag(WAIT_FOR_NOTE, on);
    if on {
        s.edit.countoff = false;
    }
    Ok(json!({"value": on}))
}

/// Solo Mode: Solo In Place, the only mode there is, with Latch (`xor: false`) or X-OR. Each call
/// changes only what it names. AFL and PFL need a listen path the mixer doesn't have, and Momentary
/// a held Solo key, so they are refused rather than stored as if they worked.
fn solo_mode(e: &mut Engine, p: &Value) -> Result<Value> {
    if let Some(m) = str_param(p, "mode").filter(|m| *m != "sip") {
        return Err(match m {
            "afl" | "pfl" | "momentary" => {
                bad("options.solo_mode", format!("the `{m}` solo mode isn't available yet: solos are heard in place (sip)"))
            }
            _ => bad("options.solo_mode", format!("unknown solo mode `{m}`")),
        });
    }
    let s = e.session_mut();
    let xor = p.get("xor").and_then(Value::as_bool).unwrap_or(s.edit.solo_mode.contains("xor"));
    s.edit.solo_mode = if xor { "sip+xor".into() } else { "sip".into() };
    Ok(json!({"mode": s.edit.solo_mode}))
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
    let tc = sample_amount_param(e, "setup.session", p, "timecode_start")?;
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
    use super::WAIT_FOR_NOTE;
    use crate::Engine;
    use serde_json::json;

    /// Solo Mode holds two choices: the mode (only Solo In Place exists) and Latch or X-OR. Each
    /// call changes what it names and keeps the other; AFL and PFL are refused, not stored.
    #[test]
    fn solo_mode_keeps_the_other_choice_and_refuses_listen_modes() {
        let mut e = Engine::default();
        let mode = |e: &Engine| e.session().edit.solo_mode.clone();
        assert_eq!(e.execute("options.solo_mode", &json!({"xor": true})).unwrap()["mode"], "sip+xor");
        assert_eq!(e.execute("options.solo_mode", &json!({"mode": "sip"})).unwrap()["mode"], "sip+xor", "the mode alone keeps X-OR");
        for listen in ["afl", "pfl", "momentary", "nonsense"] {
            assert!(e.execute("options.solo_mode", &json!({"mode": listen})).is_err(), "{listen}");
            assert_eq!(mode(&e), "sip+xor", "{listen}: nothing stored");
        }
        assert_eq!(e.execute("options.solo_mode", &json!({"xor": false})).unwrap()["mode"], "sip");
        assert_eq!(e.execute("options.solo_mode", &json!({"mode": "sip", "xor": true})).unwrap()["mode"], "sip+xor");
    }

    /// Count Off and Wait for Note are never both on, whichever is turned on last and by which
    /// command.
    #[test]
    fn wait_for_note_and_count_off_turn_each_other_off() {
        let mut e = Engine::default();
        let both = |e: &Engine| (e.session().edit.countoff, e.session().edit.flag(WAIT_FOR_NOTE));
        e.execute("options.countoff", &json!({"value": true})).unwrap();
        assert_eq!(e.execute("options.wait_for_note", &json!({})).unwrap()["value"], true);
        assert_eq!(both(&e), (false, true));
        e.execute("options.countoff", &json!({})).unwrap();
        assert_eq!(both(&e), (true, false));
        e.execute("options.wait_for_note", &json!({"value": true})).unwrap();
        e.execute("setup.click_countoff", &json!({"countoff": true})).unwrap();
        assert_eq!(both(&e), (true, false));
        // Turning one off leaves the other off.
        e.execute("options.countoff", &json!({"value": false})).unwrap();
        e.execute("options.wait_for_note", &json!({"value": false})).unwrap();
        assert_eq!(both(&e), (false, false));
    }
}
