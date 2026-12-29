//! More View menu commands: Edit-window column views, extra rulers, marker displays, clip
//! display options, waveform styles, expanded sends, transport views and other view toggles.
//! Every setting is saved with the session in `edit.flags` (or `edit.rulers` for rulers).
use super::insert_sections::{FURTHER_SECTIONS, INSERT_SECTIONS};
use super::{CommandSpec, always, bad, str_param};

use super::more_util::{exclusive_flag, set_flags, toggle_flag, unused};
use crate::{Engine, EngineError, Result, cmd};
use serde_json::{Value, json};
use soundcraft_model::{EditState, Session};

/// A view toggle: `{value?: bool}` sets it, otherwise it flips. No code reads an `unused` one yet:
/// its help and its reply say so, and the window keeps its menu item disabled (`NOT_IMPLEMENTED`
/// in `crates/ui-egui/src/menus.rs`). Take the word away when its feature lands.
macro_rules! flag {
    (unused $id:literal, $label:literal, [$($m:literal),*], $flag:literal) => {
        cmd!(noundo $id, $label, [$($m),*], None, "{value?: bool} (toggles when omitted) — nothing uses this setting yet: it is only saved with the session", always, |e, p| toggle_flag(e, p, $flag).map(unused))
    };
    ($id:literal, $label:literal, [$($m:literal),*], $flag:literal) => {
        cmd!(noundo $id, $label, [$($m),*], None, "{value?: bool} (toggles when omitted)", always, |e, p| toggle_flag(e, p, $flag))
    };
}

/// The sections that the Transport window can show.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TransportSection {
    Counters,
    MidiControls,
    OutputMeters,
    Expanded,
}

// Distinguish an intentionally empty compact layout from a legacy session with no flags.
const TRANSPORT_CONFIGURED: &str = "transport.visibility_configured";

/// A session whose flag set is empty shows the Counters section without a flag of its own. When one
/// is loaded the flag is stored, so that the open document and its saved copy agree, and showing a
/// section and hiding it again leaves the session unmodified.
pub(crate) fn upgrade_legacy_counters(s: &mut Session) {
    if s.edit.flags.is_empty() {
        s.edit.set_flag(TransportSection::Counters.flag(), true);
    }
}

impl TransportSection {
    fn flag(self) -> &'static str {
        match self {
            Self::Counters => "view.transport.counters",
            Self::MidiControls => "view.transport.midi_controls",
            Self::OutputMeters => "view.transport.output_meters",
            Self::Expanded => "view.transport.expanded",
        }
    }

    fn forced(self, edit: &EditState) -> bool {
        matches!(self, Self::Counters | Self::MidiControls) && edit.flags.contains(Self::Expanded.flag())
    }

    pub fn visible(self, edit: &EditState) -> bool {
        edit.flags.contains(self.flag()) || self.forced(edit) || (self == Self::Counters && edit.flags.is_empty())
    }

    fn available(self, engine: &Engine) -> std::result::Result<(), String> {
        if self.forced(&engine.session().edit) { Err("Expanded Transport keeps this section visible".into()) } else { Ok(()) }
    }

    fn toggle(self, engine: &mut Engine, params: &Value, id: &str) -> Result<Value> {
        // Expanded refuses Counters and MIDI Controls whatever `value` says; the compact choice
        // changes only after Expanded is off. The dispatcher can defer availability checks to the
        // command when a request names targets.
        self.available(engine).map_err(|reason| EngineError::Disabled(id.to_owned(), reason))?;
        let edit = &engine.session().edit;
        let visible = self.visible(edit);
        let on = params.get("value").and_then(Value::as_bool).unwrap_or(!visible);
        // An explicit value is stored even when the implicit counter already shows it, so that
        // another flag turned on later doesn't hide it.
        if on != visible || on != edit.flag(self.flag()) {
            let implicit_counters = edit.flags.is_empty() && self != Self::Counters;
            let edit = &mut engine.session_mut().edit;
            if implicit_counters {
                edit.set_flag(Self::Counters.flag(), true);
            }
            edit.set_flag(self.flag(), on);
            // Only an empty set reads as a legacy session. Marking any other would leave the
            // session modified after a section is shown and hidden again.
            if edit.flags.is_empty() {
                edit.set_flag(TRANSPORT_CONFIGURED, true);
            }
        }
        Ok(json!({"flag": self.flag(), "value": on}))
    }
}

