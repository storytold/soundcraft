//! Options menu toggles and Setup › Session settings.
use super::{CommandSpec, always, bad, bool_or, position_param, str_param};

use crate::{Engine, Result, cmd};
use serde_json::{Value, json};
use soundcraft_model::{BitDepthSetting, EditState};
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

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(noundo "options.loop_record", "Loop Record", ["Options"], Some("Alt+L"), "{value?: bool} — one Record mode at a time: on turns the others off", always, |e, p| record_mode(e, p, "loop")),
        cmd!(noundo "options.quickpunch", "Punch Recording", ["Options"], Some("Cmd+Shift+P"), "{value?: bool} — punch audio in and out during playback; one Record mode at a time: on turns the others off", always, |e, p| record_mode(e, p, "quickpunch")),
        toggle!("options.pre_post_roll", "Pre/Post-Roll", ["Options"], Some("Cmd+K"), pre_post_roll),
        toggle!("options.loop_playback", "Loop Playback", ["Options"], Some("Cmd+Shift+L"), loop_playback),
        toggle!("options.link_timeline_edit", "Link Timeline and Edit Selection", ["Options"], Some("Shift+/"), link_timeline_edit),
        toggle!("options.link_track_edit", "Link Track and Edit Selection", ["Options"], None, link_track_edit),
        toggle!("options.insertion_follows_playback", "Insertion Follows Playback", ["Options"], None, insertion_follows_playback),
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
        cmd!(noundo "options.destructive_record", "Destructive Record", ["Options"], None, "{value?: bool} — one Record mode at a time: on turns the others off", always, |e, p| record_mode(e, p, "destructive")),
        cmd!(noundo "options.trackpunch", "TrackPunch", ["Options"], Some("Cmd+Shift+T"), "{value?: bool} — one Record mode at a time: on turns the others off", always, |e, p| record_mode(e, p, "trackpunch")),
        cmd!(noundo "options.scrolling", "Edit Window Scrolling", ["Options", "Edit Window Scrolling"], None, "{mode: none|after_playback|page|continuous|center}", always, |e, p| {
            let m = str_param(p, "mode").filter(|m| ["none", "after_playback", "page", "continuous", "center"].contains(m)).ok_or_else(|| bad("options.scrolling", "unknown mode"))?.to_string();
            e.session_mut().edit.scrolling = m.clone();
            Ok(json!({"mode": m}))
        }),
        cmd!(noundo "options.solo_mode", "Solo Mode", ["Options", "Solo Mode"], None, "{mode: sip|afl|pfl, latch?: bool, xor?: bool}", always, |e, p| {
            let m = str_param(p, "mode").unwrap_or("sip").to_string();
            let mut v = m.clone();
            if bool_or(p, "xor", false) { v.push_str("+xor") }
            e.session_mut().edit.solo_mode = v.clone();
            Ok(json!({"mode": v}))
        }),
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
            let keep = (s.edit.selection, s.edit.selected_tracks.clone());
            s.edit = EditState::default();
            s.edit.selection = keep.0;
            s.edit.selected_tracks = keep.1;
            Ok(json!({}))
        }),
    ]
}

/// The flag behind Options › DestructivePunch.
const DESTRUCTIVE_PUNCH: &str = "options.destructive_punch";

/// The Record mode in effect: `normal`, `loop`, `quickpunch`, `destructive`, `trackpunch` or
/// `destructive_punch`. The modes are kept in separate stored fields (`loop_record`, `quickpunch`,
/// `record_mode`, the DestructivePunch flag); [`record_mode`] keeps at most one of them on.
pub fn record_mode_name(edit: &EditState) -> &'static str {
    if edit.loop_record {
        "loop"
    } else if edit.quickpunch {
        "quickpunch"
    } else if edit.flag(DESTRUCTIVE_PUNCH) {
        "destructive_punch"
    } else {
        match edit.record_mode.as_str() {
            "destructive" => "destructive",
            "trackpunch" => "trackpunch",
            _ => "normal",
        }
    }
}

/// Whether one of the manual punch modes is on: QuickPunch (Options › Punch Recording), TrackPunch
/// or DestructivePunch. Only these punch audio tracks in and out during playback; in Normal, Loop
/// and Destructive Record an audio punch is a record range set before recording (Reference Guide
/// p.772, 796, 833).
pub fn punches_audio_on_the_fly(edit: &EditState) -> bool {
    edit.quickpunch || edit.record_mode == "trackpunch" || edit.flag(DESTRUCTIVE_PUNCH)
}

