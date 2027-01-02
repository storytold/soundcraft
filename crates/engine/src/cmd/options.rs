//! Options menu toggles and Setup › Session settings.
use super::{CommandSpec, always, bad, sample_amount_param, str_param};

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
        cmd!(noundo "options.loop_record", "Loop Record", ["Options"], Some("Alt+L"), "{value?: bool} — one Record mode at a time: on turns the others off", always, |e, p| record_mode(e, p, "loop")),
        cmd!(noundo "options.quickpunch", "Punch Recording", ["Options"], Some("Cmd+Shift+P"), "{value?: bool} — punch audio in and out during playback; one Record mode at a time: on turns the others off", always, |e, p| record_mode(e, p, "quickpunch")),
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
        cmd!(noundo "options.destructive_record", "Destructive Record", ["Options"], None, "{value?: bool} — one Record mode at a time: on turns the others off", always, |e, p| record_mode(e, p, "destructive")),
        cmd!(noundo "options.trackpunch", "TrackPunch", ["Options"], Some("Cmd+Shift+T"), "{value?: bool} — one Record mode at a time: on turns the others off", always, |e, p| record_mode(e, p, "trackpunch")),
        cmd!(noundo "options.scrolling", "Edit Window Scrolling", ["Options", "Edit Window Scrolling"], None, "{mode: none|after_playback|page|continuous|center}", always, |e, p| {
            let m = str_param(p, "mode").filter(|m| ["none", "after_playback", "page", "continuous", "center"].contains(m)).ok_or_else(|| bad("options.scrolling", "unknown mode"))?.to_string();
            e.session_mut().edit.scrolling = m.clone();
            Ok(json!({"mode": m}))
        }),
        cmd!(noundo "options.solo_mode", "Solo Mode", ["Options", "Solo Mode"], None, "{mode?: sip|afl|pfl, xor?: bool} — what is left out keeps its value; AFL and PFL need an AFL/PFL path (setup.afl_pfl_path); switching to PFL clears every solo first, switching to SIP or AFL keeps them; Momentary is not available. Returns mode (stored), effective (in effect) and cleared (the tracks a switch to PFL unsoloed)", always, solo_mode),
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

/// Solo Mode: Solo In Place, AFL or PFL, with Latch (`xor: false`) or X-OR. Each call changes only
/// what it names. AFL and PFL are heard on the AFL/PFL path, so they need one; switching to PFL
/// clears every solo first, so a pre-fader signal doesn't come up much louder than the mix.
/// Momentary needs a held Solo key, so it is refused rather than stored as if it worked.
pub(super) fn solo_mode(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "options.solo_mode";
    let mode = match str_param(p, "mode") {
        None => None,
        Some("sip") => Some("sip"),
        Some(m @ ("afl" | "pfl")) if soundcraft_mix::afl_pfl_path_index(e.session()).is_none() => {
            return Err(bad(id, format!("the `{m}` solo mode needs an AFL/PFL path: choose an AFL/PFL Path in Setup › I/O first")));
        }
        Some(m @ ("afl" | "pfl")) => Some(m),
        Some("momentary") => return Err(bad(id, "the `momentary` solo mode isn't available yet: solos are heard in place (sip)")),
        Some(m) => return Err(bad(id, format!("unknown solo mode `{m}`"))),
    };
    let before = soundcraft_mix::listen_mode(e.session());
    let stored = e.session().edit.solo_mode.clone();
    let xor = p.get("xor").and_then(Value::as_bool).unwrap_or(stored.contains("xor"));
    let mode = mode.unwrap_or_else(|| stored.split('+').next().filter(|m| ["afl", "pfl"].contains(m)).unwrap_or("sip"));
    let to = if xor { format!("{mode}+xor") } else { mode.to_string() };
    // Into PFL only with a path: without one, SIP stays in effect and the solos with it.
    let has_path = soundcraft_mix::afl_pfl_path_index(e.session()).is_some();
    let to_pfl = mode == "pfl" && has_path && before != Some(soundcraft_mix::ListenMode::Pfl);
    let cleared: Vec<u64> = if to_pfl { e.session().tracks.iter().filter(|t| t.mixer.solo).map(|t| t.id.0).collect() } else { Vec::new() };
    if to != stored || !cleared.is_empty() {
        let s = e.session_mut();
        s.edit.solo_mode = to;
        for t in s.tracks.iter_mut().filter(|t| cleared.contains(&t.id.0)) {
            t.mixer.solo = false;
        }
    }
    let s = e.session();
    let mut out = json!({"mode": s.edit.solo_mode, "effective": super::afl_pfl::effective_mode(s), "cleared": cleared});
    if soundcraft_mix::stored_listen_mode(s).is_some() && soundcraft_mix::listen_mode(s).is_none() {
        out["note"] = json!("AFL and PFL need an AFL/PFL path: solos are heard in place until one is chosen");
    }
    Ok(out)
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
/// and Destructive Record an audio punch is a record range set before recording.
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
/// DestructivePunch. Only one Record mode is on at a time, and with none chosen the mode is Normal:
/// turning a mode on turns the others off; turning it off (the same item again, or
/// `{value: false}`) clears that mode only and leaves Normal when it was the one on.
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

    /// Solo Mode holds two choices: the mode and Latch or X-OR. Each call changes what it names and
    /// keeps the other; Momentary and unknown modes are refused, not stored.
    #[test]
    fn solo_mode_keeps_the_other_choice_and_refuses_what_it_lacks() {
        let mut e = Engine::default();
        let mode = |e: &Engine| e.session().edit.solo_mode.clone();
        assert_eq!(e.execute("options.solo_mode", &json!({"xor": true})).unwrap()["mode"], "sip+xor");
        assert_eq!(e.execute("options.solo_mode", &json!({"mode": "sip"})).unwrap()["mode"], "sip+xor", "the mode alone keeps X-OR");
        for refused in ["afl", "pfl", "momentary", "nonsense"] {
            assert!(e.execute("options.solo_mode", &json!({"mode": refused})).is_err(), "{refused}");
            assert_eq!(mode(&e), "sip+xor", "{refused}: nothing stored");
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

    /// Only one Record mode is on at a time: choosing a mode turns the one before it off, from the
    /// menu, the Transport and the CLI alike.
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

    /// Audio punches in during playback in the three manual punch modes only; the other modes set
    /// up a punch as a record range before recording.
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

    /// A `value` that is not a boolean changes nothing for DestructivePunch, as it does for the Options
    /// toggles of `toggle_flag`: only a missing one toggles.
    #[test]
    fn destructive_punch_refuses_a_value_that_is_not_a_boolean() {
        let mut e = Engine::default();
        e.execute("options.loop_record", &json!({"value": true})).unwrap();
        for value in [json!("false"), json!(0), json!(null), json!("true")] {
            assert!(e.execute("options.destructive_punch", &json!({"value": value})).is_err(), "{value}");
            assert_eq!(record_mode_name(&e.session().edit), "loop", "{value}: the Record mode is as it was");
            assert!(!e.session().edit.flag(DESTRUCTIVE_PUNCH), "{value}");
        }
        assert_eq!(e.execute("options.destructive_punch", &json!({})).unwrap()["record_mode"], "destructive_punch");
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