macro_rules! transport_view {
    ($id:literal, $label:literal, $section:ident) => {
        cmd!(
            noundo $id, $label, ["View", "Transport"], None, "{value?: bool} (toggles when omitted); refused for Counters and MIDI Controls while Expanded is on, even with a value",
            |e| TransportSection::$section.available(e),
            |e, p| TransportSection::$section.toggle(e, p, $id)
        )
    };
}

/// A flag nothing draws yet: it is stored, and the result says that's all.
macro_rules! stored_flag {
    ($id:literal, $label:literal, [$($m:literal),*], $flag:literal) => {
        cmd!(noundo $id, $label, [$($m),*], None, "{value?: bool} (toggles when omitted) — stored with the session; nothing shows it yet", always, |e, p| {
            let mut result = toggle_flag(e, p, $flag)?;
            result["implemented"] = json!(false);
            result["note"] = json!("not implemented yet: the setting is stored but changes nothing you see");
            Ok(result)
        })
    };
}

/// A radio item: turns its flag on and the rest of its group off.
macro_rules! radio {
    ($id:literal, $label:literal, [$($m:literal),*], $flag:literal, $group:expr) => {
        cmd!(noundo $id, $label, [$($m),*], None, "{}", always, |e, _| exclusive_flag(e, $flag, $group))
    };
}

/// Edit window column views (View › Edit Window Views) other than the insert sections.
const EDIT_VIEWS: [&str; 12] = [
    "edit_view.comments",
    "edit_view.mic_preamps",
    "edit_view.instruments",
    "edit_view.sends_ae",
    "edit_view.sends_fj",
    "edit_view.io",
    "edit_view.object",
    "edit_view.realtime_properties",
    "edit_view.track_color",
    "edit_view.marker_controls",
    "edit_view.pinned_tracks",
    "edit_view.track_number",
];

/// Every Edit window column view, the insert sections included.
fn edit_views() -> Vec<&'static str> {
    EDIT_VIEWS.into_iter().chain(INSERT_SECTIONS.iter().map(|s| s.edit_flag)).collect()
}

const WAVEFORM_STYLE: &[&str] = &["waveform.peak", "waveform.power"];
const CLIP_TIME: &[&str] = &["view.clip.time.current", "view.clip.time.original", "view.clip.time.user", "view.clip.time.none"];
const SENDS: [&str; 10] = [
    "expanded_send.a",
    "expanded_send.b",
    "expanded_send.c",
    "expanded_send.d",
    "expanded_send.e",
    "expanded_send.f",
    "expanded_send.g",
    "expanded_send.h",
    "expanded_send.i",
    "expanded_send.j",
];

/// Every ruler id, in display order (the first ten are also served by `view.ruler`).
pub const RULERS: [&str; 15] = [
    "bars_beats",
    "min_secs",
    "timecode",
    "timecode2",
    "feet_frames",
    "samples",
    "tempo",
    "meter",
    "key",
    "chords",
    "markers",
    "markers2",
    "markers3",
    "markers4",
    "markers5",
];
const MARKER_RULERS: [&str; 5] = ["markers", "markers2", "markers3", "markers4", "markers5"];

/// The Edit window columns of the insert sections after F-J, as many as the insert slots fill.
fn further_insert_columns() -> impl Iterator<Item = CommandSpec> {
    [
        flag!("view.edit_inserts_ko", "Inserts K-O", ["View", "Edit Window Views"], "edit_view.inserts_ko"),
        flag!("view.edit_inserts_pt", "Inserts P-T", ["View", "Edit Window Views"], "edit_view.inserts_pt"),
        flag!("view.edit_inserts_uy", "Inserts U-Y", ["View", "Edit Window Views"], "edit_view.inserts_uy"),
    ]
    .into_iter()
    .take(FURTHER_SECTIONS)
}