/// Whether `mode`'s own stored field is on.
fn mode_on(edit: &EditState, mode: &str) -> bool {
    match mode {
        "loop" => edit.loop_record,
        "quickpunch" => edit.quickpunch,
        "destructive_punch" => edit.flag(DESTRUCTIVE_PUNCH),
        m => edit.record_mode == m,
    }
}

/// Options › Loop Record, Punch Recording (QuickPunch), Destructive Record, TrackPunch and
/// DestructivePunch. Pro Tools has one Record mode at a time, and with none chosen it is in Normal
/// (Reference Guide p.771): turning a mode on turns the others off; turning it off (the same item
/// again, or `{value: false}`) clears that mode only and leaves Normal when it was the one on.
pub(crate) fn record_mode(e: &mut Engine, p: &Value, mode: &str) -> Result<Value> {
    let edit = &mut e.session_mut().edit;
    let on = p.get("value").and_then(Value::as_bool).unwrap_or(!mode_on(edit, mode));
    if on {
        edit.loop_record = mode == "loop";
        edit.quickpunch = mode == "quickpunch";
        edit.set_flag(DESTRUCTIVE_PUNCH, mode == "destructive_punch");
        edit.record_mode = if matches!(mode, "destructive" | "trackpunch") { mode.to_string() } else { "normal".into() };
    } else {
        match mode {
            "loop" => edit.loop_record = false,
            "quickpunch" => edit.quickpunch = false,
            "destructive_punch" => edit.set_flag(DESTRUCTIVE_PUNCH, false),
            m if edit.record_mode == m => edit.record_mode = "normal".into(),
            _ => {}
        }
    }
    Ok(json!({"value": on, "record_mode": record_mode_name(edit)}))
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
mod record_mode_tests {
    use super::*;

    const MODES: [(&str, &str); 5] = [
        ("options.loop_record", "loop"),
        ("options.quickpunch", "quickpunch"),
        ("options.destructive_record", "destructive"),
        ("options.trackpunch", "trackpunch"),
        ("options.destructive_punch", "destructive_punch"),
    ];

    /// Pro Tools has one Record mode at a time (Reference Guide p.771): choosing a mode turns the
    /// one before it off, from the menu, the Transport and the CLI alike.
    #[test]
    fn record_modes_are_exclusive() {
        let mut e = Engine::default();
        assert_eq!(record_mode_name(&e.session().edit), "normal");
        for (id, mode) in MODES {
            for (other, _) in MODES.iter().filter(|(o, _)| *o != id) {
                e.execute(other, &json!({"value": true})).unwrap();
                let r = e.execute(id, &json!({})).unwrap();
                assert_eq!(r["record_mode"], mode, "{id} after {other}");
                let edit = &e.session().edit;
                assert_eq!(record_mode_name(edit), mode, "{id} after {other}");
                let on = [edit.loop_record, edit.quickpunch, edit.record_mode != "normal", edit.flag(DESTRUCTIVE_PUNCH)];
                assert_eq!(on.iter().filter(|o| **o).count(), 1, "{id} after {other}: {on:?}");
            }
            // The same command again turns the mode off: Normal.
            assert_eq!(e.execute(id, &json!({})).unwrap()["record_mode"], "normal", "{id}");
        }
    }

    /// Audio punches in during playback in the three manual punch modes only (Reference Guide p.833).
    #[test]
    fn only_the_punch_modes_punch_audio_on_the_fly() {
        let mut e = Engine::default();
        assert!(!punches_audio_on_the_fly(&e.session().edit), "normal");
        for (id, mode) in MODES {
            e.execute(id, &json!({"value": true})).unwrap();
            let punch = matches!(mode, "quickpunch" | "trackpunch" | "destructive_punch");
            assert_eq!(punches_audio_on_the_fly(&e.session().edit), punch, "{mode}");
        }
    }

    /// `{value: false}` turns off that mode only; it never switches another mode off.
    #[test]
    fn turning_a_mode_off_leaves_the_others_alone() {
        let mut e = Engine::default();
        e.execute("options.loop_record", &json!({"value": true})).unwrap();
        for (id, _) in MODES.iter().filter(|(id, _)| *id != "options.loop_record") {
            assert_eq!(e.execute(id, &json!({"value": false})).unwrap()["record_mode"], "loop", "{id}");
        }
        assert!(e.session().edit.loop_record);
        let r = e.execute("options.quickpunch", &json!({"value": true})).unwrap();
        assert_eq!((r["value"].clone(), r["record_mode"].clone()), (json!(true), json!("quickpunch")));
        assert!(!e.session().edit.loop_record, "QuickPunch turns Loop Record off");
    }
}
