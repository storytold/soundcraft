//! More View menu commands: Edit-window column views, extra rulers, marker displays, clip
//! display options, waveform styles, expanded sends, transport views and other view toggles.
//! Every setting is saved with the session in `edit.flags` (or `edit.rulers` for rulers).
use super::insert_sections::{FURTHER_SECTIONS, INSERT_SECTIONS};
use super::{CommandSpec, always, bad, str_param};

use super::more_util::{exclusive_flag, set_flags, toggle_flag, unused};
use crate::{Engine, Result, cmd};
use serde_json::{Value, json};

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
        cmd!(noundo "view.ruler_minimal", "Minimal", ["View", "Rulers"], None, "{} — only the main time ruler", always, |e, _| {
            let s = e.session_mut();
            s.edit.rulers = vec![s.edit.main_counter.id().to_string()];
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
        flag!("view.transport_counters", "Counters", ["View", "Transport"], "view.transport.counters"),
        flag!("view.transport_midi_controls", "MIDI Controls", ["View", "Transport"], "view.transport.midi_controls"),
        flag!(unused "view.transport_synchronization", "Synchronization", ["View", "Transport"], "view.transport.synchronization"),
        flag!("view.transport_ableton_link", "Tempo Sync", ["View", "Transport"], "view.transport.ableton_link"),
        flag!("view.transport_output_meters", "Output Meters", ["View", "Transport"], "view.transport.output_meters"),
        flag!("view.transport_expanded", "Expanded", ["View", "Transport"], "view.transport.expanded"),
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
        for main in ["min_secs", "bars_beats"] {
            e.execute("view.main_counter", &json!({"format": main})).unwrap();
            e.execute("view.ruler_all", &json!({})).unwrap();
            e.execute("view.ruler_minimal", &json!({})).unwrap();
            assert_eq!(e.session().edit.rulers, [main]);
        }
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