pub fn specs() -> Vec<CommandSpec> {
    let mut specs = vec![
        // Edit Window Views.
        flag!("view.edit_comments", "Comments", ["View", "Edit Window Views"], "edit_view.comments"),
        flag!(unused "view.edit_mic_preamps", "Mic Preamps", ["View", "Edit Window Views"], "edit_view.mic_preamps"),
        flag!("view.edit_instruments", "Instruments", ["View", "Edit Window Views"], "edit_view.instruments"),
        flag!("view.edit_inserts_ae", "Inserts A-E", ["View", "Edit Window Views"], "edit_view.inserts_ae"),
        flag!("view.edit_inserts_fj", "Inserts F-J", ["View", "Edit Window Views"], "edit_view.inserts_fj"),
        flag!("view.edit_sends_ae", "Sends A-E", ["View", "Edit Window Views"], "edit_view.sends_ae"),
        flag!("view.edit_sends_fj", "Sends F-J", ["View", "Edit Window Views"], "edit_view.sends_fj"),
        flag!("view.edit_io", "I/O", ["View", "Edit Window Views"], "edit_view.io"),
        flag!(unused "view.edit_object", "Object", ["View", "Edit Window Views"], "edit_view.object"),
        flag!(unused "view.edit_realtime_properties", "Real-Time Properties", ["View", "Edit Window Views"], "edit_view.realtime_properties"),
        flag!(unused "view.edit_track_color", "Track Color", ["View", "Edit Window Views"], "edit_view.track_color"),
        flag!(unused "view.edit_marker_controls", "Marker Controls", ["View", "Edit Window Views"], "edit_view.marker_controls"),
        flag!(unused "view.edit_pinned_tracks", "Pinned Tracks", ["View", "Edit Window Views"], "edit_view.pinned_tracks"),
        cmd!(noundo "view.edit_all", "All", ["View", "Edit Window Views"], None, "{} — shows every Edit window column", always, |e, _| Ok(set_flags(e, &edit_views(), true))),
        cmd!(noundo "view.edit_minimal", "Minimal", ["View", "Edit Window Views"], None, "{} — hides every optional Edit window column", always, |e, _| Ok(set_flags(e, &edit_views(), false))),
        // Rulers.
        cmd!(noundo "view.ruler_timecode2", "Timecode 2", ["View", "Rulers"], None, "{visible?: bool}", always, |e, p| toggle_ruler(e, p, "timecode2")),
        cmd!(noundo "view.ruler_markers2", "Markers 2", ["View", "Rulers"], None, "{visible?: bool}", always, |e, p| toggle_ruler(e, p, "markers2")),
        cmd!(noundo "view.ruler_markers3", "Markers 3", ["View", "Rulers"], None, "{visible?: bool}", always, |e, p| toggle_ruler(e, p, "markers3")),
        cmd!(noundo "view.ruler_markers4", "Markers 4", ["View", "Rulers"], None, "{visible?: bool}", always, |e, p| toggle_ruler(e, p, "markers4")),
        cmd!(noundo "view.ruler_markers5", "Markers 5", ["View", "Rulers"], None, "{visible?: bool}", always, |e, p| toggle_ruler(e, p, "markers5")),
        cmd!(noundo "view.ruler_all_markers", "All Marker Rulers", ["View", "Rulers"], None, "{visible?: bool} — shows (or hides) all five marker rulers", always, |e, p| {
            let s = e.session_mut();
            let vis = p.get("visible").and_then(Value::as_bool).unwrap_or(!MARKER_RULERS.iter().all(|r| s.edit.rulers.iter().any(|x| x == r)));
            for r in MARKER_RULERS {
                set_ruler(&mut s.edit.rulers, r, vis);
            }
            Ok(json!({"rulers": s.edit.rulers}))
        }),
        cmd!(noundo "view.ruler_all", "All", ["View", "Rulers"], None, "{} — shows every ruler", always, |e, _| {
            let s = e.session_mut();
            s.edit.rulers = RULERS.iter().map(|r| r.to_string()).collect();
            Ok(json!({"rulers": s.edit.rulers}))
        }),
        cmd!(noundo "view.ruler_minimal", "Minimal", ["View", "Rulers"], None, "{} — only the main time ruler and markers", always, |e, _| {
            let s = e.session_mut();
            let main = s.edit.main_counter.id().to_string();
            s.edit.rulers = vec![main, "markers".into()];
            sort_rulers(&mut s.edit.rulers);
            Ok(json!({"rulers": s.edit.rulers}))
        }),
        flag!("view.ruler_tempo_editor", "Tempo Editor", ["View", "Rulers", "Tempo"], "view.ruler.tempo_editor"),
        flag!(unused "view.ruler_key_staff", "Key Signature Staff", ["View", "Rulers", "Key Signature"], "view.ruler.key_staff"),
        // Marker displays.
        flag!("view.marker_track_lane", "Track Lane", ["View", "Marker Displays"], "view.marker.track_lane"),
        flag!("view.marker_ruler_lines", "Ruler Lines", ["View", "Marker Displays"], "view.marker.ruler_lines"),
        stored_flag!("view.marker_folder_lines", "Folder Lines", ["View", "Marker Displays"], "view.marker.folder_lines"),
        stored_flag!("view.marker_ruler_lane_color", "Ruler Lane Color", ["View", "Marker Displays"], "view.marker.ruler_lane_color"),
        flag!("view.marker_track_lane_color", "Track Lane Color", ["View", "Marker Displays"], "view.marker.track_lane_color"),
        // Other displays.
        flag!(unused "view.midi_input_display", "MIDI Input Display", ["View", "Other Displays"], "view.midi_input_display"),
        flag!(
            unused "view.midi_editor_clip_effects",
            "Clip Effects",
            ["View", "Other Displays", "Lower Dock", "MIDI Editor"],
            "view.lower_dock.midi_editor.clip_effects"
        ),
        // Clip display.
        flag!("view.clip_sync_point", "Sync Point", ["View", "Clip"], "view.clip.sync_point"),
        flag!(unused "view.clip_processing_state", "Processing State", ["View", "Clip"], "view.clip.processing_state"),
        flag!("view.clip_name", "Name", ["View", "Clip"], "view.clip.name"),
        flag!(unused "view.clip_channel_name", "Channel Name", ["View", "Clip"], "view.clip.channel_name"),
        flag!(unused "view.clip_scene_take", "Scene And Take", ["View", "Clip"], "view.clip.scene_take"),
        flag!("view.clip_rating", "Rating", ["View", "Clip"], "view.clip.rating"),
        flag!("view.clip_overlap_shadows", "Overlap Shadows", ["View", "Clip"], "view.clip.overlap_shadows"),
        flag!("view.clip_transparency", "Transparency", ["View", "Clip"], "view.clip.transparency"),
        flag!(unused "view.clip_overwrite_indicator", "Overwrite Indicator", ["View", "Clip"], "view.clip.overwrite_indicator"),
        flag!(unused "view.clip_copy_move_indicators", "Copy/Move Indicators", ["View", "Clip"], "view.clip.copy_move_indicators"),
        flag!("view.clip_gain_line", "Clip Gain Line", ["View", "Clip"], "view.clip.gain_line"),
        flag!("view.clip_gain_info", "Clip Gain Info", ["View", "Clip"], "view.clip.gain_info"),
        flag!("view.clip_effects_status", "Clip Effects Status", ["View", "Clip"], "view.clip.effects_status"),
        flag!(unused "view.clip_ara_note_overlay", "ARA Note Overlay", ["View", "Clip"], "view.clip.ara_note_overlay"),
        radio!("view.clip_time_current", "Current Time", ["View", "Clip"], "view.clip.time.current", CLIP_TIME),
        radio!("view.clip_time_original", "Original Time Stamp", ["View", "Clip"], "view.clip.time.original", CLIP_TIME),
        radio!("view.clip_time_user", "User Time Stamp", ["View", "Clip"], "view.clip.time.user", CLIP_TIME),
        radio!("view.clip_time_none", "No Time", ["View", "Clip"], "view.clip.time.none", CLIP_TIME),
        flag!(unused "view.clip_all_channels", "Display on All Channels", ["View", "Clip"], "view.clip.all_channels"),
        // Waveforms.
        radio!("view.waveform_peak", "Peak", ["View", "Waveforms"], "waveform.peak", WAVEFORM_STYLE),
        radio!("view.waveform_power", "Power", ["View", "Waveforms"], "waveform.power", WAVEFORM_STYLE),
        flag!("view.waveform_rectified", "Rectified", ["View", "Waveforms"], "waveform.rectified"),
        flag!("view.waveform_outlines", "Outlines", ["View", "Waveforms"], "waveform.outlines"),
        flag!("view.waveform_overlapped_crossfades", "Overlapped Crossfades", ["View", "Waveforms"], "waveform.overlapped_crossfades"),
        // Automation playlists.
        flag!(unused "view.automation_trim_playlist", "Trim Playlist", ["View", "Automation"], "view.automation.trim_playlist"),
        flag!(unused "view.automation_composite_playlist", "Composite Playlist", ["View", "Automation"], "view.automation.composite_playlist"),
        // Expanded sends.
        cmd!(noundo "view.expanded_sends_all", "All", ["View", "Expanded Sends"], None, "{} — nothing uses this setting yet: it is only saved with the session", always, |e, _| Ok(unused(set_flags(e, &SENDS, true)))),
        cmd!(noundo "view.expanded_sends_none", "None", ["View", "Expanded Sends"], None, "{} — nothing uses this setting yet: it is only saved with the session", always, |e, _| Ok(unused(set_flags(e, &SENDS, false)))),
        flag!(unused "view.expanded_send_a", "Send A", ["View", "Expanded Sends"], "expanded_send.a"),
        flag!(unused "view.expanded_send_b", "Send B", ["View", "Expanded Sends"], "expanded_send.b"),
        flag!(unused "view.expanded_send_c", "Send C", ["View", "Expanded Sends"], "expanded_send.c"),
        flag!(unused "view.expanded_send_d", "Send D", ["View", "Expanded Sends"], "expanded_send.d"),
        flag!(unused "view.expanded_send_e", "Send E", ["View", "Expanded Sends"], "expanded_send.e"),
        flag!(unused "view.expanded_send_f", "Send F", ["View", "Expanded Sends"], "expanded_send.f"),
        flag!(unused "view.expanded_send_g", "Send G", ["View", "Expanded Sends"], "expanded_send.g"),
        flag!(unused "view.expanded_send_h", "Send H", ["View", "Expanded Sends"], "expanded_send.h"),
        flag!(unused "view.expanded_send_i", "Send I", ["View", "Expanded Sends"], "expanded_send.i"),
        flag!(unused "view.expanded_send_j", "Send J", ["View", "Expanded Sends"], "expanded_send.j"),
        // Misc.
        flag!("view.track_number", "Track Number", ["View"], "edit_view.track_number"),
        flag!(unused "view.track_transcription_lane", "Track Transcription Lane", ["View"], "view.track_transcription_lane"),
        flag!(unused "view.dropped_video_frame_indicator", "Dropped Video Frame Indicator", ["View"], "view.dropped_video_frame_indicator"),
        // Transport window views.
        transport_view!("view.transport_counters", "Counters", Counters),
        transport_view!("view.transport_midi_controls", "MIDI Controls", MidiControls),
        flag!(unused "view.transport_synchronization", "Synchronization", ["View", "Transport"], "view.transport.synchronization"),
        flag!("view.transport_ableton_link", "Tempo Sync", ["View", "Transport"], "view.transport.ableton_link"),
        transport_view!("view.transport_output_meters", "Output Meters", OutputMeters),
        transport_view!("view.transport_expanded", "Expanded", Expanded),
        cmd!(noundo "view.groups_display", "Display Groups", [], None, "{show: all|edit|mix} — which groups the Groups list shows: all, or those linking edits or mix controls", always, |e, p| {
            let show = str_param(p, "show");
            let Some(show @ ("all" | "edit" | "mix")) = show else {
                return Err(bad("view.groups_display", "`show` must be all, edit or mix"));
            };
            let s = e.session_mut();
            s.edit.set_flag("groups_display_edit", show == "edit");
            s.edit.set_flag("groups_display_mix", show == "mix");
            Ok(json!({"show": show}))
        }),
        cmd!(query "view.flags", "View Flags", [], None, "{prefix?} — lists the view/option flags that are on", always, |e, p| {
            let pre = str_param(p, "prefix").unwrap_or("");
            let f: Vec<&String> = e.session().edit.flags.iter().filter(|f| f.starts_with(pre)).collect();
            Ok(json!({"flags": f, "rulers": e.session().edit.rulers}))
        }),
    ];
    specs.extend(further_insert_columns());
    specs
}

fn sort_rulers(r: &mut Vec<String>) {
    r.sort_by_key(|x| RULERS.iter().position(|a| a == x).unwrap_or(usize::MAX));
    r.dedup();
}

fn set_ruler(rulers: &mut Vec<String>, id: &str, vis: bool) {
    rulers.retain(|x| x != id);
    if vis {
        rulers.push(id.to_string());
        sort_rulers(rulers);
    }
}

pub(super) fn toggle_ruler(e: &mut Engine, p: &Value, id: &str) -> Result<Value> {
    let s = e.session_mut();
    let shown = s.edit.rulers.iter().any(|x| x == id);
    let vis = p.get("visible").and_then(Value::as_bool).unwrap_or(!shown);
    set_ruler(&mut s.edit.rulers, id, vis);
    Ok(json!({"ruler": id, "visible": vis}))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn flags_toggle_and_persist() {
        let mut e = Engine::default();
        let r = e.execute("view.clip_rating", &json!({})).unwrap();
        assert_eq!(r["value"], true);
        assert!(e.session().edit.flag("view.clip.rating"));
        e.execute("view.clip_rating", &json!({})).unwrap();
        assert!(!e.session().edit.flag("view.clip.rating"));
        e.execute("view.edit_inserts_ae", &json!({"value": true})).unwrap();
        let text = e.session().to_json().unwrap();
        let back = soundcraft_model::Session::from_json(&text).unwrap();
        assert!(back.edit.flag("edit_view.inserts_ae"));
        assert!(!e.can_undo(), "view toggles are not undo steps");
    }

    /// A script or an agent that sets a switch no code reads is told that nothing changes, in the
    /// command's help and in its reply. The setting is kept, for when the feature lands.
    #[test]
    fn a_switch_that_nothing_uses_says_so_in_its_help_and_its_reply() {
        let mut e = Engine::default();
        let unused: Vec<&CommandSpec> = crate::command_specs().iter().filter(|c| c.params.contains("nothing uses this setting yet")).collect();
        assert!(unused.iter().any(|c| c.id == "view.midi_input_display") && unused.iter().any(|c| c.id == "options.midi_live_mode"));
        for c in unused {
            let r = e.execute(c.id, &json!({})).unwrap();
            assert_eq!(r["implemented"], false, "{}: {r}", c.id);
            assert!(r["note"].as_str().is_some_and(|n| n.starts_with("nothing uses this setting yet")), "{}: {r}", c.id);
        }
        assert!(e.session().edit.flag("view.midi_input_display"));
        assert!(e.execute("view.clip_rating", &json!({})).unwrap().get("implemented").is_none(), "a switch that works says nothing of the kind");
    }

    #[test]
    fn transport_counters_can_stay_hidden_in_an_empty_compact_layout() {
        let mut e = Engine::default();
        e.session_mut().edit.flags.clear();
        assert!(TransportSection::Counters.visible(&e.session().edit));
        let shown = e.execute("view.transport_counters", &json!({"value": true})).unwrap();
        assert_eq!(shown["value"], true);
        assert!(e.session().edit.flag(TransportSection::Counters.flag()), "an explicit value is stored");
        e.execute("view.clip_rating", &json!({"value": true})).unwrap();
        assert!(TransportSection::Counters.visible(&e.session().edit), "an unrelated flag must not hide the chosen counter");
        e.execute("view.clip_rating", &json!({"value": false})).unwrap();
        let hidden = e.execute("view.transport_counters", &json!({})).unwrap();
        assert_eq!(hidden["value"], false);
        assert!(!TransportSection::Counters.visible(&e.session().edit));

        let saved = e.session().to_json().unwrap();
        let mut reopened = Engine::new(soundcraft_model::Session::from_json(&saved).unwrap());
        assert!(!TransportSection::Counters.visible(&reopened.session().edit));
        reopened.execute("view.transport_expanded", &json!({})).unwrap();
        assert!(TransportSection::Counters.visible(&reopened.session().edit));
        assert!(TransportSection::MidiControls.visible(&reopened.session().edit));
        assert!(!TransportSection::OutputMeters.visible(&reopened.session().edit));
        assert!(reopened.execute("view.transport_counters", &json!({})).is_err());
        assert!(reopened.execute("view.transport_midi_controls", &json!({"value": false})).is_err());
        reopened.execute("view.transport_expanded", &json!({})).unwrap();
        assert!(!TransportSection::Counters.visible(&reopened.session().edit));
        assert!(!TransportSection::MidiControls.visible(&reopened.session().edit));
        assert!(!reopened.can_undo());
    }

    #[test]
    fn expanded_transport_rejects_targeted_toggles_and_keeps_compact_preferences() {
        let mut e = Engine::default();
        e.session_mut().edit.flags.clear();
        let sections = [
            (TransportSection::Counters, "view.transport_counters", json!({"track": 0})),
            (TransportSection::MidiControls, "view.transport_midi_controls", json!({"tracks": [], "value": false})),
        ];
        for (_, id, _) in &sections {
            e.execute(id, &json!({"value": true})).unwrap();
        }

        e.execute("view.transport_expanded", &json!({})).unwrap();
        let expanded_flags = e.session().edit.flags.clone();
        for (section, id, params) in &sections {
            assert!(
                matches!(e.execute(id, params), Err(EngineError::Disabled(command, _)) if command == *id),
                "{id} should remain unavailable with target fields"
            );
            assert_eq!(e.session().edit.flags, expanded_flags);
            assert!(section.visible(&e.session().edit));
        }

        e.execute("view.transport_expanded", &json!({})).unwrap();
        for (section, id, _) in &sections {
            assert!(section.visible(&e.session().edit), "{id} should retain its Compact preference");
            let hidden = e.execute(id, &json!({})).unwrap();
            assert_eq!(hidden["value"], false);
            assert!(!section.visible(&e.session().edit));
        }
    }

    #[test]
    fn transport_toggle_preserves_an_existing_legacy_counter_choice() {
        let mut e = Engine::default();
        let edit = &mut e.session_mut().edit;
        edit.flags.clear();
        edit.set_flag(TransportSection::MidiControls.flag(), true);
        assert!(!TransportSection::Counters.visible(&e.session().edit));
        e.execute("view.transport_midi_controls", &json!({})).unwrap();
        assert!(!TransportSection::MidiControls.visible(&e.session().edit));
        assert!(!TransportSection::Counters.visible(&e.session().edit));
    }

    #[test]
    fn toggling_a_transport_section_and_back_leaves_the_session_unmodified() {
        let mut e = Engine::default();
        for id in ["view.transport_counters", "view.transport_midi_controls", "view.transport_output_meters", "view.transport_expanded"] {
            e.execute(id, &json!({})).unwrap();
            assert!(e.is_dirty(), "{id} toggled");
            e.execute(id, &json!({})).unwrap();
            assert!(!e.is_dirty(), "{id} toggled back");
        }
    }

    #[test]
    fn a_loaded_session_with_no_view_flags_stays_unmodified_when_a_section_is_shown_and_hidden() {
        let mut legacy = Session::default();
        legacy.edit.flags.clear();
        let text = legacy.to_json().unwrap();
        for open in [0, 1] {
            let session = Session::from_json(&text).unwrap();
            let mut e = Engine::default();
            if open == 0 {
                e.replace_session(session);
            } else {
                e = Engine::new(session);
            }
            assert!(TransportSection::Counters.visible(&e.session().edit), "the counter the window drew stays visible");
            assert!(e.session().edit.flag(TransportSection::Counters.flag()), "it is stored in the loaded session");
            assert!(!e.is_dirty());
            for id in ["view.transport_midi_controls", "view.transport_output_meters", "view.transport_expanded", "view.transport_counters"] {
                e.execute(id, &json!({})).unwrap();
                assert!(e.is_dirty(), "{id} toggled");
                e.execute(id, &json!({})).unwrap();
                assert!(!e.is_dirty(), "{id} toggled back");
            }
        }
    }

    #[test]
    fn radio_groups_are_exclusive() {
        let mut e = Engine::default();
        assert!(e.session().edit.flag("waveform.peak"));
        e.execute("view.waveform_power", &json!({})).unwrap();
        assert!(e.session().edit.flag("waveform.power"));
        assert!(!e.session().edit.flag("waveform.peak"));
        e.execute("view.clip_time_user", &json!({})).unwrap();
        e.execute("view.clip_time_none", &json!({})).unwrap();
        assert!(!e.session().edit.flag("view.clip.time.user"));
        assert!(e.session().edit.flag("view.clip.time.none"));
    }

    #[test]
    fn all_and_minimal() {
        let mut e = Engine::default();
        e.execute("view.edit_all", &json!({})).unwrap();
        assert!(edit_views().iter().all(|f| e.session().edit.flag(f)));
        e.execute("view.edit_minimal", &json!({})).unwrap();
        assert!(edit_views().iter().all(|f| !e.session().edit.flag(f)));
        e.execute("view.expanded_sends_all", &json!({})).unwrap();
        assert!(e.session().edit.flag("expanded_send.j"));
        e.execute("view.expanded_sends_none", &json!({})).unwrap();
        assert!(!e.session().edit.flag("expanded_send.a"));
    }

    #[test]
    fn rulers() {
        let mut e = Engine::default();
        e.execute("view.ruler_markers3", &json!({})).unwrap();
        assert!(e.session().edit.rulers.iter().any(|r| r == "markers3"));
        e.execute("view.ruler_all_markers", &json!({})).unwrap();
        assert!(MARKER_RULERS.iter().all(|m| e.session().edit.rulers.iter().any(|r| r == m)));
        e.execute("view.ruler_all", &json!({})).unwrap();
        assert_eq!(e.session().edit.rulers.len(), RULERS.len());
        e.execute("view.ruler_minimal", &json!({})).unwrap();
        assert_eq!(e.session().edit.rulers, vec!["min_secs".to_string(), "markers".to_string()]);
    }

    #[test]
    fn a_ruler_that_is_shown_again_takes_its_place_among_the_others() {
        let mut e = Engine::default();
        e.execute("view.ruler_all", &json!({})).unwrap();
        for ruler in ["samples", "key", "markers"] {
            e.execute("view.ruler", &json!({"ruler": ruler, "visible": false})).unwrap();
            e.execute("view.ruler", &json!({"ruler": ruler, "visible": true})).unwrap();
            assert_eq!(e.session().edit.rulers, RULERS, "after {ruler}");
        }
    }
}
